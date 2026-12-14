//! Additional KernelBase security descriptor, result-list access check, and
//! typed audit-alarm entry points.
//!
//! Prototypes and contracts follow Microsoft Learn `securitybaseapi.h`
//! (`IsValidRelativeSecurityDescriptor`, `MakeAbsoluteSD2`,
//! `AccessCheckByTypeResultList`, `AccessCheckByTypeAndAuditAlarmW`,
//! `AccessCheckByTypeResultListAndAuditAlarmW`,
//! `AccessCheckByTypeResultListAndAuditAlarmByHandleW`), MS-DTYP §2.5.3.2,
//! and ReactOS `sdk/lib/rtl/sd.c` (`RtlSelfRelativeToAbsoluteSD2`).

use crate::advapi32::{self, descriptor};
use crate::kernel32::guest;
use crate::kernel32::memory::read_guest_io_bytes;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, LPVOID, TRUE};
use std::collections::HashSet;
use std::ptr::null_mut;

const RELATIVE_SIZE: usize = 20;
const ABSOLUTE_SIZE: usize = 40;
const SE_DACL_PRESENT: u16 = 0x0004;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_SELF_RELATIVE: u16 = 0x8000;
const GENERIC_MASK: u32 = 0xf000_0000;
const AUDIT_ALLOW_NO_PRIVILEGE: u32 = 0x1;
const SE_AUDIT_PRIVILEGE_LUID: u32 = 21;
const TOKEN_IMPERSONATION: u32 = 2;
const PRIVILEGE_SET_SIZE: u32 = 20;

const ERROR_UNKNOWN_REVISION: u32 = 1305;
const ERROR_NO_IMPERSONATION_TOKEN: u32 = 1309;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;
const ERROR_GENERIC_NOT_MAPPED: u32 = 1360;
const ERROR_BAD_DESCRIPTOR_FORMAT: u32 = 1361;

pub unsafe extern "win64" fn IsValidRelativeSecurityDescriptor(
    sd: *const u8,
    size: u32,
    required: u32,
) -> BOOL {
    if descriptor::valid_relative(sd, size, required) == 0 {
        return guest::fail(ERROR_INVALID_SECURITY_DESCR);
    }
    TRUE
}

pub unsafe extern "win64" fn MakeAbsoluteSD2(
    sd: *mut u8,
    buffer_size: *mut u32,
) -> BOOL {
    if sd.is_null() || buffer_size.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let capacity = match guest::read::<4>(buffer_size.cast()) {
        Ok(bytes) => u32::from_le_bytes(bytes) as usize,
        Err(code) => return guest::fail(code),
    };
    if !guest::writable(buffer_size, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let header = match guest::read::<RELATIVE_SIZE>(sd.cast_const()) {
        Ok(bytes) => bytes,
        Err(code) => return guest::fail(code),
    };
    if header[0] != 1 {
        return guest::fail(ERROR_UNKNOWN_REVISION);
    }
    let sbz1 = header[1];
    let control = u16::from_le_bytes([header[2], header[3]]);
    if control & SE_SELF_RELATIVE == 0 {
        return guest::fail(ERROR_BAD_DESCRIPTOR_FORMAT);
    }
    if descriptor::valid(sd.cast_const()) == 0 {
        return guest::fail(ERROR_INVALID_SECURITY_DESCR);
    }

    let raw_offsets = [
        u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize,
        u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize,
        u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize,
        u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize,
    ];
    let active = [
        raw_offsets[0] != 0,
        raw_offsets[1] != 0,
        control & SE_SACL_PRESENT != 0 && raw_offsets[2] != 0,
        control & SE_DACL_PRESENT != 0 && raw_offsets[3] != 0,
    ];

    let mut min_off = usize::MAX;
    let mut end_off = RELATIVE_SIZE;
    for i in 0..4 {
        if !active[i] {
            continue;
        }
        let off = raw_offsets[i];
        let head = match guest::read::<8>(sd.wrapping_add(off).cast_const()) {
            Ok(bytes) => bytes,
            Err(code) => return guest::fail(code),
        };
        let len = if i < 2 {
            8 + usize::from(head[1]) * 4
        } else {
            usize::from(u16::from_le_bytes([head[2], head[3]]))
        };
        let Some(end) = off.checked_add(len) else {
            return guest::fail(ERROR_INVALID_SECURITY_DESCR);
        };
        min_off = min_off.min(off);
        end_off = end_off.max(end);
    }

    let (delta, needed) = if min_off == usize::MAX {
        (0usize, ABSOLUTE_SIZE)
    } else {
        // Preserve 4-byte alignment of moved SIDs and ACLs when expanding
        // the 20-byte self-relative header to the 40-byte Win64 header.
        let delta = if min_off < ABSOLUTE_SIZE {
            ((ABSOLUTE_SIZE - min_off) + 3) & !3
        } else {
            0
        };
        let Some(total) = end_off.checked_add(delta) else {
            return guest::fail(ERROR_INVALID_SECURITY_DESCR);
        };
        (delta, total.max(ABSOLUTE_SIZE))
    };

    let Ok(needed_u32) = u32::try_from(needed) else {
        return guest::fail(ERROR_INVALID_SECURITY_DESCR);
    };
    if capacity < needed {
        if let Err(code) = guest::write(buffer_size, &needed_u32.to_le_bytes()) {
            return guest::fail(code);
        }
        return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::writable(sd, needed) {
        return guest::fail(err::ERROR_NOACCESS);
    }

    // Snapshot the payload before modifying the overlapping region in place.
    let payload = if min_off != usize::MAX && delta > 0 {
        let mut bytes = vec![0u8; end_off - min_off];
        if read_guest_io_bytes(sd.wrapping_add(min_off).cast_const(), &mut bytes).is_err() {
            return guest::fail(err::ERROR_NOACCESS);
        }
        Some(bytes)
    } else {
        None
    };

    let mut abs_header = [0u8; ABSOLUTE_SIZE];
    abs_header[0] = 1;
    abs_header[1] = sbz1;
    let new_control = control & !SE_SELF_RELATIVE;
    abs_header[2..4].copy_from_slice(&new_control.to_le_bytes());
    let base = sd as usize;
    for i in 0..4 {
        let ptr_val = if active[i] {
            match base.checked_add(raw_offsets[i] + delta) {
                Some(addr) => addr,
                None => return guest::fail(ERROR_INVALID_SECURITY_DESCR),
            }
        } else {
            0
        };
        let slot = 8 + i * 8;
        abs_header[slot..slot + 8].copy_from_slice(&ptr_val.to_le_bytes());
    }

    if let Some(bytes) = payload {
        if let Err(code) = guest::write(sd.wrapping_add(min_off + delta), &bytes) {
            return guest::fail(code);
        }
    }
    if let Err(code) = guest::write(sd, &abs_header) {
        return guest::fail(code);
    }
    TRUE
}

#[repr(C)]
struct ObjectTypeEntry {
    level: u16,
    sbz: u16,
    pad: u32,
    object_type: *const [u8; 16],
}

const _: () = assert!(std::mem::size_of::<ObjectTypeEntry>() == 16);

struct ParsedObjectTree {
    levels: Vec<u16>,
    guids: Vec<[u8; 16]>,
}

impl ParsedObjectTree {
    unsafe fn read(list: *const u8, count: u32, allow_empty: bool) -> Result<Self, u32> {
        if list.is_null() && count == 0 {
            if allow_empty {
                return Ok(Self {
                    levels: Vec::new(),
                    guids: Vec::new(),
                });
            }
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if list.is_null() || count == 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if count > 4096 {
            log::warn!("AccessCheckByType*: object hierarchy exceeds 4096 entries");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let n = count as usize;
        let mut levels = Vec::with_capacity(n);
        let mut guids = Vec::with_capacity(n);
        let mut seen = HashSet::with_capacity(n);
        let mut depth = 0usize;
        for i in 0..n {
            let item = guest::read::<16>(list.wrapping_add(i * 16))?;
            let level = u16::from_le_bytes([item[0], item[1]]);
            let sbz = u16::from_le_bytes([item[2], item[3]]);
            let lvl = usize::from(level);
            if lvl > 4 || lvl > depth || (lvl == 0 && i != 0) || sbz != 0 {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let guid_ptr = usize::from_le_bytes(item[8..16].try_into().unwrap()) as *const u8;
            if guid_ptr.is_null() {
                return Err(err::ERROR_NOACCESS);
            }
            let guid = guest::read::<16>(guid_ptr)?;
            if !seen.insert(guid) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            depth = lvl + 1;
            levels.push(level);
            guids.push(guid);
        }
        Ok(Self { levels, guids })
    }

    fn sublist(&self, index: usize) -> Vec<ObjectTypeEntry> {
        // Collect ancestor path from root (level 0) to parent of `index`.
        let mut ancestors = Vec::new();
        let mut target_level = self.levels[index];
        for j in (0..index).rev() {
            if self.levels[j] < target_level {
                ancestors.push(j);
                target_level = self.levels[j];
                if target_level == 0 {
                    break;
                }
            }
        }
        ancestors.reverse();

        // Collect `index` and all of its descendants in preorder.
        let mut end = index + 1;
        while end < self.levels.len() && self.levels[end] > self.levels[index] {
            end += 1;
        }

        let mut entries = Vec::with_capacity(ancestors.len() + (end - index));
        for idx in ancestors.into_iter().chain(index..end) {
            entries.push(ObjectTypeEntry {
                level: self.levels[idx],
                sbz: 0,
                pad: 0,
                object_type: &self.guids[idx],
            });
        }
        entries
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AccessCheckByTypeResultList(
    sd: *const u8,
    principal: *const u8,
    token: HANDLE,
    desired: u32,
    list: *const u8,
    count: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted_list: *mut u32,
    status_list: *mut u32,
) -> BOOL {
    if list.is_null() || count == 0 || length.is_null() || granted_list.is_null() || status_list.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let priv_size = match guest::read::<4>(length.cast()) {
        Ok(bytes) => u32::from_le_bytes(bytes),
        Err(code) => return guest::fail(code),
    };
    let out_bytes = match (count as usize).checked_mul(4) {
        Some(n) => n,
        None => return guest::fail(err::ERROR_INVALID_PARAMETER),
    };
    if !guest::writable(length, 4)
        || !guest::writable(granted_list, out_bytes)
        || !guest::writable(status_list, out_bytes)
        || (priv_size != 0
            && (privileges.is_null()
                || !guest::writable(privileges, priv_size.min(PRIVILEGE_SET_SIZE) as usize)))
    {
        return guest::fail(err::ERROR_NOACCESS);
    }

    let tree = match ParsedObjectTree::read(list, count, false) {
        Ok(tree) => tree,
        Err(code) => return guest::fail(code),
    };

    let n = tree.levels.len();
    let mut granted_results = Vec::with_capacity(n);
    let mut status_results = Vec::with_capacity(n);
    let saved_error = crate::teb::last_error();

    for i in 0..n {
        let sublist = tree.sublist(i);
        let mut entry_granted = 0u32;
        let mut entry_status = FALSE;
        let mut local_priv = [0u8; PRIVILEGE_SET_SIZE as usize];
        let mut local_priv_len = PRIVILEGE_SET_SIZE;
        let (priv_ptr, priv_len_ptr) = if i == 0 {
            (privileges, length)
        } else {
            (local_priv.as_mut_ptr(), &mut local_priv_len as *mut u32)
        };
        let ok = advapi32::AccessCheckByType(
            sd,
            principal,
            token,
            desired,
            sublist.as_ptr().cast(),
            sublist.len() as u32,
            mapping,
            priv_ptr,
            priv_len_ptr,
            &mut entry_granted,
            &mut entry_status,
        );
        if ok == FALSE {
            return FALSE;
        }
        if entry_status != FALSE {
            granted_results.push(entry_granted);
            status_results.push(err::ERROR_SUCCESS);
        } else {
            granted_results.push(0);
            status_results.push(crate::teb::last_error());
        }
    }

    let granted_bytes: Vec<u8> = granted_results
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let status_bytes: Vec<u8> = status_results
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    if let Err(code) = guest::write(granted_list, &granted_bytes)
        .and_then(|_| guest::write(status_list, &status_bytes))
    {
        return guest::fail(code);
    }
    crate::teb::set_last_error(saved_error);
    TRUE
}

unsafe fn validate_sid(ptr: *const u8) -> Result<(), u32> {
    let head = guest::read::<8>(ptr)?;
    if head[0] != 1 || head[1] > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let len = 8 + usize::from(head[1]) * 4;
    let mut bytes = vec![0u8; len];
    if read_guest_io_bytes(ptr, &mut bytes).is_err() || advapi32::IsValidSid(bytes.as_ptr()) == FALSE {
        return Err(ERROR_INVALID_SID);
    }
    Ok(())
}

unsafe fn validate_descriptor_with_owner_group(sd: *const u8) -> Result<(), u32> {
    if sd.is_null() || descriptor::valid(sd) == 0 {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let mut owner = null_mut();
    let mut group = null_mut();
    let mut defaulted = 0u8;
    if descriptor::get_sid(sd, &mut owner, &mut defaulted, false) != 0
        || descriptor::get_sid(sd, &mut group, &mut defaulted, true) != 0
        || owner.is_null()
        || group.is_null()
    {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    Ok(())
}

unsafe fn validate_impersonation_token(explicit: Option<HANDLE>) -> Result<(), u32> {
    let (tok, owned) = match explicit {
        Some(handle) => {
            if handle.is_null() {
                return Err(err::ERROR_INVALID_HANDLE);
            }
            (handle, false)
        }
        None => {
            let mut handle = null_mut();
            if advapi32::OpenThreadToken(-2isize as HANDLE, 8, TRUE, &mut handle) == FALSE {
                return Err(ERROR_NO_IMPERSONATION_TOKEN);
            }
            (handle, true)
        }
    };
    let result = (|| -> Result<(), u32> {
        let mut kind = 0u32;
        let mut ret = 0u32;
        if advapi32::GetTokenInformation(tok, 8, (&mut kind as *mut u32).cast(), 4, &mut ret) == FALSE {
            return Err(crate::teb::last_error());
        }
        if kind != TOKEN_IMPERSONATION {
            return Err(ERROR_NO_IMPERSONATION_TOKEN);
        }
        let mut level = 0u32;
        if advapi32::GetTokenInformation(tok, 9, (&mut level as *mut u32).cast(), 4, &mut ret) == FALSE {
            return Err(crate::teb::last_error());
        }
        if level == 0 {
            return Err(ERROR_BAD_IMPERSONATION_LEVEL);
        }
        Ok(())
    })();
    if owned {
        crate::handles::close(tok);
    }
    result
}

unsafe fn process_has_audit_privilege() -> bool {
    let mut set = [1u32, 1, SE_AUDIT_PRIVILEGE_LUID, 0, 0];
    let mut granted = 0u8;
    advapi32::privilege_check(
        -4isize as HANDLE,
        set.as_mut_ptr().cast(),
        &mut granted,
        false,
    )
    .is_ok()
        && granted != 0
}

#[allow(clippy::too_many_arguments)]
unsafe fn check_by_type_audit_alarm(
    subsystem: LPCWSTR,
    explicit_token: Option<HANDLE>,
    object_type_name: LPCWSTR,
    object_name: LPCWSTR,
    sd: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type: u32,
    flags: u32,
    list: *const u8,
    count: u32,
    mapping: *const u8,
    granted: *mut u32,
    status: *mut u32,
    generate_on_close: *mut BOOL,
    result_list: bool,
) -> Result<(), u32> {
    if audit_type > 1 || flags & !AUDIT_ALLOW_NO_PRIVILEGE != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if granted.is_null() || status.is_null() || generate_on_close.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let out_count = if result_list {
        if count == 0 || list.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        count as usize
    } else {
        1
    };
    let out_bytes = out_count
        .checked_mul(4)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if !guest::writable(granted, out_bytes)
        || !guest::writable(status, out_bytes)
        || !guest::writable(generate_on_close, 4)
    {
        return Err(err::ERROR_NOACCESS);
    }
    if subsystem.is_null() || object_type_name.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    guest::wide(subsystem, 32768)?;
    guest::wide(object_type_name, 32768)?;
    if !object_name.is_null() {
        guest::wide(object_name, 32768)?;
    }
    validate_descriptor_with_owner_group(sd)?;
    if !principal.is_null() {
        validate_sid(principal)?;
    }
    if mapping.is_null() {
        return Err(err::ERROR_NOACCESS);
    }
    guest::read::<16>(mapping)?;
    ParsedObjectTree::read(list, count, !result_list)?;
    if desired & GENERIC_MASK != 0 {
        return Err(ERROR_GENERIC_NOT_MAPPED);
    }
    validate_impersonation_token(explicit_token)?;
    if flags & AUDIT_ALLOW_NO_PRIVILEGE == 0 && !process_has_audit_privilege() {
        return Err(err::ERROR_PRIVILEGE_NOT_HELD);
    }
    log::warn!(
        "kernelbase!AccessCheckByType*AndAuditAlarmW: security audit alarm rejected; standalone guest has no Security Event Log audit service"
    );
    Err(err::ERROR_NOT_SUPPORTED)
}

// Win64 stack arguments 9..16 occupy distinct eight-byte slots. On Darwin
// arm64, consecutive 32-bit stack arguments would pack tightly unless typed
// as pointer-sized slots.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AccessCheckByTypeAndAuditAlarmW(
    subsystem: LPCWSTR,
    _handle_id: LPVOID,
    object_type_name: LPCWSTR,
    object_name: LPCWSTR,
    sd: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type: u32,
    flags_slot: usize,
    list: *const u8,
    count_slot: usize,
    mapping: *const u8,
    _object_creation_slot: usize,
    granted: *mut u32,
    access_status: *mut BOOL,
    generate_on_close: *mut BOOL,
) -> BOOL {
    match check_by_type_audit_alarm(
        subsystem,
        None,
        object_type_name,
        object_name,
        sd,
        principal,
        desired,
        audit_type,
        flags_slot as u32,
        list,
        count_slot as u32,
        mapping,
        granted,
        access_status.cast(),
        generate_on_close,
        false,
    ) {
        Ok(()) => TRUE,
        Err(code) => guest::fail(code),
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AccessCheckByTypeResultListAndAuditAlarmW(
    subsystem: LPCWSTR,
    _handle_id: LPVOID,
    object_type_name: LPCWSTR,
    object_name: LPCWSTR,
    sd: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type: u32,
    flags_slot: usize,
    list: *const u8,
    count_slot: usize,
    mapping: *const u8,
    _object_creation_slot: usize,
    granted_list: *mut u32,
    status_list: *mut u32,
    generate_on_close: *mut BOOL,
) -> BOOL {
    match check_by_type_audit_alarm(
        subsystem,
        None,
        object_type_name,
        object_name,
        sd,
        principal,
        desired,
        audit_type,
        flags_slot as u32,
        list,
        count_slot as u32,
        mapping,
        granted_list,
        status_list,
        generate_on_close,
        true,
    ) {
        Ok(()) => TRUE,
        Err(code) => guest::fail(code),
    }
}

#[cfg(not(target_arch = "aarch64"))]
pub use audit_by_handle as AccessCheckByTypeResultListAndAuditAlarmByHandleW;

// The ARM64 host dispatcher forwards only slots 1..=16. Slot 17 in its
// native frame contains a saved register, not the guest's output pointer.
#[cfg(target_arch = "aarch64")]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AccessCheckByTypeResultListAndAuditAlarmByHandleW(
    subsystem: LPCWSTR,
    handle_id: LPVOID,
    client_token: HANDLE,
    object_type_name: LPCWSTR,
    object_name: LPCWSTR,
    sd: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type_slot: usize,
    flags_slot: usize,
    list: *const u8,
    count_slot: usize,
    mapping: *const u8,
    object_creation_slot: usize,
    granted_list: *mut u32,
    status_list: *mut u32,
) -> BOOL {
    let (rsp, limit) = crate::incoming_rsp();
    // The published window starts at the caller's 32 bytes of shadow space.
    if rsp == 0 || limit.saturating_sub(rsp) < 17 * 8 {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let Ok(slot) = guest::read::<8>((rsp + 16 * 8) as *const u8) else {
        return guest::fail(err::ERROR_NOACCESS);
    };
    audit_by_handle(
        subsystem, handle_id, client_token, object_type_name, object_name, sd, principal,
        desired, audit_type_slot, flags_slot, list, count_slot, mapping, object_creation_slot,
        granted_list, status_list, u64::from_le_bytes(slot) as *mut BOOL,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn audit_by_handle(
    subsystem: LPCWSTR,
    _handle_id: LPVOID,
    client_token: HANDLE,
    object_type_name: LPCWSTR,
    object_name: LPCWSTR,
    sd: *const u8,
    principal: *const u8,
    desired: u32,
    audit_type_slot: usize,
    flags_slot: usize,
    list: *const u8,
    count_slot: usize,
    mapping: *const u8,
    _object_creation_slot: usize,
    granted_list: *mut u32,
    status_list: *mut u32,
    generate_on_close: *mut BOOL,
) -> BOOL {
    match check_by_type_audit_alarm(
        subsystem,
        Some(client_token),
        object_type_name,
        object_name,
        sd,
        principal,
        desired,
        audit_type_slot as u32,
        flags_slot as u32,
        list,
        count_slot as u32,
        mapping,
        granted_list,
        status_list,
        generate_on_close,
        true,
    ) {
        Ok(()) => TRUE,
        Err(code) => guest::fail(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::{handles, teb};
    use std::ptr::null;

    const MAPPING: [u32; 4] = [0x1, 0x2, 0x4, 0x7];
    const GUID_ROOT: [u8; 16] = [1; 16];
    const GUID_SET: [u8; 16] = [2; 16];
    const GUID_ALLOW: [u8; 16] = [3; 16];
    const GUID_DENY: [u8; 16] = [4; 16];

    fn make_impersonation_token() -> HANDLE {
        let mut source = null_mut();
        let mut tok = null_mut();
        unsafe {
            assert_eq!(advapi32::OpenProcessToken(crate::handles::CURRENT_PROCESS, 0xa, &mut source), TRUE);
            assert_eq!(advapi32::DuplicateTokenEx(
                source, 0xc, null_mut(), 2, TOKEN_IMPERSONATION, &mut tok,
            ), TRUE);
            assert!(crate::handles::close(source));
        }
        tok
    }

    fn build_object_ace(ace_type: u8, mask: u32, guid: &[u8; 16], sid: &[u8]) -> Vec<u8> {
        let size = (4 + 4 + 4 + 16 + sid.len()) as u16;
        let mut ace = Vec::with_capacity(size as usize);
        ace.push(ace_type);
        ace.push(0); // flags
        ace.extend_from_slice(&size.to_le_bytes());
        ace.extend_from_slice(&mask.to_le_bytes());
        ace.extend_from_slice(&1u32.to_le_bytes()); // ACE_OBJECT_TYPE_PRESENT
        ace.extend_from_slice(guid);
        ace.extend_from_slice(sid);
        ace
    }

    fn build_acl(aces: &[Vec<u8>]) -> Vec<u8> {
        let total = 8 + aces.iter().map(Vec::len).sum::<usize>();
        let mut acl = Vec::with_capacity(total);
        acl.push(4); // ACL_REVISION_DS
        acl.push(0);
        acl.extend_from_slice(&(total as u16).to_le_bytes());
        acl.extend_from_slice(&(aces.len() as u16).to_le_bytes());
        acl.extend_from_slice(&0u16.to_le_bytes());
        for ace in aces {
            acl.extend_from_slice(ace);
        }
        acl
    }

    fn build_relative_sd(owner: &[u8], group: &[u8], dacl: Option<&[u8]>) -> Vec<u8> {
        let mut abs = [0u8; ABSOLUTE_SIZE];
        unsafe {
            assert_eq!(advapi32::InitializeSecurityDescriptor(abs.as_mut_ptr(), 1), TRUE);
            assert_eq!(
                advapi32::SetSecurityDescriptorOwner(abs.as_mut_ptr(), owner.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                advapi32::SetSecurityDescriptorGroup(abs.as_mut_ptr(), group.as_ptr(), FALSE),
                TRUE
            );
            if let Some(dacl) = dacl {
                assert_eq!(
                    advapi32::SetSecurityDescriptorDacl(abs.as_mut_ptr(), TRUE, dacl.as_ptr(), FALSE),
                    TRUE
                );
            }
            let mut size = 0u32;
            assert_eq!(advapi32::MakeSelfRelativeSD(abs.as_ptr(), null_mut(), &mut size), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let mut rel = vec![0u8; size as usize];
            assert_eq!(
                advapi32::MakeSelfRelativeSD(abs.as_ptr(), rel.as_mut_ptr(), &mut size),
                TRUE
            );
            rel
        }
    }

    #[test]
    fn valid_relative_and_make_absolute_sd2_round_trip_unaligned() {
        let user = advapi32::token_user_sid();
        let rel = build_relative_sd(&user, &user, None);
        let rel_len = rel.len() as u32;
        let expected_abs_len = rel_len + 20;

        let mut backing = vec![0xabu8; expected_abs_len as usize + 8];
        let sd = backing.as_mut_ptr().wrapping_add(1);
        unsafe {
            std::ptr::copy_nonoverlapping(rel.as_ptr(), sd, rel.len());

            assert_eq!(IsValidRelativeSecurityDescriptor(sd, rel_len, 3), TRUE);
            assert_eq!(IsValidRelativeSecurityDescriptor(sd, rel_len - 1, 0), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_SECURITY_DESCR);

            let mut size_box = [0xeeu8; 6];
            let size_ptr = size_box.as_mut_ptr().add(1).cast::<u32>();
            size_ptr.write_unaligned(rel_len);
            assert_eq!(MakeAbsoluteSD2(sd, size_ptr), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size_ptr.read_unaligned(), expected_abs_len);
            assert_eq!((size_box[0], size_box[5]), (0xee, 0xee));

            assert_eq!(MakeAbsoluteSD2(sd, size_ptr), TRUE);
            assert_eq!(advapi32::IsValidSecurityDescriptor(sd), TRUE);
            assert_eq!(IsValidRelativeSecurityDescriptor(sd, expected_abs_len, 0), FALSE);
            assert_eq!(MakeAbsoluteSD2(sd, size_ptr), FALSE);
            assert_eq!(teb::last_error(), ERROR_BAD_DESCRIPTOR_FORMAT);

            let mut owner = null_mut();
            let mut defaulted = TRUE;
            assert_eq!(
                advapi32::GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted),
                TRUE
            );
            assert!(!owner.is_null());
            let mut actual_owner = vec![0u8; user.len()];
            std::ptr::copy_nonoverlapping(owner, actual_owner.as_mut_ptr(), user.len());
            assert_eq!(actual_owner, user);
            assert_eq!(backing[0], 0xab);
            assert_eq!(backing[1 + expected_abs_len as usize], 0xab);
        }
    }

    #[test]
    fn result_list_evaluates_object_hierarchy_per_entry() {
        let user = advapi32::token_user_sid();
        let everyone: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        let dacl = build_acl(&[
            build_object_ace(6, 0x10, &GUID_DENY, &user),   // deny 0x10 on GUID_DENY
            build_object_ace(5, 0x10, &GUID_ROOT, &everyone), // allow 0x10 on GUID_ROOT subtree
        ]);
        let rel = build_relative_sd(&user, &user, Some(&dacl));
        let tok = make_impersonation_token();

        let entries = [
            ObjectTypeEntry { level: 0, sbz: 0, pad: 0, object_type: &GUID_ROOT },
            ObjectTypeEntry { level: 1, sbz: 0, pad: 0, object_type: &GUID_SET },
            ObjectTypeEntry { level: 2, sbz: 0, pad: 0, object_type: &GUID_ALLOW },
            ObjectTypeEntry { level: 2, sbz: 0, pad: 0, object_type: &GUID_DENY },
        ];

        let mut priv_buf = [0u8; 20];
        let mut priv_len = 16u32;
        let mut granted_raw = [0xccu8; 18];
        let mut status_raw = [0xddu8; 18];
        let granted = granted_raw.as_mut_ptr().wrapping_add(1).cast::<u32>();
        let status = status_raw.as_mut_ptr().wrapping_add(1).cast::<u32>();

        unsafe {
            assert_eq!(
                AccessCheckByTypeResultList(
                    rel.as_ptr(),
                    null(),
                    tok,
                    0x10,
                    entries.as_ptr().cast(),
                    entries.len() as u32,
                    MAPPING.as_ptr().cast(),
                    priv_buf.as_mut_ptr(),
                    &mut priv_len,
                    granted,
                    status,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(priv_len, 20);

            teb::set_last_error(0x4242);
            assert_eq!(
                AccessCheckByTypeResultList(
                    rel.as_ptr(),
                    null(),
                    tok,
                    0x10,
                    entries.as_ptr().cast(),
                    entries.len() as u32,
                    MAPPING.as_ptr().cast(),
                    priv_buf.as_mut_ptr(),
                    &mut priv_len,
                    granted,
                    status,
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x4242);
            let got_granted = [
                granted.read_unaligned(),
                granted.add(1).read_unaligned(),
                granted.add(2).read_unaligned(),
                granted.add(3).read_unaligned(),
            ];
            let got_status = [
                status.read_unaligned(),
                status.add(1).read_unaligned(),
                status.add(2).read_unaligned(),
                status.add(3).read_unaligned(),
            ];
            assert_eq!(got_granted, [0, 0, 0x10, 0]);
            assert_eq!(
                got_status,
                [
                    err::ERROR_ACCESS_DENIED,
                    err::ERROR_ACCESS_DENIED,
                    err::ERROR_SUCCESS,
                    err::ERROR_ACCESS_DENIED
                ]
            );
            assert_eq!(
                (granted_raw[0], granted_raw[17], status_raw[0], status_raw[17]),
                (0xcc, 0xcc, 0xdd, 0xdd)
            );
        }
        assert!(handles::close(tok));
    }

    #[test]
    fn audit_alarm_variants_validate_inputs_tokens_and_privilege_without_faking_audit() {
        let user = advapi32::token_user_sid();
        let rel = build_relative_sd(&user, &user, None);
        let tok = make_impersonation_token();
        let sub = to_wide_z("Sub");
        let kind = to_wide_z("Obj");
        let name = to_wide_z("Name");
        let entry = ObjectTypeEntry {
            level: 0,
            sbz: 0,
            pad: 0,
            object_type: &GUID_ROOT,
        };
        let mut granted = 0x5555_5555u32;
        let mut status = 0x6666_6666u32;
        let mut on_close = 0x7777_7777i32;

        unsafe {
            // Unmapped generic access fails before token lookup.
            assert_eq!(
                audit_by_handle(
                    sub.as_ptr(),
                    null_mut(),
                    tok,
                    kind.as_ptr(),
                    name.as_ptr(),
                    rel.as_ptr(),
                    null(),
                    0x8000_0000,
                    0,
                    0,
                    (&entry as *const ObjectTypeEntry).cast(),
                    1,
                    MAPPING.as_ptr().cast(),
                    0,
                    &mut granted,
                    &mut status,
                    &mut on_close,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_GENERIC_NOT_MAPPED);

            // Missing SeAuditPrivilege returns ERROR_PRIVILEGE_NOT_HELD.
            assert_eq!(
                audit_by_handle(
                    sub.as_ptr(),
                    null_mut(),
                    tok,
                    kind.as_ptr(),
                    null(),
                    rel.as_ptr(),
                    null(),
                    0x1,
                    0,
                    0,
                    (&entry as *const ObjectTypeEntry).cast(),
                    1,
                    MAPPING.as_ptr().cast(),
                    0,
                    &mut granted,
                    &mut status,
                    &mut on_close,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);

            // AUDIT_ALLOW_NO_PRIVILEGE reaches the unsupported audit-log boundary.
            assert_eq!(
                audit_by_handle(
                    sub.as_ptr(),
                    null_mut(),
                    tok,
                    kind.as_ptr(),
                    name.as_ptr(),
                    rel.as_ptr(),
                    null(),
                    0x1,
                    0,
                    AUDIT_ALLOW_NO_PRIVILEGE as usize,
                    (&entry as *const ObjectTypeEntry).cast(),
                    1,
                    MAPPING.as_ptr().cast(),
                    0,
                    &mut granted,
                    &mut status,
                    &mut on_close,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Thread-impersonation variants fail without an impersonation token,
            // then enforce SeAuditPrivilege once impersonating.
            assert_eq!(
                AccessCheckByTypeAndAuditAlarmW(
                    sub.as_ptr(),
                    null_mut(),
                    kind.as_ptr(),
                    name.as_ptr(),
                    rel.as_ptr(),
                    null(),
                    0x1,
                    0,
                    0,
                    null(),
                    0,
                    MAPPING.as_ptr().cast(),
                    0,
                    &mut granted,
                    (&mut status as *mut u32).cast(),
                    &mut on_close,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NO_IMPERSONATION_TOKEN);

            assert_eq!(advapi32::ImpersonateLoggedOnUser(tok), TRUE);
            let res = AccessCheckByTypeResultListAndAuditAlarmW(
                sub.as_ptr(),
                null_mut(),
                kind.as_ptr(),
                name.as_ptr(),
                rel.as_ptr(),
                null(),
                0x1,
                0,
                0,
                (&entry as *const ObjectTypeEntry).cast(),
                1,
                MAPPING.as_ptr().cast(),
                0,
                &mut granted,
                &mut status,
                &mut on_close,
            );
            let res_err = teb::last_error();
            assert_eq!(advapi32::RevertToSelf(), TRUE);
            assert_eq!(res, FALSE);
            assert_eq!(res_err, err::ERROR_PRIVILEGE_NOT_HELD);

            assert_eq!((granted, status, on_close), (0x5555_5555, 0x6666_6666, 0x7777_7777));
        }
        assert!(handles::close(tok));
    }
}
