// Ported from Wine 11.23 dlls/bluetoothapis/ (LGPL-2.1-or-later)

//! Windows Bluetooth APIs (`bluetoothapis.dll`).
//!
//! Provides parameter-validated radio/device enumeration, authentication listener
//! registration, BLE GATT query entry points, and a complete Bluetooth Service
//! Discovery Protocol (SDP) binary stream parser.

mod strings;
mod bt207;
pub use bt207::{
    BluetoothGetServicePnpInstance, BthpCleanupBRDeviceNode, BthpCleanupLEDeviceNodes,
    BthpEnableAllServices,
};
// @exports BluetoothGetServicePnpInstance BthpCleanupBRDeviceNode BthpCleanupLEDeviceNodes BthpEnableAllServices
mod radio196;
pub use radio196::{BthpEnableRadioSoftware, BthpIsRadioSoftwareEnabled};
// @exports BthpEnableRadioSoftware BthpIsRadioSoftwareEnabled
mod bt53;
pub use bt53::*;
mod gatt;
pub use gatt::*;
// @exports BluetoothGATTAbortReliableWrite BluetoothGATTBeginReliableWrite BluetoothGATTEndReliableWrite
// @exports BluetoothGATTGetDescriptorValue BluetoothGATTGetDescriptors BluetoothGATTGetIncludedServices
// @exports BluetoothGATTRegisterEvent BluetoothGATTSetCharacteristicValue BluetoothGATTSetDescriptorValue
// @exports BluetoothGATTUnregisterEvent BluetoothSendAuthenticationResponse
mod sdp63;
pub use sdp63::*;
// @exports BluetoothFindFirstService BluetoothFindFirstServiceEx BluetoothFindNextService BluetoothFindServiceClose
// @exports BluetoothEnumerateInstalledServices BluetoothEnumerateInstalledServicesEx BluetoothEnumerateLocalServices
// @exports BluetoothGetLocalServiceInfo BluetoothSetLocalServiceInfo BluetoothSetServiceState BluetoothSetServiceStateEx
// @exports BthpSetServiceState BthpSetServiceStateEx BluetoothUpdateDeviceRecord BthpFindPnpInfo BthpIsTopOfServiceGroup
// @exports BthpIsBluetoothServiceRunning FindNextOpenVCOMPort InstallIncomingComPort
// @exports BthpCleanupDeviceLocalServices BthpCleanupDeviceRemoteServices
// @exports BluetoothAddressToString BthpTranspose16Bits BthpTranspose32Bits BthpTransposeAndExtendBytes BthpInnerRecord BthpNextRecord BthpMapStatusToErr
// @exports BluetoothFindFirstBrowseGroup BluetoothFindNextBrowseGroup BluetoothFindBrowseGroupClose
// @exports BluetoothFindFirstClassId BluetoothFindNextClassId BluetoothFindClassIdClose
// @exports BluetoothFindFirstProfileDescriptor BluetoothFindNextProfileDescriptor BluetoothFindProfileDescriptorClose
// @exports BluetoothFindFirstProtocolDescriptorStack BluetoothFindNextProtocolDescriptorStack BluetoothFindProtocolDescriptorStackClose
// @exports BluetoothFindFirstProtocolEntry BluetoothFindNextProtocolEntry BluetoothFindProtocolEntryClose
// @exports BthpCheckForUnsupportedGuid ShouldForceAuthentication BthpRegisterForAuthentication

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::kernel32::memory::inaccessible;
use crate::teb::set_last_error;
use crate::types::{BOOL, DWORD, FALSE, HANDLE, HRESULT, HWND, TRUE, WCHAR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Win32 / HRESULT error constants
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_INVALID_DATA: DWORD = 13;
const ERROR_OUTOFMEMORY: DWORD = 14;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_CALL_NOT_IMPLEMENTED: DWORD = 120;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_NO_MORE_ITEMS: DWORD = 259;
const ERROR_NOT_FOUND: DWORD = 1168;
const ERROR_REVISION_MISMATCH: DWORD = 1306;

const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006_u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;

#[inline]
const fn hresult_from_win32(err: DWORD) -> HRESULT {
    if err == 0 {
        0
    } else {
        ((err & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Win64 ABI structures (exact x86_64-pc-windows-msvc layouts)
// ---------------------------------------------------------------------------

pub const BLUETOOTH_MAX_NAME_SIZE: usize = 248;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothFindRadioParams {
    pub dw_size: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothRadioInfo {
    pub dw_size: DWORD,
    pub _pad0: u32,
    pub address: u64,
    pub sz_name: [WCHAR; BLUETOOTH_MAX_NAME_SIZE],
    pub ul_class_of_device: u32,
    pub lmp_subversion: u16,
    pub manufacturer: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothDeviceInfo {
    pub dw_size: DWORD,
    pub _pad0: u32,
    pub address: u64,
    pub ul_class_of_device: u32,
    pub f_connected: BOOL,
    pub f_remembered: BOOL,
    pub f_authenticated: BOOL,
    pub st_last_seen: [u16; 8],
    pub st_last_used: [u16; 8],
    pub sz_name: [WCHAR; BLUETOOTH_MAX_NAME_SIZE],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothDeviceSearchParams {
    pub dw_size: DWORD,
    pub f_return_authenticated: BOOL,
    pub f_return_remembered: BOOL,
    pub f_return_unknown: BOOL,
    pub f_return_connected: BOOL,
    pub f_issue_inquiry: BOOL,
    pub c_timeout_multiplier: u8,
    pub _pad: [u8; 7],
    pub h_radio: HANDLE,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothAuthenticateResponse {
    pub bth_address_remote: u64,
    pub auth_method: u32,
    pub payload: [u8; 32],
    pub negative_response: u8,
    pub _pad: [u8; 3],
}

// Bluetooth authentication methods
const BLUETOOTH_AUTHENTICATION_METHOD_LEGACY: u32 = 1;
const BLUETOOTH_AUTHENTICATION_METHOD_OOB: u32 = 2;
const BLUETOOTH_AUTHENTICATION_METHOD_NUMERIC_COMPARISON: u32 = 3;
const BLUETOOTH_AUTHENTICATION_METHOD_PASSKEY_NOTIFICATION: u32 = 4;
const BLUETOOTH_AUTHENTICATION_METHOD_PASSKEY: u32 = 5;

// MITM requirements
const MITM_PROTECTION_NOT_DEFINED: u32 = 0xff;

// ---------------------------------------------------------------------------
// SDP types & constants (bthsdpdef.h)
// ---------------------------------------------------------------------------

pub const SDP_TYPE_NIL: u32 = 0x00;
pub const SDP_TYPE_UINT: u32 = 0x01;
pub const SDP_TYPE_INT: u32 = 0x02;
pub const SDP_TYPE_UUID: u32 = 0x03;
pub const SDP_TYPE_STRING: u32 = 0x04;
pub const SDP_TYPE_BOOLEAN: u32 = 0x05;
pub const SDP_TYPE_SEQUENCE: u32 = 0x06;
pub const SDP_TYPE_ALTERNATIVE: u32 = 0x07;
pub const SDP_TYPE_URL: u32 = 0x08;

pub const SDP_ST_NONE: u32 = 0x0000;
pub const SDP_ST_UINT8: u32 = 0x0010;
pub const SDP_ST_UINT16: u32 = 0x0110;
pub const SDP_ST_UINT32: u32 = 0x0210;
pub const SDP_ST_UINT64: u32 = 0x0310;
pub const SDP_ST_UINT128: u32 = 0x0410;
pub const SDP_ST_INT8: u32 = 0x0020;
pub const SDP_ST_INT16: u32 = 0x0120;
pub const SDP_ST_INT32: u32 = 0x0220;
pub const SDP_ST_INT64: u32 = 0x0320;
pub const SDP_ST_INT128: u32 = 0x0420;
pub const SDP_ST_UUID16: u32 = 0x0130;
// Windows SDK bthsdpdef.h historically defines SDP_ST_UUID32 = 0x0220 (same as SDP_ST_INT32).
pub const SDP_ST_UUID32: u32 = 0x0220;
pub const SDP_ST_UUID128: u32 = 0x0430;

const SDP_SIZE_DESC_1_BYTE: u8 = 0;
const SDP_SIZE_DESC_2_BYTES: u8 = 1;
const SDP_SIZE_DESC_4_BYTES: u8 = 2;
const SDP_SIZE_DESC_8_BYTES: u8 = 3;
const SDP_SIZE_DESC_16_BYTES: u8 = 4;
const SDP_SIZE_DESC_NEXT_UINT8: u8 = 5;
const SDP_SIZE_DESC_NEXT_UINT16: u8 = 6;
const SDP_SIZE_DESC_NEXT_UINT32: u8 = 7;

/// x86-64 ABI layout of `SDP_ELEMENT_DATA` (24 bytes).
///
/// `data` overlays the C union:
/// - scalars (`uint8`..`uint64`, `int8`..`int64`, `booleanVal`, `uuid16`, `uuid32`) at offset 0
/// - `uint128`/`int128`: `LowPart: u64` at bytes 0..8, `HighPart: u64` at bytes 8..16
/// - `string`/`url`/`sequence`/`alternative`: `value: *mut u8` at bytes 0..8, `length: u32` at bytes 8..12
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdpElementData {
    pub type_: u32,
    pub specific_type: u32,
    pub data: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdpStringTypeData {
    pub encoding: u16,
    pub mibe_num: u16,
    pub attribute_id: u16,
}

// ---------------------------------------------------------------------------
// Authentication registration registry (thread-safe, handle-validated)
// ---------------------------------------------------------------------------

struct AuthListener {
    all_devices: bool,
    addr: u64,
    callback: usize,
    user_data: usize,
    is_ex: bool,
}

static AUTH_LISTENERS: OnceLock<Mutex<HashMap<usize, AuthListener>>> = OnceLock::new();
static NEXT_AUTH_HANDLE: AtomicUsize = AtomicUsize::new(0x000B_7001);

fn auth_table() -> &'static Mutex<HashMap<usize, AuthListener>> {
    AUTH_LISTENERS.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------------------
// Radio & Device Enumeration APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothFindFirstRadio(
    params: *const BluetoothFindRadioParams,
    ph_radio: *mut HANDLE,
) -> HANDLE {
    if params.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let p = ptr::read_unaligned(params);
    if p.dw_size != std::mem::size_of::<BluetoothFindRadioParams>() as DWORD {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    if !ph_radio.is_null() {
        ptr::write_unaligned(ph_radio, ptr::null_mut());
    }
    // No Win32 BTHPORT radio device nodes exposed on this host.
    set_last_error(ERROR_NO_MORE_ITEMS);
    ptr::null_mut()
}

pub unsafe extern "win64" fn BluetoothFindNextRadio(
    find_handle: HANDLE,
    _ph_radio: *mut HANDLE,
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn BluetoothFindRadioClose(find_handle: HANDLE) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn BluetoothGetRadioInfo(
    h_radio: HANDLE,
    info: *mut BluetoothRadioInfo,
) -> DWORD {
    if h_radio.is_null() || info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = ptr::read_unaligned(info as *const DWORD);
    if dw_size != std::mem::size_of::<BluetoothRadioInfo>() as DWORD {
        return ERROR_REVISION_MISMATCH;
    }
    ERROR_INVALID_HANDLE
}

pub unsafe extern "win64" fn BluetoothFindFirstDevice(
    params: *const BluetoothDeviceSearchParams,
    info: *mut BluetoothDeviceInfo,
) -> HANDLE {
    if params.is_null() || info.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let p = ptr::read_unaligned(params);
    let info_size = ptr::read_unaligned(info as *const DWORD);
    if p.dw_size != std::mem::size_of::<BluetoothDeviceSearchParams>() as DWORD
        || info_size != std::mem::size_of::<BluetoothDeviceInfo>() as DWORD
    {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    if p.f_issue_inquiry != 0 && p.c_timeout_multiplier > 48 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    // No radios/devices discovered.
    set_last_error(ERROR_NO_MORE_ITEMS);
    ptr::null_mut()
}

pub unsafe extern "win64" fn BluetoothFindNextDevice(
    find_handle: HANDLE,
    _info: *mut BluetoothDeviceInfo,
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn BluetoothFindDeviceClose(find_handle: HANDLE) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn BluetoothGetDeviceInfo(
    h_radio: HANDLE,
    info: *mut BluetoothDeviceInfo,
) -> DWORD {
    if h_radio.is_null() {
        return E_HANDLE as DWORD;
    }
    if info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dev = ptr::read_unaligned(info);
    if dev.dw_size != std::mem::size_of::<BluetoothDeviceInfo>() as DWORD {
        return ERROR_REVISION_MISMATCH;
    }
    if (dev.address & 0x0000_FFFF_FFFF_FFFF) == 0 {
        return ERROR_NOT_FOUND;
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn BluetoothEnableDiscovery(
    _h_radio: HANDLE,
    _enabled: BOOL,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn BluetoothEnableIncomingConnections(
    _h_radio: HANDLE,
    _enabled: BOOL,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn BluetoothIsDiscoverable(_h_radio: HANDLE) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn BluetoothIsConnectable(_h_radio: HANDLE) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn BluetoothIsVersionAvailable(
    major_version: u8,
    minor_version: u8,
) -> BOOL {
    // Windows Bluetooth APIs 2.1 (Vista/Win7/Win10/Win11 baseline) are supported.
    if major_version < 2 || (major_version == 2 && minor_version <= 1) {
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// Authentication APIs
// ---------------------------------------------------------------------------

unsafe fn register_auth_common(
    device_info: *const BluetoothDeviceInfo,
    ph_reg_handle: *mut HANDLE,
    callback: *const c_void,
    param: *mut c_void,
    is_ex: bool,
) -> DWORD {
    if ph_reg_handle.is_null() || callback.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (all_devices, addr) = if device_info.is_null() {
        (true, 0u64)
    } else {
        let info = ptr::read_unaligned(device_info);
        if info.dw_size != std::mem::size_of::<BluetoothDeviceInfo>() as DWORD {
            return ERROR_INVALID_PARAMETER;
        }
        (false, info.address)
    };

    let handle = NEXT_AUTH_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        return ERROR_OUTOFMEMORY;
    }
    let listener = AuthListener {
        all_devices,
        addr,
        callback: callback as usize,
        user_data: param as usize,
        is_ex,
    };
    let mut table = auth_table().lock().unwrap_or_else(|e| e.into_inner());
    let _ = (
        listener.all_devices,
        listener.addr,
        listener.callback,
        listener.user_data,
        listener.is_ex,
    );
    table.insert(handle, listener);
    ptr::write_unaligned(ph_reg_handle, handle as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn BluetoothRegisterForAuthentication(
    device_info: *const BluetoothDeviceInfo,
    ph_reg_handle: *mut HANDLE,
    callback: *const c_void,
    param: *mut c_void,
) -> DWORD {
    register_auth_common(device_info, ph_reg_handle, callback, param, false)
}

pub unsafe extern "win64" fn BluetoothRegisterForAuthenticationEx(
    device_info: *const BluetoothDeviceInfo,
    ph_reg_handle: *mut HANDLE,
    callback: *const c_void,
    param: *mut c_void,
) -> DWORD {
    register_auth_common(device_info, ph_reg_handle, callback, param, true)
}

pub unsafe extern "win64" fn BluetoothUnregisterAuthentication(h_reg_handle: HANDLE) -> BOOL {
    if h_reg_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let key = h_reg_handle as usize;
    let mut table = auth_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.remove(&key).is_some() {
        set_last_error(ERROR_SUCCESS);
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn BluetoothAuthenticateDeviceEx(
    _hwnd_parent: HWND,
    _h_radio: HANDLE,
    device_info: *mut BluetoothDeviceInfo,
    _oob_info: *mut c_void,
    auth_req: u32,
) -> DWORD {
    if device_info.is_null() || (auth_req > 5 && auth_req != MITM_PROTECTION_NOT_DEFINED) {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = ptr::read_unaligned(device_info as *const DWORD);
    if dw_size != std::mem::size_of::<BluetoothDeviceInfo>() as DWORD {
        return ERROR_REVISION_MISMATCH;
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn BluetoothSendAuthenticationResponseEx(
    h_radio: HANDLE,
    auth_response: *const BluetoothAuthenticateResponse,
) -> DWORD {
    if auth_response.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let resp = ptr::read_unaligned(auth_response);
    match resp.auth_method {
        BLUETOOTH_AUTHENTICATION_METHOD_NUMERIC_COMPARISON => {}
        BLUETOOTH_AUTHENTICATION_METHOD_LEGACY
        | BLUETOOTH_AUTHENTICATION_METHOD_OOB
        | BLUETOOTH_AUTHENTICATION_METHOD_PASSKEY_NOTIFICATION
        | BLUETOOTH_AUTHENTICATION_METHOD_PASSKEY => return ERROR_CALL_NOT_IMPLEMENTED,
        _ => return ERROR_INVALID_PARAMETER,
    }
    if h_radio.is_null() {
        return ERROR_NO_MORE_ITEMS;
    }
    let table = auth_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn BluetoothRemoveDevice(address: *const u64) -> DWORD {
    if address.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let addr = ptr::read_unaligned(address);
    if (addr & 0x0000_FFFF_FFFF_FFFF) == 0 {
        return ERROR_NOT_FOUND;
    }
    ERROR_NOT_FOUND
}

// ---------------------------------------------------------------------------
// SDP (Service Discovery Protocol) binary parser (ported from Wine sdp.c)
// ---------------------------------------------------------------------------

#[inline]
fn sdp_basic_specific_type(elem_type: u8, size_desc: u8) -> u32 {
    match (elem_type as u32, size_desc) {
        (SDP_TYPE_UINT, SDP_SIZE_DESC_1_BYTE) => SDP_ST_UINT8,
        (SDP_TYPE_UINT, SDP_SIZE_DESC_2_BYTES) => SDP_ST_UINT16,
        (SDP_TYPE_UINT, SDP_SIZE_DESC_4_BYTES) => SDP_ST_UINT32,
        (SDP_TYPE_UINT, SDP_SIZE_DESC_8_BYTES) => SDP_ST_UINT64,
        (SDP_TYPE_UINT, SDP_SIZE_DESC_16_BYTES) => SDP_ST_UINT128,
        (SDP_TYPE_INT, SDP_SIZE_DESC_1_BYTE) => SDP_ST_INT8,
        (SDP_TYPE_INT, SDP_SIZE_DESC_2_BYTES) => SDP_ST_INT16,
        (SDP_TYPE_INT, SDP_SIZE_DESC_4_BYTES) => SDP_ST_INT32,
        (SDP_TYPE_INT, SDP_SIZE_DESC_8_BYTES) => SDP_ST_INT64,
        (SDP_TYPE_INT, SDP_SIZE_DESC_16_BYTES) => SDP_ST_INT128,
        (SDP_TYPE_UUID, SDP_SIZE_DESC_2_BYTES) => SDP_ST_UUID16,
        (SDP_TYPE_UUID, SDP_SIZE_DESC_4_BYTES) => SDP_ST_UUID32,
        (SDP_TYPE_UUID, SDP_SIZE_DESC_16_BYTES) => SDP_ST_UUID128,
        _ => SDP_ST_NONE,
    }
}

unsafe fn sdp_read_var_size(
    stream: *const u8,
    stream_size: usize,
    size_desc: u8,
) -> Option<(usize, u32)> {
    match size_desc {
        SDP_SIZE_DESC_NEXT_UINT8 => {
            if stream_size < 1 {
                return None;
            }
            Some((1, ptr::read_unaligned(stream) as u32))
        }
        SDP_SIZE_DESC_NEXT_UINT16 => {
            if stream_size < 2 {
                return None;
            }
            let bytes = [
                ptr::read_unaligned(stream),
                ptr::read_unaligned(stream.add(1)),
            ];
            Some((2, u16::from_be_bytes(bytes) as u32))
        }
        SDP_SIZE_DESC_NEXT_UINT32 => {
            if stream_size < 4 {
                return None;
            }
            let mut bytes = [0u8; 4];
            ptr::copy_nonoverlapping(stream, bytes.as_mut_ptr(), 4);
            Some((4, u32::from_be_bytes(bytes)))
        }
        _ => None,
    }
}

unsafe fn sdp_read_element_data(
    stream_start: *const u8,
    stream_size: usize,
) -> Result<(SdpElementData, usize), DWORD> {
    if stream_size < 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let elem = ptr::read_unaligned(stream_start);
    let elem_type = (elem & 0xF8) >> 3;
    let size_desc = elem & 0x07;

    let body = stream_start.add(1);
    let rem = stream_size - 1;
    let mut out = SdpElementData {
        type_: elem_type as u32,
        specific_type: SDP_ST_NONE,
        data: [0u8; 16],
    };

    match elem_type as u32 {
        SDP_TYPE_NIL => {
            if size_desc != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            Ok((out, 1))
        }
        SDP_TYPE_UINT | SDP_TYPE_INT | SDP_TYPE_UUID => {
            if size_desc > SDP_SIZE_DESC_16_BYTES {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let st = sdp_basic_specific_type(elem_type, size_desc);
            if st == SDP_ST_NONE {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let consumed = match st {
                SDP_ST_UINT8 | SDP_ST_INT8 => {
                    if rem < 1 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    out.data[0] = ptr::read_unaligned(body);
                    1
                }
                SDP_ST_UINT16 | SDP_ST_INT16 | SDP_ST_UUID16 => {
                    if rem < 2 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let val = u16::from_be_bytes([
                        ptr::read_unaligned(body),
                        ptr::read_unaligned(body.add(1)),
                    ]);
                    out.data[0..2].copy_from_slice(&val.to_ne_bytes());
                    2
                }
                // Note: SDP_ST_UUID32 == SDP_ST_INT32 (0x0220) per Windows SDK.
                SDP_ST_UINT32 | SDP_ST_INT32 => {
                    if rem < 4 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let mut b = [0u8; 4];
                    ptr::copy_nonoverlapping(body, b.as_mut_ptr(), 4);
                    let val = u32::from_be_bytes(b);
                    out.data[0..4].copy_from_slice(&val.to_ne_bytes());
                    4
                }
                SDP_ST_UINT64 | SDP_ST_INT64 => {
                    if rem < 8 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let mut b = [0u8; 8];
                    ptr::copy_nonoverlapping(body, b.as_mut_ptr(), 8);
                    let val = u64::from_be_bytes(b);
                    out.data[0..8].copy_from_slice(&val.to_ne_bytes());
                    8
                }
                SDP_ST_UINT128 | SDP_ST_INT128 => {
                    if rem < 16 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let mut hi_b = [0u8; 8];
                    let mut lo_b = [0u8; 8];
                    ptr::copy_nonoverlapping(body, hi_b.as_mut_ptr(), 8);
                    ptr::copy_nonoverlapping(body.add(8), lo_b.as_mut_ptr(), 8);
                    let hi = u64::from_be_bytes(hi_b);
                    let lo = u64::from_be_bytes(lo_b);
                    // SDP_ULARGE_INTEGER_16: LowPart at +0, HighPart at +8.
                    out.data[0..8].copy_from_slice(&lo.to_ne_bytes());
                    out.data[8..16].copy_from_slice(&hi.to_ne_bytes());
                    16
                }
                SDP_ST_UUID128 => {
                    if rem < 16 {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    let mut raw = [0u8; 16];
                    ptr::copy_nonoverlapping(body, raw.as_mut_ptr(), 16);
                    // Windows GUID layout: Data1 (BE u32), Data2 (BE u16),
                    // Data3 (BE u16), Data4 (8 raw network-order bytes unchanged).
                    let data1 = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
                    let data2 = u16::from_be_bytes([raw[4], raw[5]]);
                    let data3 = u16::from_be_bytes([raw[6], raw[7]]);
                    out.data[0..4].copy_from_slice(&data1.to_ne_bytes());
                    out.data[4..6].copy_from_slice(&data2.to_ne_bytes());
                    out.data[6..8].copy_from_slice(&data3.to_ne_bytes());
                    out.data[8..16].copy_from_slice(&raw[8..16]);
                    16
                }
                _ => return Err(ERROR_INVALID_PARAMETER),
            };
            out.specific_type = st;
            Ok((out, 1 + consumed))
        }
        SDP_TYPE_BOOLEAN => {
            if size_desc != SDP_SIZE_DESC_1_BYTE || rem < 1 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            out.data[0] = ptr::read_unaligned(body);
            Ok((out, 2))
        }
        SDP_TYPE_STRING | SDP_TYPE_URL | SDP_TYPE_SEQUENCE | SDP_TYPE_ALTERNATIVE => {
            if !(SDP_SIZE_DESC_NEXT_UINT8..=SDP_SIZE_DESC_NEXT_UINT32).contains(&size_desc) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let Some((size_bytes, payload_len)) = sdp_read_var_size(body, rem, size_desc) else {
                return Err(ERROR_INVALID_PARAMETER);
            };
            let rem_after_len = rem - size_bytes;
            if rem_after_len < payload_len as usize {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let total_len = 1usize + size_bytes + payload_len as usize;
            if elem_type as u32 == SDP_TYPE_STRING || elem_type as u32 == SDP_TYPE_URL {
                let val_ptr = body.add(size_bytes) as usize;
                out.data[0..8].copy_from_slice(&val_ptr.to_ne_bytes());
                out.data[8..12].copy_from_slice(&payload_len.to_ne_bytes());
            } else {
                // For containers, `value` points to the container header and `length` is total bytes.
                let val_ptr = stream_start as usize;
                let total_u32 = u32::try_from(total_len).map_err(|_| ERROR_INVALID_PARAMETER)?;
                out.data[0..8].copy_from_slice(&val_ptr.to_ne_bytes());
                out.data[8..12].copy_from_slice(&total_u32.to_ne_bytes());
            }
            Ok((out, total_len))
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

// SDP elements can contain borrowed pointers into the stream. Validate
// the entire declared span before handing one of those pointers to a caller.
fn sdp_readable(stream: *const u8, stream_size: u32) -> bool {
    !stream.is_null() && stream_size != 0
        && inaccessible(stream as usize, stream_size as usize, false).is_none()
}

fn sdp_writable<T>(out: *mut T) -> bool {
    !out.is_null() && inaccessible(out as usize, std::mem::size_of::<T>(), true).is_none()
}

pub unsafe extern "win64" fn BluetoothSdpGetElementData(
    stream: *const u8,
    stream_size: u32,
    data: *mut SdpElementData,
) -> DWORD {
    if !sdp_readable(stream, stream_size) || !sdp_writable(data) {
        return ERROR_INVALID_PARAMETER;
    }
    match sdp_read_element_data(stream, stream_size as usize) {
        Ok((elem, _)) => {
            ptr::write_unaligned(data, elem);
            ERROR_SUCCESS
        }
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn BluetoothSdpGetContainerElementData(
    stream: *const u8,
    stream_size: u32,
    handle: *mut HANDLE,
    data: *mut SdpElementData,
) -> DWORD {
    if !sdp_readable(stream, stream_size) || !sdp_writable(handle) || !sdp_writable(data) {
        return ERROR_INVALID_PARAMETER;
    }

    // Revalidate the sequence on every call. The caller may have supplied a
    // larger buffer containing siblings after the requested container.
    let total_size = stream_size as usize;
    let header = ptr::read_unaligned(stream);
    let element_type = (header >> 3) as u32;
    if !matches!(element_type, SDP_TYPE_SEQUENCE | SDP_TYPE_ALTERNATIVE) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some((size_bytes, payload_len)) = sdp_read_var_size(stream.add(1), total_size - 1, header & 7) else {
        return ERROR_INVALID_PARAMETER;
    };
    let header_len = 1 + size_bytes;
    if payload_len as usize > total_size - header_len {
        return ERROR_INVALID_PARAMETER;
    }
    let payload = stream.add(header_len) as usize;
    let end = payload + payload_len as usize;
    let cursor = ptr::read_unaligned(handle) as usize;
    let current = if cursor == 0 { payload } else { cursor };
    if current < payload || current > end {
        return ERROR_INVALID_PARAMETER;
    }
    if current == end {
        return ERROR_NO_MORE_ITEMS;
    }
    let elem_ptr = current as *const u8;
    let rem = end - current;
    match sdp_read_element_data(elem_ptr, rem) {
        Ok((elem, consumed)) => {
            ptr::write_unaligned(data, elem);
            let next_cursor = (elem_ptr as usize) + consumed;
            ptr::write_unaligned(handle, next_cursor as HANDLE);
            ERROR_SUCCESS
        }
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn BluetoothSdpEnumAttributes(
    stream: *const u8,
    stream_size: u32,
    callback: *const c_void,
    param: *mut c_void,
) -> BOOL {
    if stream.is_null() || callback.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut root = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0u8; 16],
    };
    if BluetoothSdpGetElementData(stream, stream_size, &mut root) != ERROR_SUCCESS {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }
    if root.type_ != SDP_TYPE_SEQUENCE && root.type_ != SDP_TYPE_ALTERNATIVE {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }

    let seq_ptr = usize::from_ne_bytes(root.data[0..8].try_into().unwrap()) as *const u8;
    let seq_len = u32::from_ne_bytes(root.data[8..12].try_into().unwrap());
    let mut cursor: HANDLE = ptr::null_mut();

    loop {
        let mut attr_id_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res =
            BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut attr_id_elem);
        if res == ERROR_NO_MORE_ITEMS {
            return TRUE;
        }
        if res != ERROR_SUCCESS
            || attr_id_elem.type_ != SDP_TYPE_UINT
            || attr_id_elem.specific_type != SDP_ST_UINT16
        {
            set_last_error(ERROR_INVALID_DATA);
            return FALSE;
        }
        let attr_id = u16::from_ne_bytes([attr_id_elem.data[0], attr_id_elem.data[1]]) as u32;

        let raw_attr_start = cursor as usize;
        let mut attr_val_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res =
            BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut attr_val_elem);
        let raw_attr_end = cursor as usize;
        if res != ERROR_SUCCESS || raw_attr_end < raw_attr_start {
            set_last_error(ERROR_INVALID_DATA);
            return FALSE;
        }
        let raw_attr_len = (raw_attr_end - raw_attr_start) as u32;

        let keep_going = crate::call_guest8(
            callback as usize,
            attr_id as u64,
            raw_attr_start as u64,
            raw_attr_len as u64,
            param as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if keep_going == 0 {
            return TRUE;
        }
    }
}

pub unsafe extern "win64" fn BluetoothSdpGetAttributeValue(
    stream: *const u8,
    stream_size: u32,
    attribute_id: u16,
    data: *mut SdpElementData,
) -> DWORD {
    if stream.is_null() || !sdp_writable(data) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut root = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0u8; 16],
    };
    if BluetoothSdpGetElementData(stream, stream_size, &mut root) != ERROR_SUCCESS {
        return ERROR_INVALID_PARAMETER;
    }
    if root.type_ != SDP_TYPE_SEQUENCE && root.type_ != SDP_TYPE_ALTERNATIVE {
        return ERROR_INVALID_PARAMETER;
    }

    let seq_ptr = usize::from_ne_bytes(root.data[0..8].try_into().unwrap()) as *const u8;
    let seq_len = u32::from_ne_bytes(root.data[8..12].try_into().unwrap());
    let mut cursor: HANDLE = ptr::null_mut();

    loop {
        let mut attr_id_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res =
            BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut attr_id_elem);
        if res == ERROR_NO_MORE_ITEMS {
            return ERROR_FILE_NOT_FOUND;
        }
        if res != ERROR_SUCCESS
            || attr_id_elem.type_ != SDP_TYPE_UINT
            || attr_id_elem.specific_type != SDP_ST_UINT16
        {
            return ERROR_INVALID_PARAMETER;
        }
        let id = u16::from_ne_bytes([attr_id_elem.data[0], attr_id_elem.data[1]]);

        let mut attr_val_elem = SdpElementData {
            type_: 0,
            specific_type: 0,
            data: [0u8; 16],
        };
        let res =
            BluetoothSdpGetContainerElementData(seq_ptr, seq_len, &mut cursor, &mut attr_val_elem);
        if res != ERROR_SUCCESS {
            return ERROR_INVALID_PARAMETER;
        }
        if id == attribute_id {
            ptr::write_unaligned(data, attr_val_elem);
            return ERROR_SUCCESS;
        }
    }
}

pub unsafe extern "win64" fn BluetoothSdpGetString(
    record_stream: *const u8,
    record_length: u32,
    string_data: *const SdpStringTypeData,
    string_offset: u16,
    out_string: *mut WCHAR,
    pcch_string_length: *mut u32,
) -> DWORD {
    if record_stream.is_null() || !sdp_writable(pcch_string_length) {
        return ERROR_INVALID_PARAMETER;
    }
    let (base_attr, mib) = if string_data.is_null() {
        match strings::language_base(record_stream, record_length) {
            Ok(language) => language,
            Err(status) => return status,
        }
    } else {
        if inaccessible(string_data as usize, std::mem::size_of::<SdpStringTypeData>(), false).is_some() {
            return ERROR_INVALID_PARAMETER;
        }
        let data = ptr::read_unaligned(string_data);
        (data.attribute_id, data.mibe_num)
    };
    let Some(target_attr) = base_attr.checked_add(string_offset) else {
        return ERROR_INVALID_PARAMETER;
    };

    let mut elem = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0u8; 16],
    };
    let res = BluetoothSdpGetAttributeValue(record_stream, record_length, target_attr, &mut elem);
    if res != ERROR_SUCCESS {
        return res;
    }
    if elem.type_ != SDP_TYPE_STRING {
        return ERROR_INVALID_PARAMETER;
    }
    let str_ptr = usize::from_ne_bytes(elem.data[0..8].try_into().unwrap()) as *const u8;
    let str_len = u32::from_ne_bytes(elem.data[8..12].try_into().unwrap()) as usize;
    let bytes = std::slice::from_raw_parts(str_ptr, str_len);
    let wide = match strings::decode(bytes, mib) {
        Ok(text) => text,
        Err(status) => return status,
    };
    let Ok(required) = u32::try_from(wide.len()) else { return ERROR_INVALID_DATA };
    let enough = !out_string.is_null() && ptr::read_unaligned(pcch_string_length) >= required;
    ptr::write_unaligned(pcch_string_length, required);
    if !enough {
        return ERROR_MORE_DATA;
    }
    if inaccessible(out_string as usize, std::mem::size_of_val(wide.as_slice()), true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    for (i, ch) in wide.iter().enumerate() {
        ptr::write_unaligned(out_string.add(i), *ch);
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// BLE GATT Query APIs (ported from Wine gatt.c)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothGATTGetServices(
    h_device: HANDLE,
    services_buffer_count: u16,
    services_buffer: *mut c_void,
    services_buffer_actual: *mut u16,
    _flags: u32,
) -> HRESULT {
    if services_buffer_actual.is_null() {
        return E_POINTER;
    }
    if services_buffer.is_null() != (services_buffer_count == 0) {
        return E_INVALIDARG;
    }
    if h_device.is_null() {
        return E_HANDLE;
    }
    ptr::write_unaligned(services_buffer_actual, 0);
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn BluetoothGATTGetCharacteristics(
    h_device: HANDLE,
    _service: *const c_void,
    characteristics_buffer_count: u16,
    characteristics_buffer: *mut c_void,
    characteristics_buffer_actual: *mut u16,
    _flags: u32,
) -> HRESULT {
    if characteristics_buffer_actual.is_null() {
        return E_POINTER;
    }
    if !characteristics_buffer.is_null() && characteristics_buffer_count == 0 {
        return E_INVALIDARG;
    }
    if h_device.is_null() {
        return E_HANDLE;
    }
    ptr::write_unaligned(characteristics_buffer_actual, 0);
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn BluetoothGATTGetCharacteristicValue(
    h_device: HANDLE,
    characteristic: *const c_void,
    characteristic_value_data_size: u32,
    characteristic_value: *mut c_void,
    characteristic_value_size_required: *mut u16,
    _flags: u32,
) -> HRESULT {
    if h_device.is_null() {
        return E_HANDLE;
    }
    if characteristic.is_null()
        || (characteristic_value_data_size == 0
            && characteristic_value.is_null()
            && characteristic_value_size_required.is_null())
        || (characteristic_value_data_size != 0 && characteristic_value_data_size < 8)
    {
        return E_INVALIDARG;
    }
    if characteristic_value_data_size != 0 && characteristic_value.is_null() {
        return E_POINTER;
    }
    hresult_from_win32(ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    let table = auth_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.is_empty() {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    #[test]
    fn bluetoothapis_struct_sizes_match_win64() {
        assert_eq!(std::mem::size_of::<BluetoothFindRadioParams>(), 4);
        assert_eq!(std::mem::size_of::<BluetoothRadioInfo>(), 520);
        assert_eq!(std::mem::size_of::<BluetoothDeviceInfo>(), 560);
        assert_eq!(std::mem::size_of::<BluetoothDeviceSearchParams>(), 40);
        assert_eq!(std::mem::size_of::<SdpElementData>(), 24);
    }

    #[test]
    fn bluetoothapis_radio_and_device_validation() {
        unsafe {
            let mut radio: HANDLE = 0x1234usize as HANDLE;
            // Null params -> ERROR_INVALID_PARAMETER
            assert!(BluetoothFindFirstRadio(ptr::null(), &mut radio).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Wrong dwSize -> ERROR_REVISION_MISMATCH
            let bad = BluetoothFindRadioParams { dw_size: 8 };
            assert!(BluetoothFindFirstRadio(&bad, &mut radio).is_null());
            assert_eq!(last_error(), ERROR_REVISION_MISMATCH);

            // Valid params -> no radios found -> ERROR_NO_MORE_ITEMS
            let good = BluetoothFindRadioParams {
                dw_size: std::mem::size_of::<BluetoothFindRadioParams>() as DWORD,
            };
            assert!(BluetoothFindFirstRadio(&good, &mut radio).is_null());
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert!(radio.is_null());

            assert_eq!(BluetoothFindRadioClose(ptr::null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(BluetoothFindNextRadio(ptr::null_mut(), &mut radio), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Device info validation
            let fake_radio = 1usize as HANDLE;
            let mut dev = BluetoothDeviceInfo {
                dw_size: 0,
                _pad0: 0,
                address: 0,
                ul_class_of_device: 0,
                f_connected: 0,
                f_remembered: 0,
                f_authenticated: 0,
                st_last_seen: [0; 8],
                st_last_used: [0; 8],
                sz_name: [0; BLUETOOTH_MAX_NAME_SIZE],
            };
            assert_eq!(BluetoothGetDeviceInfo(ptr::null_mut(), &mut dev), E_HANDLE as DWORD);
            assert_eq!(BluetoothGetDeviceInfo(fake_radio, ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(BluetoothGetDeviceInfo(fake_radio, &mut dev), ERROR_REVISION_MISMATCH);
            dev.dw_size = std::mem::size_of::<BluetoothDeviceInfo>() as DWORD;
            assert_eq!(BluetoothGetDeviceInfo(fake_radio, &mut dev), ERROR_NOT_FOUND);

            // Device search validation
            let mut sp = BluetoothDeviceSearchParams {
                dw_size: std::mem::size_of::<BluetoothDeviceSearchParams>() as DWORD,
                f_return_authenticated: TRUE,
                f_return_remembered: TRUE,
                f_return_unknown: FALSE,
                f_return_connected: TRUE,
                f_issue_inquiry: TRUE,
                c_timeout_multiplier: 49,
                _pad: [0; 7],
                h_radio: ptr::null_mut(),
            };
            assert!(BluetoothFindFirstDevice(&sp, &mut dev).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            sp.c_timeout_multiplier = 4;
            assert!(BluetoothFindFirstDevice(&sp, &mut dev).is_null());
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);

            assert_eq!(BluetoothIsDiscoverable(ptr::null_mut()), FALSE);
            assert_eq!(BluetoothIsConnectable(ptr::null_mut()), FALSE);
            assert_eq!(BluetoothEnableDiscovery(ptr::null_mut(), TRUE), FALSE);
            assert_eq!(BluetoothIsVersionAvailable(2, 1), TRUE);
            assert_eq!(BluetoothIsVersionAvailable(3, 0), FALSE);
        }
    }

    #[test]
    fn bluetoothapis_auth_registration_lifecycle() {
        unsafe extern "win64" fn dummy_cb(_param: *mut c_void, _ctx: *mut c_void) -> BOOL {
            TRUE
        }
        unsafe {
            let mut h1: HANDLE = ptr::null_mut();
            let mut h2: HANDLE = ptr::null_mut();
            assert_eq!(
                BluetoothRegisterForAuthenticationEx(
                    ptr::null(),
                    ptr::null_mut(),
                    dummy_cb as *const c_void,
                    ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothRegisterForAuthenticationEx(
                    ptr::null(),
                    &mut h1,
                    ptr::null(),
                    ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(
                BluetoothRegisterForAuthenticationEx(
                    ptr::null(),
                    &mut h1,
                    dummy_cb as *const c_void,
                    0x1234 as *mut c_void
                ),
                ERROR_SUCCESS
            );
            assert!(!h1.is_null());

            let dev = BluetoothDeviceInfo {
                dw_size: std::mem::size_of::<BluetoothDeviceInfo>() as DWORD,
                _pad0: 0,
                address: 0x0011_2233_4455,
                ul_class_of_device: 0,
                f_connected: 0,
                f_remembered: 0,
                f_authenticated: 0,
                st_last_seen: [0; 8],
                st_last_used: [0; 8],
                sz_name: [0; BLUETOOTH_MAX_NAME_SIZE],
            };
            assert_eq!(
                BluetoothRegisterForAuthentication(
                    &dev,
                    &mut h2,
                    dummy_cb as *const c_void,
                    ptr::null_mut()
                ),
                ERROR_SUCCESS
            );
            assert!(!h2.is_null());
            assert_ne!(h1, h2);

            assert_eq!(BluetoothUnregisterAuthentication(h1), TRUE);
            assert_eq!(BluetoothUnregisterAuthentication(h1), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(BluetoothUnregisterAuthentication(h2), TRUE);
            assert_eq!(BluetoothUnregisterAuthentication(ptr::null_mut()), FALSE);
        }
    }

    #[test]
    fn bluetoothapis_sdp_parse_and_enum() {
        let sdp_record: [u8; 74] = [
            0x35, 0x48, 0x09, 0x00, 0x00, 0x0a, 0x00, 0x01, 0x00, 0x00, 0x09, 0x00, 0x01, 0x35,
            0x03, 0x19, 0x12, 0x00, 0x09, 0x00, 0x05, 0x35, 0x03, 0x19, 0x10, 0x02, 0x09, 0x00,
            0x09, 0x35, 0x08, 0x35, 0x06, 0x19, 0x12, 0x00, 0x09, 0x01, 0x03, 0x09, 0x02, 0x00,
            0x09, 0x01, 0x03, 0x09, 0x02, 0x01, 0x09, 0x1d, 0x6b, 0x09, 0x02, 0x02, 0x09, 0x02,
            0x46, 0x09, 0x02, 0x03, 0x09, 0x05, 0x4d, 0x09, 0x02, 0x04, 0x28, 0x01, 0x09, 0x02,
            0x05, 0x09, 0x00, 0x02,
        ];

        unsafe extern "win64" fn enum_cb(
            attr_id: u32,
            _stream: *const u8,
            _len: u32,
            param: *mut c_void,
        ) -> BOOL {
            let ids = &mut *(param as *mut Vec<u32>);
            ids.push(attr_id);
            TRUE
        }

        unsafe {
            let mut elem = SdpElementData {
                type_: 0,
                specific_type: 0,
                data: [0; 16],
            };
            assert_eq!(BluetoothSdpGetElementData(&[0x00u8][0], 1, &mut elem), ERROR_SUCCESS);
            assert_eq!(elem.type_, SDP_TYPE_NIL);
            assert_eq!(elem.specific_type, SDP_ST_NONE);
            assert_eq!(
                BluetoothSdpGetElementData(&[0x01u8][0], 1, &mut elem),
                ERROR_INVALID_PARAMETER
            );

            let u16_bytes = [0x09u8, 0xde, 0xad];
            assert_eq!(
                BluetoothSdpGetElementData(u16_bytes.as_ptr(), u16_bytes.len() as u32, &mut elem),
                ERROR_SUCCESS
            );
            assert_eq!(elem.type_, SDP_TYPE_UINT);
            assert_eq!(elem.specific_type, SDP_ST_UINT16);
            assert_eq!(u16::from_ne_bytes([elem.data[0], elem.data[1]]), 0xdead);

            let str_bytes = [0x25u8, 0x06, b'f', b'o', b'o', b'b', b'a', b'r'];
            assert_eq!(
                BluetoothSdpGetElementData(str_bytes.as_ptr(), str_bytes.len() as u32, &mut elem),
                ERROR_SUCCESS
            );
            assert_eq!(elem.type_, SDP_TYPE_STRING);
            assert_eq!(u32::from_ne_bytes(elem.data[8..12].try_into().unwrap()), 6);

            let mut seen_ids: Vec<u32> = Vec::new();
            assert_eq!(
                BluetoothSdpEnumAttributes(
                    sdp_record.as_ptr(),
                    sdp_record.len() as u32,
                    enum_cb as *const c_void,
                    &mut seen_ids as *mut Vec<u32> as *mut c_void,
                ),
                TRUE
            );
            assert_eq!(
                seen_ids,
                vec![0x0, 0x1, 0x5, 0x9, 0x200, 0x201, 0x202, 0x203, 0x204, 0x205]
            );

            assert_eq!(
                BluetoothSdpGetAttributeValue(
                    sdp_record.as_ptr(),
                    sdp_record.len() as u32,
                    0x0000,
                    &mut elem
                ),
                ERROR_SUCCESS
            );
            assert_eq!(elem.type_, SDP_TYPE_UINT);
            assert_eq!(elem.specific_type, SDP_ST_UINT32);
            assert_eq!(
                u32::from_ne_bytes(elem.data[0..4].try_into().unwrap()),
                0x0001_0000
            );

            assert_eq!(
                BluetoothSdpGetAttributeValue(
                    sdp_record.as_ptr(),
                    sdp_record.len() as u32,
                    0x0204,
                    &mut elem
                ),
                ERROR_SUCCESS
            );
            assert_eq!(elem.type_, SDP_TYPE_BOOLEAN);
            assert_eq!(elem.data[0], 1);

            assert_eq!(
                BluetoothSdpGetAttributeValue(
                    sdp_record.as_ptr(),
                    sdp_record.len() as u32,
                    0x00ff,
                    &mut elem
                ),
                ERROR_FILE_NOT_FOUND
            );

            let str_rec: [u8; 14] = [
                0x35, 0x0c,
                0x09, 0x01, 0x00,
                0x25, 0x07, b'G', b'a', b'm', b'e', b'p', b'a', b'd',
            ];
            let mut out_w = [0u16; 16];
            let mut out_len = out_w.len() as u32;
            assert_eq!(
                BluetoothSdpGetString(
                    str_rec.as_ptr(),
                    str_rec.len() as u32,
                    ptr::null(),
                    0,
                    out_w.as_mut_ptr(),
                    &mut out_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out_len, 8);
            assert_eq!(String::from_utf16_lossy(&out_w[..7]), "Gamepad");

            // UUID128 decoding: Bluetooth SPP UUID 00001101-0000-1000-8000-00805F9B34FB
            // Header: type=SDP_TYPE_UUID (3 << 3 = 0x18) | size=SDP_SIZE_DESC_16_BYTES (4) = 0x1C
            let uuid128_bytes: [u8; 17] = [
                0x1C, 0x00, 0x00, 0x11, 0x01, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F,
                0x9B, 0x34, 0xFB,
            ];
            assert_eq!(
                BluetoothSdpGetElementData(
                    uuid128_bytes.as_ptr(),
                    uuid128_bytes.len() as u32,
                    &mut elem
                ),
                ERROR_SUCCESS
            );
            assert_eq!(elem.type_, SDP_TYPE_UUID);
            assert_eq!(elem.specific_type, SDP_ST_UUID128);
            assert_eq!(u32::from_ne_bytes(elem.data[0..4].try_into().unwrap()), 0x0000_1101);
            assert_eq!(u16::from_ne_bytes(elem.data[4..6].try_into().unwrap()), 0x0000);
            assert_eq!(u16::from_ne_bytes(elem.data[6..8].try_into().unwrap()), 0x1000);
            assert_eq!(&elem.data[8..16], &[0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB]);
        }
    }

    #[test]
    fn bluetoothapis_gatt_validation() {
        unsafe {
            let fake_dev = 1usize as HANDLE;
            let mut actual: u16 = 0;
            assert_eq!(
                BluetoothGATTGetServices(fake_dev, 0, ptr::null_mut(), ptr::null_mut(), 0),
                E_POINTER
            );
            assert_eq!(
                BluetoothGATTGetServices(fake_dev, 1, ptr::null_mut(), &mut actual, 0),
                E_INVALIDARG
            );
            assert_eq!(
                BluetoothGATTGetServices(ptr::null_mut(), 0, ptr::null_mut(), &mut actual, 0),
                E_HANDLE
            );
            assert_eq!(
                BluetoothGATTGetCharacteristics(
                    fake_dev,
                    ptr::null(),
                    0,
                    1usize as *mut c_void,
                    &mut actual,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                BluetoothGATTGetCharacteristicValue(
                    ptr::null_mut(),
                    1usize as *const c_void,
                    0,
                    ptr::null_mut(),
                    &mut actual,
                    0
                ),
                E_HANDLE
            );
            assert!(crate::lookup("bluetoothapis.dll", "BluetoothFindFirstRadio").is_some());
            assert!(crate::lookup("bluetoothapis.dll", "BluetoothSdpGetElementData").is_some());
            let bt_unload = crate::lookup("bluetoothapis.dll", "DllCanUnloadNow").unwrap();
            let uia_unload = crate::lookup("uiautomationcore.dll", "DllCanUnloadNow").unwrap();
            assert_ne!(bt_unload, uia_unload);
        }
    }
}
