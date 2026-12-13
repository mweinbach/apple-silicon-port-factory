//! In-memory trustee builders and explicit access lists. These APIs never
//! change permissions, open accounts or take ownership of caller strings.
//!
//! Adapted from Wine 12.0-rc2 dlls/advapi32/{security.c,tests/security.c},
//! include/{accctrl.h,aclapi.h}. Copyright 1999, 2000 Juergen Schmied,
//! 2003 CodeWeavers Inc. (Ulrich Czekalla), 2006 Robert Reif,
//! 2002 Alexandre Julliard, 2004 Mike McCormack, 2011 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Microsoft Learn GetExplicitEntriesFromAcl, LookupSecurityDescriptorParts,
//! EXPLICIT_ACCESS, OBJECTS_AND_SID and ACCESS_ALLOWED_OBJECT_ACE describe
//! the named, audit and object cases missing from Wine's implementation.

use super::{
    acl::acl_size, build_security_descriptor, descriptor, names, parse_acl_bytes, ParsedAce,
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, ACL_REVISION_DS, DENY_ACCESS,
    ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR, ERROR_NONE_MAPPED, ERROR_SUCCESS,
    FAILED_ACCESS_ACE_FLAG, GRANT_ACCESS, NOT_USED_ACCESS, SET_AUDIT_FAILURE, SET_AUDIT_SUCCESS,
    SE_SELF_RELATIVE, SUCCESSFUL_ACCESS_ACE_FLAG, SYSTEM_AUDIT_ACE_TYPE, TRUSTEE_IS_NAME,
    TRUSTEE_IS_SID,
};
use crate::kernel32::memory;
use crate::types::{
    err::{ERROR_NOT_SUPPORTED, ERROR_OUTOFMEMORY},
    LPSTR, LPWSTR,
};
use std::borrow::Cow;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{self, null_mut};

const TRUSTEE_BAD_FORM: u32 = 2;
const TRUSTEE_IS_OBJECTS_AND_SID: u32 = 3;
const TRUSTEE_IS_OBJECTS_AND_NAME: u32 = 4;
const TRUSTEE_IS_UNKNOWN: u32 = 0;
const ERROR_INVALID_ACL: u32 = 1336;
const LMEM_ZEROINIT: u32 = 0x40;

// Both string widths have the same Win64 layout. The form determines
// whether the last field is a name, SID or nested object record.
#[repr(C)]
struct Trustee {
    multiple: *mut u8,
    operation: u32,
    form: u32,
    kind: u32,
    padding: u32,
    value: *mut u8,
}

#[repr(C)]
struct ObjectsAndName {
    present: u32,
    object_type: u32,
    object: *mut u8,
    inherited: *mut u8,
    name: *mut u8,
}

#[repr(C)]
struct ObjectsAndSid {
    present: u32,
    object: [u8; 16],
    inherited: [u8; 16],
    padding: u32,
    sid: *mut u8,
}

#[repr(C)]
struct ExplicitAccess {
    permissions: u32,
    mode: u32,
    inheritance: u32,
    padding: u32,
    trustee: Trustee,
}

const _: () = {
    assert!(size_of::<Trustee>() == 32 && offset_of!(Trustee, value) == 24);
    assert!(size_of::<ObjectsAndName>() == 32);
    assert!(size_of::<ObjectsAndSid>() == 48 && offset_of!(ObjectsAndSid, sid) == 40);
    assert!(size_of::<ExplicitAccess>() == 48 && offset_of!(ExplicitAccess, trustee) == 16);
};

impl Trustee {
    fn new(form: u32, value: *mut u8) -> Self {
        Self {
            multiple: null_mut(),
            operation: 0,
            form,
            kind: TRUSTEE_IS_UNKNOWN,
            padding: 0,
            value,
        }
    }

    unsafe fn write(self, out: *mut u8) {
        if !out.is_null() {
            out.cast::<Self>().write_unaligned(self);
        }
    }
}

pub unsafe extern "win64" fn BuildTrusteeWithNameA(out: *mut u8, name: LPSTR) {
    Trustee::new(TRUSTEE_IS_NAME, name).write(out);
}

pub unsafe extern "win64" fn BuildTrusteeWithNameW(out: *mut u8, name: LPWSTR) {
    Trustee::new(TRUSTEE_IS_NAME, name.cast()).write(out);
}

pub unsafe extern "win64" fn BuildTrusteeWithSidA(out: *mut u8, sid: *mut u8) {
    Trustee::new(TRUSTEE_IS_SID, sid).write(out);
}

pub unsafe extern "win64" fn BuildTrusteeWithSidW(out: *mut u8, sid: *mut u8) {
    BuildTrusteeWithSidA(out, sid);
}

fn objects_present(object: *const u8, inherited: *const u8) -> u32 {
    // ACE_OBJECT_TYPE_PRESENT and ACE_INHERITED_OBJECT_TYPE_PRESENT.
    u32::from(!object.is_null()) | (u32::from(!inherited.is_null()) << 1)
}

pub unsafe extern "win64" fn BuildTrusteeWithObjectsAndNameA(
    out: *mut u8,
    objects: *mut u8,
    object_type: u32,
    object: LPSTR,
    inherited: LPSTR,
    name: LPSTR,
) {
    if out.is_null() || objects.is_null() {
        return;
    }
    // Retain both borrowed type-name pointers. Wine 12 sets the presence
    // bit for ObjectTypeName but leaves the corresponding field unwritten.
    objects
        .cast::<ObjectsAndName>()
        .write_unaligned(ObjectsAndName {
            present: objects_present(object, inherited),
            object_type,
            object,
            inherited,
            name,
        });
    Trustee::new(TRUSTEE_IS_OBJECTS_AND_NAME, objects).write(out);
}

pub unsafe extern "win64" fn BuildTrusteeWithObjectsAndNameW(
    out: *mut u8,
    objects: *mut u8,
    object_type: u32,
    object: LPWSTR,
    inherited: LPWSTR,
    name: LPWSTR,
) {
    BuildTrusteeWithObjectsAndNameA(
        out,
        objects,
        object_type,
        object.cast(),
        inherited.cast(),
        name.cast(),
    );
}

unsafe fn optional_guid(guid: *const u8) -> [u8; 16] {
    if guid.is_null() {
        [0; 16]
    } else {
        guid.cast::<[u8; 16]>().read_unaligned()
    }
}

pub unsafe extern "win64" fn BuildTrusteeWithObjectsAndSidA(
    out: *mut u8,
    objects: *mut u8,
    object: *const u8,
    inherited: *const u8,
    sid: *mut u8,
) {
    if out.is_null() || objects.is_null() {
        return;
    }
    // GUIDs are copied by value, while the SID remains caller-owned.
    objects
        .cast::<ObjectsAndSid>()
        .write_unaligned(ObjectsAndSid {
            present: objects_present(object, inherited),
            object: optional_guid(object),
            inherited: optional_guid(inherited),
            padding: 0,
            sid,
        });
    Trustee::new(TRUSTEE_IS_OBJECTS_AND_SID, objects).write(out);
}

pub unsafe extern "win64" fn BuildTrusteeWithObjectsAndSidW(
    out: *mut u8,
    objects: *mut u8,
    object: *const u8,
    inherited: *const u8,
    sid: *mut u8,
) {
    BuildTrusteeWithObjectsAndSidA(out, objects, object, inherited, sid);
}

pub unsafe extern "win64" fn GetTrusteeFormA(trustee: *const u8) -> u32 {
    if trustee.is_null() {
        return TRUSTEE_BAD_FORM;
    }
    trustee
        .add(offset_of!(Trustee, form))
        .cast::<u32>()
        .read_unaligned()
}

pub unsafe extern "win64" fn GetTrusteeFormW(trustee: *const u8) -> u32 {
    GetTrusteeFormA(trustee)
}

pub unsafe extern "win64" fn GetTrusteeNameA(trustee: *const u8) -> LPSTR {
    if trustee.is_null() {
        return null_mut();
    }
    trustee
        .add(offset_of!(Trustee, value))
        .cast::<LPSTR>()
        .read_unaligned()
}

pub unsafe extern "win64" fn GetTrusteeNameW(trustee: *const u8) -> LPWSTR {
    GetTrusteeNameA(trustee).cast()
}

pub unsafe extern "win64" fn GetTrusteeTypeA(trustee: *const u8) -> u32 {
    if trustee.is_null() {
        return TRUSTEE_IS_UNKNOWN;
    }
    trustee
        .add(offset_of!(Trustee, kind))
        .cast::<u32>()
        .read_unaligned()
}

pub unsafe extern "win64" fn GetTrusteeTypeW(trustee: *const u8) -> u32 {
    GetTrusteeTypeA(trustee)
}

pub unsafe extern "win64" fn BuildExplicitAccessWithNameA(
    out: *mut u8,
    name: LPSTR,
    permissions: u32,
    mode: u32,
    inheritance: u32,
) {
    if !out.is_null() {
        out.cast::<ExplicitAccess>()
            .write_unaligned(ExplicitAccess {
                permissions,
                mode,
                inheritance,
                padding: 0,
                trustee: Trustee::new(TRUSTEE_IS_NAME, name),
            });
    }
}

// Wine 12 stubs the ANSI variant. Resolve names in the process ACP via
// the same descriptor builder as W, leaving binary SIDs untouched.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn BuildSecurityDescriptorA(
    owner: *const u8,
    group: *const u8,
    access_count: u32,
    access: *const u8,
    audit_count: u32,
    audit: *const u8,
    old: *const u8,
    size: *mut u32,
    descriptor: *mut *mut c_void,
) -> u32 {
    build_security_descriptor(
        owner,
        group,
        access_count,
        access,
        audit_count,
        audit,
        old,
        size,
        descriptor,
        true,
    )
}

const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 5;
const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 6;
const SYSTEM_AUDIT_OBJECT_ACE_TYPE: u8 = 7;
const SYSTEM_ALARM_OBJECT_ACE_TYPE: u8 = 8;

// In an object ACE the optional GUIDs occupy space only when their bits
// are set. In an OBJECTS_AND_SID both GUIDs always have fixed offsets.
pub(super) struct ObjectAce<'a> {
    pub(super) mask: u32,
    pub(super) flags: u32,
    pub(super) object: [u8; 16],
    pub(super) inherited: [u8; 16],
    pub(super) sid: &'a [u8],
}

pub(super) fn object_ace(ace: &ParsedAce) -> Result<ObjectAce<'_>, u32> {
    fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], u32> {
        let (field, tail) = data.split_first_chunk::<N>().ok_or(ERROR_INVALID_ACL)?;
        *data = tail;
        Ok(*field)
    }

    if !matches!(
        ace.ace_type,
        ACCESS_ALLOWED_OBJECT_ACE_TYPE
            | ACCESS_DENIED_OBJECT_ACE_TYPE
            | SYSTEM_AUDIT_OBJECT_ACE_TYPE
            | SYSTEM_ALARM_OBJECT_ACE_TYPE
    ) {
        return Err(ERROR_INVALID_ACL);
    }
    let mut data = ace.raw_body.as_deref().ok_or(ERROR_INVALID_ACL)?;
    let mask = u32::from_le_bytes(take(&mut data)?);
    let flags = u32::from_le_bytes(take(&mut data)?);
    if flags & !3 != 0 {
        return Err(ERROR_INVALID_ACL);
    }
    let object = if flags & 1 != 0 {
        take(&mut data)?
    } else {
        [0; 16]
    };
    let inherited = if flags & 2 != 0 {
        take(&mut data)?
    } else {
        [0; 16]
    };
    if data.len() < 8 || data[0] != 1 || data[1] > 15 {
        return Err(ERROR_INVALID_ACL);
    }
    let sid = data
        .get(..8 + 4 * data[1] as usize)
        .ok_or(ERROR_INVALID_ACL)?;
    Ok(ObjectAce {
        mask,
        flags,
        object,
        inherited,
        sid,
    })
}

// LookupSecurityDescriptorParts publishes up to four independent LocalFree
// allocations. Do not expose any result until all requested conversions and
// allocations have succeeded.
#[derive(Default)]
struct LocalBlock(*mut u8);

impl LocalBlock {
    unsafe fn allocate(bytes: usize) -> Result<Self, u32> {
        let ptr = memory::LocalAlloc(LMEM_ZEROINIT, bytes).cast::<u8>();
        if ptr.is_null() {
            return Err(ERROR_OUTOFMEMORY);
        }
        Ok(Self(ptr))
    }

    unsafe fn publish(mut self, out: *mut *mut u8) {
        if !out.is_null() {
            out.write_unaligned(self.0);
            self.0 = null_mut();
        }
    }
}

impl Drop for LocalBlock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { memory::LocalFree(self.0.cast()) };
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Output {
    Sid,
    Ansi,
    Wide,
}

// The local SID table is shared with LookupAccountSid. A name lookup may
// fail, in which case never return a SID labeled as TRUSTEE_IS_NAME.
fn account_name(sid: &[u8], output: Output) -> Result<(Vec<u8>, u32), u32> {
    let (name, domain, usage) = names::known_sid(sid).ok_or(ERROR_NONE_MAPPED)?;
    let text = if domain.is_empty() {
        format!("{name}\0")
    } else {
        format!("{domain}\\{name}\0")
    };
    let bytes = if output == Output::Wide {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        // The runtime's ANSI code page is UTF-8.
        text.into_bytes()
    };
    // SID_NAME_USE and TRUSTEE_TYPE agree through SidTypeInvalid.
    let kind = match usage {
        1..=7 => usage,
        9 => 8, // SidTypeComputer -> TRUSTEE_IS_COMPUTER
        _ => TRUSTEE_IS_UNKNOWN,
    };
    Ok((bytes, kind))
}

unsafe fn named_trustee(sid: &[u8], output: Output) -> Result<LocalBlock, u32> {
    if sid.is_empty() {
        return Ok(LocalBlock::default());
    }
    let (name, kind) = account_name(sid, output)?;
    let size = size_of::<Trustee>()
        .checked_add(name.len())
        .ok_or(ERROR_OUTOFMEMORY)?;
    let result = LocalBlock::allocate(size)?;
    let value = result.0.add(size_of::<Trustee>());
    ptr::copy_nonoverlapping(name.as_ptr(), value, name.len());
    Trustee {
        kind,
        ..Trustee::new(TRUSTEE_IS_NAME, value)
    }
    .write(result.0);
    Ok(result)
}

struct PendingEntry<'a> {
    entry: ExplicitAccess,
    object: Option<ObjectsAndSid>,
    payload: Cow<'a, [u8]>,
}

fn prepare_entry(
    ace: &ParsedAce,
    revision: u8,
    output: Output,
) -> Result<Option<PendingEntry<'_>>, u32> {
    let parsed_object = match ace.ace_type {
        ACCESS_ALLOWED_OBJECT_ACE_TYPE
        | ACCESS_DENIED_OBJECT_ACE_TYPE
        | SYSTEM_AUDIT_OBJECT_ACE_TYPE => {
            if revision != ACL_REVISION_DS {
                return Err(ERROR_INVALID_ACL);
            }
            Some(object_ace(ace)?)
        }
        _ => None,
    };
    let mut inheritance = ace.ace_flags;
    let mode = match ace.ace_type {
        ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_OBJECT_ACE_TYPE => GRANT_ACCESS,
        ACCESS_DENIED_ACE_TYPE | ACCESS_DENIED_OBJECT_ACE_TYPE => DENY_ACCESS,
        SYSTEM_AUDIT_ACE_TYPE | SYSTEM_AUDIT_OBJECT_ACE_TYPE => {
            let mut audit = NOT_USED_ACCESS;
            if inheritance & SUCCESSFUL_ACCESS_ACE_FLAG != 0 {
                audit |= SET_AUDIT_SUCCESS;
            }
            if inheritance & FAILED_ACCESS_ACE_FLAG != 0 {
                audit |= SET_AUDIT_FAILURE;
            }
            inheritance &= !(SUCCESSFUL_ACCESS_ACE_FLAG | FAILED_ACCESS_ACE_FLAG);
            audit
        }
        _ => NOT_USED_ACCESS,
    };
    if mode == NOT_USED_ACCESS {
        // Wine leaves unrepresented ACEs in place as NOT_USED_ACCESS. A
        // named descriptor lookup cannot produce a trustee for that slot.
        return if output == Output::Sid {
            Ok(None)
        } else {
            Err(ERROR_NOT_SUPPORTED)
        };
    }
    let (permissions, sid, object) = if let Some(data) = parsed_object {
        // A local account name cannot encode directory schema GUIDs.
        if output != Output::Sid {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let objects = ObjectsAndSid {
            present: data.flags,
            object: data.object,
            inherited: data.inherited,
            padding: 0,
            sid: null_mut(),
        };
        (data.mask, data.sid, Some(objects))
    } else {
        (ace.mask, ace.sid.as_slice(), None)
    };
    let (form, kind, payload) = if output == Output::Sid {
        let form = if object.is_some() {
            TRUSTEE_IS_OBJECTS_AND_SID
        } else {
            TRUSTEE_IS_SID
        };
        (form, TRUSTEE_IS_UNKNOWN, Cow::Borrowed(sid))
    } else {
        let (bytes, kind) = account_name(sid, output)?;
        (TRUSTEE_IS_NAME, kind, Cow::Owned(bytes))
    };
    Ok(Some(PendingEntry {
        entry: ExplicitAccess {
            permissions,
            mode,
            inheritance: inheritance.into(),
            padding: 0,
            trustee: Trustee {
                kind,
                ..Trustee::new(form, null_mut())
            },
        },
        object,
        payload,
    }))
}

unsafe fn explicit_list(acl: &[u8], output: Output) -> Result<(u32, LocalBlock), u32> {
    if acl.is_empty() {
        return Ok((0, LocalBlock::default()));
    }
    // Parse only the bounded snapshot, even if the guest changed its
    // header between validation and the copy.
    if acl.len() < 8 || usize::from(u16::from_le_bytes([acl[2], acl[3]])) != acl.len() {
        return Err(ERROR_INVALID_ACL);
    }
    let (revision, aces) = parse_acl_bytes(acl.as_ptr()).map_err(|_| ERROR_INVALID_ACL)?;
    if aces.is_empty() {
        return Ok((0, LocalBlock::default()));
    }
    // One block contains the EXPLICIT_ACCESS array, aligned OBJECTS_AND_SID
    // records and a final region of copied SIDs or NUL-terminated names.
    let mut pending = Vec::with_capacity(aces.len());
    let mut objects = 0;
    let mut size = aces
        .len()
        .checked_mul(size_of::<ExplicitAccess>())
        .ok_or(ERROR_OUTOFMEMORY)?;
    for ace in &aces {
        let prepared = prepare_entry(ace, revision, output)?;
        if let Some(row) = &prepared {
            if row.object.is_some() {
                size = size
                    .checked_add(size_of::<ObjectsAndSid>())
                    .ok_or(ERROR_OUTOFMEMORY)?;
                objects += 1;
            }
            size = size
                .checked_add(row.payload.len())
                .ok_or(ERROR_OUTOFMEMORY)?;
        }
        pending.push(prepared);
    }
    let block = LocalBlock::allocate(size)?;
    let entries = block.0.cast::<ExplicitAccess>();
    let mut nested = entries.add(aces.len()).cast::<ObjectsAndSid>();
    let mut payload = nested.add(objects).cast::<u8>();
    for (i, row) in pending.into_iter().enumerate() {
        let Some(mut row) = row else { continue };
        ptr::copy_nonoverlapping(row.payload.as_ptr(), payload, row.payload.len());
        row.entry.trustee.value = if let Some(mut object) = row.object {
            object.sid = payload;
            nested.write_unaligned(object);
            let value = nested.cast();
            nested = nested.add(1);
            value
        } else {
            payload
        };
        entries.add(i).write_unaligned(row.entry);
        payload = payload.add(row.payload.len());
    }
    // The input ACE count is a WORD.
    Ok((aces.len() as u32, block))
}

fn slot<T>(ptr: *mut T) -> (usize, usize) {
    (ptr as usize, size_of::<T>())
}

// Each requested output must survive publication. Aliased pointer slots
// could otherwise lose an allocation or overwrite it with an entry count.
pub(super) fn valid_outputs(outputs: &[(usize, usize)]) -> bool {
    for (i, &(start, len)) in outputs.iter().enumerate() {
        if start == 0 {
            continue;
        }
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if memory::inaccessible(start, len, true).is_some()
            || outputs[..i]
                .iter()
                .any(|&(other, size)| other != 0 && other < end && start < other + size)
        {
            return false;
        }
    }
    true
}

pub unsafe extern "win64" fn GetExplicitEntriesFromAclW(
    acl: *const u8,
    count: *mut u32,
    list: *mut *mut u8,
) -> u32 {
    if acl.is_null()
        || count.is_null()
        || list.is_null()
        || !valid_outputs(&[slot(count), slot(list)])
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(len) = acl_size(acl).filter(|&size| size >= 8) else {
        return ERROR_INVALID_ACL;
    };
    let mut snapshot = vec![0; len];
    if !crate::crash::safe_read(acl as u64, &mut snapshot) {
        return ERROR_INVALID_ACL;
    }
    match explicit_list(&snapshot, Output::Sid) {
        Ok((len, block)) => {
            count.write_unaligned(len);
            block.publish(list);
            ERROR_SUCCESS
        }
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn GetExplicitEntriesFromAclA(
    acl: *const u8,
    count: *mut u32,
    list: *mut *mut u8,
) -> u32 {
    // The output is binary SID data only, so ANSI needs no conversion.
    GetExplicitEntriesFromAclW(acl, count, list)
}

#[allow(clippy::too_many_arguments)]
unsafe fn lookup_parts(
    owner: *mut *mut u8,
    group: *mut *mut u8,
    access_count: *mut u32,
    access_list: *mut *mut u8,
    audit_count: *mut u32,
    audit_list: *mut *mut u8,
    sd: *const u8,
    output: Output,
) -> Result<(), u32> {
    if sd.is_null()
        || access_count.is_null() != access_list.is_null()
        || audit_count.is_null() != audit_list.is_null()
        || !valid_outputs(&[
            slot(owner),
            slot(group),
            slot(access_count),
            slot(access_list),
            slot(audit_count),
            slot(audit_list),
        ])
    {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let (_, [owner_sid, group_sid, sacl, dacl]) = descriptor::read_parts(sd)
        .filter(|(control, _)| control & SE_SELF_RELATIVE != 0)
        .ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let owner_data = if owner.is_null() {
        LocalBlock::default()
    } else {
        named_trustee(&owner_sid, output)?
    };
    let group_data = if group.is_null() {
        LocalBlock::default()
    } else {
        named_trustee(&group_sid, output)?
    };
    let access = if access_list.is_null() {
        None
    } else {
        Some(explicit_list(&dacl, output)?)
    };
    let audit = if audit_list.is_null() {
        None
    } else {
        Some(explicit_list(&sacl, output)?)
    };

    owner_data.publish(owner);
    group_data.publish(group);
    if let Some((count, list)) = access {
        access_count.write_unaligned(count);
        list.publish(access_list);
    }
    if let Some((count, list)) = audit {
        audit_count.write_unaligned(count);
        list.publish(audit_list);
    }
    Ok(())
}

// Wine 12 stubs both functions. The SDK declares a second pointer level
// for each of the four optional caller-owned blocks.
pub unsafe extern "win64" fn LookupSecurityDescriptorPartsA(
    owner: *mut *mut u8,
    group: *mut *mut u8,
    access_count: *mut u32,
    access_list: *mut *mut u8,
    audit_count: *mut u32,
    audit_list: *mut *mut u8,
    sd: *const u8,
) -> u32 {
    lookup_parts(
        owner,
        group,
        access_count,
        access_list,
        audit_count,
        audit_list,
        sd,
        Output::Ansi,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn LookupSecurityDescriptorPartsW(
    owner: *mut *mut u8,
    group: *mut *mut u8,
    access_count: *mut u32,
    access_list: *mut *mut u8,
    audit_count: *mut u32,
    audit_list: *mut *mut u8,
    sd: *const u8,
) -> u32 {
    lookup_parts(
        owner,
        group,
        access_count,
        access_list,
        audit_count,
        audit_list,
        sd,
        Output::Wide,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use std::ptr::null;

    const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    const SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

    // Give even byte arrays a guaranteed odd guest address and guards.
    #[repr(C, align(8))]
    struct Odd<const N: usize> {
        before: u8,
        bytes: [u8; N],
        after: u8,
    }

    impl<const N: usize> Odd<N> {
        fn new() -> Self {
            Self {
                before: 0x9a,
                bytes: [0xcd; N],
                after: 0xf3,
            }
        }

        fn ptr(&mut self) -> *mut u8 {
            self.bytes.as_mut_ptr()
        }

        fn check(&self) {
            assert_eq!((self.before, self.after), (0x9a, 0xf3));
        }
    }

    #[test]
    fn registrations_have_the_expected_win64_signatures() {
        macro_rules! registered {
            ($signature:ty, $($name:ident),+ $(,)?) => {
                $(
                    let function: $signature = $name;
                    assert_eq!(
                        crate::lookup("advapi32.dll", stringify!($name)),
                        Some(function as *const ()), "{}", stringify!($name),
                    );
                )+
            };
        }
        registered!(
            unsafe extern "win64" fn(*mut u8, *mut u8),
            BuildTrusteeWithNameA,
            BuildTrusteeWithSidA,
            BuildTrusteeWithSidW,
        );
        registered!(
            unsafe extern "win64" fn(*mut u8, LPWSTR),
            BuildTrusteeWithNameW
        );
        registered!(
            unsafe extern "win64" fn(*mut u8, *mut u8, u32, LPSTR, LPSTR, LPSTR),
            BuildTrusteeWithObjectsAndNameA,
        );
        registered!(
            unsafe extern "win64" fn(*mut u8, *mut u8, u32, LPWSTR, LPWSTR, LPWSTR),
            BuildTrusteeWithObjectsAndNameW,
        );
        registered!(
            unsafe extern "win64" fn(*mut u8, *mut u8, *const u8, *const u8, *mut u8),
            BuildTrusteeWithObjectsAndSidA,
            BuildTrusteeWithObjectsAndSidW,
        );
        registered!(
            unsafe extern "win64" fn(*const u8) -> u32,
            GetTrusteeFormA,
            GetTrusteeFormW,
            GetTrusteeTypeA,
            GetTrusteeTypeW,
        );
        registered!(
            unsafe extern "win64" fn(*const u8) -> LPSTR,
            GetTrusteeNameA
        );
        registered!(
            unsafe extern "win64" fn(*const u8) -> LPWSTR,
            GetTrusteeNameW
        );
        registered!(
            unsafe extern "win64" fn(*mut u8, LPSTR, u32, u32, u32),
            BuildExplicitAccessWithNameA,
        );
        registered!(
            unsafe extern "win64" fn(*const u8, *mut u32, *mut *mut u8) -> u32,
            GetExplicitEntriesFromAclA,
            GetExplicitEntriesFromAclW,
        );
        registered!(
            unsafe extern "win64" fn(
                *const u8,
                *const u8,
                u32,
                *const u8,
                u32,
                *const u8,
                *const u8,
                *mut u32,
                *mut *mut c_void,
            ) -> u32,
            BuildSecurityDescriptorA,
        );
        registered!(
            unsafe extern "win64" fn(
                *mut *mut u8,
                *mut *mut u8,
                *mut u32,
                *mut *mut u8,
                *mut u32,
                *mut *mut u8,
                *const u8,
            ) -> u32,
            LookupSecurityDescriptorPartsA,
            LookupSecurityDescriptorPartsW,
        );
    }

    #[test]
    fn borrowed_values_and_null_getters_preserve_last_error() {
        unsafe {
            let mut trustee = Odd::<32>::new();
            let out = trustee.ptr();
            let mut sid = EVERYONE;
            let mut name = *b"Everyone\0";
            let mut wide = [0x03b1u16, 0];

            teb::set_last_error(0xabcd);
            BuildTrusteeWithNameA(out, name.as_mut_ptr());
            assert_eq!(out.cast::<usize>().read_unaligned(), 0);
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(GetTrusteeFormA(out), 1);
            assert_eq!(GetTrusteeTypeA(out), 0);
            assert_eq!(GetTrusteeNameA(out), name.as_mut_ptr());

            BuildTrusteeWithNameW(out, wide.as_mut_ptr());
            assert_eq!(GetTrusteeNameW(out), wide.as_mut_ptr());
            assert_eq!(GetTrusteeFormW(out), 1);
            out.add(16).cast::<u32>().write_unaligned(5);
            assert_eq!(GetTrusteeTypeW(out), 5);
            BuildTrusteeWithSidA(out, sid.as_mut_ptr());
            assert_eq!(GetTrusteeFormA(out), 0);
            assert_eq!(GetTrusteeTypeA(out), 0);
            assert_eq!(GetTrusteeNameA(out), sid.as_mut_ptr());
            BuildTrusteeWithSidW(out, null_mut());
            assert_eq!(GetTrusteeFormW(out), 0);
            assert!(GetTrusteeNameW(out).is_null());

            assert!(GetTrusteeNameA(null()).is_null());
            assert!(GetTrusteeNameW(null()).is_null());
            assert_eq!(GetTrusteeFormA(null()), 2);
            assert_eq!(GetTrusteeFormW(null()), 2);
            assert_eq!(GetTrusteeTypeA(null()), 0);
            assert_eq!(GetTrusteeTypeW(null()), 0);
            assert_eq!(teb::last_error(), 0xabcd);
            trustee.check();
        }
    }

    #[test]
    fn object_flags_names_and_copied_guids_use_win64_layouts() {
        unsafe {
            let mut trustee = Odd::<32>::new();
            let mut objects = Odd::<48>::new();
            let mut names = Odd::<32>::new();
            let mut first = Odd::<16>::new();
            let mut second = Odd::<16>::new();
            let mut value = EVERYONE;
            let out = trustee.ptr();
            let obj = objects.ptr();
            let text = names.ptr();
            let sid = value.as_mut_ptr();
            first.bytes.fill(0x91);
            second.bytes.fill(0x75);
            for flags in 0..4 {
                let a = if flags & 1 == 0 {
                    null_mut()
                } else {
                    first.ptr()
                };
                let b = if flags & 2 == 0 {
                    null_mut()
                } else {
                    second.ptr()
                };
                if flags & 1 == 0 {
                    BuildTrusteeWithObjectsAndSidA(out, obj, a, b, sid);
                } else {
                    BuildTrusteeWithObjectsAndSidW(out, obj, a, b, sid);
                }
                assert_eq!(GetTrusteeFormW(out), 3);
                assert_eq!(GetTrusteeNameA(out), obj);
                assert_eq!(obj.cast::<u32>().read_unaligned(), flags);
                assert_eq!(
                    obj.add(4).cast::<[u8; 16]>().read_unaligned(),
                    [if a.is_null() { 0 } else { 0x91 }; 16]
                );
                assert_eq!(
                    obj.add(20).cast::<[u8; 16]>().read_unaligned(),
                    [if b.is_null() { 0 } else { 0x75 }; 16]
                );
                assert_eq!(obj.add(40).cast::<*mut u8>().read_unaligned(), sid);

                if flags & 1 == 0 {
                    BuildTrusteeWithObjectsAndNameA(out, text, 6, a, b, sid);
                } else {
                    BuildTrusteeWithObjectsAndNameW(out, text, 6, a.cast(), b.cast(), sid.cast());
                }
                assert_eq!(GetTrusteeFormA(out), 4);
                assert_eq!(GetTrusteeNameW(out), text.cast());
                assert_eq!(text.cast::<u32>().read_unaligned(), flags);
                assert_eq!(text.add(4).cast::<u32>().read_unaligned(), 6);
                assert_eq!(text.add(8).cast::<LPSTR>().read_unaligned(), a);
                assert_eq!(text.add(16).cast::<LPSTR>().read_unaligned(), b);
                assert_eq!(text.add(24).cast::<LPSTR>().read_unaligned(), sid);
            }
            BuildTrusteeWithObjectsAndSidA(out, null_mut(), null(), null(), null_mut());
            assert_eq!(GetTrusteeNameA(out), text);
            trustee.check();
            objects.check();
            names.check();
        }
    }

    #[test]
    fn acl_entries_preserve_order_and_own_their_sid_copies() {
        unsafe {
            for get in [GetExplicitEntriesFromAclA, GetExplicitEntriesFromAclW] {
                let mut acl = Odd::<68>::new();
                acl.bytes[..8].copy_from_slice(&[2, 0, 68, 0, 3, 0, 0, 0]);
                for (i, (kind, flags, mask, sid)) in [
                    (1, 0x12, 0x8000_0021u32, SYSTEM),
                    (0, 0x03, 0x0002_0019, EVERYONE),
                    (9, 0x00, 0x0001_0000, SYSTEM),
                ]
                .into_iter()
                .enumerate()
                {
                    let start = 8 + 20 * i;
                    acl.bytes[start..start + 4].copy_from_slice(&[kind, flags, 20, 0]);
                    acl.bytes[start + 4..start + 8].copy_from_slice(&mask.to_le_bytes());
                    acl.bytes[start + 8..start + 20].copy_from_slice(&sid);
                }
                let mut count = Odd::<4>::new();
                let mut list = Odd::<8>::new();
                assert_eq!(
                    get(acl.ptr(), count.ptr().cast(), list.ptr().cast()),
                    ERROR_SUCCESS
                );
                assert_eq!(u32::from_le_bytes(count.bytes), 3);
                let base = list.ptr().cast::<*mut u8>().read_unaligned();
                assert!(!base.is_null());
                let size = memory::LocalSize(base.cast());
                assert!(size >= 3 * 48 + 24);
                acl.bytes.fill(0);
                for (index, (mask, mode, inheritance, expected)) in [
                    (0x8000_0021u32, 3, 0x12, SYSTEM),
                    (0x0002_0019, 1, 0x03, EVERYONE),
                ]
                .into_iter()
                .enumerate()
                {
                    let entry = base.add(48 * index);
                    assert_eq!(entry.cast::<u32>().read_unaligned(), mask);
                    assert_eq!(entry.add(4).cast::<u32>().read_unaligned(), mode);
                    assert_eq!(entry.add(8).cast::<u32>().read_unaligned(), inheritance);
                    assert_eq!(GetTrusteeFormW(entry.add(16)), 0);
                    assert_eq!(GetTrusteeTypeW(entry.add(16)), 0);
                    let sid = GetTrusteeNameA(entry.add(16));
                    assert!(sid >= base.add(3 * 48) && sid <= base.add(size - 12));
                    assert_eq!(sid.cast::<[u8; 12]>().read_unaligned(), expected);
                }
                // The unrepresented ACE remains at its original index.
                assert_eq!(base.add(96).cast::<[u8; 48]>().read_unaligned(), [0; 48]);
                assert!(memory::LocalFree(base.cast()).is_null());
                acl.check();
                list.check();
                count.check();
            }
        }
    }

    #[test]
    fn acl_errors_do_not_publish_partial_results() {
        unsafe {
            let mut acl = Odd::<28>::new();
            acl.bytes[..8].copy_from_slice(&[2, 0, 28, 0, 1, 0, 0, 0]);
            acl.bytes[8..16].copy_from_slice(&[0, 0, 20, 0, 1, 0, 0, 0]);
            acl.bytes[16..].copy_from_slice(&EVERYONE);
            let mut count = 0x1234;
            let sentinel = acl.ptr();
            let mut list = sentinel;
            assert_eq!(
                GetExplicitEntriesFromAclA(null(), &mut count, &mut list),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetExplicitEntriesFromAclW(acl.ptr(), null_mut(), &mut list),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetExplicitEntriesFromAclA(acl.ptr(), &mut count, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            // SID subauthority count extends beyond the declared ACE size.
            acl.bytes[17] = 15;
            assert_eq!(
                GetExplicitEntriesFromAclW(acl.ptr(), &mut count, &mut list),
                ERROR_INVALID_ACL
            );
            acl.bytes[17] = 1;
            acl.bytes[4] = 2;
            assert_eq!(
                GetExplicitEntriesFromAclA(acl.ptr(), &mut count, &mut list),
                ERROR_INVALID_ACL
            );
            assert_eq!((count, list), (0x1234, sentinel));
            acl.bytes[4] = 0;
            let mut overlapping = Odd::<10>::new();
            let slot = overlapping.ptr();
            assert_eq!(
                GetExplicitEntriesFromAclW(acl.ptr(), slot.add(2).cast(), slot.cast()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(overlapping.bytes, [0xcd; 10]);
            assert_eq!(
                GetExplicitEntriesFromAclW(acl.ptr(), &mut count, &mut list),
                ERROR_SUCCESS
            );
            assert_eq!((count, list), (0, null_mut()));
            acl.check();
        }
    }

    #[test]
    fn ansi_descriptor_resolves_names_and_binary_sids_in_both_lists() {
        unsafe {
            let mut owner = Odd::<32>::new();
            let mut group = Odd::<32>::new();
            let mut access = Odd::<48>::new();
            let mut audit = Odd::<48>::new();
            let mut name = *b"Everyone\0";
            let mut system_name = *b"SYSTEM\0";
            let mut group_sid = SYSTEM;
            BuildTrusteeWithNameA(owner.ptr(), name.as_mut_ptr());
            BuildTrusteeWithSidA(group.ptr(), group_sid.as_mut_ptr());
            BuildExplicitAccessWithNameA(access.ptr(), name.as_mut_ptr(), 0x8000_0017, 1, 3);
            BuildExplicitAccessWithNameA(audit.ptr(), system_name.as_mut_ptr(), 0x0200, 7, 2);
            assert_eq!(GetTrusteeNameA(access.ptr().add(16)), name.as_mut_ptr());
            assert_eq!(GetTrusteeFormA(access.ptr().add(16)), 1);
            assert_eq!(GetTrusteeTypeA(access.ptr().add(16)), 0);
            let mut length = Odd::<4>::new();
            let mut descriptor = Odd::<8>::new();
            assert_eq!(
                BuildSecurityDescriptorA(
                    owner.ptr(),
                    group.ptr(),
                    1,
                    access.ptr(),
                    1,
                    audit.ptr(),
                    null(),
                    length.ptr().cast(),
                    descriptor.ptr().cast(),
                ),
                ERROR_SUCCESS
            );
            let size = u32::from_le_bytes(length.bytes) as usize;
            let sd = descriptor.ptr().cast::<*mut u8>().read_unaligned();
            assert!(!sd.is_null());
            assert_eq!(size, 100);
            assert_eq!(sd.add(2).cast::<u16>().read_unaligned(), 0x8014);
            let payload = |at: usize, len: usize| {
                let off = sd.add(at).cast::<u32>().read_unaligned() as usize;
                assert!(off >= 20 && off + len <= size);
                sd.add(off)
            };
            assert_eq!(payload(4, 12).cast::<[u8; 12]>().read_unaligned(), EVERYONE);
            assert_eq!(payload(8, 12).cast::<[u8; 12]>().read_unaligned(), SYSTEM);
            let sacl = payload(12, 28);
            let dacl = payload(16, 28);
            assert_eq!(
                sacl.add(8).cast::<[u8; 4]>().read_unaligned(),
                [2, 0xc2, 20, 0]
            );
            assert_eq!(sacl.add(12).cast::<u32>().read_unaligned(), 0x0200);
            assert_eq!(sacl.add(16).cast::<[u8; 12]>().read_unaligned(), SYSTEM);
            let mut count = 0;
            let mut list = null_mut();
            assert_eq!(
                GetExplicitEntriesFromAclA(sacl, &mut count, &mut list),
                ERROR_SUCCESS
            );
            assert_eq!(count, 1);
            assert_eq!(list.add(4).cast::<u32>().read_unaligned(), 7);
            assert_eq!(list.add(8).cast::<u32>().read_unaligned(), 2);
            assert!(memory::LocalFree(list.cast()).is_null());
            assert_eq!(
                dacl.add(8).cast::<[u8; 4]>().read_unaligned(),
                [0, 3, 20, 0]
            );
            assert_eq!(dacl.add(12).cast::<u32>().read_unaligned(), 0x8000_0017);
            assert_eq!(dacl.add(16).cast::<[u8; 12]>().read_unaligned(), EVERYONE);
            assert!(memory::LocalFree(sd.cast()).is_null());
            owner.check();
            group.check();
            access.check();
            audit.check();
            length.check();
            descriptor.check();
        }
    }

    #[test]
    fn ansi_builder_preserves_object_aces_without_inventing_schema_names() {
        unsafe {
            let mut entry = Odd::<48>::new();
            let mut objects = Odd::<48>::new();
            let mut guid = Odd::<16>::new();
            let mut sid = EVERYONE;
            entry.bytes.fill(0);
            entry.bytes[0] = 0x55;
            entry.bytes[4] = 1;
            entry.bytes[8] = 2;
            guid.bytes.fill(0x37);
            BuildTrusteeWithObjectsAndSidA(
                entry.ptr().add(16),
                objects.ptr(),
                null(),
                guid.ptr(),
                sid.as_mut_ptr(),
            );
            let mut size = 0;
            let mut sd = null_mut();
            assert_eq!(
                BuildSecurityDescriptorA(
                    null(),
                    null(),
                    1,
                    entry.ptr(),
                    0,
                    null(),
                    null(),
                    &mut size,
                    &mut sd
                ),
                ERROR_SUCCESS
            );
            let base = sd.cast::<u8>();
            assert_eq!(size, 68);
            let offset = base.add(16).cast::<u32>().read_unaligned();
            assert_eq!(offset, 20);
            let dacl = base.add(offset as usize);
            assert_eq!(dacl.read(), 4);
            assert_eq!(
                dacl.add(8).cast::<[u8; 4]>().read_unaligned(),
                [5, 2, 40, 0]
            );
            assert_eq!(dacl.add(16).cast::<u32>().read_unaligned(), 2);
            assert_eq!(dacl.add(20).cast::<[u8; 16]>().read_unaligned(), [0x37; 16]);
            let mut count = 0;
            let mut list = null_mut();
            assert_eq!(
                LookupSecurityDescriptorPartsA(
                    null_mut(),
                    null_mut(),
                    &mut count,
                    &mut list,
                    null_mut(),
                    null_mut(),
                    base
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!((count, list), (0, null_mut()));
            assert_eq!(
                GetExplicitEntriesFromAclA(dacl, &mut count, &mut list),
                ERROR_SUCCESS
            );
            assert_eq!(count, 1);
            assert_eq!(GetTrusteeFormA(list.add(16)), 3);
            let mut rebuilt = null_mut();
            let mut rebuilt_size = 0;
            assert_eq!(
                BuildSecurityDescriptorA(
                    null(),
                    null(),
                    count,
                    list,
                    0,
                    null(),
                    null(),
                    &mut rebuilt_size,
                    &mut rebuilt
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rebuilt_size, size);
            assert_eq!(
                base.cast::<[u8; 68]>().read_unaligned(),
                rebuilt.cast::<[u8; 68]>().read_unaligned()
            );
            assert!(memory::LocalFree(list.cast()).is_null());
            assert!(memory::LocalFree(sd).is_null());
            assert!(memory::LocalFree(rebuilt).is_null());
            entry.check();
            guid.check();
            objects.check();
        }
    }

    #[test]
    fn invalid_ansi_entry_preserves_descriptor_outputs() {
        unsafe {
            let mut entry = Odd::<48>::new();
            let mut len = 0x9876;
            let mut out = null_mut();
            BuildExplicitAccessWithNameA(entry.ptr(), null_mut(), 1, 1, 0);
            assert_eq!(
                BuildSecurityDescriptorA(
                    null(),
                    null(),
                    1,
                    entry.ptr(),
                    0,
                    null(),
                    null(),
                    &mut len,
                    &mut out,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BuildSecurityDescriptorA(
                    null(),
                    null(),
                    0,
                    null(),
                    1,
                    null(),
                    null(),
                    &mut len,
                    &mut out,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((len, out), (0x9876, null_mut()));
            entry.check();
        }
    }

    #[test]
    fn compact_object_aces_and_audits_expand_into_one_owned_block() {
        unsafe {
            // Three object ACEs followed by one plain audit. Exercise each
            // GUID presence mask, including inherited-only without a gap.
            let mut acl = Odd::<164>::new();
            acl.bytes[..8].copy_from_slice(&[4, 0, 164, 0, 4, 0, 0, 0]);
            let mut next = 8;
            for (kind, flags, objects) in [(5, 1, 1u32), (6, 2, 2), (7, 0xc3, 3)] {
                let len = 24 + objects.count_ones() as usize * 16;
                acl.bytes[next..next + 4].copy_from_slice(&[kind, flags, len as u8, 0]);
                acl.bytes[next + 4..next + 8].copy_from_slice(&0x0102_0304u32.to_le_bytes());
                acl.bytes[next + 8..next + 12].copy_from_slice(&objects.to_le_bytes());
                next += 12;
                if objects & 1 != 0 {
                    acl.bytes[next..next + 16].fill(0x71);
                    next += 16;
                }
                if objects & 2 != 0 {
                    acl.bytes[next..next + 16].fill(0x9b);
                    next += 16;
                }
                acl.bytes[next..next + 12].copy_from_slice(&EVERYONE);
                next += 12;
            }
            acl.bytes[next..next + 8].copy_from_slice(&[2, 0x92, 20, 0, 1, 0, 0, 0]);
            acl.bytes[next + 8..].copy_from_slice(&SYSTEM);
            let mut count = 0;
            let mut entries = null_mut();
            assert_eq!(
                GetExplicitEntriesFromAclW(acl.ptr(), &mut count, &mut entries),
                ERROR_SUCCESS
            );
            assert_eq!(count, 4);
            let size = memory::LocalSize(entries.cast());
            assert!(size >= 4 * 48 + 3 * 48 + 4 * 12);
            acl.bytes.fill(0);
            for (i, mode) in [1, 3, 7].into_iter().enumerate() {
                let e = entries.add(i * 48);
                let flags = i as u32 + 1;
                assert_eq!(e.cast::<u32>().read_unaligned(), 0x0102_0304);
                assert_eq!(e.add(4).cast::<u32>().read_unaligned(), mode);
                assert_eq!(e.add(8).cast::<u32>().read_unaligned(), flags);
                assert_eq!(GetTrusteeFormA(e.add(16)), 3);
                let obj = GetTrusteeNameA(e.add(16));
                assert!(obj >= entries.add(4 * 48) && obj <= entries.add(size - 48));
                assert_eq!(obj.cast::<u32>().read_unaligned(), flags);
                assert_eq!(
                    obj.add(4).cast::<[u8; 16]>().read_unaligned(),
                    [if flags & 1 != 0 { 0x71 } else { 0 }; 16]
                );
                assert_eq!(
                    obj.add(20).cast::<[u8; 16]>().read_unaligned(),
                    [if flags & 2 != 0 { 0x9b } else { 0 }; 16]
                );
                let sid = obj.add(40).cast::<*mut u8>().read_unaligned();
                assert!(sid >= entries.add(4 * 48) && sid <= entries.add(size - 12));
                assert_eq!(sid.cast::<[u8; 12]>().read_unaligned(), EVERYONE);
            }
            let audit = entries.add(3 * 48);
            assert_eq!(audit.add(4).cast::<u32>().read_unaligned(), 6);
            assert_eq!(audit.add(8).cast::<u32>().read_unaligned(), 0x12);
            assert_eq!(GetTrusteeFormA(audit.add(16)), 0);
            assert_eq!(
                GetTrusteeNameA(audit.add(16))
                    .cast::<[u8; 12]>()
                    .read_unaligned(),
                SYSTEM
            );
            assert!(memory::LocalFree(entries.cast()).is_null());
            acl.check();
        }
    }

    #[test]
    fn malformed_object_ace_cannot_read_past_the_body() {
        unsafe {
            let mut acl = Odd::<32>::new();
            acl.bytes[..8].copy_from_slice(&[4, 0, 32, 0, 1, 0, 0, 0]);
            acl.bytes[8..16].copy_from_slice(&[5, 0, 24, 0, 1, 0, 0, 0]);
            acl.bytes[20..].copy_from_slice(&EVERYONE);
            let mut count = 23;
            let mut list = null_mut();
            for flags in [1u32, 2, 3, 4] {
                // None of these GUIDs fit within this ACE. Bit 2 is invalid.
                acl.bytes[16..20].copy_from_slice(&flags.to_le_bytes());
                assert_eq!(
                    GetExplicitEntriesFromAclA(acl.ptr(), &mut count, &mut list),
                    ERROR_INVALID_ACL
                );
                assert_eq!((count, list), (23, null_mut()));
            }
            acl.bytes[16..20].fill(0);
            acl.bytes[21] = 2;
            assert_eq!(
                GetExplicitEntriesFromAclA(acl.ptr(), &mut count, &mut list),
                ERROR_INVALID_ACL
            );
            acl.bytes[21] = 1;
            assert_eq!(
                GetExplicitEntriesFromAclA(acl.ptr(), &mut count, &mut list),
                ERROR_SUCCESS
            );
            assert_eq!(count, 1);
            assert_eq!(GetTrusteeFormA(list.add(16)), 3);
            let obj = GetTrusteeNameA(list.add(16));
            assert_eq!(obj.cast::<[u8; 36]>().read_unaligned(), [0; 36]);
            assert!(memory::LocalFree(list.cast()).is_null());
            acl.check();
        }
    }

    #[test]
    fn lookup_returns_four_independent_named_results() {
        unsafe {
            for wide in [false, true] {
                let lookup = if wide {
                    LookupSecurityDescriptorPartsW
                } else {
                    LookupSecurityDescriptorPartsA
                };
                let mut sd = Odd::<100>::new();
                sd.bytes.fill(0);
                sd.bytes[..4].copy_from_slice(&[1, 0, 0x14, 0x80]);
                for (offset, value) in [(4, 20), (8, 32), (12, 44), (16, 72)] {
                    sd.bytes[offset] = value;
                }
                sd.bytes[20..32].copy_from_slice(&EVERYONE);
                sd.bytes[32..44].copy_from_slice(&SYSTEM);
                for (offset, kind, flags, sid) in [(44, 2, 0x41, SYSTEM), (72, 1, 2, EVERYONE)] {
                    sd.bytes[offset..offset + 8].copy_from_slice(&[2, 0, 28, 0, 1, 0, 0, 0]);
                    sd.bytes[offset + 8..offset + 16]
                        .copy_from_slice(&[kind, flags, 20, 0, 0x11, 0, 0, 0]);
                    sd.bytes[offset + 16..offset + 28].copy_from_slice(&sid);
                }

                let mut owner_slot = Odd::<8>::new();
                let mut group_slot = Odd::<8>::new();
                let mut dacl_slot = Odd::<8>::new();
                let mut sacl_slot = Odd::<8>::new();
                let mut access_count = Odd::<4>::new();
                let mut audit_count = Odd::<4>::new();
                assert_eq!(
                    lookup(
                        owner_slot.ptr().cast(),
                        group_slot.ptr().cast(),
                        access_count.ptr().cast(),
                        dacl_slot.ptr().cast(),
                        audit_count.ptr().cast(),
                        sacl_slot.ptr().cast(),
                        sd.ptr(),
                    ),
                    ERROR_SUCCESS
                );
                sd.bytes.fill(0);
                assert_eq!(u32::from_le_bytes(access_count.bytes), 1);
                assert_eq!(u32::from_le_bytes(audit_count.bytes), 1);
                for (slot, name, mode, inheritance) in [
                    (&mut owner_slot, "Everyone", 0, 0),
                    (&mut group_slot, "NT AUTHORITY\\SYSTEM", 0, 0),
                    (&mut dacl_slot, "Everyone", 3, 2),
                    (&mut sacl_slot, "NT AUTHORITY\\SYSTEM", 5, 1),
                ] {
                    let base = slot.ptr().cast::<*mut u8>().read_unaligned();
                    let prefix = if mode == 0 { 32 } else { 48 };
                    let size = memory::LocalSize(base.cast());
                    assert!(size >= prefix + (name.len() + 1) * if wide { 2 } else { 1 });
                    if mode != 0 {
                        assert_eq!(base.cast::<u32>().read_unaligned(), 0x11);
                        assert_eq!(base.add(4).cast::<u32>().read_unaligned(), mode);
                        assert_eq!(base.add(8).cast::<u32>().read_unaligned(), inheritance);
                    }
                    let trustee = base.add(prefix - 32);
                    assert_eq!(GetTrusteeFormA(trustee), 1);
                    let value = GetTrusteeNameA(trustee);
                    assert!(value >= base.add(prefix) && value < base.add(size));
                    if wide {
                        assert_eq!(crate::strings::from_wide(value.cast()), name);
                    } else {
                        assert_eq!(crate::strings::from_ansi(value), name);
                    }
                    assert!(memory::LocalFree(base.cast()).is_null());
                    slot.check();
                }
                sd.check();
                access_count.check();
                audit_count.check();
            }
        }
    }

    #[test]
    fn lookup_requires_relative_input_and_paired_optional_lists() {
        unsafe {
            let mut sd = Odd::<44>::new();
            sd.bytes.fill(0);
            sd.bytes[0] = 1;
            let mut owner = null_mut();
            let mut group = null_mut();
            let mut list = sd.ptr();
            let mut count = 31;
            assert_eq!(
                LookupSecurityDescriptorPartsW(
                    &mut owner,
                    &mut group,
                    &mut count,
                    &mut list,
                    null_mut(),
                    null_mut(),
                    sd.ptr(),
                ),
                ERROR_INVALID_SECURITY_DESCR
            );
            sd.bytes[3] = 0x80;
            sd.bytes[4] = 20;
            sd.bytes[8] = 32;
            sd.bytes[20..32].copy_from_slice(&EVERYONE);
            sd.bytes[32..44].copy_from_slice(&SYSTEM);
            sd.bytes[43] = 0xff; // valid SID with no local mapping
            assert_eq!(
                LookupSecurityDescriptorPartsA(
                    &mut owner,
                    &mut group,
                    &mut count,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    sd.ptr(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                LookupSecurityDescriptorPartsW(
                    &mut owner,
                    &mut group,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut list,
                    sd.ptr(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                LookupSecurityDescriptorPartsA(
                    &mut owner,
                    &mut group,
                    &mut count,
                    &mut list,
                    null_mut(),
                    null_mut(),
                    sd.ptr(),
                ),
                ERROR_NONE_MAPPED
            );
            assert_eq!(
                (owner, group, count, list),
                (null_mut(), null_mut(), 31, sd.ptr())
            );
            // An omitted component needs no translation. The DACL is absent.
            assert_eq!(
                LookupSecurityDescriptorPartsA(
                    &mut owner,
                    null_mut(),
                    &mut count,
                    &mut list,
                    null_mut(),
                    null_mut(),
                    sd.ptr(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!((count, list), (0, null_mut()));
            assert_eq!(
                crate::strings::from_ansi(GetTrusteeNameA(owner)),
                "Everyone"
            );
            assert!(memory::LocalFree(owner.cast()).is_null());
            sd.check();
        }
    }
}
