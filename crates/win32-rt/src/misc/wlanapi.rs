// Ported from Wine 11.23 dlls/wlanapi/ (LGPL-2.1-or-later)

//! Windows Native Wi-Fi API (`wlanapi.dll`).
//!
//! Provides handle management, process-heap memory allocation (`WlanAllocateMemory`
//! / `WlanFreeMemory`), interface enumeration, notification callback registration,
//! reason code formatting, and honest error reporting for hardware WLAN queries.

mod config;
mod interfaces;
mod psd;
// @exports WlanDeleteProfile WlanRenameProfile WlanSaveTemporaryProfile WlanSetProfile
// @exports WlanSetProfileList WlanSetProfilePosition WlanGetProfileCustomUserData WlanSetProfileCustomUserData
// @exports WlanSetProfileEapUserData WlanSetProfileEapXmlUserData WlanSetInterface WlanIhvControl
pub use interfaces::{
    WlanDeleteProfile, WlanGetProfileCustomUserData, WlanIhvControl, WlanRenameProfile,
    WlanSaveTemporaryProfile, WlanSetInterface, WlanSetProfile, WlanSetProfileCustomUserData,
    WlanSetProfileEapUserData, WlanSetProfileEapXmlUserData, WlanSetProfileList,
    WlanSetProfilePosition,
};
// @exports WlanSetPsdIEDataList
pub use psd::WlanSetPsdIEDataList;

// @exports WlanQueryAutoConfigParameter WlanSetAutoConfigParameter WlanSetFilterList WlanGetFilterList
// @exports WlanGetSecuritySettings WlanSetSecuritySettings
pub use config::{
    WlanGetFilterList, WlanGetSecuritySettings, WlanQueryAutoConfigParameter,
    WlanSetAutoConfigParameter, WlanSetFilterList, WlanSetSecuritySettings,
};

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::teb::set_last_error;
use crate::types::{BOOL, DWORD, GUID, HANDLE, WCHAR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Win32 error constants
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_NOT_FOUND: DWORD = 1168;
const ERROR_REMOTE_SESSION_LIMIT_EXCEEDED: DWORD = 1220;

const MAX_WLAN_HANDLES: usize = 64;

// ---------------------------------------------------------------------------
// Win64 ABI structures (wlanapi.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanInterfaceInfo {
    pub interface_guid: GUID,
    pub str_interface_description: [WCHAR; 256],
    pub is_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanInterfaceInfoList {
    pub dw_number_of_items: DWORD,
    pub dw_index: DWORD,
    pub interface_info: [WlanInterfaceInfo; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dot11Ssid {
    pub u_ssid_length: DWORD,
    pub uc_ssid: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanAvailableNetwork {
    pub str_profile_name: [WCHAR; 256],
    pub dot11_ssid: Dot11Ssid,
    pub dot11_bss_type: u32,
    pub u_number_of_bssids: u32,
    pub b_network_connectable: BOOL,
    pub wlan_not_connectable_reason: DWORD,
    pub u_number_of_phy_types: u32,
    pub dot11_phy_types: [u32; 8],
    pub b_more_phy_types: BOOL,
    pub wlan_signal_quality: DWORD,
    pub b_security_enabled: BOOL,
    pub dot11_default_auth_algorithm: u32,
    pub dot11_default_cipher_algorithm: u32,
    pub dw_flags: DWORD,
    pub dw_reserved: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanAvailableNetworkList {
    pub dw_number_of_items: DWORD,
    pub dw_index: DWORD,
    pub network: [WlanAvailableNetwork; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanProfileInfo {
    pub str_profile_name: [WCHAR; 256],
    pub dw_flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanProfileInfoList {
    pub dw_number_of_items: DWORD,
    pub dw_index: DWORD,
    pub profile_info: [WlanProfileInfo; 1],
}

// ---------------------------------------------------------------------------
// Handle & notification state
// ---------------------------------------------------------------------------

struct WlanClient {
    cli_version: DWORD,
    psd: HashMap<String, Vec<u8>>,
    notif_source: DWORD,
    ignore_dup: BOOL,
    callback: usize,
    context: usize,
}

static WLAN_CLIENTS: OnceLock<Mutex<HashMap<usize, WlanClient>>> = OnceLock::new();
static NEXT_WLAN_HANDLE: AtomicUsize = AtomicUsize::new(1);

fn wlan_table() -> &'static Mutex<HashMap<usize, WlanClient>> {
    WLAN_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------------------
// Memory allocation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WlanAllocateMemory(size: DWORD) -> *mut c_void {
    if size == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let ptr_out = crate::heap::alloc(size as usize, false);
    if ptr_out.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    ptr_out as *mut c_void
}

pub unsafe extern "win64" fn WlanFreeMemory(memory: *mut c_void) {
    if !memory.is_null() {
        let _ = crate::heap::free(memory);
    }
}

// ---------------------------------------------------------------------------
// Client handle lifecycle
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WlanOpenHandle(
    client_version: DWORD,
    reserved: *mut c_void,
    negotiated_version: *mut DWORD,
    client_handle: *mut HANDLE,
) -> DWORD {
    if !reserved.is_null() || negotiated_version.is_null() || client_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if client_version != 1 && client_version != 2 {
        return ERROR_NOT_SUPPORTED;
    }

    let mut table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= MAX_WLAN_HANDLES {
        return ERROR_REMOTE_SESSION_LIMIT_EXCEEDED;
    }

    let mut handle = NEXT_WLAN_HANDLE.fetch_add(1, Ordering::Relaxed);
    while handle == 0 || table.contains_key(&handle) {
        handle = NEXT_WLAN_HANDLE.fetch_add(1, Ordering::Relaxed);
    }

    table.insert(
        handle,
        WlanClient {
            cli_version: client_version,
            psd: HashMap::new(),
            notif_source: 0,
            ignore_dup: 0,
            callback: 0,
            context: 0,
        },
    );
    ptr::write_unaligned(negotiated_version, client_version);
    ptr::write_unaligned(client_handle, handle as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WlanCloseHandle(
    client_handle: HANDLE,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let mut table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.remove(&key).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

// ---------------------------------------------------------------------------
// Interface enumeration & notifications
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WlanEnumInterfaces(
    client_handle: HANDLE,
    reserved: *mut c_void,
    interface_list: *mut *mut WlanInterfaceInfoList,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() || interface_list.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    {
        let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&key) {
            return ERROR_INVALID_HANDLE;
        }
    }

    let alloc_size = std::mem::size_of::<WlanInterfaceInfoList>() as DWORD;
    let mem = WlanAllocateMemory(alloc_size) as *mut WlanInterfaceInfoList;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    ptr::write_bytes(mem as *mut u8, 0, alloc_size as usize);
    ptr::write_unaligned(interface_list, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WlanRegisterNotification(
    client_handle: HANDLE,
    notif_source: DWORD,
    ignore_duplicate: BOOL,
    func_callback: *const c_void,
    callback_context: *mut c_void,
    reserved: *mut c_void,
    prev_notif_source: *mut DWORD,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if notif_source != 0 && func_callback.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let mut table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(client) = table.get_mut(&key) else {
        return ERROR_INVALID_HANDLE;
    };

    let prev = client.notif_source;
    client.notif_source = notif_source;
    client.ignore_dup = ignore_duplicate;
    client.callback = if notif_source == 0 {
        0
    } else {
        func_callback as usize
    };
    client.context = if notif_source == 0 {
        0
    } else {
        callback_context as usize
    };
    let _ = (
        client.cli_version,
        client.ignore_dup,
        client.callback,
        client.context,
    );

    if !prev_notif_source.is_null() {
        ptr::write_unaligned(prev_notif_source, prev);
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Interface queries, scans, profiles, available networks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WlanQueryInterface(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    _op_code: DWORD,
    reserved: *mut c_void,
    data_size: *mut DWORD,
    data: *mut *mut c_void,
    _opcode_value_type: *mut DWORD,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || !reserved.is_null()
        || data_size.is_null()
        || data.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(data_size, 0);
    ptr::write_unaligned(data, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanGetAvailableNetworkList(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    _flags: DWORD,
    reserved: *mut c_void,
    available_network_list: *mut *mut WlanAvailableNetworkList,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || !reserved.is_null()
        || available_network_list.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(available_network_list, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanGetProfileList(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    reserved: *mut c_void,
    profile_list: *mut *mut WlanProfileInfoList,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || !reserved.is_null()
        || profile_list.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(profile_list, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanScan(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    _dot11_ssid: *const Dot11Ssid,
    _raw_data: *const c_void,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || interface_guid.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanGetInterfaceCapability(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    reserved: *mut c_void,
    interface_capability: *mut *mut c_void,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || !reserved.is_null()
        || interface_capability.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(interface_capability, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanGetNetworkBssList(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    _dot11_ssid: *const Dot11Ssid,
    _dot11_bss_type: DWORD,
    _security_enabled: BOOL,
    reserved: *mut c_void,
    wlan_bss_list: *mut *mut c_void,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || !reserved.is_null()
        || wlan_bss_list.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(wlan_bss_list, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanGetProfile(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    profile_name: *const WCHAR,
    reserved: *mut c_void,
    profile_xml: *mut *mut WCHAR,
    _flags: *mut DWORD,
    _granted_access: *mut DWORD,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || profile_name.is_null()
        || !reserved.is_null()
        || profile_xml.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(profile_xml, ptr::null_mut());
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanConnect(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    connection_parameters: *const c_void,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null()
        || interface_guid.is_null()
        || connection_parameters.is_null()
        || !reserved.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn WlanDisconnect(
    client_handle: HANDLE,
    interface_guid: *const GUID,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || interface_guid.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_NOT_FOUND
}

// ---------------------------------------------------------------------------
// Hosted Network APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WlanHostedNetworkQueryProperty(
    client_handle: HANDLE,
    _op_code: DWORD,
    data_size: *mut DWORD,
    data: *mut *mut c_void,
    _opcode_value_type: *mut DWORD,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() || data_size.is_null() || data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn WlanHostedNetworkQuerySecondaryKey(
    client_handle: HANDLE,
    key_length: *mut DWORD,
    key_data: *mut *mut u8,
    _is_pass_phrase: *mut BOOL,
    _is_persistent: *mut BOOL,
    _fail_reason: *mut DWORD,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() || key_length.is_null() || key_data.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn WlanHostedNetworkQueryStatus(
    client_handle: HANDLE,
    hosted_network_status: *mut *mut c_void,
    reserved: *mut c_void,
) -> DWORD {
    if client_handle.is_null() || !reserved.is_null() || hosted_network_status.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = client_handle as usize;
    let table = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    if !table.contains_key(&key) {
        return ERROR_INVALID_HANDLE;
    }
    ptr::write_unaligned(hosted_network_status, ptr::null_mut());
    ERROR_NOT_SUPPORTED
}

// ---------------------------------------------------------------------------
// Reason code formatting
// ---------------------------------------------------------------------------

/// Wine 12.0-rc2 dlls/wlanapi/wlanapi.spec names this entry as a stub.
/// The Windows SDK contract is entirely local to a caller-supplied IE block.
pub unsafe extern "win64" fn WlanExtractPsdIEDataList(
    client_handle: HANDLE,
    ie_data_size: DWORD,
    raw_ie_data: *const u8,
    format: *const WCHAR,
    reserved: *const c_void,
    list: *mut *mut u8,
) -> DWORD {
    psd::extract(client_handle, ie_data_size, raw_ie_data, format, reserved, list)
}

// WLAN_REASON_CODE_* from wlanapi.h. The connection failure ranges start
// halfway through each module's range, not immediately after the base.
fn reason_code_text(code: DWORD) -> String {
    let text = match code {
        0 => "The operation was successful.",
        0x10001 => "The reason for failure is unknown.",
        0x20001 => "The network is not compatible with the wireless adapter.",
        0x20002 => "The profile is not compatible with the wireless adapter.",
        0x28001 => "Automatic connection is disabled.",
        0x28002 => "The wireless network is not visible.",
        0x28003 => "Group Policy blocks this wireless network.",
        0x28004 => "The user blocked this wireless network.",
        0x28005 => "The network type is not allowed.",
        0x28006 => "The network is on the list of failed connections.",
        0x28007 => "The network is on the blocked list.",
        0x28008 => "The list contains too many SSIDs.",
        0x28009 => "The connection request failed.",
        0x2800a => "The wireless scan request failed.",
        0x2800b => "The wireless network is not available.",
        0x2800c => "The wireless profile was changed or deleted.",
        0x2800d => "The wireless security key does not match.",
        0x2800e => "The user did not respond.",
        0x2800f => "A client cannot use an access point profile.",
        0x28010 => "Access point profiles are not allowed.",
        0x28011 => "The Hotspot 2.0 profile was denied.",
        0x30001 => "The operating system does not support the security settings.",
        0x30002 => "The wireless adapter does not support the security settings.",
        0x30003 => "The network type does not match the profile.",
        0x30004 => "The physical layer type does not match the profile.",
        0x30005 => "The network data rates do not match.",
        0x38001 => "The user cancelled the connection.",
        0x38002 => "The wireless association failed.",
        0x38003 => "The wireless association timed out.",
        0x38004 => "The connection failed before security negotiation.",
        0x38005 => "Wireless security negotiation could not start.",
        0x38006 => "Wireless security negotiation failed.",
        0x38007 => "Wireless security negotiation timed out.",
        0x38008 => "Roaming to another access point failed.",
        0x38009 => "Security negotiation failed while roaming.",
        0x3800a => "Security negotiation failed on the ad hoc network.",
        0x3800b => "The wireless driver disconnected.",
        0x3800c => "The wireless driver failed to complete the operation.",
        0x3800d => "The wireless vendor component is not available.",
        0x3800e => "The wireless vendor component is not responding.",
        0x3800f => "The disconnection timed out.",
        0x38010 => "An internal wireless error occurred.",
        0x38011 => "The request for user input timed out.",
        0x38012 => "There were too many wireless security attempts.",
        0x38013 => "The wireless access point could not start.",
        0x38014 => "No access point is visible.",
        0x40001 => "The profile specifies an invalid key index.",
        0x40002 => "The profile contains an unexpected pre-shared key.",
        0x40003 => "The profile specifies an invalid key length.",
        0x40004 => "The pre-shared key length is invalid.",
        0x40005 => "The profile does not specify authentication and cipher settings.",
        0x40006 => "The profile specifies too many authentication and cipher combinations.",
        0x40007 => "The profile repeats an authentication and cipher combination.",
        0x40008 => "The profile contains invalid raw security data.",
        0x40009 => "The authentication and cipher combination is invalid.",
        0x48001 => "The wireless security request for user input failed.",
        0x48002 => "Wireless authentication did not start in time.",
        0x48003 => "Wireless authentication did not finish in time.",
        0x48004 => "Key exchange did not start in time.",
        0x48005 => "Key exchange did not finish in time.",
        0x80001 => "The wireless profile XML schema is invalid.",
        0x80002 => "The wireless profile is missing.",
        0x80003 => "The wireless profile name is invalid.",
        0x80004 => "The wireless profile type is invalid.",
        0x80005 => "The physical layer type is invalid.",
        0x80006 => "The wireless profile is missing security settings.",
        0x8000b => "The wireless profile contains conflicting security settings.",
        0x8000c => "The wireless profile is missing required security information.",
        0x8000d => "The wireless network type is invalid.",
        0x80013 => "The wireless profile SSID is invalid.",
        0x80014 => "The profile contains too many SSIDs.",
        0x80017 => "The wireless channel is invalid.",
        0x80018 => "The requested operation mode is not supported.",
        0x8001a => "Automatic connection is not allowed.",
        _ => return format!("WLAN reason code 0x{code:08X}"),
    };
    text.to_owned()
}

pub unsafe extern "win64" fn WlanReasonCodeToString(
    reason_code: DWORD,
    buffer_size: DWORD,
    string_buffer: *mut WCHAR,
    reserved: *mut c_void,
) -> DWORD {
    if !reserved.is_null() || string_buffer.is_null() || buffer_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let msg = reason_code_text(reason_code);
    let cap = buffer_size as usize;
    let mut written = 0usize;
    for unit in msg.encode_utf16() {
        if written + 1 >= cap {
            break;
        }
        ptr::write_unaligned(string_buffer.add(written), unit);
        written += 1;
    }
    ptr::write_unaligned(string_buffer.add(written), 0);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    #[test]
    fn wlanapi_open_close_handle_validation() {
        unsafe {
            let sentinel: HANDLE = 0xDEAD_CAFEusize as HANDLE;
            let mut neg = 0xDEAD_BEEFu32;
            let mut h: HANDLE = sentinel;
            let mut dummy = 0u32;

            assert_eq!(
                WlanOpenHandle(0, ptr::null_mut(), &mut neg, &mut h),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(neg, 0xDEAD_BEEF);
            assert_eq!(h, sentinel);
            assert_eq!(
                WlanOpenHandle(10, ptr::null_mut(), &mut neg, &mut h),
                ERROR_NOT_SUPPORTED
            );

            assert_eq!(
                WlanOpenHandle(1, &mut dummy as *mut u32 as *mut c_void, &mut neg, &mut h),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanOpenHandle(1, ptr::null_mut(), ptr::null_mut(), &mut h),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanOpenHandle(1, ptr::null_mut(), &mut neg, ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );

            let mut h2: HANDLE = ptr::null_mut();
            assert_eq!(
                WlanOpenHandle(1, ptr::null_mut(), &mut neg, &mut h),
                ERROR_SUCCESS
            );
            assert_eq!(neg, 1);
            assert!(!h.is_null());
            assert_eq!(
                WlanOpenHandle(2, ptr::null_mut(), &mut neg, &mut h2),
                ERROR_SUCCESS
            );
            assert_eq!(neg, 2);
            assert_ne!(h, h2);

            assert_eq!(
                WlanCloseHandle(h, &mut dummy as *mut u32 as *mut c_void),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(WlanCloseHandle(h, ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(WlanCloseHandle(h, ptr::null_mut()), ERROR_INVALID_HANDLE);
            assert_eq!(WlanCloseHandle(h2, ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(WlanCloseHandle(ptr::null_mut(), ptr::null_mut()), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn wlanapi_alloc_free_and_enum() {
        unsafe {
            assert!(WlanAllocateMemory(0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let mem = WlanAllocateMemory(256);
            assert!(!mem.is_null());
            WlanFreeMemory(mem);
            WlanFreeMemory(ptr::null_mut());

            let mut neg = 0u32;
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WlanOpenHandle(2, ptr::null_mut(), &mut neg, &mut h),
                ERROR_SUCCESS
            );

            let mut list: *mut WlanInterfaceInfoList = ptr::null_mut();
            assert_eq!(
                WlanEnumInterfaces(ptr::null_mut(), ptr::null_mut(), &mut list),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanEnumInterfaces(h, ptr::null_mut(), ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanEnumInterfaces(h, ptr::null_mut(), &mut list),
                ERROR_SUCCESS
            );
            assert!(!list.is_null());
            assert_eq!(ptr::read_unaligned(list).dw_number_of_items, 0);
            WlanFreeMemory(list as *mut c_void);

            assert_eq!(WlanCloseHandle(h, ptr::null_mut()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn wlanapi_notifications_queries_and_reason_codes() {
        unsafe extern "win64" fn notif_cb(_data: *mut c_void, _ctx: *mut c_void) {}
        unsafe {
            let mut neg = 0u32;
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WlanOpenHandle(2, ptr::null_mut(), &mut neg, &mut h),
                ERROR_SUCCESS
            );

            let mut prev = 0xFFFFu32;
            assert_eq!(
                WlanRegisterNotification(
                    h,
                    0x0000_0008,
                    1,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut prev
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanRegisterNotification(
                    h,
                    0x0000_0008,
                    1,
                    notif_cb as *const c_void,
                    0x55 as *mut c_void,
                    ptr::null_mut(),
                    &mut prev
                ),
                ERROR_SUCCESS
            );
            assert_eq!(prev, 0);

            assert_eq!(
                WlanRegisterNotification(
                    h,
                    0,
                    0,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut prev
                ),
                ERROR_SUCCESS
            );
            assert_eq!(prev, 0x0000_0008);

            let guid = GUID {
                data1: 1,
                data2: 2,
                data3: 3,
                data4: [4, 5, 6, 7, 8, 9, 10, 11],
            };
            let mut data_sz = 99u32;
            let mut data_ptr = 1usize as *mut c_void;
            assert_eq!(
                WlanQueryInterface(
                    h,
                    &guid,
                    6,
                    ptr::null_mut(),
                    &mut data_sz,
                    &mut data_ptr,
                    ptr::null_mut()
                ),
                ERROR_NOT_FOUND
            );
            assert_eq!(data_sz, 0);
            assert!(data_ptr.is_null());

            let mut net_list: *mut WlanAvailableNetworkList = 1usize as *mut _;
            assert_eq!(
                WlanGetAvailableNetworkList(h, &guid, 0, ptr::null_mut(), &mut net_list),
                ERROR_NOT_FOUND
            );
            assert!(net_list.is_null());

            let mut prof_list: *mut WlanProfileInfoList = 1usize as *mut _;
            assert_eq!(
                WlanGetProfileList(h, &guid, ptr::null_mut(), &mut prof_list),
                ERROR_NOT_FOUND
            );
            assert!(prof_list.is_null());

            assert_eq!(WlanCloseHandle(h, ptr::null_mut()), ERROR_SUCCESS);

            let mut buf = [0u16; 64];
            assert_eq!(
                WlanReasonCodeToString(0, buf.len() as DWORD, buf.as_mut_ptr(), ptr::null_mut()),
                ERROR_SUCCESS
            );
            let nul = buf.iter().position(|&c| c == 0).unwrap();
            assert!(String::from_utf16_lossy(&buf[..nul]).contains("successful"));

            for (code, fragment) in [
                (0x28003, "Group Policy"),
                (0x30004, "physical layer"),
                (0x38003, "association timed out"),
                (0x40001, "key index"),
                (0x80001, "XML schema"),
                (0xff12_3456, "0xFF123456"),
            ] {
                let mut raw = [0xfeu8; 194];
                let out = raw.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(WlanReasonCodeToString(code, 96, out, ptr::null_mut()), ERROR_SUCCESS);
                assert!(crate::strings::read_wide_z(out, 96).contains(fragment));
                assert_eq!((raw[0], raw[193]), (0xfe, 0xfe));
            }
            let mut small = [0xFFFFu16; 6];
            assert_eq!(
                WlanReasonCodeToString(
                    0x0003_0004,
                    small.len() as DWORD,
                    small.as_mut_ptr(),
                    ptr::null_mut()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(small[5], 0);
            assert_eq!(
                WlanReasonCodeToString(0, 0, small.as_mut_ptr(), ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert!(crate::lookup("wlanapi.dll", "WlanOpenHandle").is_some());
            assert!(crate::lookup("wlanapi.dll", "WlanReasonCodeToString").is_some());
        }
    }
}
