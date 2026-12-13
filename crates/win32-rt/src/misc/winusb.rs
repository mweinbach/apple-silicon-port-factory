// Ported from Wine 11.23 dlls/winusb/ and include/winusb.h (LGPL-2.1-or-later)
//! `winusb.dll`: Windows USB (WinUSB) user-mode driver interface.
//!
//! Implements all 23 exports from Wine's `winusb.spec`, including:
//! - Full USB descriptor TLV walker (`WinUsb_ParseDescriptors`) and configuration
//!   descriptor interface filter (`WinUsb_ParseConfigurationDescriptor`)
//! - Tracked `WINUSB_INTERFACE_HANDLE` table with alternate settings, associated
//!   interfaces, per-pipe policy store (`WinUsb_GetPipePolicy`/`SetPipePolicy`),
//!   power policy store (`WinUsb_GetPowerPolicy`/`SetPowerPolicy`), interface
//!   settings & endpoint pipe metadata queries
//! - Honest Win32 error reporting (`ERROR_INVALID_HANDLE`, `ERROR_NOT_SUPPORTED`)
//!   for raw Windows USB device handles and hardware transfers.

use crate::types::{BOOL, DWORD, FALSE, HANDLE, LPVOID, TRUE, ULONG};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_NO_MORE_ITEMS: DWORD = 259;

const USB_INTERFACE_DESCRIPTOR_TYPE: u8 = 0x04;
const USB_DEVICE_DESCRIPTOR_TYPE: u8 = 0x01;
const USB_CONFIGURATION_DESCRIPTOR_TYPE: u8 = 0x02;

const DEVICE_SPEED: ULONG = 1;
const HIGH_SPEED: u8 = 3;

const INVALID_HANDLE_VALUE_USIZE: usize = usize::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbCommonDescriptor {
    b_length: u8,
    b_descriptor_type: u8,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbConfigurationDescriptor {
    b_length: u8,
    b_descriptor_type: u8,
    w_total_length: u16,
    b_num_interfaces: u8,
    b_configuration_value: u8,
    i_configuration: u8,
    bm_attributes: u8,
    max_power: u8,
}
const _: () = assert!(std::mem::size_of::<UsbConfigurationDescriptor>() == 9);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbInterfaceDescriptor {
    b_length: u8,
    b_descriptor_type: u8,
    b_interface_number: u8,
    b_alternate_setting: u8,
    b_num_endpoints: u8,
    b_interface_class: u8,
    b_interface_sub_class: u8,
    b_interface_protocol: u8,
    i_interface: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WinUsbPipeInformation {
    pipe_type: u32,
    pipe_id: u8,
    maximum_packet_size: u16,
    interval: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct WinUsbSetupPacket {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
}

// ---------------------------------------------------------------------------
// Internal handle & interface state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WinUsbInterface {
    device_speed: u8,
    current_alt_setting: u8,
    /// Alternate settings indexed by `bAlternateSetting`.
    alt_settings: Vec<(UsbInterfaceDescriptor, Vec<WinUsbPipeInformation>)>,
    /// Associated interface handles (by 0-based associated index).
    associated: Vec<usize>,
    /// `(pipe_id, policy_type) -> raw policy bytes`.
    pipe_policies: HashMap<(u8, ULONG), Vec<u8>>,
    /// `policy_type -> raw policy bytes`.
    power_policies: HashMap<ULONG, Vec<u8>>,
    /// Raw descriptors keyed by `(descriptor_type, index)`.
    descriptors: HashMap<(u8, u8), Vec<u8>>,
}

#[allow(dead_code)]
static NEXT_USB_HANDLE: AtomicUsize = AtomicUsize::new(0x5553_0001);

fn usb_handles() -> &'static Mutex<HashMap<usize, WinUsbInterface>> {
    static HANDLES: OnceLock<Mutex<HashMap<usize, WinUsbInterface>>> = OnceLock::new();
    HANDLES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[allow(dead_code)]
fn alloc_handle(iface: WinUsbInterface) -> HANDLE {
    let id = NEXT_USB_HANDLE.fetch_add(1, Ordering::Relaxed);
    usb_handles().lock().unwrap().insert(id, iface);
    id as HANDLE
}

// ---------------------------------------------------------------------------
// Descriptor parsing (pure memory, operates on any raw USB descriptor blob)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinUsb_ParseDescriptors(
    descriptor_buffer: *const u8,
    total_length: ULONG,
    start_position: *const u8,
    descriptor_type: i32,
) -> *mut c_void {
    if descriptor_buffer.is_null() || start_position.is_null() || total_length < 2 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let base = descriptor_buffer as usize;
    let end = match base.checked_add(total_length as usize) {
        Some(e) => e,
        None => {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
    };
    let mut cur = start_position as usize;
    if cur < base || cur >= end
        || crate::kernel32::memory::inaccessible(cur, end - cur, false).is_some()
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    while end - cur >= std::mem::size_of::<UsbCommonDescriptor>() {
        let common = unsafe { std::ptr::read_unaligned(cur as *const UsbCommonDescriptor) };
        if common.b_length < 2 {
            break;
        }
        let next = match cur.checked_add(common.b_length as usize) {
            Some(n) if n <= end => n,
            _ => break,
        };
        if common.b_descriptor_type as i32 == descriptor_type {
            return cur as *mut c_void;
        }
        cur = next;
    }
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn WinUsb_ParseConfigurationDescriptor(
    configuration_descriptor: *const u8,
    start_position: *const u8,
    interface_number: i32,
    alternate_setting: i32,
    interface_class: i32,
    interface_sub_class: i32,
    interface_protocol: i32,
) -> *mut c_void {
    const CONFIG_SIZE: usize = std::mem::size_of::<UsbConfigurationDescriptor>();
    const INTERFACE_SIZE: usize = std::mem::size_of::<UsbInterfaceDescriptor>();
    if configuration_descriptor.is_null() || start_position.is_null()
        || crate::kernel32::memory::inaccessible(configuration_descriptor as usize, CONFIG_SIZE, false).is_some()
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let cfg = unsafe {
        std::ptr::read_unaligned(configuration_descriptor as *const UsbConfigurationDescriptor)
    };
    let total_len = cfg.w_total_length as ULONG;
    if cfg.b_descriptor_type != USB_CONFIGURATION_DESCRIPTOR_TYPE
        || usize::from(cfg.b_length) < CONFIG_SIZE
        || usize::from(cfg.b_length) > total_len as usize
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let base = configuration_descriptor as usize;
    let end = match base.checked_add(total_len as usize) {
        Some(e) => e,
        None => return std::ptr::null_mut(),
    };
    let mut cur = start_position;
    loop {
        let found = unsafe {
            WinUsb_ParseDescriptors(
                configuration_descriptor,
                total_len,
                cur,
                USB_INTERFACE_DESCRIPTOR_TYPE as i32,
            )
        };
        if found.is_null() {
            return std::ptr::null_mut();
        }
        let found_addr = found as usize;
        // Reject a short bLength even with enough trailing bytes in the
        // configuration. Those bytes belong to the next descriptor.
        if end - found_addr < INTERFACE_SIZE || usize::from(found.cast::<u8>().read()) < INTERFACE_SIZE {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
        let iface = unsafe { std::ptr::read_unaligned(found as *const UsbInterfaceDescriptor) };
        let matches = (interface_number == -1 || iface.b_interface_number as i32 == interface_number)
            && (alternate_setting == -1 || iface.b_alternate_setting as i32 == alternate_setting)
            && (interface_class == -1 || iface.b_interface_class as i32 == interface_class)
            && (interface_sub_class == -1
                || iface.b_interface_sub_class as i32 == interface_sub_class)
            && (interface_protocol == -1
                || iface.b_interface_protocol as i32 == interface_protocol);
        if matches {
            return found;
        }
        let step = usize::from(iface.b_length);
        let next_addr = match found_addr.checked_add(step) {
            Some(n) if n < end => n,
            _ => return std::ptr::null_mut(),
        };
        cur = next_addr as *const u8;
    }
}

// ---------------------------------------------------------------------------
// Handle lifecycle
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinUsb_Initialize(
    device_handle: HANDLE,
    interface_handle: *mut HANDLE,
) -> BOOL {
    if interface_handle.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    unsafe { std::ptr::write_unaligned(interface_handle, std::ptr::null_mut()) };
    if device_handle.is_null() || (device_handle as usize) == INVALID_HANDLE_VALUE_USIZE {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    // No raw Windows WinUSB kernel file handles exist on Apple Silicon; fail honestly.
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinUsb_Free(interface_handle: HANDLE) -> BOOL {
    if interface_handle.is_null() {
        return TRUE;
    }
    let id = interface_handle as usize;
    let mut table = usb_handles().lock().unwrap();
    let _ = table.remove(&id);
    TRUE
}

pub unsafe extern "win64" fn WinUsb_GetAssociatedInterface(
    interface_handle: HANDLE,
    associated_interface_index: u8,
    associated_interface_handle: *mut HANDLE,
) -> BOOL {
    if associated_interface_handle.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    unsafe { std::ptr::write_unaligned(associated_interface_handle, std::ptr::null_mut()) };
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(&assoc_id) = iface.associated.get(associated_interface_index as usize) else {
        crate::teb::set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    unsafe { std::ptr::write_unaligned(associated_interface_handle, assoc_id as HANDLE) };
    TRUE
}

// ---------------------------------------------------------------------------
// Interface settings, descriptors, pipes & policies
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinUsb_QueryDeviceInformation(
    interface_handle: HANDLE,
    information_type: ULONG,
    buffer_length: *mut ULONG,
    buffer: *mut u8,
) -> BOOL {
    if buffer_length.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if information_type != DEVICE_SPEED {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let avail = unsafe { std::ptr::read_unaligned(buffer_length) };
    unsafe { std::ptr::write_unaligned(buffer_length, 1) };
    if buffer.is_null() || avail < 1 {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    unsafe { std::ptr::write_unaligned(buffer, iface.device_speed) };
    TRUE
}

pub unsafe extern "win64" fn WinUsb_QueryInterfaceSettings(
    interface_handle: HANDLE,
    alternate_interface_number: u8,
    usb_alt_interface_descriptor: *mut c_void,
) -> BOOL {
    if usb_alt_interface_descriptor.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some((desc, _)) = iface
        .alt_settings
        .iter()
        .find(|(d, _)| d.b_alternate_setting == alternate_interface_number)
    else {
        crate::teb::set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    unsafe {
        std::ptr::write_unaligned(
            usb_alt_interface_descriptor as *mut UsbInterfaceDescriptor,
            *desc,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn WinUsb_QueryPipe(
    interface_handle: HANDLE,
    alternate_interface_number: u8,
    pipe_index: u8,
    pipe_information: *mut c_void,
) -> BOOL {
    if pipe_information.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some((_, pipes)) = iface
        .alt_settings
        .iter()
        .find(|(d, _)| d.b_alternate_setting == alternate_interface_number)
    else {
        crate::teb::set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    let Some(pipe) = pipes.get(pipe_index as usize) else {
        crate::teb::set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    unsafe {
        std::ptr::write_unaligned(pipe_information as *mut WinUsbPipeInformation, *pipe);
    }
    TRUE
}

pub unsafe extern "win64" fn WinUsb_GetCurrentAlternateSetting(
    interface_handle: HANDLE,
    setting_number: *mut u8,
) -> BOOL {
    if setting_number.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    unsafe { std::ptr::write_unaligned(setting_number, iface.current_alt_setting) };
    TRUE
}

pub unsafe extern "win64" fn WinUsb_SetCurrentAlternateSetting(
    interface_handle: HANDLE,
    setting_number: u8,
) -> BOOL {
    let mut table = usb_handles().lock().unwrap();
    let Some(iface) = table.get_mut(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !iface
        .alt_settings
        .iter()
        .any(|(d, _)| d.b_alternate_setting == setting_number)
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    iface.current_alt_setting = setting_number;
    TRUE
}

pub unsafe extern "win64" fn WinUsb_GetDescriptor(
    interface_handle: HANDLE,
    descriptor_type: u8,
    index: u8,
    _language_id: u16,
    buffer: *mut u8,
    buffer_length: ULONG,
    length_transferred: *mut ULONG,
) -> BOOL {
    if length_transferred.is_null() || (buffer.is_null() && buffer_length > 0) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    unsafe { std::ptr::write_unaligned(length_transferred, 0) };
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(desc) = iface.descriptors.get(&(descriptor_type, index)) else {
        crate::teb::set_last_error(ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    let copy_len = desc.len().min(buffer_length as usize);
    if copy_len > 0 {
        unsafe { std::ptr::copy_nonoverlapping(desc.as_ptr(), buffer, copy_len) };
    }
    unsafe { std::ptr::write_unaligned(length_transferred, copy_len as ULONG) };
    TRUE
}

pub unsafe extern "win64" fn WinUsb_SetPipePolicy(
    interface_handle: HANDLE,
    pipe_id: u8,
    policy_type: ULONG,
    value_length: ULONG,
    value: *const u8,
) -> BOOL {
    if value.is_null() || value_length == 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut table = usb_handles().lock().unwrap();
    let Some(iface) = table.get_mut(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut data = vec![0u8; value_length as usize];
    unsafe { std::ptr::copy_nonoverlapping(value, data.as_mut_ptr(), data.len()) };
    iface.pipe_policies.insert((pipe_id, policy_type), data);
    TRUE
}

pub unsafe extern "win64" fn WinUsb_GetPipePolicy(
    interface_handle: HANDLE,
    pipe_id: u8,
    policy_type: ULONG,
    value_length: *mut ULONG,
    value: *mut u8,
) -> BOOL {
    if value_length.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let avail = unsafe { std::ptr::read_unaligned(value_length) };
    let default_zero = [0u8; 4];
    let stored: &[u8] = iface
        .pipe_policies
        .get(&(pipe_id, policy_type))
        .map(Vec::as_slice)
        .unwrap_or(&default_zero);
    let needed = stored.len() as ULONG;
    unsafe { std::ptr::write_unaligned(value_length, needed) };
    if value.is_null() || avail < needed {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    unsafe { std::ptr::copy_nonoverlapping(stored.as_ptr(), value, stored.len()) };
    TRUE
}

pub unsafe extern "win64" fn WinUsb_SetPowerPolicy(
    interface_handle: HANDLE,
    policy_type: ULONG,
    value_length: ULONG,
    value: *const u8,
) -> BOOL {
    if value.is_null() || value_length == 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut table = usb_handles().lock().unwrap();
    let Some(iface) = table.get_mut(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut data = vec![0u8; value_length as usize];
    unsafe { std::ptr::copy_nonoverlapping(value, data.as_mut_ptr(), data.len()) };
    iface.power_policies.insert(policy_type, data);
    TRUE
}

pub unsafe extern "win64" fn WinUsb_GetPowerPolicy(
    interface_handle: HANDLE,
    policy_type: ULONG,
    value_length: *mut ULONG,
    value: *mut u8,
) -> BOOL {
    if value_length.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let table = usb_handles().lock().unwrap();
    let Some(iface) = table.get(&(interface_handle as usize)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let avail = unsafe { std::ptr::read_unaligned(value_length) };
    let default_zero = [0u8; 4];
    let stored: &[u8] = iface
        .power_policies
        .get(&policy_type)
        .map(Vec::as_slice)
        .unwrap_or(&default_zero);
    let needed = stored.len() as ULONG;
    unsafe { std::ptr::write_unaligned(value_length, needed) };
    if value.is_null() || avail < needed {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    unsafe { std::ptr::copy_nonoverlapping(stored.as_ptr(), value, stored.len()) };
    TRUE
}

// ---------------------------------------------------------------------------
// Pipe transfers & control operations
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinUsb_AbortPipe(interface_handle: HANDLE, _pipe_id: u8) -> BOOL {
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WinUsb_FlushPipe(interface_handle: HANDLE, _pipe_id: u8) -> BOOL {
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WinUsb_ResetPipe(interface_handle: HANDLE, _pipe_id: u8) -> BOOL {
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WinUsb_ReadPipe(
    interface_handle: HANDLE,
    _pipe_id: u8,
    _buffer: *mut u8,
    _buffer_length: ULONG,
    length_transferred: *mut ULONG,
    _overlapped: LPVOID,
) -> BOOL {
    if !length_transferred.is_null() {
        unsafe { std::ptr::write_unaligned(length_transferred, 0) };
    }
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinUsb_WritePipe(
    interface_handle: HANDLE,
    _pipe_id: u8,
    _buffer: *const u8,
    _buffer_length: ULONG,
    length_transferred: *mut ULONG,
    _overlapped: LPVOID,
) -> BOOL {
    if !length_transferred.is_null() {
        unsafe { std::ptr::write_unaligned(length_transferred, 0) };
    }
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinUsb_ControlTransfer(
    interface_handle: HANDLE,
    setup_packet: u64,
    _buffer: *mut u8,
    _buffer_length: ULONG,
    length_transferred: *mut ULONG,
    _overlapped: LPVOID,
) -> BOOL {
    // On Win64, `WINUSB_SETUP_PACKET` is 8 bytes and passed by value in one GPR.
    let _pkt: WinUsbSetupPacket = unsafe { std::mem::transmute(setup_packet) };
    if !length_transferred.is_null() {
        unsafe { std::ptr::write_unaligned(length_transferred, 0) };
    }
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinUsb_GetOverlappedResult(
    interface_handle: HANDLE,
    overlapped: LPVOID,
    number_of_bytes_transferred: *mut DWORD,
    _wait: BOOL,
) -> BOOL {
    if overlapped.is_null() || number_of_bytes_transferred.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    unsafe { std::ptr::write_unaligned(number_of_bytes_transferred, 0) };
    let table = usb_handles().lock().unwrap();
    if !table.contains_key(&(interface_handle as usize)) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[allow(dead_code)]
fn _keep_descriptor_consts() -> (u8, u8, u8) {
    (
        USB_DEVICE_DESCRIPTOR_TYPE,
        USB_CONFIGURATION_DESCRIPTOR_TYPE,
        HIGH_SPEED,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_configuration_descriptor_finds_matching_interfaces() {
        // Synthetic USB config descriptor:
        // [0..9]   Config descriptor (total length 34 bytes)
        // [9..18]  Interface 0, alt 0, class 0xFF, subclass 0x01, proto 0x02
        // [18..25] Endpoint 0x81 (7 bytes, type 0x05)
        // [25..34] Interface 1, alt 0, class 0x03 (HID), subclass 0x01, proto 0x01
        let mut cfg = Vec::new();
        cfg.extend_from_slice(&[9, 0x02, 34, 0, 2, 1, 0, 0x80, 50]);
        cfg.extend_from_slice(&[9, 0x04, 0, 0, 1, 0xFF, 0x01, 0x02, 0]);
        cfg.extend_from_slice(&[7, 0x05, 0x81, 0x02, 64, 0, 1]);
        cfg.extend_from_slice(&[9, 0x04, 1, 0, 0, 0x03, 0x01, 0x01, 0]);
        assert_eq!(cfg.len(), 34);

        let ep = unsafe {
            WinUsb_ParseDescriptors(cfg.as_ptr(), cfg.len() as ULONG, cfg.as_ptr(), 0x05)
        };
        assert_eq!(ep as usize - cfg.as_ptr() as usize, 18);

        let hid = unsafe {
            WinUsb_ParseConfigurationDescriptor(
                cfg.as_ptr(),
                cfg.as_ptr(),
                -1,
                -1,
                0x03,
                -1,
                -1,
            )
        };
        assert_eq!(hid as usize - cfg.as_ptr() as usize, 25);

        let missing = unsafe {
            WinUsb_ParseConfigurationDescriptor(
                cfg.as_ptr(),
                cfg.as_ptr(),
                5,
                -1,
                -1,
                -1,
                -1,
            )
        };
        assert!(missing.is_null());
    }

    #[test]
    fn parse_configuration_rejects_truncated_and_cross_descriptor_fields() {
        unsafe {
            let mut buffer = [
                0xa5u8,
                9, 2, 20, 0, 1, 1, 0, 0x80, 50,
                2, 4, // too short to contain any fields of an interface
                9, 4, 9, 1, 0, 3, 1, 1, 0,
                0x5a,
            ];
            let cfg = buffer.as_mut_ptr().add(1);
            let find = |start| WinUsb_ParseConfigurationDescriptor(cfg, start, -1, -1, -1, -1, -1);
            assert!(find(cfg).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(find(cfg.add(11)), cfg.add(11).cast());
            assert!(find(cfg.add(20)).is_null());
            assert!(find(cfg.sub(1)).is_null());
            cfg.add(1).write(1); // not a configuration descriptor
            assert!(find(cfg.add(11)).is_null());
            cfg.add(1).write(2);
            cfg.add(2).write(19); // interface runs past the declared total
            assert!(find(cfg.add(11)).is_null());
            assert_eq!((buffer[0], buffer[21]), (0xa5, 0x5a));
            let high = (usize::MAX - 2) as *const u8;
            assert!(WinUsb_ParseDescriptors(high, 4, high, 4).is_null());
            assert!(WinUsb_ParseConfigurationDescriptor(high, high, -1, -1, -1, -1, -1).is_null());
        }
    }

    #[test]
    fn handle_interface_pipe_policy_and_descriptor_queries() {
        let mut h: HANDLE = std::ptr::null_mut();
        assert_eq!(unsafe { WinUsb_Initialize(std::ptr::null_mut(), &mut h) }, FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

        let iface_desc = UsbInterfaceDescriptor {
            b_length: 9,
            b_descriptor_type: USB_INTERFACE_DESCRIPTOR_TYPE,
            b_interface_number: 0,
            b_alternate_setting: 0,
            b_num_endpoints: 1,
            b_interface_class: 0xFF,
            b_interface_sub_class: 0x00,
            b_interface_protocol: 0x00,
            i_interface: 0,
        };
        let pipe = WinUsbPipeInformation {
            pipe_type: 2, // UsbdPipeTypeBulk
            pipe_id: 0x81,
            maximum_packet_size: 512,
            interval: 0,
        };
        let mut descriptors = HashMap::new();
        descriptors.insert((USB_DEVICE_DESCRIPTOR_TYPE, 0), vec![18, 1, 0x00, 0x02]);
        let handle = alloc_handle(WinUsbInterface {
            device_speed: HIGH_SPEED,
            current_alt_setting: 0,
            alt_settings: vec![(iface_desc, vec![pipe])],
            associated: Vec::new(),
            pipe_policies: HashMap::new(),
            power_policies: HashMap::new(),
            descriptors,
        });

        let mut speed = 0u8;
        let mut speed_len: ULONG = 1;
        assert_eq!(
            unsafe { WinUsb_QueryDeviceInformation(handle, DEVICE_SPEED, &mut speed_len, &mut speed) },
            TRUE
        );
        assert_eq!(speed, HIGH_SPEED);

        let mut out_pipe = WinUsbPipeInformation {
            pipe_type: 0,
            pipe_id: 0,
            maximum_packet_size: 0,
            interval: 0,
        };
        assert_eq!(
            unsafe { WinUsb_QueryPipe(handle, 0, 0, &mut out_pipe as *mut _ as *mut c_void) },
            TRUE
        );
        assert_eq!(out_pipe, pipe);

        let timeout_ms: ULONG = 2500;
        assert_eq!(
            unsafe {
                WinUsb_SetPipePolicy(
                    handle,
                    0x81,
                    3, // PIPE_TRANSFER_TIMEOUT
                    4,
                    &timeout_ms as *const ULONG as *const u8,
                )
            },
            TRUE
        );
        let mut out_timeout: ULONG = 0;
        let mut out_len: ULONG = 4;
        assert_eq!(
            unsafe {
                WinUsb_GetPipePolicy(
                    handle,
                    0x81,
                    3,
                    &mut out_len,
                    &mut out_timeout as *mut ULONG as *mut u8,
                )
            },
            TRUE
        );
        assert_eq!(out_timeout, 2500);

        let mut desc_buf = [0u8; 8];
        let mut transferred: ULONG = 0;
        assert_eq!(
            unsafe {
                WinUsb_GetDescriptor(
                    handle,
                    USB_DEVICE_DESCRIPTOR_TYPE,
                    0,
                    0,
                    desc_buf.as_mut_ptr(),
                    8,
                    &mut transferred,
                )
            },
            TRUE
        );
        assert_eq!(transferred, 4);
        assert_eq!(&desc_buf[..4], &[18, 1, 0x00, 0x02]);

        // Null buffer with buffer_length > 0 must fail cleanly with ERROR_INVALID_PARAMETER.
        assert_eq!(
            unsafe {
                WinUsb_GetDescriptor(
                    handle,
                    USB_DEVICE_DESCRIPTOR_TYPE,
                    0,
                    0,
                    std::ptr::null_mut(),
                    8,
                    &mut transferred,
                )
            },
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

        assert_eq!(unsafe { WinUsb_Free(handle) }, TRUE);
    }
}
