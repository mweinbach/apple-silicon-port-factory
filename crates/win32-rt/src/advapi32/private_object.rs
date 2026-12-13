//! Private, caller-owned security descriptors. These functions only transform
//! buffers. They never apply security settings to an OS object or change a token.
//!
//! ABI references: Wine 12.0-rc2 dlls/kernelbase/security.c (Copyright 1999,
//! 2000 Juergen Schmied, 2003 CodeWeavers Inc., Ulrich Czekalla, 2006 Robert
//! Reif), dlls/ntdll/sec.c (Copyright 1996–1998 Marcus Meissner, 2003
//! CodeWeavers Inc., Ulrich Czekalla), include/{winbase,winnt}.h.
//! For inheritance, use the CreatePrivateObjectSecurityEx contract, ACE
//! Inheritance Rules and MS-DTYP §2.5.3.4 rather than the Wine placeholder ACL.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    descriptor, err, pack_relative_parts, parse_acl_bytes, serialize_acl, sid,
    token_default_groups, token_default_privileges, token_user_sid, trustee, ParsedAce, TokenObj,
    ACL_REVISION, ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR, ERROR_PRIVILEGE_NOT_HELD,
    SE_DACL_DEFAULTED, SE_DACL_PRESENT, SE_GROUP_DEFAULTED, SE_OWNER_DEFAULTED,
    SE_PRIVILEGE_ENABLED, SE_SACL_DEFAULTED, SE_SACL_PRESENT, TOKEN_IMPERSONATION,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::{ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED};
use crate::types::{BOOL, FALSE, HANDLE, TRUE};
use crate::{crash, heap};
use std::ptr::{self, null, null_mut};

const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_INVALID_OWNER: u32 = 1307;
const ERROR_INVALID_PRIMARY_GROUP: u32 = 1308;
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;

const SEF_DACL_AUTO_INHERIT: u32 = 1;
const SEF_SACL_AUTO_INHERIT: u32 = 2;
const SEF_DEFAULT_DESCRIPTOR_FOR_OBJECT: u32 = 4;
const SEF_AVOID_PRIVILEGE_CHECK: u32 = 8;
const SEF_AVOID_OWNER_CHECK: u32 = 16;
const SEF_DEFAULT_OWNER_FROM_PARENT: u32 = 32;
const SEF_DEFAULT_GROUP_FROM_PARENT: u32 = 64;
const SEF_AVOID_OWNER_RESTRICTION: u32 = 0x1000;
const SKIP_CHECKS: u32 = SEF_AVOID_OWNER_CHECK | SEF_AVOID_PRIVILEGE_CHECK;
const KNOWN_FLAGS: u32 = SKIP_CHECKS
    | SEF_DACL_AUTO_INHERIT
    | SEF_SACL_AUTO_INHERIT
    | SEF_DEFAULT_DESCRIPTOR_FOR_OBJECT
    | SEF_DEFAULT_GROUP_FROM_PARENT
    | SEF_DEFAULT_OWNER_FROM_PARENT
    | SEF_AVOID_OWNER_RESTRICTION;

const OBJECT_INHERIT: u8 = 1;
const CONTAINER_INHERIT: u8 = 2;
const NO_PROPAGATE: u8 = 4;
const INHERIT_ONLY: u8 = 8;
const INHERITED: u8 = 16;
const INHERITANCE: u8 = OBJECT_INHERIT | CONTAINER_INHERIT | NO_PROPAGATE | INHERIT_ONLY;
const GENERIC_RIGHTS: u32 = 0xf000_0000;
const CREATOR_OWNER: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
const CREATOR_GROUP: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 1, 0, 0, 0];

const OWNER: usize = 0;
const GROUP: usize = 1;

#[derive(Clone, Copy)]
struct AclKind {
    field: usize,
    present: u16,
    defaulted: u16,
    auto: u32,
    inherited: u16,
    protected: u16,
}

const DACL: AclKind = AclKind {
    field: 3,
    present: SE_DACL_PRESENT,
    defaulted: SE_DACL_DEFAULTED,
    auto: SEF_DACL_AUTO_INHERIT,
    inherited: 0x400,
    protected: 0x1000,
};

const SACL: AclKind = AclKind {
    field: 2,
    present: SE_SACL_PRESENT,
    defaulted: SE_SACL_DEFAULTED,
    auto: SEF_SACL_AUTO_INHERIT,
    inherited: 0x800,
    protected: 0x2000,
};

type Guid = [u8; 16];

fn read<const N: usize>(ptr: *const u8) -> Result<[u8; N], u32> {
    let mut bytes = [0u8; N];
    if ptr.is_null()
        || inaccessible(ptr as usize, N, false).is_some()
        || !crash::safe_read(ptr as u64, &mut bytes)
    {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        Ok(bytes)
    }
}

#[derive(Clone, Copy)]
pub(super) struct GenericMap([u32; 4]);

impl GenericMap {
    pub(super) fn read(ptr: *const u8) -> Result<Self, u32> {
        let bytes = read::<16>(ptr)?;
        Ok(Self(std::array::from_fn(|i| {
            u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
        })))
    }

    pub(super) fn map(self, mask: u32) -> u32 {
        let mut value = mask;
        for (i, rights) in self.0.into_iter().enumerate() {
            if mask & (0x8000_0000 >> i) != 0 {
                value |= rights;
            }
        }
        value & !GENERIC_RIGHTS
    }
}

#[derive(Default)]
struct Descriptor {
    control: u16,
    parts: [Vec<u8>; 4],
}

impl Descriptor {
    fn read(ptr: *const u8) -> Result<Self, u32> {
        let (control, parts) = descriptor::read_parts(ptr).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
        // Resource-manager control is not part of the supported four-component
        // transformation. Reject it instead of dropping its extra byte.
        if control & 0x4000 != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        Ok(Self { control, parts })
    }

    fn optional(ptr: *const u8) -> Result<Self, u32> {
        if ptr.is_null() {
            Ok(Self::default())
        } else {
            Self::read(ptr)
        }
    }

    fn entries(&self, kind: AclKind) -> Result<(u8, Vec<ParsedAce>), u32> {
        let data = &self.parts[kind.field];
        if data.is_empty() {
            return Ok((ACL_REVISION, Vec::new()));
        }
        // parse_acl_bytes is only given a bounded, validated snapshot.
        unsafe { parse_acl_bytes(data.as_ptr()) }
    }

    fn bytes(&self) -> Vec<u8> {
        pack_relative_parts(
            self.control,
            &self.parts,
            &[OWNER, GROUP, SACL.field, DACL.field],
        )
    }

    fn select_owner_group(
        &mut self,
        parent: &Self,
        flags: u32,
        defaults: Option<&super::token_state::State>,
    ) -> Result<(), u32> {
        for (field, from_parent, defaulted, error) in [
            (
                OWNER,
                SEF_DEFAULT_OWNER_FROM_PARENT,
                SE_OWNER_DEFAULTED,
                ERROR_INVALID_OWNER,
            ),
            (
                GROUP,
                SEF_DEFAULT_GROUP_FROM_PARENT,
                SE_GROUP_DEFAULTED,
                ERROR_INVALID_PRIMARY_GROUP,
            ),
        ] {
            if self.parts[field].is_empty() {
                self.parts[field] = if flags & from_parent != 0 {
                    parent.parts[field].clone()
                } else if let Some(state) = defaults {
                    if field == OWNER {
                        state.owner.clone()
                    } else {
                        state.primary_group.clone()
                    }
                } else {
                    Vec::new()
                };
                self.control |= defaulted;
            }
            if self.parts[field].is_empty() {
                return Err(error);
            }
        }
        Ok(())
    }

    fn validate_owner(&self, flags: u32) -> Result<(), u32> {
        let owner = &self.parts[OWNER];
        if owner.is_empty() {
            return Err(ERROR_INVALID_OWNER);
        }
        if flags & SEF_AVOID_OWNER_CHECK != 0 || *owner == token_user_sid() {
            return Ok(());
        }
        const SE_GROUP_OWNER: u32 = 8;
        const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;
        if token_default_groups().iter().any(|(sid, attrs)| {
            owner == sid && attrs & (SE_GROUP_OWNER | SE_GROUP_USE_FOR_DENY_ONLY) == SE_GROUP_OWNER
        }) {
            Ok(())
        } else {
            Err(ERROR_INVALID_OWNER)
        }
    }

    fn check_sacl(&self, flags: u32) -> Result<(), u32> {
        if self.control & SE_SACL_PRESENT != 0
            && flags & SEF_AVOID_PRIVILEGE_CHECK == 0
            && !token_default_privileges()
                .iter()
                .any(|(luid, attrs)| *luid == 8 && attrs & SE_PRIVILEGE_ENABLED != 0)
        {
            return Err(ERROR_PRIVILEGE_NOT_HELD);
        }
        Ok(())
    }
}

fn validate_token(token: HANDLE, flags: u32) -> Result<(), u32> {
    if flags & !KNOWN_FLAGS != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if token.is_null() {
        return if flags & SKIP_CHECKS == SKIP_CHECKS {
            Ok(())
        } else {
            Err(ERROR_NO_TOKEN)
        };
    }
    let tok = TokenObj::resolve(token, 8)?;
    if tok.token_type == TOKEN_IMPERSONATION && tok.imp_level == 0 {
        return Err(ERROR_BAD_IMPERSONATION_LEVEL);
    }
    Ok(())
}

pub(crate) enum Types {
    One(*const u8),
    Many(*const *const u8, u32),
}

impl Types {
    fn read(self) -> Result<Vec<Guid>, u32> {
        match self {
            Self::One(ptr) if ptr.is_null() => Ok(Vec::new()),
            Self::One(ptr) => Ok(vec![read(ptr)?]),
            Self::Many(_, 0) => Ok(Vec::new()),
            Self::Many(list, count) => {
                let n = count as usize;
                if list.is_null() || inaccessible(list as usize, n * 8, false).is_some() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let mut types = Vec::new();
                for i in 0..n {
                    let addr = usize::from_le_bytes(read(list.wrapping_add(i).cast())?);
                    types.push(read(addr as *const u8)?);
                }
                Ok(types)
            }
        }
    }
}

struct Fields<'a> {
    sid: &'a [u8],
    mask: u32,
    applies_to: Option<Guid>,
}

fn fields(ace: &ParsedAce) -> Result<Fields<'_>, u32> {
    match ace.ace_type {
        0..=2 => Ok(Fields {
            sid: &ace.sid,
            mask: ace.mask,
            applies_to: None,
        }),
        5..=7 => {
            let spec = trustee::object_ace(ace)?;
            Ok(Fields {
                sid: spec.sid,
                mask: spec.mask,
                applies_to: (spec.flags & 2 != 0).then_some(spec.inherited),
            })
        }
        // Callback conditions, resource attributes and labels require separate
        // inheritance rules. Never silently strip them from a private object.
        _ => Err(ERROR_NOT_SUPPORTED),
    }
}

// Preserve the optional GUID fields in compact object ACEs when substituting
// their trailing SID. A different SID length changes the serialized ACE size.
fn replace(ace: &ParsedAce, old: &Fields<'_>, flags: u8, mask: u32, identity: &[u8]) -> ParsedAce {
    let mut copy = ace.clone();
    copy.ace_flags = flags;
    copy.mask = mask;
    copy.sid = identity.to_vec();
    if let Some(raw) = copy.raw_body.as_mut() {
        let sid_offset =
            old.sid.as_ptr() as usize - ace.raw_body.as_ref().unwrap().as_ptr() as usize;
        raw[..4].copy_from_slice(&mask.to_le_bytes());
        raw.truncate(sid_offset);
        raw.extend_from_slice(identity);
    }
    copy
}

struct Inheritance<'a> {
    container: bool,
    types: &'a [Guid],
    map: GenericMap,
    owner: &'a [u8],
    group: &'a [u8],
}

impl Inheritance<'_> {
    fn effective(&self, ace: &ParsedAce, old: &Fields<'_>, flags: u8) -> Result<ParsedAce, u32> {
        let identity = if old.sid == CREATOR_OWNER {
            self.owner
        } else if old.sid == CREATOR_GROUP {
            self.group
        } else {
            old.sid
        };
        if identity.is_empty() {
            return Err(if old.sid == CREATOR_OWNER {
                ERROR_INVALID_OWNER
            } else {
                ERROR_INVALID_PRIMARY_GROUP
            });
        }
        Ok(replace(ace, old, flags, self.map.map(old.mask), identity))
    }

    fn parent_aces(
        &self,
        parent: &Descriptor,
        kind: AclKind,
    ) -> Result<(u8, Vec<ParsedAce>, bool), u32> {
        let (revision, list) = parent.entries(kind)?;
        let mut result = Vec::new();
        let mut specific = false;
        for ace in list {
            let bits = ace.ace_flags;
            let propagate = self.container
                && bits & NO_PROPAGATE == 0
                && bits & (OBJECT_INHERIT | CONTAINER_INHERIT) != 0;
            let effective =
                bits & if self.container {
                    CONTAINER_INHERIT
                } else {
                    OBJECT_INHERIT
                } != 0;
            if !propagate && !effective {
                continue;
            }
            let old = fields(&ace)?;
            if let Some(guid) = old.applies_to {
                if !self.types.contains(&guid) {
                    continue;
                }
                specific = true;
            }
            let mut inherited = (bits & !INHERITANCE) | INHERITED;
            let mappable = old.mask & GENERIC_RIGHTS != 0
                || old.sid == CREATOR_OWNER
                || old.sid == CREATOR_GROUP;
            if effective {
                if propagate && !mappable {
                    inherited |= bits & (OBJECT_INHERIT | CONTAINER_INHERIT);
                }
                result.push(self.effective(&ace, &old, inherited)?);
            }
            if propagate && (!effective || mappable) {
                let mut next = ace;
                next.ace_flags |= INHERIT_ONLY | INHERITED;
                result.push(next);
            }
        }
        Ok((revision, result, specific))
    }

    fn explicit_aces(&self, list: Vec<ParsedAce>, recompute: bool) -> Result<Vec<ParsedAce>, u32> {
        let mut result = Vec::new();
        for ace in list {
            let bits = ace.ace_flags;
            if recompute && bits & INHERITED != 0 {
                continue;
            }
            let old = fields(&ace)?;
            let flags = if recompute { bits & !INHERITED } else { bits };
            if bits & INHERIT_ONLY != 0 {
                if self.container {
                    result.push(ace);
                }
                continue;
            }
            let split = self.container
                && bits & (OBJECT_INHERIT | CONTAINER_INHERIT) != 0
                && bits & NO_PROPAGATE == 0
                && (old.mask & GENERIC_RIGHTS != 0
                    || old.sid == CREATOR_OWNER
                    || old.sid == CREATOR_GROUP);
            let effective_flags = if split || !self.container {
                flags & !INHERITANCE
            } else {
                flags
            };
            result.push(self.effective(&ace, &old, effective_flags)?);
            if split {
                let mut inherit = ace;
                inherit.ace_flags |= INHERIT_ONLY;
                result.push(inherit);
            }
        }
        Ok(result)
    }
}

fn acl_for_new(
    kind: AclKind,
    parent: &Descriptor,
    creator: &Descriptor,
    inheritance: &Inheritance<'_>,
    flags: u32,
    defaults: Option<&super::token_state::State>,
) -> Result<(u16, Vec<u8>), u32> {
    let auto = flags & kind.auto != 0;
    let explicit = creator.control & kind.present != 0;
    let mut control = creator.control & (kind.protected | kind.defaulted | kind.present);
    if auto {
        control |= kind.inherited;
    }
    let recompute = auto && control & kind.protected == 0;
    if kind.field == DACL.field && explicit && flags & SEF_AVOID_OWNER_RESTRICTION == 0 {
        let owner_rights = sid::fixed_sid(71).unwrap();
        for ace in parent.entries(DACL)?.1 {
            if fields(&ace)?.sid == owner_rights {
                // An owner-rights ACE can restrict the resource manager's
                // creator-DACL override. This runtime has no enforcement path.
                return Err(ERROR_NOT_SUPPORTED);
            }
        }
    }
    let (revision, mut inherited, specific) = if recompute {
        inheritance.parent_aces(parent, kind)?
    } else {
        (ACL_REVISION, Vec::new(), false)
    };
    let (creator_rev, list) = creator.entries(kind)?;
    let use_explicit = explicit && !(specific && flags & SEF_DEFAULT_DESCRIPTOR_FOR_OBJECT != 0);
    let mut result = if use_explicit {
        inheritance.explicit_aces(list, recompute)?
    } else {
        Vec::new()
    };
    result.append(&mut inherited);
    if !result.is_empty() || use_explicit && !creator.parts[kind.field].is_empty() {
        return Ok((
            control | kind.present,
            serialize_acl(revision.max(creator_rev), &result)?,
        ));
    }
    if !explicit && kind.field == DACL.field {
        if let Some(state) = defaults {
            return Ok((control | kind.present | kind.defaulted, state.dacl.clone()));
        }
    }
    // Empty storage plus the PRESENT bit is a NULL ACL. The empty ACL
    // above instead has an eight-byte header and no entries.
    Ok((control, Vec::new()))
}

struct Creation {
    parent: *const u8,
    creator: *const u8,
    types: Types,
    container: BOOL,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
}

impl Creation {
    fn build(self) -> Result<Descriptor, u32> {
        validate_token(self.token, self.flags)?;
        let defaults = (!self.token.is_null())
            .then(|| TokenObj::resolve(self.token, 8))
            .transpose()?
            .map(|t| t.snapshot());
        let map = GenericMap::read(self.mapping)?;
        let types = self.types.read()?;
        let parent = Descriptor::optional(self.parent)?;
        let mut creator = Descriptor::optional(self.creator)?;
        creator.select_owner_group(&parent, self.flags, defaults.as_ref())?;
        creator.validate_owner(self.flags)?;
        creator.check_sacl(self.flags)?;
        let mut result = Descriptor {
            control: creator.control & (SE_OWNER_DEFAULTED | SE_GROUP_DEFAULTED),
            ..Default::default()
        };
        let inheritance = Inheritance {
            container: self.container != FALSE,
            types: &types,
            map,
            owner: &creator.parts[OWNER],
            group: &creator.parts[GROUP],
        };
        for kind in [DACL, SACL] {
            let (control, bytes) = acl_for_new(
                kind,
                &parent,
                &creator,
                &inheritance,
                self.flags,
                defaults.as_ref(),
            )?;
            result.control |= control;
            result.parts[kind.field] = bytes;
        }
        result.parts[OWNER] = std::mem::take(&mut creator.parts[OWNER]);
        result.parts[GROUP] = std::mem::take(&mut creator.parts[GROUP]);
        Ok(result)
    }
}

fn win32(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(code) => err(code, FALSE),
    }
}

fn check_slot(out: *mut *mut u8) -> Result<(), u32> {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}

unsafe fn allocate(descriptor: Descriptor) -> Result<*mut u8, u32> {
    let bytes = descriptor.bytes();
    let ptr = heap::alloc(bytes.len(), false).cast::<u8>();
    if ptr.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    Ok(ptr)
}

unsafe fn publish(out: *mut *mut u8, descriptor: Result<Descriptor, u32>) -> Result<(), u32> {
    check_slot(out)?;
    let ptr = allocate(descriptor?)?;
    out.write_unaligned(ptr);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn create(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    types: Types,
    container: BOOL,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
) -> Result<(), u32> {
    let input = Creation {
        parent,
        creator,
        types,
        container,
        flags,
        token,
        mapping,
    };
    publish(out, input.build())
}

pub unsafe extern "win64" fn CreatePrivateObjectSecurity(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    container: BOOL,
    token: HANDLE,
    mapping: *const u8,
) -> BOOL {
    CreatePrivateObjectSecurityEx(parent, creator, out, null(), container, 0, token, mapping)
}

pub unsafe extern "win64" fn CreatePrivateObjectSecurityEx(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    object_type: *const u8,
    container: BOOL,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
) -> BOOL {
    win32(create(
        parent,
        creator,
        out,
        Types::One(object_type),
        container,
        flags,
        token,
        mapping,
    ))
}

pub unsafe extern "win64" fn CreatePrivateObjectSecurityWithMultipleInheritance(
    parent: *const u8,
    creator: *const u8,
    out: *mut *mut u8,
    types: *const *const u8,
    count: u32,
    container: BOOL,
    flags: u32,
    token: HANDLE,
    mapping: *const u8,
) -> BOOL {
    win32(create(
        parent,
        creator,
        out,
        Types::Many(types, count),
        container,
        flags,
        token,
        mapping,
    ))
}

unsafe fn current_descriptor(slot: *mut *mut u8) -> Result<*mut u8, u32> {
    check_slot(slot)?;
    let ptr = slot.read_unaligned();
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let size = heap::size_in(heap::process_heap(), 0, ptr.cast()).ok_or(ERROR_INVALID_PARAMETER)?;
    let start = ptr as usize;
    let addr = slot as usize;
    if addr < start.saturating_add(size) && start < addr + 8 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if descriptor::valid_relative(ptr, size.min(u32::MAX as usize) as u32, 0) == 0 {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    Ok(ptr)
}

pub(crate) unsafe fn destroy(slot: *mut *mut u8, clear: bool) -> Result<(), u32> {
    let ptr = current_descriptor(slot)?;
    if !heap::free_in(heap::process_heap(), 0, ptr.cast()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if clear {
        slot.write_unaligned(null_mut());
    }
    Ok(())
}

pub unsafe extern "win64" fn DestroyPrivateObjectSecurity(slot: *mut *mut u8) -> BOOL {
    win32(destroy(slot, true))
}

// In ConvertToAutoInheritPrivateObjectSecurity two or more ACEs with
// disjoint masks can stand for one inherited ACE, and vice versa. Compare
// masks collectively for each type, trustee, flags and pair of optional GUIDs.
fn inheritance_key(ace: &ParsedAce) -> Result<(Vec<u8>, u32), u32> {
    let old = fields(ace)?;
    let mut key = vec![ace.ace_type, ace.ace_flags & !INHERITED];
    if let Some(object) = &ace.raw_body {
        key.extend_from_slice(&object[4..]);
    } else {
        key.extend_from_slice(old.sid);
    }
    Ok((key, old.mask))
}

fn convert_acl(
    kind: AclKind,
    current: &Descriptor,
    inherited: Vec<ParsedAce>,
) -> Result<(u16, Vec<u8>), u32> {
    let (rev, mut entries) = current.entries(kind)?;
    let protect = || {
        (
            kind.inherited | kind.protected,
            current.parts[kind.field].clone(),
        )
    };
    let mut expected = std::collections::HashMap::<Vec<u8>, u32>::new();
    for ace in inherited {
        let (key, mask) = inheritance_key(&ace)?;
        *expected.entry(key).or_default() |= mask;
    }
    let mut actual = std::collections::HashMap::<Vec<u8>, u32>::new();
    for ace in &entries {
        let (key, mask) = inheritance_key(ace)?;
        if expected.get(&key).is_some_and(|&want| mask & !want == 0) {
            *actual.entry(key).or_default() |= mask;
        }
    }
    expected.retain(|key, mask| actual.get(key) == Some(mask));
    let mut matched = false;
    let mut inherited_allow = false;
    let mut inherited_deny = false;
    for ace in &mut entries {
        let (key, mask) = inheritance_key(ace)?;
        ace.ace_flags &= !INHERITED;
        let allow = matches!(ace.ace_type, 0 | 5);
        let deny = matches!(ace.ace_type, 1 | 6);
        if let Some(remaining) = expected
            .get_mut(&key)
            .filter(|available| mask & !**available == 0)
        {
            ace.ace_flags |= INHERITED;
            *remaining &= !mask;
            matched = true;
            inherited_allow |= allow;
            inherited_deny |= deny;
        } else if kind.field == DACL.field
            && ((allow && inherited_deny) || (deny && inherited_allow))
        {
            // Stable partitioning would cross an opposing ACE and change
            // the DACL's meaning. Keep the original order and protect it.
            return Ok(protect());
        }
    }
    if kind.field == DACL.field {
        entries.sort_by_key(|ace| ace.ace_flags & INHERITED);
    }
    let control = kind.inherited | if matched { 0 } else { kind.protected };
    let data = if current.parts[kind.field].is_empty() {
        Vec::new()
    } else {
        serialize_acl(rev, &entries)?
    };
    Ok((control, data))
}

fn convert(
    parent: *const u8,
    current: *const u8,
    object_type: *const u8,
    container: u8,
    mapping: *const u8,
) -> Result<Descriptor, u32> {
    let parent = Descriptor::optional(parent)?;
    let mut current = Descriptor::read(current)?;
    let types = Types::One(object_type).read()?;
    let map = GenericMap::read(mapping)?;
    for kind in [DACL, SACL] {
        let inheritance = Inheritance {
            container: container != 0,
            types: &types,
            map,
            owner: &current.parts[OWNER],
            group: &current.parts[GROUP],
        };
        let (_, inherited, _) = inheritance.parent_aces(&parent, kind)?;
        let (control, bytes) = convert_acl(kind, &current, inherited)?;
        current.parts[kind.field] = bytes;
        current.control &= !(kind.protected | (kind.inherited >> 2)); // clear AUTO_INHERIT_REQ
        current.control |= control;
    }
    Ok(current)
}

pub(crate) unsafe fn convert_private(
    parent: *const u8,
    current: *const u8,
    out: *mut *mut u8,
    object_type: *const u8,
    container: u8,
    mapping: *const u8,
) -> Result<(), u32> {
    publish(
        out,
        convert(parent, current, object_type, container, mapping),
    )
}

// The Windows SDK specifies a byte BOOLEAN here. The three creation
// APIs instead accept a DWORD-sized BOOL.
pub unsafe extern "win64" fn ConvertToAutoInheritPrivateObjectSecurity(
    parent: *const u8,
    current: *const u8,
    out: *mut *mut u8,
    object_type: *const u8,
    container: u8,
    mapping: *const u8,
) -> BOOL {
    win32(convert_private(
        parent,
        current,
        out,
        object_type,
        container,
        mapping,
    ))
}

fn updated_acl(
    kind: AclKind,
    current: &Descriptor,
    modification: &Descriptor,
    map: GenericMap,
    flags: u32,
) -> Result<(u16, Vec<u8>), u32> {
    let mut control = modification.control & (kind.present | kind.defaulted | kind.protected);
    let automatic = flags & kind.auto != 0;
    let preserve_inherited =
        automatic && (current.control | modification.control) & kind.protected == 0;
    let (mut rev, mut changes) = modification.entries(kind)?;
    if automatic {
        control |= kind.inherited;
        if modification.control & kind.protected != 0 {
            // Protected replacement makes every supplied entry explicit.
            for ace in &mut changes {
                ace.ace_flags &= !INHERITED;
            }
        }
    }
    let inheritance = Inheritance {
        container: true,
        types: &[],
        map,
        owner: &current.parts[OWNER],
        group: &current.parts[GROUP],
    };
    let mut output = inheritance.explicit_aces(changes, preserve_inherited)?;
    if preserve_inherited {
        let (old_rev, entries) = current.entries(kind)?;
        for ace in entries {
            if ace.ace_flags & INHERITED != 0 {
                rev = rev.max(old_rev);
                output.push(ace);
            }
        }
    }
    if output.is_empty() && modification.parts[kind.field].is_empty() {
        Ok((control, Vec::new()))
    } else {
        Ok((control | kind.present, serialize_acl(rev, &output)?))
    }
}

pub(crate) unsafe fn modify(
    info: u32,
    modification: *const u8,
    slot: *mut *mut u8,
    flags: u32,
    mapping: *const u8,
    token: HANDLE,
) -> Result<(), u32> {
    if info == 0
        || info & !15 != 0
        || flags & (!KNOWN_FLAGS | SEF_DEFAULT_DESCRIPTOR_FOR_OBJECT) != 0
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let original = current_descriptor(slot)?;
    let mut current = Descriptor::read(original)?;
    let mut changes = Descriptor::read(modification)?;
    let map = GenericMap::read(mapping)?;
    if !token.is_null() || info & (1 | 8) != 0 {
        validate_token(token, flags)?;
    }
    if info & 1 != 0 {
        if changes.parts[OWNER].is_empty() && flags & SEF_DEFAULT_OWNER_FROM_PARENT != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        changes.validate_owner(flags)?;
        current.parts[OWNER] = std::mem::take(&mut changes.parts[OWNER]);
        current.control =
            (current.control & !SE_OWNER_DEFAULTED) | (changes.control & SE_OWNER_DEFAULTED);
    }
    if info & 2 != 0 {
        if changes.parts[GROUP].is_empty() {
            return Err(ERROR_INVALID_PRIMARY_GROUP);
        }
        current.parts[GROUP] = std::mem::take(&mut changes.parts[GROUP]);
        current.control =
            (current.control & !SE_GROUP_DEFAULTED) | (changes.control & SE_GROUP_DEFAULTED);
    }
    if info & 8 != 0 {
        changes.check_sacl(flags)?;
    }
    for (bit, kind) in [(4, DACL), (8, SACL)] {
        if info & bit != 0 {
            let (control, bytes) = updated_acl(kind, &current, &changes, map, flags)?;
            current.control &= !(kind.present
                | kind.defaulted
                | kind.inherited
                | kind.protected
                | (kind.inherited >> 2));
            current.control |= control;
            current.parts[kind.field] = bytes;
        }
    }
    // Read all inputs and allocate the full replacement before freeing the
    // original. The original pointer remains usable on a failing update.
    let next = allocate(current)?;
    if !heap::free_in(heap::process_heap(), 0, original.cast()) {
        heap::free(next.cast());
        return Err(ERROR_INVALID_PARAMETER);
    }
    slot.write_unaligned(next);
    Ok(())
}

pub unsafe extern "win64" fn SetPrivateObjectSecurity(
    info: u32,
    modification: *const u8,
    slot: *mut *mut u8,
    mapping: *const u8,
    token: HANDLE,
) -> BOOL {
    SetPrivateObjectSecurityEx(info, modification, slot, 0, mapping, token)
}

pub unsafe extern "win64" fn SetPrivateObjectSecurityEx(
    info: u32,
    modification: *const u8,
    slot: *mut *mut u8,
    flags: u32,
    mapping: *const u8,
    token: HANDLE,
) -> BOOL {
    win32(modify(info, modification, slot, flags, mapping, token))
}

#[cfg(test)]
mod tests {
    use super::super::sddl::ConvertStringSecurityDescriptorToSecurityDescriptorA;
    use super::*;
    use crate::advapi32::{token_primary_group_sid, TOKEN_DEFAULT_DACL};
    use crate::teb;

    const MAP: [u32; 4] = [1, 2, 4, 7];
    const AUTO: u32 = SKIP_CHECKS | SEF_DACL_AUTO_INHERIT | SEF_SACL_AUTO_INHERIT;
    const PROCESS_TOKEN: HANDLE = (-4isize) as HANDLE;

    fn input(sddl: &str) -> Vec<u8> {
        let mut ptr = null_mut();
        let mut bytes = 0;
        let text = format!("{sddl}\0");
        unsafe {
            assert_eq!(
                ConvertStringSecurityDescriptorToSecurityDescriptorA(
                    text.as_ptr(),
                    1,
                    &mut ptr,
                    &mut bytes
                ),
                TRUE,
                "{sddl}"
            );
            let data = std::slice::from_raw_parts(ptr.cast::<u8>(), bytes as usize).to_vec();
            assert!(heap::free(ptr));
            data
        }
    }

    #[test]
    fn process_defaults_privilege_and_owner_validation() {
        unsafe {
            let mut slot = [0xa5u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut map = [0u8; 17];
            let mapping = map.as_mut_ptr().add(1);
            mapping.cast::<[u32; 4]>().write_unaligned(MAP);
            assert_eq!(
                CreatePrivateObjectSecurity(null(), null(), out, FALSE, PROCESS_TOKEN, mapping),
                TRUE
            );
            let d = Descriptor::read(out.read_unaligned()).unwrap();
            assert_eq!(d.parts[OWNER], token_user_sid());
            assert_eq!(d.parts[GROUP], token_primary_group_sid());
            assert_eq!(d.parts[DACL.field], TOKEN_DEFAULT_DACL);
            assert_eq!(
                d.control & 0x1f,
                SE_DACL_PRESENT | SE_DACL_DEFAULTED | SE_GROUP_DEFAULTED | SE_OWNER_DEFAULTED
            );
            assert_eq!(DestroyPrivateObjectSecurity(out), TRUE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(slot[0], 0xa5);
            assert_eq!(slot[9], 0xa5);
            assert_eq!(DestroyPrivateObjectSecurity(out), FALSE);
            for (sddl, token, error) in [
                ("O:SYG:BA", PROCESS_TOKEN, ERROR_INVALID_OWNER),
                ("S:(AU;SA;GR;;;WD)", PROCESS_TOKEN, ERROR_PRIVILEGE_NOT_HELD),
                ("O:SYG:BA", null_mut(), ERROR_NO_TOKEN),
            ] {
                let creator = input(sddl);
                assert_eq!(
                    CreatePrivateObjectSecurity(
                        null(),
                        creator.as_ptr(),
                        out,
                        FALSE,
                        token,
                        mapping
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), error);
                assert!(out.read_unaligned().is_null());
            }
            let source = input("O:SYG:BAD:NO_ACCESS_CONTROL");
            assert_eq!(
                CreatePrivateObjectSecurityEx(
                    null(),
                    source.as_ptr(),
                    out,
                    null(),
                    FALSE,
                    SKIP_CHECKS,
                    null_mut(),
                    mapping
                ),
                TRUE
            );
            let d = Descriptor::read(out.read_unaligned()).unwrap();
            assert!(d.parts[DACL.field].is_empty());
            assert_ne!(d.control & SE_DACL_PRESENT, 0);
            assert_eq!(DestroyPrivateObjectSecurity(out), TRUE);
        }
    }

    #[test]
    fn parent_ace_inheritance_flags_and_creator_substitution() {
        let owner = token_user_sid();
        let group = token_primary_group_sid();
        for container in [false, true] {
            let inheritance = Inheritance {
                container,
                types: &[],
                map: GenericMap(MAP),
                owner: &owner,
                group: &group,
            };
            for flags in 0..16u8 {
                for (original, expected) in [
                    (CREATOR_OWNER.to_vec(), &owner),
                    (CREATOR_GROUP.to_vec(), &group),
                ] {
                    let mut parent = Descriptor::default();
                    let source = ParsedAce {
                        ace_type: 0,
                        ace_flags: flags,
                        mask: 0xc0000000,
                        sid: original.clone(),
                        raw_body: None,
                    };
                    parent.parts[DACL.field] = serialize_acl(ACL_REVISION, &[source]).unwrap();
                    parent.control = SE_DACL_PRESENT;
                    let (_, entries, _) = inheritance.parent_aces(&parent, DACL).unwrap();
                    let effective = flags & if container { 2 } else { 1 } != 0;
                    let pass_on = container && flags & 4 == 0 && flags & 3 != 0;
                    assert_eq!(entries.len(), effective as usize + pass_on as usize);
                    if effective {
                        assert_eq!(entries[0].ace_flags, INHERITED);
                        assert_eq!(entries[0].mask, 3);
                        assert_eq!(&entries[0].sid, expected);
                    }
                    if pass_on {
                        let inherited = entries.last().unwrap();
                        assert_eq!(inherited.ace_flags, flags | INHERIT_ONLY | INHERITED);
                        assert_eq!(inherited.mask, 0xc0000000);
                        assert_eq!(inherited.sid, original);
                    }
                }
            }
        }
    }

    #[test]
    fn multiple_types_filter_object_aces_and_preserve_audit_flags() {
        let parent = input(
            "O:SYG:BAD:(OA;OICI;GR;;12345678-9abc-def0-1234-56789abcdef0;CG)S:(AU;OISA;GW;;;WD)",
        );
        let creator = input("D:(D;;0x8;;;BU)");
        let protected = input("D:P(D;;0x8;;;BU)");
        let expected = [
            0x78u8, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc,
            0xde, 0xf0,
        ];
        let other = [0xceu8; 16];
        let types = [other.as_ptr(), expected.as_ptr()];
        let flags = AUTO | SEF_DEFAULT_OWNER_FROM_PARENT | SEF_DEFAULT_GROUP_FROM_PARENT;
        for (descriptor, count, extra, expected_entries) in [
            (&creator, 1, 0, vec![1]),
            (&creator, 2, 0, vec![1, 5]),
            (&creator, 2, SEF_DEFAULT_DESCRIPTOR_FOR_OBJECT, vec![5]),
            (&protected, 2, 0, vec![1]),
        ] {
            unsafe {
                let mut d = null_mut();
                assert_eq!(
                    CreatePrivateObjectSecurityWithMultipleInheritance(
                        parent.as_ptr(),
                        descriptor.as_ptr(),
                        &mut d,
                        types.as_ptr(),
                        count,
                        FALSE,
                        flags | extra,
                        null_mut(),
                        MAP.as_ptr().cast()
                    ),
                    TRUE
                );
                let data = Descriptor::read(d).unwrap();
                assert_eq!(data.parts[OWNER], sid::fixed_sid(22).unwrap());
                assert_eq!(data.parts[GROUP], sid::fixed_sid(26).unwrap());
                assert_eq!(data.control & 0xc00, 0xc00);
                let aces = data.entries(DACL).unwrap().1;
                assert_eq!(
                    aces.iter().map(|a| a.ace_type).collect::<Vec<_>>(),
                    expected_entries
                );
                if let Some(ace) = aces.iter().find(|a| a.ace_type == 5) {
                    let spec = trustee::object_ace(ace).unwrap();
                    assert_eq!(spec.inherited, expected);
                    assert_eq!(spec.sid, data.parts[GROUP]);
                    assert_eq!(spec.mask, 1);
                    assert_eq!(ace.ace_flags, INHERITED);
                }
                let audit = data.entries(SACL).unwrap().1;
                assert_eq!(audit.len(), 1);
                assert_eq!(audit[0].mask, 2);
                assert_eq!(audit[0].ace_flags, INHERITED | 0x40);
                assert_eq!(DestroyPrivateObjectSecurity(&mut d), TRUE);
            }
        }
    }

    #[test]
    fn conversion_combines_equivalent_masks_and_avoids_reordering_denials() {
        let parent = input("D:(A;OI;0x3;;;WD)");
        for (original, protected) in [
            ("O:SYG:BAD:(A;;0x1;;;WD)(A;;0x4;;;BU)(A;;0x2;;;WD)", false),
            ("O:SYG:BAD:(A;;0x3;;;WD)(D;;0x1;;;WD)", true),
            ("O:SYG:BAD:(D;;0x1;;;BU)", true),
        ] {
            unsafe {
                let current = input(original);
                let mut out = null_mut();
                assert_eq!(
                    ConvertToAutoInheritPrivateObjectSecurity(
                        parent.as_ptr(),
                        current.as_ptr(),
                        &mut out,
                        null(),
                        0,
                        MAP.as_ptr().cast()
                    ),
                    TRUE
                );
                let d = Descriptor::read(out).unwrap();
                assert_eq!(d.control & DACL.protected != 0, protected);
                assert_eq!(d.control & 0xc00, 0xc00);
                if protected {
                    assert_eq!(
                        d.parts[DACL.field],
                        Descriptor::read(current.as_ptr()).unwrap().parts[DACL.field]
                    );
                } else {
                    let list = d.entries(DACL).unwrap().1;
                    assert_eq!(
                        list.iter()
                            .map(|a| (a.ace_flags, a.mask))
                            .collect::<Vec<_>>(),
                        vec![(0, 4), (INHERITED, 1), (INHERITED, 2)]
                    );
                }
                assert_eq!(DestroyPrivateObjectSecurity(&mut out), TRUE);
            }
        }
    }

    #[test]
    fn update_preserves_inherited_entries_and_original_on_failure() {
        let parent = input("D:(A;OI;0x1;;;WD)");
        let creator = input("O:SYG:BAD:(D;;0x10;;;BU)");
        let change = input("D:(A;;GW;;;BU)(D;ID;0x20;;;WD)");
        let protected = input("D:P(A;ID;0x4;;;BU)");
        let bad_owner = input("O:BA");
        unsafe {
            let mut ptr = null_mut();
            let map = MAP.as_ptr().cast();
            assert_eq!(
                CreatePrivateObjectSecurityEx(
                    parent.as_ptr(),
                    creator.as_ptr(),
                    &mut ptr,
                    null(),
                    FALSE,
                    AUTO,
                    null_mut(),
                    map
                ),
                TRUE
            );
            let first = ptr;
            assert_eq!(
                SetPrivateObjectSecurity(1, bad_owner.as_ptr(), &mut ptr, map, PROCESS_TOKEN),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_OWNER);
            assert_eq!(ptr, first);
            assert_eq!(
                SetPrivateObjectSecurityEx(4, change.as_ptr(), &mut ptr, AUTO, map, null_mut()),
                TRUE
            );
            let changed = Descriptor::read(ptr).unwrap();
            let list = changed.entries(DACL).unwrap().1;
            assert_eq!(list.len(), 2);
            assert_eq!((list[0].mask, list[0].ace_flags), (2, 0));
            assert_eq!((list[1].mask, list[1].ace_flags), (1, INHERITED));
            assert_eq!(
                SetPrivateObjectSecurityEx(4, protected.as_ptr(), &mut ptr, AUTO, map, null_mut()),
                TRUE
            );
            let changed = Descriptor::read(ptr).unwrap();
            assert_ne!(changed.control & DACL.protected, 0);
            let list = changed.entries(DACL).unwrap().1;
            assert_eq!(list.len(), 1);
            assert_eq!((list[0].mask, list[0].ace_flags), (4, 0));
            assert_eq!(
                SetPrivateObjectSecurity(4, change.as_ptr(), &mut ptr, map, null_mut()),
                TRUE
            );
            assert_eq!(
                Descriptor::read(ptr)
                    .unwrap()
                    .entries(DACL)
                    .unwrap()
                    .1
                    .len(),
                2
            );
            assert_eq!(DestroyPrivateObjectSecurity(&mut ptr), TRUE);
        }
    }

    #[test]
    fn exported_signatures_match_win64() {
        macro_rules! binding {
            ($name:ident($($arg:ty),* $(,)?)) => {{
                let f:unsafe extern "win64" fn($($arg),*) -> BOOL = $name;
                assert_eq!(crate::lookup("advapi32.dll",stringify!($name)),Some(f as *const ()));
            }};
        }
        binding!(
            CreatePrivateObjectSecurity(
                *const u8,
                *const u8,
                *mut *mut u8,
                BOOL,
                HANDLE,
                *const u8,
            )
        );
        binding!(
            CreatePrivateObjectSecurityEx(
                *const u8,
                *const u8,
                *mut *mut u8,
                *const u8,
                BOOL,
                u32,
                HANDLE,
                *const u8,
            )
        );
        binding!(
            CreatePrivateObjectSecurityWithMultipleInheritance(
                *const u8,
                *const u8,
                *mut *mut u8,
                *const *const u8,
                u32,
                BOOL,
                u32,
                HANDLE,
                *const u8,
            )
        );
        binding!(
            ConvertToAutoInheritPrivateObjectSecurity(
                *const u8,
                *const u8,
                *mut *mut u8,
                *const u8,
                u8,
                *const u8,
            )
        );
        binding!(SetPrivateObjectSecurity(u32, *const u8, *mut *mut u8, *const u8, HANDLE));
        binding!(SetPrivateObjectSecurityEx(u32, *const u8, *mut *mut u8, u32, *const u8, HANDLE));
        binding!(DestroyPrivateObjectSecurity(*mut *mut u8));
    }
}
