//! Retail-verified guest-local `sechost.dll` exports replacing Wine 12 stub
//! declarations in `db/wine12_exports.tsv`.
//!
//! # Static verification summary
//! Verified via read-only `xcrun llvm-objdump -p -d -s` against the SHA-verified
//! Microsoft x64 `sechost.dll` reference binary
//! (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//! ImageBase `0x180000000`):
//!
//! - `FreeTransientObjectSecurityDescriptor` (ord `#1107`, RVA `0x1fef0`):
//!   `VOID WINAPI FreeTransientObjectSecurityDescriptor(PSECURITY_DESCRIPTOR)`.
//!   Null-safe wrapper calling `ntdll!RtlFreeHeap(PEB->ProcessHeap, 0, sd)`.
//! - `QueryTransientObjectSecurityDescriptor` (ord `#1215`, RVA `0x1f7f0`;
//!   helpers `0x18001fc04`, `0x18001f994`, `0x180031ad4`, `0x180047d20`):
//!   `NTSTATUS WINAPI QueryTransientObjectSecurityDescriptor(ULONG ObjectType,
//!   LPCWSTR ObjectName, PSECURITY_DESCRIPTOR *SecurityDescriptor)`.
//!   Maps `ObjectType` (`0..=6`, `8..=12`; `7` and `> 12` rejected with
//!   `STATUS_INVALID_PARAMETER`) to escaped `\\.\<Kind>\` prefix, `%5C`-escapes
//!   backslashes in `ObjectName`, opens
//!   `\REGISTRY\MACHINE\Software\Microsoft\SecurityManager\TransientObjects\<key>`
//!   via `ntdll!NtOpenKey`, queries `"SecurityDescriptor"` (`KeyValuePartialInformation`),
//!   and materializes a `ProcessHeap`-allocated self-relative security descriptor
//!   from `REG_BINARY` or `%s`-expanded `REG_SZ` SDDL (replacing `%s` with the
//!   current effective token's user SID string). `{Capability}` license-backed
//!   `REG_SZ` templates return `STATUS_NOT_SUPPORTED` without faking host
//!   license policy.
//! - `BuildSecurityDescriptorForSharingAccess` (ord `#1020`, RVA `0x26770`) and
//!   `BuildSecurityDescriptorForSharingAccessEx` (ord `#1021`, RVA `0x26790`;
//!   helpers `0x180027c68`, `0x1800315ac`, `0x18003195c`, `0x1800319dc`):
//!   `NTSTATUS WINAPI BuildSecurityDescriptorForSharingAccessEx(HANDLE TargetToken,
//!   HANDLE SourceToken, ACCESS_MASK AccessMask, ULONG MandatoryPolicy,
//!   PSECURITY_DESCRIPTOR *SecurityDescriptor)`.
//!   Non-Ex forwards with `MandatoryPolicy = 0`. Queries `TokenUser`,
//!   `TokenIsAppContainer`/`TokenAppContainerSid`, and (when `MandatoryPolicy != 0`)
//!   `TokenIntegrityLevel` on both tokens (falling back to current process token
//!   when `SourceToken == NULL`), constructs the `ProcessHeap`-allocated
//!   self-relative SD with owner = source user, DACL granting `GENERIC_ALL` to
//!   source user/AppContainer and `S-1-5-18` plus `AccessMask` to distinct target
//!   user/AppContainer, and optional mandatory-label SACL at
//!   `min(source_il, target_il)`. On negative `NTSTATUS`, also sets `LastError`
//!   via `RtlNtStatusToDosError`.
//! - `LocalGetConditionForString` (ord `#1144`, RVA `0x153d0`, 9 args, Win32
//!   `DWORD`): compiles parenthesized MS-DTYP 2.4.4.17 / 2.5.1.3 conditional ACE
//!   expressions into `LocalAlloc(LPTR)` `"artx"` postfix bytecode, writes
//!   `*EndPtr`, `*Condition`, `*ConditionLength`, supports `%XXXX` attribute
//!   decoding and caller-supplied `RootDomainSid`/`DomainSid` aliases.
//! - `LocalGetStringForCondition` (ord `#1147`, RVA `0x29350`, 7 args, Win32
//!   `DWORD`; shared helper `0x18001c5f4`, operator table `0x180071300`):
//!   decompiles `"artx"` postfix bytecode into a `LocalAlloc(LPTR)` canonical
//!   parenthesized UTF-16 SDDL condition string with `%XXXX` attribute encoding
//!   and caller-supplied `RootDomainSid`/`DomainSid` SID aliasing.
//! - `LocalGetReferencedTokenTypesForCondition` (ord `#1145`, RVA `0x30550`,
//!   3 args, Win32 `DWORD`): validates `"artx"` bytecode via the same walker and
//!   ORs referenced token type flags (`0x1` `@USER.`, `0x2` `@RESOURCE.`, `0x4`
//!   `@DEVICE.` / `Device_Member_of*`, `0x8` `@TOKEN.`) into optional
//!   `*ReferencedTokenTypes`.
//!
//! # Scope and limits
//! - Strictly guest-local: uses existing `ntdll`, `advapi32`, and
//!   `kernel32::memory` providers; performs zero host policy, license-store,
//!   network, or Active Directory domain queries.
//! - `{Capability}` license-backed templates in `QueryTransientObjectSecurityDescriptor`
//!   return `STATUS_NOT_SUPPORTED` (`0xC00000BB`) because no host licensing
//!   service exists in the guest.
//! - None of the 7 exports accept guest callback function pointers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32;
use crate::kernel32::memory;
use crate::ntdll::{
    self, NtClose, NtOpenKey, NtOpenProcessTokenEx, NtQueryInformationToken, NtQueryValueKey,
    RtlAbsoluteToSelfRelativeSD, RtlAddAccessAllowedAce, RtlAddMandatoryAce, RtlAllocateHeap,
    RtlCreateAcl, RtlCreateSecurityDescriptor, RtlFreeHeap, RtlLengthSecurityDescriptor,
    RtlSetDaclSecurityDescriptor, RtlSetOwnerSecurityDescriptor, RtlSetSaclSecurityDescriptor,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use crate::teb;
use crate::types::err::{
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NONE_MAPPED, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_SUCCESS,
};
use crate::types::{FALSE, HANDLE, LPCWSTR, LPWSTR, NTSTATUS};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::LazyLock;

const ERROR_INVALID_ACE_CONDITION: u32 = 805; // 0x325
const ERROR_STACK_OVERFLOW: u32 = 1001; // 0x3e9
const ERROR_INVALID_SID: u32 = 1337; // 0x539
const ERROR_INVALID_ACL: u32 = 1336; // 0x538

const STATUS_INVALID_TRANSIENT_SD: NTSTATUS = 0xC000_090Bu32 as i32;

const LPTR: u32 = 0x0040;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const TOKEN_QUERY: u32 = 0x0008;
const KEY_VALUE_PARTIAL_INFORMATION: u32 = 2;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const ACL_REVISION: u32 = 2;
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u32 = 0x11;

const MAX_WIDE_UNITS: usize = 32_768;
const MAX_CONDITION_BYTES: usize = 256 * 1024;
const MAX_STACK_DEPTH: usize = 255;

const TRANSIENT_BASE_KEY: &str =
    "\\REGISTRY\\MACHINE\\Software\\Microsoft\\SecurityManager\\TransientObjects\\";

const LOCAL_SYSTEM_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

#[repr(C)]
#[allow(dead_code)]
struct ObjectAttributes {
    length: u32,
    _pad0: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    _pad1: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

fn transient_object_prefix(object_type: u32) -> Option<&'static str> {
    match object_type {
        0 => Some("%5C%5C.%5CMutex%5C"),
        1 => Some("%5C%5C.%5CEvent%5C"),
        2 => Some("%5C%5C.%5CSemaphore%5C"),
        3 => Some("%5C%5C.%5CWaitableTimer%5C"),
        4 => Some("%5C%5C.%5CJobObject%5C"),
        5 => Some("%5C%5C.%5CFileMapping%5C"),
        6 => Some("%5C%5C.%5CNamedPipe%5C"),
        // 7 is explicitly rejected by retail sechost!0x18001fcba..0x18001fcbc.
        8 => Some("%5C%5C.%5CAlpcPort%5C"),
        9 => Some("%5C%5C.%5CRpc%5C"),
        10 => Some("%5C%5C.%5CWnf%5C"),
        11 => Some("%5C%5C.%5CTemplate%5C"),
        12 => Some("%5C%5C.%5CPrivate%5C"),
        _ => None,
    }
}

unsafe fn read_guest_wide_units(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = memory::read_terminated_bytes::<2>(ptr as usize, max_units)?;
    Ok(raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}

unsafe fn write_guest_ptr(dst: *mut *mut c_void, val: *mut c_void) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = (val as usize).to_le_bytes();
    memory::write_guest_io_bytes(dst.cast(), &bytes).map_err(|_| ERROR_NOACCESS)
}

unsafe fn write_guest_u32(dst: *mut u32, val: u32) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    memory::write_guest_io_bytes(dst.cast(), &val.to_le_bytes()).map_err(|_| ERROR_NOACCESS)
}

unsafe fn read_guest_u32(src: *const u32) -> Result<u32, u32> {
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut buf = [0u8; 4];
    memory::read_guest_io_bytes(src.cast(), &mut buf).map_err(|_| ERROR_NOACCESS)?;
    Ok(u32::from_le_bytes(buf))
}

unsafe fn read_guest_sid(ptr: *const u8) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut hdr = [0u8; 8];
    memory::read_guest_io_bytes(ptr, &mut hdr).map_err(|_| ERROR_NOACCESS)?;
    if hdr[0] != 1 || hdr[1] > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let len = 8 + usize::from(hdr[1]) * 4;
    let mut sid = vec![0u8; len];
    memory::read_guest_io_bytes(ptr, &mut sid).map_err(|_| ERROR_NOACCESS)?;
    if sid[0] != 1 || sid[1] != hdr[1] {
        return Err(ERROR_INVALID_SID);
    }
    Ok(sid)
}

unsafe fn alloc_process_heap_copy(bytes: &[u8]) -> Result<*mut c_void, NTSTATUS> {
    let heap = memory::GetProcessHeap();
    let ptr = RtlAllocateHeap(heap, 0, bytes.len());
    if ptr.is_null() {
        return Err(STATUS_NO_MEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
    }
    Ok(ptr)
}

unsafe fn alloc_local_copy(bytes: &[u8]) -> Result<*mut u8, u32> {
    let ptr = memory::LocalAlloc(LPTR, bytes.len()) as *mut u8;
    if ptr.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    }
    Ok(ptr)
}

unsafe fn alloc_local_wide(units: &[u16]) -> Result<LPWSTR, u32> {
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let ptr = memory::LocalAlloc(LPTR, byte_len) as LPWSTR;
    if ptr.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        ptr.add(i).write_unaligned(u);
    }
    ptr.add(units.len()).write_unaligned(0);
    Ok(ptr)
}

// ---------------------------------------------------------------------------
// Transient object security descriptors
// ---------------------------------------------------------------------------

/// `sechost.dll!FreeTransientObjectSecurityDescriptor` (ord `#1107`, RVA `0x1fef0`).
pub unsafe extern "win64" fn FreeTransientObjectSecurityDescriptor(sd: *mut c_void) {
    if !sd.is_null() {
        let _ = RtlFreeHeap(memory::GetProcessHeap(), 0, sd);
    }
}

unsafe fn query_token_user_sid(token: HANDLE) -> Result<Vec<u8>, NTSTATUS> {
    let mut needed = 0u32;
    let probe = NtQueryInformationToken(token, 1, null_mut(), 0, &mut needed);
    if probe != STATUS_BUFFER_TOO_SMALL {
        return Err(if probe < 0 {
            probe
        } else {
            STATUS_UNSUCCESSFUL
        });
    }
    if needed < 24 || needed > 4096 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned = 0u32;
    let st = NtQueryInformationToken(token, 1, buf.as_mut_ptr(), needed, &mut returned);
    if st < 0 {
        return Err(st);
    }
    let sid_ptr = (buf.as_ptr() as *const *const u8).read_unaligned();
    if sid_ptr.is_null() || advapi32::IsValidSid(sid_ptr) == FALSE {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let len = advapi32::GetLengthSid(sid_ptr) as usize;
    if len < 8 || len > 68 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut sid = vec![0u8; len];
    std::ptr::copy_nonoverlapping(sid_ptr, sid.as_mut_ptr(), len);
    Ok(sid)
}

unsafe fn query_token_appcontainer_sid(token: HANDLE) -> Result<Option<Vec<u8>>, NTSTATUS> {
    let mut is_ac = 0u32;
    let mut returned = 0u32;
    let st = NtQueryInformationToken(
        token,
        29,
        (&mut is_ac as *mut u32).cast::<u8>(),
        4,
        &mut returned,
    );
    if st < 0 {
        return Err(st);
    }
    if is_ac == 0 {
        return Ok(None);
    }
    let mut needed = 0u32;
    let probe = NtQueryInformationToken(token, 31, null_mut(), 0, &mut needed);
    if probe != STATUS_BUFFER_TOO_SMALL {
        return Err(if probe < 0 {
            probe
        } else {
            STATUS_UNSUCCESSFUL
        });
    }
    if needed < 8 || needed > 4096 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut buf = vec![0u8; needed as usize];
    let st = NtQueryInformationToken(token, 31, buf.as_mut_ptr(), needed, &mut returned);
    if st < 0 {
        return Err(st);
    }
    let sid_ptr = (buf.as_ptr() as *const *const u8).read_unaligned();
    if sid_ptr.is_null() {
        return Ok(None);
    }
    if advapi32::IsValidSid(sid_ptr) == FALSE {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let len = advapi32::GetLengthSid(sid_ptr) as usize;
    if len < 8 || len > 68 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut sid = vec![0u8; len];
    std::ptr::copy_nonoverlapping(sid_ptr, sid.as_mut_ptr(), len);
    Ok(Some(sid))
}

unsafe fn query_token_integrity_rid(token: HANDLE) -> Result<u32, NTSTATUS> {
    let mut needed = 0u32;
    let probe = NtQueryInformationToken(token, 25, null_mut(), 0, &mut needed);
    if probe != STATUS_BUFFER_TOO_SMALL {
        return Err(if probe < 0 {
            probe
        } else {
            STATUS_UNSUCCESSFUL
        });
    }
    if needed < 24 || needed > 4096 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned = 0u32;
    let st = NtQueryInformationToken(token, 25, buf.as_mut_ptr(), needed, &mut returned);
    if st < 0 {
        return Err(st);
    }
    let sid_ptr = (buf.as_ptr() as *const *const u8).read_unaligned();
    if sid_ptr.is_null() || advapi32::IsValidSid(sid_ptr) == FALSE {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let count = sid_ptr.add(1).read();
    if count == 0 || count > 15 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let last_offset = 8 + usize::from(count - 1) * 4;
    Ok(sid_ptr.add(last_offset).cast::<u32>().read_unaligned())
}

fn replace_percent_s(template: &[u16], replacement: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(template.len());
    let mut i = 0;
    while i < template.len() {
        if i + 1 < template.len() && template[i] == b'%' as u16 && template[i + 1] == b's' as u16 {
            out.extend_from_slice(replacement);
            i += 2;
        } else {
            out.push(template[i]);
            i += 1;
        }
    }
    out
}

/// `sechost.dll!QueryTransientObjectSecurityDescriptor` (ord `#1215`, RVA `0x1f7f0`).
pub unsafe extern "win64" fn QueryTransientObjectSecurityDescriptor(
    object_type: u32,
    object_name: LPCWSTR,
    security_descriptor: *mut *mut c_void,
) -> NTSTATUS {
    if object_name.is_null() || security_descriptor.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(security_descriptor as usize, 8, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(prefix) = transient_object_prefix(object_type) else {
        return STATUS_INVALID_PARAMETER;
    };
    let name_units = match read_guest_wide_units(object_name, MAX_WIDE_UNITS) {
        Ok(u) => u,
        Err(ERROR_NOACCESS) => return STATUS_ACCESS_VIOLATION,
        Err(_) => return STATUS_INVALID_PARAMETER,
    };

    // Build `\REGISTRY\MACHINE\Software\Microsoft\SecurityManager\TransientObjects\<prefix><escaped>`.
    let mut key_units: Vec<u16> = TRANSIENT_BASE_KEY
        .encode_utf16()
        .chain(prefix.encode_utf16())
        .collect();
    for &u in &name_units {
        if u == b'\\' as u16 {
            key_units.extend_from_slice(&[b'%' as u16, b'5' as u16, b'C' as u16]);
        } else {
            key_units.push(u);
        }
    }
    let byte_len = match key_units
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
    {
        Some(n) if n <= u16::MAX - 2 => n,
        _ => return STATUS_INVALID_PARAMETER,
    };
    key_units.push(0);

    let key_us = UNICODE_STRING {
        len: byte_len,
        max: byte_len + 2,
        buf: key_units.as_mut_ptr(),
    };
    let oa = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        _pad0: 0,
        root_directory: null_mut(),
        object_name: &key_us,
        attributes: OBJ_CASE_INSENSITIVE,
        _pad1: 0,
        security_descriptor: null(),
        security_quality_of_service: null(),
    };

    let mut key_handle: HANDLE = null_mut();
    let st = NtOpenKey(
        &mut key_handle,
        GENERIC_READ,
        (&oa as *const ObjectAttributes).cast(),
    );
    if st < 0 {
        return st;
    }

    let mut val_units: Vec<u16> = "SecurityDescriptor".encode_utf16().collect();
    let val_bytes = (val_units.len() * 2) as u16;
    val_units.push(0);
    let val_us = UNICODE_STRING {
        len: val_bytes,
        max: val_bytes + 2,
        buf: val_units.as_mut_ptr(),
    };

    let mut probe_buf = [0u8; 16];
    let mut result_len = 0u32;
    let probe = NtQueryValueKey(
        key_handle,
        &val_us,
        KEY_VALUE_PARTIAL_INFORMATION,
        probe_buf.as_mut_ptr(),
        probe_buf.len() as u32,
        &mut result_len,
    );
    if probe >= 0 {
        // Retail 0x18001fb3f: data <= 4 bytes fits in the 16-byte probe and is rejected.
        let _ = NtClose(key_handle);
        return STATUS_INVALID_TRANSIENT_SD;
    }
    if probe != STATUS_BUFFER_OVERFLOW && probe != STATUS_BUFFER_TOO_SMALL {
        let _ = NtClose(key_handle);
        return probe;
    }
    if result_len < 12 || result_len as usize > MAX_CONDITION_BYTES {
        let _ = NtClose(key_handle);
        return STATUS_INVALID_TRANSIENT_SD;
    }

    let mut info_buf = vec![0u8; result_len as usize];
    let st = NtQueryValueKey(
        key_handle,
        &val_us,
        KEY_VALUE_PARTIAL_INFORMATION,
        info_buf.as_mut_ptr(),
        result_len,
        &mut result_len,
    );
    let _ = NtClose(key_handle);
    if st < 0 {
        return st;
    }

    let val_type = u32::from_le_bytes(info_buf[4..8].try_into().unwrap());
    let data_len = u32::from_le_bytes(info_buf[8..12].try_into().unwrap()) as usize;
    let Some(data) = info_buf.get(12..12 + data_len) else {
        return STATUS_INVALID_TRANSIENT_SD;
    };

    match val_type {
        REG_BINARY => {
            if advapi32::descriptor::valid_relative(data.as_ptr(), data_len as u32, 0) == 0 {
                return STATUS_INVALID_TRANSIENT_SD;
            }
            let heap_sd = match alloc_process_heap_copy(data) {
                Ok(p) => p,
                Err(e) => return e,
            };
            if write_guest_ptr(security_descriptor, heap_sd).is_err() {
                FreeTransientObjectSecurityDescriptor(heap_sd);
                return STATUS_ACCESS_VIOLATION;
            }
            STATUS_SUCCESS
        }
        REG_SZ => {
            if data.len() < 2 || data.len() % 2 != 0 {
                return STATUS_INVALID_TRANSIENT_SD;
            }
            let mut units: Vec<u16> = data
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            if units.is_empty() || units.contains(&0) {
                return STATUS_INVALID_TRANSIENT_SD;
            }
            if units[0] == b'{' as u16 {
                // Retail 0x18001f8bc..0x18001f911: `{Capability}` templates consult
                // Windows `Security-System-Capability-*` license values via
                // `NtQueryLicenseValue`. Malformed braces fail with 0xC000090B;
                // well-formed license templates honestly return STATUS_NOT_SUPPORTED.
                if !units.contains(&(b'}' as u16)) {
                    return STATUS_INVALID_TRANSIENT_SD;
                }
                return STATUS_NOT_SUPPORTED;
            }

            // Expand `%s` placeholders with the current effective token's user SID string.
            let effective_token = (-6isize) as HANDLE;
            let user_sid = match query_token_user_sid(effective_token) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let mut user_sid_w: LPWSTR = null_mut();
            if advapi32::ConvertSidToStringSidW(user_sid.as_ptr(), &mut user_sid_w) == FALSE
                || user_sid_w.is_null()
            {
                return STATUS_UNSUCCESSFUL;
            }
            let sid_units = match read_guest_wide_units(user_sid_w, 256) {
                Ok(u) => {
                    memory::LocalFree(user_sid_w.cast());
                    u
                }
                Err(_) => {
                    memory::LocalFree(user_sid_w.cast());
                    return STATUS_UNSUCCESSFUL;
                }
            };

            let mut expanded = replace_percent_s(&units, &sid_units);
            expanded.push(0);

            let mut local_sd: *mut c_void = null_mut();
            let mut sd_len = 0u32;
            if advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                expanded.as_ptr(),
                1,
                &mut local_sd,
                &mut sd_len,
            ) == FALSE
                || local_sd.is_null()
                || sd_len == 0
            {
                return STATUS_UNSUCCESSFUL;
            }
            let sd_slice = std::slice::from_raw_parts(local_sd.cast::<u8>(), sd_len as usize);
            let copied = alloc_process_heap_copy(sd_slice);
            memory::LocalFree(local_sd);
            let heap_sd = match copied {
                Ok(p) => p,
                Err(e) => return e,
            };
            if write_guest_ptr(security_descriptor, heap_sd).is_err() {
                FreeTransientObjectSecurityDescriptor(heap_sd);
                return STATUS_ACCESS_VIOLATION;
            }
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_TRANSIENT_SD,
    }
}

// ---------------------------------------------------------------------------
// Sharing access security descriptor builders
// ---------------------------------------------------------------------------

fn finish_sharing_status(status: NTSTATUS) -> NTSTATUS {
    if status < 0 {
        teb::set_last_error(ntdll::ntstatus_to_win32(status as u32));
    }
    status
}

/// `sechost.dll!BuildSecurityDescriptorForSharingAccess` (ord `#1020`, RVA `0x26770`).
pub unsafe extern "win64" fn BuildSecurityDescriptorForSharingAccess(
    target_token: HANDLE,
    source_token: HANDLE,
    access_mask: u32,
    security_descriptor: *mut *mut c_void,
) -> NTSTATUS {
    BuildSecurityDescriptorForSharingAccessEx(
        target_token,
        source_token,
        access_mask,
        0,
        security_descriptor,
    )
}

/// `sechost.dll!BuildSecurityDescriptorForSharingAccessEx` (ord `#1021`, RVA `0x26790`).
pub unsafe extern "win64" fn BuildSecurityDescriptorForSharingAccessEx(
    target_token: HANDLE,
    source_token: HANDLE,
    access_mask: u32,
    mandatory_policy: u32,
    security_descriptor: *mut *mut c_void,
) -> NTSTATUS {
    if target_token.is_null() || access_mask == 0 || security_descriptor.is_null() {
        return finish_sharing_status(STATUS_INVALID_PARAMETER);
    }
    if write_guest_ptr(security_descriptor, null_mut()).is_err() {
        return finish_sharing_status(STATUS_ACCESS_VIOLATION);
    }

    let target_user = match query_token_user_sid(target_token) {
        Ok(s) => s,
        Err(st) => return finish_sharing_status(st),
    };
    let target_ac = match query_token_appcontainer_sid(target_token) {
        Ok(s) => s,
        Err(st) => return finish_sharing_status(st),
    };

    let mut owned_source: HANDLE = null_mut();
    let effective_source = if source_token.is_null() {
        let st = NtOpenProcessTokenEx((-1isize) as HANDLE, TOKEN_QUERY, 0, &mut owned_source);
        if st < 0 {
            return finish_sharing_status(st);
        }
        owned_source
    } else {
        source_token
    };

    let result = build_sharing_sd_inner(
        target_token,
        effective_source,
        &target_user,
        target_ac.as_deref(),
        access_mask,
        mandatory_policy,
        security_descriptor,
    );

    if !owned_source.is_null() {
        let _ = NtClose(owned_source);
    }
    finish_sharing_status(result)
}

unsafe fn build_sharing_sd_inner(
    target_token: HANDLE,
    source_token: HANDLE,
    target_user: &[u8],
    target_ac: Option<&[u8]>,
    access_mask: u32,
    mandatory_policy: u32,
    security_descriptor: *mut *mut c_void,
) -> NTSTATUS {
    let source_user = match query_token_user_sid(source_token) {
        Ok(s) => s,
        Err(st) => return st,
    };
    let source_ac = match query_token_appcontainer_sid(source_token) {
        Ok(s) => s,
        Err(st) => return st,
    };

    // Retail 0x180026876..0x1800268c5: `same_identity` is true only when user SIDs
    // match AND both tokens carry matching non-null AppContainer SIDs.
    let same_ac_identity = target_user == source_user.as_slice()
        && matches!((target_ac, source_ac.as_deref()), (Some(a), Some(b)) if a == b);

    let mut sacl_buf: Option<Vec<u8>> = None;
    let mut il_equal = true;

    if mandatory_policy != 0 {
        let src_il = match query_token_integrity_rid(source_token) {
            Ok(v) => v,
            Err(st) => return st,
        };
        let tgt_il = match query_token_integrity_rid(target_token) {
            Ok(v) => v,
            Err(st) => return st,
        };
        il_equal = src_il == tgt_il;
        let min_il = src_il.min(tgt_il);
        let mut label_sid = [0u8; 12];
        label_sid[0] = 1;
        label_sid[1] = 1;
        label_sid[7] = 16; // SECURITY_MANDATORY_LABEL_AUTHORITY
        label_sid[8..12].copy_from_slice(&min_il.to_le_bytes());

        let sacl_size = label_sid.len() + 16;
        let mut sacl = vec![0u8; sacl_size];
        let st = RtlCreateAcl(sacl.as_mut_ptr(), sacl_size as u32, ACL_REVISION);
        if st < 0 {
            return st;
        }
        // Note: win32-rt's RtlAddMandatoryAce takes (acl, rev, flags, policy, kind, sid).
        let st = RtlAddMandatoryAce(
            sacl.as_mut_ptr(),
            ACL_REVISION,
            0,
            mandatory_policy,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            label_sid.as_ptr(),
        );
        if st < 0 {
            return st;
        }
        sacl_buf = Some(sacl);
    }

    if il_equal && same_ac_identity {
        return STATUS_SUCCESS;
    }

    // Retail helper 0x1800315ac: construct absolute SD -> DACL + optional SACL + Owner -> self-relative SD.
    let add_system = source_user.as_slice() != LOCAL_SYSTEM_SID;
    let add_target_user = target_user != LOCAL_SYSTEM_SID && target_user != source_user.as_slice();

    let mut dacl_size: usize = 8 + (8 + source_user.len());
    if let Some(ref ac) = source_ac {
        dacl_size += 8 + ac.len();
    }
    if add_system {
        dacl_size += 8 + LOCAL_SYSTEM_SID.len();
    }
    if add_target_user {
        dacl_size += 8 + target_user.len();
    }
    if let Some(ac) = target_ac {
        dacl_size += 8 + ac.len();
    }

    let mut dacl = vec![0u8; dacl_size];
    let st = RtlCreateAcl(dacl.as_mut_ptr(), dacl_size as u32, ACL_REVISION);
    if st < 0 {
        return st;
    }
    let st = RtlAddAccessAllowedAce(
        dacl.as_mut_ptr(),
        ACL_REVISION,
        GENERIC_ALL,
        source_user.as_ptr(),
    );
    if st < 0 {
        return st;
    }
    if let Some(ref ac) = source_ac {
        let st = RtlAddAccessAllowedAce(dacl.as_mut_ptr(), ACL_REVISION, GENERIC_ALL, ac.as_ptr());
        if st < 0 {
            return st;
        }
    }
    if add_system {
        let st = RtlAddAccessAllowedAce(
            dacl.as_mut_ptr(),
            ACL_REVISION,
            GENERIC_ALL,
            LOCAL_SYSTEM_SID.as_ptr(),
        );
        if st < 0 {
            return st;
        }
    }
    if add_target_user {
        let st = RtlAddAccessAllowedAce(
            dacl.as_mut_ptr(),
            ACL_REVISION,
            access_mask,
            target_user.as_ptr(),
        );
        if st < 0 {
            return st;
        }
    }
    if let Some(ac) = target_ac {
        let st = RtlAddAccessAllowedAce(dacl.as_mut_ptr(), ACL_REVISION, access_mask, ac.as_ptr());
        if st < 0 {
            return st;
        }
    }

    let mut abs_sd = [0u8; 40];
    let st = RtlCreateSecurityDescriptor(abs_sd.as_mut_ptr(), 1);
    if st < 0 {
        return st;
    }
    let st = RtlSetDaclSecurityDescriptor(abs_sd.as_mut_ptr(), 1, dacl.as_ptr(), 0);
    if st < 0 {
        return st;
    }
    if let Some(ref sacl) = sacl_buf {
        let st = RtlSetSaclSecurityDescriptor(abs_sd.as_mut_ptr(), 1, sacl.as_ptr(), 0);
        if st < 0 {
            return st;
        }
    }
    let st = RtlSetOwnerSecurityDescriptor(abs_sd.as_mut_ptr(), source_user.as_ptr(), 0);
    if st < 0 {
        return st;
    }

    let mut rel_len = RtlLengthSecurityDescriptor(abs_sd.as_ptr());
    if rel_len < 20 {
        return STATUS_UNSUCCESSFUL;
    }
    let rel_ptr = RtlAllocateHeap(memory::GetProcessHeap(), 0, rel_len as usize);
    if rel_ptr.is_null() {
        return STATUS_NO_MEMORY;
    }
    let st = RtlAbsoluteToSelfRelativeSD(abs_sd.as_ptr(), rel_ptr.cast::<u8>(), &mut rel_len);
    if st < 0 {
        FreeTransientObjectSecurityDescriptor(rel_ptr);
        return st;
    }
    if write_guest_ptr(security_descriptor, rel_ptr).is_err() {
        FreeTransientObjectSecurityDescriptor(rel_ptr);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

// ---------------------------------------------------------------------------
// SDDL Conditional ACE bytecode compiler & decompiler
// ---------------------------------------------------------------------------

// Domain- and forest-root-relative SDDL 2-letter aliases (matches advapi32/sddl.rs).
const DOMAIN_RIDS: &[(&str, u32)] = &[
    ("LA", 500),
    ("LG", 501),
    ("DA", 512),
    ("DU", 513),
    ("DG", 514),
    ("DC", 515),
    ("DD", 516),
    ("CA", 517),
    ("PA", 520),
    ("CN", 522),
    ("KA", 526),
    ("RS", 553),
];
const ROOT_RIDS: &[(&str, u32)] = &[("RO", 498), ("SA", 518), ("EA", 519), ("EK", 527)];

// Well-known fixed SDDL 2-letter aliases mapped to WELL_KNOWN_SID_TYPE.
const WELL_KNOWN_ALIASES: &[(&str, u32)] = &[
    ("WD", 1),
    ("CO", 3),
    ("CG", 4),
    ("OW", 71),
    ("NU", 9),
    ("IU", 11),
    ("SU", 12),
    ("AN", 13),
    ("ED", 15),
    ("PS", 16),
    ("AU", 17),
    ("RC", 18),
    ("SY", 22),
    ("LS", 23),
    ("NS", 24),
    ("BA", 26),
    ("BU", 27),
    ("BG", 28),
    ("PU", 29),
    ("AO", 30),
    ("SO", 31),
    ("PO", 32),
    ("BO", 33),
    ("RE", 34),
    ("RU", 35),
    ("RD", 36),
    ("NO", 37),
    ("LW", 66),
    ("ME", 67),
    ("HI", 68),
    ("SI", 69),
    ("AC", 84),
];

static WELL_KNOWN_SIDS: LazyLock<Vec<(&'static str, Vec<u8>)>> = LazyLock::new(|| {
    WELL_KNOWN_ALIASES
        .iter()
        .filter_map(|&(alias, kind)| unsafe {
            let mut buf = [0u8; 68];
            let mut len = buf.len() as u32;
            if advapi32::CreateWellKnownSid(kind, null(), buf.as_mut_ptr(), &mut len) != FALSE {
                Some((alias, buf[..len as usize].to_vec()))
            } else {
                None
            }
        })
        .collect()
});

#[derive(Default)]
struct DomainContext {
    root: Option<Vec<u8>>,
    domain: Option<Vec<u8>>,
}

unsafe fn read_optional_sid(ptr: *const u8) -> Result<Option<Vec<u8>>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    Ok(Some(read_guest_sid(ptr)?))
}

unsafe fn resolve_sddl_sid(text: &str, domains: &DomainContext) -> Result<Vec<u8>, u32> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ERROR_INVALID_ACL);
    }
    if text.len() == 2 {
        for (aliases, base) in [(DOMAIN_RIDS, &domains.domain), (ROOT_RIDS, &domains.root)] {
            if let Some(&(_, rid)) = aliases
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(text))
            {
                let mut sid = base.clone().ok_or(ERROR_NONE_MAPPED)?;
                if sid[1] >= 15 {
                    return Err(ERROR_INVALID_SID);
                }
                sid[1] += 1;
                sid.extend_from_slice(&rid.to_le_bytes());
                return Ok(sid);
            }
        }
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let mut sid_ptr: *mut c_void = null_mut();
    if advapi32::ConvertStringSidToSidW(wide.as_ptr(), &mut sid_ptr) == FALSE || sid_ptr.is_null() {
        return Err(ERROR_INVALID_ACL);
    }
    let len = advapi32::GetLengthSid(sid_ptr.cast::<u8>()) as usize;
    let bytes = std::slice::from_raw_parts(sid_ptr.cast::<u8>(), len).to_vec();
    memory::LocalFree(sid_ptr);
    Ok(bytes)
}

unsafe fn format_sddl_sid(sid: &[u8], domains: &DomainContext) -> Result<String, u32> {
    if sid.len() < 8
        || sid.len() > 68
        || sid[0] != 1
        || sid[1] > 15
        || sid.len() != 8 + usize::from(sid[1]) * 4
    {
        return Err(ERROR_INVALID_ACL);
    }
    if let Some((alias, _)) = WELL_KNOWN_SIDS
        .iter()
        .find(|(_, bytes)| bytes.as_slice() == sid)
    {
        return Ok((*alias).to_string());
    }
    for (aliases, base) in [(DOMAIN_RIDS, &domains.domain), (ROOT_RIDS, &domains.root)] {
        if let Some(base) = base {
            if sid.len() == base.len() + 4 && sid[2..base.len()] == base[2..] {
                let rid = u32::from_le_bytes(sid[base.len()..].try_into().unwrap());
                if let Some(&(alias, _)) = aliases.iter().find(|(_, r)| *r == rid) {
                    return Ok(alias.to_string());
                }
            }
        }
    }
    let mut out_w: LPWSTR = null_mut();
    if advapi32::ConvertSidToStringSidW(sid.as_ptr(), &mut out_w) == FALSE || out_w.is_null() {
        return Err(ERROR_INVALID_ACL);
    }
    let units = read_guest_wide_units(out_w, 256);
    memory::LocalFree(out_w.cast());
    let units = units.map_err(|_| ERROR_INVALID_ACL)?;
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_ACL)
}

// Retail sechost!0x1800304c8 / 0x180081b10: attribute chars that do NOT need `%XXXX` encoding.
const UNESCAPED_ATTR_PUNCT: &[u8] = b"#$'*+-./:;?@[\\]^_`{}~";

fn attr_unit_needs_escape(u: u16) -> bool {
    if u >= 0x7f {
        return true;
    }
    let b = u as u8;
    !(b.is_ascii_alphanumeric() || UNESCAPED_ATTR_PUNCT.contains(&b))
}

fn encode_attribute_name(utf16_bytes: &[u8]) -> Result<Vec<u16>, u32> {
    if utf16_bytes.len() % 2 != 0 {
        return Err(ERROR_INVALID_ACL);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(utf16_bytes.len() / 2);
    for pair in utf16_bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if attr_unit_needs_escape(u) {
            out.push(b'%' as u16);
            out.push(HEX[((u >> 12) & 0xf) as usize] as u16);
            out.push(HEX[((u >> 8) & 0xf) as usize] as u16);
            out.push(HEX[((u >> 4) & 0xf) as usize] as u16);
            out.push(HEX[(u & 0xf) as usize] as u16);
        } else {
            out.push(u);
        }
    }
    Ok(out)
}

fn hex_nibble(u: u16) -> Option<u16> {
    match u {
        0x30..=0x39 => Some(u - 0x30),
        0x41..=0x46 => Some(u - 0x41 + 10),
        0x61..=0x66 => Some(u - 0x61 + 10),
        _ => None,
    }
}

fn decode_attribute_name(units: &[u16]) -> Result<Vec<u8>, u32> {
    let mut out = Vec::with_capacity(units.len() * 2);
    let mut i = 0;
    while i < units.len() {
        if units[i] == b'%' as u16 {
            if i + 4 >= units.len() {
                return Err(ERROR_INVALID_ACL);
            }
            let d0 = hex_nibble(units[i + 1]).ok_or(ERROR_INVALID_ACL)?;
            let d1 = hex_nibble(units[i + 2]).ok_or(ERROR_INVALID_ACL)?;
            let d2 = hex_nibble(units[i + 3]).ok_or(ERROR_INVALID_ACL)?;
            let d3 = hex_nibble(units[i + 4]).ok_or(ERROR_INVALID_ACL)?;
            let val = (d0 << 12) | (d1 << 8) | (d2 << 4) | d3;
            out.extend_from_slice(&val.to_le_bytes());
            i += 5;
        } else {
            out.extend_from_slice(&units[i].to_le_bytes());
            i += 1;
        }
    }
    Ok(out)
}

fn is_cond_delimiter(u: u16) -> bool {
    matches!(
        u,
        0x09 | 0x0a
            | 0x0b
            | 0x0c
            | 0x0d
            | 0x20
            | 0x21
            | 0x22
            | 0x26
            | 0x28
            | 0x29
            | 0x2c
            | 0x3c
            | 0x3d
            | 0x3e
            | 0x7b
            | 0x7c
            | 0x7d
    )
}

fn push_sized_bytes(out: &mut Vec<u8>, tag: u8, payload: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

struct ConditionCompiler<'a> {
    units: &'a [u16],
    pos: usize,
    domains: &'a DomainContext,
}

impl<'a> ConditionCompiler<'a> {
    fn skip_ws(&mut self) {
        while let Some(&u) = self.units.get(self.pos) {
            if matches!(u, 0x09..=0x0d | 0x20) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u16> {
        self.skip_ws();
        self.units.get(self.pos).copied()
    }

    fn take_ascii(&mut self, lit: &str) -> bool {
        self.skip_ws();
        let bytes = lit.as_bytes();
        if self.pos + bytes.len() > self.units.len() {
            return false;
        }
        for (i, &b) in bytes.iter().enumerate() {
            if self.units[self.pos + i] != u16::from(b) {
                return false;
            }
        }
        self.pos += bytes.len();
        true
    }

    fn take_keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        let bytes = kw.as_bytes();
        if self.pos + bytes.len() > self.units.len() {
            return false;
        }
        for (i, &b) in bytes.iter().enumerate() {
            let u = self.units[self.pos + i];
            if u > 0x7f || !(u as u8).eq_ignore_ascii_case(&b) {
                return false;
            }
        }
        if let Some(&next) = self.units.get(self.pos + bytes.len()) {
            if !is_cond_delimiter(next) {
                return false;
            }
        }
        self.pos += bytes.len();
        true
    }

    fn read_token_units(&mut self) -> Result<&'a [u16], u32> {
        self.skip_ws();
        let start = self.pos;
        while let Some(&u) = self.units.get(self.pos) {
            if is_cond_delimiter(u) {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(ERROR_INVALID_ACL);
        }
        Ok(&self.units[start..self.pos])
    }

    fn units_to_ascii_string(units: &[u16]) -> Result<String, u32> {
        let mut s = String::with_capacity(units.len());
        for &u in units {
            if u > 0x7f {
                return Err(ERROR_INVALID_ACL);
            }
            s.push(u as u8 as char);
        }
        Ok(s)
    }

    fn emit_attribute(&self, units: &[u16], out: &mut Vec<u8>) -> Result<u8, u32> {
        if units.is_empty() {
            return Err(ERROR_INVALID_ACL);
        }
        if units[0] == b'@' as u16 {
            let dot = units
                .iter()
                .position(|&u| u == b'.' as u16)
                .ok_or(ERROR_INVALID_ACL)?;
            let scope = Self::units_to_ascii_string(&units[1..dot])?;
            let tag = match scope.to_ascii_lowercase().as_str() {
                "user" => 0xf9,
                "resource" => 0xfa,
                "device" => 0xfb,
                "token" => 0xfc,
                _ => return Err(ERROR_INVALID_ACL),
            };
            let field = &units[dot + 1..];
            if field.is_empty() || field[0] == b'+' as u16 || field[0] == b'-' as u16 {
                return Err(ERROR_INVALID_ACL);
            }
            let decoded = decode_attribute_name(field)?;
            if decoded.is_empty() {
                return Err(ERROR_INVALID_ACL);
            }
            push_sized_bytes(out, tag, &decoded);
            Ok(tag)
        } else {
            if units[0] == b'+' as u16
                || units[0] == b'-' as u16
                || (b'0' as u16..=b'9' as u16).contains(&units[0])
            {
                return Err(ERROR_INVALID_ACL);
            }
            let mut raw = Vec::with_capacity(units.len() * 2);
            for &u in units {
                raw.extend_from_slice(&u.to_le_bytes());
            }
            push_sized_bytes(out, 0xf8, &raw);
            Ok(0xf8)
        }
    }

    fn emit_integer(word: &str, out: &mut Vec<u8>) -> Result<(), u32> {
        let (sign, digits) = match word.as_bytes().first() {
            Some(b'+') => (1u8, &word[1..]),
            Some(b'-') => (2u8, &word[1..]),
            _ => (3u8, word),
        };
        if digits.is_empty() || digits.starts_with(['+', '-']) {
            return Err(ERROR_INVALID_ACL);
        }
        let (base, radix, body) = if digits.starts_with("0x") || digits.starts_with("0X") {
            (3u8, 16u32, &digits[2..])
        } else if digits.starts_with('0') && digits.len() > 1 {
            (1u8, 8u32, &digits[1..])
        } else {
            (2u8, 10u32, digits)
        };
        if body.is_empty() {
            return Err(ERROR_INVALID_ACL);
        }
        let mag = u64::from_str_radix(body, radix).map_err(|_| ERROR_INVALID_ACL)?;
        let val: i64 = if sign == 2 {
            if mag == (i64::MIN as u64) {
                i64::MIN
            } else {
                let signed = i64::try_from(mag).map_err(|_| ERROR_INVALID_ACL)?;
                -signed
            }
        } else {
            i64::try_from(mag).map_err(|_| ERROR_INVALID_ACL)?
        };
        out.push(0x04);
        out.extend_from_slice(&val.to_le_bytes());
        out.push(sign);
        out.push(base);
        Ok(())
    }

    unsafe fn emit_literal(&mut self, out: &mut Vec<u8>) -> Result<u8, u32> {
        if self.take_ascii("\"") {
            let start = self.pos;
            while let Some(&u) = self.units.get(self.pos) {
                if u == b'"' as u16 {
                    let mut raw = Vec::with_capacity((self.pos - start) * 2);
                    for &ch in &self.units[start..self.pos] {
                        raw.extend_from_slice(&ch.to_le_bytes());
                    }
                    self.pos += 1;
                    push_sized_bytes(out, 0x10, &raw);
                    return Ok(0x10);
                }
                self.pos += 1;
            }
            return Err(ERROR_INVALID_ACL);
        }
        if self.take_ascii("#") {
            let start = self.pos;
            while let Some(&u) = self.units.get(self.pos) {
                if hex_nibble(u).is_some() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let count = self.pos - start;
            if count == 0 || count % 2 != 0 {
                return Err(ERROR_INVALID_ACL);
            }
            let mut raw = Vec::with_capacity(count / 2);
            for pair in self.units[start..self.pos].chunks_exact(2) {
                let hi = hex_nibble(pair[0]).ok_or(ERROR_INVALID_ACL)? as u8;
                let lo = hex_nibble(pair[1]).ok_or(ERROR_INVALID_ACL)? as u8;
                raw.push((hi << 4) | lo);
            }
            push_sized_bytes(out, 0x18, &raw);
            return Ok(0x18);
        }
        let tok = self.read_token_units()?;
        if tok.len() == 3
            && tok[0] <= 0x7f
            && tok[1] <= 0x7f
            && tok[2] <= 0x7f
            && (tok[0] as u8).eq_ignore_ascii_case(&b's')
            && (tok[1] as u8).eq_ignore_ascii_case(&b'i')
            && (tok[2] as u8).eq_ignore_ascii_case(&b'd')
            && self.take_ascii("(")
        {
            let sid_units = self.read_token_units()?;
            if !self.take_ascii(")") {
                return Err(ERROR_INVALID_ACL);
            }
            let sid_text = Self::units_to_ascii_string(sid_units)?;
            let sid_bytes = resolve_sddl_sid(&sid_text, self.domains)?;
            push_sized_bytes(out, 0x51, &sid_bytes);
            return Ok(0x51);
        }
        if tok[0] == b'@' as u16 {
            return self.emit_attribute(tok, out);
        }
        let word = Self::units_to_ascii_string(tok)?;
        Self::emit_integer(&word, out)?;
        Ok(0x04)
    }

    unsafe fn emit_operand(&mut self, out: &mut Vec<u8>, membership: bool) -> Result<u8, u32> {
        if self.take_ascii("{") {
            let mut group = Vec::new();
            let mut elem_tag: Option<u8> = None;
            loop {
                if self.peek() == Some(b'{' as u16) {
                    return Err(ERROR_INVALID_ACL);
                }
                let tag = self.emit_literal(&mut group)?;
                if tag >= 0xf8 || (membership && tag != 0x51) {
                    return Err(ERROR_INVALID_ACL);
                }
                if let Some(prev) = elem_tag {
                    if prev != tag {
                        return Err(ERROR_INVALID_ACL);
                    }
                }
                elem_tag = Some(tag);
                if self.take_ascii("}") {
                    break;
                }
                if !self.take_ascii(",") {
                    return Err(ERROR_INVALID_ACL);
                }
            }
            push_sized_bytes(out, 0x50, &group);
            Ok(0x50)
        } else {
            let tag = self.emit_literal(out)?;
            if membership && tag != 0x51 {
                return Err(ERROR_INVALID_ACL);
            }
            Ok(tag)
        }
    }

    unsafe fn parse_expr(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.parse_bit_and(out, depth)
    }

    unsafe fn parse_bit_and(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.parse_or(out, depth)?;
        loop {
            self.skip_ws();
            if self.pos < self.units.len()
                && self.units[self.pos] == b'&' as u16
                && self.units.get(self.pos + 1).copied() != Some(b'&' as u16)
            {
                self.pos += 1;
                self.parse_or(out, depth)?;
                out.push(0xa3);
            } else {
                break;
            }
        }
        Ok(())
    }

    unsafe fn parse_or(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.parse_and(out, depth)?;
        while self.take_ascii("||") {
            self.parse_and(out, depth)?;
            out.push(0xa1);
        }
        Ok(())
    }

    unsafe fn parse_and(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        self.parse_unary(out, depth)?;
        while self.take_ascii("&&") {
            self.parse_unary(out, depth)?;
            out.push(0xa0);
        }
        Ok(())
    }

    unsafe fn parse_unary(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        if depth >= MAX_STACK_DEPTH {
            return Err(ERROR_STACK_OVERFLOW);
        }
        if self.take_ascii("!") {
            self.parse_unary(out, depth + 1)?;
            out.push(0xa2);
            return Ok(());
        }
        self.parse_primary(out, depth)
    }

    unsafe fn parse_primary(&mut self, out: &mut Vec<u8>, depth: usize) -> Result<(), u32> {
        if depth >= MAX_STACK_DEPTH {
            return Err(ERROR_STACK_OVERFLOW);
        }
        if self.take_ascii("(") {
            self.parse_expr(out, depth + 1)?;
            if !self.take_ascii(")") {
                return Err(ERROR_INVALID_ACL);
            }
            return Ok(());
        }

        // Unary keyword operators (`Exists`, `Not_Exists`, `*Member_of*`).
        for &(kw, opcode, is_exists) in &[
            ("Exists", 0x87u8, true),
            ("Not_Exists", 0x8du8, true),
            ("Member_of", 0x89u8, false),
            ("Not_Member_of", 0x90u8, false),
            ("Device_Member_of", 0x8au8, false),
            ("Not_Device_Member_of", 0x91u8, false),
            ("Member_of_any", 0x8bu8, false),
            ("Not_Member_of_any", 0x92u8, false),
            ("Device_Member_of_any", 0x8cu8, false),
            ("Not_Device_Member_of_any", 0x93u8, false),
        ] {
            if self.take_keyword(kw) {
                if is_exists {
                    let attr = self.read_token_units()?;
                    let tag = self.emit_attribute(attr, out)?;
                    // Retail 0x180015a3b..0x180015a4d: Exists/Not_Exists only accept local
                    // (0xf8) or @RESOURCE. (0xfa), rejecting @USER./@DEVICE./@TOKEN..
                    if !matches!(tag, 0xf8 | 0xfa) {
                        return Err(ERROR_INVALID_ACL);
                    }
                } else {
                    self.emit_operand(out, true)?;
                }
                out.push(opcode);
                return Ok(());
            }
        }

        // Relational binary expression: <attr> <op> <operand>
        let lhs_units = self.read_token_units()?;
        self.emit_attribute(lhs_units, out)?;

        let opcode = if self.take_ascii("==") {
            0x80u8
        } else if self.take_ascii("!=") {
            0x81
        } else if self.take_ascii("<=") {
            0x83
        } else if self.take_ascii(">=") {
            0x85
        } else if self.take_ascii("<") {
            0x82
        } else if self.take_ascii(">") {
            0x84
        } else if self.take_keyword("Contains") {
            0x86
        } else if self.take_keyword("Not_Contains") {
            0x8e
        } else if self.take_keyword("Any_of") {
            0x88
        } else if self.take_keyword("Not_Any_of") {
            0x8f
        } else {
            return Err(ERROR_INVALID_ACL);
        };

        let rhs_tag = self.emit_operand(out, false)?;
        if matches!(opcode, 0x82..=0x85) && matches!(rhs_tag, 0x50 | 0x51) {
            return Err(ERROR_INVALID_ACL);
        }
        out.push(opcode);
        Ok(())
    }
}

/// `sechost.dll!LocalGetConditionForString` (ord `#1144`, RVA `0x153d0`).
pub unsafe extern "win64" fn LocalGetConditionForString(
    condition_str: LPCWSTR,
    end_ptr: *mut LPCWSTR,
    condition: *mut *mut u8,
    condition_len: *mut u32,
    root_domain_sid: *const u8,
    domain_sid: *const u8,
    _reserved: *const c_void,
    _allow_domain_lookup: usize,
    complete_string: usize,
) -> u32 {
    if condition_str.is_null()
        || end_ptr.is_null()
        || condition.is_null()
        || condition_len.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(end_ptr as usize, 8, true)
        || !memory::guest_io_accessible(condition as usize, 8, true)
        || !memory::guest_io_accessible(condition_len as usize, 4, true)
    {
        return ERROR_NOACCESS;
    }
    if write_guest_ptr(condition.cast(), null_mut()).is_err()
        || write_guest_u32(condition_len, 0).is_err()
    {
        return ERROR_NOACCESS;
    }

    let units = match read_guest_wide_units(condition_str, MAX_WIDE_UNITS) {
        Ok(u) => u,
        Err(e) => return e,
    };
    if units.len() < 3 || units[0] != b'(' as u16 {
        return ERROR_INVALID_ACL;
    }

    let domains = match (
        read_optional_sid(root_domain_sid),
        read_optional_sid(domain_sid),
    ) {
        (Ok(root), Ok(domain)) => DomainContext { root, domain },
        (Err(e), _) | (_, Err(e)) => return e,
    };

    let mut compiler = ConditionCompiler {
        units: &units,
        pos: 0,
        domains: &domains,
    };
    let mut out = b"artx".to_vec();
    if let Err(e) = compiler.parse_primary(&mut out, 0) {
        return e;
    }
    if out.len() <= 4 {
        return ERROR_INVALID_ACL;
    }
    if complete_string as u8 != 0 && compiler.pos < units.len() {
        return ERROR_INVALID_ACL;
    }

    let alloc_ptr = match alloc_local_copy(&out) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let end_value = condition_str.wrapping_add(compiler.pos);
    if write_guest_ptr(condition.cast(), alloc_ptr.cast()).is_err()
        || write_guest_u32(condition_len, out.len() as u32).is_err()
        || write_guest_ptr(end_ptr.cast(), end_value as *mut c_void).is_err()
    {
        memory::LocalFree(alloc_ptr.cast());
        let _ = write_guest_ptr(condition.cast(), null_mut());
        let _ = write_guest_u32(condition_len, 0);
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

// Retail sechost!0x180071300 operator metadata (canonical spelling and arity).
fn operator_info(op: u8) -> Option<(&'static str, bool)> {
    Some(match op {
        0x87 => ("Exists", true),
        0x8d => ("Not_Exists", true),
        0x80 => ("==", false),
        0x85 => (">=", false),
        0x81 => ("!=", false),
        0x83 => ("<=", false),
        0xa0 => ("&&", false),
        0xa1 => ("||", false),
        0xa3 => ("&", false),
        0x82 => ("<", false),
        0x84 => (">", false),
        0x86 => ("Contains", false),
        0x8e => ("Not_Contains", false),
        0x88 => ("Any_of", false),
        0x8f => ("Not_Any_of", false),
        0xa2 => ("!", true),
        0x89 => ("Member_of", true),
        0x90 => ("Not_Member_of", true),
        0x8a => ("Device_Member_of", true),
        0x91 => ("Not_Device_Member_of", true),
        0x8b => ("Member_of_any", true),
        0x92 => ("Not_Member_of_any", true),
        0x8c => ("Device_Member_of_any", true),
        0x93 => ("Not_Device_Member_of_any", true),
        _ => return None,
    })
}

fn ensure_parens(mut s: Vec<u16>) -> Vec<u16> {
    if s.first() == Some(&(b'(' as u16)) {
        return s;
    }
    let mut wrapped = Vec::with_capacity(s.len() + 2);
    wrapped.push(b'(' as u16);
    wrapped.append(&mut s);
    wrapped.push(b')' as u16);
    wrapped
}

fn starts_with_ascii_ci(units: &[u16], prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    if units.len() < bytes.len() {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        let u = units[i];
        if u > 0x7f || !(u as u8).eq_ignore_ascii_case(&b) {
            return false;
        }
    }
    true
}

unsafe fn decode_operand(
    data: &[u8],
    pos: &mut usize,
    domains: &DomainContext,
    in_composite: bool,
) -> Result<Vec<u16>, u32> {
    let tag = *data.get(*pos).ok_or(ERROR_INVALID_ACL)?;
    *pos += 1;
    match tag {
        0x01..=0x04 => {
            let payload = data.get(*pos..*pos + 10).ok_or(ERROR_INVALID_ACL)?;
            *pos += 10;
            let raw = i64::from_le_bytes(payload[0..8].try_into().unwrap());
            let sign = payload[8];
            let base = payload[9];
            let mut s = String::new();
            let mag: u64 = if sign == 2 {
                s.push('-');
                raw.wrapping_neg() as u64
            } else {
                if sign == 1 {
                    s.push('+');
                }
                raw as u64
            };
            match base {
                1 => {
                    if raw == 0 {
                        s.push('0');
                    } else {
                        s.push('0');
                        s.push_str(&format!("{mag:o}"));
                    }
                }
                3 => {
                    s.push_str(&format!("0x{mag:x}"));
                }
                _ => {
                    s.push_str(&format!("{mag}"));
                }
            }
            Ok(s.encode_utf16().collect())
        }
        0x10 => {
            let len_bytes = data.get(*pos..*pos + 4).ok_or(ERROR_INVALID_ACL)?;
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            *pos += 4;
            if len % 2 != 0 {
                return Err(ERROR_INVALID_ACL);
            }
            let payload = data.get(*pos..*pos + len).ok_or(ERROR_INVALID_ACL)?;
            *pos += len;
            let mut out = Vec::with_capacity(len / 2 + 2);
            out.push(b'"' as u16);
            for pair in payload.chunks_exact(2) {
                out.push(u16::from_le_bytes([pair[0], pair[1]]));
            }
            out.push(b'"' as u16);
            Ok(out)
        }
        0x18 => {
            let len_bytes = data.get(*pos..*pos + 4).ok_or(ERROR_INVALID_ACL)?;
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            *pos += 4;
            let payload = data.get(*pos..*pos + len).ok_or(ERROR_INVALID_ACL)?;
            *pos += len;
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut out = Vec::with_capacity(1 + len * 2);
            out.push(b'#' as u16);
            for &b in payload {
                out.push(HEX[(b >> 4) as usize] as u16);
                out.push(HEX[(b & 0xf) as usize] as u16);
            }
            Ok(out)
        }
        0x50 => {
            if in_composite {
                return Err(ERROR_INVALID_ACL);
            }
            let len_bytes = data.get(*pos..*pos + 4).ok_or(ERROR_INVALID_ACL)?;
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            *pos += 4;
            if len == 0 {
                return Err(ERROR_INVALID_ACL);
            }
            let slice = data.get(*pos..*pos + len).ok_or(ERROR_INVALID_ACL)?;
            *pos += len;
            let mut out = vec![b'{' as u16];
            let mut sub_pos = 0usize;
            let mut first = true;
            while sub_pos < slice.len() {
                if !first {
                    out.push(b',' as u16);
                    out.push(b' ' as u16);
                }
                first = false;
                let elem = decode_operand(slice, &mut sub_pos, domains, true)?;
                out.extend_from_slice(&elem);
            }
            out.push(b'}' as u16);
            Ok(out)
        }
        0x51 => {
            let len_bytes = data.get(*pos..*pos + 4).ok_or(ERROR_INVALID_ACL)?;
            let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            *pos += 4;
            if len > 68 {
                return Err(ERROR_INVALID_ACL);
            }
            let sid = data.get(*pos..*pos + len).ok_or(ERROR_INVALID_ACL)?;
            *pos += len;
            let text = format_sddl_sid(sid, domains)?;
            let formatted = format!("SID({text})");
            Ok(formatted.encode_utf16().collect())
        }
        _ => Err(ERROR_INVALID_ACL),
    }
}

unsafe fn decompile_condition(
    data: &[u8],
    domains: &DomainContext,
) -> Result<(Vec<u16>, u32), u32> {
    if data.len() < 6 || &data[..4] != b"artx" {
        return Err(ERROR_INVALID_ACE_CONDITION);
    }

    let mut stack: Vec<Vec<u16>> = Vec::new();
    let mut token_types = 0u32;
    let mut pos = 4usize;

    while pos < data.len() {
        if stack.len() >= MAX_STACK_DEPTH {
            return Err(ERROR_STACK_OVERFLOW);
        }
        let tag = data[pos];
        match tag {
            0x00 => {
                // Retail 0x18001c7a6..0x18001c7bc: trailing 0x00 padding must run to end.
                if data[pos..].iter().any(|&b| b != 0) {
                    return Err(ERROR_INVALID_ACL);
                }
                break;
            }
            0x01..=0x04 | 0x10 | 0x18 | 0x50 | 0x51 => {
                let s = decode_operand(data, &mut pos, domains, false)?;
                stack.push(s);
            }
            0xf8..=0xfc => {
                let len_bytes = data.get(pos + 1..pos + 5).ok_or(ERROR_INVALID_ACL)?;
                let len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
                if len == 0 {
                    return Err(ERROR_INVALID_ACL);
                }
                let payload = data.get(pos + 5..pos + 5 + len).ok_or(ERROR_INVALID_ACL)?;
                pos += 5 + len;
                let mut attr_units = Vec::new();
                match tag {
                    0xf8 => {
                        if len % 2 != 0 {
                            return Err(ERROR_INVALID_ACL);
                        }
                        for pair in payload.chunks_exact(2) {
                            attr_units.push(u16::from_le_bytes([pair[0], pair[1]]));
                        }
                    }
                    0xf9 => {
                        token_types |= 0x01;
                        attr_units.extend("@USER.".encode_utf16());
                        attr_units.extend(encode_attribute_name(payload)?);
                    }
                    0xfa => {
                        token_types |= 0x02;
                        attr_units.extend("@RESOURCE.".encode_utf16());
                        attr_units.extend(encode_attribute_name(payload)?);
                    }
                    0xfb => {
                        token_types |= 0x04;
                        attr_units.extend("@DEVICE.".encode_utf16());
                        attr_units.extend(encode_attribute_name(payload)?);
                    }
                    0xfc => {
                        token_types |= 0x08;
                        attr_units.extend("@TOKEN.".encode_utf16());
                        attr_units.extend(encode_attribute_name(payload)?);
                    }
                    _ => unreachable!(),
                }
                stack.push(attr_units);
            }
            _ => {
                let (op_str, is_unary) = operator_info(tag).ok_or(ERROR_INVALID_ACL)?;
                pos += 1;
                // Retail 0x18001c835..0x18001c84a: Device_Member_of* opcodes set bit 0x04.
                if matches!(tag, 0x8a | 0x8c | 0x91 | 0x93) {
                    token_types |= 0x04;
                }
                if is_unary {
                    let mut operand = stack.pop().ok_or(ERROR_INVALID_ACL)?;
                    if tag == 0xa2 {
                        operand = ensure_parens(operand);
                        let mut combined = Vec::with_capacity(operand.len() + 3);
                        combined.push(b'(' as u16);
                        combined.push(b'!' as u16);
                        combined.extend_from_slice(&operand);
                        combined.push(b')' as u16);
                        stack.push(combined);
                    } else {
                        if matches!(tag, 0x87 | 0x8d)
                            && (starts_with_ascii_ci(&operand, "@USER.")
                                || starts_with_ascii_ci(&operand, "@DEVICE.")
                                || starts_with_ascii_ci(&operand, "@TOKEN."))
                        {
                            return Err(ERROR_INVALID_ACL);
                        }
                        let mut combined = Vec::with_capacity(op_str.len() + operand.len() + 3);
                        combined.push(b'(' as u16);
                        combined.extend(op_str.encode_utf16());
                        combined.push(b' ' as u16);
                        combined.extend_from_slice(&operand);
                        combined.push(b')' as u16);
                        stack.push(combined);
                    }
                } else {
                    if stack.len() < 2 {
                        return Err(ERROR_INVALID_ACL);
                    }
                    let mut rhs = stack.pop().unwrap();
                    let mut lhs = stack.pop().unwrap();
                    if matches!(tag, 0xa0 | 0xa1) {
                        rhs = ensure_parens(rhs);
                        lhs = ensure_parens(lhs);
                    }
                    let mut combined = Vec::with_capacity(lhs.len() + op_str.len() + rhs.len() + 4);
                    combined.push(b'(' as u16);
                    combined.extend_from_slice(&lhs);
                    combined.push(b' ' as u16);
                    combined.extend(op_str.encode_utf16());
                    combined.push(b' ' as u16);
                    combined.extend_from_slice(&rhs);
                    combined.push(b')' as u16);
                    stack.push(combined);
                }
            }
        }
    }

    if stack.len() != 1 {
        return Err(ERROR_INVALID_ACL);
    }
    let result = ensure_parens(stack.pop().unwrap());
    Ok((result, token_types))
}

unsafe fn read_condition_bytes(ptr: *const u8, len: u32) -> Result<Vec<u8>, u32> {
    if ptr.is_null() || len == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if len as usize > MAX_CONDITION_BYTES {
        return Err(ERROR_INVALID_ACE_CONDITION);
    }
    let mut buf = vec![0u8; len as usize];
    memory::read_guest_io_bytes(ptr, &mut buf).map_err(|_| ERROR_NOACCESS)?;
    Ok(buf)
}

/// `sechost.dll!LocalGetStringForCondition` (ord `#1147`, RVA `0x29350`).
pub unsafe extern "win64" fn LocalGetStringForCondition(
    condition: *const u8,
    condition_len: u32,
    condition_str: *mut LPWSTR,
    root_domain_sid: *const u8,
    domain_sid: *const u8,
    _reserved: *const c_void,
    _is_domain_sid: usize,
) -> u32 {
    if condition.is_null() || condition_len == 0 || condition_str.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(condition_str as usize, 8, true) {
        return ERROR_NOACCESS;
    }
    let bytes = match read_condition_bytes(condition, condition_len) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let domains = match (
        read_optional_sid(root_domain_sid),
        read_optional_sid(domain_sid),
    ) {
        (Ok(root), Ok(domain)) => DomainContext { root, domain },
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let (units, _) = match decompile_condition(&bytes, &domains) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let alloc = match alloc_local_wide(&units) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if write_guest_ptr(condition_str.cast(), alloc.cast()).is_err() {
        memory::LocalFree(alloc.cast());
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

/// `sechost.dll!LocalGetReferencedTokenTypesForCondition` (ord `#1145`, RVA `0x30550`).
pub unsafe extern "win64" fn LocalGetReferencedTokenTypesForCondition(
    condition: *const u8,
    condition_len: u32,
    referenced_token_types: *mut u32,
) -> u32 {
    if condition.is_null() || condition_len == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !referenced_token_types.is_null()
        && !memory::guest_io_accessible(referenced_token_types as usize, 4, true)
    {
        return ERROR_NOACCESS;
    }
    let bytes = match read_condition_bytes(condition, condition_len) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let (_, mask) = match decompile_condition(&bytes, &DomainContext::default()) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !referenced_token_types.is_null() {
        let existing = match read_guest_u32(referenced_token_types) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if write_guest_u32(referenced_token_types, existing | mask).is_err() {
            return ERROR_NOACCESS;
        }
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;

    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;

    fn wide_z(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    unsafe fn wide_to_string(ptr: LPCWSTR) -> String {
        let units = read_guest_wide_units(ptr, MAX_WIDE_UNITS).unwrap();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn transient_sd_binary_and_sddl_roundtrip_and_validation() {
        unsafe {
            // FreeTransientObjectSecurityDescriptor(NULL) is a safe no-op.
            FreeTransientObjectSecurityDescriptor(null_mut());

            // Null / invalid ObjectType checks (type 7 and 13 must fail with STATUS_INVALID_PARAMETER).
            let name = wide_z("Retail50\\TransientTest");
            let mut out_sd: *mut c_void = null_mut();
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(0, null(), &mut out_sd),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(0, name.as_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(7, name.as_ptr(), &mut out_sd),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(13, name.as_ptr(), &mut out_sd),
                STATUS_INVALID_PARAMETER
            );

            // Seed a guest-local HKLM TransientObjects SDDL key with `%s` placeholder.
            let sub_sddl = wide_z(
                "Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CMutex%5CRetail50%5CSddlObj",
            );
            let mut key: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_sddl.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let val_name = wide_z("SecurityDescriptor");
            let sddl = wide_z("O:%sD:(A;;GA;;;SY)(A;;GR;;;%s)");
            assert_eq!(
                advapi32::RegSetValueExW(
                    key,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    sddl.as_ptr().cast::<u8>(),
                    (sddl.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(advapi32::RegCloseKey(key), ERROR_SUCCESS);

            // Query using unaligned output pointer slot.
            let mut unaligned = [0xAAu8; 10];
            let sd_slot = unaligned.as_mut_ptr().add(1).cast::<*mut c_void>();
            let qname = wide_z("Retail50\\SddlObj");
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(0, qname.as_ptr(), sd_slot),
                STATUS_SUCCESS
            );
            assert_eq!(unaligned[0], 0xAA);
            assert_eq!(unaligned[9], 0xAA);
            let sd_ptr = sd_slot.read_unaligned();
            assert!(!sd_ptr.is_null());
            assert_eq!(advapi32::IsValidSecurityDescriptor(sd_ptr.cast()), TRUE);
            let sd_len = advapi32::GetSecurityDescriptorLength(sd_ptr.cast());
            assert!(sd_len >= 20);
            let bin_copy =
                std::slice::from_raw_parts(sd_ptr.cast::<u8>(), sd_len as usize).to_vec();
            FreeTransientObjectSecurityDescriptor(sd_ptr);

            // Seed a REG_BINARY transient object and verify exact byte copy.
            let sub_bin = wide_z(
                "Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CEvent%5CRetail50Bin",
            );
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_bin.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                advapi32::RegSetValueExW(
                    key,
                    val_name.as_ptr(),
                    0,
                    REG_BINARY,
                    bin_copy.as_ptr(),
                    bin_copy.len() as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(advapi32::RegCloseKey(key), ERROR_SUCCESS);

            let qbin = wide_z("Retail50Bin");
            out_sd = null_mut();
            assert_eq!(
                QueryTransientObjectSecurityDescriptor(1, qbin.as_ptr(), &mut out_sd),
                STATUS_SUCCESS
            );
            assert!(!out_sd.is_null());
            assert_eq!(
                std::slice::from_raw_parts(out_sd.cast::<u8>(), bin_copy.len()),
                bin_copy.as_slice()
            );
            FreeTransientObjectSecurityDescriptor(out_sd);

            // Clean up test keys.
            let _ = advapi32::RegDeleteTreeW(HKEY_LOCAL_MACHINE, sub_sddl.as_ptr());
            let _ = advapi32::RegDeleteTreeW(HKEY_LOCAL_MACHINE, sub_bin.as_ptr());
        }
    }

    #[test]
    fn build_sharing_access_builds_dacl_and_mandatory_sacl() {
        unsafe {
            let mut proc_tok: HANDLE = null_mut();
            assert_eq!(
                advapi32::OpenProcessToken((-1isize) as HANDLE, 0x000f_01ff, &mut proc_tok),
                TRUE
            );

            // Parameter validation + LastError propagation.
            let mut sd: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                BuildSecurityDescriptorForSharingAccess(
                    null_mut(),
                    null_mut(),
                    GENERIC_READ,
                    &mut sd
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                BuildSecurityDescriptorForSharingAccess(proc_tok, null_mut(), 0, &mut sd),
                STATUS_INVALID_PARAMETER
            );

            // Positive non-Ex route (MandatoryPolicy = 0): builds valid self-relative SD with DACL + Owner, no SACL.
            sd = null_mut();
            assert_eq!(
                BuildSecurityDescriptorForSharingAccess(
                    proc_tok,
                    null_mut(),
                    GENERIC_READ,
                    &mut sd
                ),
                STATUS_SUCCESS
            );
            assert!(!sd.is_null());
            assert_eq!(advapi32::IsValidSecurityDescriptor(sd.cast()), TRUE);
            let mut present = FALSE;
            let mut defaulted = FALSE;
            let mut dacl: *mut u8 = null_mut();
            assert_eq!(
                advapi32::GetSecurityDescriptorDacl(
                    sd.cast(),
                    &mut present,
                    &mut dacl,
                    &mut defaulted
                ),
                TRUE
            );
            assert_eq!(present, TRUE);
            assert!(!dacl.is_null());
            let mut sacl_present = FALSE;
            let mut sacl: *mut u8 = null_mut();
            assert_eq!(
                advapi32::GetSecurityDescriptorSacl(
                    sd.cast(),
                    &mut sacl_present,
                    &mut sacl,
                    &mut defaulted
                ),
                TRUE
            );
            assert_eq!(sacl_present, FALSE);
            FreeTransientObjectSecurityDescriptor(sd);

            // Ex route with MandatoryPolicy = 1 (NO_WRITE_UP) adds a mandatory label SACL.
            sd = null_mut();
            assert_eq!(
                BuildSecurityDescriptorForSharingAccessEx(
                    proc_tok,
                    proc_tok,
                    GENERIC_READ,
                    1,
                    &mut sd
                ),
                STATUS_SUCCESS
            );
            assert!(!sd.is_null());
            assert_eq!(advapi32::IsValidSecurityDescriptor(sd.cast()), TRUE);
            sacl_present = FALSE;
            sacl = null_mut();
            assert_eq!(
                advapi32::GetSecurityDescriptorSacl(
                    sd.cast(),
                    &mut sacl_present,
                    &mut sacl,
                    &mut defaulted
                ),
                TRUE
            );
            assert_eq!(sacl_present, TRUE);
            assert!(!sacl.is_null());
            FreeTransientObjectSecurityDescriptor(sd);

            // Invalid MandatoryPolicy (> 7) fails cleanly with STATUS_INVALID_PARAMETER.
            sd = 0x5555usize as *mut c_void;
            assert_eq!(
                BuildSecurityDescriptorForSharingAccessEx(
                    proc_tok,
                    null_mut(),
                    GENERIC_READ,
                    0x80,
                    &mut sd
                ),
                STATUS_INVALID_PARAMETER
            );
            assert!(sd.is_null());

            let _ = NtClose(proc_tok);
        }
    }

    #[test]
    fn condition_compile_decompile_and_referenced_token_types() {
        unsafe {
            // MS-DTYP 2.4.4.17.9 example: `(Title=="VP")`
            let input = wide_z(r#"(Title=="VP") trailing"#);
            let mut end_ptr: LPCWSTR = null();
            let mut cond_ptr: *mut u8 = null_mut();
            let mut cond_len: u32 = 0;

            // CompleteString = 1 rejects trailing text.
            assert_eq!(
                LocalGetConditionForString(
                    input.as_ptr(),
                    &mut end_ptr,
                    &mut cond_ptr,
                    &mut cond_len,
                    null(),
                    null(),
                    null(),
                    0,
                    1,
                ),
                ERROR_INVALID_ACL
            );
            assert!(cond_ptr.is_null());
            assert_eq!(cond_len, 0);

            // CompleteString = 0 succeeds and sets EndPtr right after `)`.
            assert_eq!(
                LocalGetConditionForString(
                    input.as_ptr(),
                    &mut end_ptr,
                    &mut cond_ptr,
                    &mut cond_len,
                    null(),
                    null(),
                    null(),
                    0,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(!cond_ptr.is_null());
            assert_eq!(
                std::slice::from_raw_parts(cond_ptr, cond_len as usize),
                b"artx\xf8\x0a\0\0\0T\0i\0t\0l\0e\0\x10\x04\0\0\0V\0P\0\x80"
            );
            assert_eq!(wide_to_string(end_ptr), " trailing");

            let mut out_str: LPWSTR = null_mut();
            assert_eq!(
                LocalGetStringForCondition(
                    cond_ptr,
                    cond_len,
                    &mut out_str,
                    null(),
                    null(),
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(wide_to_string(out_str), r#"(Title == "VP")"#);
            memory::LocalFree(out_str.cast());

            let mut token_types: u32 = 0;
            assert_eq!(
                LocalGetReferencedTokenTypesForCondition(cond_ptr, cond_len, &mut token_types),
                ERROR_SUCCESS
            );
            assert_eq!(token_types, 0);
            memory::LocalFree(cond_ptr.cast());

            // Multi-scope condition exercising @USER., @RESOURCE., @DEVICE., @TOKEN.,
            // Device_Member_of, %XXXX escaping, hex/octal/negative ints, and octet strings.
            let complex = wide_z(
                r#"(((@USER.Clear%0020Level >= 0x10) && (Device_Member_of {SID(WD), SID(BA)})) || ((@RESOURCE.Bin == #0a1b) && (!(@TOKEN.Flag != -42))))"#,
            );
            assert_eq!(
                LocalGetConditionForString(
                    complex.as_ptr(),
                    &mut end_ptr,
                    &mut cond_ptr,
                    &mut cond_len,
                    null(),
                    null(),
                    null(),
                    0,
                    1,
                ),
                ERROR_SUCCESS
            );
            let mut mask = 0u32;
            assert_eq!(
                LocalGetReferencedTokenTypesForCondition(cond_ptr, cond_len, &mut mask),
                ERROR_SUCCESS
            );
            assert_eq!(mask, 0x01 | 0x02 | 0x04 | 0x08);
            // NULL output pointer still validates successfully.
            assert_eq!(
                LocalGetReferencedTokenTypesForCondition(cond_ptr, cond_len, null_mut()),
                ERROR_SUCCESS
            );

            out_str = null_mut();
            assert_eq!(
                LocalGetStringForCondition(
                    cond_ptr,
                    cond_len,
                    &mut out_str,
                    null(),
                    null(),
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                wide_to_string(out_str),
                r#"(((@USER.Clear%0020Level >= 0x10) && (Device_Member_of {SID(WD), SID(BA)})) || ((@RESOURCE.Bin == #0a1b) && (!(@TOKEN.Flag != -42))))"#
            );
            memory::LocalFree(out_str.cast());
            memory::LocalFree(cond_ptr.cast());

            // Exists on @USER. is rejected with ERROR_INVALID_ACL.
            let bad_exists = wide_z("(Exists @USER.Foo)");
            assert_eq!(
                LocalGetConditionForString(
                    bad_exists.as_ptr(),
                    &mut end_ptr,
                    &mut cond_ptr,
                    &mut cond_len,
                    null(),
                    null(),
                    null(),
                    0,
                    1,
                ),
                ERROR_INVALID_ACL
            );

            // Bad magic fails with ERROR_INVALID_ACE_CONDITION (805).
            let bad_magic = b"nope\x00\x00";
            assert_eq!(
                LocalGetStringForCondition(
                    bad_magic.as_ptr(),
                    bad_magic.len() as u32,
                    &mut out_str,
                    null(),
                    null(),
                    null(),
                    0,
                ),
                ERROR_INVALID_ACE_CONDITION
            );
            assert_eq!(
                LocalGetReferencedTokenTypesForCondition(
                    bad_magic.as_ptr(),
                    bad_magic.len() as u32,
                    &mut mask,
                ),
                ERROR_INVALID_ACE_CONDITION
            );

            // Caller-supplied DomainSid resolves `SID(DA)` -> `S-1-5-21-1-2-3-512` and back.
            let domain_sid: [u8; 24] = [
                1, 4, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0,
            ];
            let dom_cond = wide_z("(Member_of SID(DA))");
            assert_eq!(
                LocalGetConditionForString(
                    dom_cond.as_ptr(),
                    &mut end_ptr,
                    &mut cond_ptr,
                    &mut cond_len,
                    null(),
                    domain_sid.as_ptr(),
                    null(),
                    0,
                    1,
                ),
                ERROR_SUCCESS
            );
            out_str = null_mut();
            assert_eq!(
                LocalGetStringForCondition(
                    cond_ptr,
                    cond_len,
                    &mut out_str,
                    null(),
                    domain_sid.as_ptr(),
                    null(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(wide_to_string(out_str), "(Member_of SID(DA))");
            memory::LocalFree(out_str.cast());
            memory::LocalFree(cond_ptr.cast());
        }
    }
}
