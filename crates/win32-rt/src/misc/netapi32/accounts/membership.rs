//! Membership in process-local NetAPI aliases. Inputs are arrays of
//! LOCALGROUP_MEMBERS_INFO_0 or _3 from lmaccess.h. User and global
//! group identities come from the same SAM snapshot as NetUserGetInfo.
//! Never consult a host directory or change an operating system account.

use super::*;
use crate::misc::mswsock::storage::{read, readable, string};
use crate::misc::netapi32 as net;
use std::collections::HashSet;

const MEMBER_NOT_IN_ALIAS: DWORD = 1377;
const MEMBER_IN_ALIAS: DWORD = 1378;
const NO_SUCH_MEMBER: DWORD = 1387;
const INVALID_MEMBER: DWORD = 1388;
const INVALID_SID: DWORD = 1337;

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Add,
    Remove,
    Replace,
}

pub(super) unsafe fn required_name(ptr: LPCWSTR) -> Result<String, DWORD> {
    let name = string(ptr.cast(), true).map_err(|_| net::ERROR_INVALID_PARAMETER)?;
    if name.is_empty() {
        return Err(net::ERROR_INVALID_PARAMETER);
    }
    Ok(name)
}

unsafe fn member_id(
    ptr: *const u8,
    level: DWORD,
    machine: &str,
    users: &[(DWORD, String)],
    groups: &[(DWORD, String)],
) -> Result<DWORD, DWORD> {
    if level == 3 {
        let full = required_name(ptr.cast())?;
        let name = match full.split_once('\\') {
            Some((host, name)) if host == "." || compare(host, machine).is_eq() => name,
            Some(_) => return Err(NO_SUCH_MEMBER),
            None => &full,
        };
        return matching_id(users, name)
            .or_else(|| matching_id(groups, name))
            .ok_or(NO_SUCH_MEMBER);
    }
    let [version, count] = read(ptr.cast::<[u8; 2]>()).map_err(|_| INVALID_SID)?;
    if version != 1 || count > 15 {
        return Err(INVALID_SID);
    }
    if count != 5 {
        return Err(INVALID_MEMBER);
    }
    let sid = read(ptr.cast::<[u8; 28]>()).map_err(|_| INVALID_SID)?;
    let rid = DWORD::from_le_bytes(sid[24..].try_into().unwrap());
    if sid != make_user_sid(rid) || !users.iter().chain(groups).any(|(id, _)| *id == rid) {
        return Err(NO_SUCH_MEMBER);
    }
    Ok(rid)
}

unsafe fn change(
    server: LPCWSTR,
    name: LPCWSTR,
    level: DWORD,
    members: *const u8,
    count: DWORD,
    change: Change,
) -> Result<(), DWORD> {
    net::local_request(server)?;
    let name = required_name(name)?;
    if !matches!(level, 0 | 3) {
        return Err(ERROR_INVALID_LEVEL);
    }
    let pointers = members.cast::<*const u8>();
    if count == 0 && change != Change::Replace {
        return Err(net::ERROR_INVALID_PARAMETER);
    }
    readable(pointers, count).map_err(|_| net::ERROR_INVALID_PARAMETER)?;
    // NetLocalGroupSetInfo/Del also restrict writes to guest-created aliases.
    if sam_alias_exists(&name)? {
        return Err(net::ERROR_ACCESS_DENIED);
    }
    let machine = net::host_computer_name();
    let domain = open_domain(&make_domain_sid())?;
    let mut users = domain_items(&domain, Objects::Users)?;
    let groups = domain_items(&domain, Objects::Groups)?;
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    users.extend(state.added_users.iter().map(|u| (u.rid, u.name.clone())));
    let alias = state
        .added_groups
        .iter_mut()
        .find(|g| compare(&g.name, &name).is_eq())
        .ok_or(NERR_GROUP_NOT_FOUND)?;
    // Validate the complete batch before publishing even its first member.
    let mut changes = Vec::new();
    let mut seen = HashSet::new();
    for i in 0..count as usize {
        let ptr = pointers.add(i).read_unaligned();
        let rid = member_id(ptr, level, &machine, &users, &groups)?;
        if !seen.insert(rid) {
            return Err(if change == Change::Remove {
                MEMBER_NOT_IN_ALIAS
            } else {
                MEMBER_IN_ALIAS
            });
        }
        match (change, alias.members.contains(&rid)) {
            (Change::Add, true) => return Err(MEMBER_IN_ALIAS),
            (Change::Remove, false) => return Err(MEMBER_NOT_IN_ALIAS),
            _ => changes.push(rid),
        }
    }
    match change {
        Change::Add => alias.members.extend(changes),
        Change::Remove => alias.members.retain(|id| !seen.contains(id)),
        Change::Replace => alias.members = changes,
    }
    Ok(())
}

pub unsafe extern "win64" fn NetLocalGroupAddMember(
    server: LPCWSTR,
    group: LPCWSTR,
    sid: *const u8,
) -> DWORD {
    NetLocalGroupAddMembers(server, group, 0, std::ptr::addr_of!(sid).cast(), 1)
}

pub unsafe extern "win64" fn NetLocalGroupDelMember(
    server: LPCWSTR,
    group: LPCWSTR,
    sid: *const u8,
) -> DWORD {
    NetLocalGroupDelMembers(server, group, 0, std::ptr::addr_of!(sid).cast(), 1)
}

pub unsafe extern "win64" fn NetLocalGroupAddMembers(
    server: LPCWSTR,
    group: LPCWSTR,
    level: DWORD,
    members: *const u8,
    count: DWORD,
) -> DWORD {
    change(server, group, level, members, count, Change::Add)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn NetLocalGroupDelMembers(
    server: LPCWSTR,
    group: LPCWSTR,
    level: DWORD,
    members: *const u8,
    count: DWORD,
) -> DWORD {
    change(server, group, level, members, count, Change::Remove)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn NetLocalGroupSetMembers(
    server: LPCWSTR,
    group: LPCWSTR,
    level: DWORD,
    members: *const u8,
    count: DWORD,
) -> DWORD {
    change(server, group, level, members, count, Change::Replace)
        .err()
        .unwrap_or(0)
}

pub(super) unsafe fn members(
    name: &str,
    level: DWORD,
    domain: &SamHandle,
) -> Result<Vec<Row>, DWORD> {
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let alias = state
        .added_groups
        .iter()
        .find(|g| compare(&g.name, name).is_eq())
        .ok_or(net::ERROR_NO_SUCH_ALIAS)?;
    let machine = net::host_computer_name();
    let mut rows = Vec::new();
    for &id in &alias.members {
        let mut row = Row {
            sid: make_user_sid(id).to_vec(),
            ..Row::default()
        };
        if level != 0 {
            let (name, kind) = match state.added_users.iter().find(|u| u.rid == id) {
                Some(user) => (user.name.clone(), sam::SID_TYPE_USER),
                None => account_name(domain, id)?,
            };
            row.name = if level == 1 {
                name
            } else {
                format!("{machine}\\{name}")
            };
            row.flags = kind;
        }
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn local_alias_batches_use_stable_sids_and_handle_direct_and_indirect_membership() {
        unsafe {
            let alias = to_wide_z("FixtureAlias");
            let alias_row = [alias.as_ptr()];
            let mut username = to_wide_z("FixtureAccount");
            let account = net::UserInfo1 {
                usri1_name: username.as_mut_ptr(),
                usri1_password: null_mut(),
                usri1_password_age: 0,
                usri1_priv: net::USER_PRIV_USER,
                usri1_home_dir: null_mut(),
                usri1_comment: null_mut(),
                usri1_flags: net::UF_ACCOUNTDISABLE | net::UF_NORMAL_ACCOUNT,
                usri1_script_path: null_mut(),
            };
            assert_eq!(
                net::NetUserAdd(null(), 1, std::ptr::addr_of!(account).cast(), null_mut()),
                0
            );
            assert_eq!(
                net::NetLocalGroupAdd(null(), 0, alias_row.as_ptr().cast(), null_mut()),
                0
            );
            let absent = to_wide_z("MissingFixture");
            let batch = [username.as_ptr(), absent.as_ptr()];
            let group = alias.as_ptr();
            assert_eq!(
                NetLocalGroupAddMembers(null(), group, 3, batch.as_ptr().cast(), 2),
                NO_SUCH_MEMBER
            );
            assert!(alias_members("FixtureAlias", 0).unwrap().is_empty());
            let mut unaligned = [0u8; 9];
            let ptr = unaligned.as_mut_ptr().add(1);
            ptr.cast::<LPCWSTR>().write_unaligned(username.as_ptr());
            assert_eq!(NetLocalGroupAddMembers(null(), group, 3, ptr, 1), 0);
            assert_eq!(
                NetLocalGroupAddMembers(null(), group, 3, ptr, 1),
                MEMBER_IN_ALIAS
            );
            assert_eq!(
                alias_members("fixturealias", 1).unwrap()[0].name,
                "FixtureAccount"
            );
            let id = alias_members("FixtureAlias", 0).unwrap().remove(0).sid;
            assert_eq!(NetLocalGroupDelMember(null(), group, id.as_ptr()), 0);
            assert_eq!(
                NetLocalGroupDelMember(null(), group, id.as_ptr()),
                MEMBER_NOT_IN_ALIAS
            );
            assert_eq!(NetLocalGroupAddMember(null(), group, id.as_ptr()), 0);
            let includes = |flag| {
                user_groups("FixtureAccount", Some(flag))
                    .unwrap()
                    .iter()
                    .any(|a| a.name == "FixtureAlias")
            };
            assert!(includes(0));
            let primary = make_user_sid(net::DOMAIN_GROUP_RID_USERS);
            ptr.cast::<*const u8>().write_unaligned(primary.as_ptr());
            assert_eq!(NetLocalGroupSetMembers(null(), group, 0, ptr, 1), 0);
            assert!(!includes(0));
            assert!(includes(1));
            assert_eq!(NetLocalGroupSetMembers(null(), group, 0, null(), 0), 0);
            assert!(!includes(1));
            assert_eq!(NetLocalGroupAddMember(null(), group, id.as_ptr()), 0);
            assert_eq!(net::NetUserDel(null(), username.as_ptr()), 0);
            assert!(alias_members("FixtureAlias", 0).unwrap().is_empty());
            assert_eq!(
                NetLocalGroupAddMember(null(), group, id.as_ptr()),
                NO_SUCH_MEMBER
            );
            assert_eq!(net::NetLocalGroupDel(null(), group), 0);
            assert_eq!(
                NetLocalGroupSetMembers(null(), group, 0, null(), 0),
                NERR_GROUP_NOT_FOUND
            );
        }
    }
}
