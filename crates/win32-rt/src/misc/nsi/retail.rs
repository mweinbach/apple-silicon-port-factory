//! Retail Windows x64 `nsi.dll` guest-local persistent-with-mask table
//! providers replacing Wine 12 stub declarations in `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `nsi.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 11 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d --print-imm-hex` against the
//! SHA-verified Microsoft x64 `nsi.dll` reference binary
//! (`sha256: 9743ccd89135f06c25ff86ad084bec263a29e3c019691eb115c5d2fdc47122e1`, 26 exports):
//!
//! - **Implemented (5 exports — genuine guest-local persistent-with-mask lifecycle)**:
//!   Backed strictly by existing guest providers: NSI RW table schemas (`super`),
//!   guest registry (`HKLM\SYSTEM\CurrentControlSet\Control\Nsi\<ModuleGuid>\<Table>`,
//!   `REG_BINARY` `[rw || mask]` via `crate::advapi32::Reg*`), table DACL
//!   checks against the effective guest token, and guest process heap
//!   (`GetProcessHeap` / `HeapAlloc` / `HeapFree`).
//!   - `NsiSetAllPersistentParametersWithMask` (retail ord `#23`, RVA `0x30a0`,
//!     IOCTL `0x12004f`, `0x50`-byte buffer):
//!     `DWORD WINAPI (DWORD Action, PNPI_MODULEID ModuleId, DWORD Table,
//!     LPCVOID Key, DWORD KeySize, LPCVOID RwData, LPCVOID MaskData, DWORD RwSize)`.
//!     Validates action (`0..=4`), module/table schema, and guest memory, enforces
//!     table write access (`ERROR_ACCESS_DENIED`), and applies masked
//!     create/merge/reset/delete semantics to the guest registry store.
//!   - `NsiGetAllPersistentParametersWithMask` (retail ord `#13`, RVA `0x1b00`,
//!     IOCTL `0x12004b`, `0x48`-byte buffer):
//!     `DWORD WINAPI (PNPI_MODULEID ModuleId, DWORD Table, LPCVOID Key,
//!     DWORD KeySize, LPVOID RwData, LPVOID MaskData, DWORD RwSize)`.
//!     Reads a stored masked persistent entry from the guest registry store.
//!   - `NsiEnumerateObjectsAllPersistentParametersWithMask` (retail ord `#8`,
//!     RVA `0x2ec0`, IOCTL `0x120047`, `0x58`-byte buffer):
//!     `DWORD WINAPI (DWORD Flags, PNPI_MODULEID ModuleId, DWORD Table,
//!     LPVOID KeyData, DWORD KeySize, LPVOID RwData, LPVOID MaskData,
//!     DWORD RwSize, PDWORD Count)`.
//!     Supports count-only probes, partial copies (`ERROR_MORE_DATA`), and full
//!     deterministic enumeration of stored guest persistent entries.
//!   - `NsiAllocateAndGetPersistentDataWithMaskTable` (retail ord `#1`, RVA `0x2be0`):
//!     `DWORD WINAPI (PNPI_MODULEID ModuleId, DWORD Table, LPVOID *KeyTable,
//!     DWORD KeySize, LPVOID *RwTable, LPVOID *MaskTable, DWORD RwSize,
//!     PDWORD Count)`.
//!     Computes retail slack capacity `count + max(10, count >> 3)` with `u32`
//!     overflow guard (`ERROR_ARITHMETIC_OVERFLOW = 0x216`), allocates zeroed
//!     process-heap column tables, populates rows, and frees partial buffers on
//!     error (`ERROR_NOT_ENOUGH_MEMORY = 8`).
//!   - `NsiFreePersistentDataWithMaskTable` (retail ord `#9`, RVA `0x2f90`):
//!     `VOID WINAPI (LPVOID KeyTable, LPVOID RwTable, LPVOID MaskTable)`.
//!     Frees each distinct non-null buffer on `GetProcessHeap()`.
//!
//! - **Object security (`misc/nsi/security215.rs`)**:
//!   - `NsiGetObjectSecurity` (ord `#14`, RVA `0x2b60`, IOCTL `0x120037`, `0x30`-byte struct)
//!     and `NsiSetObjectSecurity` (ord `#24`, RVA `0x2ba0`, IOCTL `0x12003b`, `0x30`-byte struct)
//!     manage real guest security descriptors enforced here via `security215::check_read` /
//!     `security215::check_write`.
//! - **Withheld (1 export — remains Wine exception thunk)**:
//!   - `NsiObjectSecurity`: absent from retail x64 `nsi.dll` (retail exports
//!     `NsiGetObjectSecurity` at ord `#14`, RVA `0x2b60`, not `NsiObjectSecurity`).
//!     Withheld to avoid invented signatures.
//!
//! # Scope and limits
//! - Operates strictly on guest-local NSI schemas, guest registry storage, guest
//!   object security DACLs, and guest process heap allocations.
//! - Performs zero host network, routing, interface, policy, or hardware access.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    identify_module, NpiModuleId, NsiIpCmptRw, NsiIpForwardRw, NsiIpInterfaceRw, NsiIpNeighbourRw,
    NsiIpUnicastRw, NsiIpv4ForwardKey, NsiIpv4NeighbourKey, NsiIpv4UnicastKey, NsiIpv6ForwardKey,
    NsiIpv6NeighbourKey, NsiIpv6UnicastKey, NsiModuleKind, NsiNdisIfinfoRw, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED,
    ERROR_OUTOFMEMORY, ERROR_SUCCESS, NSI_IP_COMPARTMENT_TABLE, NSI_IP_FORWARD_TABLE,
    NSI_IP_INTERFACE_TABLE, NSI_IP_NEIGHBOUR_TABLE, NSI_IP_UNICAST_TABLE, NSI_NDIS_IFINFO_TABLE,
};
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::kernel32::memory::{inaccessible, GetProcessHeap, HeapAlloc, HeapFree};
use crate::strings::to_wide_z;
use crate::types::err::{
    ERROR_INVALID_DATA, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NO_MORE_ITEMS,
};
use crate::types::{DWORD, GUID, HANDLE, LPVOID};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::Mutex;

const ERROR_ARITHMETIC_OVERFLOW: DWORD = 534; // 0x216 (retail 0x180002dc6)
const ERROR_OBJECT_ALREADY_EXISTS: DWORD = 5010;

const NSI_SET_DEFAULT: DWORD = 0;
const NSI_SET_CREATE_ONLY: DWORD = 1;
const NSI_SET_CREATE_OR_SET: DWORD = 2;
const NSI_SET_DELETE: DWORD = 3;
const NSI_SET_RESET: DWORD = 4;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const KEY_READ_NSI: u32 = KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS;
const KEY_WRITE_NSI: u32 = KEY_QUERY_VALUE | KEY_SET_VALUE;
const REG_BINARY: u32 = 3;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

const NSI_PERSISTENT_REG_ROOT: &str = r"System\CurrentControlSet\Control\Nsi";
// Largest supported NSI key is NsiIpv6ForwardKey (72 bytes -> 144 hex chars + NUL).
const MAX_KEY_NAME_WCHARS: usize = 256;

static PERSISTENT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
struct PersistentTableSchema {
    key_size: usize,
    rw_sizes: &'static [usize],
    not_found_err: DWORD,
}

impl PersistentTableSchema {
    fn canonical_rw_size(self) -> usize {
        *self.rw_sizes.last().unwrap()
    }

    fn rw_size_allowed(self, size: usize) -> bool {
        self.rw_sizes.contains(&size)
    }
}

fn persistent_schema(module: NsiModuleKind, table: DWORD) -> Option<PersistentTableSchema> {
    const NDIS_RW_SIZES: &[usize] = &[
        offset_of!(NsiNdisIfinfoRw, name2),
        offset_of!(NsiNdisIfinfoRw, unk),
        size_of::<NsiNdisIfinfoRw>(),
    ];
    const CMPT_RW_SIZES: &[usize] = &[12, size_of::<NsiIpCmptRw>()];
    const IP_IF_RW_SIZES: &[usize] = &[size_of::<NsiIpInterfaceRw>()];
    const UNICAST_RW_SIZES: &[usize] = &[20, 24, size_of::<NsiIpUnicastRw>()];
    const NEIGH_RW_SIZES: &[usize] = &[size_of::<NsiIpNeighbourRw>()];
    const FWD_RW_SIZES: &[usize] = &[
        offset_of!(NsiIpForwardRw, unk),
        offset_of!(NsiIpForwardRw, unk2),
        size_of::<NsiIpForwardRw>(),
    ];

    match (module, table) {
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<u64>(),
            rw_sizes: NDIS_RW_SIZES,
            not_found_err: ERROR_FILE_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv4 | NsiModuleKind::Ipv6, NSI_IP_COMPARTMENT_TABLE) => {
            Some(PersistentTableSchema {
                key_size: size_of::<u32>(),
                rw_sizes: CMPT_RW_SIZES,
                not_found_err: ERROR_NOT_FOUND,
            })
        }
        (NsiModuleKind::Ipv4 | NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE) => {
            Some(PersistentTableSchema {
                key_size: size_of::<u64>(),
                rw_sizes: IP_IF_RW_SIZES,
                not_found_err: ERROR_NOT_FOUND,
            })
        }
        (NsiModuleKind::Ipv4, NSI_IP_UNICAST_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv4UnicastKey>(),
            rw_sizes: UNICAST_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv6, NSI_IP_UNICAST_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv6UnicastKey>(),
            rw_sizes: UNICAST_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv4, NSI_IP_NEIGHBOUR_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv4NeighbourKey>(),
            rw_sizes: NEIGH_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv6, NSI_IP_NEIGHBOUR_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv6NeighbourKey>(),
            rw_sizes: NEIGH_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv4ForwardKey>(),
            rw_sizes: FWD_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        (NsiModuleKind::Ipv6, NSI_IP_FORWARD_TABLE) => Some(PersistentTableSchema {
            key_size: size_of::<NsiIpv6ForwardKey>(),
            rw_sizes: FWD_RW_SIZES,
            not_found_err: ERROR_NOT_FOUND,
        }),
        _ => None,
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn table_reg_subkey(guid: &GUID, table: DWORD) -> String {
    format!("{NSI_PERSISTENT_REG_ROOT}\\{}\\{table}", format_guid(guid))
}

fn encode_hex_key(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(ch: u16) -> Option<u8> {
    match ch {
        0x30..=0x39 => Some((ch - 0x30) as u8),
        0x41..=0x46 => Some((ch - 0x41 + 10) as u8),
        0x61..=0x66 => Some((ch - 0x61 + 10) as u8),
        _ => None,
    }
}

fn decode_hex_key(wide: &[u16], expected_len: usize) -> Option<Vec<u8>> {
    if wide.len() != expected_len * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(expected_len);
    for pair in wide.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

unsafe fn read_module_and_schema(
    module: *const NpiModuleId,
    table: DWORD,
) -> Result<(NsiModuleKind, GUID, PersistentTableSchema), DWORD> {
    if module.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(module as usize, size_of::<NpiModuleId>(), false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mod_id = module.read_unaligned();
    let kind = identify_module(&mod_id).ok_or(ERROR_NOT_SUPPORTED)?;
    let schema = persistent_schema(kind, table).ok_or(ERROR_NOT_SUPPORTED)?;
    Ok((kind, mod_id.guid, schema))
}

unsafe fn read_guest_bytes(ptr: *const c_void, len: usize) -> Result<Vec<u8>, DWORD> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ptr as usize, len, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = vec![0u8; len];
    copy_nonoverlapping(ptr.cast::<u8>(), out.as_mut_ptr(), len);
    Ok(out)
}

fn check_writable_span(ptr: *mut c_void, len: usize) -> Result<(), DWORD> {
    if len == 0 {
        return Ok(());
    }
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ptr as usize, len, true).is_some() {
        return Err(ERROR_NOACCESS);
    }
    Ok(())
}

fn spans_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

fn distinct_spans(spans: &[(usize, usize)]) -> bool {
    for (i, &(a_start, a_len)) in spans.iter().enumerate() {
        if a_len == 0 {
            continue;
        }
        if a_start == 0 || a_start.checked_add(a_len).is_none() {
            return false;
        }
        for &(b_start, b_len) in &spans[..i] {
            if spans_overlap(a_start, a_len, b_start, b_len) {
                return false;
            }
        }
    }
    true
}

// Retail `NsiAllocateAndGetPersistentDataWithMaskTable` (`0x180002c75..0x180002ca3`):
// slack capacity = count + max(10, count >> 3) saturated to u32::MAX, with u32
// byte-size overflow mapped to ERROR_ARITHMETIC_OVERFLOW (0x216).
fn retail_alloc_capacity(count: DWORD) -> DWORD {
    let slack = (count >> 3).max(10);
    count.saturating_add(slack)
}

fn checked_alloc_bytes(cap: DWORD, width: usize) -> Result<usize, DWORD> {
    let bytes = u64::from(cap)
        .checked_mul(width as u64)
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    if bytes > u64::from(u32::MAX) {
        return Err(ERROR_ARITHMETIC_OVERFLOW);
    }
    Ok(bytes as usize)
}

struct PersistentEntry {
    key: Vec<u8>,
    rw: Vec<u8>,
    mask: Vec<u8>,
}

unsafe fn reg_read_entry(
    subkey: &str,
    value_name: &str,
    canonical_rw_len: usize,
    not_found_err: DWORD,
) -> Result<(Vec<u8>, Vec<u8>), DWORD> {
    let subkey_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Err(not_found_err);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let _guard = RegKeyGuard(hkey);

    let val_w = to_wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut len: DWORD = 0;
    let q_rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut len,
    );
    if q_rc == ERROR_FILE_NOT_FOUND {
        return Err(not_found_err);
    }
    if q_rc != ERROR_SUCCESS {
        return Err(q_rc);
    }
    let expected_bytes = canonical_rw_len.checked_mul(2).ok_or(ERROR_INVALID_DATA)?;
    if ty != REG_BINARY || len as usize != expected_bytes {
        return Err(ERROR_INVALID_DATA);
    }

    let mut payload = vec![0u8; expected_bytes];
    let mut actual_ty: DWORD = 0;
    let mut actual_len: DWORD = expected_bytes as DWORD;
    let r_rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut actual_ty,
        payload.as_mut_ptr(),
        &mut actual_len,
    );
    if r_rc != ERROR_SUCCESS {
        return Err(r_rc);
    }
    if actual_ty != REG_BINARY || actual_len as usize != expected_bytes {
        return Err(ERROR_INVALID_DATA);
    }
    let mask = payload.split_off(canonical_rw_len);
    Ok((payload, mask))
}

unsafe fn reg_enumerate_entries(
    subkey: &str,
    schema: PersistentTableSchema,
) -> Result<Vec<PersistentEntry>, DWORD> {
    let subkey_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        KEY_READ_NSI,
        &mut hkey,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let _guard = RegKeyGuard(hkey);

    let canonical_rw_len = schema.canonical_rw_size();
    let expected_bytes = canonical_rw_len.checked_mul(2).ok_or(ERROR_INVALID_DATA)?;
    let mut name_buf = vec![0u16; MAX_KEY_NAME_WCHARS];
    let mut data_buf = vec![0u8; expected_bytes];
    let mut entries = Vec::new();
    let mut idx: DWORD = 0;

    loop {
        let mut name_len: DWORD = name_buf.len() as DWORD;
        let mut ty: DWORD = 0;
        let mut data_len: DWORD = expected_bytes as DWORD;
        let e_rc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            null_mut(),
            &mut ty,
            data_buf.as_mut_ptr(),
            &mut data_len,
        );
        if e_rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        idx = idx.wrapping_add(1);
        if e_rc == ERROR_MORE_DATA {
            // Skip unrelated values whose name or payload exceeds the table schema.
            continue;
        }
        if e_rc != ERROR_SUCCESS {
            return Err(e_rc);
        }
        if ty != REG_BINARY || data_len as usize != expected_bytes {
            continue;
        }
        let Some(key) = decode_hex_key(&name_buf[..name_len as usize], schema.key_size) else {
            continue;
        };
        entries.push(PersistentEntry {
            key,
            rw: data_buf[..canonical_rw_len].to_vec(),
            mask: data_buf[canonical_rw_len..expected_bytes].to_vec(),
        });
    }

    entries.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(entries)
}

unsafe fn reg_write_entry(
    subkey: &str,
    value_name: &str,
    rw: &[u8],
    mask: &[u8],
) -> Result<(), DWORD> {
    let subkey_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    let c_rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE_NSI,
        null_mut(),
        &mut hkey,
        null_mut(),
    );
    if c_rc != ERROR_SUCCESS {
        return Err(c_rc);
    }
    let _guard = RegKeyGuard(hkey);

    let mut payload = Vec::with_capacity(rw.len() + mask.len());
    payload.extend_from_slice(rw);
    payload.extend_from_slice(mask);

    let val_w = to_wide_z(value_name);
    let s_rc = RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_BINARY,
        payload.as_ptr(),
        payload.len() as DWORD,
    );
    if s_rc != ERROR_SUCCESS {
        return Err(s_rc);
    }
    Ok(())
}

unsafe fn reg_delete_entry(
    subkey: &str,
    value_name: &str,
    not_found_err: DWORD,
) -> Result<(), DWORD> {
    let subkey_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    let o_rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey_w.as_ptr(),
        0,
        KEY_WRITE_NSI,
        &mut hkey,
    );
    if o_rc == ERROR_FILE_NOT_FOUND {
        return Err(not_found_err);
    }
    if o_rc != ERROR_SUCCESS {
        return Err(o_rc);
    }
    let _guard = RegKeyGuard(hkey);

    let val_w = to_wide_z(value_name);
    let d_rc = RegDeleteValueW(hkey, val_w.as_ptr());
    if d_rc == ERROR_FILE_NOT_FOUND {
        return Err(not_found_err);
    }
    if d_rc != ERROR_SUCCESS {
        return Err(d_rc);
    }
    Ok(())
}

unsafe fn copy_persistent_rows(
    entries: &[PersistentEntry],
    key_data: *mut c_void,
    key_len: usize,
    rw_data: *mut c_void,
    mask_data: *mut c_void,
    rw_len: usize,
) {
    for (i, entry) in entries.iter().enumerate() {
        if key_len > 0 && !key_data.is_null() {
            copy_nonoverlapping(
                entry.key.as_ptr(),
                key_data.cast::<u8>().add(i * key_len),
                key_len,
            );
        }
        if rw_len > 0 && !rw_data.is_null() {
            copy_nonoverlapping(
                entry.rw.as_ptr(),
                rw_data.cast::<u8>().add(i * rw_len),
                rw_len,
            );
        }
        if rw_len > 0 && !mask_data.is_null() {
            copy_nonoverlapping(
                entry.mask.as_ptr(),
                mask_data.cast::<u8>().add(i * rw_len),
                rw_len,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/nsi.rs `// @exports`)
// ---------------------------------------------------------------------------

/// Retail ord `#9` (`NsiFreePersistentDataWithMaskTable`, RVA `0x2f90`).
/// Frees up to three process-heap column buffers returned by
/// `NsiAllocateAndGetPersistentDataWithMaskTable`.
pub unsafe extern "win64" fn NsiFreePersistentDataWithMaskTable(
    key_table: *mut c_void,
    rw_table: *mut c_void,
    mask_table: *mut c_void,
) {
    let heap = GetProcessHeap();
    let columns = [key_table, rw_table, mask_table];
    for (i, ptr) in columns.into_iter().enumerate() {
        if !ptr.is_null() && !columns[..i].contains(&ptr) {
            let _ = HeapFree(heap, 0, ptr);
        }
    }
}

/// Retail ord `#23` (`NsiSetAllPersistentParametersWithMask`, RVA `0x30a0`,
/// IOCTL `0x12004f`).
/// Mutates a guest-local persistent NSI entry with an explicit bitmask under
/// `HKLM\SYSTEM\CurrentControlSet\Control\Nsi\<ModuleGuid>\<Table>`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiSetAllPersistentParametersWithMask(
    action: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    rw_data: *const c_void,
    mask_data: *const c_void,
    rw_size: DWORD,
) -> DWORD {
    if action > NSI_SET_RESET {
        return ERROR_INVALID_PARAMETER;
    }
    let (kind, guid, schema) = match read_module_and_schema(module, table) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    let key_len = key_size as usize;
    if key_len != schema.key_size {
        return ERROR_INVALID_PARAMETER;
    }
    let key_bytes = match read_guest_bytes(key, key_len) {
        Ok(b) => b,
        Err(rc) => return rc,
    };

    let rw_len = rw_size as usize;
    let canonical_rw_len = schema.canonical_rw_size();
    let (rw_padded, mask_padded) = match action {
        NSI_SET_DEFAULT | NSI_SET_CREATE_ONLY | NSI_SET_CREATE_OR_SET => {
            if !schema.rw_size_allowed(rw_len) || rw_data.is_null() || mask_data.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let rw_in = match read_guest_bytes(rw_data, rw_len) {
                Ok(b) => b,
                Err(rc) => return rc,
            };
            let mask_in = match read_guest_bytes(mask_data, rw_len) {
                Ok(b) => b,
                Err(rc) => return rc,
            };
            let mut rw_full = vec![0u8; canonical_rw_len];
            let mut mask_full = vec![0u8; canonical_rw_len];
            rw_full[..rw_len].copy_from_slice(&rw_in);
            mask_full[..rw_len].copy_from_slice(&mask_in);
            (rw_full, mask_full)
        }
        NSI_SET_DELETE => {
            if rw_len != 0 {
                if !schema.rw_size_allowed(rw_len) {
                    return ERROR_INVALID_PARAMETER;
                }
                if !rw_data.is_null() {
                    if let Err(rc) = read_guest_bytes(rw_data, rw_len) {
                        return rc;
                    }
                }
                if !mask_data.is_null() {
                    if let Err(rc) = read_guest_bytes(mask_data, rw_len) {
                        return rc;
                    }
                }
            }
            (Vec::new(), Vec::new())
        }
        NSI_SET_RESET => {
            if rw_len == 0 {
                if !rw_data.is_null() || !mask_data.is_null() {
                    return ERROR_INVALID_PARAMETER;
                }
                (Vec::new(), Vec::new())
            } else {
                if !schema.rw_size_allowed(rw_len) || mask_data.is_null() {
                    return ERROR_INVALID_PARAMETER;
                }
                if !rw_data.is_null() {
                    if let Err(rc) = read_guest_bytes(rw_data, rw_len) {
                        return rc;
                    }
                }
                let mask_in = match read_guest_bytes(mask_data, rw_len) {
                    Ok(b) => b,
                    Err(rc) => return rc,
                };
                let mut mask_full = vec![0u8; canonical_rw_len];
                mask_full[..rw_len].copy_from_slice(&mask_in);
                (Vec::new(), mask_full)
            }
        }
        _ => return ERROR_INVALID_PARAMETER,
    };

    if let Err(rc) = super::security215::check_write(kind, table, action == NSI_SET_RESET) {
        return rc;
    }

    let subkey = table_reg_subkey(&guid, table);
    let value_name = encode_hex_key(&key_bytes);
    let _lock = PERSISTENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    match action {
        NSI_SET_CREATE_ONLY => {
            match reg_read_entry(&subkey, &value_name, canonical_rw_len, schema.not_found_err) {
                Ok(_) => return ERROR_OBJECT_ALREADY_EXISTS,
                Err(rc) if rc == schema.not_found_err => {}
                Err(rc) => return rc,
            }
            let rw_out: Vec<u8> = rw_padded
                .iter()
                .zip(&mask_padded)
                .map(|(&v, &m)| v & m)
                .collect();
            match reg_write_entry(&subkey, &value_name, &rw_out, &mask_padded) {
                Ok(()) => ERROR_SUCCESS,
                Err(rc) => rc,
            }
        }
        NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET => {
            let (mut existing_rw, mut existing_mask) = match reg_read_entry(
                &subkey,
                &value_name,
                canonical_rw_len,
                schema.not_found_err,
            ) {
                Ok(pair) => pair,
                Err(rc) if rc == schema.not_found_err => {
                    (vec![0u8; canonical_rw_len], vec![0u8; canonical_rw_len])
                }
                Err(rc) => return rc,
            };
            for i in 0..canonical_rw_len {
                let m = mask_padded[i];
                existing_rw[i] = (existing_rw[i] & !m) | (rw_padded[i] & m);
                existing_mask[i] |= m;
            }
            match reg_write_entry(&subkey, &value_name, &existing_rw, &existing_mask) {
                Ok(()) => ERROR_SUCCESS,
                Err(rc) => rc,
            }
        }
        NSI_SET_DELETE => match reg_delete_entry(&subkey, &value_name, schema.not_found_err) {
            Ok(()) => ERROR_SUCCESS,
            Err(rc) => rc,
        },
        NSI_SET_RESET => {
            let (mut existing_rw, mut existing_mask) = match reg_read_entry(
                &subkey,
                &value_name,
                canonical_rw_len,
                schema.not_found_err,
            ) {
                Ok(pair) => pair,
                Err(rc) => return rc,
            };
            if rw_len == 0 {
                return match reg_delete_entry(&subkey, &value_name, schema.not_found_err) {
                    Ok(()) => ERROR_SUCCESS,
                    Err(rc) => rc,
                };
            }
            for i in 0..canonical_rw_len {
                let keep = !mask_padded[i];
                existing_rw[i] &= keep;
                existing_mask[i] &= keep;
            }
            if existing_mask.iter().all(|&b| b == 0) {
                match reg_delete_entry(&subkey, &value_name, schema.not_found_err) {
                    Ok(()) => ERROR_SUCCESS,
                    Err(rc) => rc,
                }
            } else {
                match reg_write_entry(&subkey, &value_name, &existing_rw, &existing_mask) {
                    Ok(()) => ERROR_SUCCESS,
                    Err(rc) => rc,
                }
            }
        }
        _ => ERROR_INVALID_PARAMETER,
    }
}

/// Retail ord `#13` (`NsiGetAllPersistentParametersWithMask`, RVA `0x1b00`,
/// IOCTL `0x12004b`).
/// Reads a guest-local persistent NSI entry and its bitmask from the guest
/// registry store.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiGetAllPersistentParametersWithMask(
    module: *const NpiModuleId,
    table: DWORD,
    key: *const c_void,
    key_size: DWORD,
    rw_data: *mut c_void,
    mask_data: *mut c_void,
    rw_size: DWORD,
) -> DWORD {
    let (kind, guid, schema) = match read_module_and_schema(module, table) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    let key_len = key_size as usize;
    if key_len != schema.key_size {
        return ERROR_INVALID_PARAMETER;
    }
    let key_bytes = match read_guest_bytes(key, key_len) {
        Ok(b) => b,
        Err(rc) => return rc,
    };

    let rw_len = rw_size as usize;
    if rw_len == 0 {
        if !rw_data.is_null() || !mask_data.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
    } else {
        if !schema.rw_size_allowed(rw_len) || (rw_data.is_null() && mask_data.is_null()) {
            return ERROR_INVALID_PARAMETER;
        }
        if !rw_data.is_null()
            && !mask_data.is_null()
            && spans_overlap(rw_data as usize, rw_len, mask_data as usize, rw_len)
        {
            return ERROR_INVALID_PARAMETER;
        }
        if !rw_data.is_null() {
            if let Err(rc) = check_writable_span(rw_data, rw_len) {
                return rc;
            }
        }
        if !mask_data.is_null() {
            if let Err(rc) = check_writable_span(mask_data, rw_len) {
                return rc;
            }
        }
    }

    if let Err(rc) = super::security215::check_read(kind, table) {
        return rc;
    }

    let subkey = table_reg_subkey(&guid, table);
    let value_name = encode_hex_key(&key_bytes);
    let _lock = PERSISTENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let (stored_rw, stored_mask) = match reg_read_entry(
        &subkey,
        &value_name,
        schema.canonical_rw_size(),
        schema.not_found_err,
    ) {
        Ok(pair) => pair,
        Err(rc) => return rc,
    };

    if rw_len > 0 {
        if !rw_data.is_null() {
            copy_nonoverlapping(stored_rw.as_ptr(), rw_data.cast::<u8>(), rw_len);
        }
        if !mask_data.is_null() {
            copy_nonoverlapping(stored_mask.as_ptr(), mask_data.cast::<u8>(), rw_len);
        }
    }
    ERROR_SUCCESS
}

/// Retail ord `#8` (`NsiEnumerateObjectsAllPersistentParametersWithMask`,
/// RVA `0x2ec0`, IOCTL `0x120047`).
/// Enumerates guest-local persistent NSI entries with masks from the guest
/// registry store.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiEnumerateObjectsAllPersistentParametersWithMask(
    flags: DWORD,
    module: *const NpiModuleId,
    table: DWORD,
    key_data: *mut c_void,
    key_size: DWORD,
    rw_data: *mut c_void,
    mask_data: *mut c_void,
    rw_size: DWORD,
    count: *mut DWORD,
) -> DWORD {
    if count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(count as usize, size_of::<DWORD>(), true).is_some() {
        return ERROR_NOACCESS;
    }
    if flags > 1 {
        return ERROR_INVALID_PARAMETER;
    }

    let (kind, guid, schema) = match read_module_and_schema(module, table) {
        Ok(v) => v,
        Err(rc) => return rc,
    };

    let key_len = key_size as usize;
    let rw_len = rw_size as usize;
    if (key_len != 0 && key_len != schema.key_size)
        || (key_len != 0 && key_data.is_null())
        || (key_len == 0 && !key_data.is_null())
        || (rw_len != 0 && !schema.rw_size_allowed(rw_len))
        || (rw_len != 0 && rw_data.is_null() && mask_data.is_null())
        || (rw_len == 0 && (!rw_data.is_null() || !mask_data.is_null()))
    {
        return ERROR_INVALID_PARAMETER;
    }

    if let Err(rc) = super::security215::check_read(kind, table) {
        return rc;
    }

    let caller_cap = count.read_unaligned() as usize;
    let subkey = table_reg_subkey(&guid, table);
    let entries = {
        let _lock = PERSISTENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match reg_enumerate_entries(&subkey, schema) {
            Ok(v) => v,
            Err(rc) => return rc,
        }
    };

    let total = entries.len();
    let count_only = key_len == 0 && rw_len == 0;
    if count_only {
        let Ok(total_u32) = DWORD::try_from(total) else {
            return ERROR_OUTOFMEMORY;
        };
        count.write_unaligned(total_u32);
        return ERROR_SUCCESS;
    }

    let copy_count = total.min(caller_cap);
    let Some(key_bytes) = key_len.checked_mul(copy_count) else {
        return ERROR_ARITHMETIC_OVERFLOW;
    };
    let Some(rw_bytes) = (if !rw_data.is_null() { rw_len } else { 0 }).checked_mul(copy_count)
    else {
        return ERROR_ARITHMETIC_OVERFLOW;
    };
    let Some(mask_bytes) = (if !mask_data.is_null() { rw_len } else { 0 }).checked_mul(copy_count)
    else {
        return ERROR_ARITHMETIC_OVERFLOW;
    };

    let spans = [
        (count as usize, size_of::<DWORD>()),
        (key_data as usize, key_bytes),
        (rw_data as usize, rw_bytes),
        (mask_data as usize, mask_bytes),
    ];
    if !distinct_spans(&spans) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(rc) = check_writable_span(key_data, key_bytes) {
        return rc;
    }
    if let Err(rc) = check_writable_span(rw_data, rw_bytes) {
        return rc;
    }
    if let Err(rc) = check_writable_span(mask_data, mask_bytes) {
        return rc;
    }

    copy_persistent_rows(
        &entries[..copy_count],
        key_data,
        key_len,
        rw_data,
        mask_data,
        rw_len,
    );
    count.write_unaligned(copy_count as DWORD);
    if copy_count < total {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

/// Retail ord `#1` (`NsiAllocateAndGetPersistentDataWithMaskTable`, RVA `0x2be0`).
/// Allocates process-heap column tables and populates them with guest-local
/// persistent NSI entries and masks.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn NsiAllocateAndGetPersistentDataWithMaskTable(
    module: *const NpiModuleId,
    table: DWORD,
    key_table: *mut LPVOID,
    key_size: DWORD,
    rw_table: *mut LPVOID,
    mask_table: *mut LPVOID,
    rw_size: DWORD,
    count: *mut DWORD,
) -> DWORD {
    let key_len = key_size as usize;
    let rw_len = rw_size as usize;

    if count.is_null()
        || (key_len > 0 && key_table.is_null())
        || (rw_len > 0 && (rw_table.is_null() || mask_table.is_null()))
    {
        return ERROR_INVALID_PARAMETER;
    }

    let out_spans = [
        (count as usize, size_of::<DWORD>()),
        (
            key_table as usize,
            if key_len > 0 { size_of::<LPVOID>() } else { 0 },
        ),
        (
            rw_table as usize,
            if rw_len > 0 { size_of::<LPVOID>() } else { 0 },
        ),
        (
            mask_table as usize,
            if rw_len > 0 { size_of::<LPVOID>() } else { 0 },
        ),
    ];
    if !distinct_spans(&out_spans) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(rc) = check_writable_span(count.cast(), size_of::<DWORD>()) {
        return rc;
    }
    if key_len > 0 {
        if let Err(rc) = check_writable_span(key_table.cast(), size_of::<LPVOID>()) {
            return rc;
        }
    }
    if rw_len > 0 {
        if let Err(rc) = check_writable_span(rw_table.cast(), size_of::<LPVOID>()) {
            return rc;
        }
        if let Err(rc) = check_writable_span(mask_table.cast(), size_of::<LPVOID>()) {
            return rc;
        }
    }

    let (kind, guid, schema) = match read_module_and_schema(module, table) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    if (key_len != 0 && key_len != schema.key_size)
        || (rw_len != 0 && !schema.rw_size_allowed(rw_len))
    {
        return ERROR_INVALID_PARAMETER;
    }

    if let Err(rc) = super::security215::check_read(kind, table) {
        return rc;
    }

    let subkey = table_reg_subkey(&guid, table);
    let entries = {
        let _lock = PERSISTENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match reg_enumerate_entries(&subkey, schema) {
            Ok(v) => v,
            Err(rc) => return rc,
        }
    };

    let Ok(total) = DWORD::try_from(entries.len()) else {
        return ERROR_ARITHMETIC_OVERFLOW;
    };
    let cap = retail_alloc_capacity(total);

    let key_bytes = if key_len > 0 {
        match checked_alloc_bytes(cap, key_len) {
            Ok(n) => n,
            Err(rc) => return rc,
        }
    } else {
        0
    };
    let rw_bytes = if rw_len > 0 {
        match checked_alloc_bytes(cap, rw_len) {
            Ok(n) => n,
            Err(rc) => return rc,
        }
    } else {
        0
    };

    let heap = GetProcessHeap();
    let mut key_buf: *mut c_void = null_mut();
    let mut rw_buf: *mut c_void = null_mut();
    let mut mask_buf: *mut c_void = null_mut();

    if key_len > 0 {
        key_buf = HeapAlloc(heap, HEAP_ZERO_MEMORY, key_bytes);
        if key_buf.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
    }
    if rw_len > 0 {
        rw_buf = HeapAlloc(heap, HEAP_ZERO_MEMORY, rw_bytes);
        if rw_buf.is_null() {
            NsiFreePersistentDataWithMaskTable(key_buf, null_mut(), null_mut());
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        mask_buf = HeapAlloc(heap, HEAP_ZERO_MEMORY, rw_bytes);
        if mask_buf.is_null() {
            NsiFreePersistentDataWithMaskTable(key_buf, rw_buf, null_mut());
            return ERROR_NOT_ENOUGH_MEMORY;
        }
    }

    copy_persistent_rows(&entries, key_buf, key_len, rw_buf, mask_buf, rw_len);

    count.write_unaligned(total);
    if !key_buf.is_null() {
        key_table.write_unaligned(key_buf);
    }
    if !rw_buf.is_null() {
        rw_table.write_unaligned(rw_buf);
    }
    if !mask_buf.is_null() {
        mask_table.write_unaligned(mask_buf);
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{HeapSize, VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::nsi::{
        security215::{NsiGetObjectSecurity, NsiSetObjectSecurity},
        MIT_GUID, NPI_MS_IPV4_MODULEID, NPI_MS_IPV6_MODULEID, NPI_MS_NDIS_MODULEID,
        NPI_MS_TCP_MODULEID, NSI_IP_ICMPSTATS_TABLE, NSI_NDIS_INDEX_LUID_TABLE, NSI_TCP_ALL_TABLE,
    };
    use crate::types::err::ERROR_ACCESS_DENIED;
    use std::ptr::null;

    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    struct CleanupValues {
        items: Vec<(String, String)>,
    }

    impl CleanupValues {
        fn new() -> Self {
            Self { items: Vec::new() }
        }

        fn track(&mut self, subkey: String, value_name: String) {
            self.items.push((subkey, value_name));
        }
    }

    impl Drop for CleanupValues {
        fn drop(&mut self) {
            for (subkey, value_name) in &self.items {
                unsafe {
                    let _ = reg_delete_entry(subkey, value_name, ERROR_FILE_NOT_FOUND);
                }
            }
        }
    }

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            (
                "NsiAllocateAndGetPersistentDataWithMaskTable",
                NsiAllocateAndGetPersistentDataWithMaskTable as *const (),
            ),
            (
                "NsiEnumerateObjectsAllPersistentParametersWithMask",
                NsiEnumerateObjectsAllPersistentParametersWithMask as *const (),
            ),
            (
                "NsiFreePersistentDataWithMaskTable",
                NsiFreePersistentDataWithMaskTable as *const (),
            ),
            (
                "NsiGetAllPersistentParametersWithMask",
                NsiGetAllPersistentParametersWithMask as *const (),
            ),
            (
                "NsiSetAllPersistentParametersWithMask",
                NsiSetAllPersistentParametersWithMask as *const (),
            ),
            (
                "NsiGetObjectSecurity",
                NsiGetObjectSecurity as *const (),
            ),
            (
                "NsiSetObjectSecurity",
                NsiSetObjectSecurity as *const (),
            ),
        ] {
            let ptr = crate::lookup("nsi.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for withheld in ["NsiObjectSecurity"] {
            let ptr = crate::lookup("nsi.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn persistent_mask_validation_acl_overflow_and_memory_guards() {
        assert_eq!(retail_alloc_capacity(0), 10);
        assert_eq!(retail_alloc_capacity(80), 90);
        assert_eq!(retail_alloc_capacity(160), 180);
        assert_eq!(retail_alloc_capacity(u32::MAX), u32::MAX);
        assert_eq!(
            checked_alloc_bytes(0x2000_0000, 16),
            Err(ERROR_ARITHMETIC_OVERFLOW)
        );
        assert_eq!(checked_alloc_bytes(10, 16), Ok(160));

        let unknown_mod = NpiModuleId {
            length: size_of::<NpiModuleId>() as u16,
            _pad: 0,
            module_type: MIT_GUID,
            guid: GUID {
                data1: 0x1234_5678,
                data2: 0x9B1A,
                data3: 0x11D4,
                data4: [0x91, 0x23, 0x00, 0x50, 0x04, 0x77, 0x59, 0xBC],
            },
        };

        unsafe {
            let cmpt_key: u32 = 0x7a01_0001;
            let rw = [0u8; 16];
            let mask = [0xffu8; 16];

            // Bad action, null/unknown module, non-RW tables, wrong sizes.
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    99,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DEFAULT,
                    null(),
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DEFAULT,
                    &unknown_mod,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_NOT_SUPPORTED
            );
            for (m, t) in [
                (&NPI_MS_IPV4_MODULEID, NSI_IP_ICMPSTATS_TABLE),
                (&NPI_MS_NDIS_MODULEID, NSI_NDIS_INDEX_LUID_TABLE),
                (&NPI_MS_TCP_MODULEID, NSI_TCP_ALL_TABLE),
            ] {
                assert_eq!(
                    NsiSetAllPersistentParametersWithMask(
                        NSI_SET_DEFAULT,
                        m,
                        t,
                        (&cmpt_key as *const u32).cast(),
                        4,
                        rw.as_ptr().cast(),
                        mask.as_ptr().cast(),
                        16,
                    ),
                    ERROR_NOT_SUPPORTED
                );
            }
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    8,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    null(),
                    16,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Standard unprivileged token reaches ACL gate and fails ERROR_ACCESS_DENIED.
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_CREATE_OR_SET,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_ACCESS_DENIED
            );

            // Overlapping Get output buffers rejected.
            let mut overlap = [0xa5u8; 24];
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&cmpt_key as *const u32).cast(),
                    4,
                    overlap.as_mut_ptr().cast(),
                    overlap.as_mut_ptr().add(8).cast(),
                    16,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(overlap, [0xa5u8; 24]);

            // Enumerate rejects null count, bad flags, mismatched pointers/widths.
            let mut cnt: DWORD = 7;
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    2,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut cnt,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(cnt, 7);

            // Allocate rejects overlapping output slots and read-only output page.
            let mut slots = [0xa5u8; 32];
            let p_key = slots.as_mut_ptr().add(1).cast::<LPVOID>();
            let p_rw = slots.as_mut_ptr().add(9).cast::<LPVOID>();
            let p_mask = slots.as_mut_ptr().add(17).cast::<LPVOID>();
            let p_cnt = slots.as_mut_ptr().add(25).cast::<DWORD>();
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    p_key,
                    4,
                    p_key,
                    p_mask,
                    16,
                    p_cnt,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    p_key,
                    4,
                    p_rw,
                    null_mut(),
                    16,
                    p_cnt,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(slots, [0xa5u8; 32]);

            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot: u32 = 0;
            assert_ne!(
                VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    ro_page.cast(),
                    4,
                    p_rw,
                    p_mask,
                    16,
                    p_cnt,
                ),
                ERROR_NOACCESS
            );
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    ro_page.cast(),
                ),
                ERROR_NOACCESS
            );
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), 0);

            // Free handles NULLs and duplicate pointers safely.
            NsiFreePersistentDataWithMaskTable(null_mut(), null_mut(), null_mut());
            let dup = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
            assert!(!dup.is_null());
            NsiFreePersistentDataWithMaskTable(dup, dup, null_mut());
        }
    }

    #[test]
    fn persistent_mask_full_lifecycle_registry_round_trip_and_unaligned_buffers() {
        let _token = crate::advapi32::test_admin_token();
        let mut cleanup = CleanupValues::new();
        let v4_subkey = table_reg_subkey(&NPI_MS_IPV4_MODULEID.guid, NSI_IP_COMPARTMENT_TABLE);
        let ndis_subkey = table_reg_subkey(&NPI_MS_NDIS_MODULEID.guid, NSI_NDIS_IFINFO_TABLE);

        let key_a: u32 = 0x7b00_0001;
        let key_b: u32 = 0x7b00_0002;
        let ndis_key: u64 = 0x0006_0000_007b_0001;
        cleanup.track(v4_subkey.clone(), encode_hex_key(&key_a.to_le_bytes()));
        cleanup.track(v4_subkey.clone(), encode_hex_key(&key_b.to_le_bytes()));
        cleanup.track(v4_subkey.clone(), "zz_non_hex_ignored".to_string());
        cleanup.track(ndis_subkey, encode_hex_key(&ndis_key.to_le_bytes()));

        unsafe {
            // Ensure clean initial state for our private test keys.
            let _ = NsiSetAllPersistentParametersWithMask(
                NSI_SET_DELETE,
                &NPI_MS_IPV4_MODULEID,
                NSI_IP_COMPARTMENT_TABLE,
                (&key_a as *const u32).cast(),
                4,
                null(),
                null(),
                0,
            );
            let _ = NsiSetAllPersistentParametersWithMask(
                NSI_SET_DELETE,
                &NPI_MS_IPV4_MODULEID,
                NSI_IP_COMPARTMENT_TABLE,
                (&key_b as *const u32).cast(),
                4,
                null(),
                null(),
                0,
            );

            // Missing entries return table-specific not-found errors.
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                ),
                ERROR_NOT_FOUND
            );
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    (&ndis_key as *const u64).cast(),
                    8,
                    null_mut(),
                    null_mut(),
                    0,
                ),
                ERROR_FILE_NOT_FOUND
            );

            // 1. NSI_SET_CREATE_ONLY creates key_a with masked bits; repeat fails.
            let rw1: [u8; 16] = [
                0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44, 64, 0, 0, 0, 0xde, 0xad, 0xbe, 0xef,
            ];
            let mask1: [u8; 16] = [
                0x0f, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00,
                0x00, 0x00,
            ];
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_CREATE_ONLY,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    rw1.as_ptr().cast(),
                    mask1.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_CREATE_ONLY,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    rw1.as_ptr().cast(),
                    mask1.as_ptr().cast(),
                    16,
                ),
                ERROR_OBJECT_ALREADY_EXISTS
            );

            // 2. NSI_SET_CREATE_OR_SET merges additional bits using a 12-byte legacy width.
            let rw2: [u8; 12] = [0x50, 0x77, 0x00, 0x00, 0, 0, 0, 0, 99, 0, 0, 0];
            let mask2: [u8; 12] = [0xf0, 0xff, 0x00, 0x00, 0, 0, 0, 0, 0xff, 0, 0, 0];
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_CREATE_OR_SET,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    rw2.as_ptr().cast(),
                    mask2.as_ptr().cast(),
                    12,
                ),
                ERROR_SUCCESS
            );

            // Readback with unaligned buffers + sentinel bytes.
            let mut raw_rw = [0xa5u8; 18];
            let mut raw_mask = [0x5au8; 18];
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    raw_rw.as_mut_ptr().add(1).cast(),
                    raw_mask.as_mut_ptr().add(1).cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            assert_eq!((raw_rw[0], raw_rw[17]), (0xa5, 0xa5));
            assert_eq!((raw_mask[0], raw_mask[17]), (0x5a, 0x5a));
            assert_eq!(raw_rw[1], 0x5a); // (0x0a & !0xf0) | (0x50 & 0xf0)
            assert_eq!(raw_rw[2], 0x77);
            assert_eq!(raw_rw[3], 0xcc);
            assert_eq!(raw_rw[9], 99);
            assert_eq!(raw_mask[1], 0xff);
            assert_eq!(raw_mask[2], 0xff);
            assert_eq!(raw_mask[3], 0xff);
            assert_eq!(raw_mask[9], 0xff);
            assert_eq!(raw_mask[13], 0x00);

            // Cross-check the underlying guest registry value directly.
            let (reg_rw, reg_mask) = reg_read_entry(
                &v4_subkey,
                &encode_hex_key(&key_a.to_le_bytes()),
                16,
                ERROR_NOT_FOUND,
            )
            .expect("guest registry must hold persisted NSI value");
            assert_eq!(&reg_rw[..], &raw_rw[1..17]);
            assert_eq!(&reg_mask[..], &raw_mask[1..17]);

            // Insert second entry key_b + an unrelated non-hex registry value to verify skipping.
            let rw_b: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 0];
            let mask_b: [u8; 16] = [0xff, 0, 0, 0, 0, 0, 0, 0, 0xff, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_b as *const u32).cast(),
                    4,
                    rw_b.as_ptr().cast(),
                    mask_b.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            reg_write_entry(&v4_subkey, "zz_non_hex_ignored", &[1, 2], &[3, 4]).unwrap();

            // 3. Enumerate: count-only probe, short buffer (ERROR_MORE_DATA), full copy.
            let mut total: DWORD = 0;
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut total,
                ),
                ERROR_SUCCESS
            );
            assert!(total >= 2);

            let mut short_cnt: DWORD = 1;
            let mut short_key = [0u8; 4];
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    short_key.as_mut_ptr().cast(),
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut short_cnt,
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(short_cnt, 1);

            // 4. AllocateAndGet + Free with unaligned output slots.
            let mut out_raw = [0xa5u8; size_of::<LPVOID>() * 3 + size_of::<DWORD>() + 2];
            let p_keys = out_raw.as_mut_ptr().add(1).cast::<LPVOID>();
            let p_rws = out_raw
                .as_mut_ptr()
                .add(1 + size_of::<LPVOID>())
                .cast::<LPVOID>();
            let p_masks = out_raw
                .as_mut_ptr()
                .add(1 + size_of::<LPVOID>() * 2)
                .cast::<LPVOID>();
            let p_cnt = out_raw
                .as_mut_ptr()
                .add(1 + size_of::<LPVOID>() * 3)
                .cast::<DWORD>();
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    p_keys,
                    4,
                    p_rws,
                    p_masks,
                    16,
                    p_cnt,
                ),
                ERROR_SUCCESS
            );
            assert_eq!((out_raw[0], out_raw[out_raw.len() - 1]), (0xa5, 0xa5));
            let alloc_cnt = p_cnt.read_unaligned();
            assert_eq!(alloc_cnt, total);
            let k_ptr = p_keys.read_unaligned();
            let r_ptr = p_rws.read_unaligned();
            let m_ptr = p_masks.read_unaligned();
            assert!(!k_ptr.is_null() && !r_ptr.is_null() && !m_ptr.is_null());
            let expected_cap = retail_alloc_capacity(total) as usize;
            assert_eq!(HeapSize(GetProcessHeap(), 0, k_ptr), expected_cap * 4);
            assert_eq!(HeapSize(GetProcessHeap(), 0, r_ptr), expected_cap * 16);
            assert_eq!(HeapSize(GetProcessHeap(), 0, m_ptr), expected_cap * 16);

            let mut found_a = false;
            let mut found_b = false;
            for i in 0..alloc_cnt as usize {
                let k = k_ptr.cast::<u32>().add(i).read_unaligned();
                let rw_row = std::slice::from_raw_parts(r_ptr.cast::<u8>().add(i * 16), 16);
                let mask_row = std::slice::from_raw_parts(m_ptr.cast::<u8>().add(i * 16), 16);
                if k == key_a {
                    assert_eq!(rw_row[0], 0x5a);
                    assert_eq!(rw_row[8], 99);
                    assert_eq!(mask_row[0], 0xff);
                    found_a = true;
                } else if k == key_b {
                    assert_eq!(rw_row[8], 128);
                    assert_eq!(mask_row[8], 0xff);
                    found_b = true;
                }
            }
            assert!(found_a && found_b);
            NsiFreePersistentDataWithMaskTable(k_ptr, r_ptr, m_ptr);

            // Empty table (IPv6 compartment with no entries) still allocates slack buffers cleanly.
            let mut empty_k: LPVOID = null_mut();
            let mut empty_cnt: DWORD = 99;
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    &mut empty_k,
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut empty_cnt,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(empty_cnt, 0);
            assert!(!empty_k.is_null());
            NsiFreePersistentDataWithMaskTable(empty_k, null_mut(), null_mut());

            // 5. NSI_SET_RESET clears masked bits; clearing all remaining bits removes entry.
            let reset_part: [u8; 16] = [0x0f, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_RESET,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    null(),
                    reset_part.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            let mut after_rw = [0u8; 16];
            let mut after_mask = [0u8; 16];
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    after_rw.as_mut_ptr().cast(),
                    after_mask.as_mut_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(after_rw[0], 0x50);
            assert_eq!(after_mask[0], 0xf0);
            assert_eq!(after_rw[1], 0x00);
            assert_eq!(after_mask[1], 0x00);

            let reset_all = [0xffu8; 16];
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_RESET,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    null(),
                    reset_all.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_a as *const u32).cast(),
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                ),
                ERROR_NOT_FOUND
            );

            // 6. NSI_SET_DELETE deletes key_b once and returns ERROR_NOT_FOUND on repeat.
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DELETE,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_b as *const u32).cast(),
                    4,
                    null(),
                    null(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    NSI_SET_DELETE,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key_b as *const u32).cast(),
                    4,
                    null(),
                    null(),
                    0,
                ),
                ERROR_NOT_FOUND
            );
        }
    }
}
