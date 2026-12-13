//! NT RTL security descriptor construction and granted-access helpers
//! (`RtlCreateAndSetSD`, `RtlCreateUserSecurityObject`,
//! `RtlNewSecurityGrantedAccess`).
//!
//! Structure layout (`RTL_ACE_DATA`) and prototypes follow ReactOS
//! `sdk/lib/rtl/security.c` & `sdk/include/ndk/rtltypes.h`, and PHNT `ntrtl.h`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlAddAccessAllowedAceEx, RtlAddAccessDeniedAceEx, RtlAddAuditAccessAceEx, RtlAllocateHeap,
    RtlCreateAcl, RtlCreateSecurityDescriptor, RtlDeleteSecurityObject, RtlFreeHeap, RtlLengthSid,
    RtlMakeSelfRelativeSD, RtlMapGenericMask, RtlNewSecurityObject, RtlSetDaclSecurityDescriptor,
    RtlSetGroupSecurityDescriptor, RtlSetOwnerSecurityDescriptor, RtlSetSaclSecurityDescriptor,
    RtlValidSid, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::advapi32;
use crate::heap;
use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const ACL_REVISION: u32 = 2;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_AUDIT_ACE_TYPE: u8 = 2;
const SUCCESSFUL_ACCESS_ACE_FLAG: u8 = 0x40;
const FAILED_ACCESS_ACE_FLAG: u8 = 0x80;

const WRITE_OWNER: u32 = 0x0008_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
const SE_PRIVILEGE_USED_FOR_ACCESS: u32 = 0x8000_0000;
const SE_SECURITY_PRIVILEGE_LUID: u32 = 8;
const SE_TAKE_OWNERSHIP_PRIVILEGE_LUID: u32 = 9;
const MAX_ACE_DATA_COUNT: u32 = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
struct RtlAceData {
    ace_type: u8,
    inherit_flags: u8,
    ace_flags: u8,
    _pad: u8,
    access_mask: u32,
    sid: *const *const u8,
}

const _: () = {
    assert!(size_of::<RtlAceData>() == 16);
    assert!(offset_of!(RtlAceData, access_mask) == 4);
    assert!(offset_of!(RtlAceData, sid) == 8);
};

pub unsafe extern "win64" fn RtlCreateAndSetSD(
    ace_data: *const u8,
    ace_count: u32,
    owner_sid: *const u8,
    group_sid: *const u8,
    new_descriptor: *mut *mut u8,
) -> NTSTATUS {
    if new_descriptor.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if memory::inaccessible(new_descriptor as usize, size_of::<*mut u8>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    new_descriptor.write_unaligned(null_mut());

    if ace_count > MAX_ACE_DATA_COUNT {
        return STATUS_INVALID_PARAMETER;
    }
    if ace_count > 0 {
        if ace_data.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        let table_bytes = (ace_count as usize) * size_of::<RtlAceData>();
        if memory::inaccessible(ace_data as usize, table_bytes, false).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
    }

    let mut dacl_size = 8usize;
    let mut sacl_size = 8usize;
    let mut has_dacl = false;
    let mut has_sacl = false;
    let mut entries = Vec::new();

    for i in 0..ace_count as usize {
        let ace = ace_data.cast::<RtlAceData>().add(i).read_unaligned();
        if ace.sid.is_null()
            || memory::inaccessible(ace.sid as usize, size_of::<*const u8>(), false).is_some()
        {
            return STATUS_INVALID_PARAMETER;
        }
        let sid = ace.sid.read_unaligned();
        if sid.is_null() || RtlValidSid(sid) == 0 {
            return STATUS_INVALID_PARAMETER;
        }
        let sid_len = RtlLengthSid(sid) as usize;
        // Standard ACE header (4) + ACCESS_MASK (4) + SID bytes.
        let ace_len = 8 + sid_len;
        match ace.ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE => {
                has_dacl = true;
                dacl_size = dacl_size.saturating_add(ace_len);
            }
            SYSTEM_AUDIT_ACE_TYPE => {
                has_sacl = true;
                sacl_size = sacl_size.saturating_add(ace_len);
            }
            _ => return STATUS_INVALID_PARAMETER,
        }
        entries.push((ace, sid));
    }

    if dacl_size > usize::from(u16::MAX) || sacl_size > usize::from(u16::MAX) {
        return STATUS_INVALID_PARAMETER;
    }

    let mut dacl_buf = if has_dacl {
        let mut v = vec![0u8; dacl_size];
        let st = RtlCreateAcl(v.as_mut_ptr(), dacl_size as u32, ACL_REVISION);
        if st != STATUS_SUCCESS {
            return st;
        }
        Some(v)
    } else {
        None
    };

    let mut sacl_buf = if has_sacl {
        let mut v = vec![0u8; sacl_size];
        let st = RtlCreateAcl(v.as_mut_ptr(), sacl_size as u32, ACL_REVISION);
        if st != STATUS_SUCCESS {
            return st;
        }
        Some(v)
    } else {
        None
    };

    for (ace, sid) in entries {
        let flags = u32::from(ace.inherit_flags | ace.ace_flags);
        let st = match ace.ace_type {
            ACCESS_ALLOWED_ACE_TYPE => RtlAddAccessAllowedAceEx(
                dacl_buf.as_mut().unwrap().as_mut_ptr(),
                ACL_REVISION,
                flags,
                ace.access_mask,
                sid,
            ),
            ACCESS_DENIED_ACE_TYPE => RtlAddAccessDeniedAceEx(
                dacl_buf.as_mut().unwrap().as_mut_ptr(),
                ACL_REVISION,
                flags,
                ace.access_mask,
                sid,
            ),
            SYSTEM_AUDIT_ACE_TYPE => RtlAddAuditAccessAceEx(
                sacl_buf.as_mut().unwrap().as_mut_ptr(),
                ACL_REVISION,
                u32::from(ace.inherit_flags),
                ace.access_mask,
                sid,
                (ace.ace_flags & SUCCESSFUL_ACCESS_ACE_FLAG != 0) as u8,
                (ace.ace_flags & FAILED_ACCESS_ACE_FLAG != 0) as u8,
            ),
            _ => STATUS_INVALID_PARAMETER,
        };
        if st != STATUS_SUCCESS {
            return st;
        }
    }

    // Build an absolute Win64 SECURITY_DESCRIPTOR (40 bytes) then convert to
    // a process-heap self-relative descriptor releasable via RtlDeleteSecurityObject.
    let mut abs_sd = [0u8; 40];
    let st = RtlCreateSecurityDescriptor(abs_sd.as_mut_ptr(), SECURITY_DESCRIPTOR_REVISION);
    if st != STATUS_SUCCESS {
        return st;
    }
    if !owner_sid.is_null() {
        let st = RtlSetOwnerSecurityDescriptor(abs_sd.as_mut_ptr(), owner_sid, 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    if !group_sid.is_null() {
        let st = RtlSetGroupSecurityDescriptor(abs_sd.as_mut_ptr(), group_sid, 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    if let Some(ref mut dacl) = dacl_buf {
        let st = RtlSetDaclSecurityDescriptor(abs_sd.as_mut_ptr(), 1, dacl.as_mut_ptr(), 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    if let Some(ref mut sacl) = sacl_buf {
        let st = RtlSetSaclSecurityDescriptor(abs_sd.as_mut_ptr(), 1, sacl.as_mut_ptr(), 0);
        if st != STATUS_SUCCESS {
            return st;
        }
    }

    let mut needed = 0u32;
    let probe = RtlMakeSelfRelativeSD(abs_sd.as_ptr(), null_mut(), &mut needed);
    if probe != STATUS_BUFFER_TOO_SMALL && probe != STATUS_SUCCESS {
        return probe;
    }
    let out = RtlAllocateHeap(heap::process_heap(), 0, needed as usize).cast::<u8>();
    if out.is_null() {
        return STATUS_NO_MEMORY;
    }
    let st = RtlMakeSelfRelativeSD(abs_sd.as_ptr(), out, &mut needed);
    if st != STATUS_SUCCESS {
        RtlFreeHeap(heap::process_heap(), 0, out.cast());
        return st;
    }
    new_descriptor.write_unaligned(out);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlCreateUserSecurityObject(
    ace_data: *const u8,
    ace_count: u32,
    owner_sid: *const u8,
    group_sid: *const u8,
    is_directory_object: u8,
    generic_mapping: *const u8,
    new_descriptor: *mut *mut u8,
) -> NTSTATUS {
    if generic_mapping.is_null() || new_descriptor.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut creator_sd: *mut u8 = null_mut();
    let st = RtlCreateAndSetSD(ace_data, ace_count, owner_sid, group_sid, &mut creator_sd);
    if st != STATUS_SUCCESS {
        return st;
    }
    let st = RtlNewSecurityObject(
        null(),
        creator_sd,
        new_descriptor,
        is_directory_object,
        -6isize as HANDLE, // Effective guest token, including thread impersonation.
        generic_mapping,
    );
    let _ = RtlDeleteSecurityObject(&mut creator_sd);
    st
}

unsafe fn token_has_privilege(token: HANDLE, luid_low: u32) -> Result<bool, NTSTATUS> {
    // PRIVILEGE_SET with 1 LUID_AND_ATTRIBUTES (20 bytes).
    let mut set = [0u8; 20];
    set[0..4].copy_from_slice(&1u32.to_le_bytes()); // PrivilegeCount = 1
    set[4..8].copy_from_slice(&1u32.to_le_bytes()); // Control = PRIVILEGE_SET_ALL_NECESSARY
    set[8..12].copy_from_slice(&luid_low.to_le_bytes()); // Luid.LowPart
    let mut granted = 0u8;
    match advapi32::privilege_check(token, set.as_mut_ptr(), &mut granted, false) {
        Ok(()) => Ok(granted != 0),
        Err(code) => Err(super::user_security::ntstatus(code)),
    }
}

pub unsafe extern "win64" fn RtlNewSecurityGrantedAccess(
    desired_access: u32,
    privileges: *mut u8,
    length: *mut u32,
    token: HANDLE,
    generic_mapping: *const u8,
    remaining_desired_access: *mut u32,
) -> NTSTATUS {
    if length.is_null() || remaining_desired_access.is_null() || generic_mapping.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if memory::inaccessible(length as usize, size_of::<u32>(), true).is_some()
        || memory::inaccessible(remaining_desired_access as usize, size_of::<u32>(), true).is_some()
        || memory::inaccessible(generic_mapping as usize, 16, false).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let token = if token.is_null() { -6isize as HANDLE } else { token };
    if let Err(error) = advapi32::token_modified_id(token) {
        return super::user_security::ntstatus(error);
    }
    let mut remaining = desired_access;
    RtlMapGenericMask(&mut remaining, generic_mapping.cast());

    let mut used_luids = Vec::new();
    if remaining & ACCESS_SYSTEM_SECURITY != 0 {
        match token_has_privilege(token, SE_SECURITY_PRIVILEGE_LUID) {
            Ok(true) => {
                used_luids.push(SE_SECURITY_PRIVILEGE_LUID);
                remaining &= !ACCESS_SYSTEM_SECURITY;
            }
            Ok(false) => {}
            Err(status) => return status,
        }
    }
    if remaining & WRITE_OWNER != 0 {
        match token_has_privilege(token, SE_TAKE_OWNERSHIP_PRIVILEGE_LUID) {
            Ok(true) => {
                used_luids.push(SE_TAKE_OWNERSHIP_PRIVILEGE_LUID);
                remaining &= !WRITE_OWNER;
            }
            Ok(false) => {}
            Err(status) => return status,
        }
    }

    // PRIVILEGE_SET layout: PrivilegeCount(4) + Control(4) + N * LUID_AND_ATTRIBUTES(12).
    let required = (8 + used_luids.len() * 12) as u32;
    let capacity = length.read_unaligned();
    length.write_unaligned(required);
    if capacity < required {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if privileges.is_null()
        || memory::inaccessible(privileges as usize, required as usize, true).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let mut buf = vec![0u8; required as usize];
    buf[0..4].copy_from_slice(&(used_luids.len() as u32).to_le_bytes());
    buf[4..8].copy_from_slice(&0u32.to_le_bytes());
    for (i, &luid) in used_luids.iter().enumerate() {
        let off = 8 + i * 12;
        buf[off..off + 4].copy_from_slice(&luid.to_le_bytes());
        buf[off + 4..off + 8].copy_from_slice(&0u32.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&SE_PRIVILEGE_USED_FOR_ACCESS.to_le_bytes());
    }
    if memory::write_guest_io_bytes(privileges, &buf).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    remaining_desired_access.write_unaligned(remaining);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::ntdll::{
        NtClose, NtOpenProcessToken, RtlGetDaclSecurityDescriptor, RtlGetOwnerSecurityDescriptor,
        RtlValidSecurityDescriptor,
    };

    #[test]
    fn create_and_set_sd_user_security_object_and_granted_access_work() {
        unsafe {
            let _: unsafe extern "win64" fn(
                *const u8,
                u32,
                *const u8,
                *const u8,
                *mut *mut u8,
            ) -> NTSTATUS = RtlCreateAndSetSD;
            let _: unsafe extern "win64" fn(
                *const u8,
                u32,
                *const u8,
                *const u8,
                u8,
                *const u8,
                *mut *mut u8,
            ) -> NTSTATUS = RtlCreateUserSecurityObject;
            let _: unsafe extern "win64" fn(
                u32,
                *mut u8,
                *mut u32,
                HANDLE,
                *const u8,
                *mut u32,
            ) -> NTSTATUS = RtlNewSecurityGrantedAccess;

            // S-1-1-0 (Everyone)
            let everyone: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            let everyone_ptr = everyone.as_ptr();
            let aces = [RtlAceData {
                ace_type: ACCESS_ALLOWED_ACE_TYPE,
                inherit_flags: 0,
                ace_flags: 0,
                _pad: 0,
                access_mask: 0x001F_0001,
                sid: &everyone_ptr,
            }];

            let mut sd: *mut u8 = null_mut();
            assert_eq!(
                RtlCreateAndSetSD(
                    aces.as_ptr().cast(),
                    1,
                    everyone.as_ptr(),
                    everyone.as_ptr(),
                    &mut sd,
                ),
                STATUS_SUCCESS
            );
            assert!(!sd.is_null());
            assert_eq!(RtlValidSecurityDescriptor(sd), 1);

            let mut owner_out: *mut u8 = null_mut();
            let mut owner_def = 0u8;
            assert_eq!(
                RtlGetOwnerSecurityDescriptor(sd, &mut owner_out, &mut owner_def),
                STATUS_SUCCESS
            );
            assert!(!owner_out.is_null());

            let mut dacl_present = 0u8;
            let mut dacl_out: *mut u8 = null_mut();
            let mut dacl_def = 0u8;
            assert_eq!(
                RtlGetDaclSecurityDescriptor(sd, &mut dacl_present, &mut dacl_out, &mut dacl_def),
                STATUS_SUCCESS
            );
            assert_eq!(dacl_present, 1);
            assert!(!dacl_out.is_null());
            assert_eq!(RtlDeleteSecurityObject(&mut sd), STATUS_SUCCESS);

            // RtlCreateUserSecurityObject builds a valid self-relative object SD.
            let mapping: [u32; 4] = [0x0001, 0x0002, 0x0004, 0x0007];
            let user = crate::advapi32::token_user_sid();
            let mut obj_sd: *mut u8 = null_mut();
            assert_eq!(
                RtlCreateUserSecurityObject(
                    aces.as_ptr().cast(),
                    1,
                    user.as_ptr(),
                    everyone.as_ptr(),
                    0,
                    mapping.as_ptr().cast(),
                    &mut obj_sd,
                ),
                STATUS_SUCCESS
            );
            assert!(!obj_sd.is_null());
            assert_eq!(RtlValidSecurityDescriptor(obj_sd), 1);
            assert_eq!(
                RtlGetOwnerSecurityDescriptor(obj_sd, &mut owner_out, &mut owner_def),
                STATUS_SUCCESS
            );
            assert_eq!(std::slice::from_raw_parts(owner_out, user.len()), user.as_slice());
            assert_eq!(RtlDeleteSecurityObject(&mut obj_sd), STATUS_SUCCESS);

            // RtlNewSecurityGrantedAccess maps generic bits and reports buffer sizing.
            let mut token: HANDLE = null_mut();
            assert_eq!(NtOpenProcessToken(CURRENT_PROCESS, 0x0008, &mut token), STATUS_SUCCESS);
            let mut priv_buf = [0u8; 32];
            let mut len = 4u32;
            let mut rem = 0u32;
            assert_eq!(
                RtlNewSecurityGrantedAccess(
                    0x8000_0000, // GENERIC_READ -> maps to 0x0001
                    priv_buf.as_mut_ptr(),
                    &mut len,
                    token,
                    mapping.as_ptr().cast(),
                    &mut rem,
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert!(len >= 8);
            assert_eq!(
                RtlNewSecurityGrantedAccess(
                    0x8000_0000,
                    priv_buf.as_mut_ptr(),
                    &mut len,
                    token,
                    mapping.as_ptr().cast(),
                    &mut rem,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(rem, 0x0001);
            let rights = WRITE_OWNER | ACCESS_SYSTEM_SECURITY;
            assert_eq!(
                RtlNewSecurityGrantedAccess(
                    rights, priv_buf.as_mut_ptr(), &mut len, null_mut(), mapping.as_ptr().cast(), &mut rem,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(rem, rights);
            assert_eq!(
                RtlNewSecurityGrantedAccess(
                    1, priv_buf.as_mut_ptr(), &mut len, 1usize as HANDLE, mapping.as_ptr().cast(), &mut rem,
                ),
                super::super::STATUS_INVALID_HANDLE
            );
            assert_eq!(rem, rights);
            let _ = NtClose(token);
        }
    }
}
