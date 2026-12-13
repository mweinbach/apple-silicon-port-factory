//! Guest ACL buffers and explicit access entries. No host permissions are changed.
//!
//! Adapted from Wine 12.0-rc2 dlls/{kernelbase,advapi32}/security.c,
//! dlls/advapi32/tests/security.c and include/{accctrl,winnt}.h.
//! Copyright 1999, 2000 Juergen Schmied, 2003 CodeWeavers Inc. (Ulrich Czekalla),
//! 2006 Robert Reif, 2004 Mike McCormack, 2011 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Microsoft Learn SetEntriesInAclW, ACCESS_MODE, OBJECTS_AND_SID,
//! GetAuditedPermissionsFromAclW and GetEffectiveRightsFromAclW describe the
//! ordering, GUID and group behavior missing from the Wine implementation.

use super::{
    ace_requires_ds_revision, build_sid, err, is_deny_ace_type, names, parse_acl_bytes,
    resolve_trustee, serialize_acl, token_default_groups, token_primary_group_sid, token_user_sid,
    ParsedAce, ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, ACL_REVISION, ACL_REVISION_DS,
    DENY_ACCESS, ERROR_INVALID_PARAMETER, ERROR_NONE_MAPPED, ERROR_SUCCESS, FAILED_ACCESS_ACE_FLAG,
    GRANT_ACCESS, INHERITED_ACE, REVOKE_ACCESS, SET_ACCESS, SET_AUDIT_FAILURE, SET_AUDIT_SUCCESS,
    SE_GROUP_ENABLED, SUCCESSFUL_ACCESS_ACE_FLAG, SYSTEM_AUDIT_ACE_TYPE, TRUSTEE_IS_NAME,
    TRUSTEE_IS_SID,
};
use crate::kernel32::memory;
use crate::ntdll as nt;
use crate::types::err::{ERROR_INVALID_FLAGS, ERROR_NOT_SUPPORTED, ERROR_OUTOFMEMORY};
use crate::types::{BOOL, FALSE, NTSTATUS, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};

const VALID_INHERIT_FLAGS: u32 = 0x1f;
const VALID_AUDIT_FLAGS: u32 =
    VALID_INHERIT_FLAGS | SUCCESSFUL_ACCESS_ACE_FLAG as u32 | FAILED_ACCESS_ACE_FLAG as u32;
const INHERIT_ONLY_ACE: u8 = 8;
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u32 = 0x11;
const ERROR_INVALID_ACL: u32 = 1336;
const TRUSTEE_IS_OBJECTS_AND_SID: u32 = 3;
const TRUSTEE_IS_OBJECTS_AND_NAME: u32 = 4;
const SET_AUDIT_BOTH: u32 = SET_AUDIT_SUCCESS | SET_AUDIT_FAILURE;

fn win32(status: NTSTATUS) -> BOOL {
    if status == nt::STATUS_SUCCESS {
        TRUE
    } else {
        err(nt::ntstatus_to_win32(status as u32), FALSE)
    }
}

// Descriptors carry the complete ACL, including the free space after its last ACE.
pub(super) unsafe fn acl_size(acl: *const u8) -> Option<usize> {
    if nt::RtlValidAcl(acl) == 0 {
        return None;
    }
    let len = acl.add(2).cast::<u16>().read_unaligned() as usize;
    memory::inaccessible(acl as usize, len, false)
        .is_none()
        .then_some(len)
}

pub unsafe extern "win64" fn InitializeAcl(acl: *mut u8, size: u32, revision: u32) -> BOOL {
    win32(nt::RtlCreateAcl(acl, size, revision))
}

pub unsafe extern "win64" fn IsValidAcl(acl: *const u8) -> BOOL {
    nt::RtlValidAcl(acl).into()
}

pub unsafe extern "win64" fn AddAce(
    acl: *mut u8,
    revision: u32,
    index: u32,
    list: *const u8,
    len: u32,
) -> BOOL {
    win32(nt::RtlAddAce(acl, revision, index, list, len))
}

pub unsafe extern "win64" fn DeleteAce(acl: *mut u8, index: u32) -> BOOL {
    win32(nt::RtlDeleteAce(acl, index))
}

pub unsafe extern "win64" fn GetAce(acl: *const u8, index: u32, ace: *mut *mut u8) -> BOOL {
    win32(nt::RtlGetAce(acl, index, ace))
}

pub unsafe extern "win64" fn FindFirstFreeAce(acl: *const u8, ace: *mut *mut u8) -> BOOL {
    nt::RtlFirstFreeAce(acl, ace).into()
}

pub unsafe extern "win64" fn GetAclInformation(
    acl: *const u8,
    info: *mut u8,
    len: u32,
    class: u32,
) -> BOOL {
    win32(nt::RtlQueryInformationAcl(acl, info, len, class))
}

pub unsafe extern "win64" fn SetAclInformation(
    acl: *mut u8,
    info: *const u8,
    len: u32,
    class: u32,
) -> BOOL {
    win32(nt::RtlSetInformationAcl(acl, info, len, class))
}

pub unsafe extern "win64" fn AddAccessAllowedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    win32(nt::RtlAddAccessAllowedAce(acl, revision, mask, sid))
}

pub unsafe extern "win64" fn AddAccessAllowedAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    if flags & !VALID_INHERIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAccessAllowedAceEx(
        acl, revision, flags, mask, sid,
    ))
}

pub unsafe extern "win64" fn AddAccessAllowedObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object_type: *const u8,
    inherited_type: *const u8,
    sid: *const u8,
) -> BOOL {
    if flags & !VALID_INHERIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAccessAllowedObjectAce(
        acl,
        revision,
        flags,
        mask,
        object_type,
        inherited_type,
        sid,
    ))
}

pub unsafe extern "win64" fn AddAccessDeniedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    win32(nt::RtlAddAccessDeniedAce(acl, revision, mask, sid))
}

pub unsafe extern "win64" fn AddAccessDeniedAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    if flags & !VALID_INHERIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAccessDeniedAceEx(acl, revision, flags, mask, sid))
}

pub unsafe extern "win64" fn AddAccessDeniedObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object_type: *const u8,
    inherited_type: *const u8,
    sid: *const u8,
) -> BOOL {
    if flags & !VALID_INHERIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAccessDeniedObjectAce(
        acl,
        revision,
        flags,
        mask,
        object_type,
        inherited_type,
        sid,
    ))
}

pub unsafe extern "win64" fn AddAuditAccessAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
    success: BOOL,
    failure: BOOL,
) -> BOOL {
    win32(nt::RtlAddAuditAccessAce(
        acl,
        revision,
        mask,
        sid,
        (success != FALSE) as u8,
        (failure != FALSE) as u8,
    ))
}

pub unsafe extern "win64" fn AddAuditAccessAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
    success: BOOL,
    failure: BOOL,
) -> BOOL {
    if flags & !VALID_AUDIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAuditAccessAceEx(
        acl,
        revision,
        flags,
        mask,
        sid,
        (success != FALSE) as u8,
        (failure != FALSE) as u8,
    ))
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn AddAuditAccessObjectAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    object_type: *const u8,
    inherited_type: *const u8,
    sid: *const u8,
    success: BOOL,
    failure: BOOL,
) -> BOOL {
    if flags & !VALID_AUDIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddAuditAccessObjectAce(
        acl,
        revision,
        flags,
        mask,
        object_type,
        inherited_type,
        sid,
        (success != FALSE) as u8,
        (failure != FALSE) as u8,
    ))
}

pub unsafe extern "win64" fn AddMandatoryAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    policy: u32,
    sid: *const u8,
) -> BOOL {
    if flags & !VALID_INHERIT_FLAGS != 0 {
        return err(ERROR_INVALID_FLAGS, FALSE);
    }
    win32(nt::RtlAddMandatoryAce(
        acl,
        revision,
        flags,
        policy,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        sid,
    ))
}

// OBJECTS_AND_SID reserves both GUID slots. The corresponding object ACE
// contains only those GUIDs whose bits are set, in object/inherited order.
#[derive(Hash, PartialEq, Eq)]
struct ObjectTypes {
    flags: u32,
    object: [u8; 16],
    inherited: [u8; 16],
}

#[derive(Hash, PartialEq, Eq)]
struct EntryTarget {
    sid: Vec<u8>,
    objects: Option<ObjectTypes>,
}

impl EntryTarget {
    fn from_ace(ace: &ParsedAce) -> Result<Option<Self>, u32> {
        Ok(match ace.ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE | SYSTEM_AUDIT_ACE_TYPE => {
                Some(Self {
                    sid: ace.sid.clone(),
                    objects: None,
                })
            }
            5..=7 => {
                let old = super::trustee::object_ace(ace)?;
                Some(Self {
                    sid: old.sid.to_vec(),
                    objects: Some(ObjectTypes {
                        flags: old.flags,
                        object: old.object,
                        inherited: old.inherited,
                    }),
                })
            }
            _ => None,
        })
    }

    fn into_ace(self, mut ace_type: u8, ace_flags: u8, mask: u32) -> ParsedAce {
        let raw_body = self.objects.map(|ids| {
            // The object forms of allow, deny and audit are types 5, 6 and 7.
            ace_type += 5;
            let mut body = mask.to_le_bytes().to_vec();
            body.extend_from_slice(&ids.flags.to_le_bytes());
            if ids.flags & 1 != 0 {
                body.extend_from_slice(&ids.object);
            }
            if ids.flags & 2 != 0 {
                body.extend_from_slice(&ids.inherited);
            }
            body.extend_from_slice(&self.sid);
            body
        });
        ParsedAce {
            ace_type,
            ace_flags,
            mask,
            sid: self.sid,
            raw_body,
        }
    }
}

// Check a name through its terminator, even when a guest UTF-16 code unit
// straddles a page boundary. Do not read another page for a short string.
pub(super) unsafe fn readable_name(name: *const u8, ansi: bool) -> bool {
    if name.is_null() {
        return false;
    }
    let stride = if ansi { 1 } else { 2 };
    let mut verified = 0;
    for i in 0..crate::strings::DEFAULT_MAX_STR_LEN {
        let at = i * stride;
        while at + stride > verified {
            let addr = name.wrapping_add(verified) as usize;
            let chunk = 4096 - (addr & 4095);
            if memory::inaccessible(addr, chunk, false).is_some() {
                return false;
            }
            verified += chunk;
        }
        let ended = if ansi {
            name.add(at).read() == 0
        } else {
            name.add(at).cast::<u16>().read_unaligned() == 0
        };
        if ended {
            return true;
        }
    }
    false
}

// Wine's SetEntriesInAcl tests exercise an unused multiple-trustee pointer
// containing garbage. Reject TRUSTEE_IS_IMPERSONATE without following it.
unsafe fn entry_target(
    trustee: *const u8,
    ansi: bool,
    objects_allowed: bool,
) -> Result<EntryTarget, u32> {
    if trustee.add(8).cast::<u32>().read_unaligned() == 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut form = trustee.add(12).cast::<u32>().read_unaligned();
    let mut name = trustee.add(24).cast::<*const u8>().read_unaligned();
    if name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let objects = match form {
        TRUSTEE_IS_SID | TRUSTEE_IS_NAME => None,
        TRUSTEE_IS_OBJECTS_AND_SID if objects_allowed => {
            if memory::inaccessible(name as usize, 48, false).is_some() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let flags = name.cast::<u32>().read_unaligned();
            if flags & !3 != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let object = if flags & 1 != 0 {
                name.add(4).cast::<[u8; 16]>().read_unaligned()
            } else {
                [0; 16]
            };
            let inherited = if flags & 2 != 0 {
                name.add(20).cast::<[u8; 16]>().read_unaligned()
            } else {
                [0; 16]
            };
            name = name.add(40).cast::<*const u8>().read_unaligned();
            form = TRUSTEE_IS_SID;
            Some(ObjectTypes {
                flags,
                object,
                inherited,
            })
        }
        // Name-to-GUID lookup would require a directory schema.
        TRUSTEE_IS_OBJECTS_AND_SID | TRUSTEE_IS_OBJECTS_AND_NAME => {
            return Err(ERROR_NOT_SUPPORTED)
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if form == TRUSTEE_IS_SID
        && (nt::RtlValidSid(name) == 0
            || memory::inaccessible(name as usize, nt::RtlLengthSid(name) as usize, false)
                .is_some())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut normalized = [0u8; 32];
    normalized[12..16].copy_from_slice(&form.to_le_bytes());
    normalized
        .as_mut_ptr()
        .add(24)
        .cast::<*const u8>()
        .write_unaligned(name);
    Ok(EntryTarget {
        sid: resolve_trustee(normalized.as_ptr(), ansi)?,
        objects,
    })
}

unsafe fn read_entries(acl: *const u8) -> Result<(u8, Vec<ParsedAce>), u32> {
    acl_size(acl).ok_or(ERROR_INVALID_ACL)?;
    let (revision, aces) = parse_acl_bytes(acl).map_err(|_| ERROR_INVALID_ACL)?;
    if revision != ACL_REVISION_DS
        && aces
            .iter()
            .any(|ace| ace_requires_ds_revision(ace.ace_type))
    {
        return Err(ERROR_INVALID_ACL);
    }
    Ok((revision, aces))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MergeTarget {
    Acl,
    DescriptorAccess,
    DescriptorAudit,
}

// A descriptor builder only replaces explicit entries. Direct SetEntriesInAcl
// targets the supplied ACL as-is, with the caller's inheritance metadata.
pub(super) unsafe fn merge_entries(
    count: u32,
    entries: *const u8,
    old_acl: *const u8,
    ansi: bool,
    destination: MergeTarget,
) -> Result<Vec<u8>, u32> {
    const ENTRY_SIZE: usize = 48;
    let len = (count as usize)
        .checked_mul(ENTRY_SIZE)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if memory::inaccessible(entries as usize, len, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (revision, mut old) = if old_acl.is_null() {
        (ACL_REVISION, Vec::new())
    } else {
        read_entries(old_acl)?
    };

    // Wine reserves the original occupied bytes plus all proposed entries.
    // Keep unknown trailing data when retaining a standard ACE.
    let mut capacity = 8;
    let mut by_target = HashMap::<EntryTarget, Vec<usize>>::new();
    let mut removed = vec![false; old.len()];
    for (i, ace) in old.iter_mut().enumerate() {
        if let Some(target) = EntryTarget::from_ace(ace)? {
            by_target.entry(target).or_default().push(i);
        }
        let start = old_acl.add(capacity);
        let size = start.add(2).cast::<u16>().read_unaligned() as usize;
        if ace.raw_body.is_none() && size > 8 + ace.sid.len() {
            ace.raw_body = Some(std::slice::from_raw_parts(start.add(4), size - 4).to_vec());
        }
        capacity += size;
    }

    // See Microsoft Learn SetEntriesInAclW and ACCESS_MODE. Denies and
    // audits precede the old list. New allows follow existing explicit
    // denies. Unchanged old entries retain their relative order.
    let mut merged = Vec::new();
    let mut allows = Vec::new();
    for i in 0..count as usize {
        let entry = entries.add(i * ENTRY_SIZE);
        let mode = entry.add(4).cast::<u32>().read_unaligned();
        if destination != MergeTarget::Acl && mode == super::NOT_USED_ACCESS {
            continue;
        }
        if !(GRANT_ACCESS..=SET_AUDIT_BOTH).contains(&mode)
            || (destination == MergeTarget::DescriptorAccess && mode > REVOKE_ACCESS)
            || (destination == MergeTarget::DescriptorAudit && mode < REVOKE_ACCESS)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let target = entry_target(entry.add(16), ansi, true).map_err(|error| {
            if error == ERROR_NOT_SUPPORTED || destination != MergeTarget::Acl {
                error
            } else {
                ERROR_INVALID_PARAMETER
            }
        })?;
        if mode == SET_ACCESS || mode == REVOKE_ACCESS {
            // REVOKE removes matching allows and audits but never a deny.
            // SET replaces both allows and denies for this trustee.
            if let Some(indices) = by_target.get(&target) {
                for &i in indices {
                    if destination != MergeTarget::Acl && old[i].ace_flags & INHERITED_ACE != 0 {
                        continue;
                    }
                    removed[i] |= match old[i].ace_type {
                        ACCESS_ALLOWED_ACE_TYPE | 5 => true,
                        ACCESS_DENIED_ACE_TYPE | 6 => mode == SET_ACCESS,
                        SYSTEM_AUDIT_ACE_TYPE | 7 => mode == REVOKE_ACCESS,
                        _ => false,
                    };
                }
            }
            if mode == REVOKE_ACCESS {
                continue;
            }
        }
        // REVOKE_ACCESS consumes only the trustee. For other modes the
        // inheritance metadata is projected onto the byte-sized ACE flags.
        let mask = entry.cast::<u32>().read_unaligned();
        let mut flags = entry.add(8).cast::<u32>().read_unaligned() as u8;
        if destination != MergeTarget::Acl {
            flags &= !INHERITED_ACE;
        }
        if flags as u32 & !VALID_INHERIT_FLAGS != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let kind = match mode {
            GRANT_ACCESS | SET_ACCESS => ACCESS_ALLOWED_ACE_TYPE,
            DENY_ACCESS => ACCESS_DENIED_ACE_TYPE,
            SET_AUDIT_SUCCESS | SET_AUDIT_FAILURE | SET_AUDIT_BOTH => {
                if mode != SET_AUDIT_FAILURE {
                    flags |= SUCCESSFUL_ACCESS_ACE_FLAG;
                }
                if mode != SET_AUDIT_SUCCESS {
                    flags |= FAILED_ACCESS_ACE_FLAG;
                }
                SYSTEM_AUDIT_ACE_TYPE
            }
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        let ace = target.into_ace(kind, flags, mask);
        capacity += ace
            .raw_body
            .as_ref()
            .map_or(8 + ace.sid.len(), |body| 4 + body.len());
        if capacity > u16::MAX as usize {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if kind == ACCESS_ALLOWED_ACE_TYPE {
            allows.push(ace);
        } else {
            merged.push(ace);
        }
    }
    for (ace, skip) in old.into_iter().zip(removed) {
        if skip {
            continue;
        }
        if !allows.is_empty()
            && (ace.ace_flags & INHERITED_ACE != 0 || !is_deny_ace_type(ace.ace_type))
        {
            merged.append(&mut allows);
        }
        merged.push(ace);
    }
    merged.extend(allows);
    let mut bytes = serialize_acl(revision, &merged)?;
    if bytes.len() > capacity {
        return Err(ERROR_INVALID_ACL);
    }
    bytes.resize(capacity, 0);
    bytes[2..4].copy_from_slice(&(capacity as u16).to_le_bytes());
    Ok(bytes)
}

unsafe fn set_entries(
    count: u32,
    entries: *mut c_void,
    old_acl: *mut c_void,
    new_acl: *mut *mut c_void,
    ansi: bool,
) -> u32 {
    if !new_acl.is_null() {
        if memory::inaccessible(new_acl as usize, size_of::<*mut c_void>(), true).is_some() {
            return ERROR_INVALID_PARAMETER;
        }
        new_acl.write_unaligned(null_mut());
    }
    if count == 0 && old_acl.is_null() {
        return ERROR_SUCCESS;
    }
    if new_acl.is_null() || (count != 0 && entries.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = match merge_entries(
        count,
        entries.cast(),
        old_acl.cast(),
        ansi,
        MergeTarget::Acl,
    ) {
        Ok(bytes) => bytes,
        Err(error) => return error,
    };
    let result = memory::LocalAlloc(0, bytes.len());
    if result.is_null() {
        return ERROR_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), result.cast(), bytes.len());
    new_acl.write_unaligned(result);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetEntriesInAclA(
    count: u32,
    entries: *mut c_void,
    old_acl: *mut c_void,
    new_acl: *mut *mut c_void,
) -> u32 {
    set_entries(count, entries, old_acl, new_acl, true)
}

pub unsafe extern "win64" fn SetEntriesInAclW(
    count: u32,
    entries: *mut c_void,
    old_acl: *mut c_void,
    new_acl: *mut *mut c_void,
) -> u32 {
    set_entries(count, entries, old_acl, new_acl, false)
}

// Microsoft Learn, GetAuditedPermissionsFromAclW and GetEffectiveRightsFromAclW
// (aclapi.h). These are ACL data queries. No access check is made against a
// host object, and unresolved group memberships cannot contribute a guessed mask.
struct Membership {
    trustee: Vec<u8>,
    guest: Vec<u8>,
    world: Vec<u8>,
    groups: Vec<(Vec<u8>, bool)>,
}

impl Membership {
    fn new(trustee: Vec<u8>, audit: bool) -> Self {
        let guest = token_user_sid();
        let world = build_sid(1, &[0]);
        let mut groups = Vec::new();
        if trustee == guest {
            let primary = token_primary_group_sid();
            for (sid, flags) in token_default_groups() {
                if flags & SE_GROUP_ENABLED == 0 {
                    continue;
                }
                // Effective rights exclude logon-session groups. Retain those
                // SIDs as known nonmatches even for a token-specific logon ID.
                let applies = audit || sid == world || sid == primary;
                groups.push((sid, applies));
            }
        }
        Self {
            trustee,
            guest,
            world,
            groups,
        }
    }

    fn applies(&self, sid: &[u8]) -> Result<bool, u32> {
        if sid == self.trustee {
            return Ok(true);
        }
        if sid == self.guest {
            return Ok(false);
        }
        if self.trustee == self.guest {
            if let Some((_, applies)) = self.groups.iter().find(|(group, _)| group == sid) {
                return Ok(*applies);
            }
            // The guest's built-in memberships are known. An unknown SID may
            // represent a group whose membership we cannot enumerate.
            if names::known_sid(sid).is_some() {
                return Ok(false);
            }
        } else if sid == self.world && names::known_sid(&self.trustee).is_some() {
            return Ok(self.trustee != build_sid(5, &[7]) && self.trustee != build_sid(0, &[0]));
        }
        if names::known_sid(sid).is_none() {
            Err(ERROR_NONE_MAPPED)
        } else {
            Err(ERROR_NOT_SUPPORTED)
        }
    }
}

unsafe fn acl_rights(
    acl: *const u8,
    trustee: *const u8,
    ansi: bool,
    audit: bool,
) -> Result<(u32, u32), u32> {
    if acl.is_null()
        || trustee.is_null()
        || memory::inaccessible(trustee as usize, 32, false).is_some()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (_, aces) = read_entries(acl)?;
    if !audit
        && aces
            .iter()
            .any(|ace| is_deny_ace_type(ace.ace_type) && ace.ace_flags & INHERITED_ACE != 0)
    {
        return Err(ERROR_INVALID_ACL);
    }
    let member = Membership::new(entry_target(trustee, ansi, false)?.sid, audit);
    let (mut allowed, mut denied) = (0, 0);
    for ace in &aces {
        if ace.ace_flags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        let (kind, mask, sid) = match (audit, ace.ace_type) {
            (false, ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE)
            | (true, SYSTEM_AUDIT_ACE_TYPE) => (ace.ace_type, ace.mask, ace.sid.as_slice()),
            (false, 5 | 6) | (true, 7) => {
                let object = super::trustee::object_ace(ace)?;
                // This API supplies no specific object or property type.
                if object.flags & 1 != 0 {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                (ace.ace_type - 5, object.mask, object.sid)
            }
            // Compound or callback ACEs require more than a trustee and a mask.
            (false, 4 | 9..=12) | (true, 13 | 15) => return Err(ERROR_NOT_SUPPORTED),
            _ => continue,
        };
        if !member.applies(sid)? {
            continue;
        }
        if audit {
            if ace.ace_flags & SUCCESSFUL_ACCESS_ACE_FLAG != 0 {
                allowed |= mask;
            }
            if ace.ace_flags & FAILED_ACCESS_ACE_FLAG != 0 {
                denied |= mask;
            }
        } else if kind == ACCESS_DENIED_ACE_TYPE {
            denied |= mask;
        } else {
            // DACL order matters. Each bit is decided by its first applicable ACE.
            allowed |= mask & !denied;
        }
    }
    Ok((allowed, denied))
}

unsafe fn query_rights(
    acl: *const u8,
    trustee: *const u8,
    first: *mut u32,
    second: Option<*mut u32>,
    ansi: bool,
) -> u32 {
    let bad_output =
        |p: *mut u32| p.is_null() || memory::inaccessible(p as usize, 4, true).is_some();
    if bad_output(first) || second.is_some_and(bad_output) {
        return ERROR_INVALID_PARAMETER;
    }
    let (a, b) = match acl_rights(acl, trustee, ansi, second.is_some()) {
        Ok(masks) => masks,
        Err(error) => return error,
    };
    first.write_unaligned(a);
    if let Some(second) = second {
        second.write_unaligned(b);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetAuditedPermissionsFromAclA(
    acl: *const u8,
    trustee: *const u8,
    success: *mut u32,
    failure: *mut u32,
) -> u32 {
    query_rights(acl, trustee, success, Some(failure), true)
}

pub unsafe extern "win64" fn GetAuditedPermissionsFromAclW(
    acl: *const u8,
    trustee: *const u8,
    success: *mut u32,
    failure: *mut u32,
) -> u32 {
    query_rights(acl, trustee, success, Some(failure), false)
}

pub unsafe extern "win64" fn GetEffectiveRightsFromAclA(
    acl: *const u8,
    trustee: *const u8,
    rights: *mut u32,
) -> u32 {
    query_rights(acl, trustee, rights, None, true)
}

pub unsafe extern "win64" fn GetEffectiveRightsFromAclW(
    acl: *const u8,
    trustee: *const u8,
    rights: *mut u32,
) -> u32 {
    query_rights(acl, trustee, rights, None, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use std::ptr::null;

    const WORLD: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    const USERS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];

    #[test]
    fn acl_exports_have_win64_signatures() {
        type Acl = *mut u8;
        type Data = *const u8;
        type Out = *mut *mut u8;
        type Ptr = *mut c_void;
        macro_rules! check {
            ($name:ident, ($($arg:ty),*) -> $ret:ty) => {{
                let typed: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
                let export = crate::advapi32::EXPORTS.iter()
                    .find(|item| item.name == stringify!($name))
                    .expect(stringify!($name));
                assert_eq!(export.ptr.0, typed as *const (), stringify!($name));
            }};
        }
        check!(InitializeAcl, (Acl, u32, u32) -> BOOL);
        check!(IsValidAcl, (Data) -> BOOL);
        check!(AddAce, (Acl, u32, u32, Data, u32) -> BOOL);
        check!(DeleteAce, (Acl, u32) -> BOOL);
        check!(GetAce, (Data, u32, Out) -> BOOL);
        check!(FindFirstFreeAce, (Data, Out) -> BOOL);
        check!(GetAclInformation, (Data, *mut u8, u32, u32) -> BOOL);
        check!(SetAclInformation, (Acl, Data, u32, u32) -> BOOL);
        check!(AddAccessAllowedAce, (Acl, u32, u32, Data) -> BOOL);
        check!(AddAccessAllowedAceEx, (Acl, u32, u32, u32, Data) -> BOOL);
        check!(AddAccessAllowedObjectAce, (Acl, u32, u32, u32, Data, Data, Data) -> BOOL);
        check!(AddAccessDeniedAce, (Acl, u32, u32, Data) -> BOOL);
        check!(AddAccessDeniedAceEx, (Acl, u32, u32, u32, Data) -> BOOL);
        check!(AddAccessDeniedObjectAce, (Acl, u32, u32, u32, Data, Data, Data) -> BOOL);
        check!(AddAuditAccessAce, (Acl, u32, u32, Data, BOOL, BOOL) -> BOOL);
        check!(AddAuditAccessAceEx, (Acl, u32, u32, u32, Data, BOOL, BOOL) -> BOOL);
        check!(AddAuditAccessObjectAce, (Acl, u32, u32, u32, Data, Data, Data, BOOL, BOOL) -> BOOL);
        check!(AddMandatoryAce, (Acl, u32, u32, u32, Data) -> BOOL);
        check!(SetEntriesInAclA, (u32, Ptr, Ptr, *mut Ptr) -> u32);
        check!(SetEntriesInAclW, (u32, Ptr, Ptr, *mut Ptr) -> u32);
        check!(GetEffectiveRightsFromAclA, (Data, Data, *mut u32) -> u32);
        check!(GetEffectiveRightsFromAclW, (Data, Data, *mut u32) -> u32);
        check!(GetAuditedPermissionsFromAclA, (Data, Data, *mut u32, *mut u32) -> u32);
        check!(GetAuditedPermissionsFromAclW, (Data, Data, *mut u32, *mut u32) -> u32);
    }

    #[test]
    fn acl_header_revision_and_unaligned_information() {
        unsafe {
            let mut storage = [0xcd; 34];
            let acl = storage.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 7, 2), FALSE);
            assert_eq!(teb::last_error(), 122);
            for (size, rev) in [(65536, 2), (32, 1), (32, 5)] {
                assert_eq!(InitializeAcl(acl, size, rev), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(storage, [0xcd; 34]);
            teb::set_last_error(0x12345678);
            for rev in [3, 4, 2] {
                assert_eq!(InitializeAcl(acl, 32, rev), TRUE);
                assert_eq!(&storage[1..9], &[rev as u8, 0, 32, 0, 0, 0, 0, 0]);
                assert_eq!(IsValidAcl(acl), TRUE);
                assert_eq!(acl_size(acl), Some(32));
            }
            assert_eq!(IsValidAcl(null()), FALSE);
            assert_eq!(teb::last_error(), 0x12345678);
            assert_eq!(storage[0], 0xcd);
            assert_eq!(&storage[9..], &[0xcd; 25]);

            let mut buf = [0xff; 14];
            let info = buf.as_mut_ptr().add(1);
            assert_eq!(GetAclInformation(acl, info, 11, 2), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(GetAclInformation(acl, info, 12, 3), FALSE);
            assert_eq!(buf, [0xff; 14]);
            assert_eq!(GetAclInformation(acl, info, 12, 2), TRUE);
            assert_eq!(info.cast::<[u32; 3]>().read_unaligned(), [0, 8, 24]);
            info.cast::<u32>().write_unaligned(4);
            assert_eq!(SetAclInformation(acl, info, 4, 1), TRUE);
            info.cast::<u32>().write_unaligned(0);
            assert_eq!(GetAclInformation(acl, info, 4, 1), TRUE);
            assert_eq!(info.cast::<u32>().read_unaligned(), 4);
            assert_eq!(SetAclInformation(acl, info, 12, 2), FALSE);
            assert_eq!([buf[0], buf[13]], [0xff; 2]);
            acl.add(4).cast::<u16>().write_unaligned(1);
            assert_eq!(IsValidAcl(acl), FALSE); // Oversized ACE in the 0xcd-filled tail.
        }
    }

    #[test]
    fn append_find_delete_and_mutation_failures() {
        unsafe {
            let mut storage = [0xa5; 70];
            let acl = storage.as_mut_ptr().add(1);
            let mut sid_buf = [0; 13];
            sid_buf[1..].copy_from_slice(&WORLD);
            let sid = sid_buf.as_ptr().add(1);
            let mut out = [0; 10];
            let ace = out.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(InitializeAcl(acl, 68, 2), TRUE);
            assert_eq!(FindFirstFreeAce(acl, ace), TRUE);
            assert_eq!(ace.read_unaligned(), acl.add(8));
            assert_eq!(AddAccessAllowedAceEx(acl, 3, 1, 0x11223344, sid), TRUE);
            assert_eq!(AddAccessDeniedAce(acl, 2, 0x8080, sid), TRUE);
            assert_eq!(AddAuditAccessAceEx(acl, 2, 2, 7, sid, 0x100, TRUE), TRUE);
            assert_eq!(&storage[9..17], &[0, 1, 20, 0, 0x44, 0x33, 0x22, 0x11]);
            assert_eq!(&storage[17..29], &WORLD);
            assert_eq!(&storage[29..37], &[1, 0, 20, 0, 0x80, 0x80, 0, 0]);
            assert_eq!(&storage[49..57], &[2, 0xc2, 20, 0, 7, 0, 0, 0]);
            assert_eq!(GetAce(acl, 1, ace), TRUE);
            assert_eq!(ace.read_unaligned(), acl.add(28));
            assert_eq!(FindFirstFreeAce(acl, ace), TRUE);
            assert_eq!(ace.read_unaligned(), acl.add(68));
            assert_eq!(out[0] | out[9], 0);

            let full = storage;
            assert_eq!(AddAccessAllowedAce(acl, 2, 1, sid), FALSE);
            assert_eq!(teb::last_error(), 1344);
            assert_eq!(GetAce(acl, 3, ace), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(DeleteAce(acl, u32::MAX), FALSE);
            assert_eq!(storage, full);
            assert_eq!(DeleteAce(acl, 1), TRUE);
            assert_eq!(&storage[29..49], &full[49..69]);
            assert_eq!(&storage[1..9], &[3, 0, 68, 0, 2, 0, 0, 0]);
            assert_eq!(AddAccessDeniedAceEx(acl, 2, 0, 7, null()), FALSE);
            assert_eq!(teb::last_error(), 1337);
            assert_eq!(AddMandatoryAce(acl, 2, 0, 8, sid), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            let low = [1u8, 1, 0, 0, 0, 0, 0, 16, 0, 16, 0, 0];
            assert_eq!(AddMandatoryAce(acl, 2, 0, 1, low.as_ptr()), TRUE);
            assert_eq!(&storage[49..57], &[0x11, 0, 20, 0, 1, 0, 0, 0]);
            assert_eq!(&storage[57..69], &low);
            assert_eq!([storage[0], storage[69]], [0xa5; 2]);
        }
    }

    #[test]
    fn object_ace_guid_order_and_ninth_argument() {
        unsafe {
            let mut buf = [0; 129];
            let acl = buf.as_mut_ptr().add(1);
            let object = [0x11; 17];
            let inherited = [0x22; 17];
            let a = object.as_ptr().add(1);
            let b = inherited.as_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 128, 4), TRUE);
            assert_eq!(
                AddAuditAccessObjectAce(acl, 4, 2, 7, a, b, WORLD.as_ptr(), FALSE, TRUE),
                TRUE
            );
            assert_eq!(&buf[9..21], &[7, 0x82, 56, 0, 7, 0, 0, 0, 3, 0, 0, 0]);
            assert_eq!(&buf[21..37], &[0x11; 16]);
            assert_eq!(&buf[37..53], &[0x22; 16]);
            assert_eq!(&buf[53..65], &WORLD);
            assert_eq!(
                AddAccessDeniedObjectAce(acl, 4, 0, 9, null(), b, WORLD.as_ptr()),
                TRUE
            );
            assert_eq!(&buf[65..77], &[6, 0, 40, 0, 9, 0, 0, 0, 2, 0, 0, 0]);
            assert_eq!(&buf[77..93], &[0x22; 16]);
            assert_eq!(&buf[93..105], &WORLD);
            assert_eq!(IsValidAcl(acl), TRUE);
        }
    }

    #[test]
    fn raw_list_keeps_ace_boundaries_and_revision() {
        unsafe {
            let mut from = [0; 49];
            let source = from.as_mut_ptr().add(1);
            let mut to = [0; 73];
            let target = to.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(source, 48, 2), TRUE);
            assert_eq!(AddAccessAllowedAce(source, 2, 3, WORLD.as_ptr()), TRUE);
            assert_eq!(AddAccessDeniedAce(source, 2, 5, WORLD.as_ptr()), TRUE);
            assert_eq!(InitializeAcl(target, 72, 2), TRUE);
            assert_eq!(AddAce(target, 3, u32::MAX, source.add(8), 40), TRUE);
            assert_eq!(&to[9..49], &from[9..49]);
            assert_eq!(&to[1..9], &[3, 0, 72, 0, 2, 0, 0, 0]);
            let original = to;
            assert_eq!(AddAce(target, 4, 0, source.add(8), 19), FALSE);
            assert_eq!(to, original);
            assert_eq!(AddAce(target, 2, 0, source.add(28), 20), TRUE);
            assert_eq!(&to[9..29], &from[29..49]);
            assert_eq!(&to[29..69], &from[9..49]);
        }
    }

    unsafe fn explicit_entry(
        row: *mut u8,
        mode: u32,
        mask: u32,
        flags: u32,
        form: u32,
        name: *const u8,
    ) {
        row.cast::<u32>().write_unaligned(mask);
        row.add(4).cast::<u32>().write_unaligned(mode);
        row.add(8).cast::<u32>().write_unaligned(flags);
        row.add(28).cast::<u32>().write_unaligned(form);
        row.add(40).cast::<*const u8>().write_unaligned(name);
    }

    #[test]
    fn set_entries_replaces_allows_preserves_denies_and_copies_the_original() {
        unsafe {
            let mut original = [0; 129];
            let acl = original.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 128, 3), TRUE);
            assert_eq!(AddAccessAllowedAce(acl, 2, 1, USERS.as_ptr()), TRUE);
            assert_eq!(AddAccessAllowedAce(acl, 2, 3, WORLD.as_ptr()), TRUE);
            assert_eq!(AddAccessDeniedAce(acl, 2, 4, WORLD.as_ptr()), TRUE);
            assert_eq!(
                AddAuditAccessAce(acl, 2, 5, WORLD.as_ptr(), TRUE, TRUE),
                TRUE
            );
            let before = original;
            let mut rows = [0; 145];
            let entries = rows.as_mut_ptr().add(1);
            explicit_entry(
                entries,
                REVOKE_ACCESS,
                u32::MAX,
                u32::MAX,
                0,
                WORLD.as_ptr(),
            );
            explicit_entry(entries.add(48), SET_ACCESS, 0x10000, 1, 0, USERS.as_ptr());
            explicit_entry(
                entries.add(96),
                GRANT_ACCESS,
                9,
                2,
                1,
                c"Everyone".as_ptr().cast(),
            );
            let mut out = [0x77; 10];
            let result = out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                SetEntriesInAclA(3, entries.cast(), acl.cast(), result),
                ERROR_SUCCESS
            );
            assert_eq!(original, before);
            assert_eq!([out[0], out[9]], [0x77; 2]);
            let new_acl = result.read_unaligned().cast::<u8>();
            assert!(!new_acl.is_null());
            assert_ne!(new_acl, acl);
            let (revision, aces) = parse_acl_bytes(new_acl).unwrap();
            assert_eq!(revision, 3);
            assert_eq!(aces.len(), 3);
            assert_eq!((aces[0].ace_type, aces[0].mask), (1, 4));
            assert_eq!(aces[0].sid, WORLD);
            assert_eq!(
                (aces[1].ace_type, aces[1].mask, aces[1].ace_flags),
                (0, 0x10000, 1)
            );
            assert_eq!(aces[1].sid, USERS);
            assert_eq!(
                (aces[2].ace_type, aces[2].mask, aces[2].ace_flags),
                (0, 9, 2)
            );
            assert_eq!(aces[2].sid, WORLD);
            assert_eq!(acl_size(new_acl), Some(136));
            assert!(memory::LocalFree(new_acl.cast()).is_null());
        }
    }

    #[test]
    fn set_entries_w_handles_empty_invalid_and_audit_trustees() {
        unsafe {
            let mut result = ptr::dangling_mut::<c_void>();
            assert_eq!(
                SetEntriesInAclW(0, null_mut(), null_mut(), &mut result),
                ERROR_SUCCESS
            );
            assert!(result.is_null());
            let mut rows = [0; 97];
            let entries = rows.as_mut_ptr().add(1);
            let mut name = [0u8; 19];
            for (i, unit) in "Everyone".encode_utf16().enumerate() {
                name.as_mut_ptr()
                    .add(1 + 2 * i)
                    .cast::<u16>()
                    .write_unaligned(unit);
            }
            explicit_entry(entries, SET_AUDIT_SUCCESS, 1, 1, 1, name.as_ptr().add(1));
            explicit_entry(entries.add(48), SET_AUDIT_FAILURE, 2, 2, 0, USERS.as_ptr());
            entries.add(64).cast::<usize>().write_unaligned(0xdeadbeef);
            entries.add(72).cast::<u32>().write_unaligned(0xdeadbeef);
            assert_eq!(
                SetEntriesInAclW(2, entries.cast(), null_mut(), &mut result),
                ERROR_SUCCESS
            );
            let (_, aces) = parse_acl_bytes(result.cast()).unwrap();
            assert_eq!(aces.len(), 2);
            assert_eq!((aces[0].ace_type, aces[0].ace_flags), (2, 0x41));
            assert_eq!(aces[0].sid, WORLD);
            assert_eq!((aces[1].ace_type, aces[1].ace_flags), (2, 0x82));
            assert_eq!(aces[1].sid, USERS);
            assert!(memory::LocalFree(result).is_null());

            for (mode, form, operation) in [(0, 1, 0), (8, 1, 0), (1, 2, 0), (1, 1, 1)] {
                result = ptr::dangling_mut::<c_void>();
                explicit_entry(entries, mode, 1, 0, form, name.as_ptr().add(1));
                entries.add(24).cast::<u32>().write_unaligned(operation);
                assert_eq!(
                    SetEntriesInAclW(1, entries.cast(), null_mut(), &mut result),
                    ERROR_INVALID_PARAMETER
                );
                assert!(result.is_null());
            }
            let mut bad = [2u8, 0, 12, 0, 1, 0, 0, 0, 0, 0, 20, 0];
            assert_eq!(
                SetEntriesInAclA(0, null_mut(), bad.as_mut_ptr().cast(), &mut result),
                ERROR_INVALID_ACL
            );
            assert!(result.is_null());
            assert_eq!(
                SetEntriesInAclA(1, null_mut(), null_mut(), &mut result),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetEntriesInAclW(1, entries.cast(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn rejected_flags_and_lists_leave_acl_untouched() {
        unsafe {
            let mut bytes = [0; 29];
            let acl = bytes.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 28, 2), TRUE);
            let saved = bytes;
            assert_eq!(
                AddAccessAllowedAceEx(acl, 2, 0x40, 1, WORLD.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_FLAGS);
            assert_eq!(
                AddAuditAccessAceEx(acl, 2, 0x20, 1, WORLD.as_ptr(), TRUE, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_FLAGS);
            assert_eq!(
                AddAccessAllowedObjectAce(acl, 2, 0, 1, null(), null(), WORLD.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), 1306);
            assert_eq!(bytes, saved);
            assert_eq!(
                AddAuditAccessAceEx(acl, 2, 0x40, 1, WORLD.as_ptr(), FALSE, 0x100),
                TRUE
            );
            assert_eq!(bytes[10], 0xc0);
            let saved = bytes;
            assert_eq!(AddAce(acl, 2, 0, acl.add(8), 20), FALSE);
            assert_eq!(teb::last_error(), 122);
            assert_eq!(bytes, saved);
        }
    }

    #[test]
    fn object_trustee_roundtrips_combined_audit_and_matches_guid_on_revoke() {
        unsafe {
            let mut objects = [0; 49];
            let nested = objects.as_mut_ptr().add(1);
            nested.cast::<u32>().write_unaligned(1);
            nested.add(4).write_bytes(0x53, 16);
            nested
                .add(40)
                .cast::<*const u8>()
                .write_unaligned(WORLD.as_ptr());
            let mut rows = [0; 97];
            let entries = rows.as_mut_ptr().add(1);
            explicit_entry(
                entries,
                GRANT_ACCESS,
                1,
                0,
                TRUSTEE_IS_OBJECTS_AND_SID,
                nested,
            );
            explicit_entry(
                entries.add(48),
                SET_AUDIT_BOTH,
                2,
                1,
                TRUSTEE_IS_OBJECTS_AND_SID,
                nested,
            );
            let mut old = null_mut();
            assert_eq!(
                SetEntriesInAclW(2, entries.cast(), null_mut(), &mut old),
                ERROR_SUCCESS
            );
            let (rev, aces) = parse_acl_bytes(old.cast()).unwrap();
            assert_eq!(rev, 4);
            assert_eq!(aces.len(), 2);
            assert_eq!((aces[0].ace_type, aces[0].ace_flags), (7, 0xc1));
            assert_eq!(aces[1].ace_type, 5);
            let audit = super::super::trustee::object_ace(&aces[0]).unwrap();
            assert_eq!((audit.flags, audit.mask), (1, 2));
            assert_eq!(audit.object, [0x53; 16]);
            assert_eq!(audit.sid, WORLD);
            // GetExplicitEntriesFromAcl and SetEntriesInAcl must agree on
            // nested pointer layout, combined audit mode and ownership.
            let mut count = 0;
            let mut list = null_mut();
            assert_eq!(
                super::super::trustee::GetExplicitEntriesFromAclA(
                    old.cast(),
                    &mut count,
                    &mut list
                ),
                ERROR_SUCCESS
            );
            assert_eq!(count, 2);
            let mut copy = null_mut();
            assert_eq!(
                SetEntriesInAclW(count, list.cast(), null_mut(), &mut copy),
                ERROR_SUCCESS
            );
            assert!(memory::LocalFree(list.cast()).is_null());
            assert_eq!(parse_acl_bytes(copy.cast()).unwrap(), (4, aces));
            assert!(memory::LocalFree(copy).is_null());
            explicit_entry(
                entries,
                REVOKE_ACCESS,
                0,
                0,
                TRUSTEE_IS_OBJECTS_AND_SID,
                nested,
            );
            for (tag, remaining) in [(0x54, 2), (0x53, 0)] {
                nested.add(4).write(tag);
                let mut out = null_mut();
                assert_eq!(
                    SetEntriesInAclA(1, entries.cast(), old, &mut out),
                    ERROR_SUCCESS
                );
                assert_eq!(parse_acl_bytes(out.cast()).unwrap().1.len(), remaining);
                assert!(memory::LocalFree(out).is_null());
            }
            let mut rights = 0xdeadbeef;
            explicit_entry(entries, GRANT_ACCESS, 1, 0, TRUSTEE_IS_SID, WORLD.as_ptr());
            assert_eq!(
                GetEffectiveRightsFromAclA(old.cast(), entries.add(16), &mut rights),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(rights, 0xdeadbeef);
            assert!(memory::LocalFree(old).is_null());
        }
    }

    #[test]
    fn effective_rights_apply_guest_groups_exclude_logon_groups_and_reject_inherited_deny() {
        unsafe {
            let mut buf = [0; 161];
            let acl = buf.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 160, 2), TRUE);
            let interactive = build_sid(5, &[4]);
            assert_eq!(AddAccessDeniedAce(acl, 2, 2, WORLD.as_ptr()), TRUE);
            assert_eq!(AddAccessAllowedAce(acl, 2, 7, USERS.as_ptr()), TRUE);
            assert_eq!(AddAccessAllowedAce(acl, 2, 8, WORLD.as_ptr()), TRUE);
            assert_eq!(AddAccessAllowedAce(acl, 2, 16, interactive.as_ptr()), TRUE);
            assert_eq!(AddAccessAllowedAceEx(acl, 2, 8, 32, WORLD.as_ptr()), TRUE);
            let mut row = [0; 49];
            let entry = row.as_mut_ptr().add(1);
            let trustee = entry.add(16);
            explicit_entry(
                entry,
                GRANT_ACCESS,
                0,
                0,
                TRUSTEE_IS_NAME,
                c"CURRENT_USER".as_ptr().cast(),
            );
            let mut out = [0x55; 6];
            let mask = out.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                GetEffectiveRightsFromAclA(acl, trustee, mask),
                ERROR_SUCCESS
            );
            assert_eq!(mask.read_unaligned(), 13);
            let user = token_user_sid();
            explicit_entry(entry, GRANT_ACCESS, 0, 0, TRUSTEE_IS_SID, user.as_ptr());
            assert_eq!(
                GetEffectiveRightsFromAclW(acl, trustee, mask),
                ERROR_SUCCESS
            );
            assert_eq!(mask.read_unaligned(), 13);
            assert_eq!([out[0], out[5]], [0x55; 2]);
            assert_eq!(AddAccessDeniedAceEx(acl, 2, 0x10, 1, WORLD.as_ptr()), TRUE);
            mask.write_unaligned(0x12345678);
            assert_eq!(
                GetEffectiveRightsFromAclW(acl, trustee, mask),
                ERROR_INVALID_ACL
            );
            assert_eq!(mask.read_unaligned(), 0x12345678);
        }
    }

    #[test]
    fn audit_masks_are_independent_and_unsupported_memberships_are_atomic() {
        unsafe {
            let mut buf = [0; 161];
            let acl = buf.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 160, 2), TRUE);
            let interactive = build_sid(5, &[4]);
            let guest = token_user_sid();
            assert_eq!(
                AddAuditAccessAce(acl, 2, 1, guest.as_ptr(), TRUE, FALSE),
                TRUE
            );
            assert_eq!(
                AddAuditAccessAce(acl, 2, 4, WORLD.as_ptr(), FALSE, TRUE),
                TRUE
            );
            assert_eq!(
                AddAuditAccessAce(acl, 2, 8, interactive.as_ptr(), TRUE, TRUE),
                TRUE
            );
            let mut row = [0; 49];
            let entry = row.as_mut_ptr().add(1);
            let trustee = entry.add(16);
            explicit_entry(entry, GRANT_ACCESS, 0, 0, TRUSTEE_IS_SID, guest.as_ptr());
            let mut out = [0xa5; 10];
            let success = out.as_mut_ptr().add(1).cast::<u32>();
            let failure = out.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(
                GetAuditedPermissionsFromAclW(acl, trustee, success, failure),
                ERROR_SUCCESS
            );
            assert_eq!(
                (success.read_unaligned(), failure.read_unaligned()),
                (9, 12)
            );
            assert_eq!([out[0], out[9]], [0xa5; 2]);
            explicit_entry(
                entry,
                GRANT_ACCESS,
                0,
                0,
                TRUSTEE_IS_NAME,
                c"CURRENT_USER".as_ptr().cast(),
            );
            let unknown = build_sid(5, &[21, 4, 5, 6, 123]);
            assert_eq!(
                AddAuditAccessAce(acl, 2, 32, unknown.as_ptr(), TRUE, TRUE),
                TRUE
            );
            success.write_unaligned(0x11111111);
            failure.write_unaligned(0x22222222);
            assert_eq!(
                GetAuditedPermissionsFromAclA(acl, trustee, success, failure),
                ERROR_NONE_MAPPED
            );
            assert_eq!(
                GetAuditedPermissionsFromAclA(acl, trustee, success, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                (success.read_unaligned(), failure.read_unaligned()),
                (0x11111111, 0x22222222)
            );
        }
    }

    #[test]
    fn empty_merge_preserves_padded_aces_and_opaque_callback_data() {
        unsafe {
            let mut storage = [0xcd; 81];
            let acl = storage.as_mut_ptr().add(1);
            assert_eq!(InitializeAcl(acl, 80, 2), TRUE);
            let mut list = [0; 48];
            for (i, ace) in list.chunks_exact_mut(24).enumerate() {
                ace[0] = if i == 0 { ACCESS_ALLOWED_ACE_TYPE } else { 9 };
                ace[2] = 24;
                ace[4] = 1 << i;
                ace[8..20].copy_from_slice(&WORLD);
                ace[20..].fill(0x51 + i as u8);
            }
            assert_eq!(AddAce(acl, 2, 0, list.as_ptr(), 48), TRUE);
            let saved = storage;
            let mut copy = null_mut();
            assert_eq!(
                SetEntriesInAclA(0, null_mut(), acl.cast(), &mut copy),
                ERROR_SUCCESS
            );
            assert_eq!(storage, saved);
            assert_ne!(copy, acl.cast());
            let copied_acl = copy.cast::<u8>();
            assert_eq!(acl_size(copied_acl), Some(56));
            assert_eq!(copied_acl.add(8).cast::<[u8; 48]>().read_unaligned(), list);
            // A callback payload can be copied, but cannot be evaluated by a
            // rights query that only has an ACL and a trustee.
            let mut row = [0u8; 48];
            explicit_entry(
                row.as_mut_ptr(),
                GRANT_ACCESS,
                0,
                0,
                TRUSTEE_IS_SID,
                WORLD.as_ptr(),
            );
            let mut mask = 0x12345678;
            assert_eq!(
                GetEffectiveRightsFromAclW(copied_acl, row.as_ptr().add(16), &mut mask),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(mask, 0x12345678);
            assert!(memory::LocalFree(copy).is_null());
        }
    }

    #[test]
    fn guest_name_and_nested_sid_bounds_precede_body_reads() {
        unsafe {
            let mut storage = [0u8; 8192];
            let base = storage.as_mut_ptr();
            let wide = base.add(4095 - (base as usize & 4095));
            for (index, unit) in "Everyone".encode_utf16().enumerate() {
                wide.add(index * 2).cast::<u16>().write_unaligned(unit);
            }
            assert!(readable_name(wide, false));
            assert!(!readable_name(null(), true));
            let invalid = ptr::without_provenance::<u8>(usize::MAX);
            assert!(!readable_name(invalid, false));

            let mut row = [0; 49];
            let entry = row.as_mut_ptr().add(1);
            explicit_entry(entry, GRANT_ACCESS, 1, 0, TRUSTEE_IS_NAME, wide);
            let mut result = null_mut();
            assert_eq!(
                SetEntriesInAclW(1, entry.cast(), null_mut(), &mut result),
                ERROR_SUCCESS
            );
            let acl = result.cast::<u8>();
            assert_eq!(acl_size(acl), Some(28));
            // The outer ACL and ACE lengths still fit, but the SID's
            // subauthority count would make the SID cross the ACE boundary.
            acl.add(17).write(15);
            let mut copy = ptr::dangling_mut::<c_void>();
            assert_eq!(
                SetEntriesInAclA(0, null_mut(), result, &mut copy),
                ERROR_INVALID_ACL
            );
            assert!(copy.is_null());
            let mut mask = 0x1234;
            assert_eq!(
                GetEffectiveRightsFromAclW(acl, entry.add(16), &mut mask),
                ERROR_INVALID_ACL
            );
            assert_eq!(mask, 0x1234);
            assert!(memory::LocalFree(result).is_null());

            for form in [TRUSTEE_IS_SID, TRUSTEE_IS_NAME, TRUSTEE_IS_OBJECTS_AND_SID] {
                explicit_entry(entry, GRANT_ACCESS, 1, 0, form, invalid);
                assert_eq!(
                    SetEntriesInAclA(1, entry.cast(), null_mut(), &mut copy),
                    ERROR_INVALID_PARAMETER
                );
                assert!(copy.is_null());
            }
        }
    }
}
