//! Read-only AccessCheck against the guest token's existing user and groups.
//! No host object, token state or privilege is changed by this evaluator.
//!
//! References: MS-DTYP §2.5.3.2, Microsoft Learn AccessCheckByType,
//! SID Attributes in an Access Token, How AccessCheck Works, Owner Rights,
//! Wine 12.0-rc2 server/token.c (Copyright 1998 Alexandre Julliard, 2003
//! Mike McCormack, 2005 Robert Shearman), dlls/kernelbase/security.c
//! (Copyright 1999-2000 Juergen Schmied, 2003 CodeWeavers Inc., Ulrich
//! Czekalla, 2006 Robert Reif) and dlls/advapi32/tests/security.c.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    descriptor, err, parse_acl_bytes, private_object::GenericMap, token_user_sid, trustee,
    TokenObj, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
    ERROR_INVALID_SECURITY_DESCR, ERROR_INVALID_SID, ERROR_PRIVILEGE_NOT_HELD, SE_GROUP_ENABLED,
    TOKEN_IMPERSONATION,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::ERROR_NOT_SUPPORTED;
use crate::types::{BOOL, FALSE, HANDLE, TRUE};
use crate::{crash, teb};
use std::collections::HashMap;
use std::ops::Range;
use std::ptr::null;

const ERROR_NOACCESS: u32 = 998;
const ERROR_NO_IMPERSONATION_TOKEN: u32 = 1309;
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;
const ERROR_GENERIC_NOT_MAPPED: u32 = 1360;

const SE_GROUP_OWNER: u32 = 8;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 16;
const GENERIC_MASK: u32 = 0xf000_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const OWNER_ACCESS: u32 = 0x0006_0000; // READ_CONTROL | WRITE_DAC
const OWNER_RIGHTS: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0];
const PRINCIPAL_SELF: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 10, 0, 0, 0];
const INHERIT_ONLY_ACE: u8 = 8;
const PRIVILEGE_SET_SIZE: u32 = 20;

fn read<const N: usize>(p: *const u8) -> Result<[u8; N], u32> {
    let mut out = [0; N];
    if p.is_null()
        || inaccessible(p as usize, N, false).is_some()
        || !crash::safe_read(p as u64, &mut out)
    {
        return Err(ERROR_NOACCESS);
    }
    Ok(out)
}

pub(super) fn read_sid(p: *const u8) -> Result<Vec<u8>, u32> {
    let head = read::<8>(p)?;
    if head[0] != 1 || head[1] > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let mut bytes = vec![0; 8 + head[1] as usize * 4];
    if inaccessible(p as usize, bytes.len(), false).is_some()
        || !crash::safe_read(p as u64, &mut bytes)
        || bytes[..8] != head
    {
        return Err(ERROR_INVALID_SID);
    }
    Ok(bytes)
}

fn query_token(handle: HANDLE, effective: bool) -> Result<super::token_state::State, u32> {
    // A null CheckTokenMembership handle selects the effective identity. A
    // primary fallback has the same SIDs as its identification-level duplicate.
    let token = TokenObj::resolve(if effective { -6isize as HANDLE } else { handle }, 8)?;
    if token.token_type != TOKEN_IMPERSONATION {
        if !effective {
            return Err(ERROR_NO_IMPERSONATION_TOKEN);
        }
    } else if token.imp_level == 0 {
        return Err(ERROR_BAD_IMPERSONATION_LEVEL);
    }
    Ok(token.snapshot())
}

struct Subject {
    user: Vec<u8>,
    groups: Vec<(Vec<u8>, u32)>,
}

impl Subject {
    fn from_state(token: &super::token_state::State) -> Self {
        let mut groups = token.groups.clone();
        let mut user = token_user_sid();
        if token.user_attrs & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
            groups.push((std::mem::take(&mut user), SE_GROUP_USE_FOR_DENY_ONLY));
        }
        Self { user, groups }
    }

    fn matches(&self, sid: &[u8], deny: bool) -> bool {
        sid == self.user
            || self.groups.iter().any(|(group, attributes)| {
                sid == group
                    && if attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
                        deny
                    } else {
                        attributes & SE_GROUP_ENABLED != 0
                    }
            })
    }

    fn owns(&self, owner: &[u8]) -> bool {
        self.user == owner
            || self.groups.iter().any(|(sid, attrs)| {
                sid == owner
                    && attrs & (SE_GROUP_OWNER | SE_GROUP_USE_FOR_DENY_ONLY) == SE_GROUP_OWNER
            })
    }
}

pub(super) unsafe fn check_membership(handle: HANDLE, sid: *const u8, member: *mut BOOL) -> BOOL {
    if member.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !trustee::valid_outputs(&[(member as usize, 4)]) {
        return err(ERROR_NOACCESS, FALSE);
    }
    let result = query_token(handle, handle.is_null()).and_then(|state| {
        if sid.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let sid = read_sid(sid)?;
        Ok(Subject::from_state(&state).matches(&sid, false)
            && (state.restricted.is_empty() || state.restricted.iter().any(|(s, _)| *s == sid)))
    });
    member.write_unaligned((result == Ok(true)) as BOOL);
    match result {
        Ok(_) => TRUE,
        Err(code) => err(code, FALSE),
    }
}

// The guest token exposes the same enabled LUIDs as TokenPrivileges.
// NtPrivilegeCheck uses a byte BOOLEAN where PrivilegeCheck returns a BOOL.
// LUID_AND_ATTRIBUTES has a DWORD-aligned, 12-byte stride on Win64.
pub(crate) unsafe fn privilege_check(
    token: HANDLE,
    required: *mut u8,
    result: *mut u8,
    win32: bool,
) -> Result<(), u32> {
    let token = TokenObj::resolve(token, 8)?;
    if token.token_type == TOKEN_IMPERSONATION && token.imp_level == 0 {
        return Err(ERROR_BAD_IMPERSONATION_LEVEL);
    }
    if required.is_null() || result.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let header = read::<8>(required)?;
    let count = u32::from_le_bytes(header[..4].try_into().unwrap());
    let all = header[4] & 1 != 0;
    let size = count
        .checked_mul(12)
        .and_then(|body| body.checked_add(8))
        .ok_or(ERROR_INVALID_PARAMETER)? as usize;
    if !trustee::valid_outputs(&[
        (required as usize, size),
        (result as usize, if win32 { 4 } else { 1 }),
    ]) || inaccessible(required as usize, size, false).is_some()
    {
        return Err(ERROR_NOACCESS);
    }
    let enabled = token.snapshot().privileges;
    let mut present = 0;
    for i in 0..count as usize {
        let entry = required.add(8 + 12 * i);
        let id = entry.cast::<u64>().read_unaligned();
        if enabled
            .iter()
            .any(|&(luid, attributes)| luid == id && attributes & super::SE_PRIVILEGE_ENABLED != 0)
        {
            let attributes = entry.add(8).cast::<u32>();
            attributes.write_unaligned(attributes.read_unaligned() | 0x8000_0000);
            present += 1;
        }
    }
    let allowed = if all { present == count } else { present != 0 };
    if win32 {
        result.cast::<BOOL>().write_unaligned(allowed as BOOL);
    } else {
        result.write(allowed as u8);
    }
    Ok(())
}

type Guid = [u8; 16];

// The Win64 list is a preorder walk. Each node covers one contiguous range
// of requested leaves. A property-set ACE applies to every leaf in its
// subtree and a grant across the entire hierarchy requires every leaf.
struct ObjectTree {
    ranges: HashMap<Guid, Range<usize>>,
    leaves: usize,
}

impl ObjectTree {
    fn read(list: *const u8, count: u32) -> Result<Self, u32> {
        if list.is_null() && count == 0 {
            return Ok(Self {
                ranges: HashMap::new(),
                leaves: 1,
            });
        }
        if list.is_null() || count == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // Bound both nested GUID probes and repeated ACE applications.
        if count > 4096 {
            log::warn!("AccessCheckByType: object hierarchy exceeds 4096 entries");
            return Err(ERROR_NOT_SUPPORTED);
        }
        let mut ranges = HashMap::new();
        let mut ancestors = Vec::new();
        let mut leaves = 0;
        for i in 0..count {
            let item = read::<16>(list.wrapping_add(i as usize * 16))?;
            let level = u16::from_le_bytes([item[0], item[1]]) as usize;
            if level > 4
                || level > ancestors.len()
                || (level == 0 && i != 0)
                || item[2..4] != [0; 2]
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let ptr = usize::from_le_bytes(item[8..16].try_into().unwrap()) as *const u8;
            let guid = read::<16>(ptr)?;
            if level < ancestors.len() {
                leaves += 1;
            }
            while ancestors.len() > level {
                let (finished, start) = ancestors.pop().unwrap();
                ranges.insert(finished, start..leaves);
            }
            if ranges.contains_key(&guid) || ancestors.iter().any(|(existing, _)| *existing == guid)
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            ancestors.push((guid, leaves));
        }
        leaves += 1;
        for (guid, start) in ancestors {
            ranges.insert(guid, start..leaves);
        }
        Ok(Self { ranges, leaves })
    }
}

#[derive(Clone, Default)]
struct Rights {
    allowed: u32,
    denied: u32,
    owner_override: bool,
}

impl Rights {
    fn apply(&mut self, deny: bool, mask: u32, maximum: bool) {
        // For a specific request only undecided rights remain eligible.
        // MAXIMUM_ALLOWED collects both sets over the complete DACL.
        if deny {
            self.denied |= if maximum { mask } else { mask & !self.allowed };
        } else {
            self.allowed |= mask & !self.denied;
        }
    }

    fn effective(self, owner: bool) -> u32 {
        let implied = if owner && !self.owner_override {
            OWNER_ACCESS
        } else {
            0
        };
        (self.allowed & !self.denied) | implied
    }
}

#[derive(Debug, PartialEq)]
enum Decision {
    Grant(u32),
    Deny(u32),
}

struct Request {
    desired: u32,
    map: GenericMap,
    tree: ObjectTree,
    principal: Option<Vec<u8>>,
}

impl Request {
    fn evaluate(
        &self,
        descriptor: *const u8,
        token: &super::token_state::State,
    ) -> Result<Decision, u32> {
        self.evaluate_at_integrity(descriptor, token, 0x2000)
    }

    fn evaluate_at_integrity(
        &self,
        descriptor: *const u8,
        token: &super::token_state::State,
        object_rid: u32,
    ) -> Result<Decision, u32> {
        let (_, [owner, group, sacl, dacl]) =
            descriptor::read_parts(descriptor).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
        if owner.is_empty() || group.is_empty() {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        if !sacl.is_empty() {
            // Ordinary audit ACEs do not affect an unaudited AccessCheck.
            // Integrity labels and central policy can, so never drop them.
            let (_, audit) = unsafe { parse_acl_bytes(sacl.as_ptr()) }?;
            if let Some(ace) = audit.iter().find(|ace| !matches!(ace.ace_type, 2 | 7)) {
                log::warn!(
                    "AccessCheck: SACL type {} requires policy evaluation",
                    ace.ace_type
                );
                return Err(ERROR_NOT_SUPPORTED);
            }
        }
        let maximum = self.desired & MAXIMUM_ALLOWED != 0;
        let specific = self.desired & !MAXIMUM_ALLOWED;
        // SepMandatoryIntegrityCheck (26100, 220bb6, 220da0..220ee1):
        // unlabeled objects default to medium integrity, NO_WRITE_UP.
        // Apply this ceiling even to null DACLs and implicit owner rights.
        // Explicit policy ACEs have already been rejected above.
        let mut ceiling = u32::MAX;
        if token.mandatory_policy & super::TOKEN_MANDATORY_POLICY_NO_WRITE_UP != 0 {
            let rid = match token.integrity() {
                [] => 0, // No integrity SID: untrusted (220f5a).
                sid if sid.len() == 12 => u32::from_le_bytes(sid[8..12].try_into().unwrap()),
                _ => return Err(ERROR_INVALID_SID),
            };
            if rid < object_rid {
                ceiling = self.map.map(0xa000_0000) | 0x0012_0000; // read, execute, READ_CONTROL, SYNCHRONIZE
                if specific & !ceiling != 0 {
                    return Ok(Decision::Deny(ERROR_ACCESS_DENIED));
                }
            }
        }
        // SepAccessCheckByType (37ab56, 37ab9d) applies mandatory policy
        // before checking SeSecurityPrivilege, even for a null DACL.
        if self.desired & ACCESS_SYSTEM_SECURITY != 0 {
            return Ok(Decision::Deny(ERROR_PRIVILEGE_NOT_HELD));
        }
        let limit = |mask: u32| {
            if maximum && mask != 0 && mask & ceiling == 0 {
                Decision::Deny(ERROR_ACCESS_DENIED)
            } else {
                Decision::Grant(mask & ceiling)
            }
        };
        if dacl.is_empty() {
            let mapped = self.map.map(0x1000_0000) & !(MAXIMUM_ALLOWED | ACCESS_SYSTEM_SECURITY);
            return Ok(limit(if maximum {
                mapped | specific
            } else {
                specific
            }));
        }

        let decision =
            self.evaluate_dacl(&owner, &dacl, &Subject::from_state(token), self.desired)?;
        // Restricting SIDs are a second, independent ACL pass. The result
        // must be granted by both lists, including for MAXIMUM_ALLOWED.
        let Decision::Grant(first) = decision else {
            return Ok(decision);
        };
        if token.restricted.is_empty() {
            return Ok(limit(first));
        }
        let restricted = Subject {
            user: Vec::new(),
            groups: token.restricted.clone(),
        };
        // WRITE_RESTRICTED constrains only writes. Preserve read/execute
        // bits shared with GENERIC_WRITE (notably READ_CONTROL and SYNCHRONIZE).
        let checked = if token.write_restricted {
            (self.map.map(0x4000_0000) & !self.map.map(0xa000_0000)) | 0x000d_0000
        // DELETE, WRITE_DAC, WRITE_OWNER
        } else {
            u32::MAX
        };
        let second = match self.evaluate_dacl(&owner, &dacl, &restricted, MAXIMUM_ALLOWED)? {
            Decision::Grant(mask) => mask,
            Decision::Deny(_) => 0,
        };
        let accepted = first & (!checked | second);
        if specific & !accepted != 0 || (maximum && accepted == 0) {
            return Ok(Decision::Deny(ERROR_ACCESS_DENIED));
        }
        Ok(limit(accepted))
    }

    fn evaluate_dacl(
        &self,
        owner: &[u8],
        dacl: &[u8],
        subject: &Subject,
        desired: u32,
    ) -> Result<Decision, u32> {
        let maximum = desired & MAXIMUM_ALLOWED != 0;
        let specific = desired & !MAXIMUM_ALLOWED;
        let is_owner = subject.owns(owner);
        let mut rights = vec![Rights::default(); self.tree.leaves];
        let (_, aces) = unsafe { parse_acl_bytes(dacl.as_ptr()) }?;
        for ace in &aces {
            if ace.ace_flags & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            let (mask, sid, range) = match ace.ace_type {
                0 | 1 => (ace.mask, ace.sid.as_slice(), 0..self.tree.leaves),
                5 | 6 => {
                    let object = trustee::object_ace(ace)?;
                    let range = if object.flags & 1 != 0 {
                        if self.tree.ranges.is_empty() {
                            log::warn!(
                                "AccessCheck: object-specific ACE requires an object type list"
                            );
                            return Err(ERROR_NOT_SUPPORTED);
                        }
                        let Some(range) = self.tree.ranges.get(&object.object) else {
                            continue;
                        };
                        range.clone()
                    } else {
                        0..self.tree.leaves
                    };
                    (object.mask, object.sid, range)
                }
                9 | 10 => {
                    let body = ace
                        .raw_body
                        .as_deref()
                        .ok_or(ERROR_INVALID_SECURITY_DESCR)?;
                    let (mask, principal, applies) = super::conditional::callback(body, |sid| {
                        // Deny-only groups have asymmetric matching semantics.
                        // A NOT operator could incorrectly grant access.
                        let allowed = subject.matches(sid, false);
                        (allowed == subject.matches(sid, true)).then_some(allowed)
                    })
                    .ok_or(ERROR_NOT_SUPPORTED)?;
                    if !applies {
                        continue;
                    }
                    (mask, principal, 0..self.tree.leaves)
                }
                other => {
                    log::warn!("AccessCheck: unsupported DACL ACE type {other}");
                    return Err(ERROR_NOT_SUPPORTED);
                }
            };
            let deny = matches!(ace.ace_type, 1 | 6 | 10);
            let sid = if sid == PRINCIPAL_SELF {
                self.principal.as_deref().unwrap_or(sid)
            } else {
                sid
            };
            if sid == OWNER_RIGHTS {
                if !is_owner {
                    continue;
                }
            } else if !subject.matches(sid, deny) {
                continue;
            }
            let mapped = self.map.map(mask) & !(MAXIMUM_ALLOWED | ACCESS_SYSTEM_SECURITY);
            for leaf in &mut rights[range] {
                leaf.owner_override |= sid == OWNER_RIGHTS;
                leaf.apply(deny, mapped, maximum);
            }
        }
        let allowed = rights
            .into_iter()
            .fold(u32::MAX, |all, leaf| all & leaf.effective(is_owner));
        if (specific & !allowed) != 0 || (maximum && allowed == 0) {
            return Ok(Decision::Deny(ERROR_ACCESS_DENIED));
        }
        Ok(Decision::Grant(if maximum { allowed } else { specific }))
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn check(
    sd: *const u8,
    principal: *const u8,
    token: HANDLE,
    desired: u32,
    list: *const u8,
    count: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted: *mut u32,
    status: *mut BOOL,
) -> Result<u32, u32> {
    let size = u32::from_le_bytes(read(length.cast())?);
    if granted.is_null()
        || status.is_null()
        || (size != 0 && privileges.is_null())
        || !trustee::valid_outputs(&[
            (length as usize, 4),
            (granted as usize, 4),
            (status as usize, 4),
            (privileges as usize, size.min(PRIVILEGE_SET_SIZE) as usize),
        ])
    {
        return Err(ERROR_NOACCESS);
    }
    let map = GenericMap::read(mapping).map_err(|_| ERROR_NOACCESS)?;
    let state = query_token(token, false)?;
    if desired & GENERIC_MASK != 0 {
        return Err(ERROR_GENERIC_NOT_MAPPED);
    }
    let request = Request {
        desired,
        map,
        tree: ObjectTree::read(list, count)?,
        principal: (!principal.is_null())
            .then(|| read_sid(principal))
            .transpose()?,
    };
    let decision = request.evaluate(sd, &state)?;
    if size < PRIVILEGE_SET_SIZE {
        length.write_unaligned(PRIVILEGE_SET_SIZE);
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    // A successful decision uses no privileges in this token model. Preserve
    // the caller's original capacity and the remainder of the privilege buffer.
    privileges.cast::<u32>().write_unaligned(0);
    match decision {
        Decision::Grant(mask) => {
            granted.write_unaligned(mask);
            Ok(0)
        }
        Decision::Deny(code) => {
            granted.write_unaligned(0);
            Ok(code)
        }
    }
}

/// A window station or desktop is opened by the effective guest token.
/// Use the same ordered and restricted SID checks as AccessCheck.
pub(crate) fn user_object_check(
    descriptor: &[u8],
    desired: u32,
    mapping: [u32; 4],
) -> Result<u32, u32> {
    labeled_user_object_check(descriptor, desired, mapping, 0x2000)
}

/// A USER object may store its integrity label separately from the DACL.
/// The caller still enforces any additional NO_READ_UP or NO_EXECUTE_UP.
pub(crate) fn labeled_user_object_check(
    descriptor: &[u8],
    desired: u32,
    mapping: [u32; 4],
    object_rid: u32,
) -> Result<u32, u32> {
    let state = query_token(std::ptr::null_mut(), true)?;
    check_snapshot(descriptor, desired, mapping, object_rid, &state)
}

pub(super) fn check_snapshot(
    descriptor: &[u8],
    desired: u32,
    mapping: [u32; 4],
    object_rid: u32,
    state: &super::token_state::State,
) -> Result<u32, u32> {
    let request = Request {
        desired,
        map: GenericMap::read(mapping.as_ptr().cast())?,
        tree: ObjectTree::read(null(), 0)?,
        principal: None,
    };
    match request.evaluate_at_integrity(descriptor.as_ptr(), state, object_rid)? {
        Decision::Grant(granted) => Ok(granted),
        Decision::Deny(code) => Err(code),
    }
}

// NtAccessCheck writes an NTSTATUS decision into its final slot. The slot is
// validated with the other outputs, but only the ABI-specific caller fills it.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn access_check(
    sd: *const u8,
    token: HANDLE,
    desired: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted: *mut u32,
    status: *mut i32,
) -> Result<u32, u32> {
    check(
        sd,
        null(),
        token,
        desired,
        null(),
        0,
        mapping,
        privileges,
        length,
        granted,
        status,
    )
}

unsafe fn win32(result: Result<u32, u32>, status: *mut BOOL) -> BOOL {
    match result {
        Ok(decision) => {
            status.write_unaligned((decision == 0) as BOOL);
            if decision != 0 {
                teb::set_last_error(decision);
            }
            TRUE
        }
        Err(code) => err(code, FALSE),
    }
}

pub unsafe extern "win64" fn AccessCheck(
    sd: *const u8,
    token: HANDLE,
    desired: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted: *mut u32,
    status: *mut BOOL,
) -> BOOL {
    win32(
        access_check(
            sd, token, desired, mapping, privileges, length, granted, status,
        ),
        status,
    )
}

pub unsafe extern "win64" fn AccessCheckByType(
    sd: *const u8,
    principal: *const u8,
    token: HANDLE,
    desired: u32,
    list: *const u8,
    count: u32,
    mapping: *const u8,
    privileges: *mut u8,
    length: *mut u32,
    granted: *mut u32,
    status: *mut BOOL,
) -> BOOL {
    win32(
        check(
            sd, principal, token, desired, list, count, mapping, privileges, length, granted,
            status,
        ),
        status,
    )
}

#[cfg(test)]
mod tests {
    use super::super::{new_token_obj, sddl::parse_sddl, CheckTokenMembership};
    use super::*;
    use crate::handles;
    use std::ptr::null_mut;

    const MAPPING: [u32; 4] = [1, 2, 4, 7];
    const SENTINEL: u32 = 0x3322_11dd;
    const PRIMARY: HANDLE = -4isize as HANDLE;

    struct Token(HANDLE);

    impl Token {
        fn new(level: u32, access: u32) -> Self {
            Self(handles::insert(new_token_obj(
                TOKEN_IMPERSONATION,
                level,
                access,
            )))
        }
    }

    impl Drop for Token {
        fn drop(&mut self) {
            assert!(handles::close(self.0));
        }
    }

    fn decide(text: &str, desired: u32) -> Decision {
        let sd = parse_sddl(text).unwrap();
        Request {
            desired,
            map: GenericMap::read(MAPPING.as_ptr().cast()).unwrap(),
            tree: ObjectTree::read(null(), 0).unwrap(),
            principal: None,
        }
        .evaluate(sd.as_ptr(), &crate::advapi32::token_state::State::process())
        .unwrap()
    }

    #[test]
    fn low_integrity_limits_unlabeled_objects_even_with_null_dacl() {
        use Decision::{Deny, Grant};
        let mut token = super::super::token_state::State::process();
        let label = token.integrity().to_vec();
        let sid = &mut token.groups.iter_mut().find(|(s, _)| *s == label).unwrap().0;
        sid[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        for sddl in ["O:SYG:BA", "O:SYG:BAD:(A;;GA;;;WD)"] {
            let sd = parse_sddl(sddl).unwrap();
            let check = |desired| Request {
                desired,
                map: GenericMap::read(MAPPING.as_ptr().cast()).unwrap(),
                tree: ObjectTree::read(null(), 0).unwrap(),
                principal: None,
            }.evaluate(sd.as_ptr(), &token).unwrap();
            assert_eq!(check(1), Grant(1));
            assert_eq!(check(2), Deny(ERROR_ACCESS_DENIED));
            assert_eq!(check(0x10001), Deny(ERROR_ACCESS_DENIED));
            assert_eq!(check(ACCESS_SYSTEM_SECURITY), Deny(ERROR_ACCESS_DENIED));
            assert_eq!(check(MAXIMUM_ALLOWED), Grant(5));
            let write = Request {
                desired: 2,
                map: GenericMap::read(MAPPING.as_ptr().cast()).unwrap(),
                tree: ObjectTree::read(null(), 0).unwrap(),
                principal: None,
            };
            assert_eq!(write.evaluate_at_integrity(sd.as_ptr(), &token, 0x1000), Ok(Grant(2)));
        }
        token.groups.clear();
        let sd = parse_sddl("O:SYG:BA").unwrap();
        let request = Request {
            desired: 2,
            map: GenericMap::read(MAPPING.as_ptr().cast()).unwrap(),
            tree: ObjectTree::read(null(), 0).unwrap(),
            principal: None,
        };
        assert_eq!(request.evaluate(sd.as_ptr(), &token), Ok(Deny(ERROR_ACCESS_DENIED)));
    }

    #[test]
    fn owner_and_empty_null_or_absent_dacls_have_distinct_rights() {
        use Decision::{Deny, Grant};
        assert_eq!(decide("O:SYG:BA", 6), Grant(6));
        assert_eq!(
            decide("O:SYG:BAD:NO_ACCESS_CONTROL", MAXIMUM_ALLOWED),
            Grant(7)
        );
        assert_eq!(
            decide("O:SYG:BAD:", MAXIMUM_ALLOWED),
            Deny(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            decide("O:S-1-5-1000G:BUD:", OWNER_ACCESS),
            Grant(OWNER_ACCESS)
        );
        assert_eq!(
            decide("O:S-1-5-1000G:BUD:", 0x0010_0000),
            Deny(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            decide("O:BUG:BUD:", OWNER_ACCESS),
            Deny(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            decide("O:S-1-5-1000G:BUD:(A;;GR;;;OW)", MAXIMUM_ALLOWED),
            Grant(1)
        );
        assert_eq!(
            decide("O:SYG:BAD:(A;;GA;;;OW)", 1),
            Deny(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            decide("O:SYG:BAD:(A;;GA;;;WD)", ACCESS_SYSTEM_SECURITY),
            Deny(ERROR_PRIVILEGE_NOT_HELD)
        );
    }

    #[test]
    fn ordered_grants_group_membership_and_maximum_allowed() {
        use Decision::{Deny, Grant};
        let text =
            "O:SYG:BAD:(D;IO;GA;;;WD)(D;;GA;;;BA)(A;;GR;;;BU)(A;;GW;;;AU)(A;;GX;;;S-1-5-1000)";
        assert_eq!(decide(text, 7), Grant(7));
        assert_eq!(decide(text, 8), Deny(ERROR_ACCESS_DENIED));
        assert_eq!(decide(text, MAXIMUM_ALLOWED), Grant(7));
        assert_eq!(decide("O:SYG:BAD:(A;;GR;;;WD)(D;;GA;;;AU)", 1), Grant(1));
        assert_eq!(
            decide("O:SYG:BAD:(D;;GR;;;WD)(A;;GA;;;AU)", 1),
            Deny(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            decide("O:SYG:BAD:(D;;GR;;;WD)(A;;GA;;;AU)", MAXIMUM_ALLOWED),
            Grant(6)
        );
        assert_eq!(
            decide("O:SYG:BAD:(A;;GW;;;WD)", MAXIMUM_ALLOWED | 1),
            Deny(ERROR_ACCESS_DENIED)
        );
        let s = Subject {
            user: vec![0],
            groups: vec![(vec![1], SE_GROUP_USE_FOR_DENY_ONLY), (vec![2], 0)],
        };
        assert!(!s.matches(&[1], false));
        assert!(s.matches(&[1], true));
        assert!(!s.matches(&[2], true));
    }

    #[test]
    fn privilege_checks_report_only_enabled_luids_and_preserve_denied_inputs() {
        use super::super::PrivilegeCheck;
        let anonymous = Token::new(0, 8);
        let identified = Token::new(1, 8);
        let denied = Token::new(2, 0x10);
        let mut set = [0xcdu8; 34];
        let mut output = [0xaau8; 6];
        unsafe {
            let p = set.as_mut_ptr().add(1);
            let granted = output.as_mut_ptr().add(1).cast::<BOOL>();
            p.cast::<u32>().write_unaligned(2);
            p.add(4).cast::<u32>().write_unaligned(0);
            p.add(8).cast::<u64>().write_unaligned(23); // SeChangeNotifyPrivilege
            p.add(16).cast::<u32>().write_unaligned(2);
            p.add(20).cast::<u64>().write_unaligned((1u64 << 32) | 23);
            p.add(28).cast::<u32>().write_unaligned(3);
            let original = set;
            for (token, code) in [
                (denied.0, ERROR_ACCESS_DENIED),
                (anonymous.0, ERROR_BAD_IMPERSONATION_LEVEL),
            ] {
                assert_eq!(PrivilegeCheck(token, p.cast(), granted), FALSE);
                assert_eq!(teb::last_error(), code);
                assert_eq!(original, set);
                assert_eq!(output, [0xaa; 6]);
            }
            teb::set_last_error(SENTINEL);
            assert_eq!(PrivilegeCheck(PRIMARY, p.cast(), granted), TRUE);
            assert_eq!(teb::last_error(), SENTINEL);
            assert_eq!(granted.read_unaligned(), TRUE);
            assert_eq!(p.add(16).cast::<u32>().read_unaligned(), 0x8000_0002);
            assert_eq!(p.add(28).cast::<u32>().read_unaligned(), 3);
            p.add(4).cast::<u32>().write_unaligned(1);
            assert_eq!(PrivilegeCheck(identified.0, p.cast(), granted), TRUE);
            assert_eq!(granted.read_unaligned(), FALSE);
            p.cast::<u32>().write_unaligned(1);
            output.fill(0xaa);
            assert_eq!(
                privilege_check(identified.0, p, granted.cast(), false),
                Ok(())
            );
            assert_eq!(output, [0xaa, 1, 0xaa, 0xaa, 0xaa, 0xaa]);
            p.cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(PrivilegeCheck(PRIMARY, p.cast(), granted), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!((set[0], set[33]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn membership_uses_effective_identity_and_clears_primary_failures() {
        let token = Token::new(1, 8);
        let mut raw = [0x5au8; 7];
        let slot = raw.as_mut_ptr().wrapping_add(1).cast::<BOOL>();
        let world = super::super::build_sid(1, &[0]);
        let integrity = super::super::token_integrity_sid();
        for (handle, sid, expected, error) in [
            (null_mut(), world.as_slice(), TRUE, SENTINEL),
            (token.0, world.as_slice(), TRUE, SENTINEL),
            (token.0, &integrity, FALSE, SENTINEL),
            (PRIMARY, &world, FALSE, ERROR_NO_IMPERSONATION_TOKEN),
            (
                token.0,
                &[1, 16, 0, 0, 0, 0, 0, 0],
                FALSE,
                ERROR_INVALID_SID,
            ),
        ] {
            unsafe {
                slot.write_unaligned(123);
                teb::set_last_error(SENTINEL);
                assert_eq!(
                    CheckTokenMembership(handle, sid.as_ptr().cast(), slot),
                    (error == SENTINEL) as BOOL
                );
                assert_eq!(slot.read_unaligned(), expected);
                assert_eq!(teb::last_error(), error);
                assert_eq!(raw[0], 0x5a);
                assert_eq!(raw[5], 0x5a);
            }
        }
    }

    #[test]
    fn privilege_set_probing_and_unaligned_results_keep_failure_outputs_intact() {
        assert_eq!(
            crate::lookup("advapi32.dll", "AccessCheck"),
            Some(AccessCheck as *const ())
        );
        let token = Token::new(1, 8);
        let mut sd = vec![0xcc];
        sd.extend_from_slice(&parse_sddl("O:SYG:BAD:(A;;GR;;;WD)").unwrap());
        let mut map = vec![0x7c];
        for n in MAPPING {
            map.extend_from_slice(&n.to_le_bytes());
        }
        for (requested, capacity, present, ret, error, result, access) in [
            (
                1,
                0,
                false,
                FALSE,
                ERROR_INSUFFICIENT_BUFFER,
                SENTINEL,
                SENTINEL,
            ),
            (1, 1, false, FALSE, ERROR_NOACCESS, SENTINEL, SENTINEL),
            (
                1,
                19,
                true,
                FALSE,
                ERROR_INSUFFICIENT_BUFFER,
                SENTINEL,
                SENTINEL,
            ),
            (
                0x8000_0000,
                0,
                true,
                FALSE,
                ERROR_GENERIC_NOT_MAPPED,
                SENTINEL,
                SENTINEL,
            ),
            (
                0x8000_0000,
                1,
                false,
                FALSE,
                ERROR_NOACCESS,
                SENTINEL,
                SENTINEL,
            ),
            (1, 20, true, TRUE, SENTINEL, 1, 1),
            (1, 21, true, TRUE, SENTINEL, 1, 1),
            (2, 20, true, TRUE, ERROR_ACCESS_DENIED, 0, 0),
            (
                ACCESS_SYSTEM_SECURITY,
                20,
                true,
                TRUE,
                ERROR_PRIVILEGE_NOT_HELD,
                0,
                0,
            ),
        ] {
            let mut out = [0xccu8; 40];
            unsafe {
                let length = out.as_mut_ptr().add(1).cast::<u32>();
                let status = out.as_mut_ptr().add(5).cast::<BOOL>();
                let granted = out.as_mut_ptr().add(9).cast::<u32>();
                let buffer = out.as_mut_ptr().add(13);
                length.write_unaligned(capacity);
                granted.write_unaligned(SENTINEL);
                status.write_unaligned(SENTINEL as BOOL);
                teb::set_last_error(SENTINEL);
                assert_eq!(
                    AccessCheck(
                        sd.as_ptr().add(1),
                        token.0,
                        requested,
                        map.as_ptr().add(1),
                        if present { buffer } else { null_mut() },
                        length,
                        granted,
                        status
                    ),
                    ret
                );
                assert_eq!(teb::last_error(), error);
                assert_eq!(
                    length.read_unaligned(),
                    if error == ERROR_INSUFFICIENT_BUFFER {
                        20
                    } else {
                        capacity
                    }
                );
                assert_eq!(status.read_unaligned() as u32, result);
                assert_eq!(granted.read_unaligned(), access);
                assert_eq!(
                    buffer.cast::<u32>().read_unaligned(),
                    if ret == TRUE { 0 } else { 0xcccc_cccc }
                );
                assert_eq!(out[0], 0xcc);
                assert_eq!(&out[17..], &[0xcc; 23]);
            }
        }
    }

    #[test]
    fn unsupported_conditions_missing_identity_and_token_failures_are_call_errors() {
        let good = Token::new(1, 8);
        let anonymous = Token::new(0, 8);
        let denied = Token::new(2, 0x10);
        let ordinary = parse_sddl("O:SYG:BAD:(A;;GA;;;WD)").unwrap();
        let mut callback = ordinary.clone();
        let off = u32::from_le_bytes(callback[16..20].try_into().unwrap()) as usize;
        callback[off + 8] = 9; // ACCESS_ALLOWED_CALLBACK_ACE_TYPE
        for (sd, token, code) in [
            (&ordinary, PRIMARY, ERROR_NO_IMPERSONATION_TOKEN),
            (&ordinary, anonymous.0, ERROR_BAD_IMPERSONATION_LEVEL),
            (&ordinary, denied.0, ERROR_ACCESS_DENIED),
            (&ordinary, null_mut(), 6),
            (
                &parse_sddl("G:BAD:").unwrap(),
                good.0,
                ERROR_INVALID_SECURITY_DESCR,
            ),
            (
                &parse_sddl("O:SYG:BAS:(ML;;NW;;;ME)").unwrap(),
                good.0,
                ERROR_NOT_SUPPORTED,
            ),
            (&callback, good.0, ERROR_NOT_SUPPORTED),
        ] {
            let mut length = 20;
            let mut privs = [0xccu8; 20];
            let mut status = 123;
            let mut granted = SENTINEL;
            unsafe {
                assert_eq!(
                    AccessCheck(
                        sd.as_ptr(),
                        token,
                        1,
                        MAPPING.as_ptr().cast(),
                        privs.as_mut_ptr(),
                        &mut length,
                        &mut granted,
                        &mut status
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), code);
            }
            assert_eq!(length, 20);
            assert_eq!((status, granted, privs), (123, SENTINEL, [0xcc; 20]));
        }
    }

    #[test]
    fn hierarchy_principal_self_and_guid_subtree_selection() {
        assert_eq!(
            crate::lookup("advapi32.dll", "AccessCheckByType"),
            Some(AccessCheckByType as *const ())
        );
        let token = Token::new(1, 8);
        let guids: Vec<[u8; 16]> = (0..5)
            .map(|index| {
                let mut guid = [0; 16];
                guid[15] = index;
                guid
            })
            .collect();
        let mut list = vec![0xccu8];
        for (i, level) in [0u64, 1, 2, 2, 1].iter().enumerate() {
            list.extend_from_slice(&level.to_le_bytes());
            list.extend_from_slice(&(guids[i].as_ptr() as usize).to_le_bytes());
        }
        let tree = list.as_ptr().wrapping_add(1);
        let tree_info = ObjectTree::read(tree, 5).unwrap();
        assert_eq!(tree_info.ranges[&guids[0]], 0..3);
        assert_eq!(tree_info.ranges[&guids[1]], 0..2);
        assert_eq!(tree_info.ranges[&guids[3]], 1..2);
        assert_eq!(tree_info.ranges[&guids[4]], 2..3);
        let sd = parse_sddl(concat!(
            "O:SYG:BAD:(A;;GR;;;PS)",
            "(OA;;GW;00000000-0000-0000-0000-000000000001;;WD)",
            "(OD;;GX;00000000-0000-0000-0000-000000000003;;WD)",
            "(OA;;GX;00000000-0000-0000-0000-000000000000;;BU)"
        ))
        .unwrap();
        let user = token_user_sid();
        for (count, principal, desired, result, mask) in [
            (5, user.as_ptr(), MAXIMUM_ALLOWED, TRUE, 1),
            (5, null(), 1, FALSE, 0),
            (4, user.as_ptr(), MAXIMUM_ALLOWED, TRUE, 3),
            (3, user.as_ptr(), 7, TRUE, 7),
            (5, user.as_ptr(), 3, FALSE, 0),
        ] {
            let mut length = 20;
            let mut privs = [0u8; 20];
            let mut status = 123;
            let mut granted = SENTINEL;
            unsafe {
                assert_eq!(
                    AccessCheckByType(
                        sd.as_ptr(),
                        principal,
                        token.0,
                        desired,
                        tree,
                        count,
                        MAPPING.as_ptr().cast(),
                        privs.as_mut_ptr(),
                        &mut length,
                        &mut granted,
                        &mut status
                    ),
                    TRUE
                );
            }
            assert_eq!((status, granted), (result, mask));
        }
        list[17] = 2; // cannot skip the level-one parent
        assert_eq!(
            ObjectTree::read(tree, 5).err(),
            Some(ERROR_INVALID_PARAMETER)
        );
        list[17] = 1;
        list[25..33].copy_from_slice(&(guids[0].as_ptr() as usize).to_le_bytes());
        assert_eq!(
            ObjectTree::read(tree, 5).err(),
            Some(ERROR_INVALID_PARAMETER)
        );
    }
}
