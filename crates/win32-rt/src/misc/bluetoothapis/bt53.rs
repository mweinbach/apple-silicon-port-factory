//! Pure local Bluetooth record, formatting, policy, and authentication registration
//! helpers for `bluetoothapis.dll`.
//!
//! Covers verified Win64 contracts corroborated by Windows SDK/Wine Bluetooth headers
//! and static Win64 ABI analysis of Microsoft `bluetoothapis.dll`:
//! - Address formatting: `BluetoothAddressToString`
//! - SDP byte-order, navigation, and HCI status helpers: `BthpTranspose16Bits`,
//!   `BthpTranspose32Bits`, `BthpTransposeAndExtendBytes`, `BthpInnerRecord`,
//!   `BthpNextRecord`, `BthpMapStatusToErr`
//! - SDP service record cursors: `BluetoothFind{First,Next}*` / `Close` for
//!   `BrowseGroup`, `ClassId`, `ProfileDescriptor`, `ProtocolDescriptorStack`,
//!   and `ProtocolEntry`
//! - Guest-local registry/CoD policy and auth listener registration:
//!   `BthpCheckForUnsupportedGuid`, `ShouldForceAuthentication`,
//!   `BthpRegisterForAuthentication`
//!
//! Hardware/radio/driver/PnP/GATT I/O exports remain omitted (no radio mutation or
//! simulated Bluetooth hardware).

use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::threadpool::valid_callback;

const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: DWORD = 0x0002_0019;
const REG_DWORD: DWORD = 4;

const STRSAFE_MAX_CCH: DWORD = 0x7FFF_FFFF;
const BTH_ADDR_STR_CCH: DWORD = 18; // "xx:xx:xx:xx:xx:xx\0"

const BLUETOOTH_SERVICE_INFO_SIZE: DWORD = 0x5C8;
const BLUETOOTH_PROFILE_DESCRIPTOR_SIZE: DWORD = 0x1C;
const BLUETOOTH_PROTOCOL_ENTRY_SIZE: DWORD = 0x20;

const BTH_SVC_VALID_CLASS_ID_LIST: DWORD = 0x0000_0002;
const BTH_SVC_VALID_PROTOCOL_LIST: DWORD = 0x0000_0010;
const BTH_SVC_VALID_BROWSE_GROUP_LIST: DWORD = 0x0000_0020;
const BTH_SVC_VALID_PROFILE_DESC_LIST: DWORD = 0x0000_0200;

const SDP_HEADER_TYPE_MASK: u8 = 0xF8;
const SDP_HEADER_UUID: u8 = (SDP_TYPE_UUID as u8) << 3; // 0x18
const SDP_HEADER_SEQUENCE: u8 = (SDP_TYPE_SEQUENCE as u8) << 3; // 0x30
const SDP_HEADER_ALTERNATIVE: u8 = (SDP_TYPE_ALTERNATIVE as u8) << 3; // 0x38

/// Bluetooth Base UUID (`00000000-0000-1000-8000-00805F9B34FB`) in Windows `GUID` layout.
const BLUETOOTH_BASE_UUID: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34,
    0xFB,
];

/// Win64 ABI layout of `BLUETOOTH_PROFILE_DESCRIPTOR` (28 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothProfileDescriptor {
    pub dw_size: DWORD,
    pub guid_profile: [u8; 16],
    pub dw_major_version: DWORD,
    pub dw_minor_version: DWORD,
}

/// Win64 ABI layout of `BLUETOOTH_PROTOCOL_ENTRY` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BluetoothProtocolEntry {
    pub dw_size: DWORD,
    pub guid_protocol: [u8; 16],
    pub cb_params: DWORD,
    pub p_params: *const u8,
}

/// Win64 ABI layout of the 24-byte registration descriptor accepted by
/// `BthpRegisterForAuthentication`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BthpAuthRegParams {
    pub dw_size: DWORD,
    pub is_legacy: DWORD,
    pub auth_method_mask: DWORD,
    pub flags: DWORD,
    pub io_capability: DWORD,
    pub auth_requirements: DWORD,
}

// ---------------------------------------------------------------------------
// Checked guest memory helpers
// ---------------------------------------------------------------------------

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && len != 0 && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && len != 0 && inaccessible(ptr as usize, len, true).is_none()
}

fn wide_z(s: &str) -> Vec<WCHAR> {
    let mut out: Vec<WCHAR> = s.encode_utf16().collect();
    out.push(0);
    out
}

// ---------------------------------------------------------------------------
// Opaque SDP cursor handle table
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum SdpCursorKind {
    BrowseGroup,
    ClassId,
    ProfileDescriptor,
    ProtocolStack,
    ProtocolEntry,
}

struct SdpCursor {
    kind: SdpCursorKind,
    cur: Option<usize>,
    end: usize,
    /// Owned `HBLUETOOTH_PROTOCOL_DESCRIPTOR_STACK` handle for `ProtocolStack` cursors.
    stack_handle: Option<usize>,
}

#[derive(Clone, Copy)]
struct ProtocolStackRef {
    ptr: usize,
    end: usize,
}

struct SdpCursorRegistry {
    cursors: HashMap<usize, SdpCursor>,
    stacks: HashMap<usize, ProtocolStackRef>,
}

static SDP_CURSORS: OnceLock<Mutex<SdpCursorRegistry>> = OnceLock::new();
static NEXT_SDP_HANDLE: AtomicUsize = AtomicUsize::new(0x000B_8001);

fn sdp_registry() -> &'static Mutex<SdpCursorRegistry> {
    SDP_CURSORS.get_or_init(|| {
        Mutex::new(SdpCursorRegistry {
            cursors: HashMap::new(),
            stacks: HashMap::new(),
        })
    })
}

fn alloc_sdp_handle() -> Option<usize> {
    let h = NEXT_SDP_HANDLE.fetch_add(1, Ordering::Relaxed);
    if h == 0 {
        None
    } else {
        Some(h)
    }
}

fn close_sdp_cursor(handle: HANDLE, expected: SdpCursorKind) -> BOOL {
    if handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let key = handle as usize;
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    let matches_kind = reg.cursors.get(&key).is_some_and(|c| c.kind == expected);
    if !matches_kind {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if let Some(removed) = reg.cursors.remove(&key) {
        if let Some(stack_key) = removed.stack_handle {
            reg.stacks.remove(&stack_key);
        }
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Internal SDP record parsing helpers (unaligned, checked, bounded)
// ---------------------------------------------------------------------------

/// Parses one SDP element header at `record` within `[record, end)`.
/// Returns `(header_len, payload_len, is_nil)` after validating bounds and readability.
unsafe fn sdp_parse_bounds(record: *const u8, end: *const u8) -> Option<(usize, usize, bool)> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start {
        return None;
    }
    let avail = limit - start;
    if !readable(record, 1) {
        return None;
    }
    let hdr = ptr::read_unaligned(record);
    let size_desc = hdr & 0x07;
    if size_desc == 0 && (hdr & SDP_HEADER_TYPE_MASK) == 0 {
        return Some((1, 0, true));
    }
    let (header_len, payload_len) = match size_desc {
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
    let total = header_len.checked_add(payload_len)?;
    if total > avail || !readable(record, total) {
        return None;
    }
    Some((header_len, payload_len, false))
}

unsafe fn inner_record_checked(record: *const u8, end: *const u8) -> Option<(usize, usize)> {
    let (header_len, payload_len, is_nil) = sdp_parse_bounds(record, end)?;
    if is_nil || u32::try_from(payload_len).is_err() {
        return None;
    }
    let inner_ptr = (record as usize).checked_add(header_len)?;
    let inner_end = inner_ptr.checked_add(payload_len)?;
    if inner_end > end as usize {
        return None;
    }
    Some((inner_ptr, payload_len))
}

unsafe fn next_record_checked(record: *const u8, end: *const u8) -> Option<usize> {
    let (header_len, payload_len, _is_nil) = sdp_parse_bounds(record, end)?;
    let total = header_len.checked_add(payload_len)?;
    let next = (record as usize).checked_add(total)?;
    if next > end as usize {
        return None;
    }
    Some(next)
}

unsafe fn transpose_and_extend_checked(record: *const u8, end: *const u8) -> Option<u32> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start || !readable(record, 1) {
        return None;
    }
    let avail = limit - start;
    let size_desc = ptr::read_unaligned(record) & 0x07;
    match size_desc {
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
            Some(
                u16::from_be_bytes([
                    ptr::read_unaligned(record.add(1)),
                    ptr::read_unaligned(record.add(2)),
                ]) as u32,
            )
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

/// Decodes an SDP UUID element (`size_desc` 0..=4) into a 16-byte Windows `GUID`.
/// Matches `bluetoothapis.dll` UUID expansion over `BLUETOOTH_BASE_UUID` for 16/32-bit
/// UUIDs and network-to-Windows byte order for 128-bit UUIDs.
unsafe fn decode_sdp_uuid_checked(record: *const u8, end: *const u8) -> Option<[u8; 16]> {
    if record.is_null() {
        return None;
    }
    let start = record as usize;
    let limit = end as usize;
    if limit <= start || !readable(record, 1) {
        return None;
    }
    let size_desc = ptr::read_unaligned(record) & 0x07;
    let len: usize = match size_desc {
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
            guid = BLUETOOTH_BASE_UUID;
            guid[0..4].copy_from_slice(&short.to_le_bytes());
        }
        4 => {
            let val = u32::from_be_bytes([
                ptr::read_unaligned(payload),
                ptr::read_unaligned(payload.add(1)),
                ptr::read_unaligned(payload.add(2)),
                ptr::read_unaligned(payload.add(3)),
            ]);
            guid = BLUETOOTH_BASE_UUID;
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
        // Lengths 1 and 8 yield a zeroed GUID in the reference decoder.
        _ => {}
    }
    Some(guid)
}

/// Reads the common header and requested field pointer from a `BLUETOOTH_SERVICE_INFO`
/// buffer (size `0x5C8`) and verifies that the field pointer lies inside `[pRawRecord, raw_end)`.
unsafe fn service_info_field(
    service_info: *const u8,
    valid_mask: DWORD,
    field_offset: usize,
) -> Option<(*const u8, *const u8)> {
    let raw_record = ptr::read_unaligned(service_info.add(0x08) as *const usize);
    let cb_raw_record = ptr::read_unaligned(service_info.add(0x10) as *const DWORD) as usize;
    let valid_fields = ptr::read_unaligned(service_info.add(0x14) as *const DWORD);
    if (valid_fields & valid_mask) == 0 || raw_record == 0 || cb_raw_record == 0 {
        return None;
    }
    let raw_end = raw_record.checked_add(cb_raw_record)?;
    let field_ptr = ptr::read_unaligned(service_info.add(field_offset) as *const usize);
    if field_ptr == 0 || field_ptr < raw_record || field_ptr >= raw_end {
        return None;
    }
    let p = field_ptr as *const u8;
    if !readable(p, 1) {
        return None;
    }
    Some((p, raw_end as *const u8))
}

// ---------------------------------------------------------------------------
// Address formatting & byte-order / HCI status / SDP record primitives
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BluetoothAddressToString(
    address: *const u8,
    out_buf: *mut WCHAR,
    cch_buf: DWORD,
) -> DWORD {
    if cch_buf == 0 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if cch_buf < BTH_ADDR_STR_CCH {
        if !writable(out_buf as *mut u8, cch_buf as usize) {
            return ERROR_INVALID_PARAMETER;
        }
        let dst = out_buf as *mut u8;
        for i in 0..cch_buf as usize {
            ptr::write_unaligned(dst.add(i), 0);
        }
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if cch_buf > STRSAFE_MAX_CCH {
        return E_INVALIDARG as DWORD;
    }
    if !readable(address, 6) || !writable(out_buf as *mut u8, (BTH_ADDR_STR_CCH as usize) * 2) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut b = [0u8; 6];
    for (i, slot) in b.iter_mut().enumerate() {
        *slot = ptr::read_unaligned(address.add(i));
    }
    let formatted = format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\0",
        b[5], b[4], b[3], b[2], b[1], b[0]
    );
    for (i, ch) in formatted.encode_utf16().enumerate() {
        ptr::write_unaligned(out_buf.add(i), ch);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn BthpTranspose16Bits(value: u16) -> u16 {
    value.swap_bytes()
}

pub unsafe extern "win64" fn BthpTranspose32Bits(value: u32) -> u32 {
    value.swap_bytes()
}

pub unsafe extern "win64" fn BthpTransposeAndExtendBytes(
    record: *const u8,
    end: *const u8,
    out: *mut u32,
) -> BOOL {
    if !writable(out as *mut u8, std::mem::size_of::<u32>()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match transpose_and_extend_checked(record, end) {
        Some(val) => {
            ptr::write_unaligned(out, val);
            TRUE
        }
        None => {
            ptr::write_unaligned(out, 0);
            set_last_error(ERROR_INVALID_DATA);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BthpInnerRecord(
    record: *const u8,
    end: *const u8,
    inner_size: *mut DWORD,
) -> *const u8 {
    if !writable(inner_size as *mut u8, std::mem::size_of::<DWORD>()) {
        return ptr::null();
    }
    ptr::write_unaligned(inner_size, 0);
    match inner_record_checked(record, end) {
        Some((inner_ptr, len)) => {
            ptr::write_unaligned(inner_size, len as DWORD);
            inner_ptr as *const u8
        }
        None => ptr::null(),
    }
}

pub unsafe extern "win64" fn BthpNextRecord(record: *const u8, end: *const u8) -> *const u8 {
    match next_record_checked(record, end) {
        Some(next_ptr) => next_ptr as *const u8,
        None => ptr::null(),
    }
}

pub unsafe extern "win64" fn BthpMapStatusToErr(hci_status: u8) -> DWORD {
    match hci_status {
        0x00 => ERROR_SUCCESS, // BTH_ERROR_SUCCESS
        0x02 => 1167,          // ERROR_DEVICE_NOT_CONNECTED
        0x03 => 31,            // ERROR_GEN_FAILURE
        0x04 | 0x08 | 0x0D | 0x10 | 0x14 | 0x17 | 0x22 => 258, // WAIT_TIMEOUT
        0x05 | 0x06 | 0x0C | 0x0E | 0x0F | 0x13 => 1244,       // ERROR_NOT_AUTHENTICATED
        0x07 => 8,             // ERROR_NOT_ENOUGH_MEMORY
        0x09 => 71,            // ERROR_REQ_NOT_ACCEP
        0x15 => 1256,          // ERROR_REMOTE_NOT_LISTENING
        0x16 => 240,           // ERROR_VC_DISCONNECTED
        0x18 => 5,             // ERROR_ACCESS_DENIED
        0x1F => 21,            // ERROR_NOT_READY
        _ => 31,               // ERROR_GEN_FAILURE
    }
}

// ---------------------------------------------------------------------------
// SDP Service Record Cursors (BrowseGroup, ClassId, ProfileDescriptor,
// ProtocolDescriptorStack, ProtocolEntry)
// ---------------------------------------------------------------------------

unsafe fn step_browse_group(cursor: &mut SdpCursor, out_guid: *mut [u8; 16]) -> Result<(), DWORD> {
    let Some(cur) = cursor.cur else {
        return Err(ERROR_NO_MORE_ITEMS);
    };
    if cur >= cursor.end {
        return Err(ERROR_INVALID_DATA);
    }
    let cur_ptr = cur as *const u8;
    if !readable(cur_ptr, 1) {
        return Err(ERROR_INVALID_DATA);
    }
    if (ptr::read_unaligned(cur_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_UUID {
        return Err(ERROR_INVALID_DATA);
    }
    let end_ptr = cursor.end as *const u8;
    let Some(guid) = decode_sdp_uuid_checked(cur_ptr, end_ptr) else {
        return Err(ERROR_INVALID_DATA);
    };
    ptr::write_unaligned(out_guid, guid);
    cursor.cur = next_record_checked(cur_ptr, end_ptr);
    Ok(())
}

pub unsafe extern "win64" fn BluetoothFindFirstBrowseGroup(
    service_info: *const c_void,
    out_guid: *mut [u8; 16],
) -> HANDLE {
    let svc = service_info as *const u8;
    if !readable(svc, BLUETOOTH_SERVICE_INFO_SIZE as usize) || !writable(out_guid as *mut u8, 16) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if ptr::read_unaligned(svc as *const DWORD) != BLUETOOTH_SERVICE_INFO_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    set_last_error(ERROR_INVALID_DATA);
    let Some((browse_ptr, raw_end)) =
        service_info_field(svc, BTH_SVC_VALID_BROWSE_GROUP_LIST, 0x50)
    else {
        return ptr::null_mut();
    };
    if (ptr::read_unaligned(browse_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE {
        return ptr::null_mut();
    }
    let Some((inner_ptr, inner_len)) = inner_record_checked(browse_ptr, raw_end) else {
        set_last_error(ERROR_NOT_FOUND);
        return ptr::null_mut();
    };
    let mut cursor = SdpCursor {
        kind: SdpCursorKind::BrowseGroup,
        cur: Some(inner_ptr),
        end: inner_ptr + inner_len,
        stack_handle: None,
    };
    if let Err(err) = step_browse_group(&mut cursor, out_guid) {
        set_last_error(err);
        return ptr::null_mut();
    }
    let Some(handle) = alloc_sdp_handle() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    };
    sdp_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursors
        .insert(handle, cursor);
    set_last_error(ERROR_SUCCESS);
    handle as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextBrowseGroup(
    find_handle: HANDLE,
    out_guid: *mut [u8; 16],
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(out_guid as *mut u8, 16) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cursor) = reg
        .cursors
        .get_mut(&(find_handle as usize))
        .filter(|c| c.kind == SdpCursorKind::BrowseGroup)
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match step_browse_group(cursor, out_guid) {
        Ok(()) => TRUE,
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BluetoothFindBrowseGroupClose(find_handle: HANDLE) -> BOOL {
    close_sdp_cursor(find_handle, SdpCursorKind::BrowseGroup)
}

unsafe fn step_class_id(cursor: &mut SdpCursor, out_guid: *mut [u8; 16]) -> Result<(), Option<DWORD>> {
    let Some(cur) = cursor.cur else {
        return Err(Some(ERROR_NO_MORE_ITEMS));
    };
    if cur >= cursor.end {
        return Err(Some(ERROR_NO_MORE_ITEMS));
    }
    let cur_ptr = cur as *const u8;
    let end_ptr = cursor.end as *const u8;
    let Some(guid) = decode_sdp_uuid_checked(cur_ptr, end_ptr) else {
        return Err(None);
    };
    ptr::write_unaligned(out_guid, guid);
    cursor.cur = next_record_checked(cur_ptr, end_ptr);
    Ok(())
}

pub unsafe extern "win64" fn BluetoothFindFirstClassId(
    service_info: *const c_void,
    out_guid: *mut [u8; 16],
) -> HANDLE {
    let svc = service_info as *const u8;
    if !readable(svc, BLUETOOTH_SERVICE_INFO_SIZE as usize) || !writable(out_guid as *mut u8, 16) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if ptr::read_unaligned(svc as *const DWORD) != BLUETOOTH_SERVICE_INFO_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    set_last_error(ERROR_INVALID_DATA);
    let Some((class_ptr, raw_end)) = service_info_field(svc, BTH_SVC_VALID_CLASS_ID_LIST, 0x20)
    else {
        return ptr::null_mut();
    };
    if (ptr::read_unaligned(class_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE {
        return ptr::null_mut();
    }
    let Some((inner_ptr, inner_len)) = inner_record_checked(class_ptr, raw_end) else {
        set_last_error(ERROR_NOT_FOUND);
        return ptr::null_mut();
    };
    let mut cursor = SdpCursor {
        kind: SdpCursorKind::ClassId,
        cur: Some(inner_ptr),
        end: inner_ptr + inner_len,
        stack_handle: None,
    };
    if let Err(maybe_err) = step_class_id(&mut cursor, out_guid) {
        if let Some(err) = maybe_err {
            set_last_error(err);
        }
        return ptr::null_mut();
    }
    let Some(handle) = alloc_sdp_handle() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    };
    sdp_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursors
        .insert(handle, cursor);
    set_last_error(ERROR_SUCCESS);
    handle as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextClassId(
    find_handle: HANDLE,
    out_guid: *mut [u8; 16],
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(out_guid as *mut u8, 16) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cursor) = reg
        .cursors
        .get_mut(&(find_handle as usize))
        .filter(|c| c.kind == SdpCursorKind::ClassId)
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match step_class_id(cursor, out_guid) {
        Ok(()) => TRUE,
        Err(maybe_err) => {
            if let Some(err) = maybe_err {
                set_last_error(err);
            }
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BluetoothFindClassIdClose(find_handle: HANDLE) -> BOOL {
    close_sdp_cursor(find_handle, SdpCursorKind::ClassId)
}

unsafe fn step_profile_descriptor(
    cursor: &mut SdpCursor,
    out_desc: *mut BluetoothProfileDescriptor,
) -> Result<(), DWORD> {
    let Some(cur) = cursor.cur else {
        return Err(ERROR_NO_MORE_ITEMS);
    };
    set_last_error(ERROR_INVALID_DATA);
    if cur >= cursor.end {
        return Err(ERROR_INVALID_DATA);
    }
    let cur_ptr = cur as *const u8;
    let end_ptr = cursor.end as *const u8;
    let Some((entry_inner, entry_len)) = inner_record_checked(cur_ptr, end_ptr) else {
        return Err(ERROR_INVALID_DATA);
    };
    let entry_end = (entry_inner + entry_len) as *const u8;
    let entry_ptr = entry_inner as *const u8;
    let Some(ver_ptr_addr) = next_record_checked(entry_ptr, entry_end) else {
        return Err(ERROR_INVALID_DATA);
    };
    let Some(guid) = decode_sdp_uuid_checked(entry_ptr, entry_end) else {
        return Err(ERROR_INVALID_DATA);
    };
    let Some(version) = transpose_and_extend_checked(ver_ptr_addr as *const u8, entry_end) else {
        return Err(ERROR_INVALID_DATA);
    };
    let out = out_desc as *mut u8;
    ptr::write_unaligned(out.add(0x04) as *mut [u8; 16], guid);
    ptr::write_unaligned(out.add(0x14) as *mut DWORD, (version >> 8) & 0xFF);
    ptr::write_unaligned(out.add(0x18) as *mut DWORD, version & 0xFF);
    cursor.cur = next_record_checked(cur_ptr, end_ptr);
    Ok(())
}

pub unsafe extern "win64" fn BluetoothFindFirstProfileDescriptor(
    service_info: *const c_void,
    out_desc: *mut BluetoothProfileDescriptor,
) -> HANDLE {
    if service_info.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return ptr::null_mut();
    }
    let svc = service_info as *const u8;
    if !writable(out_desc as *mut u8, BLUETOOTH_PROFILE_DESCRIPTOR_SIZE as usize)
        || !readable(svc, BLUETOOTH_SERVICE_INFO_SIZE as usize)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if ptr::read_unaligned(out_desc as *const DWORD) != BLUETOOTH_PROFILE_DESCRIPTOR_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    set_last_error(ERROR_INVALID_DATA);
    let Some((prof_ptr, raw_end)) =
        service_info_field(svc, BTH_SVC_VALID_PROFILE_DESC_LIST, 0x78)
    else {
        return ptr::null_mut();
    };
    if (ptr::read_unaligned(prof_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE {
        return ptr::null_mut();
    }
    let Some((inner_ptr, inner_len)) = inner_record_checked(prof_ptr, raw_end) else {
        return ptr::null_mut();
    };
    let inner_end = inner_ptr + inner_len;
    // Pre-validate that every child entry in the profile list is a well-formed sequence.
    let mut scan = inner_ptr;
    while scan < inner_end {
        let p = scan as *const u8;
        if !readable(p, 1) || (ptr::read_unaligned(p) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE
        {
            return ptr::null_mut();
        }
        let Some(next) = next_record_checked(p, inner_end as *const u8) else {
            return ptr::null_mut();
        };
        if next <= scan {
            return ptr::null_mut();
        }
        scan = next;
    }
    let mut cursor = SdpCursor {
        kind: SdpCursorKind::ProfileDescriptor,
        cur: Some(inner_ptr),
        end: inner_end,
        stack_handle: None,
    };
    if let Err(err) = step_profile_descriptor(&mut cursor, out_desc) {
        set_last_error(err);
        return ptr::null_mut();
    }
    let Some(handle) = alloc_sdp_handle() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    };
    sdp_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursors
        .insert(handle, cursor);
    handle as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextProfileDescriptor(
    find_handle: HANDLE,
    out_desc: *mut BluetoothProfileDescriptor,
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(out_desc as *mut u8, BLUETOOTH_PROFILE_DESCRIPTOR_SIZE as usize) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if ptr::read_unaligned(out_desc as *const DWORD) != BLUETOOTH_PROFILE_DESCRIPTOR_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return FALSE;
    }
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cursor) = reg
        .cursors
        .get_mut(&(find_handle as usize))
        .filter(|c| c.kind == SdpCursorKind::ProfileDescriptor)
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match step_profile_descriptor(cursor, out_desc) {
        Ok(()) => TRUE,
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BluetoothFindProfileDescriptorClose(find_handle: HANDLE) -> BOOL {
    close_sdp_cursor(find_handle, SdpCursorKind::ProfileDescriptor)
}

unsafe fn step_protocol_stack(
    reg: &mut SdpCursorRegistry,
    find_key: usize,
    out_stack: *mut HANDLE,
) -> Result<(), DWORD> {
    let Some(cursor) = reg
        .cursors
        .get_mut(&find_key)
        .filter(|c| c.kind == SdpCursorKind::ProtocolStack)
    else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let Some(cur) = cursor.cur else {
        return Err(ERROR_NO_MORE_ITEMS);
    };
    if cur >= cursor.end {
        return Err(ERROR_NO_MORE_ITEMS);
    }
    let end = cursor.end;
    let stack_key = match cursor.stack_handle {
        Some(existing) => existing,
        None => {
            let Some(new_key) = alloc_sdp_handle() else {
                return Err(ERROR_OUTOFMEMORY);
            };
            cursor.stack_handle = Some(new_key);
            new_key
        }
    };
    let next = next_record_checked(cur as *const u8, end as *const u8);
    cursor.cur = next;
    reg.stacks.insert(stack_key, ProtocolStackRef { ptr: cur, end });
    ptr::write_unaligned(out_stack, stack_key as HANDLE);
    Ok(())
}

pub unsafe extern "win64" fn BluetoothFindFirstProtocolDescriptorStack(
    service_info: *const c_void,
    out_stack: *mut HANDLE,
) -> HANDLE {
    let svc = service_info as *const u8;
    if !readable(svc, BLUETOOTH_SERVICE_INFO_SIZE as usize)
        || !writable(out_stack as *mut u8, std::mem::size_of::<HANDLE>())
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if ptr::read_unaligned(svc as *const DWORD) != BLUETOOTH_SERVICE_INFO_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    set_last_error(ERROR_INVALID_DATA);
    let Some((proto_ptr, raw_end)) = service_info_field(svc, BTH_SVC_VALID_PROTOCOL_LIST, 0x40)
    else {
        return ptr::null_mut();
    };
    let hdr_type = ptr::read_unaligned(proto_ptr) & SDP_HEADER_TYPE_MASK;
    if hdr_type != SDP_HEADER_SEQUENCE && hdr_type != SDP_HEADER_ALTERNATIVE {
        return ptr::null_mut();
    }
    let Some((inner_ptr, inner_len)) = inner_record_checked(proto_ptr, raw_end) else {
        return ptr::null_mut();
    };
    let first_cur = if hdr_type == SDP_HEADER_SEQUENCE {
        proto_ptr as usize
    } else {
        inner_ptr
    };
    let Some(find_key) = alloc_sdp_handle() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    };
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.cursors.insert(
        find_key,
        SdpCursor {
            kind: SdpCursorKind::ProtocolStack,
            cur: Some(first_cur),
            end: inner_ptr + inner_len,
            stack_handle: None,
        },
    );
    if let Err(err) = step_protocol_stack(&mut reg, find_key, out_stack) {
        if let Some(removed) = reg.cursors.remove(&find_key) {
            if let Some(sk) = removed.stack_handle {
                reg.stacks.remove(&sk);
            }
        }
        set_last_error(err);
        return ptr::null_mut();
    }
    find_key as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextProtocolDescriptorStack(
    find_handle: HANDLE,
    out_stack: *mut HANDLE,
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(out_stack as *mut u8, std::mem::size_of::<HANDLE>()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    match step_protocol_stack(&mut reg, find_handle as usize, out_stack) {
        Ok(()) => TRUE,
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BluetoothFindProtocolDescriptorStackClose(
    find_handle: HANDLE,
) -> BOOL {
    close_sdp_cursor(find_handle, SdpCursorKind::ProtocolStack)
}

unsafe fn step_protocol_entry(
    cursor: &mut SdpCursor,
    out_entry: *mut BluetoothProtocolEntry,
) -> Result<(), DWORD> {
    let Some(cur) = cursor.cur else {
        return Err(ERROR_NO_MORE_ITEMS);
    };
    set_last_error(ERROR_INVALID_DATA);
    if cur >= cursor.end {
        return Err(ERROR_INVALID_DATA);
    }
    let cur_ptr = cur as *const u8;
    let end_ptr = cursor.end as *const u8;
    if !readable(cur_ptr, 1)
        || (ptr::read_unaligned(cur_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE
    {
        return Err(ERROR_INVALID_DATA);
    }
    let Some((entry_inner, entry_len)) = inner_record_checked(cur_ptr, end_ptr) else {
        return Err(ERROR_INVALID_DATA);
    };
    let entry_ptr = entry_inner as *const u8;
    let entry_end = (entry_inner + entry_len) as *const u8;
    if !readable(entry_ptr, 1)
        || (ptr::read_unaligned(entry_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_UUID
    {
        return Err(ERROR_INVALID_DATA);
    }
    let Some(guid) = decode_sdp_uuid_checked(entry_ptr, entry_end) else {
        return Err(ERROR_INVALID_DATA);
    };
    let (cb_params, p_params) = match next_record_checked(entry_ptr, entry_end) {
        Some(params_addr) => {
            let uuid_len = params_addr - entry_inner;
            if uuid_len > entry_len {
                return Err(ERROR_INVALID_DATA);
            }
            ((entry_len - uuid_len) as DWORD, params_addr as *const u8)
        }
        None => (0, ptr::null()),
    };
    let out = out_entry as *mut u8;
    ptr::write_unaligned(out.add(0x04) as *mut [u8; 16], guid);
    ptr::write_unaligned(out.add(0x14) as *mut DWORD, cb_params);
    ptr::write_unaligned(out.add(0x18) as *mut *const u8, p_params);
    cursor.cur = next_record_checked(cur_ptr, end_ptr);
    Ok(())
}

pub unsafe extern "win64" fn BluetoothFindFirstProtocolEntry(
    stack_handle: HANDLE,
    out_entry: *mut BluetoothProtocolEntry,
) -> HANDLE {
    if stack_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return ptr::null_mut();
    }
    if !writable(out_entry as *mut u8, BLUETOOTH_PROTOCOL_ENTRY_SIZE as usize) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if ptr::read_unaligned(out_entry as *const DWORD) != BLUETOOTH_PROTOCOL_ENTRY_SIZE {
        set_last_error(ERROR_REVISION_MISMATCH);
        return ptr::null_mut();
    }
    let stack = {
        let reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.stacks.get(&(stack_handle as usize)).copied()
    };
    let Some(stack) = stack else {
        set_last_error(ERROR_INVALID_HANDLE);
        return ptr::null_mut();
    };
    set_last_error(ERROR_INVALID_DATA);
    let stack_ptr = stack.ptr as *const u8;
    if !readable(stack_ptr, 1)
        || (ptr::read_unaligned(stack_ptr) & SDP_HEADER_TYPE_MASK) != SDP_HEADER_SEQUENCE
    {
        return ptr::null_mut();
    }
    let Some((inner_ptr, inner_len)) = inner_record_checked(stack_ptr, stack.end as *const u8)
    else {
        set_last_error(ERROR_NOT_FOUND);
        return ptr::null_mut();
    };
    let mut cursor = SdpCursor {
        kind: SdpCursorKind::ProtocolEntry,
        cur: Some(inner_ptr),
        end: inner_ptr + inner_len,
        stack_handle: None,
    };
    if let Err(err) = step_protocol_entry(&mut cursor, out_entry) {
        set_last_error(err);
        return ptr::null_mut();
    }
    let Some(handle) = alloc_sdp_handle() else {
        set_last_error(ERROR_OUTOFMEMORY);
        return ptr::null_mut();
    };
    sdp_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursors
        .insert(handle, cursor);
    set_last_error(ERROR_SUCCESS);
    handle as HANDLE
}

pub unsafe extern "win64" fn BluetoothFindNextProtocolEntry(
    find_handle: HANDLE,
    out_entry: *mut BluetoothProtocolEntry,
) -> BOOL {
    if find_handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !writable(out_entry as *mut u8, BLUETOOTH_PROTOCOL_ENTRY_SIZE as usize) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut reg = sdp_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cursor) = reg
        .cursors
        .get_mut(&(find_handle as usize))
        .filter(|c| c.kind == SdpCursorKind::ProtocolEntry)
    else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match step_protocol_entry(cursor, out_entry) {
        Ok(()) => TRUE,
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BluetoothFindProtocolEntryClose(find_handle: HANDLE) -> BOOL {
    close_sdp_cursor(find_handle, SdpCursorKind::ProtocolEntry)
}

// ---------------------------------------------------------------------------
// Guest-local registry/CoD policy & authentication listener registration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn BthpCheckForUnsupportedGuid(guid: *const u8) -> BOOL {
    if !readable(guid, 16) {
        return FALSE;
    }
    let mut raw = [0u8; 16];
    for (i, slot) in raw.iter_mut().enumerate() {
        *slot = ptr::read_unaligned(guid.add(i));
    }
    let subkey = wide_z("System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Unsupported");
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return FALSE;
    }
    let d1 = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let d2 = u16::from_le_bytes([raw[4], raw[5]]);
    let d3 = u16::from_le_bytes([raw[6], raw[7]]);
    let val_name = wide_z(&format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        d1, d2, d3, raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]
    ));
    let mut ty: DWORD = 0;
    let mut data = [0u8; 4];
    let mut cb: DWORD = 4;
    let status = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        data.as_mut_ptr(),
        &mut cb,
    );
    RegCloseKey(hkey);
    if status == ERROR_SUCCESS && ty == REG_DWORD {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn ShouldForceAuthentication(
    device_info: *const BluetoothDeviceInfo,
) -> BOOL {
    let base = device_info as *const u8;
    // Reads `ulClassofDevice` at offset +0x10 of BLUETOOTH_DEVICE_INFO.
    if !readable(base, 0x14) {
        return FALSE;
    }
    let cod = ptr::read_unaligned(base.add(0x10) as *const DWORD);
    let major = (cod >> 8) & 0x1F;
    let minor = (cod >> 2) & 0x3F;

    let mut disable: DWORD = 0;
    let subkey = wide_z("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters");
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == ERROR_SUCCESS {
        let val_name = wide_z("DisableForceAuthentication");
        let mut cb: DWORD = 4;
        let _ = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            (&mut disable as *mut DWORD).cast::<u8>(),
            &mut cb,
        );
        RegCloseKey(hkey);
    }

    // Major class 5 (Peripheral) with minor keyboard bit (0x10) forces auth unless disabled.
    if disable == 0 && major == 5 && (minor & 0x10) != 0 {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn BthpRegisterForAuthentication(
    address: *const u64,
    ph_reg_handle: *mut HANDLE,
    callback: *const c_void,
    callback_ex: *const c_void,
    callback_v2: *const c_void,
    param: *mut c_void,
    reg_params: *const BthpAuthRegParams,
) -> DWORD {
    if !writable(ph_reg_handle as *mut u8, std::mem::size_of::<HANDLE>())
        || !readable(reg_params as *const u8, std::mem::size_of::<BthpAuthRegParams>())
    {
        return ERROR_INVALID_PARAMETER;
    }
    if callback.is_null() && callback_ex.is_null() && callback_v2.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let params = ptr::read_unaligned(reg_params);
    if (params.flags & 0xC000) == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    // Validate every supplied callback pointer and ensure the active callback slot is executable.
    for cb in [callback, callback_ex, callback_v2] {
        if !cb.is_null() && !valid_callback(cb as usize) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let (selected_cb, is_ex) = if params.is_legacy != 0 {
        (callback, false)
    } else if !callback_v2.is_null() {
        (callback_v2, true)
    } else {
        (callback_ex, true)
    };
    if selected_cb.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (all_devices, addr) = if address.is_null() {
        (true, 0u64)
    } else {
        if !readable(address as *const u8, std::mem::size_of::<u64>()) {
            return ERROR_INVALID_PARAMETER;
        }
        (false, ptr::read_unaligned(address))
    };

    ptr::write_unaligned(ph_reg_handle, ptr::null_mut());
    let handle = NEXT_AUTH_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        return ERROR_OUTOFMEMORY;
    }
    let listener = AuthListener {
        all_devices,
        addr,
        callback: selected_cb as usize,
        user_data: param as usize,
        is_ex,
    };
    let mut table = auth_table().lock().unwrap_or_else(|e| e.into_inner());
    table.insert(handle, listener);
    ptr::write_unaligned(ph_reg_handle, handle as HANDLE);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::teb::last_error;

    const KEY_ALL_ACCESS: DWORD = 0x000F_003F;

    fn make_service_info(
        raw: &[u8],
        valid_fields: DWORD,
        class_off: Option<usize>,
        proto_off: Option<usize>,
        browse_off: Option<usize>,
        profile_off: Option<usize>,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; BLUETOOTH_SERVICE_INFO_SIZE as usize];
        let base = buf.as_mut_ptr();
        unsafe {
            ptr::write_unaligned(base as *mut DWORD, BLUETOOTH_SERVICE_INFO_SIZE);
            ptr::write_unaligned(base.add(0x08) as *mut usize, raw.as_ptr() as usize);
            ptr::write_unaligned(base.add(0x10) as *mut DWORD, raw.len() as DWORD);
            ptr::write_unaligned(base.add(0x14) as *mut DWORD, valid_fields);
            if let Some(off) = class_off {
                ptr::write_unaligned(
                    base.add(0x20) as *mut usize,
                    raw.as_ptr().add(off) as usize,
                );
            }
            if let Some(off) = proto_off {
                ptr::write_unaligned(
                    base.add(0x40) as *mut usize,
                    raw.as_ptr().add(off) as usize,
                );
            }
            if let Some(off) = browse_off {
                ptr::write_unaligned(
                    base.add(0x50) as *mut usize,
                    raw.as_ptr().add(off) as usize,
                );
            }
            if let Some(off) = profile_off {
                ptr::write_unaligned(
                    base.add(0x78) as *mut usize,
                    raw.as_ptr().add(off) as usize,
                );
            }
        }
        buf
    }

    fn base_uuid_with(short: u32) -> [u8; 16] {
        let mut g = BLUETOOTH_BASE_UUID;
        g[0..4].copy_from_slice(&short.to_le_bytes());
        g
    }

    #[test]
    fn address_to_string_transpose_and_status_map() {
        unsafe {
            // Unaligned address and unaligned output buffer with sentinels.
            let raw_addr = [0xAAu8, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, 0xBB];
            let mut out_raw = [0xA5u8; 44];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<WCHAR>();

            assert_eq!(
                BluetoothAddressToString(raw_addr.as_ptr().add(1), out_ptr, 18),
                ERROR_SUCCESS
            );
            assert_eq!(out_raw[0], 0xA5);
            assert_eq!(out_raw[37], 0xA5);
            let units = ptr::read_unaligned(out_ptr.cast::<[u16; 18]>());
            assert_eq!(String::from_utf16_lossy(&units[..17]), "01:02:03:04:05:06");
            assert_eq!(units[17], 0);

            // Short buffer zeroes cch bytes and returns ERROR_INSUFFICIENT_BUFFER.
            let mut short_raw = [0xCCu8; 24];
            assert_eq!(
                BluetoothAddressToString(
                    raw_addr.as_ptr().add(1),
                    short_raw.as_mut_ptr().add(1).cast::<WCHAR>(),
                    17
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(short_raw[0], 0xCC);
            assert!(short_raw[1..18].iter().all(|&b| b == 0));
            assert_eq!(short_raw[18], 0xCC);
            assert_eq!(
                BluetoothAddressToString(ptr::null(), ptr::null_mut(), 0),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                BluetoothAddressToString(ptr::null(), out_ptr, 18),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothAddressToString(raw_addr.as_ptr().add(1), out_ptr, 0x8000_0000),
                E_INVALIDARG as DWORD
            );

            // Byte-order helpers.
            assert_eq!(BthpTranspose16Bits(0x1234), 0x3412);
            assert_eq!(BthpTranspose32Bits(0x1234_5678), 0x7856_3412);

            // BthpTransposeAndExtendBytes on 1/2/4-byte elements + unaligned out + truncation.
            let elems: [u8; 10] = [0x08, 0x7A, 0x09, 0x12, 0x34, 0x0A, 0xDE, 0xAD, 0xBE, 0xEF];
            let end = elems.as_ptr().add(elems.len());
            let mut val_raw = [0x5Au8; 6];
            let val_ptr = val_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(BthpTransposeAndExtendBytes(elems.as_ptr(), end, val_ptr), TRUE);
            assert_eq!(ptr::read_unaligned(val_ptr), 0x7A);
            assert_eq!(BthpTransposeAndExtendBytes(elems.as_ptr().add(2), end, val_ptr), TRUE);
            assert_eq!(ptr::read_unaligned(val_ptr), 0x1234);
            assert_eq!(BthpTransposeAndExtendBytes(elems.as_ptr().add(5), end, val_ptr), TRUE);
            assert_eq!(ptr::read_unaligned(val_ptr), 0xDEAD_BEEF);
            assert_eq!((val_raw[0], val_raw[5]), (0x5A, 0x5A));
            assert_eq!(
                BthpTransposeAndExtendBytes(elems.as_ptr().add(5), elems.as_ptr().add(8), val_ptr),
                FALSE
            );
            assert_eq!(ptr::read_unaligned(val_ptr), 0);
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            // BthpMapStatusToErr spot checks across all distinct Win32 mappings.
            assert_eq!(BthpMapStatusToErr(0x00), ERROR_SUCCESS);
            assert_eq!(BthpMapStatusToErr(0x02), 1167);
            assert_eq!(BthpMapStatusToErr(0x04), 258);
            assert_eq!(BthpMapStatusToErr(0x05), 1244);
            assert_eq!(BthpMapStatusToErr(0x07), 8);
            assert_eq!(BthpMapStatusToErr(0x09), 71);
            assert_eq!(BthpMapStatusToErr(0x15), 1256);
            assert_eq!(BthpMapStatusToErr(0x16), 240);
            assert_eq!(BthpMapStatusToErr(0x18), 5);
            assert_eq!(BthpMapStatusToErr(0x1F), 21);
            assert_eq!(BthpMapStatusToErr(0x22), 258);
            assert_eq!(BthpMapStatusToErr(0xFE), 31);
        }
    }

    #[test]
    fn inner_and_next_record_walk_and_reject_truncation() {
        unsafe {
            // [NIL, uint8(0x42), seq8(len=3: uuid16(0x1101))]
            let buf: [u8; 8] = [0x00, 0x08, 0x42, 0x35, 0x03, 0x19, 0x11, 0x01];
            let end = buf.as_ptr().add(buf.len());
            let mut sz: DWORD = 0xDEAD;

            // NIL has no inner payload, but Next advances by 1.
            assert!(BthpInnerRecord(buf.as_ptr(), end, &mut sz).is_null());
            assert_eq!(sz, 0);
            let p1 = BthpNextRecord(buf.as_ptr(), end);
            assert_eq!(p1, buf.as_ptr().add(1));

            // uint8(0x42) has inner len 1 at +2, Next at +3.
            assert_eq!(BthpInnerRecord(p1, end, &mut sz), buf.as_ptr().add(2));
            assert_eq!(sz, 1);
            let p2 = BthpNextRecord(p1, end);
            assert_eq!(p2, buf.as_ptr().add(3));

            // seq8 has inner len 3 at +5, Next == end.
            assert_eq!(BthpInnerRecord(p2, end, &mut sz), buf.as_ptr().add(5));
            assert_eq!(sz, 3);
            assert_eq!(BthpNextRecord(p2, end), end);

            // Truncated sequence fails both Inner and Next.
            assert!(BthpInnerRecord(p2, buf.as_ptr().add(7), &mut sz).is_null());
            assert_eq!(sz, 0);
            assert!(BthpNextRecord(p2, buf.as_ptr().add(7)).is_null());
        }
    }

    #[test]
    fn sdp_find_cursors_parse_browse_class_profile_and_protocol_stacks() {
        unsafe {
            // Build a single buffer holding all 4 SDP attribute values:
            // 0..10:  ClassIdList: SEQ [UUID16(0x1101), UUID32(0x00001200)]
            // 10..29: BrowseGroupList: SEQ [UUID128(00001002-0000-1000-8000-00805F9B34FB)]
            // 29..39: ProfileDescriptorList: SEQ [SEQ [UUID16(0x1101), UINT16(0x0102)]]
            // 39..65: ProtocolDescriptorList: ALT [
            //           SEQ [SEQ [UUID16(0x0100)], SEQ [UUID16(0x0003), UINT8(5)]],
            //           SEQ [SEQ [UUID16(0x0100), UINT16(0x0011)]]
            //         ]
            let raw: [u8; 65] = [
                // ClassIdList (offset 0, len 10)
                0x35, 0x08, 0x19, 0x11, 0x01, 0x1A, 0x00, 0x00, 0x12, 0x00,
                // BrowseGroupList (offset 10, len 19)
                0x35, 0x11, 0x1C, 0x00, 0x00, 0x10, 0x02, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00,
                0x80, 0x5F, 0x9B, 0x34, 0xFB,
                // ProfileDescriptorList (offset 29, len 10)
                0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x01, 0x09, 0x01, 0x02,
                // ProtocolDescriptorList ALT (offset 39, len 26)
                0x3D, 0x18,
                // Stack 1 (len 14): SEQ [SEQ [UUID16(0x0100)], SEQ [UUID16(0x0003), UINT8(5)]]
                0x35, 0x0C, 0x35, 0x03, 0x19, 0x01, 0x00, 0x35, 0x05, 0x19, 0x00, 0x03, 0x08, 0x05,
                // Stack 2 (len 10): SEQ [SEQ [UUID16(0x0100), UINT16(0x0011)]]
                0x35, 0x08, 0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x11,
            ];
            let svc = make_service_info(
                &raw,
                BTH_SVC_VALID_CLASS_ID_LIST
                    | BTH_SVC_VALID_BROWSE_GROUP_LIST
                    | BTH_SVC_VALID_PROFILE_DESC_LIST
                    | BTH_SVC_VALID_PROTOCOL_LIST,
                Some(0),
                Some(39),
                Some(10),
                Some(29),
            );

            // 1. ClassId cursor
            let mut guid = [0u8; 16];
            let h_cls = BluetoothFindFirstClassId(svc.as_ptr() as *const c_void, &mut guid);
            assert!(!h_cls.is_null());
            assert_eq!(guid, base_uuid_with(0x1101));
            assert_eq!(BluetoothFindNextClassId(h_cls, &mut guid), TRUE);
            assert_eq!(guid, base_uuid_with(0x1200));
            assert_eq!(BluetoothFindNextClassId(h_cls, &mut guid), FALSE);
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(BluetoothFindClassIdClose(h_cls), TRUE);
            assert_eq!(BluetoothFindClassIdClose(h_cls), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // 2. BrowseGroup cursor
            let h_bg = BluetoothFindFirstBrowseGroup(svc.as_ptr() as *const c_void, &mut guid);
            assert!(!h_bg.is_null());
            assert_eq!(guid, base_uuid_with(0x1002));
            assert_eq!(BluetoothFindNextBrowseGroup(h_bg, &mut guid), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(BluetoothFindBrowseGroupClose(h_bg), TRUE);

            // 3. ProfileDescriptor cursor
            let mut prof = BluetoothProfileDescriptor {
                dw_size: BLUETOOTH_PROFILE_DESCRIPTOR_SIZE,
                guid_profile: [0; 16],
                dw_major_version: 0,
                dw_minor_version: 0,
            };
            let h_prof =
                BluetoothFindFirstProfileDescriptor(svc.as_ptr() as *const c_void, &mut prof);
            assert!(!h_prof.is_null());
            assert_eq!(prof.guid_profile, base_uuid_with(0x1101));
            assert_eq!((prof.dw_major_version, prof.dw_minor_version), (1, 2));
            assert_eq!(BluetoothFindNextProfileDescriptor(h_prof, &mut prof), FALSE);
            assert_eq!(BluetoothFindProfileDescriptorClose(h_prof), TRUE);

            // 4. ProtocolDescriptorStack + ProtocolEntry cursors
            let mut h_stack: HANDLE = ptr::null_mut();
            let h_pds = BluetoothFindFirstProtocolDescriptorStack(
                svc.as_ptr() as *const c_void,
                &mut h_stack,
            );
            assert!(!h_pds.is_null());
            assert!(!h_stack.is_null());

            let mut entry = BluetoothProtocolEntry {
                dw_size: BLUETOOTH_PROTOCOL_ENTRY_SIZE,
                guid_protocol: [0; 16],
                cb_params: 0,
                p_params: ptr::null(),
            };
            let h_pe = BluetoothFindFirstProtocolEntry(h_stack, &mut entry);
            assert!(!h_pe.is_null());
            assert_eq!(entry.guid_protocol, base_uuid_with(0x0100));
            assert_eq!(entry.cb_params, 0);
            assert_eq!(BluetoothFindNextProtocolEntry(h_pe, &mut entry), TRUE);
            assert_eq!(entry.guid_protocol, base_uuid_with(0x0003));
            assert_eq!(entry.cb_params, 2);
            assert_eq!(entry.p_params, raw.as_ptr().add(53));
            assert_eq!(BluetoothFindNextProtocolEntry(h_pe, &mut entry), FALSE);
            assert_eq!(BluetoothFindProtocolEntryClose(h_pe), TRUE);

            // Second stack in the alternative
            assert_eq!(BluetoothFindNextProtocolDescriptorStack(h_pds, &mut h_stack), TRUE);
            let h_pe2 = BluetoothFindFirstProtocolEntry(h_stack, &mut entry);
            assert!(!h_pe2.is_null());
            assert_eq!(entry.guid_protocol, base_uuid_with(0x0100));
            assert_eq!(entry.cb_params, 3);
            assert_eq!(entry.p_params, raw.as_ptr().add(62));
            assert_eq!(BluetoothFindProtocolEntryClose(h_pe2), TRUE);

            assert_eq!(BluetoothFindNextProtocolDescriptorStack(h_pds, &mut h_stack), FALSE);
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(BluetoothFindProtocolDescriptorStackClose(h_pds), TRUE);
            // Closed stack handle is rejected.
            assert!(BluetoothFindFirstProtocolEntry(h_stack, &mut entry).is_null());
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn policy_and_bthp_auth_registration() {
        unsafe extern "win64" fn auth_cb(_param: *mut c_void, _ctx: *mut c_void) -> BOOL {
            TRUE
        }
        unsafe {
            // Unsupported GUID registry lookup
            let test_guid: [u8; 16] = [
                0x78, 0x56, 0x34, 0x12, 0xBC, 0x9A, 0xF0, 0xDE, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
                0x77, 0x88,
            ];
            assert_eq!(BthpCheckForUnsupportedGuid(test_guid.as_ptr()), FALSE);
            let unsup_key =
                wide_z("System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Unsupported");
            let mut hkey: HANDLE = ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    unsup_key.as_ptr(),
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
            let guid_val = wide_z("{12345678-9abc-def0-1122-334455667788}");
            let one: DWORD = 1;
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    guid_val.as_ptr(),
                    0,
                    REG_DWORD,
                    (&one as *const DWORD).cast::<u8>(),
                    4,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(BthpCheckForUnsupportedGuid(test_guid.as_ptr()), TRUE);
            assert_eq!(RegDeleteValueW(hkey, guid_val.as_ptr()), ERROR_SUCCESS);
            RegCloseKey(hkey);
            assert_eq!(BthpCheckForUnsupportedGuid(test_guid.as_ptr()), FALSE);

            // ShouldForceAuthentication: Peripheral (5) + Keyboard bit (0x10 << 2 = 0x40)
            let mut dev = BluetoothDeviceInfo {
                dw_size: std::mem::size_of::<BluetoothDeviceInfo>() as DWORD,
                _pad0: 0,
                address: 0x0011_2233_4455,
                ul_class_of_device: 0x0000_0540,
                f_connected: 0,
                f_remembered: 0,
                f_authenticated: 0,
                st_last_seen: [0; 8],
                st_last_used: [0; 8],
                sz_name: [0; BLUETOOTH_MAX_NAME_SIZE],
            };
            assert_eq!(ShouldForceAuthentication(&dev), TRUE);
            dev.ul_class_of_device = 0x0000_0580; // Mouse (no keyboard bit)
            assert_eq!(ShouldForceAuthentication(&dev), FALSE);
            dev.ul_class_of_device = 0x0000_0540;
            let params_key = wide_z("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters");
            let mut hp: HANDLE = ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    params_key.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut hp,
                    ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let dis_name = wide_z("DisableForceAuthentication");
            assert_eq!(
                RegSetValueExW(
                    hp,
                    dis_name.as_ptr(),
                    0,
                    REG_DWORD,
                    (&one as *const DWORD).cast::<u8>(),
                    4,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ShouldForceAuthentication(&dev), FALSE);
            assert_eq!(RegDeleteValueW(hp, dis_name.as_ptr()), ERROR_SUCCESS);
            RegCloseKey(hp);
            assert_eq!(ShouldForceAuthentication(&dev), TRUE);

            // BthpRegisterForAuthentication validation & lifecycle
            let params = BthpAuthRegParams {
                dw_size: 0x18,
                is_legacy: 0,
                auth_method_mask: 7,
                flags: 0x4000,
                io_capability: 1,
                auth_requirements: 0xFF,
            };
            let mut h_reg: HANDLE = 0xDEADusize as HANDLE;
            let mut bad_params = params;
            bad_params.flags = 0;
            assert_eq!(
                BthpRegisterForAuthentication(
                    ptr::null(),
                    &mut h_reg,
                    ptr::null(),
                    auth_cb as *const c_void,
                    ptr::null(),
                    ptr::null_mut(),
                    &bad_params,
                ),
                ERROR_INVALID_PARAMETER
            );
            // Non-executable stack address rejected as callback
            let mut stack_byte = 0u8;
            assert_eq!(
                BthpRegisterForAuthentication(
                    ptr::null(),
                    &mut h_reg,
                    ptr::null(),
                    (&mut stack_byte as *mut u8).cast::<c_void>(),
                    ptr::null(),
                    ptr::null_mut(),
                    &params,
                ),
                ERROR_INVALID_PARAMETER
            );
            let addr: u64 = 0x00AA_BBCC_DDEE;
            assert_eq!(
                BthpRegisterForAuthentication(
                    &addr,
                    &mut h_reg,
                    ptr::null(),
                    auth_cb as *const c_void,
                    ptr::null(),
                    0x42usize as *mut c_void,
                    &params,
                ),
                ERROR_SUCCESS
            );
            assert!(!h_reg.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(BluetoothUnregisterAuthentication(h_reg), TRUE);
            assert_eq!(BluetoothUnregisterAuthentication(h_reg), FALSE);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
