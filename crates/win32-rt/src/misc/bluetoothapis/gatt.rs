// SPDX-License-Identifier: MIT OR Apache-2.0
//! Public BLE GATT client APIs (`bluetoothleapis.h`) and legacy
//! `BluetoothSendAuthenticationResponse` (`bluetoothapis.h`) for
//! `bluetoothapis.dll`.
//!
//! # ABI evidence
//! All 11 Win64 signatures and `BTH_LE_GATT_*` structure layouts are verified
//! directly against `windows-sys` (`Windows.Win32.Devices.Bluetooth`, sourced
//! from Microsoft `win32metadata` / `bluetoothleapis.h` / `bthledef.h` /
//! `bluetoothapis.h`).
//!
//! # Scope and limits
//! - No physical Bluetooth LE radio or host CoreBluetooth bridge is exposed.
//! - Maintains a bounded, process-local GATT device table for included
//!   services, descriptors, characteristic/descriptor values, staged reliable
//!   write transactions, and event registrations. Because no public radio
//!   enumeration API fabricates a `BTHLE` device handle, unknown/unregistered
//!   handles return `E_HANDLE` (`HRESULT_FROM_WIN32(ERROR_INVALID_HANDLE)`),
//!   matching `BluetoothGATTGetServices` / `GetCharacteristics` /
//!   `GetCharacteristicValue`.
//! - `BluetoothSendAuthenticationResponse` validates `BLUETOOTH_DEVICE_INFO`
//!   and the passkey length (`1..=16`) and forwards a legacy PIN response to
//!   `BluetoothSendAuthenticationResponseEx`.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use super::{BluetoothAuthenticateResponse, BluetoothDeviceInfo};
use crate::kernel32::memory::inaccessible;
use crate::strings::read_wide_units_z;
use crate::types::{DWORD, E_OUTOFMEMORY, GUID, HANDLE, HRESULT, LPCWSTR, S_OK};

const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_NOT_FOUND: DWORD = 1168;
const ERROR_REVISION_MISMATCH: DWORD = 1306;

const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006_u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;

const BLUETOOTH_GATT_FLAG_MASK: u32 = 0x0000_007F;
const BLUETOOTH_AUTHENTICATION_METHOD_LEGACY: u32 = 1;
const BTH_MAX_PIN_SIZE: usize = 16;
const GATT_EVENT_VALUE_CHANGED: i32 = 0;
const GATT_DESC_TYPE_MAX: i32 = 6;
const GATT_MAX_VALUE_BYTES: usize = 512;
const GATT_MAX_TX_PER_DEVICE: usize = 256;
const GATT_MAX_STAGED_WRITES: usize = 64;
const GATT_MAX_VALUES: usize = 256;
const GATT_MAX_EVENTS: usize = 256;
const GATT_MAX_REG_CHARS: usize = 64;

const SERVICE_SIZE: usize = 24;
const CHAR_SIZE: usize = 36;
const CHAR_VALUE_HDR: usize = 4;
const DESC_SIZE: usize = 32;
const DESC_VALUE_HDR: usize = 76;
const DESC_VALUE_MIN: usize = 80;
const EVENT_REG_HDR: usize = 4;
const EVENT_REG_MIN: usize = 40;

#[inline]
const fn hr_from_win32(err: DWORD) -> HRESULT {
    if err == 0 {
        0
    } else {
        ((err & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
union BthLeUuidValue {
    short_uuid: u16,
    long_uuid: GUID,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeUuid {
    is_short_uuid: u8,
    value: BthLeUuidValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattService {
    service_uuid: BthLeUuid,
    attribute_handle: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattCharacteristic {
    service_handle: u16,
    characteristic_uuid: BthLeUuid,
    attribute_handle: u16,
    characteristic_value_handle: u16,
    flags: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattCharacteristicValue {
    data_size: u32,
    data: [u8; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattDescriptor {
    service_handle: u16,
    characteristic_handle: u16,
    descriptor_type: i32,
    descriptor_uuid: BthLeUuid,
    attribute_handle: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattDescriptorFormat {
    format: u8,
    exponent: u8,
    unit: BthLeUuid,
    namespace: u8,
    description: BthLeUuid,
}

#[repr(C)]
#[derive(Clone, Copy)]
union BthLeGattDescriptorValueUnion {
    format: BthLeGattDescriptorFormat,
    raw: [u8; 48],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BthLeGattDescriptorValue {
    descriptor_type: i32,
    descriptor_uuid: BthLeUuid,
    detail: BthLeGattDescriptorValueUnion,
    data_size: u32,
    data: [u8; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GattValueChangedRegistration {
    num_characteristics: u16,
    characteristics: [BthLeGattCharacteristic; 1],
}

const _: () = {
    assert!(size_of::<BthLeUuid>() == 20);
    assert!(size_of::<BthLeGattService>() == SERVICE_SIZE);
    assert!(offset_of!(BthLeGattService, attribute_handle) == 20);
    assert!(size_of::<BthLeGattCharacteristic>() == CHAR_SIZE);
    assert!(offset_of!(BthLeGattCharacteristic, attribute_handle) == 24);
    assert!(offset_of!(BthLeGattCharacteristic, characteristic_value_handle) == 26);
    assert!(size_of::<BthLeGattCharacteristicValue>() == 8);
    assert!(offset_of!(BthLeGattCharacteristicValue, data) == CHAR_VALUE_HDR);
    assert!(size_of::<BthLeGattDescriptor>() == DESC_SIZE);
    assert!(offset_of!(BthLeGattDescriptor, attribute_handle) == 28);
    assert!(size_of::<BthLeGattDescriptorValue>() == DESC_VALUE_MIN);
    assert!(offset_of!(BthLeGattDescriptorValue, detail) == 24);
    assert!(offset_of!(BthLeGattDescriptorValue, data_size) == 72);
    assert!(offset_of!(BthLeGattDescriptorValue, data) == DESC_VALUE_HDR);
    assert!(size_of::<GattValueChangedRegistration>() == EVENT_REG_MIN);
    assert!(offset_of!(GattValueChangedRegistration, characteristics) == EVENT_REG_HDR);
};

// ---------------------------------------------------------------------------
// Process-local GATT state table (empty unless a device handle is registered)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct IncludedServiceEntry {
    parent_handle: u16,
    raw: [u8; SERVICE_SIZE],
}

#[derive(Clone)]
struct DescriptorEntry {
    service_handle: u16,
    characteristic_handle: u16,
    descriptor_type: i32,
    uuid_raw: [u8; 20],
    attribute_handle: u16,
    detail_raw: [u8; 48],
    data: Vec<u8>,
}

impl DescriptorEntry {
    fn to_raw_descriptor(&self) -> [u8; DESC_SIZE] {
        let mut out = [0u8; DESC_SIZE];
        out[0..2].copy_from_slice(&self.service_handle.to_le_bytes());
        out[2..4].copy_from_slice(&self.characteristic_handle.to_le_bytes());
        out[4..8].copy_from_slice(&self.descriptor_type.to_le_bytes());
        out[8..28].copy_from_slice(&self.uuid_raw);
        out[28..30].copy_from_slice(&self.attribute_handle.to_le_bytes());
        out
    }
}

#[derive(Default)]
struct GattDevice {
    included_services: Vec<IncludedServiceEntry>,
    descriptors: Vec<DescriptorEntry>,
    char_values: BTreeMap<u16, Vec<u8>>,
    reliable_writes: BTreeMap<u64, Vec<(u16, Vec<u8>)>>,
}

struct GattEventRegistration {
    _service_handle: usize,
    _callback: usize,
    _context: usize,
    _char_handles: Vec<u16>,
}

struct GattState {
    next_tx: u64,
    next_event: usize,
    devices: BTreeMap<usize, GattDevice>,
    events: BTreeMap<usize, GattEventRegistration>,
}

impl Default for GattState {
    fn default() -> Self {
        Self {
            next_tx: 0x4757_0001,
            next_event: 0x4745_0001,
            devices: BTreeMap::new(),
            events: BTreeMap::new(),
        }
    }
}

fn gatt_state() -> &'static Mutex<GattState> {
    static STATE: OnceLock<Mutex<GattState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(GattState::default()))
}

#[inline]
fn is_invalid_handle(h: HANDLE) -> bool {
    let raw = h as usize;
    raw == 0 || raw == usize::MAX
}

#[inline]
fn span_accessible(addr: usize, len: usize, write: bool) -> bool {
    addr != 0 && addr.checked_add(len).is_some() && inaccessible(addr, len, write).is_none()
}

unsafe fn read_bytes_exact(addr: usize, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if !span_accessible(addr, len, false) {
        return None;
    }
    let mut buf = vec![0u8; len];
    if !crate::crash::safe_read(addr as u64, &mut buf) {
        return None;
    }
    Some(buf)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothGATTBeginReliableWrite(
    h_device: HANDLE,
    reliable_write_context: *mut u64,
    flags: u32,
) -> HRESULT {
    if reliable_write_context.is_null() {
        return E_POINTER;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0 {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if !span_accessible(reliable_write_context as usize, size_of::<u64>(), true) {
        return E_POINTER;
    }
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let next_tx = state.next_tx;
    let Some(dev) = state.devices.get_mut(&(h_device as usize)) else {
        return E_HANDLE;
    };
    if dev.reliable_writes.len() >= GATT_MAX_TX_PER_DEVICE {
        return E_OUTOFMEMORY;
    }
    dev.reliable_writes.insert(next_tx, Vec::new());
    state.next_tx = next_tx.wrapping_add(1).max(1);
    ptr::write_unaligned(reliable_write_context, next_tx);
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTEndReliableWrite(
    h_device: HANDLE,
    reliable_write_context: u64,
    flags: u32,
) -> HRESULT {
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0 {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if reliable_write_context == 0 {
        return E_INVALIDARG;
    }
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get_mut(&(h_device as usize)) else {
        return E_HANDLE;
    };
    let Some(staged) = dev.reliable_writes.remove(&reliable_write_context) else {
        return E_INVALIDARG;
    };
    for (handle, bytes) in staged {
        if !dev.char_values.contains_key(&handle) && dev.char_values.len() >= GATT_MAX_VALUES {
            return E_OUTOFMEMORY;
        }
        dev.char_values.insert(handle, bytes);
    }
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTAbortReliableWrite(
    h_device: HANDLE,
    reliable_write_context: u64,
    flags: u32,
) -> HRESULT {
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0 {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if reliable_write_context == 0 {
        return E_INVALIDARG;
    }
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get_mut(&(h_device as usize)) else {
        return E_HANDLE;
    };
    if dev.reliable_writes.remove(&reliable_write_context).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

pub unsafe extern "win64" fn BluetoothGATTGetIncludedServices(
    h_device: HANDLE,
    parent_service: *const c_void,
    included_services_buffer_count: u16,
    included_services_buffer: *mut c_void,
    included_services_buffer_actual: *mut u16,
    flags: u32,
) -> HRESULT {
    if included_services_buffer_actual.is_null() {
        return E_POINTER;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || (included_services_buffer.is_null() != (included_services_buffer_count == 0))
    {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if !span_accessible(included_services_buffer_actual as usize, 2, true) {
        return E_POINTER;
    }
    let parent_handle = if parent_service.is_null() {
        None
    } else {
        let Some(raw) = read_bytes_exact(parent_service as usize, SERVICE_SIZE) else {
            return E_POINTER;
        };
        Some(u16::from_le_bytes([raw[20], raw[21]]))
    };
    let out_bytes = (included_services_buffer_count as usize) * SERVICE_SIZE;
    if included_services_buffer_count != 0
        && !span_accessible(included_services_buffer as usize, out_bytes, true)
    {
        return E_POINTER;
    }
    let state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get(&(h_device as usize)) else {
        ptr::write_unaligned(included_services_buffer_actual, 0);
        return hr_from_win32(ERROR_INVALID_HANDLE);
    };
    let matched: Vec<[u8; SERVICE_SIZE]> = dev
        .included_services
        .iter()
        .filter(|s| parent_handle.is_none_or(|ph| s.parent_handle == ph))
        .map(|s| s.raw)
        .collect();
    let Ok(actual) = u16::try_from(matched.len()) else {
        return E_OUTOFMEMORY;
    };
    ptr::write_unaligned(included_services_buffer_actual, actual);
    if (included_services_buffer_count as usize) < matched.len() {
        return hr_from_win32(ERROR_MORE_DATA);
    }
    for (i, raw) in matched.iter().enumerate() {
        ptr::copy_nonoverlapping(
            raw.as_ptr(),
            included_services_buffer.cast::<u8>().add(i * SERVICE_SIZE),
            SERVICE_SIZE,
        );
    }
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTGetDescriptors(
    h_device: HANDLE,
    characteristic: *const c_void,
    descriptors_buffer_count: u16,
    descriptors_buffer: *mut c_void,
    descriptors_buffer_actual: *mut u16,
    flags: u32,
) -> HRESULT {
    if descriptors_buffer_actual.is_null() {
        return E_POINTER;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || characteristic.is_null()
        || (descriptors_buffer.is_null() != (descriptors_buffer_count == 0))
    {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if !span_accessible(descriptors_buffer_actual as usize, 2, true) {
        return E_POINTER;
    }
    let Some(ch_raw) = read_bytes_exact(characteristic as usize, CHAR_SIZE) else {
        return E_POINTER;
    };
    let svc_handle = u16::from_le_bytes([ch_raw[0], ch_raw[1]]);
    let char_handle = u16::from_le_bytes([ch_raw[24], ch_raw[25]]);
    let out_bytes = (descriptors_buffer_count as usize) * DESC_SIZE;
    if descriptors_buffer_count != 0
        && !span_accessible(descriptors_buffer as usize, out_bytes, true)
    {
        return E_POINTER;
    }
    let state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get(&(h_device as usize)) else {
        ptr::write_unaligned(descriptors_buffer_actual, 0);
        return hr_from_win32(ERROR_INVALID_HANDLE);
    };
    let matched: Vec<[u8; DESC_SIZE]> = dev
        .descriptors
        .iter()
        .filter(|d| d.service_handle == svc_handle && d.characteristic_handle == char_handle)
        .map(DescriptorEntry::to_raw_descriptor)
        .collect();
    let Ok(actual) = u16::try_from(matched.len()) else {
        return E_OUTOFMEMORY;
    };
    ptr::write_unaligned(descriptors_buffer_actual, actual);
    if (descriptors_buffer_count as usize) < matched.len() {
        return hr_from_win32(ERROR_MORE_DATA);
    }
    for (i, raw) in matched.iter().enumerate() {
        ptr::copy_nonoverlapping(
            raw.as_ptr(),
            descriptors_buffer.cast::<u8>().add(i * DESC_SIZE),
            DESC_SIZE,
        );
    }
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTGetDescriptorValue(
    h_device: HANDLE,
    descriptor: *const c_void,
    descriptor_value_data_size: u32,
    descriptor_value: *mut c_void,
    descriptor_value_size_required: *mut u16,
    flags: u32,
) -> HRESULT {
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    let data_size = descriptor_value_data_size as usize;
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || descriptor.is_null()
        || (data_size == 0 && descriptor_value.is_null() && descriptor_value_size_required.is_null())
        || (data_size != 0 && data_size < DESC_VALUE_MIN)
    {
        return E_INVALIDARG;
    }
    if data_size != 0 && descriptor_value.is_null() {
        return E_POINTER;
    }
    if !descriptor_value_size_required.is_null()
        && !span_accessible(descriptor_value_size_required as usize, 2, true)
    {
        return E_POINTER;
    }
    let Some(desc_raw) = read_bytes_exact(descriptor as usize, DESC_SIZE) else {
        return E_POINTER;
    };
    let attr_handle = u16::from_le_bytes([desc_raw[28], desc_raw[29]]);
    if data_size != 0 && !span_accessible(descriptor_value as usize, data_size, true) {
        return E_POINTER;
    }
    let state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get(&(h_device as usize)) else {
        return hr_from_win32(ERROR_INVALID_HANDLE);
    };
    let Some(entry) = dev.descriptors.iter().find(|d| d.attribute_handle == attr_handle) else {
        return hr_from_win32(ERROR_NOT_FOUND);
    };
    let needed = (DESC_VALUE_HDR + entry.data.len()).max(DESC_VALUE_MIN);
    let Ok(needed_u16) = u16::try_from(needed) else {
        return E_OUTOFMEMORY;
    };
    if !descriptor_value_size_required.is_null() {
        ptr::write_unaligned(descriptor_value_size_required, needed_u16);
    }
    if data_size < needed || descriptor_value.is_null() {
        return hr_from_win32(ERROR_MORE_DATA);
    }
    let dst = descriptor_value.cast::<u8>();
    ptr::write_bytes(dst, 0, DESC_VALUE_MIN);
    ptr::copy_nonoverlapping(entry.descriptor_type.to_le_bytes().as_ptr(), dst, 4);
    ptr::copy_nonoverlapping(entry.uuid_raw.as_ptr(), dst.add(4), 20);
    ptr::copy_nonoverlapping(entry.detail_raw.as_ptr(), dst.add(24), 48);
    let len_u32 = entry.data.len() as u32;
    ptr::copy_nonoverlapping(len_u32.to_le_bytes().as_ptr(), dst.add(72), 4);
    if !entry.data.is_empty() {
        ptr::copy_nonoverlapping(entry.data.as_ptr(), dst.add(DESC_VALUE_HDR), entry.data.len());
    }
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTSetCharacteristicValue(
    h_device: HANDLE,
    characteristic: *const c_void,
    characteristic_value: *const c_void,
    reliable_write_context: u64,
    flags: u32,
) -> HRESULT {
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || characteristic.is_null()
        || characteristic_value.is_null()
    {
        return E_INVALIDARG;
    }
    let Some(ch_raw) = read_bytes_exact(characteristic as usize, CHAR_SIZE) else {
        return E_POINTER;
    };
    let Some(hdr) = read_bytes_exact(characteristic_value as usize, CHAR_VALUE_HDR) else {
        return E_POINTER;
    };
    let val_len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    if val_len > GATT_MAX_VALUE_BYTES {
        return E_INVALIDARG;
    }
    let Some(data_addr) = (characteristic_value as usize).checked_add(CHAR_VALUE_HDR) else {
        return E_POINTER;
    };
    let Some(data) = read_bytes_exact(data_addr, val_len) else {
        return E_POINTER;
    };
    let val_handle = u16::from_le_bytes([ch_raw[26], ch_raw[27]]);
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get_mut(&(h_device as usize)) else {
        return hr_from_win32(ERROR_INVALID_HANDLE);
    };
    if reliable_write_context != 0 {
        let Some(staged) = dev.reliable_writes.get_mut(&reliable_write_context) else {
            return E_INVALIDARG;
        };
        if staged.len() >= GATT_MAX_STAGED_WRITES {
            return E_OUTOFMEMORY;
        }
        staged.push((val_handle, data));
    } else {
        if !dev.char_values.contains_key(&val_handle) && dev.char_values.len() >= GATT_MAX_VALUES {
            return E_OUTOFMEMORY;
        }
        dev.char_values.insert(val_handle, data);
    }
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTSetDescriptorValue(
    h_device: HANDLE,
    descriptor: *const c_void,
    descriptor_value: *const c_void,
    flags: u32,
) -> HRESULT {
    if is_invalid_handle(h_device) {
        return E_HANDLE;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || descriptor.is_null()
        || descriptor_value.is_null()
    {
        return E_INVALIDARG;
    }
    let Some(desc_raw) = read_bytes_exact(descriptor as usize, DESC_SIZE) else {
        return E_POINTER;
    };
    let Some(hdr) = read_bytes_exact(descriptor_value as usize, DESC_VALUE_HDR) else {
        return E_POINTER;
    };
    let desc_type = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if !(0..=GATT_DESC_TYPE_MAX).contains(&desc_type) {
        return E_INVALIDARG;
    }
    let val_len = u32::from_le_bytes([hdr[72], hdr[73], hdr[74], hdr[75]]) as usize;
    if val_len > GATT_MAX_VALUE_BYTES {
        return E_INVALIDARG;
    }
    let Some(data_addr) = (descriptor_value as usize).checked_add(DESC_VALUE_HDR) else {
        return E_POINTER;
    };
    let Some(data) = read_bytes_exact(data_addr, val_len) else {
        return E_POINTER;
    };
    let attr_handle = u16::from_le_bytes([desc_raw[28], desc_raw[29]]);
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = state.devices.get_mut(&(h_device as usize)) else {
        return hr_from_win32(ERROR_INVALID_HANDLE);
    };
    let Some(entry) = dev.descriptors.iter_mut().find(|d| d.attribute_handle == attr_handle) else {
        return hr_from_win32(ERROR_NOT_FOUND);
    };
    entry.descriptor_type = desc_type;
    entry.detail_raw.copy_from_slice(&hdr[24..72]);
    entry.data = data;
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTRegisterEvent(
    h_service: HANDLE,
    event_type: i32,
    event_parameter_in: *const c_void,
    callback: *const c_void,
    callback_context: *const c_void,
    p_event_handle: *mut isize,
    flags: u32,
) -> HRESULT {
    if p_event_handle.is_null() {
        return E_POINTER;
    }
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0
        || event_type != GATT_EVENT_VALUE_CHANGED
        || event_parameter_in.is_null()
        || callback.is_null()
    {
        return E_INVALIDARG;
    }
    if is_invalid_handle(h_service) {
        return E_HANDLE;
    }
    if !span_accessible(p_event_handle as usize, size_of::<isize>(), true) {
        return E_POINTER;
    }
    let Some(reg_hdr) = read_bytes_exact(event_parameter_in as usize, EVENT_REG_HDR) else {
        return E_POINTER;
    };
    let num_chars = u16::from_le_bytes([reg_hdr[0], reg_hdr[1]]) as usize;
    if num_chars == 0 || num_chars > GATT_MAX_REG_CHARS {
        return E_INVALIDARG;
    }
    let total_reg = EVENT_REG_HDR + num_chars * CHAR_SIZE;
    let Some(reg_bytes) = read_bytes_exact(event_parameter_in as usize, total_reg) else {
        return E_POINTER;
    };
    let mut char_handles = Vec::with_capacity(num_chars);
    for i in 0..num_chars {
        let base = EVENT_REG_HDR + i * CHAR_SIZE;
        char_handles.push(u16::from_le_bytes([reg_bytes[base + 24], reg_bytes[base + 25]]));
    }
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.devices.contains_key(&(h_service as usize)) {
        ptr::write_unaligned(p_event_handle, 0);
        return hr_from_win32(ERROR_INVALID_HANDLE);
    }
    if state.events.len() >= GATT_MAX_EVENTS {
        return E_OUTOFMEMORY;
    }
    let handle = state.next_event;
    state.next_event = handle.wrapping_add(1).max(1);
    state.events.insert(
        handle,
        GattEventRegistration {
            _service_handle: h_service as usize,
            _callback: callback as usize,
            _context: callback_context as usize,
            _char_handles: char_handles,
        },
    );
    ptr::write_unaligned(p_event_handle, handle as isize);
    S_OK
}

pub unsafe extern "win64" fn BluetoothGATTUnregisterEvent(
    event_handle: isize,
    flags: u32,
) -> HRESULT {
    if (flags & !BLUETOOTH_GATT_FLAG_MASK) != 0 {
        return E_INVALIDARG;
    }
    if event_handle == 0 || event_handle == -1 {
        return E_HANDLE;
    }
    let mut state = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.events.remove(&(event_handle as usize)).is_some() {
        S_OK
    } else {
        E_HANDLE
    }
}

pub unsafe extern "win64" fn BluetoothSendAuthenticationResponse(
    h_radio: HANDLE,
    pbtdi: *const BluetoothDeviceInfo,
    psz_passkey: LPCWSTR,
) -> DWORD {
    if pbtdi.is_null() || psz_passkey.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !span_accessible(pbtdi as usize, size_of::<BluetoothDeviceInfo>(), false) {
        return ERROR_INVALID_PARAMETER;
    }
    let info = ptr::read_unaligned(pbtdi);
    if info.dw_size != size_of::<BluetoothDeviceInfo>() as DWORD {
        return ERROR_REVISION_MISMATCH;
    }
    let start = psz_passkey as usize;
    let max_units = BTH_MAX_PIN_SIZE + 2;
    let limit = inaccessible(start, max_units * 2, false)
        .map_or(max_units, |stop| stop.saturating_sub(start) / 2);
    if limit == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let units = read_wide_units_z(psz_passkey, limit);
    if units.len() == limit || units.is_empty() || units.len() > BTH_MAX_PIN_SIZE {
        return ERROR_INVALID_PARAMETER;
    }
    let mut payload = [0u8; 32];
    for (i, &u) in units.iter().enumerate() {
        if u > 0xFF {
            return ERROR_INVALID_PARAMETER;
        }
        payload[i] = u as u8;
    }
    payload[BTH_MAX_PIN_SIZE] = units.len() as u8;
    let resp = BluetoothAuthenticateResponse {
        bth_address_remote: info.address,
        auth_method: BLUETOOTH_AUTHENTICATION_METHOD_LEGACY,
        payload,
        negative_response: 0,
        _pad: [0; 3],
    };
    super::BluetoothSendAuthenticationResponseEx(h_radio, &resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    const TEST_DEV: usize = 0x5447_1001;
    const ERROR_CALL_NOT_IMPLEMENTED: DWORD = 120;

    struct DeviceGuard(usize);
    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            let mut st = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
            st.devices.remove(&self.0);
            st.events.retain(|_, ev| ev._service_handle != self.0);
        }
    }

    fn seed_device(handle: usize) -> DeviceGuard {
        let mut st = gatt_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut dev = GattDevice::default();
        let mut svc_raw = [0u8; SERVICE_SIZE];
        svc_raw[0] = 1;
        svc_raw[4..6].copy_from_slice(&0x180Fu16.to_le_bytes());
        svc_raw[20..22].copy_from_slice(&0x0010u16.to_le_bytes());
        dev.included_services.push(IncludedServiceEntry {
            parent_handle: 0x0001,
            raw: svc_raw,
        });
        let mut uuid_raw = [0u8; 20];
        uuid_raw[0] = 1;
        uuid_raw[4..6].copy_from_slice(&0x2902u16.to_le_bytes());
        dev.descriptors.push(DescriptorEntry {
            service_handle: 0x0001,
            characteristic_handle: 0x0002,
            descriptor_type: 2,
            uuid_raw,
            attribute_handle: 0x0004,
            detail_raw: [0u8; 48],
            data: vec![0x01, 0x00],
        });
        st.devices.insert(handle, dev);
        DeviceGuard(handle)
    }

    #[test]
    fn gatt_exports_registered_and_reject_unknown_handles() {
        for sym in [
            "BluetoothGATTAbortReliableWrite",
            "BluetoothGATTBeginReliableWrite",
            "BluetoothGATTEndReliableWrite",
            "BluetoothGATTGetDescriptorValue",
            "BluetoothGATTGetDescriptors",
            "BluetoothGATTGetIncludedServices",
            "BluetoothGATTRegisterEvent",
            "BluetoothGATTSetCharacteristicValue",
            "BluetoothGATTSetDescriptorValue",
            "BluetoothGATTUnregisterEvent",
            "BluetoothSendAuthenticationResponse",
        ] {
            let fp = crate::lookup("bluetoothapis.dll", sym).expect(sym);
            assert!(!crate::is_wine_stub(fp), "still stub: {sym}");
        }
        unsafe {
            let unknown = 0x5447_9999usize as HANDLE;
            let mut ctx = 0u64;
            let mut actual = 77u16;
            assert_eq!(BluetoothGATTBeginReliableWrite(unknown, ptr::null_mut(), 0), E_POINTER);
            assert_eq!(BluetoothGATTBeginReliableWrite(unknown, &mut ctx, 0x8000), E_INVALIDARG);
            assert_eq!(BluetoothGATTBeginReliableWrite(ptr::null_mut(), &mut ctx, 0), E_HANDLE);
            assert_eq!(BluetoothGATTBeginReliableWrite(unknown, &mut ctx, 0), E_HANDLE);
            assert_eq!(BluetoothGATTEndReliableWrite(unknown, 0, 0), E_INVALIDARG);
            assert_eq!(BluetoothGATTAbortReliableWrite(unknown, 1, 0), E_HANDLE);
            assert_eq!(
                BluetoothGATTGetIncludedServices(unknown, ptr::null(), 0, ptr::null_mut(), &mut actual, 0),
                E_HANDLE
            );
            assert_eq!(actual, 0);
            assert_eq!(BluetoothGATTUnregisterEvent(0, 0), E_HANDLE);
            assert_eq!(BluetoothGATTUnregisterEvent(0x9999, 0x80), E_INVALIDARG);
            assert_eq!(BluetoothGATTUnregisterEvent(0x9999, 0), E_HANDLE);
        }
    }

    #[test]
    fn gatt_local_store_roundtrip_and_unaligned_io() {
        let _guard = seed_device(TEST_DEV);
        let dev = TEST_DEV as HANDLE;
        unsafe {
            // Unaligned parent service query (handle 0x0001 at offset 20)
            let mut parent_buf = [0u8; SERVICE_SIZE + 1];
            parent_buf[1 + 20..1 + 22].copy_from_slice(&0x0001u16.to_le_bytes());
            let mut actual = 0u16;
            assert_eq!(
                BluetoothGATTGetIncludedServices(dev, parent_buf.as_ptr().add(1).cast(), 0, ptr::null_mut(), &mut actual, 0),
                hr_from_win32(ERROR_MORE_DATA)
            );
            assert_eq!(actual, 1);
            let mut svc_out = [0u8; SERVICE_SIZE + 1];
            assert_eq!(
                BluetoothGATTGetIncludedServices(dev, parent_buf.as_ptr().add(1).cast(), 1, svc_out.as_mut_ptr().add(1).cast(), &mut actual, 0),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([svc_out[21], svc_out[22]]), 0x0010);

            // Descriptors & descriptor value round-trip
            let mut ch = [0u8; CHAR_SIZE];
            ch[0..2].copy_from_slice(&0x0001u16.to_le_bytes());
            ch[24..26].copy_from_slice(&0x0002u16.to_le_bytes());
            ch[26..28].copy_from_slice(&0x0003u16.to_le_bytes());
            assert_eq!(
                BluetoothGATTGetDescriptors(dev, ch.as_ptr().cast(), 0, ptr::null_mut(), &mut actual, 0),
                hr_from_win32(ERROR_MORE_DATA)
            );
            assert_eq!(actual, 1);
            let mut desc_out = [0u8; DESC_SIZE];
            assert_eq!(
                BluetoothGATTGetDescriptors(dev, ch.as_ptr().cast(), 1, desc_out.as_mut_ptr().cast(), &mut actual, 0),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([desc_out[28], desc_out[29]]), 0x0004);

            let mut req = 0u16;
            assert_eq!(
                BluetoothGATTGetDescriptorValue(dev, desc_out.as_ptr().cast(), 0, ptr::null_mut(), &mut req, 0),
                hr_from_win32(ERROR_MORE_DATA)
            );
            assert_eq!(req as usize, DESC_VALUE_MIN);
            let mut dv = vec![0u8; DESC_VALUE_MIN + 4];
            assert_eq!(
                BluetoothGATTGetDescriptorValue(dev, desc_out.as_ptr().cast(), dv.len() as u32, dv.as_mut_ptr().cast(), &mut req, 0),
                S_OK
            );
            assert_eq!(&dv[76..78], &[0x01, 0x00]);
            dv[72..76].copy_from_slice(&3u32.to_le_bytes());
            dv[76..79].copy_from_slice(&[0xAA, 0xBB, 0xCC]);
            assert_eq!(
                BluetoothGATTSetDescriptorValue(dev, desc_out.as_ptr().cast(), dv.as_ptr().cast(), 0),
                S_OK
            );
            let mut dv2 = vec![0u8; DESC_VALUE_MIN + 4];
            assert_eq!(
                BluetoothGATTGetDescriptorValue(dev, desc_out.as_ptr().cast(), dv2.len() as u32, dv2.as_mut_ptr().cast(), &mut req, 0),
                S_OK
            );
            assert_eq!(&dv2[76..79], &[0xAA, 0xBB, 0xCC]);

            // Reliable write commit & abort
            let mut tx = 0u64;
            assert_eq!(BluetoothGATTBeginReliableWrite(dev, &mut tx, 0), S_OK);
            assert_ne!(tx, 0);
            let mut cv = [0u8; 8];
            cv[0..4].copy_from_slice(&2u32.to_le_bytes());
            cv[4..6].copy_from_slice(&[0x12, 0x34]);
            assert_eq!(BluetoothGATTSetCharacteristicValue(dev, ch.as_ptr().cast(), cv.as_ptr().cast(), tx, 0), S_OK);
            assert_eq!(BluetoothGATTAbortReliableWrite(dev, tx, 0), S_OK);
            assert!(gatt_state().lock().unwrap().devices[&TEST_DEV].char_values.is_empty());

            assert_eq!(BluetoothGATTBeginReliableWrite(dev, &mut tx, 0), S_OK);
            assert_eq!(BluetoothGATTSetCharacteristicValue(dev, ch.as_ptr().cast(), cv.as_ptr().cast(), tx, 0), S_OK);
            assert_eq!(BluetoothGATTEndReliableWrite(dev, tx, 0), S_OK);
            assert_eq!(gatt_state().lock().unwrap().devices[&TEST_DEV].char_values[&0x0003], vec![0x12, 0x34]);

            // Event registration & unregistration
            let mut reg = [0u8; EVENT_REG_MIN];
            reg[0..2].copy_from_slice(&1u16.to_le_bytes());
            reg[4..4 + CHAR_SIZE].copy_from_slice(&ch);
            let mut ev_h: isize = 0;
            assert_eq!(
                BluetoothGATTRegisterEvent(dev, 0, reg.as_ptr().cast(), 0x1000usize as *const c_void, ptr::null(), &mut ev_h, 0),
                S_OK
            );
            assert_ne!(ev_h, 0);
            assert_eq!(BluetoothGATTUnregisterEvent(ev_h, 0), S_OK);
            assert_eq!(BluetoothGATTUnregisterEvent(ev_h, 0), E_HANDLE);
        }
    }

    #[test]
    fn send_auth_response_validates_and_delegates() {
        unsafe {
            let pin = to_wide_z("1234");
            let empty = to_wide_z("");
            let long_pin = to_wide_z("0123456789ABCDEFG");
            let mut info: BluetoothDeviceInfo = std::mem::zeroed();
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), ptr::null(), pin.as_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), &info, ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), &info, pin.as_ptr()), ERROR_REVISION_MISMATCH);
            info.dw_size = size_of::<BluetoothDeviceInfo>() as DWORD;
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), &info, empty.as_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), &info, long_pin.as_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(BluetoothSendAuthenticationResponse(ptr::null_mut(), &info, pin.as_ptr()), ERROR_CALL_NOT_IMPLEMENTED);
        }
    }
}
