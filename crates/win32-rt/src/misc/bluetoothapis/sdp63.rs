//! Guest-local Bluetooth SDP service discovery, installed/local service
//! registry management, PnP/service-group inspection, and SCM service checks
//! for `bluetoothapis.dll`.
//!
//! # Factual ABI and behavior evidence
//! Statically verified (read-only `llvm-objdump` / PE inspection; zero code
//! copied or executed) against Microsoft Windows x64 `bluetoothapis.dll`
//! (`sha256: 1176b54b454db876de35690cdb83999e84156d0d0981eca5dabd8b99a0fd60eb`,
//! ImageBase `0x180000000`) and Wine 12 `bluetoothapis.h` / `bthdef.h`:
//!
//! - **SDP service enumeration (4 exports)**:
//!   - `BluetoothFindFirstService` (RVA `0x088b0`) -> `BluetoothFindFirstServiceEx(..., 2)`
//!   - `BluetoothFindFirstServiceEx` (RVA `0x088d0` -> `0x03270` -> `0x03dc0`):
//!     validates `BLUETOOTH_SERVICE_SEARCH_PARAMS` (`0x20`), `BLUETOOTH_SERVICE_INFO`
//!     (`0x5C8`), `dwFlags <= 3`, stages the guest device's `CachedServices` (or
//!     `DynamicCachedServices`) SDP sequence blob from
//!     `HKLM\SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters\Devices\<addr12>`
//!     in a cursor-owned allocation, and parses the first record.
//!   - `BluetoothFindNextService` (RVA `0x08ea0` -> `0x04af0` + `0x04bb0`):
//!     steps to the next SDP service record sequence and populates all verified
//!     `BLUETOOTH_SERVICE_INFO` fields and `dwValidFields` bits (`0..=12`, `28..=31`).
//!   - `BluetoothFindServiceClose` (RVA `0x09060`): closes handle and frees the
//!     cursor-owned SDP buffer.
//! - **SDP PnP & ServiceGroup queries (2 exports)**:
//!   - `BthpFindPnpInfo` (RVA `0x0ae80` + `0x03840`): scans device SDP records
//!     for `PnPInformationServiceClass_UUID` (`0x1200`) and populates 28-byte
//!     `BthpPnpInfo` (`vendor_id` at `+0x00`, `product_id` at `+0x02`,
//!     `vendor_id_source` at `+0x04`, `dw_valid_flags` `0x0F` at `+0x18`).
//!   - `BthpIsTopOfServiceGroup` (RVA `0x0b360`): evaluates `REG_MULTI_SZ`
//!     priority lists in `HKLM\...\BTHPORT\Parameters\ServiceGroups` against
//!     the device's SDP class IDs (`BOOLEAN` `1` if top/unlisted, `0` if a
//!     higher-priority group member is present).
//! - **Installed remote services & state management (7 exports)**:
//!   - `BluetoothEnumerateInstalledServices` (RVA `0x07900`),
//!     `BluetoothEnumerateInstalledServicesEx` (RVA `0x07b10`, 532-byte `0x214`
//!     entries with `guid`, `ulRecordHandle`, `szServiceName[256]`)
//!   - `BluetoothSetServiceState` (RVA `0x0a0d0`),
//!     `BluetoothSetServiceStateEx` (RVA `0x0a110`),
//!     `BthpSetServiceState` (RVA `0x0bb60`),
//!     `BthpSetServiceStateEx` (RVA `0x0bbc0`),
//!     `BthpCleanupDeviceRemoteServices` (RVA `0x0a5c0`)
//! - **Local services & VCOM slot management (6 exports)**:
//!   - `BluetoothEnumerateLocalServices` (RVA `0x07dd0`, 20-byte `0x14` entries),
//!     `BluetoothGetLocalServiceInfo` (RVA `0x091b0`, 1040-byte `0x410` struct),
//!     `BluetoothSetLocalServiceInfo` (RVA `0x09f30`),
//!     `FindNextOpenVCOMPort` (RVA `0x0cbe0`),
//!     `InstallIncomingComPort` (RVA `0x0cd70`),
//!     `BthpCleanupDeviceLocalServices` (RVA `0x0a420`)
//!     all backed by `HKLM\SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters\LocalServices\{GUID}\<instance>`.
//! - **Guest device record & SCM service status (2 exports)**:
//!   - `BluetoothUpdateDeviceRecord` (RVA `0x0a280`): updates UTF-8 `Name`
//!     (`REG_BINARY`) on an existing `Devices\<addr12>` registry record.
//!   - `BthpIsBluetoothServiceRunning` (RVA `0x0b120`): queries guest SCM
//!     (`OpenSCManagerW` -> `OpenServiceW(L"BTHSERV")` -> `QueryServiceStatus`).
//!
//! # Scope and limits
//! - Strictly guest-local: uses guest registry (`advapi32`), guest SCM, guest
//!   cursor-owned buffers, and guest SDP records. Never accesses
//!   host Bluetooth hardware, network, or fabricates radio handles (non-NULL
//!   `hRadio` is rejected with `ERROR_INVALID_HANDLE`; live inquiry-only
//!   `dwFlags == 1` returns `ERROR_NO_MORE_ITEMS`).
//! - Hardware/IOCTL/PnP/GATT/radio-DLL exports remain omitted.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::advapi32::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegCloseKey,
    RegCreateKeyExW, RegDeleteKeyW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegQueryValueExW, RegSetValueExW, SERVICE_STATUS,
};

// ---------------------------------------------------------------------------
// Constants (additional Win32 errors, registry, SDP, and service flags)
// ---------------------------------------------------------------------------

const ERROR_SERVICE_DISABLED: DWORD = 1058; // 0x422
const ERROR_SERVICE_DOES_NOT_EXIST: DWORD = 1060; // 0x424
const ERROR_VCOM_NONE_OPEN: DWORD = 1118; // 0x45E
const STRSAFE_E_INSUFFICIENT_BUFFER: DWORD = 0x8007_007A;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: DWORD = 0x0002_0019;
const KEY_ALL_ACCESS: DWORD = 0x000F_003F;

const REG_SZ: DWORD = 1;
const REG_BINARY: DWORD = 3;
const REG_DWORD: DWORD = 4;
const REG_MULTI_SZ: DWORD = 7;
const REG_QWORD: DWORD = 11;

const SC_MANAGER_ENUMERATE_SERVICE: DWORD = 0x0004;
const SERVICE_QUERY_STATUS: DWORD = 0x0004;
const SERVICE_STOPPED: DWORD = 1;
const SERVICE_STOP_PENDING: DWORD = 3;

const BLUETOOTH_SERVICE_DISABLE: DWORD = 0x00;
const BLUETOOTH_SERVICE_ENABLE: DWORD = 0x01;

const BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE: DWORD = 0x20;
const BLUETOOTH_SERVICE_INFO_SIZE: DWORD = 0x5C8;
const BLUETOOTH_DEVICE_INFO_SIZE: DWORD = 0x230;
const BLUETOOTH_LOCAL_SERVICE_INFO_SIZE: DWORD = 0x410;
const BLUETOOTH_LOCAL_SERVICE_ENTRY_SIZE: DWORD = 0x14;
const BLUETOOTH_INSTALLED_SERVICE_INFO_SIZE: DWORD = 0x214;
const BTHP_PNP_INFO_SIZE: DWORD = 0x1C;

const MAX_SDP_BLOB_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOCAL_INSTANCES: DWORD = 0xFF;

const SDP_HEADER_TYPE_MASK: u8 = 0xF8;
const SDP_HEADER_UINT: u8 = (SDP_TYPE_UINT as u8) << 3; // 0x08
const SDP_HEADER_UUID: u8 = (SDP_TYPE_UUID as u8) << 3; // 0x18
const SDP_HEADER_SEQUENCE: u8 = (SDP_TYPE_SEQUENCE as u8) << 3; // 0x30
const SDP_HEADER_ALTERNATIVE: u8 = (SDP_TYPE_ALTERNATIVE as u8) << 3; // 0x38
const SDP_HEADER_URL: u8 = (SDP_TYPE_URL as u8) << 3; // 0x40

const BTH_DEVICES_KEY_PREFIX: &str = "SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices";
const BTH_LOCAL_SERVICES_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\LocalServices";
const BTH_SERVICE_GROUPS_KEY: &str =
    "System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\ServiceGroups";

/// Bluetooth Base UUID (`00000000-0000-1000-8000-00805F9B34FB`) in Windows GUID layout.
const BT_BASE_UUID: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34,
    0xFB,
];

/// `SerialPortServiceClass_UUID` (`{00001101-0000-1000-8000-00805F9B34FB}`).
const SERIAL_PORT_SERVICE_UUID: [u8; 16] = [
    0x01, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34,
    0xFB,
];

/// `PnPInformationServiceClass_UUID` (`{00001200-0000-1000-8000-00805F9B34FB}`).
const PNP_INFO_SERVICE_UUID: [u8; 16] = [
    0x00, 0x12, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34,
    0xFB,
];

// ---------------------------------------------------------------------------
// Win64 ABI structures (verified against x64 bluetoothapis.dll)
// ---------------------------------------------------------------------------

/// `BLUETOOTH_SERVICE_SEARCH_PARAMS` (32 bytes = `0x20`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothServiceSearchParams {
    pub dw_size: DWORD,
    pub _pad0: u32,
    pub pbdi: *const BluetoothDeviceInfo,
    pub h_radio: HANDLE,
    pub f_issue_inquiry: BOOL,
    pub _pad1: u32,
}

/// `BLUETOOTH_SERVICE_INFO` (1480 bytes = `0x5C8`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothServiceInfo {
    pub dw_size: DWORD,
    pub _pad0: u32,
    pub p_raw_record: *const u8,
    pub cb_raw_record: DWORD,
    pub dw_valid_fields: DWORD,
    pub ul_record_handle: DWORD,
    pub _pad1: u32,
    pub p_class_id_list: *const u8,
    pub ul_record_state: DWORD,
    pub guid_service_id: [u8; 16],
    pub _pad2: u32,
    pub p_protocol_list: *const u8,
    pub cb_protocol_list: DWORD,
    pub _pad3: u32,
    pub p_browse_group_list: *const u8,
    pub cb_browse_group_list: DWORD,
    pub _pad4: u32,
    pub p_lang_base_list: *const u8,
    pub cb_lang_base_list: DWORD,
    pub ul_time_to_live: DWORD,
    pub ul_availability: DWORD,
    pub _pad5: u32,
    pub p_profile_desc_list: *const u8,
    pub cb_profile_desc_list: DWORD,
    pub _pad6: u32,
    pub p_doc_url: *const u8,
    pub cb_doc_url: DWORD,
    pub _pad7: u32,
    pub p_client_exec_url: *const u8,
    pub cb_client_exec_url: DWORD,
    pub _pad8: u32,
    pub p_icon_url: *const u8,
    pub cb_icon_url: DWORD,
    pub sz_name: [WCHAR; 248],
    pub sz_description: [WCHAR; 200],
    pub sz_provider_name: [WCHAR; 200],
    pub _pad9: u32,
}

/// `BLUETOOTH_LOCAL_SERVICE_INFO` (1040 bytes = `0x410`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothLocalServiceInfo {
    pub enabled: BOOL,
    pub _pad0: u32,
    pub bt_addr: u64,
    pub sz_name: [WCHAR; 256],
    pub sz_device_string: [WCHAR; 256],
}

/// Entry returned by `BluetoothEnumerateLocalServices` (20 bytes = `0x14`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothLocalServiceEntry {
    pub guid_service: [u8; 16],
    pub ul_instance_count: DWORD,
}

/// Entry returned by `BluetoothEnumerateInstalledServicesEx` (532 bytes = `0x214`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothInstalledServiceInfo {
    pub guid_service: [u8; 16],
    pub ul_record_handle: DWORD,
    pub sz_service_name: [WCHAR; 256],
}

/// Output structure populated by `BthpFindPnpInfo` (28 bytes = `0x1C`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BthpPnpInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub vendor_id_source: u16,
    pub _reserved: [u16; 9],
    pub dw_valid_flags: DWORD,
}

// ---------------------------------------------------------------------------
// Checked guest memory, string, and GUID helpers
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

fn format_bth_addr_key(addr: u64) -> String {
    format!("{:012x}", addr & 0x0000_FFFF_FFFF_FFFF)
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

fn parse_guid_braced(s: &str) -> Option<[u8; 16]> {
    let trimmed = s.strip_prefix('{')?.strip_suffix('}')?;
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    for i in 0..2 {
        out[8 + i] = u8::from_str_radix(&parts[3][i * 2..i * 2 + 2], 16).ok()?;
    }
    for i in 0..6 {
        out[10 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

unsafe fn read_guest_guid(p: *const [u8; 16]) -> Option<[u8; 16]> {
    if !readable(p.cast::<u8>(), 16) {
        return None;
    }
    Some(ptr::read_unaligned(p))
}

/// Reads a bounded NUL-terminated wide string from guest memory (`max_units` includes NUL).
/// Returns `None` if unreadable or not NUL-terminated within `max_units`.
unsafe fn read_bounded_wide(src: *const WCHAR, max_units: usize) -> Option<Vec<WCHAR>> {
    if src.is_null() || max_units == 0 {
        return None;
    }
    let byte_len = max_units.checked_mul(2)?;
    if !readable(src.cast::<u8>(), byte_len) {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..max_units {
        let ch = ptr::read_unaligned(src.add(i));
        if ch == 0 {
            return Some(units);
        }
        units.push(ch);
    }
    None
}

unsafe fn write_wide_fixed(dst: *mut WCHAR, cap_units: usize, units: &[WCHAR]) {
    if cap_units == 0 {
        return;
    }
    let copy_len = units.len().min(cap_units - 1);
    for (i, &ch) in units.iter().take(copy_len).enumerate() {
        ptr::write_unaligned(dst.add(i), ch);
    }
    for i in copy_len..cap_units {
        ptr::write_unaligned(dst.add(i), 0);
    }
}

// ---------------------------------------------------------------------------
// Guest HKLM registry helpers (no host mutations)
// ---------------------------------------------------------------------------

unsafe fn reg_open_hklm(subkey: &str, sam: DWORD) -> Option<HANDLE> {
    let w = wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w.as_ptr(), 0, sam, &mut hkey) == ERROR_SUCCESS {
        Some(hkey)
    } else {
        None
    }
}

unsafe fn reg_create_hklm(subkey: &str, sam: DWORD) -> Result<HANDLE, DWORD> {
    let w = wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        w.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        sam,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if rc == ERROR_SUCCESS {
        Ok(hkey)
    } else {
        Err(rc)
    }
}

unsafe fn reg_query_binary(hkey: HANDLE, value_name: &str) -> Option<Vec<u8>> {
    let wname = wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut cb: DWORD = 0;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        ptr::null_mut(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        return None;
    }
    if ty != REG_BINARY || cb == 0 || (cb as usize) > MAX_SDP_BLOB_BYTES {
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let mut cb2 = cb;
    let rc2 = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb2,
    );
    if rc2 != ERROR_SUCCESS || ty != REG_BINARY {
        return None;
    }
    buf.truncate(cb2 as usize);
    Some(buf)
}

unsafe fn reg_query_dword(hkey: HANDLE, value_name: &str) -> Option<DWORD> {
    let wname = wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut data: DWORD = 0;
    let mut cb: DWORD = 4;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        (&mut data as *mut DWORD).cast::<u8>(),
        &mut cb,
    );
    if rc == ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
        Some(data)
    } else {
        None
    }
}

unsafe fn reg_query_u64(hkey: HANDLE, value_name: &str) -> Option<u64> {
    let wname = wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut raw = [0u8; 8];
    let mut cb: DWORD = 8;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    if rc == ERROR_SUCCESS && (ty == REG_QWORD || ty == REG_BINARY) && cb == 8 {
        Some(u64::from_le_bytes(raw))
    } else {
        None
    }
}

unsafe fn reg_query_sz_units(hkey: HANDLE, value_name: &str) -> Option<Vec<WCHAR>> {
    let wname = wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut cb: DWORD = 0;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        ptr::null_mut(),
        &mut cb,
    );
    if (rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA) || ty != REG_SZ || cb > 65536 {
        return None;
    }
    if cb == 0 {
        return Some(Vec::new());
    }
    let mut raw = vec![0u8; cb as usize];
    let mut cb2 = cb;
    let rc2 = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb2,
    );
    if rc2 != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    raw.truncate(cb2 as usize);
    let mut units = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(units)
}

unsafe fn reg_set_dword(hkey: HANDLE, value_name: &str, val: DWORD) -> DWORD {
    let wname = wide_z(value_name);
    let bytes = val.to_le_bytes();
    RegSetValueExW(hkey, wname.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4)
}

unsafe fn reg_set_qword(hkey: HANDLE, value_name: &str, val: u64) -> DWORD {
    let wname = wide_z(value_name);
    let bytes = val.to_le_bytes();
    RegSetValueExW(hkey, wname.as_ptr(), 0, REG_QWORD, bytes.as_ptr(), 8)
}

unsafe fn reg_set_sz_units(hkey: HANDLE, value_name: &str, units: &[WCHAR]) -> DWORD {
    let wname = wide_z(value_name);
    let mut raw = Vec::with_capacity((units.len() + 1) * 2);
    for &u in units {
        raw.extend_from_slice(&u.to_le_bytes());
    }
    raw.extend_from_slice(&0u16.to_le_bytes());
    RegSetValueExW(
        hkey,
        wname.as_ptr(),
        0,
        REG_SZ,
        raw.as_ptr(),
        raw.len() as DWORD,
    )
}

unsafe fn reg_enum_subkeys(hkey: HANDLE) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx: DWORD = 0;
    let mut name_buf = vec![0u16; 260];
    loop {
        let mut cch = name_buf.len() as DWORD;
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
        if rc == ERROR_SUCCESS {
            out.push(String::from_utf16_lossy(&name_buf[..cch as usize]));
            idx = idx.saturating_add(1);
        } else if rc == ERROR_MORE_DATA && name_buf.len() < 4096 {
            name_buf.resize(name_buf.len() * 2, 0);
        } else {
            break;
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// Internal SDP record parsing helpers (bounded, unaligned, host-safe)
// ---------------------------------------------------------------------------

unsafe fn sdp_elem_bounds(record: *const u8, end: *const u8) -> Option<(usize, usize, bool)> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start || !readable(record, 1) {
        return None;
    }
    let avail = limit - start;
    let hdr = ptr::read_unaligned(record);
    let size_desc = hdr & 0x07;
    if size_desc == 0 && (hdr & SDP_HEADER_TYPE_MASK) == 0 {
        return Some((1, 0, true));
    }
    let (hdr_len, payload_len) = match size_desc {
        0 => (1usize, 1usize),
        1 => (1usize, 2usize),
        2 => (1usize, 4usize),
        3 => (1usize, 8usize),
        4 => (1usize, 16usize),
        5 => {
            if avail < 2 || !readable(record, 2) {
                return None;
            }
            (2usize, ptr::read_unaligned(record.add(1)) as usize)
        }
        6 => {
            if avail < 3 || !readable(record, 3) {
                return None;
            }
            let n = u16::from_be_bytes([
                ptr::read_unaligned(record.add(1)),
                ptr::read_unaligned(record.add(2)),
            ]);
            (3usize, n as usize)
        }
        7 => {
            if avail < 5 || !readable(record, 5) {
                return None;
            }
            let n = u32::from_be_bytes([
                ptr::read_unaligned(record.add(1)),
                ptr::read_unaligned(record.add(2)),
                ptr::read_unaligned(record.add(3)),
                ptr::read_unaligned(record.add(4)),
            ]);
            (5usize, n as usize)
        }
        _ => return None,
    };
    let total = hdr_len.checked_add(payload_len)?;
    if total > avail || !readable(record, total) {
        return None;
    }
    Some((hdr_len, payload_len, false))
}

unsafe fn sdp_inner(record: *const u8, end: *const u8) -> Option<(usize, usize)> {
    let (hdr_len, payload_len, is_nil) = sdp_elem_bounds(record, end)?;
    if is_nil || u32::try_from(payload_len).is_err() {
        return None;
    }
    let inner = (record as usize).checked_add(hdr_len)?;
    let inner_end = inner.checked_add(payload_len)?;
    if inner_end > end as usize {
        return None;
    }
    Some((inner, payload_len))
}

unsafe fn sdp_next(record: *const u8, end: *const u8) -> Option<usize> {
    let (hdr_len, payload_len, _) = sdp_elem_bounds(record, end)?;
    let total = hdr_len.checked_add(payload_len)?;
    let next = (record as usize).checked_add(total)?;
    if next > end as usize {
        return None;
    }
    Some(next)
}

unsafe fn sdp_uint_u32(record: *const u8, end: *const u8) -> Option<u32> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start || !readable(record, 1) {
        return None;
    }
    let avail = limit - start;
    match ptr::read_unaligned(record) & 0x07 {
        0 => {
            if avail < 2 || !readable(record, 2) {
                return None;
            }
            Some(ptr::read_unaligned(record.add(1)) as u32)
        }
        1 => {
            if avail < 3 || !readable(record, 3) {
                return None;
            }
            Some(u16::from_be_bytes([
                ptr::read_unaligned(record.add(1)),
                ptr::read_unaligned(record.add(2)),
            ]) as u32)
        }
        2 => {
            if avail < 5 || !readable(record, 5) {
                return None;
            }
            Some(u32::from_be_bytes([
                ptr::read_unaligned(record.add(1)),
                ptr::read_unaligned(record.add(2)),
                ptr::read_unaligned(record.add(3)),
                ptr::read_unaligned(record.add(4)),
            ]))
        }
        _ => None,
    }
}

unsafe fn sdp_decode_uuid(record: *const u8, end: *const u8) -> Option<[u8; 16]> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start || !readable(record, 1) {
        return None;
    }
    let len: usize = match ptr::read_unaligned(record) & 0x07 {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => return None,
    };
    let need = 1usize.checked_add(len)?;
    if need > limit - start || !readable(record, need) {
        return None;
    }
    let payload = record.add(1);
    let mut guid = [0u8; 16];
    match len {
        2 => {
            let short = u16::from_be_bytes([
                ptr::read_unaligned(payload),
                ptr::read_unaligned(payload.add(1)),
            ]) as u32;
            guid = BT_BASE_UUID;
            guid[0..4].copy_from_slice(&short.to_le_bytes());
        }
        4 => {
            let val = u32::from_be_bytes([
                ptr::read_unaligned(payload),
                ptr::read_unaligned(payload.add(1)),
                ptr::read_unaligned(payload.add(2)),
                ptr::read_unaligned(payload.add(3)),
            ]);
            guid = BT_BASE_UUID;
            guid[0..4].copy_from_slice(&val.to_le_bytes());
        }
        16 => {
            let mut raw = [0u8; 16];
            for (i, slot) in raw.iter_mut().enumerate() {
                *slot = ptr::read_unaligned(payload.add(i));
            }
            let d1 = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let d2 = u16::from_be_bytes([raw[4], raw[5]]);
            let d3 = u16::from_be_bytes([raw[6], raw[7]]);
            guid[0..4].copy_from_slice(&d1.to_le_bytes());
            guid[4..6].copy_from_slice(&d2.to_le_bytes());
            guid[6..8].copy_from_slice(&d3.to_le_bytes());
            guid[8..16].copy_from_slice(&raw[8..16]);
        }
        _ => {}
    }
    Some(guid)
}

/// Computes `(record_byte_len, next_record_opt)` for one SDP service record
/// (`SEQUENCE` or `ALTERNATIVE`, size descriptor 5..=7) within `[cur, end)`.
/// Matches `bluetoothapis.dll` helper `0x180004af0`.
unsafe fn sdp_record_span(cur: usize, end: usize) -> Option<(DWORD, Option<usize>)> {
    if cur == 0 || cur >= end {
        return None;
    }
    let rec = cur as *const u8;
    if !readable(rec, 1) {
        return None;
    }
    let hdr = ptr::read_unaligned(rec);
    let ty = hdr >> 3;
    if ty != SDP_TYPE_SEQUENCE as u8 && ty != SDP_TYPE_ALTERNATIVE as u8 {
        return None;
    }
    let size_desc = hdr & 0x07;
    if !(5..=7).contains(&size_desc) {
        return None;
    }
    let (hdr_len, payload_len, _) = sdp_elem_bounds(rec, end as *const u8)?;
    let total = hdr_len.checked_add(payload_len)?;
    let next = cur.checked_add(total)?;
    if next > end {
        return None;
    }
    let total_u32 = u32::try_from(total).ok()?;
    let next_opt = if next == end { None } else { Some(next) };
    Some((total_u32, next_opt))
}

/// Validates that an SDP `LanguageBaseAttributeIDList` sequence consists of
/// one or more complete 3-element triples (matching `0x180004c2a`..`0x180004cc9`).
unsafe fn validate_lang_base_triples(val_ptr: *const u8, val_end: *const u8) -> bool {
    let Some((inner_start, inner_len)) = sdp_inner(val_ptr, val_end) else {
        return false;
    };
    let inner_end = inner_start + inner_len;
    if inner_len == 0 {
        return false;
    }
    let mut cur = inner_start;
    let mut triples = 0usize;
    while cur < inner_end {
        let mut p = cur;
        for _ in 0..3 {
            let Some(next) = sdp_next(p as *const u8, inner_end as *const u8) else {
                return false;
            };
            if next <= p {
                return false;
            }
            p = next;
        }
        cur = p;
        triples += 1;
    }
    triples > 0 && cur == inner_end
}

/// Parses one raw SDP service record into a `BluetoothServiceInfo` buffer.
/// Matches `BluetoothFindNextService` (`0x180008ea0`) + attribute callback (`0x180004bb0`).
unsafe fn parse_service_record_into(
    rec_ptr: *const u8,
    rec_len: DWORD,
    out_info: *mut BluetoothServiceInfo,
) -> bool {
    let mut info = std::mem::zeroed::<BluetoothServiceInfo>();
    info.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;
    info.p_raw_record = rec_ptr;
    info.cb_raw_record = rec_len;

    let mut root = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0u8; 16],
    };
    if BluetoothSdpGetElementData(rec_ptr, rec_len, &mut root) != ERROR_SUCCESS {
        return false;
    }
    if root.type_ != SDP_TYPE_SEQUENCE && root.type_ != SDP_TYPE_ALTERNATIVE {
        return false;
    }

    let seq_ptr = usize::from_ne_bytes(root.data[0..8].try_into().unwrap()) as *const u8;
    let seq_len = u32::from_ne_bytes(root.data[8..12].try_into().unwrap());
    let lang_base = super::strings::language_base(rec_ptr, rec_len)
        .map(|(base, _)| base as u32)
        .unwrap_or(0x0100);

    let mut cursor: HANDLE = ptr::null_mut();
    loop {
        let mut id_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res = BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut id_elem);
        if res == ERROR_NO_MORE_ITEMS {
            break;
        }
        if res != ERROR_SUCCESS
            || id_elem.type_ != SDP_TYPE_UINT
            || id_elem.specific_type != SDP_ST_UINT16
        {
            set_last_error(ERROR_INVALID_DATA);
            return false;
        }
        let attr_id = u16::from_ne_bytes([id_elem.data[0], id_elem.data[1]]) as u32;

        let val_start = cursor as usize;
        let mut val_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res = BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut val_elem);
        let val_end = cursor as usize;
        if res != ERROR_SUCCESS || val_end <= val_start {
            set_last_error(ERROR_INVALID_DATA);
            return false;
        }
        let val_ptr = val_start as *const u8;
        let val_len = (val_end - val_start) as DWORD;
        let hdr_type = ptr::read_unaligned(val_ptr) & SDP_HEADER_TYPE_MASK;

        match attr_id {
            0x0000 => {
                if hdr_type == SDP_HEADER_UINT {
                    if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                        info.ul_record_handle = v;
                        info.dw_valid_fields |= 1 << 0;
                    }
                }
            }
            0x0001 => {
                if hdr_type == SDP_HEADER_SEQUENCE {
                    info.p_class_id_list = val_ptr;
                    info.dw_valid_fields |= 1 << 1;
                }
            }
            0x0002 => {
                if hdr_type == SDP_HEADER_UINT {
                    if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                        info.ul_record_state = v;
                        info.dw_valid_fields |= 1 << 2;
                    }
                }
            }
            0x0003 => {
                if hdr_type == SDP_HEADER_UUID {
                    if let Some(g) = sdp_decode_uuid(val_ptr, val_end as *const u8) {
                        info.guid_service_id = g;
                        info.dw_valid_fields |= 1 << 3;
                    }
                }
            }
            0x0004 => {
                if hdr_type == SDP_HEADER_SEQUENCE || hdr_type == SDP_HEADER_ALTERNATIVE {
                    info.p_protocol_list = val_ptr;
                    info.cb_protocol_list = val_len;
                    info.dw_valid_fields |= 1 << 4;
                }
            }
            0x0005 => {
                if hdr_type == SDP_HEADER_SEQUENCE {
                    info.p_browse_group_list = val_ptr;
                    info.cb_browse_group_list = val_len;
                    info.dw_valid_fields |= 1 << 5;
                }
            }
            0x0006 => {
                if hdr_type == SDP_HEADER_SEQUENCE {
                    if !validate_lang_base_triples(val_ptr, val_end as *const u8) {
                        set_last_error(ERROR_INVALID_DATA);
                        return false;
                    }
                    info.p_lang_base_list = val_ptr;
                    info.cb_lang_base_list = val_len;
                    info.dw_valid_fields |= 1 << 6;
                }
            }
            0x0007 => {
                if hdr_type == SDP_HEADER_UINT {
                    if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                        info.ul_time_to_live = v;
                        info.dw_valid_fields |= 1 << 7;
                    }
                }
            }
            0x0008 => {
                if hdr_type == SDP_HEADER_UINT {
                    if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                        info.ul_availability = v;
                        info.dw_valid_fields |= 1 << 8;
                    }
                }
            }
            0x0009 => {
                if hdr_type == SDP_HEADER_SEQUENCE {
                    info.p_profile_desc_list = val_ptr;
                    info.cb_profile_desc_list = val_len;
                    info.dw_valid_fields |= 1 << 9;
                }
            }
            0x000A => {
                if hdr_type == SDP_HEADER_URL {
                    info.p_doc_url = val_ptr;
                    info.cb_doc_url = val_len;
                    info.dw_valid_fields |= 1 << 10;
                }
            }
            0x000B => {
                if hdr_type == SDP_HEADER_URL {
                    info.p_client_exec_url = val_ptr;
                    info.cb_client_exec_url = val_len;
                    info.dw_valid_fields |= 1 << 11;
                }
            }
            0x000C => {
                if hdr_type == SDP_HEADER_URL {
                    info.p_icon_url = val_ptr;
                    info.cb_icon_url = val_len;
                    info.dw_valid_fields |= 1 << 12;
                }
            }
            0x000D => {}
            id if id == lang_base => {
                let mut cch: u32 = info.sz_name.len() as u32;
                if BluetoothSdpGetString(
                    rec_ptr,
                    rec_len,
                    ptr::null(),
                    0,
                    info.sz_name.as_mut_ptr(),
                    &mut cch,
                ) == ERROR_SUCCESS
                {
                    info.dw_valid_fields |= 1 << 30;
                } else {
                    info.sz_name[0] = 0;
                }
            }
            id if id == lang_base.wrapping_add(1) => {
                let mut cch: u32 = info.sz_description.len() as u32;
                if BluetoothSdpGetString(
                    rec_ptr,
                    rec_len,
                    ptr::null(),
                    1,
                    info.sz_description.as_mut_ptr(),
                    &mut cch,
                ) == ERROR_SUCCESS
                {
                    info.dw_valid_fields |= 1 << 29;
                } else {
                    info.sz_description[0] = 0;
                }
            }
            id if id == lang_base.wrapping_add(2) => {
                let mut cch: u32 = info.sz_provider_name.len() as u32;
                if BluetoothSdpGetString(
                    rec_ptr,
                    rec_len,
                    ptr::null(),
                    2,
                    info.sz_provider_name.as_mut_ptr(),
                    &mut cch,
                ) == ERROR_SUCCESS
                {
                    info.dw_valid_fields |= 1 << 28;
                } else {
                    info.sz_provider_name[0] = 0;
                }
            }
            _ => {
                info.dw_valid_fields |= 1 << 31;
            }
        }
    }

    ptr::write_unaligned(out_info, info);
    true
}

// ---------------------------------------------------------------------------
// Opaque service-find handle table
// ---------------------------------------------------------------------------

struct ServiceFindCursor {
    // Own the allocation for the lifetime of all returned attribute pointers.
    _blob: Vec<u8>,
    cur: Option<usize>,
    end: usize,
}

static SERVICE_CURSORS: OnceLock<Mutex<HashMap<usize, ServiceFindCursor>>> = OnceLock::new();
static NEXT_SERVICE_HANDLE: AtomicUsize = AtomicUsize::new(0x000B_9001);

fn service_cursors() -> &'static Mutex<HashMap<usize, ServiceFindCursor>> {
    SERVICE_CURSORS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn load_device_sdp_blob(addr: u64) -> Result<Vec<u8>, DWORD> {
    let key_path = format!("{BTH_DEVICES_KEY_PREFIX}\\{}", format_bth_addr_key(addr));
    let Some(hkey) = reg_open_hklm(&key_path, KEY_READ) else {
        return Err(ERROR_NOT_FOUND);
    };
    let blob = reg_query_binary(hkey, "CachedServices")
        .or_else(|| reg_query_binary(hkey, "DynamicCachedServices"));
    RegCloseKey(hkey);
    blob.ok_or(ERROR_NO_MORE_ITEMS)
}

// ---------------------------------------------------------------------------
// 1. SDP Service Enumeration APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothFindFirstService(
    search_params: *const BluetoothServiceSearchParams,
    service_info: *mut BluetoothServiceInfo,
) -> HANDLE {
    BluetoothFindFirstServiceEx(search_params, service_info, 2)
}

pub unsafe extern "win64" fn BluetoothFindFirstServiceEx(
    search_params: *const BluetoothServiceSearchParams,
    service_info: *mut BluetoothServiceInfo,
    dw_flags: DWORD,
) -> HANDLE {
    if dw_flags > 3 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if !readable(
        search_params.cast::<u8>(),
        BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE as usize,
    ) || !writable(
        service_info.cast::<u8>(),
        BLUETOOTH_SERVICE_INFO_SIZE as usize,
    ) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let sp = ptr::read_unaligned(search_params);
    let info_size = ptr::read_unaligned(service_info.cast::<DWORD>());
    if sp.dw_size != BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE || info_size != BLUETOOTH_SERVICE_INFO_SIZE
    {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    if sp.pbdi.is_null() || !readable(sp.pbdi.cast::<u8>(), 0x10) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if !sp.h_radio.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return ptr::null_mut();
    }
    // dwFlags == 1 requests a live over-the-air inquiry bypassing cache; no physical radio exists.
    if dw_flags == 1 {
        set_last_error(ERROR_NO_MORE_ITEMS);
        return ptr::null_mut();
    }

    let addr = ptr::read_unaligned(sp.pbdi.cast::<u8>().add(0x08).cast::<u64>());
    let blob = match load_device_sdp_blob(addr) {
        Ok(b) => b,
        Err(err) => {
            set_last_error(err);
            return ptr::null_mut();
        }
    };

    if blob.is_empty() {
        set_last_error(ERROR_INVALID_DATA);
        return ptr::null_mut();
    }
    let heap_buf = blob.as_ptr();
    let buf_start = heap_buf as usize;
    let buf_end = buf_start + blob.len();

    let hdr = ptr::read_unaligned(heap_buf);
    if (hdr & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE {
        set_last_error(ERROR_INVALID_DATA);
        return ptr::null_mut();
    }
    let Some((inner_start, inner_len)) = sdp_inner(heap_buf, buf_end as *const u8) else {
        set_last_error(ERROR_INVALID_DATA);
        return ptr::null_mut();
    };
    if inner_len == 0 {
        set_last_error(ERROR_NO_MORE_ITEMS);
        return ptr::null_mut();
    }
    let inner_end = inner_start + inner_len;
    let Some((first_len, next_opt)) = sdp_record_span(inner_start, inner_end) else {
        set_last_error(ERROR_INVALID_DATA);
        return ptr::null_mut();
    };
    if !parse_service_record_into(inner_start as *const u8, first_len, service_info) {
        return ptr::null_mut();
    }

    let handle = NEXT_SERVICE_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    }
    service_cursors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            handle,
            ServiceFindCursor {
                _blob: blob,
                cur: next_opt,
                end: inner_end,
            },
        );
    set_last_error(ERROR_SUCCESS);
    handle as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextService(
    h_find: HANDLE,
    service_info: *mut BluetoothServiceInfo,
) -> BOOL {
    if h_find.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(
        service_info.cast::<u8>(),
        BLUETOOTH_SERVICE_INFO_SIZE as usize,
    ) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if ptr::read_unaligned(service_info.cast::<DWORD>()) != BLUETOOTH_SERVICE_INFO_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return FALSE;
    }

    let key = h_find as usize;
    // No guest callbacks during parsing. Serialize advance and close so that
    // a concurrent close cannot free the record between decoding and publish.
    let mut reg = service_cursors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cursor) = reg.get_mut(&key) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let (cur_opt, end) = (cursor.cur, cursor.end);
    let Some(cur) = cur_opt else {
        set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    let Some((rec_len, next_opt)) = sdp_record_span(cur, end) else {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    };
    if !parse_service_record_into(cur as *const u8, rec_len, service_info) {
        return FALSE;
    }

    cursor.cur = next_opt;
    TRUE
}

pub unsafe extern "win64" fn BluetoothFindServiceClose(h_find: HANDLE) -> BOOL {
    if h_find.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = service_cursors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h_find as usize));
    let Some(_) = removed else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    TRUE
}

// ---------------------------------------------------------------------------
// 2. SDP PnP Information & Service Group Priority
// ---------------------------------------------------------------------------

unsafe fn scan_pnp_attributes(rec_ptr: *const u8, rec_len: DWORD, out: &mut BthpPnpInfo) {
    let mut root = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0u8; 16],
    };
    if BluetoothSdpGetElementData(rec_ptr, rec_len, &mut root) != ERROR_SUCCESS {
        return;
    }
    if root.type_ != SDP_TYPE_SEQUENCE && root.type_ != SDP_TYPE_ALTERNATIVE {
        return;
    }
    let seq_ptr = usize::from_ne_bytes(root.data[0..8].try_into().unwrap()) as *const u8;
    let seq_len = u32::from_ne_bytes(root.data[8..12].try_into().unwrap());
    let mut cursor: HANDLE = ptr::null_mut();

    loop {
        let mut id_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res = BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut id_elem);
        if res != ERROR_SUCCESS
            || id_elem.type_ != SDP_TYPE_UINT
            || id_elem.specific_type != SDP_ST_UINT16
        {
            break;
        }
        let attr_id = u16::from_ne_bytes([id_elem.data[0], id_elem.data[1]]);

        let val_start = cursor as usize;
        let mut val_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res = BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut val_elem);
        let val_end = cursor as usize;
        if res != ERROR_SUCCESS || val_end <= val_start {
            break;
        }
        let val_ptr = val_start as *const u8;
        match attr_id {
            0x0201 => {
                if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                    out.vendor_id = v as u16;
                    out.dw_valid_flags |= 0x01;
                }
            }
            0x0202 => {
                if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                    out.product_id = v as u16;
                    out.dw_valid_flags |= 0x02;
                }
            }
            0x0204 => {
                if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                    if (v as u8) != 0 {
                        out.dw_valid_flags |= 0x08;
                    }
                }
            }
            0x0205 => {
                if let Some(v) = sdp_uint_u32(val_ptr, val_end as *const u8) {
                    out.vendor_id_source = v as u16;
                    out.dw_valid_flags |= 0x04;
                }
            }
            _ => {}
        }
    }
}

pub unsafe extern "win64" fn BthpFindPnpInfo(
    h_radio: HANDLE,
    pbdi: *const BluetoothDeviceInfo,
    p_pnp_info: *mut BthpPnpInfo,
    f_use_cache: BOOL,
) {
    if !readable(pbdi.cast::<u8>(), 0x10)
        || !writable(p_pnp_info.cast::<u8>(), BTHP_PNP_INFO_SIZE as usize)
    {
        return;
    }
    let sp = BluetoothServiceSearchParams {
        dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
        _pad0: 0,
        pbdi,
        h_radio,
        f_issue_inquiry: 0,
        _pad1: 0,
    };
    let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
    svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;
    let flags = if f_use_cache != 0 { 0 } else { 2 };
    let h_svc = BluetoothFindFirstServiceEx(&sp, &mut svc, flags);
    if h_svc.is_null() {
        return;
    }

    let mut pnp = ptr::read_unaligned(p_pnp_info);
    let mut found = false;
    loop {
        let mut class_guid = [0u8; 16];
        let h_cls = BluetoothFindFirstClassId(
            (&svc as *const BluetoothServiceInfo).cast::<c_void>(),
            &mut class_guid,
        );
        if !h_cls.is_null() {
            loop {
                if class_guid == PNP_INFO_SERVICE_UUID {
                    scan_pnp_attributes(svc.p_raw_record, svc.cb_raw_record, &mut pnp);
                    if (pnp.dw_valid_flags & 0x0F) == 0x0F {
                        found = true;
                        break;
                    }
                    pnp.dw_valid_flags = 0;
                }
                if BluetoothFindNextClassId(h_cls, &mut class_guid) == FALSE {
                    break;
                }
            }
            BluetoothFindClassIdClose(h_cls);
        }
        if found || BluetoothFindNextService(h_svc, &mut svc) == FALSE {
            break;
        }
    }
    BluetoothFindServiceClose(h_svc);
    ptr::write_unaligned(p_pnp_info, pnp);
}

fn parse_multi_sz(raw: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for pair in raw.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            if cur.is_empty() {
                break;
            }
            out.push(String::from_utf16_lossy(&cur));
            cur.clear();
        } else {
            cur.push(u);
        }
    }
    out
}

pub unsafe extern "win64" fn BthpIsTopOfServiceGroup(
    h_radio: HANDLE,
    pbdi: *const BluetoothDeviceInfo,
    p_guid_service: *const [u8; 16],
) -> u8 {
    let Some(target_guid) = read_guest_guid(p_guid_service) else {
        return 0;
    };
    let target_str = format_guid_braced(&target_guid);
    let Some(hkey) = reg_open_hklm(BTH_SERVICE_GROUPS_KEY, KEY_READ) else {
        return 1;
    };

    let mut num_vals: DWORD = 0;
    let mut max_name_cch: DWORD = 0;
    let mut max_data_cb: DWORD = 0;
    let qrc = RegQueryInfoKeyW(
        hkey,
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        &mut num_vals,
        &mut max_name_cch,
        &mut max_data_cb,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    if qrc != ERROR_SUCCESS || num_vals == 0 || max_data_cb > 1024 * 1024 {
        RegCloseKey(hkey);
        return 1;
    }

    let mut name_buf = vec![0u16; (max_name_cch as usize).saturating_add(2).max(16)];
    let mut data_buf = vec![0u8; (max_data_cb as usize).max(4)];
    let mut is_top: u8 = 1;

    for idx in 0..num_vals {
        let mut cch = name_buf.len() as DWORD;
        let mut cb = data_buf.len() as DWORD;
        let mut ty: DWORD = 0;
        let erc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut cch,
            ptr::null_mut(),
            &mut ty,
            data_buf.as_mut_ptr(),
            &mut cb,
        );
        if erc != ERROR_SUCCESS || ty != REG_MULTI_SZ {
            continue;
        }
        let members = parse_multi_sz(&data_buf[..cb as usize]);
        let Some(my_rank) = members
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&target_str))
        else {
            continue;
        };

        if pbdi.is_null() || !readable(pbdi.cast::<u8>(), 0x10) {
            continue;
        }
        let sp = BluetoothServiceSearchParams {
            dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
            _pad0: 0,
            pbdi,
            h_radio,
            f_issue_inquiry: 0,
            _pad1: 0,
        };
        let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
        svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;
        let h_svc = BluetoothFindFirstServiceEx(&sp, &mut svc, 2);
        if h_svc.is_null() {
            continue;
        }
        loop {
            let mut class_guid = [0u8; 16];
            let h_cls = BluetoothFindFirstClassId(
                (&svc as *const BluetoothServiceInfo).cast::<c_void>(),
                &mut class_guid,
            );
            if !h_cls.is_null() {
                BluetoothFindClassIdClose(h_cls);
                if class_guid != target_guid {
                    let other_str = format_guid_braced(&class_guid);
                    if let Some(other_rank) = members
                        .iter()
                        .position(|m| m.eq_ignore_ascii_case(&other_str))
                    {
                        if other_rank < my_rank {
                            is_top = 0;
                            break;
                        }
                    }
                }
            }
            if BluetoothFindNextService(h_svc, &mut svc) == FALSE {
                break;
            }
        }
        BluetoothFindServiceClose(h_svc);
        if is_top == 0 {
            break;
        }
    }

    RegCloseKey(hkey);
    is_top
}

// ---------------------------------------------------------------------------
// 3. Installed Remote Services Enumeration & Service State
// ---------------------------------------------------------------------------

struct InstalledServiceRecord {
    guid: [u8; 16],
    record_handle: DWORD,
    name: Vec<WCHAR>,
}

unsafe fn find_sdp_meta_for_guid(
    pbdi: *const BluetoothDeviceInfo,
    target_guid: &[u8; 16],
) -> (DWORD, Vec<WCHAR>) {
    let sp = BluetoothServiceSearchParams {
        dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
        _pad0: 0,
        pbdi,
        h_radio: ptr::null_mut(),
        f_issue_inquiry: 0,
        _pad1: 0,
    };
    let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
    svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;
    let h_svc = BluetoothFindFirstServiceEx(&sp, &mut svc, 0);
    if h_svc.is_null() {
        return (0, Vec::new());
    }
    let mut found = (0u32, Vec::new());
    loop {
        let mut class_guid = [0u8; 16];
        let h_cls = BluetoothFindFirstClassId(
            (&svc as *const BluetoothServiceInfo).cast::<c_void>(),
            &mut class_guid,
        );
        if !h_cls.is_null() {
            BluetoothFindClassIdClose(h_cls);
            if &class_guid == target_guid {
                let handle = if (svc.dw_valid_fields & 1) != 0 {
                    svc.ul_record_handle
                } else {
                    0
                };
                let name = if (svc.dw_valid_fields & (1 << 30)) != 0 {
                    let end = svc.sz_name.iter().position(|&c| c == 0).unwrap_or(248);
                    svc.sz_name[..end].to_vec()
                } else {
                    Vec::new()
                };
                found = (handle, name);
                break;
            }
        }
        if BluetoothFindNextService(h_svc, &mut svc) == FALSE {
            break;
        }
    }
    BluetoothFindServiceClose(h_svc);
    found
}

unsafe fn collect_installed_services(
    pbdi: *const BluetoothDeviceInfo,
    with_meta: bool,
) -> Result<Vec<InstalledServiceRecord>, DWORD> {
    let addr = ptr::read_unaligned(pbdi.cast::<u8>().add(0x08).cast::<u64>());
    let dev_path = format!("{BTH_DEVICES_KEY_PREFIX}\\{}", format_bth_addr_key(addr));
    let Some(h_dev) = reg_open_hklm(&dev_path, KEY_READ) else {
        return Err(ERROR_NOT_FOUND);
    };
    RegCloseKey(h_dev);

    let svcs_path = format!("{dev_path}\\Services");
    let Some(h_svcs) = reg_open_hklm(&svcs_path, KEY_READ) else {
        return Ok(Vec::new());
    };
    let subkeys = reg_enum_subkeys(h_svcs);
    RegCloseKey(h_svcs);

    let mut records = Vec::new();
    for sk in subkeys {
        let Some(guid) = parse_guid_braced(&sk) else {
            continue;
        };
        let mut record_handle = 0u32;
        let mut name = Vec::new();
        if with_meta {
            let item_path = format!("{svcs_path}\\{sk}");
            if let Some(h_item) = reg_open_hklm(&item_path, KEY_READ) {
                record_handle = reg_query_dword(h_item, "RecordHandle").unwrap_or(0);
                name = reg_query_sz_units(h_item, "Name").unwrap_or_default();
                RegCloseKey(h_item);
            }
            if record_handle == 0 || name.is_empty() {
                let (sdp_handle, sdp_name) = find_sdp_meta_for_guid(pbdi, &guid);
                if record_handle == 0 {
                    record_handle = sdp_handle;
                }
                if name.is_empty() {
                    name = sdp_name;
                }
            }
        }
        records.push(InstalledServiceRecord {
            guid,
            record_handle,
            name,
        });
    }
    Ok(records)
}

pub unsafe extern "win64" fn BluetoothEnumerateInstalledServices(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    pc_service_inout: *mut DWORD,
    p_guid_services: *mut [u8; 16],
) -> DWORD {
    if !readable(pbtdi.cast::<u8>(), 0x10) || !writable(pc_service_inout.cast::<u8>(), 4) {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let records = match collect_installed_services(pbtdi, false) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let total = records.len() as DWORD;
    if p_guid_services.is_null() {
        ptr::write_unaligned(pc_service_inout, total);
        return if total == 0 {
            ERROR_SUCCESS
        } else {
            ERROR_MORE_DATA
        };
    }
    if total == 0 {
        ptr::write_unaligned(pc_service_inout, 0);
        return ERROR_SUCCESS;
    }
    let cap = ptr::read_unaligned(pc_service_inout);
    let copy_count = cap.min(total) as usize;
    if copy_count > 0 {
        let Some(byte_len) = copy_count.checked_mul(16) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !writable(p_guid_services.cast::<u8>(), byte_len) {
            return ERROR_INVALID_PARAMETER;
        }
        for (i, rec) in records.iter().take(copy_count).enumerate() {
            ptr::write_unaligned(p_guid_services.add(i), rec.guid);
        }
    }
    ptr::write_unaligned(pc_service_inout, total);
    if cap < total {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn BluetoothEnumerateInstalledServicesEx(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    pc_service_inout: *mut DWORD,
    p_service_info: *mut BluetoothInstalledServiceInfo,
) -> DWORD {
    if !readable(pbtdi.cast::<u8>(), 0x10) || !writable(pc_service_inout.cast::<u8>(), 4) {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let records = match collect_installed_services(pbtdi, true) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let total = records.len() as DWORD;
    if p_service_info.is_null() {
        ptr::write_unaligned(pc_service_inout, total);
        return if total == 0 {
            ERROR_SUCCESS
        } else {
            ERROR_MORE_DATA
        };
    }
    if total == 0 {
        ptr::write_unaligned(pc_service_inout, 0);
        return ERROR_SUCCESS;
    }
    let cap = ptr::read_unaligned(pc_service_inout);
    let copy_count = cap.min(total) as usize;
    if copy_count > 0 {
        let Some(byte_len) = copy_count.checked_mul(BLUETOOTH_INSTALLED_SERVICE_INFO_SIZE as usize)
        else {
            return ERROR_INVALID_PARAMETER;
        };
        if !writable(p_service_info.cast::<u8>(), byte_len) {
            return ERROR_INVALID_PARAMETER;
        }
        for (i, rec) in records.iter().take(copy_count).enumerate() {
            let mut entry = BluetoothInstalledServiceInfo {
                guid_service: rec.guid,
                ul_record_handle: rec.record_handle,
                sz_service_name: [0; 256],
            };
            write_wide_fixed(entry.sz_service_name.as_mut_ptr(), 256, &rec.name);
            ptr::write_unaligned(p_service_info.add(i), entry);
        }
    }
    ptr::write_unaligned(pc_service_inout, total);
    if cap < total {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn BluetoothSetServiceState(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    p_guid_service: *const [u8; 16],
    dw_service_flags: DWORD,
) -> DWORD {
    if p_guid_service.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    BthpSetServiceState(
        h_radio,
        pbtdi,
        0,
        p_guid_service,
        dw_service_flags,
        ptr::null(),
        0,
        0,
        1,
    )
}

pub unsafe extern "win64" fn BluetoothSetServiceStateEx(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    ul_record_handle: DWORD,
    dw_service_flags: DWORD,
    p_reserved: *const c_void,
) -> DWORD {
    BthpSetServiceState(
        h_radio,
        pbtdi,
        ul_record_handle,
        ptr::null(),
        dw_service_flags,
        p_reserved,
        0,
        0,
        1,
    )
}

pub unsafe extern "win64" fn BthpSetServiceState(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    ul_record_handle: DWORD,
    p_guid_service: *const [u8; 16],
    dw_service_flags: DWORD,
    p_reserved: *const c_void,
    b_check_service_group: u8,
    b_check_restriction: u8,
    b_force_uninstall: u8,
) -> DWORD {
    BthpSetServiceStateEx(
        h_radio,
        pbtdi,
        ul_record_handle,
        p_guid_service,
        dw_service_flags,
        p_reserved,
        b_check_service_group,
        b_check_restriction,
        b_force_uninstall,
        0,
    )
}

pub unsafe extern "win64" fn BthpSetServiceStateEx(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    ul_record_handle: DWORD,
    p_guid_service: *const [u8; 16],
    dw_service_flags: DWORD,
    _p_reserved: *const c_void,
    b_check_service_group: u8,
    b_check_restriction: u8,
    _b_force_uninstall: u8,
    _b_quiet: u8,
) -> DWORD {
    if !readable(pbtdi.cast::<u8>(), 0x10) {
        return ERROR_INVALID_PARAMETER;
    }
    if (dw_service_flags & !BLUETOOTH_SERVICE_ENABLE) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let want_guid = if p_guid_service.is_null() {
        None
    } else {
        match read_guest_guid(p_guid_service) {
            Some(g) => Some(g),
            None => return ERROR_INVALID_PARAMETER,
        }
    };
    if want_guid.is_none() && ul_record_handle == 0 {
        return ERROR_INVALID_PARAMETER;
    }

    let addr = ptr::read_unaligned(pbtdi.cast::<u8>().add(0x08).cast::<u64>());
    let dev_path = format!("{BTH_DEVICES_KEY_PREFIX}\\{}", format_bth_addr_key(addr));
    let svcs_path = format!("{dev_path}\\Services");

    if dw_service_flags == BLUETOOTH_SERVICE_DISABLE {
        let Some(h_svcs) = reg_open_hklm(&svcs_path, KEY_ALL_ACCESS) else {
            return ERROR_SERVICE_DOES_NOT_EXIST;
        };
        let target_key = if let Some(g) = want_guid {
            Some(format_guid_braced(&g))
        } else {
            let mut found = None;
            for sk in reg_enum_subkeys(h_svcs) {
                let item_path = format!("{svcs_path}\\{sk}");
                let mut rec_h = 0u32;
                if let Some(h_item) = reg_open_hklm(&item_path, KEY_READ) {
                    rec_h = reg_query_dword(h_item, "RecordHandle").unwrap_or(0);
                    RegCloseKey(h_item);
                }
                if rec_h == 0 {
                    if let Some(g) = parse_guid_braced(&sk) {
                        rec_h = find_sdp_meta_for_guid(pbtdi, &g).0;
                    }
                }
                if rec_h == ul_record_handle {
                    found = Some(sk);
                    break;
                }
            }
            found
        };
        let rc = match target_key {
            Some(sk) => {
                let wsk = wide_z(&sk);
                if RegDeleteKeyW(h_svcs, wsk.as_ptr()) == ERROR_SUCCESS {
                    ERROR_SUCCESS
                } else {
                    ERROR_SERVICE_DOES_NOT_EXIST
                }
            }
            None => ERROR_SERVICE_DOES_NOT_EXIST,
        };
        RegCloseKey(h_svcs);
        return rc;
    }

    // Enable path: locate the matching service in the device's SDP records.
    let sp = BluetoothServiceSearchParams {
        dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
        _pad0: 0,
        pbdi: pbtdi,
        h_radio: ptr::null_mut(),
        f_issue_inquiry: 0,
        _pad1: 0,
    };
    let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
    svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;
    let h_svc = BluetoothFindFirstServiceEx(&sp, &mut svc, 2);
    if h_svc.is_null() {
        return ERROR_SERVICE_DOES_NOT_EXIST;
    }

    let mut matched: Option<([u8; 16], DWORD, Vec<WCHAR>)> = None;
    loop {
        let mut class_guid = [0u8; 16];
        let h_cls = BluetoothFindFirstClassId(
            (&svc as *const BluetoothServiceInfo).cast::<c_void>(),
            &mut class_guid,
        );
        if !h_cls.is_null() {
            BluetoothFindClassIdClose(h_cls);
            let is_match = match want_guid {
                Some(ref g) => &class_guid == g,
                None => (svc.dw_valid_fields & 1) != 0 && svc.ul_record_handle == ul_record_handle,
            };
            if is_match {
                let rec_h = if (svc.dw_valid_fields & 1) != 0 {
                    svc.ul_record_handle
                } else {
                    ul_record_handle
                };
                let name = if (svc.dw_valid_fields & (1 << 30)) != 0 {
                    let end = svc.sz_name.iter().position(|&c| c == 0).unwrap_or(248);
                    svc.sz_name[..end].to_vec()
                } else {
                    Vec::new()
                };
                matched = Some((class_guid, rec_h, name));
                break;
            }
        }
        if BluetoothFindNextService(h_svc, &mut svc) == FALSE {
            break;
        }
    }
    BluetoothFindServiceClose(h_svc);

    let Some((guid, rec_h, name)) = matched else {
        return ERROR_SERVICE_DOES_NOT_EXIST;
    };

    if b_check_service_group != 0 && BthpIsTopOfServiceGroup(ptr::null_mut(), pbtdi, &guid) == 0 {
        return ERROR_SERVICE_DISABLED;
    }
    if b_check_restriction != 0 && BthpCheckForUnsupportedGuid(guid.as_ptr()) != FALSE {
        return ERROR_SERVICE_DISABLED;
    }

    let item_path = format!("{svcs_path}\\{}", format_guid_braced(&guid));
    let h_item = match reg_create_hklm(&item_path, KEY_ALL_ACCESS) {
        Ok(h) => h,
        Err(rc) => return rc,
    };
    let rc1 = reg_set_dword(h_item, "RecordHandle", rec_h);
    let rc2 = reg_set_sz_units(h_item, "Name", &name);
    RegCloseKey(h_item);
    if rc1 != ERROR_SUCCESS {
        rc1
    } else {
        rc2
    }
}

pub unsafe extern "win64" fn BthpCleanupDeviceRemoteServices(pbdi: *const BluetoothDeviceInfo) {
    if !readable(pbdi.cast::<u8>(), 0x10) {
        return;
    }
    let mut count: DWORD = 0;
    let rc = BluetoothEnumerateInstalledServicesEx(
        ptr::null_mut(),
        pbdi,
        &mut count,
        ptr::null_mut(),
    );
    if rc != ERROR_MORE_DATA || count == 0 {
        return;
    }
    let mut list = vec![
        BluetoothInstalledServiceInfo {
            guid_service: [0; 16],
            ul_record_handle: 0,
            sz_service_name: [0; 256],
        };
        count as usize
    ];
    let rc2 = BluetoothEnumerateInstalledServicesEx(
        ptr::null_mut(),
        pbdi,
        &mut count,
        list.as_mut_ptr(),
    );
    if rc2 != ERROR_SUCCESS && rc2 != ERROR_MORE_DATA {
        return;
    }
    for item in list.iter().take(count as usize) {
        let _ = BthpSetServiceState(
            ptr::null_mut(),
            pbdi,
            item.ul_record_handle,
            &item.guid_service,
            BLUETOOTH_SERVICE_DISABLE,
            ptr::null(),
            0,
            0,
            1,
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Local Services & VCOM Management APIs
// ---------------------------------------------------------------------------

unsafe fn collect_local_services() -> Vec<BluetoothLocalServiceEntry> {
    let Some(h_root) = reg_open_hklm(BTH_LOCAL_SERVICES_KEY, KEY_READ) else {
        return Vec::new();
    };
    let guid_keys = reg_enum_subkeys(h_root);
    RegCloseKey(h_root);

    let mut entries = Vec::new();
    for g_str in guid_keys {
        let Some(guid) = parse_guid_braced(&g_str) else {
            continue;
        };
        let g_path = format!("{BTH_LOCAL_SERVICES_KEY}\\{g_str}");
        let Some(h_g) = reg_open_hklm(&g_path, KEY_READ) else {
            continue;
        };
        let inst_keys = reg_enum_subkeys(h_g);
        RegCloseKey(h_g);

        let mut enabled_count: DWORD = 0;
        for inst in inst_keys {
            if inst.parse::<u32>().is_err() {
                continue;
            }
            let inst_path = format!("{g_path}\\{inst}");
            if let Some(h_inst) = reg_open_hklm(&inst_path, KEY_READ) {
                if reg_query_dword(h_inst, "Enabled").unwrap_or(0) != 0 {
                    enabled_count = enabled_count.saturating_add(1);
                }
                RegCloseKey(h_inst);
            }
        }
        if enabled_count > 0 {
            entries.push(BluetoothLocalServiceEntry {
                guid_service: guid,
                ul_instance_count: enabled_count,
            });
        }
    }
    entries.sort_by_key(|e| e.guid_service);
    entries
}

pub unsafe extern "win64" fn BluetoothEnumerateLocalServices(
    h_radio: HANDLE,
    pc_services_inout: *mut DWORD,
    p_services: *mut BluetoothLocalServiceEntry,
) -> DWORD {
    if !writable(pc_services_inout.cast::<u8>(), 4) {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let entries = collect_local_services();
    let total = entries.len() as DWORD;
    if p_services.is_null() {
        ptr::write_unaligned(pc_services_inout, total);
        return if total == 0 {
            ERROR_SUCCESS
        } else {
            ERROR_MORE_DATA
        };
    }
    if total == 0 {
        ptr::write_unaligned(pc_services_inout, 0);
        return ERROR_SUCCESS;
    }
    let cap = ptr::read_unaligned(pc_services_inout);
    let copy_count = cap.min(total) as usize;
    if copy_count > 0 {
        let Some(byte_len) = copy_count.checked_mul(BLUETOOTH_LOCAL_SERVICE_ENTRY_SIZE as usize)
        else {
            return ERROR_INVALID_PARAMETER;
        };
        if !writable(p_services.cast::<u8>(), byte_len) {
            return ERROR_INVALID_PARAMETER;
        }
        for (i, entry) in entries.iter().take(copy_count).enumerate() {
            ptr::write_unaligned(p_services.add(i), *entry);
        }
    }
    if cap >= total {
        ptr::write_unaligned(pc_services_inout, total);
        ERROR_SUCCESS
    } else {
        // Retail `0x180007f00..0x180007f38` preserves copied count in `*pcServicesInout`.
        ERROR_MORE_DATA
    }
}

pub unsafe extern "win64" fn BluetoothGetLocalServiceInfo(
    h_radio: HANDLE,
    p_class_guid: *const [u8; 16],
    ul_instance: DWORD,
    p_service_info_inout: *mut BluetoothLocalServiceInfo,
) -> DWORD {
    let Some(guid) = read_guest_guid(p_class_guid) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !writable(
        p_service_info_inout.cast::<u8>(),
        BLUETOOTH_LOCAL_SERVICE_INFO_SIZE as usize,
    ) {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }

    let guid_path = format!("{BTH_LOCAL_SERVICES_KEY}\\{}", format_guid_braced(&guid));
    let inst_path = format!("{guid_path}\\{ul_instance}");

    let mut info = BluetoothLocalServiceInfo {
        enabled: FALSE,
        _pad0: 0,
        bt_addr: 0,
        sz_name: [0; 256],
        sz_device_string: [0; 256],
    };

    if let Some(h_inst) = reg_open_hklm(&inst_path, KEY_READ) {
        let enabled = reg_query_dword(h_inst, "Enabled").unwrap_or(0);
        if enabled != 0 {
            info.enabled = TRUE;
            info.bt_addr = reg_query_u64(h_inst, "BtAddr").unwrap_or(0);
            let name = reg_query_sz_units(h_inst, "Name").unwrap_or_default();
            let dev_str = reg_query_sz_units(h_inst, "DeviceString")
                .or_else(|| reg_query_sz_units(h_inst, "Comment"))
                .unwrap_or_default();
            write_wide_fixed(info.sz_name.as_mut_ptr(), 256, &name);
            write_wide_fixed(info.sz_device_string.as_mut_ptr(), 256, &dev_str);
        }
        RegCloseKey(h_inst);
        ptr::write_unaligned(p_service_info_inout, info);
        return ERROR_SUCCESS;
    }

    // If the service GUID key exists and `ul_instance` is a valid empty slot (< 0xFF),
    // report Enabled=FALSE with zeroed fields (required by `FindNextOpenVCOMPort`).
    if ul_instance < MAX_LOCAL_INSTANCES {
        if let Some(h_g) = reg_open_hklm(&guid_path, KEY_READ) {
            RegCloseKey(h_g);
            ptr::write_unaligned(p_service_info_inout, info);
            return ERROR_SUCCESS;
        }
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn BluetoothSetLocalServiceInfo(
    h_radio: HANDLE,
    p_class_guid: *const [u8; 16],
    ul_instance: DWORD,
    p_service_info_in: *const BluetoothLocalServiceInfo,
) -> DWORD {
    let Some(guid) = read_guest_guid(p_class_guid) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !readable(
        p_service_info_in.cast::<u8>(),
        BLUETOOTH_LOCAL_SERVICE_INFO_SIZE as usize,
    ) {
        return ERROR_INVALID_PARAMETER;
    }
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if ul_instance >= MAX_LOCAL_INSTANCES {
        return ERROR_INVALID_PARAMETER;
    }

    let base = p_service_info_in.cast::<u8>();
    let enabled = ptr::read_unaligned(base.cast::<BOOL>());
    let bt_addr = ptr::read_unaligned(base.add(0x008).cast::<u64>());
    let Some(name_units) = read_bounded_wide(base.add(0x010).cast::<WCHAR>(), 256) else {
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    };
    let Some(dev_units) = read_bounded_wide(base.add(0x210).cast::<WCHAR>(), 256) else {
        return STRSAFE_E_INSUFFICIENT_BUFFER;
    };

    let inst_path = format!(
        "{BTH_LOCAL_SERVICES_KEY}\\{}\\{ul_instance}",
        format_guid_braced(&guid)
    );
    let h_inst = match reg_create_hklm(&inst_path, KEY_ALL_ACCESS) {
        Ok(h) => h,
        Err(rc) => return rc,
    };

    let rc = if enabled != 0 {
        let r1 = reg_set_dword(h_inst, "Enabled", 1);
        let r2 = reg_set_qword(h_inst, "BtAddr", bt_addr);
        let r3 = reg_set_sz_units(h_inst, "Name", &name_units);
        let r4 = reg_set_sz_units(h_inst, "DeviceString", &dev_units);
        if r1 != ERROR_SUCCESS {
            r1
        } else if r2 != ERROR_SUCCESS {
            r2
        } else if r3 != ERROR_SUCCESS {
            r3
        } else {
            r4
        }
    } else {
        let r1 = reg_set_dword(h_inst, "Enabled", 0);
        let r2 = reg_set_qword(h_inst, "BtAddr", 0);
        let r3 = reg_set_sz_units(h_inst, "Name", &[]);
        let r4 = reg_set_sz_units(h_inst, "DeviceString", &[]);
        if r1 != ERROR_SUCCESS {
            r1
        } else if r2 != ERROR_SUCCESS {
            r2
        } else if r3 != ERROR_SUCCESS {
            r3
        } else {
            r4
        }
    };
    RegCloseKey(h_inst);
    rc
}

pub unsafe extern "win64" fn FindNextOpenVCOMPort(p_next_instance: *mut DWORD) -> DWORD {
    if !writable(p_next_instance.cast::<u8>(), 4) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut count: DWORD = 0;
    let mut rc = BluetoothEnumerateLocalServices(ptr::null_mut(), &mut count, ptr::null_mut());
    let mut list = Vec::new();
    if rc == ERROR_MORE_DATA {
        if count == 0 {
            return ERROR_NO_MORE_ITEMS;
        }
        list.resize(
            count as usize,
            BluetoothLocalServiceEntry {
                guid_service: [0; 16],
                ul_instance_count: 0,
            },
        );
        rc = BluetoothEnumerateLocalServices(ptr::null_mut(), &mut count, list.as_mut_ptr());
    }
    if rc != ERROR_SUCCESS {
        return rc;
    }

    ptr::write_unaligned(p_next_instance, u32::MAX);
    for entry in list.iter().take(count as usize) {
        if entry.guid_service != SERIAL_PORT_SERVICE_UUID {
            continue;
        }
        for idx in 0..MAX_LOCAL_INSTANCES {
            let mut info = std::mem::zeroed::<BluetoothLocalServiceInfo>();
            if BluetoothGetLocalServiceInfo(
                ptr::null_mut(),
                &entry.guid_service,
                idx,
                &mut info,
            ) == ERROR_SUCCESS
                && info.enabled == FALSE
            {
                ptr::write_unaligned(p_next_instance, idx);
                break;
            }
        }
    }
    if ptr::read_unaligned(p_next_instance) == u32::MAX {
        ERROR_VCOM_NONE_OPEN
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn InstallIncomingComPort(
    pbdi: *const BluetoothDeviceInfo,
    ul_instance: DWORD,
) -> DWORD {
    let mut info = BluetoothLocalServiceInfo {
        enabled: TRUE,
        _pad0: 0,
        bt_addr: 0,
        sz_name: [0; 256],
        sz_device_string: [0; 256],
    };
    if !pbdi.is_null() {
        if !readable(pbdi.cast::<u8>(), BLUETOOTH_DEVICE_INFO_SIZE as usize) {
            return ERROR_INVALID_PARAMETER;
        }
        let base = pbdi.cast::<u8>();
        info.bt_addr = ptr::read_unaligned(base.add(0x08).cast::<u64>());
        let Some(name_units) =
            read_bounded_wide(base.add(0x40).cast::<WCHAR>(), BLUETOOTH_MAX_NAME_SIZE)
        else {
            return STRSAFE_E_INSUFFICIENT_BUFFER;
        };
        write_wide_fixed(info.sz_name.as_mut_ptr(), 256, &name_units);
    }
    BluetoothSetLocalServiceInfo(
        ptr::null_mut(),
        &SERIAL_PORT_SERVICE_UUID,
        ul_instance,
        &info,
    )
}

pub unsafe extern "win64" fn BthpCleanupDeviceLocalServices(pbdi: *const BluetoothDeviceInfo) {
    if !readable(pbdi.cast::<u8>(), 0x10) {
        return;
    }
    let target_addr = ptr::read_unaligned(pbdi.cast::<u8>().add(0x08).cast::<u64>());
    let mut count: DWORD = 0;
    let rc = BluetoothEnumerateLocalServices(ptr::null_mut(), &mut count, ptr::null_mut());
    if rc != ERROR_MORE_DATA || count == 0 {
        return;
    }
    let mut list = vec![
        BluetoothLocalServiceEntry {
            guid_service: [0; 16],
            ul_instance_count: 0,
        };
        count as usize
    ];
    let rc2 = BluetoothEnumerateLocalServices(ptr::null_mut(), &mut count, list.as_mut_ptr());
    if rc2 != ERROR_SUCCESS && rc2 != ERROR_MORE_DATA {
        return;
    }
    for entry in list.iter().take(count as usize) {
        let mut seen: DWORD = 0;
        let mut idx: DWORD = 0;
        while seen < entry.ul_instance_count && idx < MAX_LOCAL_INSTANCES {
            let mut info = std::mem::zeroed::<BluetoothLocalServiceInfo>();
            if BluetoothGetLocalServiceInfo(
                ptr::null_mut(),
                &entry.guid_service,
                idx,
                &mut info,
            ) == ERROR_SUCCESS
                && info.enabled != FALSE
            {
                seen += 1;
                if info.bt_addr == target_addr {
                    info.enabled = FALSE;
                    let _ = BluetoothSetLocalServiceInfo(
                        ptr::null_mut(),
                        &entry.guid_service,
                        idx,
                        &info,
                    );
                }
            }
            idx += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Device Record Update & SCM Service Status
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothUpdateDeviceRecord(
    pbtdi: *const BluetoothDeviceInfo,
) -> DWORD {
    if !readable(pbtdi.cast::<u8>(), BLUETOOTH_DEVICE_INFO_SIZE as usize) {
        return ERROR_INVALID_PARAMETER;
    }
    let base = pbtdi.cast::<u8>();
    if ptr::read_unaligned(base.cast::<DWORD>()) != BLUETOOTH_DEVICE_INFO_SIZE {
        return ERROR_REVISION_MISMATCH;
    }
    let Some(name_units) =
        read_bounded_wide(base.add(0x40).cast::<WCHAR>(), BLUETOOTH_MAX_NAME_SIZE)
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let addr = ptr::read_unaligned(base.add(0x08).cast::<u64>());
    let dev_path = format!("{BTH_DEVICES_KEY_PREFIX}\\{}", format_bth_addr_key(addr));
    let Some(h_dev) = reg_open_hklm(&dev_path, KEY_ALL_ACCESS) else {
        return ERROR_NOT_FOUND;
    };
    let utf8 = String::from_utf16_lossy(&name_units);
    let mut raw = utf8.into_bytes();
    raw.push(0);
    let wname = wide_z("Name");
    let rc = RegSetValueExW(
        h_dev,
        wname.as_ptr(),
        0,
        REG_BINARY,
        raw.as_ptr(),
        raw.len() as DWORD,
    );
    RegCloseKey(h_dev);
    rc
}

pub unsafe extern "win64" fn BthpIsBluetoothServiceRunning() -> BOOL {
    let h_scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ENUMERATE_SERVICE);
    if h_scm.is_null() {
        return FALSE;
    }
    let svc_name = wide_z("BTHSERV");
    let h_svc = OpenServiceW(h_scm, svc_name.as_ptr(), SERVICE_QUERY_STATUS);
    let mut running = FALSE;
    if !h_svc.is_null() {
        let mut st = SERVICE_STATUS::default();
        if QueryServiceStatus(h_svc, &mut st) != FALSE
            && st.dwCurrentState != SERVICE_STOPPED
            && st.dwCurrentState != SERVICE_STOP_PENDING
        {
            running = TRUE;
        }
        CloseServiceHandle(h_svc);
    }
    CloseServiceHandle(h_scm);
    running
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CreateServiceW, DeleteService, RegDeleteTreeW, RegDeleteValueW,
        RegisterServiceCtrlHandlerW, SetServiceStatus,
    };
    use crate::teb::last_error;

    const SC_MANAGER_ALL_ACCESS: DWORD = 0x000F_003F;
    const SERVICE_ALL_ACCESS: DWORD = 0x000F_01FF;
    const SERVICE_WIN32_SHARE_PROCESS: DWORD = 0x0000_0020;
    const SERVICE_DEMAND_START: DWORD = 3;
    const SERVICE_ERROR_NORMAL: DWORD = 1;
    const SERVICE_RUNNING: DWORD = 4;

    fn make_dev(addr: u64, name: &str) -> BluetoothDeviceInfo {
        let mut dev = BluetoothDeviceInfo {
            dw_size: BLUETOOTH_DEVICE_INFO_SIZE,
            _pad0: 0,
            address: addr,
            ul_class_of_device: 0x0000_0540,
            f_connected: FALSE,
            f_remembered: TRUE,
            f_authenticated: TRUE,
            st_last_seen: [0; 8],
            st_last_used: [0; 8],
            sz_name: [0; BLUETOOTH_MAX_NAME_SIZE],
        };
        for (i, u) in name.encode_utf16().take(BLUETOOTH_MAX_NAME_SIZE - 1).enumerate() {
            dev.sz_name[i] = u;
        }
        dev
    }

    fn base_uuid(short: u32) -> [u8; 16] {
        let mut g = BT_BASE_UUID;
        g[0..4].copy_from_slice(&short.to_le_bytes());
        g
    }

    fn sdp_seq(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 3);
        if payload.len() <= 0xFF {
            out.push(0x35);
            out.push(payload.len() as u8);
        } else {
            out.push(0x36);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    fn sdp_attr(id: u16, val: &[u8]) -> Vec<u8> {
        let mut out = vec![0x09, (id >> 8) as u8, (id & 0xFF) as u8];
        out.extend_from_slice(val);
        out
    }

    fn sdp_str(s: &str) -> Vec<u8> {
        let mut out = vec![0x25, s.len() as u8];
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn sdp_url(s: &str) -> Vec<u8> {
        let mut out = vec![0x45, s.len() as u8];
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn build_sample_sdp_blob() -> Vec<u8> {
        // Record 1: SerialPort (0x1101) with all standard attributes 0x0000..0x000C + 0x0100..0x0102
        let mut r1 = Vec::new();
        r1.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x11]));
        r1.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x11, 0x01]));
        r1.extend(sdp_attr(0x0002, &[0x0A, 0x00, 0x00, 0x00, 0x07]));
        r1.extend(sdp_attr(0x0003, &[0x19, 0x11, 0x01]));
        r1.extend(sdp_attr(
            0x0004,
            &[
                0x35, 0x0C, 0x35, 0x03, 0x19, 0x01, 0x00, 0x35, 0x05, 0x19, 0x00, 0x03, 0x08,
                0x04,
            ],
        ));
        r1.extend(sdp_attr(0x0005, &[0x35, 0x03, 0x19, 0x10, 0x02]));
        r1.extend(sdp_attr(
            0x0006,
            &[0x35, 0x09, 0x09, b'e', b'n', 0x09, 0x00, 0x6A, 0x09, 0x01, 0x00],
        ));
        r1.extend(sdp_attr(0x0007, &[0x0A, 0x00, 0x00, 0x00, 0x3C]));
        r1.extend(sdp_attr(0x0008, &[0x08, 0xFF]));
        r1.extend(sdp_attr(
            0x0009,
            &[0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x01, 0x09, 0x01, 0x02],
        ));
        r1.extend(sdp_attr(0x000A, &sdp_url("https://doc.example")));
        r1.extend(sdp_attr(0x000B, &sdp_url("https://cli.example")));
        r1.extend(sdp_attr(0x000C, &sdp_url("https://ico.example")));
        r1.extend(sdp_attr(0x0100, &sdp_str("Serial Console")));
        r1.extend(sdp_attr(0x0101, &sdp_str("RFCOMM Port")));
        r1.extend(sdp_attr(0x0102, &sdp_str("PortFactory")));
        r1.extend(sdp_attr(0x0300, &[0x08, 0x42])); // vendor attr -> bit 31

        // Record 2: PnP Information (0x1200)
        let mut r2 = Vec::new();
        r2.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x22]));
        r2.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x12, 0x00]));
        r2.extend(sdp_attr(0x0201, &[0x09, 0x04, 0x5E])); // VendorID = 0x045E
        r2.extend(sdp_attr(0x0202, &[0x09, 0x0B, 0x13])); // ProductID = 0x0B13
        r2.extend(sdp_attr(0x0204, &[0x28, 0x01])); // PrimaryRecord = TRUE
        r2.extend(sdp_attr(0x0205, &[0x09, 0x00, 0x02])); // VendorIDSource = USB (2)
        r2.extend(sdp_attr(0x0100, &sdp_str("Device ID")));

        // Record 3: HID (0x1124) for ServiceGroups priority tests
        let mut r3 = Vec::new();
        r3.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x33]));
        r3.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x11, 0x24]));
        r3.extend(sdp_attr(0x0100, &sdp_str("HID Keyboard")));

        let mut outer = Vec::new();
        outer.extend(sdp_seq(&r1));
        outer.extend(sdp_seq(&r2));
        outer.extend(sdp_seq(&r3));
        sdp_seq(&outer)
    }

    #[test]
    fn sdp63_struct_sizes_match_win64() {
        assert_eq!(
            std::mem::size_of::<BluetoothServiceSearchParams>(),
            BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE as usize
        );
        assert_eq!(
            std::mem::size_of::<BluetoothServiceInfo>(),
            BLUETOOTH_SERVICE_INFO_SIZE as usize
        );
        assert_eq!(
            std::mem::size_of::<BluetoothLocalServiceInfo>(),
            BLUETOOTH_LOCAL_SERVICE_INFO_SIZE as usize
        );
        assert_eq!(
            std::mem::size_of::<BluetoothLocalServiceEntry>(),
            BLUETOOTH_LOCAL_SERVICE_ENTRY_SIZE as usize
        );
        assert_eq!(
            std::mem::size_of::<BluetoothInstalledServiceInfo>(),
            BLUETOOTH_INSTALLED_SERVICE_INFO_SIZE as usize
        );
        assert_eq!(
            std::mem::size_of::<BthpPnpInfo>(),
            BTHP_PNP_INFO_SIZE as usize
        );
    }

    #[test]
    fn find_service_pnp_service_groups_and_installed_lifecycle() {
        let addr: u64 = 0x00AA_BBCC_DD63;
        let dev_path = format!("{BTH_DEVICES_KEY_PREFIX}\\{}", format_bth_addr_key(addr));
        let blob = build_sample_sdp_blob();
        unsafe {
            let h_dev = reg_create_hklm(&dev_path, KEY_ALL_ACCESS).unwrap();
            let w_cs = wide_z("CachedServices");
            assert_eq!(
                RegSetValueExW(
                    h_dev,
                    w_cs.as_ptr(),
                    0,
                    REG_BINARY,
                    blob.as_ptr(),
                    blob.len() as DWORD
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(h_dev);

            let dev = make_dev(addr, "Initial Device");
            let mut sp = BluetoothServiceSearchParams {
                dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
                _pad0: 0,
                pbdi: &dev,
                h_radio: ptr::null_mut(),
                f_issue_inquiry: 0,
                _pad1: 0,
            };
            let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
            svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;

            // Inquiry-only flag (1) and non-NULL hRadio are rejected honestly.
            assert!(BluetoothFindFirstServiceEx(&sp, &mut svc, 1).is_null());
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert!(BluetoothFindFirstServiceEx(&sp, &mut svc, 4).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            sp.h_radio = 0x1234usize as HANDLE;
            assert!(BluetoothFindFirstService(&sp, &mut svc).is_null());
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            sp.h_radio = ptr::null_mut();

            // Enumerate all 3 SDP service records and verify fields + bt53 cursor interop.
            let h = BluetoothFindFirstService(&sp, &mut svc);
            assert!(!h.is_null());
            assert_eq!(svc.ul_record_handle, 0x0001_0011);
            assert_eq!(svc.ul_record_state, 7);
            assert_eq!(svc.guid_service_id, SERIAL_PORT_SERVICE_UUID);
            assert_eq!(svc.ul_time_to_live, 0x3C);
            assert_eq!(svc.ul_availability, 0xFF);
            assert_eq!(svc.dw_valid_fields, 0xF000_1FFF);
            let name_end = svc.sz_name.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&svc.sz_name[..name_end]),
                "Serial Console"
            );
            let desc_end = svc.sz_description.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&svc.sz_description[..desc_end]),
                "RFCOMM Port"
            );
            let prov_end = svc.sz_provider_name.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&svc.sz_provider_name[..prov_end]),
                "PortFactory"
            );

            // Cross-check with bt53 cursors directly over the live BluetoothServiceInfo.
            let mut cid = [0u8; 16];
            let hc = BluetoothFindFirstClassId((&svc as *const BluetoothServiceInfo).cast(), &mut cid);
            assert!(!hc.is_null());
            assert_eq!(cid, SERIAL_PORT_SERVICE_UUID);
            assert_eq!(BluetoothFindClassIdClose(hc), TRUE);

            assert_eq!(BluetoothFindNextService(h, &mut svc), TRUE);
            assert_eq!(svc.ul_record_handle, 0x0001_0022);
            assert_eq!(BluetoothFindNextService(h, &mut svc), TRUE);
            assert_eq!(svc.ul_record_handle, 0x0001_0033);
            assert_eq!(BluetoothFindNextService(h, &mut svc), FALSE);
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(BluetoothFindServiceClose(h), TRUE);
            assert_eq!(BluetoothFindServiceClose(h), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // BthpFindPnpInfo extracts VID/PID/Source from Record 2.
            let mut pnp = std::mem::zeroed::<BthpPnpInfo>();
            BthpFindPnpInfo(ptr::null_mut(), &dev, &mut pnp, TRUE);
            assert_eq!(pnp.dw_valid_flags, 0x0F);
            assert_eq!(pnp.vendor_id, 0x045E);
            assert_eq!(pnp.product_id, 0x0B13);
            assert_eq!(pnp.vendor_id_source, 2);

            // ServiceGroups priority check: SerialPort > HID.
            let hid_guid = base_uuid(0x1124);
            let h_sg = reg_create_hklm(BTH_SERVICE_GROUPS_KEY, KEY_ALL_ACCESS).unwrap();
            let mut multi = Vec::<u8>::new();
            for s in [format_guid_braced(&SERIAL_PORT_SERVICE_UUID), format_guid_braced(&hid_guid)] {
                for u in s.encode_utf16() {
                    multi.extend_from_slice(&u.to_le_bytes());
                }
                multi.extend_from_slice(&0u16.to_le_bytes());
            }
            multi.extend_from_slice(&0u16.to_le_bytes());
            let w_grp = wide_z("TestGroup63");
            assert_eq!(
                RegSetValueExW(
                    h_sg,
                    w_grp.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    multi.as_ptr(),
                    multi.len() as DWORD
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                BthpIsTopOfServiceGroup(ptr::null_mut(), &dev, &SERIAL_PORT_SERVICE_UUID),
                1
            );
            assert_eq!(BthpIsTopOfServiceGroup(ptr::null_mut(), &dev, &hid_guid), 0);

            // BthpSetServiceState enforces group priority when requested.
            assert_eq!(
                BthpSetServiceState(
                    ptr::null_mut(),
                    &dev,
                    0,
                    &hid_guid,
                    BLUETOOTH_SERVICE_ENABLE,
                    ptr::null(),
                    1,
                    0,
                    1
                ),
                ERROR_SERVICE_DISABLED
            );

            // Enable SerialPort by GUID and HID by record handle.
            assert_eq!(
                BluetoothSetServiceState(
                    ptr::null_mut(),
                    &dev,
                    &SERIAL_PORT_SERVICE_UUID,
                    BLUETOOTH_SERVICE_ENABLE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                BluetoothSetServiceStateEx(
                    ptr::null_mut(),
                    &dev,
                    0x0001_0033,
                    BLUETOOTH_SERVICE_ENABLE,
                    ptr::null()
                ),
                ERROR_SUCCESS
            );

            // EnumerateInstalledServices + Ex sizing & data checks.
            let mut cnt: DWORD = 0;
            assert_eq!(
                BluetoothEnumerateInstalledServices(ptr::null_mut(), &dev, &mut cnt, ptr::null_mut()),
                ERROR_MORE_DATA
            );
            assert_eq!(cnt, 2);
            let mut guids = [[0u8; 16]; 2];
            cnt = 1;
            assert_eq!(
                BluetoothEnumerateInstalledServices(ptr::null_mut(), &dev, &mut cnt, guids.as_mut_ptr()),
                ERROR_MORE_DATA
            );
            assert_eq!(cnt, 2);
            assert_eq!(
                BluetoothEnumerateInstalledServices(ptr::null_mut(), &dev, &mut cnt, guids.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(cnt, 2);
            assert!(guids.contains(&SERIAL_PORT_SERVICE_UUID));
            assert!(guids.contains(&hid_guid));

            let mut ex = [BluetoothInstalledServiceInfo {
                guid_service: [0; 16],
                ul_record_handle: 0,
                sz_service_name: [0; 256],
            }; 2];
            let mut ex_cnt: DWORD = 2;
            assert_eq!(
                BluetoothEnumerateInstalledServicesEx(
                    ptr::null_mut(),
                    &dev,
                    &mut ex_cnt,
                    ex.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ex_cnt, 2);
            assert!(ex.iter().any(|e| e.guid_service == SERIAL_PORT_SERVICE_UUID
                && e.ul_record_handle == 0x0001_0011));
            assert!(ex.iter().any(|e| e.guid_service == hid_guid
                && e.ul_record_handle == 0x0001_0033));

            // Cleanup all remote services.
            BthpCleanupDeviceRemoteServices(&dev);
            cnt = 0;
            assert_eq!(
                BluetoothEnumerateInstalledServices(ptr::null_mut(), &dev, &mut cnt, ptr::null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(cnt, 0);

            // BluetoothUpdateDeviceRecord updates existing device record, rejects missing device.
            let updated = make_dev(addr, "Renamed Device");
            assert_eq!(BluetoothUpdateDeviceRecord(&updated), ERROR_SUCCESS);
            let h_chk = reg_open_hklm(&dev_path, KEY_READ).unwrap();
            let raw_name = reg_query_binary(h_chk, "Name").unwrap();
            RegCloseKey(h_chk);
            assert_eq!(raw_name, b"Renamed Device\0");
            let missing = make_dev(0x0011_9988_7766, "Ghost");
            assert_eq!(BluetoothUpdateDeviceRecord(&missing), ERROR_NOT_FOUND);

            // Cleanup registry artifacts.
            let _ = RegDeleteValueW(h_sg, w_grp.as_ptr());
            RegCloseKey(h_sg);
            let w_dev = wide_z(&dev_path);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, w_dev.as_ptr());
        }
    }

    #[test]
    fn local_services_vcom_and_scm_service_status() {
        unsafe extern "win64" fn dummy_ctrl_handler(_ctrl: DWORD) {}

        let dev_a = make_dev(0x0012_3456_789A, "Sensor A");
        let dev_b = make_dev(0x0012_3456_789B, "Sensor B");
        let spp_path = format!(
            "{BTH_LOCAL_SERVICES_KEY}\\{}",
            format_guid_braced(&SERIAL_PORT_SERVICE_UUID)
        );
        unsafe {
            let w_spp = wide_z(&spp_path);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, w_spp.as_ptr());

            // Install incoming COM port instances 0 and 1.
            assert_eq!(InstallIncomingComPort(&dev_a, 0), ERROR_SUCCESS);
            assert_eq!(InstallIncomingComPort(&dev_b, 1), ERROR_SUCCESS);

            // Next open VCOM slot must be 2.
            let mut next_port: DWORD = 99;
            assert_eq!(FindNextOpenVCOMPort(&mut next_port), ERROR_SUCCESS);
            assert_eq!(next_port, 2);

            // EnumerateLocalServices finds SerialPort with 2 enabled instances.
            let mut cnt: DWORD = 0;
            assert_eq!(
                BluetoothEnumerateLocalServices(ptr::null_mut(), &mut cnt, ptr::null_mut()),
                ERROR_MORE_DATA
            );
            assert!(cnt >= 1);
            let mut entries = vec![
                BluetoothLocalServiceEntry {
                    guid_service: [0; 16],
                    ul_instance_count: 0,
                };
                cnt as usize
            ];
            assert_eq!(
                BluetoothEnumerateLocalServices(ptr::null_mut(), &mut cnt, entries.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert!(entries.iter().any(|e| {
                e.guid_service == SERIAL_PORT_SERVICE_UUID && e.ul_instance_count == 2
            }));

            // GetLocalServiceInfo returns populated data for slot 0 and disabled for slot 2.
            let mut info = std::mem::zeroed::<BluetoothLocalServiceInfo>();
            assert_eq!(
                BluetoothGetLocalServiceInfo(
                    ptr::null_mut(),
                    &SERIAL_PORT_SERVICE_UUID,
                    0,
                    &mut info
                ),
                ERROR_SUCCESS
            );
            assert_eq!(info.enabled, TRUE);
            assert_eq!(info.bt_addr, dev_a.address);
            let n_end = info.sz_name.iter().position(|&c| c == 0).unwrap();
            assert_eq!(String::from_utf16_lossy(&info.sz_name[..n_end]), "Sensor A");

            // Cleanup dev_a disables slot 0 only, so next open VCOM becomes 0.
            BthpCleanupDeviceLocalServices(&dev_a);
            assert_eq!(
                BluetoothGetLocalServiceInfo(
                    ptr::null_mut(),
                    &SERIAL_PORT_SERVICE_UUID,
                    0,
                    &mut info
                ),
                ERROR_SUCCESS
            );
            assert_eq!(info.enabled, FALSE);
            assert_eq!(FindNextOpenVCOMPort(&mut next_port), ERROR_SUCCESS);
            assert_eq!(next_port, 0);

            // Cleanup dev_b and registry.
            BthpCleanupDeviceLocalServices(&dev_b);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, w_spp.as_ptr());

            // BthpIsBluetoothServiceRunning reflects live guest SCM state for BTHSERV.
            assert_eq!(BthpIsBluetoothServiceRunning(), FALSE);
            let h_scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS);
            assert!(!h_scm.is_null());
            let w_bth = wide_z("BTHSERV");
            let w_disp = wide_z("Bluetooth Support Service");
            let w_bin = wide_z("C:\\Windows\\System32\\svchost.exe");
            let h_svc = CreateServiceW(
                h_scm,
                w_bth.as_ptr(),
                w_disp.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_SHARE_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                w_bin.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            );
            assert!(!h_svc.is_null());
            assert_eq!(BthpIsBluetoothServiceRunning(), FALSE);
            let h_stat =
                RegisterServiceCtrlHandlerW(w_bth.as_ptr(), dummy_ctrl_handler as *const c_void);
            assert!(!h_stat.is_null());
            let mut st = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_SHARE_PROCESS,
                dwCurrentState: SERVICE_RUNNING,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(h_stat, &st), TRUE);
            assert_eq!(BthpIsBluetoothServiceRunning(), TRUE);
            st.dwCurrentState = SERVICE_STOP_PENDING;
            assert_eq!(SetServiceStatus(h_stat, &st), TRUE);
            assert_eq!(BthpIsBluetoothServiceRunning(), FALSE);
            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_scm), TRUE);
            assert_eq!(BthpIsBluetoothServiceRunning(), FALSE);
        }
    }
}
