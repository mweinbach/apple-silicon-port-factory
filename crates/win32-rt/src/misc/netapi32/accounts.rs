// Account display layouts adapted from Wine 12.0-rc2 include/lmaccess.h
// and dlls/netapi32/tests/access.c, Copyright 2002 Andriy Palamarchuk,
// LGPL-2.1-or-later. GROUP_INFO layouts follow the Win64 lmaccess.h ABI.
//! Account views of the in-process SAM. Global groups come from
//! samlib's account domain. Only guest aliases participate in membership.

use super::users::User;
use super::{
    make_domain_sid, make_user_sid, sam_state, wstr_bytes, NetBufPacker, NetDisplayUser,
    ERROR_INVALID_LEVEL, ERROR_NOT_ENOUGH_MEMORY, MAX_PREFERRED_LENGTH,
    NERR_GROUP_NOT_FOUND, NERR_INTERNAL_ERROR, UF_NORMAL_ACCOUNT,
};
use crate::misc::samlib as sam;
use crate::strings::{read_wide_slice, wupper};
use crate::types::{DWORD, HANDLE, LPCWSTR, LPWSTR, NTSTATUS};
use std::mem::size_of;
use std::ptr::{null, null_mut};

pub(super) mod groups;
pub(super) mod membership;

const UF_WORKSTATION_TRUST_ACCOUNT: DWORD = 0x1000;
const UF_SERVER_TRUST_ACCOUNT: DWORD = 0x2000;
// GROUP_INFO_2, GROUP_INFO_3 and NET_DISPLAY_GROUP use fixed attributes:
// SE_GROUP_MANDATORY | SE_GROUP_ENABLED_BY_DEFAULT | SE_GROUP_ENABLED.
const GROUP_ATTRIBUTES: DWORD = 0x07;

#[repr(C)]
struct NetDisplayMachine {
    name: LPWSTR,
    comment: LPWSTR,
    flags: DWORD,
    id: DWORD,
    next_index: DWORD,
}

#[repr(C)]
struct NetDisplayGroup {
    name: LPWSTR,
    comment: LPWSTR,
    id: DWORD,
    attributes: DWORD,
    next_index: DWORD,
}

#[repr(C)]
struct GroupInfo2 {
    name: LPWSTR,
    comment: LPWSTR,
    id: DWORD,
    attributes: DWORD,
}

#[repr(C)]
struct GroupInfo3 {
    name: LPWSTR,
    comment: LPWSTR,
    sid: *mut u8,
    attributes: DWORD,
}

#[repr(C)]
struct GroupUsersInfo1 {
    name: LPWSTR,
    attributes: DWORD,
}

#[repr(C)]
struct LocalGroupMember {
    sid: *mut u8,
    usage: DWORD,
    name: LPWSTR,
}

const _: () = {
    assert!(size_of::<LocalGroupMember>() == 24);
    assert!(size_of::<NetDisplayUser>() == 40);
    assert!(size_of::<NetDisplayMachine>() == 32);
    assert!(size_of::<NetDisplayGroup>() == 32);
    assert!(size_of::<GroupInfo2>() == 24);
    assert!(size_of::<GroupInfo3>() == 32);
    assert!(size_of::<GroupUsersInfo1>() == 16);
};

// SAM handles and query buffers have different release functions. Keep them
// private and release them before passing any result to guest code.
struct SamHandle(HANDLE);
impl Drop for SamHandle {
    fn drop(&mut self) {
        unsafe { sam::SamCloseHandle(self.0) };
    }
}

struct SamBuffer<T>(*mut T);
impl<T> Drop for SamBuffer<T> {
    fn drop(&mut self) {
        unsafe { sam::SamFreeMemory(self.0.cast()) };
    }
}

fn check(status: NTSTATUS) -> Result<(), DWORD> {
    match status {
        sam::STATUS_SUCCESS => Ok(()),
        sam::STATUS_NO_MEMORY => Err(ERROR_NOT_ENOUGH_MEMORY),
        sam::STATUS_INVALID_PARAMETER => Err(super::ERROR_INVALID_PARAMETER),
        sam::STATUS_USER_EXISTS => Err(super::NERR_USER_EXISTS),
        sam::STATUS_GROUP_EXISTS => Err(super::NERR_GROUP_EXISTS),
        sam::STATUS_ALIAS_EXISTS => Err(super::ERROR_ALIAS_EXISTS),
        sam::STATUS_NO_SUCH_GROUP => Err(NERR_GROUP_NOT_FOUND),
        sam::STATUS_NO_SUCH_USER => Err(super::NERR_USER_NOT_FOUND),
        sam::STATUS_NO_SUCH_ALIAS => Err(super::ERROR_NO_SUCH_ALIAS),
        sam::STATUS_ACCESS_DENIED => Err(super::ERROR_ACCESS_DENIED),
        _ => Err(NERR_INTERNAL_ERROR),
    }
}

unsafe fn open_domain(sid: &[u8]) -> Result<SamHandle, DWORD> {
    let mut server = null_mut();
    check(sam::SamConnect(null(), &mut server, 0, null()))?;
    let server = SamHandle(server);
    let mut domain = null_mut();
    check(sam::SamOpenDomain(server.0, 0, sid.as_ptr(), &mut domain))?;
    Ok(SamHandle(domain))
}

unsafe fn sam_string(value: sam::SamUnicodeString) -> String {
    String::from_utf16_lossy(&read_wide_slice(value.buf, usize::from(value.len) / 2))
}

#[derive(Default)]
pub(super) struct Row {
    pub(super) name: String,
    comment: String,
    full_name: String,
    id: DWORD,
    flags: DWORD,
    sid: Vec<u8>,
}

pub(super) fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16()
        .map(wupper)
        .cmp(b.encode_utf16().map(wupper))
}

enum Objects {
    Groups,
    Users,
    Aliases,
}

// Snapshot the RID and name together. A native SAM query can allocate and
// return a partial page even when it reports STATUS_MORE_ENTRIES.
unsafe fn domain_items(
    domain: &SamHandle,
    objects: Objects,
) -> Result<Vec<(DWORD, String)>, DWORD> {
    let (mut context, mut count) = (0, 0);
    let mut rows = Vec::new();
    loop {
        let mut buffer = null_mut();
        let status = match objects {
            Objects::Groups => sam::SamEnumerateGroupsInDomain(
                domain.0,
                &mut context,
                &mut buffer,
                MAX_PREFERRED_LENGTH,
                &mut count,
            ),
            Objects::Aliases => sam::SamEnumerateAliasesInDomain(
                domain.0,
                &mut context,
                &mut buffer,
                MAX_PREFERRED_LENGTH,
                &mut count,
            ),
            Objects::Users => sam::SamEnumerateUsersInDomain(
                domain.0,
                &mut context,
                0,
                &mut buffer,
                MAX_PREFERRED_LENGTH,
                &mut count,
            ),
        };
        let page = SamBuffer(buffer.cast::<sam::SamRidEnumeration>());
        match status {
            sam::STATUS_NO_MORE_ENTRIES => break,
            sam::STATUS_MORE_ENTRIES if count > 0 => {}
            _ => check(status)?,
        }
        for i in 0..count as usize {
            let entry = page.0.add(i).read_unaligned();
            rows.push((entry.relative_id, sam_string(entry.name)));
        }
        if status != sam::STATUS_MORE_ENTRIES {
            break;
        }
    }
    Ok(rows)
}

// Query the process account database's replica source. An empty name
// indicates that the local database is not replicated from another node.
pub(super) unsafe fn replica_source() -> Result<String, DWORD> {
    let domain = open_domain(&make_domain_sid())?;
    let mut raw = null_mut();
    check(sam::SamQueryInformationDomain(
        domain.0,
        sam::DOMAIN_GENERAL_INFORMATION,
        &mut raw,
    ))?;
    if raw.is_null() {
        return Err(NERR_INTERNAL_ERROR);
    }
    let info = SamBuffer(raw.cast::<sam::DomainGeneralInformation>());
    Ok(sam_string(info.0.read_unaligned().replica_source_node_name))
}

pub(super) unsafe fn groups() -> Result<Vec<Row>, DWORD> {
    let domain = open_domain(&make_domain_sid())?;
    let mut rows = Vec::new();
    for (id, name) in domain_items(&domain, Objects::Groups)? {
        let mut group = null_mut();
        let status = sam::SamOpenGroup(domain.0, 0, id, &mut group);
        if status == sam::STATUS_NO_SUCH_GROUP {
            continue; // removed since enumeration
        }
        check(status)?;
        let group = SamHandle(group);
        let mut info = null_mut();
        // GROUP_INFORMATION_CLASS::GroupAdminCommentInformation
        check(sam::SamQueryInformationGroup(group.0, 4, &mut info))?;
        let comment = SamBuffer(info.cast::<sam::SamUnicodeString>());
        rows.push(Row {
            name,
            comment: sam_string(comment.0.read_unaligned()),
            id,
            flags: GROUP_ATTRIBUTES,
            ..Row::default()
        });
    }
    Ok(rows)
}

pub(super) unsafe fn group(name: &str) -> Result<Row, DWORD> {
    groups()?
        .into_iter()
        .find(|g| compare(&g.name, name).is_eq())
        .ok_or(NERR_GROUP_NOT_FOUND)
}

pub(super) unsafe fn members(name: &str) -> Result<Vec<Row>, DWORD> {
    let id = group(name)?.id;
    let domain = open_domain(&make_domain_sid())?;
    let mut group = null_mut();
    check(sam::SamOpenGroup(domain.0, 0, id, &mut group))?;
    let group = SamHandle(group);
    let (mut ids, mut attrs, mut count) = (null_mut(), null_mut(), 0);
    check(sam::SamGetMembersInGroup(
        group.0, &mut ids, &mut attrs, &mut count,
    ))?;
    let ids = SamBuffer(ids);
    let attrs = SamBuffer(attrs);
    let (mut names, mut kinds) = (null_mut(), null_mut());
    let status = sam::SamLookupIdsInDomain(domain.0, count, ids.0, &mut names, &mut kinds);
    let names = SamBuffer(names);
    let kinds = SamBuffer(kinds);
    let mut rows = Vec::new();
    if status != sam::STATUS_NONE_MAPPED {
        if status != sam::STATUS_SOME_NOT_MAPPED {
            check(status)?;
        }
        for i in 0..count as usize {
            if kinds.0.add(i).read_unaligned() == sam::SID_TYPE_USER {
                rows.push(Row {
                    name: sam_string(names.0.add(i).read_unaligned()),
                    flags: attrs.0.add(i).read_unaligned(),
                    ..Row::default()
                });
            }
        }
    }
    // NetUserAdd keeps its users in NetAPI's process-local store.
    {
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        for user in state.added_users.iter().filter(|u| u.groups.contains(&id)) {
            if !rows.iter().any(|r| compare(&r.name, &user.name).is_eq()) {
                rows.push(Row {
                    name: user.name.clone(),
                    flags: GROUP_ATTRIBUTES,
                    ..Row::default()
                });
            }
        }
    }
    Ok(rows)
}

// SAMR's USER_ACCOUNT codes have different bit positions from lmaccess.h.
// Translate the flags that the process-local SAM exposes. NET_DISPLAY_USER
// requires UF_SCRIPT, matching NetUserGetInfo for these same accounts.
fn display_flags(control: DWORD) -> DWORD {
    const USER_WORKSTATION_TRUST_ACCOUNT: DWORD = 0x80;
    const USER_SERVER_TRUST_ACCOUNT: DWORD = 0x100;
    let mut flags = super::UF_SCRIPT;
    for (input, output) in [
        (sam::USER_ACCOUNT_DISABLED, super::UF_ACCOUNTDISABLE),
        (sam::USER_NORMAL_ACCOUNT, UF_NORMAL_ACCOUNT),
        (sam::USER_DONT_EXPIRE_PASSWORD, super::UF_DONT_EXPIRE_PASSWD),
        (USER_WORKSTATION_TRUST_ACCOUNT, UF_WORKSTATION_TRUST_ACCOUNT),
        (USER_SERVER_TRUST_ACCOUNT, UF_SERVER_TRUST_ACCOUNT),
    ] {
        if control & input != 0 {
            flags |= output;
        }
    }
    flags
}

// The in-process account domain creates the current user's RID from the
// process UID. Resolve that RID through SAM just like every other account,
// without asking the host directory for a guest-supplied name.
pub(super) unsafe fn current_name() -> Result<String, DWORD> {
    let domain = open_domain(&make_domain_sid())?;
    let rid = 1000u32.saturating_add(libc::geteuid());
    match account_name(&domain, rid) {
        Ok((name, sam::SID_TYPE_USER)) => Ok(name),
        Err(ERROR_NONE_MAPPED) | Ok(_) => Err(super::NERR_USER_NOT_FOUND),
        Err(e) => Err(e),
    }
}

unsafe fn alias_ids(domain: &SamHandle, sids: &[*const u8]) -> Result<Vec<DWORD>, DWORD> {
    let (mut count, mut ids) = (0, null_mut());
    check(sam::SamGetAliasMembership(
        domain.0,
        DWORD::try_from(sids.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?,
        sids.as_ptr(),
        &mut count,
        &mut ids,
    ))?;
    let ids = SamBuffer(ids);
    Ok((0..count as usize)
        .map(|i| ids.0.add(i).read_unaligned())
        .collect())
}

unsafe fn user_info<T>(user: &SamHandle, class: DWORD) -> Result<SamBuffer<T>, DWORD> {
    let mut info = null_mut();
    check(sam::SamQueryInformationUser(user.0, class, &mut info))?;
    if info.is_null() {
        return Err(NERR_INTERNAL_ERROR);
    }
    Ok(SamBuffer(info.cast()))
}

unsafe fn user_text(user: &SamHandle, class: DWORD) -> Result<String, DWORD> {
    let info = user_info::<sam::SamUnicodeString>(user, class)?;
    Ok(sam_string(info.0.read_unaligned()))
}

pub(super) unsafe fn users(level: DWORD, only: Option<&str>) -> Result<Vec<User>, DWORD> {
    let domain = open_domain(&make_domain_sid())?;
    let builtin = if matches!(level, 1..=4 | 11) {
        Some(open_domain(&BUILTIN_SID)?)
    } else {
        None
    };
    let matches = |s: &str| only.is_none_or(|name| compare(s, name).is_eq());
    let mut rows = Vec::new();
    for (id, name) in domain_items(&domain, Objects::Users)? {
        if !matches(&name) {
            continue;
        }
        let mut handle = null_mut();
        let status = sam::SamOpenUser(domain.0, 0, id, &mut handle);
        if status == sam::STATUS_NO_SUCH_USER {
            continue;
        }
        check(status)?;
        let user = SamHandle(handle);
        let control = user_info::<DWORD>(&user, sam::USER_CONTROL_INFORMATION)?;
        let general =
            user_info::<sam::UserGeneralInformation>(&user, sam::USER_GENERAL_INFORMATION)?;
        let fields = general.0.read_unaligned();
        let mut row = User {
            name,
            comment: sam_string(fields.admin_comment),
            usr_comment: sam_string(fields.user_comment),
            full_name: sam_string(fields.full_name),
            rid: id,
            primary_group: fields.primary_group_id,
            flags: display_flags(control.0.read_unaligned()),
            ..User::default()
        };
        if let Some(builtin) = &builtin {
            let sid = make_user_sid(id);
            let ids = alias_ids(builtin, &[sid.as_ptr()])?;
            row.priv_level = if ids.contains(&sam::DOMAIN_ALIAS_RID_ADMINS) {
                super::USER_PRIV_ADMIN
            } else if id == sam::DOMAIN_USER_RID_GUEST {
                super::USER_PRIV_GUEST
            } else {
                super::USER_PRIV_USER
            };
            let home = user_info::<sam::UserHomeInformation>(&user, sam::USER_HOME_INFORMATION)?;
            let home = home.0.read_unaligned();
            row.home_dir = sam_string(home.home_directory);
            row.home_drive = sam_string(home.home_directory_drive);
            if level != 11 {
                row.script_path = user_text(&user, sam::USER_SCRIPT_INFORMATION)?;
            }
            if matches!(level, 3 | 4) {
                row.profile = user_text(&user, sam::USER_PROFILE_INFORMATION)?;
            }
        }
        rows.push(row);
    }

    // NetUserAdd maintains a separate process-local list, already using UF_*
    // flags. Copy only public fields, never the complete account.
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    for u in &state.added_users {
        if matches(&u.name) && !rows.iter().any(|r| compare(&r.name, &u.name).is_eq()) {
            rows.push(User::from(u));
        }
    }
    Ok(rows)
}

unsafe fn display_users(mask: DWORD) -> Result<Vec<Row>, DWORD> {
    Ok(users(20, None)?
        .into_iter()
        .filter(|u| u.flags & mask != 0)
        .map(|u| Row {
            name: u.name,
            comment: u.comment,
            full_name: u.full_name,
            id: u.rid,
            flags: u.flags,
            ..Row::default()
        })
        .collect())
}

pub(super) unsafe fn display(level: DWORD) -> Result<Vec<Row>, DWORD> {
    let mut rows = match level {
        1 => display_users(UF_NORMAL_ACCOUNT)?,
        2 => display_users(UF_WORKSTATION_TRUST_ACCOUNT | UF_SERVER_TRUST_ACCOUNT)?,
        3 => groups()?,
        _ => return Err(ERROR_INVALID_LEVEL),
    };
    rows.sort_by(|a, b| compare(&a.name, &b.name));
    Ok(rows)
}

// BUILTIN (S-1-5-32) holds local aliases. The account domain holds global
// groups and users. Never ask the host to resolve a guest-supplied account.
const BUILTIN_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0];
const ERROR_NONE_MAPPED: DWORD = 1332;

// Use the same BMP case mapping for direct user/alias membership as for
// NetUserGetInfo, NetLocalGroupGetInfo and display rows. samlib's generic
// name lookup currently folds only ASCII and searches all object types.
fn matching_id(records: &[(DWORD, String)], name: &str) -> Option<DWORD> {
    records
        .iter()
        .find(|(_, candidate)| compare(candidate, name).is_eq())
        .map(|(id, _)| *id)
}

unsafe fn account_id(
    domain: &SamHandle,
    objects: Objects,
    name: &str,
) -> Result<Option<DWORD>, DWORD> {
    Ok(matching_id(&domain_items(domain, objects)?, name))
}

unsafe fn account_name(domain: &SamHandle, id: DWORD) -> Result<(String, DWORD), DWORD> {
    let (mut names, mut kinds) = (null_mut(), null_mut());
    let status = sam::SamLookupIdsInDomain(domain.0, 1, &id, &mut names, &mut kinds);
    let names = SamBuffer(names);
    let kinds = SamBuffer(kinds);
    if status == sam::STATUS_NONE_MAPPED {
        return Err(ERROR_NONE_MAPPED);
    }
    check(status)?;
    Ok((
        sam_string(names.0.read_unaligned()),
        kinds.0.read_unaligned(),
    ))
}

unsafe fn user_groups(name: &str, local: Option<DWORD>) -> Result<Vec<Row>, DWORD> {
    const LG_INCLUDE_INDIRECT: DWORD = 1;
    if local.is_some_and(|flags| flags & !LG_INCLUDE_INDIRECT != 0) {
        return Err(super::ERROR_INVALID_PARAMETER);
    }
    let name = match name.split_once('\\') {
        Some((domain, account)) if local.is_some() => {
            if domain != "." && !compare(domain, &super::host_computer_name()).is_eq() {
                return Err(super::NERR_DC_NOT_FOUND);
            }
            account
        }
        _ => name,
    };
    let domain = open_domain(&make_domain_sid())?;
    let mut sids = Vec::new();
    let mut groups = Vec::new();
    if let Some(id) = account_id(&domain, Objects::Users, name)? {
        sids.push(make_user_sid(id));
        if local != Some(0) {
            let mut user = null_mut();
            check(sam::SamOpenUser(domain.0, 0, id, &mut user))?;
            let user = SamHandle(user);
            let (mut group_ids, mut count) = (null_mut(), 0);
            check(sam::SamGetGroupsForUser(user.0, &mut group_ids, &mut count))?;
            let group_ids = SamBuffer(group_ids);
            for i in 0..count as usize {
                let item = group_ids.0.add(i).read_unaligned();
                groups.push((item.relative_id, item.attributes));
            }
        }
    } else {
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(user) = state
            .added_users
            .iter()
            .find(|u| compare(&u.name, name).is_eq())
        else {
            return Err(super::NERR_USER_NOT_FOUND);
        };
        sids.push(make_user_sid(user.rid));
        groups.extend(user.groups.iter().map(|id| (*id, GROUP_ATTRIBUTES)));
    }

    let mut rows = Vec::new();
    if let Some(flags) = local {
        if flags & LG_INCLUDE_INDIRECT != 0 {
            sids.extend(groups.into_iter().map(|(id, _)| make_user_sid(id)));
        }
        let pointers: Vec<_> = sids.iter().map(|sid| sid.as_ptr()).collect();
        let builtin = open_domain(&BUILTIN_SID)?;
        for source in [&builtin, &domain] {
            for id in alias_ids(source, &pointers)? {
                let (name, _) = account_name(source, id)?;
                rows.push(Row {
                    name,
                    ..Row::default()
                });
            }
        }
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        for alias in &state.added_groups {
            if alias.members.iter().any(|id| sids.contains(&make_user_sid(*id))) {
                rows.push(Row { name: alias.name.clone(), ..Row::default() });
            }
        }
    } else {
        for (id, flags) in groups {
            let (name, _) = account_name(&domain, id)?;
            rows.push(Row {
                name,
                flags,
                ..Row::default()
            });
        }
    }
    Ok(rows)
}

pub(super) unsafe fn sam_alias_exists(name: &str) -> Result<bool, DWORD> {
    for sid in [&BUILTIN_SID[..], &make_domain_sid()[..]] {
        let domain = open_domain(sid)?;
        if account_id(&domain, Objects::Aliases, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

// The account namespace is shared. The NetLocalGroupAdd contract and
// [MS-SAMR] sAMAccountName distinguish three kinds of name collisions.
pub(super) unsafe fn check_new_alias(name: &str) -> Result<(), DWORD> {
    let domain = open_domain(&make_domain_sid())?;
    for (objects, error) in [
        (Objects::Aliases, super::ERROR_ALIAS_EXISTS),
        (Objects::Groups, super::NERR_GROUP_EXISTS),
        (Objects::Users, super::NERR_USER_EXISTS),
    ] {
        if account_id(&domain, objects, name)?.is_some() {
            return Err(error);
        }
    }
    let builtin = open_domain(&BUILTIN_SID)?;
    if account_id(&builtin, Objects::Aliases, name)?.is_some() {
        return Err(super::ERROR_ALIAS_EXISTS);
    }
    Ok(())
}

pub(super) unsafe fn aliases(level: DWORD) -> Result<Vec<Row>, DWORD> {
    let mut rows = Vec::new();
    for sid in [&BUILTIN_SID[..], &make_domain_sid()[..]] {
        let domain = open_domain(sid)?;
        for (id, name) in domain_items(&domain, Objects::Aliases)? {
            let mut row = Row {
                name,
                ..Row::default()
            };
            if level == 1 {
                let mut alias = null_mut();
                let status = sam::SamOpenAlias(domain.0, 0, id, &mut alias);
                if status == sam::STATUS_NO_SUCH_ALIAS {
                    continue;
                }
                check(status)?;
                let alias = SamHandle(alias);
                let mut info = null_mut();
                // ALIAS_INFORMATION_CLASS::AliasAdminCommentInformation
                check(sam::SamQueryInformationAlias(alias.0, 3, &mut info))?;
                let comment = SamBuffer(info.cast::<sam::SamUnicodeString>());
                row.comment = sam_string(comment.0.read_unaligned());
            }
            rows.push(row);
        }
    }
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    for alias in &state.added_groups {
        if !rows.iter().any(|r| compare(&r.name, &alias.name).is_eq()) {
            rows.push(Row {
                name: alias.name.clone(),
                comment: alias.comment.clone(),
                ..Row::default()
            });
        }
    }
    Ok(rows)
}

unsafe fn alias_members(name: &str, level: DWORD) -> Result<Vec<Row>, DWORD> {
    let builtin = open_domain(&BUILTIN_SID)?;
    let account_sid = make_domain_sid();
    let domain = open_domain(&account_sid)?;
    let (source, id) = if let Some(id) = account_id(&builtin, Objects::Aliases, name)? {
        (&builtin, id)
    } else if let Some(id) = account_id(&domain, Objects::Aliases, name)? {
        (&domain, id)
    } else {
        return membership::members(name, level, &domain);
    };
    let mut alias = null_mut();
    check(sam::SamOpenAlias(source.0, 0, id, &mut alias))?;
    let alias = SamHandle(alias);
    let (mut sids, mut count) = (null_mut(), 0);
    check(sam::SamGetMembersInAlias(alias.0, &mut sids, &mut count))?;
    let sids = SamBuffer(sids);
    let mut rows = Vec::new();
    let machine = super::host_computer_name();
    for i in 0..count as usize {
        let raw = sids.0.add(i).read_unaligned();
        let sub_count = usize::from(raw.add(1).read());
        if raw.read() != 1 || sub_count > 15 {
            return Err(NERR_INTERNAL_ERROR);
        }
        let sid = std::slice::from_raw_parts(raw, 8 + sub_count * 4);
        let mut row = Row {
            sid: sid.to_vec(),
            ..Row::default()
        };
        if level != 0 {
            let (catalog, prefix) =
                if sid.len() == account_sid.len() + 4 && sid[2..24] == account_sid[2..] {
                    (&domain, machine.as_str())
                } else if sid.len() == BUILTIN_SID.len() + 4 && sid[2..12] == BUILTIN_SID[2..] {
                    (&builtin, "BUILTIN")
                } else {
                    return Err(ERROR_NONE_MAPPED);
                };
            let rid = raw.add(sid.len() - 4).cast::<DWORD>().read_unaligned();
            let (account, usage) = account_name(catalog, rid)?;
            row.flags = usage;
            row.name = if level == 1 {
                account
            } else {
                format!("{prefix}\\{account}")
            };
        }
        rows.push(row);
    }
    Ok(rows)
}

pub(super) enum Query {
    Groups,
    Aliases,
    Members(LPCWSTR),
    UserGroups(LPCWSTR),
    UserAliases(LPCWSTR, DWORD),
    AliasMembers(LPCWSTR),
}

impl Query {
    pub(super) unsafe fn fetch(self, level: DWORD) -> Result<(Layout, Vec<Row>), DWORD> {
        let name = |p: LPCWSTR| {
            if p.is_null() {
                Err(super::ERROR_INVALID_PARAMETER)
            } else {
                Ok(crate::strings::read_wide_z(
                    p,
                    crate::strings::DEFAULT_MAX_STR_LEN,
                ))
            }
        };
        match self {
            Self::Groups => Ok((Layout::group(level)?, groups()?)),
            Self::Aliases => Ok((Layout::alias(level)?, aliases(level)?)),
            Self::Members(p) => Ok((Layout::member(level)?, members(&name(p)?)?)),
            Self::UserGroups(p) => Ok((Layout::member(level)?, user_groups(&name(p)?, None)?)),
            Self::UserAliases(p, flags) => {
                if level != 0 {
                    return Err(ERROR_INVALID_LEVEL);
                }
                Ok((Layout::Name, user_groups(&name(p)?, Some(flags))?))
            }
            Self::AliasMembers(p) => {
                let layout = match level {
                    0 => Layout::AliasSid,
                    1 | 2 => Layout::AliasName,
                    3 => Layout::Name,
                    _ => return Err(ERROR_INVALID_LEVEL),
                };
                Ok((layout, alias_members(&name(p)?, level)?))
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    AliasSid,
    AliasName,
    Name,
    NameComment,
    GroupId,
    GroupSid,
    Member,
    DisplayUser,
    DisplayMachine,
    DisplayGroup,
}

impl Layout {
    pub(super) fn group(level: DWORD) -> Result<Self, DWORD> {
        match level {
            0 => Ok(Self::Name),
            1 => Ok(Self::NameComment),
            2 => Ok(Self::GroupId),
            3 => Ok(Self::GroupSid),
            _ => Err(ERROR_INVALID_LEVEL),
        }
    }

    pub(super) fn alias(level: DWORD) -> Result<Self, DWORD> {
        match level {
            0 => Ok(Self::Name),
            1 => Ok(Self::NameComment),
            _ => Err(ERROR_INVALID_LEVEL),
        }
    }

    fn member(level: DWORD) -> Result<Self, DWORD> {
        match level {
            0 => Ok(Self::Name),
            1 => Ok(Self::Member),
            _ => Err(ERROR_INVALID_LEVEL),
        }
    }

    fn header(self) -> usize {
        match self {
            Self::Name | Self::AliasSid => size_of::<LPWSTR>(),
            Self::AliasName => size_of::<LocalGroupMember>(),
            Self::NameComment => size_of::<[LPWSTR; 2]>(),
            Self::GroupId => size_of::<GroupInfo2>(),
            Self::GroupSid => size_of::<GroupInfo3>(),
            Self::Member => size_of::<GroupUsersInfo1>(),
            Self::DisplayUser => size_of::<NetDisplayUser>(),
            Self::DisplayMachine => size_of::<NetDisplayMachine>(),
            Self::DisplayGroup => size_of::<NetDisplayGroup>(),
        }
    }

    // A NetAPI page is one allocation. Put SIDs immediately after the fixed
    // records to preserve DWORD alignment, then pack all the UTF-16 strings.
    pub(super) unsafe fn pack(
        self,
        rows: &[Row],
        start: usize,
        max_bytes: DWORD,
    ) -> Result<(*mut u8, usize), DWORD> {
        let header = self.header();
        let (mut bytes, mut count, mut sid_bytes) = (0usize, 0usize, 0usize);
        for row in rows {
            let sid_size = match self {
                Self::GroupSid => 28,
                Self::AliasSid | Self::AliasName => row.sid.len(),
                _ => 0,
            };
            let mut size = header + sid_size;
            if !matches!(self, Self::AliasSid) {
                size += wstr_bytes(&row.name);
            }
            if !matches!(
                self,
                Self::Name | Self::Member | Self::AliasSid | Self::AliasName
            ) {
                size += wstr_bytes(&row.comment);
            }
            if matches!(self, Self::DisplayUser) {
                size += wstr_bytes(&row.full_name);
            }
            if size > max_bytes as usize - bytes {
                break;
            }
            sid_bytes += sid_size;
            bytes += size;
            count += 1;
        }
        if count == 0 {
            return Ok((null_mut(), 0));
        }
        // All records have a nonzero header, so count already fits in
        // DWORD. Check display-position arithmetic before any allocation.
        let base = if matches!(
            self,
            Self::DisplayUser | Self::DisplayMachine | Self::DisplayGroup
        ) {
            DWORD::try_from(start)
                .ok()
                .filter(|&base| count <= (DWORD::MAX - base) as usize)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?
        } else {
            0
        };
        let mut cursor = count * header;
        let mut p = NetBufPacker::alloc(bytes, cursor + sid_bytes)?;
        for (i, row) in rows[..count].iter().enumerate() {
            let dest = p.base().add(i * header);
            let name = if matches!(self, Self::AliasSid) {
                null_mut()
            } else {
                p.push_wstr(&row.name)
            };
            let next_index = base + i as DWORD + 1;
            match self {
                Self::AliasSid | Self::AliasName => {
                    let sid = p.base().add(cursor);
                    std::ptr::copy_nonoverlapping(row.sid.as_ptr(), sid, row.sid.len());
                    cursor += row.sid.len();
                    if matches!(self, Self::AliasSid) {
                        dest.cast::<*mut u8>().write_unaligned(sid);
                    } else {
                        dest.cast::<LocalGroupMember>()
                            .write_unaligned(LocalGroupMember {
                                sid,
                                usage: row.flags,
                                name,
                            });
                    }
                }
                Self::Name => dest.cast::<LPWSTR>().write_unaligned(name),
                Self::NameComment => dest
                    .cast::<[LPWSTR; 2]>()
                    .write_unaligned([name, p.push_wstr(&row.comment)]),
                Self::GroupId => dest.cast::<GroupInfo2>().write_unaligned(GroupInfo2 {
                    name,
                    comment: p.push_wstr(&row.comment),
                    id: row.id,
                    attributes: row.flags,
                }),
                Self::GroupSid => {
                    let sid = p.base().add(cursor);
                    cursor += 28;
                    sid.cast::<[u8; 28]>()
                        .write_unaligned(make_user_sid(row.id));
                    dest.cast::<GroupInfo3>().write_unaligned(GroupInfo3 {
                        name,
                        comment: p.push_wstr(&row.comment),
                        sid,
                        attributes: row.flags,
                    });
                }
                Self::Member => dest
                    .cast::<GroupUsersInfo1>()
                    .write_unaligned(GroupUsersInfo1 {
                        name,
                        attributes: row.flags,
                    }),
                Self::DisplayUser => {
                    dest.cast::<NetDisplayUser>()
                        .write_unaligned(NetDisplayUser {
                            usri1_name: name,
                            usri1_comment: p.push_wstr(&row.comment),
                            usri1_flags: row.flags,
                            usri1_full_name: p.push_wstr(&row.full_name),
                            usri1_user_id: row.id,
                            usri1_next_index: next_index,
                        })
                }
                Self::DisplayMachine => {
                    dest.cast::<NetDisplayMachine>()
                        .write_unaligned(NetDisplayMachine {
                            name,
                            comment: p.push_wstr(&row.comment),
                            flags: row.flags,
                            id: row.id,
                            next_index,
                        })
                }
                Self::DisplayGroup => {
                    dest.cast::<NetDisplayGroup>()
                        .write_unaligned(NetDisplayGroup {
                            name,
                            comment: p.push_wstr(&row.comment),
                            id: row.id,
                            attributes: row.flags,
                            next_index,
                        })
                }
            }
        }
        debug_assert_eq!(cursor, count * header + sid_bytes);
        Ok((p.finish()?, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_lookup_uses_single_unit_unicode_case_mapping() {
        let records = [
            (5, "Support".to_owned()),
            (7, "Développement".to_owned()),
            (8, "Straße".to_owned()),
        ];
        assert_eq!(matching_id(&records, "DÉVELOPPEMENT"), Some(7));
        assert_eq!(matching_id(&records, "développement"), Some(7));
        assert_eq!(matching_id(&records, "Developpement"), None);
        assert_eq!(matching_id(&records, "STRASSE"), None);
    }

    #[test]
    fn display_machine_budget_includes_both_strings_and_checked_index() {
        unsafe {
            let row = Row {
                name: "local$".into(),
                comment: "test".into(),
                flags: display_flags(0x80),
                id: 1234,
                ..Row::default()
            };
            let bytes = (size_of::<NetDisplayMachine>()
                + wstr_bytes(&row.name)
                + wstr_bytes(&row.comment)) as DWORD;
            let rows = [row];
            let layout = Layout::DisplayMachine;
            assert_eq!(layout.pack(&rows, 9, bytes - 1), Ok((null_mut(), 0)));
            assert_eq!(
                layout.pack(&rows, DWORD::MAX as usize, bytes),
                Err(ERROR_NOT_ENOUGH_MEMORY)
            );
            let (buf, count) = layout.pack(&rows, 9, bytes).unwrap();
            assert_eq!(count, 1);
            let row = buf.cast::<NetDisplayMachine>().read_unaligned();
            assert_eq!((row.id, row.next_index), (1234, 10));
            assert_eq!(row.flags & UF_WORKSTATION_TRUST_ACCOUNT, 0x1000);
            assert_eq!(crate::strings::read_wide_z(row.name, 16), "local$");
            assert_eq!(crate::strings::read_wide_z(row.comment, 16), "test");
            assert_eq!(super::super::NetApiBufferFree(buf.cast()), 0);
        }
    }
}
