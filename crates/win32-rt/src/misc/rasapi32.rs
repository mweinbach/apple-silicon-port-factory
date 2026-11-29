// Ported from Wine 11.23 dlls/rasapi32/ and include/ras.h (LGPL-2.1-or-later)
//! `rasapi32.dll`: Remote Access Service (RAS) client API.
//!
//! Provides an in-memory phonebook, autodial configuration, credential store,
//! virtual device enumeration, error-string formatting, and connection tracking
//! covering all active exports and ordinals from Wine's `rasapi32.spec`.

use crate::types::{BOOL, DWORD, FALSE, HANDLE, HWND, LPVOID, TRUE, UINT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (500, "RnaEngineRequest"),
    (501, "DialEngineRequest"),
    (502, "SuprvRequest"),
    (503, "DialInMessage"),
    (504, "RnaEnumConnEntries"),
    (505, "RnaGetConnEntry"),
    (506, "RnaFreeConnEntry"),
    (507, "RnaSaveConnEntry"),
    (508, "RnaDeleteConnEntry"),
    (509, "RnaRenameConnEntry"),
    (510, "RnaValidateEntryName"),
    (511, "RnaEnumDevices"),
    (512, "RnaGetDeviceInfo"),
    (513, "RnaGetDefaultDevConfig"),
    (514, "RnaBuildDevConfig"),
    (515, "RnaDevConfigDlg"),
    (516, "RnaFreeDevConfig"),
    (517, "RnaActivateEngine"),
    (518, "RnaDeactivateEngine"),
    (519, "SuprvEnumAccessInfo"),
    (520, "SuprvGetAccessInfo"),
    (521, "SuprvSetAccessInfo"),
    (522, "SuprvGetAdminConfig"),
    (523, "SuprvInitialize"),
    (524, "SuprvDeInitialize"),
    (525, "RnaUIDial"),
    (526, "RnaImplicitDial"),
    (527, "RasDial16"),
    (528, "RnaSMMInfoDialog"),
    (529, "RnaEnumerateMacNames"),
    (530, "RnaEnumCountryInfo"),
    (531, "RnaGetAreaCodeList"),
    (532, "RnaFindDriver"),
    (533, "RnaInstallDriver"),
    (534, "RnaGetDialSettings"),
    (535, "RnaSetDialSettings"),
    (536, "RnaGetIPInfo"),
    (537, "RnaSetIPInfo"),
    (560, "RnaCloseMac"),
    (561, "RnaComplete"),
    (562, "RnaGetDevicePort"),
    (563, "RnaGetUserProfile"),
    (564, "RnaOpenMac"),
    (565, "RnaSessInitialize"),
    (566, "RnaStartCallback"),
    (567, "RnaTerminate"),
    (568, "RnaUICallbackDialog"),
    (569, "RnaUIUsernamePassword"),
];

// ---------------------------------------------------------------------------
// RAS error & size constants (raserror.h / ras.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_ALREADY_EXISTS: DWORD = 183;

const RASBASE: DWORD = 600;
const ERROR_BUFFER_TOO_SMALL: DWORD = RASBASE + 3; // 603
const ERROR_INVALID_NAME: DWORD = RASBASE + 123; // 723 -> Win32 ERROR_INVALID_NAME is 123, RAS uses 123
const ERROR_CANNOT_FIND_PHONEBOOK_ENTRY: DWORD = RASBASE + 23; // 623
const ERROR_INVALID_SIZE: DWORD = RASBASE + 32; // 632
const ERROR_PORT_NOT_AVAILABLE: DWORD = RASBASE + 33; // 633
const ERROR_UNKNOWN: DWORD = RASBASE + 35; // 635
const ERROR_NO_CONNECTION: DWORD = RASBASE + 68; // 668

const RAS_MAX_ENTRY_NAME: usize = 256;
const RAS_MAX_DEVICE_TYPE: usize = 16;
const RAS_MAX_DEVICE_NAME: usize = 128;
const RAS_MAX_PHONE_NUMBER: usize = 128;
const UNLEN: usize = 256;
const PWLEN: usize = 256;
const DNLEN: usize = 15;

const RASCS_DISCONNECTED: DWORD = 0x2001;

// `ras.h` uses `#pragma pack(push, 4)`.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasDevInfoA {
    dw_size: DWORD,
    sz_device_type: [u8; RAS_MAX_DEVICE_TYPE + 1],
    sz_device_name: [u8; RAS_MAX_DEVICE_NAME + 1],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasDevInfoW {
    dw_size: DWORD,
    sz_device_type: [u16; RAS_MAX_DEVICE_TYPE + 1],
    sz_device_name: [u16; RAS_MAX_DEVICE_NAME + 1],
}

const MAX_PATH: usize = 260;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryNameV1A {
    dw_size: DWORD,
    sz_entry_name: [u8; RAS_MAX_ENTRY_NAME + 1],
}
const _: () = assert!(std::mem::size_of::<RasEntryNameV1A>() == 264);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryNameV2A {
    dw_size: DWORD,
    sz_entry_name: [u8; RAS_MAX_ENTRY_NAME + 1],
    dw_flags: DWORD,
    sz_phonebook_path: [u8; MAX_PATH + 1],
}
const _: () = assert!(std::mem::size_of::<RasEntryNameV2A>() == 532);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryNameV1W {
    dw_size: DWORD,
    sz_entry_name: [u16; RAS_MAX_ENTRY_NAME + 1],
}
const _: () = assert!(std::mem::size_of::<RasEntryNameV1W>() == 520);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryNameV2W {
    dw_size: DWORD,
    sz_entry_name: [u16; RAS_MAX_ENTRY_NAME + 1],
    dw_flags: DWORD,
    sz_phonebook_path: [u16; MAX_PATH + 1],
}
const _: () = assert!(std::mem::size_of::<RasEntryNameV2W>() == 1048);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasConnStatusA {
    dw_size: DWORD,
    ras_conn_state: DWORD,
    dw_error: DWORD,
    sz_device_type: [u8; RAS_MAX_DEVICE_TYPE + 1],
    sz_device_name: [u8; RAS_MAX_DEVICE_NAME + 1],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasConnStatusW {
    dw_size: DWORD,
    ras_conn_state: DWORD,
    dw_error: DWORD,
    sz_device_type: [u16; RAS_MAX_DEVICE_TYPE + 1],
    sz_device_name: [u16; RAS_MAX_DEVICE_NAME + 1],
}

// RASDIALPARAMSA versions under `#pragma pack(push, 4)` on Win64:
// - V1 (NT4):   1052 bytes (through szDomain)
// - V2 (Win2k): 1064 bytes (+ dwSubEntry: DWORD + dwCallbackId: ULONG_PTR)
// - V3 (Vista): 1068 bytes (+ dwIfIndex: DWORD)
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasDialParamsV1A {
    dw_size: DWORD,
    sz_entry_name: [u8; RAS_MAX_ENTRY_NAME + 1],
    sz_phone_number: [u8; RAS_MAX_PHONE_NUMBER + 1],
    sz_callback_number: [u8; RAS_MAX_PHONE_NUMBER + 1],
    sz_user_name: [u8; UNLEN + 1],
    sz_password: [u8; PWLEN + 1],
    sz_domain: [u8; DNLEN + 1],
}
const _: () = assert!(std::mem::size_of::<RasDialParamsV1A>() == 1052);
const RAS_DIAL_PARAMS_A_V1: DWORD = std::mem::size_of::<RasDialParamsV1A>() as DWORD;
const RAS_DIAL_PARAMS_A_V2: DWORD = 1064;
const RAS_DIAL_PARAMS_A_V3: DWORD = 1068;

// RASDIALPARAMSW versions under `#pragma pack(push, 4)` on Win64:
// - V1 (NT4):   2096 bytes
// - V2 (Win2k): 2108 bytes (+ dwSubEntry: DWORD + dwCallbackId: ULONG_PTR)
// - V3 (Vista): 2112 bytes (+ dwIfIndex: DWORD)
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasDialParamsV1W {
    dw_size: DWORD,
    sz_entry_name: [u16; RAS_MAX_ENTRY_NAME + 1],
    sz_phone_number: [u16; RAS_MAX_PHONE_NUMBER + 1],
    sz_callback_number: [u16; RAS_MAX_PHONE_NUMBER + 1],
    sz_user_name: [u16; UNLEN + 1],
    sz_password: [u16; PWLEN + 1],
    sz_domain: [u16; DNLEN + 1],
}
const _: () = assert!(std::mem::size_of::<RasDialParamsV1W>() == 2096);
const RAS_DIAL_PARAMS_W_V1: DWORD = std::mem::size_of::<RasDialParamsV1W>() as DWORD;
const RAS_DIAL_PARAMS_W_V2: DWORD = 2108;
const RAS_DIAL_PARAMS_W_V3: DWORD = 2112;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasCredentialsA {
    dw_size: DWORD,
    dw_mask: DWORD,
    sz_user_name: [u8; UNLEN + 1],
    sz_password: [u8; PWLEN + 1],
    sz_domain: [u8; DNLEN + 1],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasCredentialsW {
    dw_size: DWORD,
    dw_mask: DWORD,
    sz_user_name: [u16; UNLEN + 1],
    sz_password: [u16; PWLEN + 1],
    sz_domain: [u16; DNLEN + 1],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasStats {
    dw_size: DWORD,
    dw_bytes_xmited: DWORD,
    dw_bytes_rcved: DWORD,
    dw_frames_xmited: DWORD,
    dw_frames_rcved: DWORD,
    dw_crc_err: DWORD,
    dw_timeout_err: DWORD,
    dw_alignment_err: DWORD,
    dw_hardware_overrun_err: DWORD,
    dw_framing_err: DWORD,
    dw_buffer_overrun_err: DWORD,
    dw_compression_ratio_in: DWORD,
    dw_compression_ratio_out: DWORD,
    dw_bps: DWORD,
    dw_connect_duration: DWORD,
}

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct PhonebookEntry {
    name: String,
    phone_number: String,
    callback_number: String,
    user_name: String,
    password: String,
    domain: String,
    has_password: bool,
    props_blob: Vec<u8>,
    device_config: Vec<u8>,
    custom_auth: Vec<u8>,
    sub_entries: HashMap<DWORD, Vec<u8>>,
}

#[derive(Default)]
struct RasState {
    /// Keyed by `(phonebook_lowercase, entry_lowercase)`.
    entries: HashMap<(String, String), PhonebookEntry>,
    /// Autodial enabled per dialing location ID.
    autodial_enabled: HashMap<DWORD, bool>,
    /// Autodial parameters (`RASADP_*`).
    autodial_params: HashMap<DWORD, Vec<u8>>,
    /// Autodial address -> entry name mapping.
    autodial_addresses: HashMap<String, Vec<String>>,
}

fn ras_state() -> &'static Mutex<RasState> {
    static STATE: OnceLock<Mutex<RasState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RasState::default()))
}

fn pbk_key(phonebook: Option<String>, entry: &str) -> (String, String) {
    (
        phonebook.unwrap_or_default().to_ascii_lowercase(),
        entry.to_ascii_lowercase(),
    )
}

unsafe fn read_ansi_opt(ptr: *const u8) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { crate::strings::from_ansi(ptr) })
}

unsafe fn read_wide_opt(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { crate::strings::from_wide(ptr) })
}

fn read_fixed_ansi(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn read_fixed_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&w| w == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn write_fixed_ansi(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    let bytes = s.as_bytes();
    let n = bytes.len().min(max_len);
    dst[..n].copy_from_slice(&bytes[..n]);
}

fn write_fixed_wide(dst: &mut [u16], s: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    for (slot, unit) in dst[..max_len].iter_mut().zip(s.encode_utf16()) {
        *slot = unit;
    }
}

fn validate_entry_name_str(name: &str) -> DWORD {
    if name.is_empty() || name.len() > RAS_MAX_ENTRY_NAME {
        return 123; // Win32 ERROR_INVALID_NAME
    }
    if name.trim().is_empty() || name.starts_with('.') {
        return 123;
    }
    ERROR_SUCCESS
}

fn ras_error_message(error: UINT) -> Option<&'static str> {
    match error {
        0 => Some("The operation completed successfully."),
        600 => Some("An operation is pending."),
        601 => Some("An invalid port handle was detected."),
        602 => Some("The specified port is already open."),
        603 => Some("The caller's buffer is too small."),
        604 => Some("Incorrect information was specified."),
        605 => Some("The port information cannot be set."),
        606 => Some("The specified port is not connected."),
        619 => Some("A connection to the remote computer could not be established."),
        621 => Some("The system could not open the phone book file."),
        622 => Some("The system could not load the phone book file."),
        623 => Some("The system could not find the phone book entry for this connection."),
        624 => Some("The system could not update the phone book file."),
        628 => Some("The connection was terminated by the remote computer before it could be completed."),
        630 => Some("The modem (or other connecting device) was disconnected due to hardware failure."),
        631 => Some("The user disconnected the modem (or other connecting device)."),
        632 => Some("An incorrect structure size was detected."),
        633 => Some("The modem (or other connecting device) is already in use or is not configured properly."),
        635 => Some("Unknown error."),
        668 => Some("The connection was terminated."),
        678 => Some("The remote computer did not respond."),
        680 => Some("There was no dial tone."),
        691 => Some("The remote connection was denied because the user name and password combination was not recognized."),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Connection enumeration, dial & hangup
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasEnumConnectionsA(
    rca: *mut c_void,
    lpcb: *mut DWORD,
    lpc_connections: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_connections.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let _ = rca;
    unsafe {
        std::ptr::write_unaligned(lpcb, 0);
        std::ptr::write_unaligned(lpc_connections, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasEnumConnectionsW(
    rcw: *mut c_void,
    lpcb: *mut DWORD,
    lpc_connections: *mut DWORD,
) -> DWORD {
    unsafe { RasEnumConnectionsA(rcw, lpcb, lpc_connections) }
}

pub unsafe extern "win64" fn RasEnumConnectionsWow(
    _a: LPVOID,
    lpcb: *mut DWORD,
    lpc_connections: *mut DWORD,
) -> DWORD {
    unsafe { RasEnumConnectionsA(std::ptr::null_mut(), lpcb, lpc_connections) }
}

pub unsafe extern "win64" fn RasDialA(
    _extensions: *const c_void,
    _phonebook: *const u8,
    dial_params: *const c_void,
    _notifier_type: DWORD,
    _notifier: LPVOID,
    lph_ras_conn: *mut HANDLE,
) -> DWORD {
    if dial_params.is_null() || lph_ras_conn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(lph_ras_conn, std::ptr::null_mut()) };
    ERROR_PORT_NOT_AVAILABLE
}

pub unsafe extern "win64" fn RasDialW(
    extensions: *const c_void,
    _phonebook: *const u16,
    dial_params: *const c_void,
    notifier_type: DWORD,
    notifier: LPVOID,
    lph_ras_conn: *mut HANDLE,
) -> DWORD {
    unsafe {
        RasDialA(
            extensions,
            std::ptr::null(),
            dial_params,
            notifier_type,
            notifier,
            lph_ras_conn,
        )
    }
}

pub unsafe extern "win64" fn RasDialWow(
    _a: LPVOID,
    _b: LPVOID,
    _c: LPVOID,
    _d: DWORD,
    _e: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasHangUpA(hrasconn: HANDLE) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasHangUpW(hrasconn: HANDLE) -> DWORD {
    unsafe { RasHangUpA(hrasconn) }
}

pub unsafe extern "win64" fn RasHangUpWow(hrasconn: HANDLE) -> DWORD {
    unsafe { RasHangUpA(hrasconn) }
}

pub unsafe extern "win64" fn RasGetConnectStatusA(
    hrasconn: HANDLE,
    status: *mut c_void,
) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if status.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(status as *const DWORD) };
    let expected = std::mem::size_of::<RasConnStatusA>() as DWORD;
    if dw_size < expected {
        return ERROR_INVALID_SIZE;
    }
    let mut out = RasConnStatusA {
        dw_size,
        ras_conn_state: RASCS_DISCONNECTED,
        dw_error: ERROR_NO_CONNECTION,
        sz_device_type: [0; RAS_MAX_DEVICE_TYPE + 1],
        sz_device_name: [0; RAS_MAX_DEVICE_NAME + 1],
    };
    write_fixed_ansi(&mut out.sz_device_type, "modem");
    unsafe { std::ptr::write_unaligned(status as *mut RasConnStatusA, out) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetConnectStatusW(
    hrasconn: HANDLE,
    status: *mut c_void,
) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if status.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(status as *const DWORD) };
    let expected = std::mem::size_of::<RasConnStatusW>() as DWORD;
    if dw_size < expected {
        return ERROR_INVALID_SIZE;
    }
    let mut out = RasConnStatusW {
        dw_size,
        ras_conn_state: RASCS_DISCONNECTED,
        dw_error: ERROR_NO_CONNECTION,
        sz_device_type: [0; RAS_MAX_DEVICE_TYPE + 1],
        sz_device_name: [0; RAS_MAX_DEVICE_NAME + 1],
    };
    write_fixed_wide(&mut out.sz_device_type, "modem");
    unsafe { std::ptr::write_unaligned(status as *mut RasConnStatusW, out) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetConnectStatusWow(
    hrasconn: HANDLE,
    status: *mut c_void,
) -> DWORD {
    unsafe { RasGetConnectStatusA(hrasconn, status) }
}

pub unsafe extern "win64" fn RasConnectionNotificationA(
    _hrasconn: HANDLE,
    h_event: HANDLE,
    _dw_flags: DWORD,
) -> DWORD {
    if h_event.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasConnectionNotificationW(
    hrasconn: HANDLE,
    h_event: HANDLE,
    dw_flags: DWORD,
) -> DWORD {
    unsafe { RasConnectionNotificationA(hrasconn, h_event, dw_flags) }
}

pub unsafe extern "win64" fn RasGetConnectionStatistics(
    hrasconn: HANDLE,
    statistics: *mut c_void,
) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if statistics.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(statistics as *const DWORD) };
    let expected = std::mem::size_of::<RasStats>() as DWORD;
    if dw_size != expected {
        return ERROR_INVALID_SIZE;
    }
    let stats = RasStats {
        dw_size: expected,
        dw_bytes_xmited: 0,
        dw_bytes_rcved: 0,
        dw_frames_xmited: 0,
        dw_frames_rcved: 0,
        dw_crc_err: 0,
        dw_timeout_err: 0,
        dw_alignment_err: 0,
        dw_hardware_overrun_err: 0,
        dw_framing_err: 0,
        dw_buffer_overrun_err: 0,
        dw_compression_ratio_in: 0,
        dw_compression_ratio_out: 0,
        dw_bps: 0,
        dw_connect_duration: 0,
    };
    unsafe { std::ptr::write_unaligned(statistics as *mut RasStats, stats) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetLinkStatistics(
    hrasconn: HANDLE,
    _sub_entry: DWORD,
    statistics: *mut c_void,
) -> DWORD {
    unsafe { RasGetConnectionStatistics(hrasconn, statistics) }
}

pub unsafe extern "win64" fn RasClearConnectionStatistics(hrasconn: HANDLE) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetProjectionInfoA(
    hrasconn: HANDLE,
    _projection: DWORD,
    _buf: LPVOID,
    lpcb: *mut DWORD,
) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if lpcb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasGetProjectionInfoW(
    hrasconn: HANDLE,
    projection: DWORD,
    buf: LPVOID,
    lpcb: *mut DWORD,
) -> DWORD {
    unsafe { RasGetProjectionInfoA(hrasconn, projection, buf, lpcb) }
}

// ---------------------------------------------------------------------------
// Device enumeration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasEnumDevicesA(
    dev_info: *mut c_void,
    lpcb: *mut DWORD,
    lpc_devices: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_devices.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let elem_size = std::mem::size_of::<RasDevInfoA>() as DWORD;
    if !dev_info.is_null() {
        let sz = unsafe { std::ptr::read_unaligned(dev_info as *const DWORD) };
        if sz != elem_size {
            return ERROR_INVALID_SIZE;
        }
    }
    let cb = unsafe { std::ptr::read_unaligned(lpcb) };
    unsafe { std::ptr::write_unaligned(lpc_devices, 1) };
    if dev_info.is_null() || cb < elem_size {
        unsafe { std::ptr::write_unaligned(lpcb, elem_size) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    let mut item = RasDevInfoA {
        dw_size: elem_size,
        sz_device_type: [0; RAS_MAX_DEVICE_TYPE + 1],
        sz_device_name: [0; RAS_MAX_DEVICE_NAME + 1],
    };
    write_fixed_ansi(&mut item.sz_device_type, "vpn");
    write_fixed_ansi(&mut item.sz_device_name, "WAN Miniport (IP)");
    unsafe {
        std::ptr::write_unaligned(dev_info as *mut RasDevInfoA, item);
        std::ptr::write_unaligned(lpcb, elem_size);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasEnumDevicesW(
    dev_info: *mut c_void,
    lpcb: *mut DWORD,
    lpc_devices: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_devices.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let elem_size = std::mem::size_of::<RasDevInfoW>() as DWORD;
    if !dev_info.is_null() {
        let sz = unsafe { std::ptr::read_unaligned(dev_info as *const DWORD) };
        if sz != elem_size {
            return ERROR_INVALID_SIZE;
        }
    }
    let cb = unsafe { std::ptr::read_unaligned(lpcb) };
    unsafe { std::ptr::write_unaligned(lpc_devices, 1) };
    if dev_info.is_null() || cb < elem_size {
        unsafe { std::ptr::write_unaligned(lpcb, elem_size) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    let mut item = RasDevInfoW {
        dw_size: elem_size,
        sz_device_type: [0; RAS_MAX_DEVICE_TYPE + 1],
        sz_device_name: [0; RAS_MAX_DEVICE_NAME + 1],
    };
    write_fixed_wide(&mut item.sz_device_type, "vpn");
    write_fixed_wide(&mut item.sz_device_name, "WAN Miniport (IP)");
    unsafe {
        std::ptr::write_unaligned(dev_info as *mut RasDevInfoW, item);
        std::ptr::write_unaligned(lpcb, elem_size);
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Phonebook entries, properties, credentials & dial params
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasEnumEntriesA(
    _reserved: *const u8,
    phonebook: *const u8,
    entries_out: *mut c_void,
    lpcb: *mut DWORD,
    lpc_entries: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_entries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let v1_sz = std::mem::size_of::<RasEntryNameV1A>() as DWORD;
    let v2_sz = std::mem::size_of::<RasEntryNameV2A>() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(lpcb) };
    let elem_size = if !entries_out.is_null() && avail >= 4 {
        let caller_sz = unsafe { std::ptr::read_unaligned(entries_out as *const DWORD) };
        if caller_sz == v1_sz || caller_sz == v2_sz {
            caller_sz
        } else {
            return ERROR_INVALID_SIZE;
        }
    } else {
        v2_sz
    };

    let pbk_raw = unsafe { read_ansi_opt(phonebook) }.unwrap_or_default();
    let pbk = pbk_raw.to_ascii_lowercase();
    let names: Vec<String> = {
        let st = ras_state().lock().unwrap();
        st.entries
            .iter()
            .filter(|((p, _), _)| p == &pbk)
            .map(|(_, e)| e.name.clone())
            .collect()
    };
    let count = names.len() as DWORD;
    if count == 0 {
        unsafe {
            std::ptr::write_unaligned(lpcb, 0);
            std::ptr::write_unaligned(lpc_entries, 0);
        }
        return ERROR_SUCCESS;
    }
    let Some(needed) = elem_size.checked_mul(count) else {
        return ERROR_INVALID_PARAMETER;
    };
    unsafe { std::ptr::write_unaligned(lpc_entries, count) };
    if entries_out.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(lpcb, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    for (idx, name) in names.iter().enumerate() {
        unsafe {
            let dst = (entries_out as *mut u8).add(idx * elem_size as usize);
            if elem_size == v2_sz {
                let mut rec = RasEntryNameV2A {
                    dw_size: v2_sz,
                    sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
                    dw_flags: 0,
                    sz_phonebook_path: [0; MAX_PATH + 1],
                };
                write_fixed_ansi(&mut rec.sz_entry_name, name);
                write_fixed_ansi(&mut rec.sz_phonebook_path, &pbk_raw);
                std::ptr::write_unaligned(dst as *mut RasEntryNameV2A, rec);
            } else {
                let mut rec = RasEntryNameV1A {
                    dw_size: v1_sz,
                    sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
                };
                write_fixed_ansi(&mut rec.sz_entry_name, name);
                std::ptr::write_unaligned(dst as *mut RasEntryNameV1A, rec);
            }
        }
    }
    unsafe { std::ptr::write_unaligned(lpcb, needed) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasEnumEntriesW(
    _reserved: *const u16,
    phonebook: *const u16,
    entries_out: *mut c_void,
    lpcb: *mut DWORD,
    lpc_entries: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_entries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let v1_sz = std::mem::size_of::<RasEntryNameV1W>() as DWORD;
    let v2_sz = std::mem::size_of::<RasEntryNameV2W>() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(lpcb) };
    let elem_size = if !entries_out.is_null() && avail >= 4 {
        let caller_sz = unsafe { std::ptr::read_unaligned(entries_out as *const DWORD) };
        if caller_sz == v1_sz || caller_sz == v2_sz {
            caller_sz
        } else {
            return ERROR_INVALID_SIZE;
        }
    } else {
        v2_sz
    };

    let pbk_raw = unsafe { read_wide_opt(phonebook) }.unwrap_or_default();
    let pbk = pbk_raw.to_ascii_lowercase();
    let names: Vec<String> = {
        let st = ras_state().lock().unwrap();
        st.entries
            .iter()
            .filter(|((p, _), _)| p == &pbk)
            .map(|(_, e)| e.name.clone())
            .collect()
    };
    let count = names.len() as DWORD;
    if count == 0 {
        unsafe {
            std::ptr::write_unaligned(lpcb, 0);
            std::ptr::write_unaligned(lpc_entries, 0);
        }
        return ERROR_SUCCESS;
    }
    let Some(needed) = elem_size.checked_mul(count) else {
        return ERROR_INVALID_PARAMETER;
    };
    unsafe { std::ptr::write_unaligned(lpc_entries, count) };
    if entries_out.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(lpcb, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    for (idx, name) in names.iter().enumerate() {
        unsafe {
            let dst = (entries_out as *mut u8).add(idx * elem_size as usize);
            if elem_size == v2_sz {
                let mut rec = RasEntryNameV2W {
                    dw_size: v2_sz,
                    sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
                    dw_flags: 0,
                    sz_phonebook_path: [0; MAX_PATH + 1],
                };
                write_fixed_wide(&mut rec.sz_entry_name, name);
                write_fixed_wide(&mut rec.sz_phonebook_path, &pbk_raw);
                std::ptr::write_unaligned(dst as *mut RasEntryNameV2W, rec);
            } else {
                let mut rec = RasEntryNameV1W {
                    dw_size: v1_sz,
                    sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
                };
                write_fixed_wide(&mut rec.sz_entry_name, name);
                std::ptr::write_unaligned(dst as *mut RasEntryNameV1W, rec);
            }
        }
    }
    unsafe { std::ptr::write_unaligned(lpcb, needed) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasEnumEntriesWow(
    reserved: *const u8,
    phonebook: *const u8,
    entries_out: *mut c_void,
    lpcb: *mut DWORD,
    lpc_entries: *mut DWORD,
) -> DWORD {
    unsafe { RasEnumEntriesA(reserved, phonebook, entries_out, lpcb, lpc_entries) }
}

pub unsafe extern "win64" fn RasValidateEntryNameA(
    _phonebook: *const u8,
    entry: *const u8,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    validate_entry_name_str(&name)
}

pub unsafe extern "win64" fn RasValidateEntryNameW(
    _phonebook: *const u16,
    entry: *const u16,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    validate_entry_name_str(&name)
}

pub unsafe extern "win64" fn RasSetEntryPropertiesA(
    phonebook: *const u8,
    entry: *const u8,
    entry_props: *const u8,
    entry_info_size: DWORD,
    device_info: *const u8,
    device_info_size: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let valid = validate_entry_name_str(&name);
    if valid != ERROR_SUCCESS {
        return valid;
    }
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let props_blob = if !entry_props.is_null() && entry_info_size > 0 {
        let mut v = vec![0u8; entry_info_size as usize];
        unsafe { std::ptr::copy_nonoverlapping(entry_props, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let dev_blob = if !device_info.is_null() && device_info_size > 0 {
        let mut v = vec![0u8; device_info_size as usize];
        unsafe { std::ptr::copy_nonoverlapping(device_info, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let rec = st.entries.entry(key).or_default();
    rec.name = name;
    rec.props_blob = props_blob;
    rec.device_config = dev_blob;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetEntryPropertiesW(
    phonebook: *const u16,
    entry: *const u16,
    entry_props: *const u8,
    entry_info_size: DWORD,
    device_info: *const u8,
    device_info_size: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let valid = validate_entry_name_str(&name);
    if valid != ERROR_SUCCESS {
        return valid;
    }
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let props_blob = if !entry_props.is_null() && entry_info_size > 0 {
        let mut v = vec![0u8; entry_info_size as usize];
        unsafe { std::ptr::copy_nonoverlapping(entry_props, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let dev_blob = if !device_info.is_null() && device_info_size > 0 {
        let mut v = vec![0u8; device_info_size as usize];
        unsafe { std::ptr::copy_nonoverlapping(device_info, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let rec = st.entries.entry(key).or_default();
    rec.name = name;
    rec.props_blob = props_blob;
    rec.device_config = dev_blob;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetEntryPropertiesA(
    phonebook: *const u8,
    entry: *const u8,
    entry_props: *mut u8,
    entry_info_size: *mut DWORD,
    device_info: *mut u8,
    device_info_size: *mut DWORD,
) -> DWORD {
    if entry_info_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(rec) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let needed = rec.props_blob.len() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(entry_info_size) };
    if entry_props.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(entry_info_size, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    if needed > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(rec.props_blob.as_ptr(), entry_props, needed as usize);
        }
    }
    unsafe { std::ptr::write_unaligned(entry_info_size, needed) };
    if !device_info_size.is_null() {
        let dev_needed = rec.device_config.len() as DWORD;
        let dev_avail = unsafe { std::ptr::read_unaligned(device_info_size) };
        if !device_info.is_null() && dev_avail >= dev_needed && dev_needed > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    rec.device_config.as_ptr(),
                    device_info,
                    dev_needed as usize,
                );
            }
        }
        unsafe { std::ptr::write_unaligned(device_info_size, dev_needed) };
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetEntryPropertiesW(
    phonebook: *const u16,
    entry: *const u16,
    entry_props: *mut u8,
    entry_info_size: *mut DWORD,
    device_info: *mut u8,
    device_info_size: *mut DWORD,
) -> DWORD {
    if entry_info_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(rec) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let needed = rec.props_blob.len() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(entry_info_size) };
    if entry_props.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(entry_info_size, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    if needed > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(rec.props_blob.as_ptr(), entry_props, needed as usize);
        }
    }
    unsafe { std::ptr::write_unaligned(entry_info_size, needed) };
    if !device_info_size.is_null() {
        let dev_needed = rec.device_config.len() as DWORD;
        let dev_avail = unsafe { std::ptr::read_unaligned(device_info_size) };
        if !device_info.is_null() && dev_avail >= dev_needed && dev_needed > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    rec.device_config.as_ptr(),
                    device_info,
                    dev_needed as usize,
                );
            }
        }
        unsafe { std::ptr::write_unaligned(device_info_size, dev_needed) };
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasDeleteEntryA(phonebook: *const u8, entry: *const u8) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    if st.entries.remove(&key).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_CANNOT_FIND_PHONEBOOK_ENTRY
    }
}

pub unsafe extern "win64" fn RasDeleteEntryW(phonebook: *const u16, entry: *const u16) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    if st.entries.remove(&key).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_CANNOT_FIND_PHONEBOOK_ENTRY
    }
}

pub unsafe extern "win64" fn RasRenameEntryA(
    phonebook: *const u8,
    old_entry: *const u8,
    new_entry: *const u8,
) -> DWORD {
    let (Some(old_name), Some(new_name)) =
        (unsafe { read_ansi_opt(old_entry) }, unsafe { read_ansi_opt(new_entry) })
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let valid = validate_entry_name_str(&new_name);
    if valid != ERROR_SUCCESS {
        return valid;
    }
    let pbk = unsafe { read_ansi_opt(phonebook) };
    let old_key = pbk_key(pbk.clone(), &old_name);
    let new_key = pbk_key(pbk, &new_name);
    let mut st = ras_state().lock().unwrap();
    if st.entries.contains_key(&new_key) && new_key != old_key {
        return ERROR_ALREADY_EXISTS;
    }
    let Some(mut rec) = st.entries.remove(&old_key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    rec.name = new_name;
    st.entries.insert(new_key, rec);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasRenameEntryW(
    phonebook: *const u16,
    old_entry: *const u16,
    new_entry: *const u16,
) -> DWORD {
    let (Some(old_name), Some(new_name)) =
        (unsafe { read_wide_opt(old_entry) }, unsafe { read_wide_opt(new_entry) })
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let valid = validate_entry_name_str(&new_name);
    if valid != ERROR_SUCCESS {
        return valid;
    }
    let pbk = unsafe { read_wide_opt(phonebook) };
    let old_key = pbk_key(pbk.clone(), &old_name);
    let new_key = pbk_key(pbk, &new_name);
    let mut st = ras_state().lock().unwrap();
    if st.entries.contains_key(&new_key) && new_key != old_key {
        return ERROR_ALREADY_EXISTS;
    }
    let Some(mut rec) = st.entries.remove(&old_key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    rec.name = new_name;
    st.entries.insert(new_key, rec);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetEntryDialParamsA(
    phonebook: *const u8,
    params: *const c_void,
    remove_password: BOOL,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(params as *const DWORD) };
    if dw_size != RAS_DIAL_PARAMS_A_V1
        && dw_size != RAS_DIAL_PARAMS_A_V2
        && dw_size != RAS_DIAL_PARAMS_A_V3
    {
        return ERROR_INVALID_SIZE;
    }
    let rec_in = unsafe { std::ptr::read_unaligned(params as *const RasDialParamsV1A) };
    let name = read_fixed_ansi(&rec_in.sz_entry_name);
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.phone_number = read_fixed_ansi(&rec_in.sz_phone_number);
    e.callback_number = read_fixed_ansi(&rec_in.sz_callback_number);
    e.user_name = read_fixed_ansi(&rec_in.sz_user_name);
    if remove_password != FALSE {
        e.password.clear();
        e.has_password = false;
    } else {
        e.password = read_fixed_ansi(&rec_in.sz_password);
        e.has_password = !e.password.is_empty();
    }
    e.domain = read_fixed_ansi(&rec_in.sz_domain);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetEntryDialParamsW(
    phonebook: *const u16,
    params: *const c_void,
    remove_password: BOOL,
) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(params as *const DWORD) };
    if dw_size != RAS_DIAL_PARAMS_W_V1
        && dw_size != RAS_DIAL_PARAMS_W_V2
        && dw_size != RAS_DIAL_PARAMS_W_V3
    {
        return ERROR_INVALID_SIZE;
    }
    let rec_in = unsafe { std::ptr::read_unaligned(params as *const RasDialParamsV1W) };
    let name = read_fixed_wide(&rec_in.sz_entry_name);
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.phone_number = read_fixed_wide(&rec_in.sz_phone_number);
    e.callback_number = read_fixed_wide(&rec_in.sz_callback_number);
    e.user_name = read_fixed_wide(&rec_in.sz_user_name);
    if remove_password != FALSE {
        e.password.clear();
        e.has_password = false;
    } else {
        e.password = read_fixed_wide(&rec_in.sz_password);
        e.has_password = !e.password.is_empty();
    }
    e.domain = read_fixed_wide(&rec_in.sz_domain);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetEntryDialParamsA(
    phonebook: *const u8,
    params: *mut c_void,
    lpf_password: *mut BOOL,
) -> DWORD {
    if params.is_null() || lpf_password.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(params as *const DWORD) };
    if dw_size != RAS_DIAL_PARAMS_A_V1
        && dw_size != RAS_DIAL_PARAMS_A_V2
        && dw_size != RAS_DIAL_PARAMS_A_V3
    {
        return ERROR_INVALID_SIZE;
    }
    let mut rec_io = unsafe { std::ptr::read_unaligned(params as *const RasDialParamsV1A) };
    let name = read_fixed_ansi(&rec_io.sz_entry_name);
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    write_fixed_ansi(&mut rec_io.sz_phone_number, &e.phone_number);
    write_fixed_ansi(&mut rec_io.sz_callback_number, &e.callback_number);
    write_fixed_ansi(&mut rec_io.sz_user_name, &e.user_name);
    write_fixed_ansi(&mut rec_io.sz_password, &e.password);
    write_fixed_ansi(&mut rec_io.sz_domain, &e.domain);
    unsafe {
        std::ptr::write_unaligned(params as *mut RasDialParamsV1A, rec_io);
        std::ptr::write_unaligned(lpf_password, if e.has_password { TRUE } else { FALSE });
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetEntryDialParamsW(
    phonebook: *const u16,
    params: *mut c_void,
    lpf_password: *mut BOOL,
) -> DWORD {
    if params.is_null() || lpf_password.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = unsafe { std::ptr::read_unaligned(params as *const DWORD) };
    if dw_size != RAS_DIAL_PARAMS_W_V1
        && dw_size != RAS_DIAL_PARAMS_W_V2
        && dw_size != RAS_DIAL_PARAMS_W_V3
    {
        return ERROR_INVALID_SIZE;
    }
    let mut rec_io = unsafe { std::ptr::read_unaligned(params as *const RasDialParamsV1W) };
    let name = read_fixed_wide(&rec_io.sz_entry_name);
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    write_fixed_wide(&mut rec_io.sz_phone_number, &e.phone_number);
    write_fixed_wide(&mut rec_io.sz_callback_number, &e.callback_number);
    write_fixed_wide(&mut rec_io.sz_user_name, &e.user_name);
    write_fixed_wide(&mut rec_io.sz_password, &e.password);
    write_fixed_wide(&mut rec_io.sz_domain, &e.domain);
    unsafe {
        std::ptr::write_unaligned(params as *mut RasDialParamsV1W, rec_io);
        std::ptr::write_unaligned(lpf_password, if e.has_password { TRUE } else { FALSE });
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetCredentialsA(
    phonebook: *const u8,
    entry: *const u8,
    creds: *const c_void,
    clear: BOOL,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get_mut(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    if clear != FALSE || creds.is_null() {
        e.user_name.clear();
        e.password.clear();
        e.domain.clear();
        e.has_password = false;
        return ERROR_SUCCESS;
    }
    let c = unsafe { std::ptr::read_unaligned(creds as *const RasCredentialsA) };
    e.user_name = read_fixed_ansi(&c.sz_user_name);
    e.password = read_fixed_ansi(&c.sz_password);
    e.domain = read_fixed_ansi(&c.sz_domain);
    e.has_password = !e.password.is_empty();
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetCredentialsW(
    phonebook: *const u16,
    entry: *const u16,
    creds: *const c_void,
    clear: BOOL,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get_mut(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    if clear != FALSE || creds.is_null() {
        e.user_name.clear();
        e.password.clear();
        e.domain.clear();
        e.has_password = false;
        return ERROR_SUCCESS;
    }
    let c = unsafe { std::ptr::read_unaligned(creds as *const RasCredentialsW) };
    e.user_name = read_fixed_wide(&c.sz_user_name);
    e.password = read_fixed_wide(&c.sz_password);
    e.domain = read_fixed_wide(&c.sz_domain);
    e.has_password = !e.password.is_empty();
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetCredentialsA(
    phonebook: *const u8,
    entry: *const u8,
    creds: *mut c_void,
) -> DWORD {
    if creds.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let mut c = unsafe { std::ptr::read_unaligned(creds as *const RasCredentialsA) };
    write_fixed_ansi(&mut c.sz_user_name, &e.user_name);
    write_fixed_ansi(&mut c.sz_password, &e.password);
    write_fixed_ansi(&mut c.sz_domain, &e.domain);
    unsafe { std::ptr::write_unaligned(creds as *mut RasCredentialsA, c) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetCredentialsW(
    phonebook: *const u16,
    entry: *const u16,
    creds: *mut c_void,
) -> DWORD {
    if creds.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(e) = st.entries.get(&key) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let mut c = unsafe { std::ptr::read_unaligned(creds as *const RasCredentialsW) };
    write_fixed_wide(&mut c.sz_user_name, &e.user_name);
    write_fixed_wide(&mut c.sz_password, &e.password);
    write_fixed_wide(&mut c.sz_domain, &e.domain);
    unsafe { std::ptr::write_unaligned(creds as *mut RasCredentialsW, c) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetCustomAuthDataA(
    phonebook: *const u8,
    entry: *const u8,
    auth_data: *const u8,
    size: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let blob = if !auth_data.is_null() && size > 0 {
        let mut v = vec![0u8; size as usize];
        unsafe { std::ptr::copy_nonoverlapping(auth_data, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.custom_auth = blob;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetCustomAuthDataW(
    phonebook: *const u16,
    entry: *const u16,
    auth_data: *const u8,
    size: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let blob = if !auth_data.is_null() && size > 0 {
        let mut v = vec![0u8; size as usize];
        unsafe { std::ptr::copy_nonoverlapping(auth_data, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.custom_auth = blob;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetSubEntryPropertiesA(
    phonebook: *const u8,
    entry: *const u8,
    sub_entry: DWORD,
    sub_entry_data: *const u8,
    cb_sub_entry: DWORD,
    _dev_cfg: *const u8,
    _cb_dev_cfg: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let blob = if !sub_entry_data.is_null() && cb_sub_entry > 0 {
        let mut v = vec![0u8; cb_sub_entry as usize];
        unsafe { std::ptr::copy_nonoverlapping(sub_entry_data, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.sub_entries.insert(sub_entry, blob);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetSubEntryPropertiesW(
    phonebook: *const u16,
    entry: *const u16,
    sub_entry: DWORD,
    sub_entry_data: *const u8,
    cb_sub_entry: DWORD,
    _dev_cfg: *const u8,
    _cb_dev_cfg: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let blob = if !sub_entry_data.is_null() && cb_sub_entry > 0 {
        let mut v = vec![0u8; cb_sub_entry as usize];
        unsafe { std::ptr::copy_nonoverlapping(sub_entry_data, v.as_mut_ptr(), v.len()) };
        v
    } else {
        Vec::new()
    };
    let mut st = ras_state().lock().unwrap();
    let e = st.entries.entry(key).or_default();
    if e.name.is_empty() {
        e.name = name;
    }
    e.sub_entries.insert(sub_entry, blob);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetSubEntryPropertiesA(
    phonebook: *const u8,
    entry: *const u8,
    sub_entry: DWORD,
    out_buf: *mut u8,
    lpcb: *mut DWORD,
    _dev_cfg: *mut u8,
    _lpcb_dev: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(blob) = st.entries.get(&key).and_then(|e| e.sub_entries.get(&sub_entry)) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let needed = blob.len() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(lpcb) };
    if out_buf.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(lpcb, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    if needed > 0 {
        unsafe { std::ptr::copy_nonoverlapping(blob.as_ptr(), out_buf, needed as usize) };
    }
    unsafe { std::ptr::write_unaligned(lpcb, needed) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetSubEntryPropertiesW(
    phonebook: *const u16,
    entry: *const u16,
    sub_entry: DWORD,
    out_buf: *mut u8,
    lpcb: *mut DWORD,
    _dev_cfg: *mut u8,
    _lpcb_dev: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let st = ras_state().lock().unwrap();
    let Some(blob) = st.entries.get(&key).and_then(|e| e.sub_entries.get(&sub_entry)) else {
        return ERROR_CANNOT_FIND_PHONEBOOK_ENTRY;
    };
    let needed = blob.len() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(lpcb) };
    if out_buf.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(lpcb, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    if needed > 0 {
        unsafe { std::ptr::copy_nonoverlapping(blob.as_ptr(), out_buf, needed as usize) };
    }
    unsafe { std::ptr::write_unaligned(lpcb, needed) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasDeleteSubEntryA(
    phonebook: *const u8,
    entry: *const u8,
    sub_entry: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_ansi_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_ansi_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    if let Some(e) = st.entries.get_mut(&key) {
        e.sub_entries.remove(&sub_entry);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasDeleteSubEntryW(
    phonebook: *const u16,
    entry: *const u16,
    sub_entry: DWORD,
) -> DWORD {
    let Some(name) = (unsafe { read_wide_opt(entry) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = pbk_key(unsafe { read_wide_opt(phonebook) }, &name);
    let mut st = ras_state().lock().unwrap();
    if let Some(e) = st.entries.get_mut(&key) {
        e.sub_entries.remove(&sub_entry);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetSubEntryHandleA(
    hrasconn: HANDLE,
    _sub_entry: DWORD,
    out_conn: *mut HANDLE,
) -> DWORD {
    if hrasconn.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if out_conn.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NO_CONNECTION
}

pub unsafe extern "win64" fn RasGetSubEntryHandleW(
    hrasconn: HANDLE,
    sub_entry: DWORD,
    out_conn: *mut HANDLE,
) -> DWORD {
    unsafe { RasGetSubEntryHandleA(hrasconn, sub_entry, out_conn) }
}

// ---------------------------------------------------------------------------
// Autodial
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasGetAutodialEnableA(
    dialing_location: DWORD,
    lpf_enabled: *mut BOOL,
) -> DWORD {
    if lpf_enabled.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = ras_state().lock().unwrap();
    let on = st.autodial_enabled.get(&dialing_location).copied().unwrap_or(false);
    unsafe { std::ptr::write_unaligned(lpf_enabled, if on { TRUE } else { FALSE }) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetAutodialEnableW(
    dialing_location: DWORD,
    lpf_enabled: *mut BOOL,
) -> DWORD {
    unsafe { RasGetAutodialEnableA(dialing_location, lpf_enabled) }
}

pub unsafe extern "win64" fn RasSetAutodialEnableA(
    dialing_location: DWORD,
    enabled: BOOL,
) -> DWORD {
    let mut st = ras_state().lock().unwrap();
    st.autodial_enabled.insert(dialing_location, enabled != FALSE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetAutodialEnableW(
    dialing_location: DWORD,
    enabled: BOOL,
) -> DWORD {
    unsafe { RasSetAutodialEnableA(dialing_location, enabled) }
}

pub unsafe extern "win64" fn RasSetAutodialParamA(
    dw_key: DWORD,
    value: *const u8,
    cb_value: DWORD,
) -> DWORD {
    if value.is_null() && cb_value > 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut data = vec![0u8; cb_value as usize];
    if cb_value > 0 {
        unsafe { std::ptr::copy_nonoverlapping(value, data.as_mut_ptr(), data.len()) };
    }
    let mut st = ras_state().lock().unwrap();
    st.autodial_params.insert(dw_key, data);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetAutodialParamW(
    dw_key: DWORD,
    value: *const u8,
    cb_value: DWORD,
) -> DWORD {
    unsafe { RasSetAutodialParamA(dw_key, value, cb_value) }
}

pub unsafe extern "win64" fn RasGetAutodialParamA(
    dw_key: DWORD,
    value: *mut u8,
    lpdwcb_value: *mut DWORD,
) -> DWORD {
    if lpdwcb_value.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = ras_state().lock().unwrap();
    let Some(data) = st.autodial_params.get(&dw_key) else {
        unsafe { std::ptr::write_unaligned(lpdwcb_value, 0) };
        return ERROR_SUCCESS;
    };
    let needed = data.len() as DWORD;
    let avail = unsafe { std::ptr::read_unaligned(lpdwcb_value) };
    if value.is_null() || avail < needed {
        unsafe { std::ptr::write_unaligned(lpdwcb_value, needed) };
        return ERROR_BUFFER_TOO_SMALL;
    }
    if needed > 0 {
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), value, needed as usize) };
    }
    unsafe { std::ptr::write_unaligned(lpdwcb_value, needed) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetAutodialParamW(
    dw_key: DWORD,
    value: *mut u8,
    lpdwcb_value: *mut DWORD,
) -> DWORD {
    unsafe { RasGetAutodialParamA(dw_key, value, lpdwcb_value) }
}

pub unsafe extern "win64" fn RasEnumAutodialAddressesA(
    _addresses: *mut *mut u8,
    lpdwcb: *mut DWORD,
    lpdwc: *mut DWORD,
) -> DWORD {
    if lpdwcb.is_null() || lpdwc.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        std::ptr::write_unaligned(lpdwcb, 0);
        std::ptr::write_unaligned(lpdwc, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasEnumAutodialAddressesW(
    _addresses: *mut *mut u16,
    lpdwcb: *mut DWORD,
    lpdwc: *mut DWORD,
) -> DWORD {
    if lpdwcb.is_null() || lpdwc.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        std::ptr::write_unaligned(lpdwcb, 0);
        std::ptr::write_unaligned(lpdwc, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetAutodialAddressA(
    address: *const u8,
    _reserved: *mut DWORD,
    _entries: *mut c_void,
    lpdwcb: *mut DWORD,
    lpdwc: *mut DWORD,
) -> DWORD {
    if address.is_null() || lpdwcb.is_null() || lpdwc.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        std::ptr::write_unaligned(lpdwcb, 0);
        std::ptr::write_unaligned(lpdwc, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetAutodialAddressW(
    address: *const u16,
    _reserved: *mut DWORD,
    _entries: *mut c_void,
    lpdwcb: *mut DWORD,
    lpdwc: *mut DWORD,
) -> DWORD {
    if address.is_null() || lpdwcb.is_null() || lpdwc.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        std::ptr::write_unaligned(lpdwcb, 0);
        std::ptr::write_unaligned(lpdwc, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetAutodialAddressA(
    address: *const u8,
    _reserved: DWORD,
    entries: *const c_void,
    _cb_entries: DWORD,
    c_entries: DWORD,
) -> DWORD {
    let Some(addr) = (unsafe { read_ansi_opt(address) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut st = ras_state().lock().unwrap();
    if entries.is_null() || c_entries == 0 {
        st.autodial_addresses.remove(&addr.to_ascii_lowercase());
    } else {
        st.autodial_addresses
            .insert(addr.to_ascii_lowercase(), Vec::new());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSetAutodialAddressW(
    address: *const u16,
    _reserved: DWORD,
    entries: *const c_void,
    _cb_entries: DWORD,
    c_entries: DWORD,
) -> DWORD {
    let Some(addr) = (unsafe { read_wide_opt(address) }) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut st = ras_state().lock().unwrap();
    if entries.is_null() || c_entries == 0 {
        st.autodial_addresses.remove(&addr.to_ascii_lowercase());
    } else {
        st.autodial_addresses
            .insert(addr.to_ascii_lowercase(), Vec::new());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasAutodialAddressToNetwork(
    _a: LPVOID,
    _b: LPVOID,
    _c: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasAutodialEntryToNetwork(
    _a: LPVOID,
    _b: LPVOID,
    _c: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

// ---------------------------------------------------------------------------
// Error strings, phonebook UI hooks, country info & legacy helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasGetErrorStringA(
    error_val: UINT,
    buf: *mut u8,
    buf_size: DWORD,
) -> DWORD {
    if buf.is_null() || buf_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(msg) = ras_error_message(error_val) else {
        return ERROR_INVALID_PARAMETER;
    };
    let bytes = msg.as_bytes();
    if (buf_size as usize) < bytes.len() + 1 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        std::ptr::write_unaligned(buf.add(bytes.len()), 0u8);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetErrorStringW(
    error_val: UINT,
    buf: *mut u16,
    buf_size: DWORD,
) -> DWORD {
    if buf.is_null() || buf_size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(msg) = ras_error_message(error_val) else {
        return ERROR_INVALID_PARAMETER;
    };
    let units: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    if (buf_size as usize) < units.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    for (idx, u) in units.iter().enumerate() {
        unsafe { std::ptr::write_unaligned(buf.add(idx), *u) };
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasGetErrorStringWow(
    error_val: UINT,
    buf: *mut u8,
    buf_size: DWORD,
) -> DWORD {
    unsafe { RasGetErrorStringA(error_val, buf, buf_size) }
}

pub unsafe extern "win64" fn RasCreatePhonebookEntryA(
    _hwnd: HWND,
    _phonebook: *const u8,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasCreatePhonebookEntryW(
    _hwnd: HWND,
    _phonebook: *const u16,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasEditPhonebookEntryA(
    _hwnd: HWND,
    _phonebook: *const u8,
    _entry: *const u8,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasEditPhonebookEntryW(
    _hwnd: HWND,
    _phonebook: *const u16,
    _entry: *const u16,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasGetConnectResponse(_conn: HANDLE, _buf: *mut u8) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasGetCountryInfoA(
    _country_info: *mut c_void,
    lpcb: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasGetCountryInfoW(
    country_info: *mut c_void,
    lpcb: *mut DWORD,
) -> DWORD {
    unsafe { RasGetCountryInfoA(country_info, lpcb) }
}

pub unsafe extern "win64" fn RasGetHport(_hrasconn: HANDLE) -> HANDLE {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn RasSetOldPassword(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> DWORD {
    ERROR_UNKNOWN
}

// ---------------------------------------------------------------------------
// Legacy Windows 9x / ordinal 500..569 RNA/Suprv exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RnaEngineRequest(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn DialEngineRequest(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvRequest(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn DialInMessage(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaEnumConnEntries(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetConnEntry(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaFreeConnEntry(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaSaveConnEntry(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaDeleteConnEntry(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaRenameConnEntry(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaValidateEntryName(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaEnumDevices(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetDeviceInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetDefaultDevConfig(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaBuildDevConfig(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaDevConfigDlg(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaFreeDevConfig(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaActivateEngine(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaDeactivateEngine(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvEnumAccessInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvGetAccessInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvSetAccessInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvGetAdminConfig(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvInitialize(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn SuprvDeInitialize(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaUIDial(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaImplicitDial(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasDial16(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaSMMInfoDialog(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaEnumerateMacNames(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaEnumCountryInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetAreaCodeList(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaFindDriver(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaInstallDriver(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetDialSettings(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaSetDialSettings(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetIPInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaSetIPInfo(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaCloseMac(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaComplete(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetDevicePort(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaGetUserProfile(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaOpenMac(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaSessInitialize(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaStartCallback(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaTerminate(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaUICallbackDialog(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RnaUIUsernamePassword(_a: usize, _b: usize, _c: usize, _d: usize) -> DWORD { ERROR_NOT_SUPPORTED }

// Keep `ERROR_INVALID_NAME` referenced so constants stay clean.
#[allow(dead_code)]
const _RAS_INVALID_NAME_REF: DWORD = ERROR_INVALID_NAME;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ras_enum_devices_and_connections() {
        let mut cb: DWORD = 0;
        let mut count: DWORD = 99;
        assert_eq!(
            unsafe { RasEnumConnectionsA(std::ptr::null_mut(), &mut cb, &mut count) },
            ERROR_SUCCESS
        );
        assert_eq!(cb, 0);
        assert_eq!(count, 0);

        let mut dev_cb: DWORD = 0;
        let mut dev_count: DWORD = 0;
        assert_eq!(
            unsafe { RasEnumDevicesW(std::ptr::null_mut(), &mut dev_cb, &mut dev_count) },
            ERROR_BUFFER_TOO_SMALL
        );
        assert_eq!(dev_count, 1);
        assert_eq!(dev_cb, std::mem::size_of::<RasDevInfoW>() as DWORD);

        let mut dev = RasDevInfoW {
            dw_size: dev_cb,
            sz_device_type: [0; RAS_MAX_DEVICE_TYPE + 1],
            sz_device_name: [0; RAS_MAX_DEVICE_NAME + 1],
        };
        assert_eq!(
            unsafe {
                RasEnumDevicesW(
                    &mut dev as *mut _ as *mut c_void,
                    &mut dev_cb,
                    &mut dev_count,
                )
            },
            ERROR_SUCCESS
        );
        assert_eq!(read_fixed_wide(&dev.sz_device_type), "vpn");
    }

    #[test]
    fn ras_phonebook_crud_and_error_strings() {
        let pbk: Vec<u16> = "test_ras.pbk\0".encode_utf16().collect();
        let entry: Vec<u16> = "OfficeVPN\0".encode_utf16().collect();
        let renamed: Vec<u16> = "CorpVPN\0".encode_utf16().collect();
        assert_eq!(
            unsafe { RasValidateEntryNameW(pbk.as_ptr(), entry.as_ptr()) },
            ERROR_SUCCESS
        );

        let blob = [1u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            unsafe {
                RasSetEntryPropertiesW(
                    pbk.as_ptr(),
                    entry.as_ptr(),
                    blob.as_ptr(),
                    blob.len() as DWORD,
                    std::ptr::null(),
                    0,
                )
            },
            ERROR_SUCCESS
        );

        let mut out_blob = [0u8; 8];
        let mut out_sz: DWORD = 8;
        assert_eq!(
            unsafe {
                RasGetEntryPropertiesW(
                    pbk.as_ptr(),
                    entry.as_ptr(),
                    out_blob.as_mut_ptr(),
                    &mut out_sz,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            ERROR_SUCCESS
        );
        assert_eq!(out_blob, blob);

        assert_eq!(
            unsafe { RasRenameEntryW(pbk.as_ptr(), entry.as_ptr(), renamed.as_ptr()) },
            ERROR_SUCCESS
        );

        let mut err_buf = [0u16; 128];
        assert_eq!(
            unsafe { RasGetErrorStringW(ERROR_CANNOT_FIND_PHONEBOOK_ENTRY, err_buf.as_mut_ptr(), 128) },
            ERROR_SUCCESS
        );
        assert!(read_fixed_wide(&err_buf).contains("phone book entry"));

        assert_eq!(
            unsafe { RasDeleteEntryW(pbk.as_ptr(), renamed.as_ptr()) },
            ERROR_SUCCESS
        );
        assert_eq!(
            unsafe { RasDeleteEntryW(pbk.as_ptr(), renamed.as_ptr()) },
            ERROR_CANNOT_FIND_PHONEBOOK_ENTRY
        );
    }

    #[test]
    fn ras_autodial_and_params_roundtrip() {
        let mut enabled: BOOL = TRUE;
        assert_eq!(unsafe { RasSetAutodialEnableW(42, TRUE) }, ERROR_SUCCESS);
        assert_eq!(unsafe { RasGetAutodialEnableW(42, &mut enabled) }, ERROR_SUCCESS);
        assert_eq!(enabled, TRUE);

        let val: DWORD = 0x1234;
        assert_eq!(
            unsafe { RasSetAutodialParamW(1, &val as *const DWORD as *const u8, 4) },
            ERROR_SUCCESS
        );
        let mut out: DWORD = 0;
        let mut cb: DWORD = 4;
        assert_eq!(
            unsafe { RasGetAutodialParamW(1, &mut out as *mut DWORD as *mut u8, &mut cb) },
            ERROR_SUCCESS
        );
        assert_eq!(out, 0x1234);

        // Verify RasEnumEntriesW honors Win2k+ V2 (1048 B) vs V1 (520 B) dwSize and rejects bad dwSize.
        let pbk: Vec<u16> = "enum_v2_test.pbk\0".encode_utf16().collect();
        let entry: Vec<u16> = "V2Entry\0".encode_utf16().collect();
        assert_eq!(
            unsafe { RasSetEntryPropertiesW(pbk.as_ptr(), entry.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0) },
            ERROR_SUCCESS
        );
        let mut need_cb: DWORD = 0;
        let mut cnt: DWORD = 0;
        assert_eq!(
            unsafe { RasEnumEntriesW(std::ptr::null(), pbk.as_ptr(), std::ptr::null_mut(), &mut need_cb, &mut cnt) },
            ERROR_BUFFER_TOO_SMALL
        );
        assert_eq!(cnt, 1);
        assert_eq!(need_cb, std::mem::size_of::<RasEntryNameV2W>() as DWORD);

        let mut v2_rec = RasEntryNameV2W {
            dw_size: std::mem::size_of::<RasEntryNameV2W>() as DWORD,
            sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
            dw_flags: 0,
            sz_phonebook_path: [0; MAX_PATH + 1],
        };
        assert_eq!(
            unsafe {
                RasEnumEntriesW(
                    std::ptr::null(),
                    pbk.as_ptr(),
                    &mut v2_rec as *mut _ as *mut c_void,
                    &mut need_cb,
                    &mut cnt,
                )
            },
            ERROR_SUCCESS
        );
        assert_eq!(read_fixed_wide(&v2_rec.sz_entry_name), "V2Entry");

        // Verify RasSetEntryDialParamsW / RasGetEntryDialParamsW validate dwSize cleanly on V1 (2096 B).
        let mut dp = RasDialParamsV1W {
            dw_size: 16,
            sz_entry_name: [0; RAS_MAX_ENTRY_NAME + 1],
            sz_phone_number: [0; RAS_MAX_PHONE_NUMBER + 1],
            sz_callback_number: [0; RAS_MAX_PHONE_NUMBER + 1],
            sz_user_name: [0; UNLEN + 1],
            sz_password: [0; PWLEN + 1],
            sz_domain: [0; DNLEN + 1],
        };
        assert_eq!(
            unsafe { RasSetEntryDialParamsW(pbk.as_ptr(), &dp as *const _ as *const c_void, FALSE) },
            ERROR_INVALID_SIZE
        );
        dp.dw_size = RAS_DIAL_PARAMS_W_V1;
        write_fixed_wide(&mut dp.sz_entry_name, "V2Entry");
        write_fixed_wide(&mut dp.sz_user_name, "alice");
        assert_eq!(
            unsafe { RasSetEntryDialParamsW(pbk.as_ptr(), &dp as *const _ as *const c_void, FALSE) },
            ERROR_SUCCESS
        );
        let mut got_pw: BOOL = TRUE;
        write_fixed_wide(&mut dp.sz_user_name, "");
        assert_eq!(
            unsafe { RasGetEntryDialParamsW(pbk.as_ptr(), &mut dp as *mut _ as *mut c_void, &mut got_pw) },
            ERROR_SUCCESS
        );
        assert_eq!(read_fixed_wide(&dp.sz_user_name), "alice");
        assert_eq!(unsafe { RasDeleteEntryW(pbk.as_ptr(), entry.as_ptr()) }, ERROR_SUCCESS);
    }
}
