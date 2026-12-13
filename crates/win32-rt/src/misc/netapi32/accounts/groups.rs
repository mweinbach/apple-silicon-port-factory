//! Global group writes use the same process-local SAM and NetAPI record
//! store as NetGroupGetUsers and NetUserGetGroups. Win64 declarations
//! and record layouts follow lmaccess.h and Wine 12.0-rc2
//! dlls/netapi32/netapi32.c (LGPL-2.1-or-later).
use super::membership::required_name;
use super::*;
use crate::misc::mswsock::storage::{readable, string, writable};
use crate::misc::netapi32 as net;
use std::collections::BTreeSet;

const SPECIAL_GROUP: DWORD = net::NERR_BASE + 134;
const USER_IN_GROUP: DWORD = net::NERR_BASE + 136;
const USER_NOT_IN_GROUP: DWORD = net::NERR_BASE + 137;

unsafe fn open_group(domain: &SamHandle, id: DWORD) -> Result<SamHandle, DWORD> {
    let mut group = null_mut();
    check(sam::SamOpenGroup(domain.0, 0, id, &mut group))?;
    Ok(SamHandle(group))
}

unsafe fn current(
    group: &SamHandle,
    id: DWORD,
    state: &net::SamState,
) -> Result<BTreeSet<DWORD>, DWORD> {
    let (mut ids, mut attrs, mut count) = (null_mut(), null_mut(), 0);
    check(sam::SamGetMembersInGroup(
        group.0, &mut ids, &mut attrs, &mut count,
    ))?;
    let ids = SamBuffer(ids);
    let _attrs = SamBuffer(attrs);
    Ok((0..count as usize)
        .map(|i| ids.0.add(i).read_unaligned())
        .chain(
            state
                .added_users
                .iter()
                .filter(|user| user.groups.contains(&id))
                .map(|user| user.rid),
        )
        .collect())
}

unsafe fn resolve_user(
    domain: &SamHandle,
    state: &net::SamState,
    name: &str,
) -> Result<DWORD, DWORD> {
    if let Some(id) = account_id(domain, Objects::Users, name)? {
        return Ok(id);
    }
    state
        .added_users
        .iter()
        .find(|user| compare(&user.name, name).is_eq())
        .map(|user| user.rid)
        .ok_or(net::NERR_USER_NOT_FOUND)
}

struct Edit {
    group: usize,
    user: DWORD,
    add: bool,
}

unsafe fn apply(
    state: &mut net::SamState,
    handles: &[(DWORD, SamHandle)],
    edit: &Edit,
    undo: bool,
) -> Result<(), DWORD> {
    let (id, group) = &handles[edit.group];
    let add = edit.add != undo;
    if let Some(user) = state.added_users.iter_mut().find(|u| u.rid == edit.user) {
        if add {
            user.groups.push(*id);
        } else {
            user.groups.retain(|group_id| group_id != id);
        }
        return Ok(());
    }
    if add {
        check(sam::SamAddMemberToGroup(
            group.0,
            edit.user,
            GROUP_ATTRIBUTES,
        ))
    } else {
        check(sam::SamRemoveMemberFromGroup(group.0, edit.user))
    }
}

unsafe fn commit(
    state: &mut net::SamState,
    handles: &[(DWORD, SamHandle)],
    edits: &[Edit],
) -> Result<(), DWORD> {
    for (index, edit) in edits.iter().enumerate() {
        if let Err(error) = apply(state, handles, edit, false) {
            for completed in edits[..index].iter().rev() {
                apply(state, handles, completed, true)?;
            }
            return Err(error);
        }
    }
    Ok(())
}

unsafe fn names(level: DWORD, buffer: *const u8, count: DWORD) -> Result<Vec<String>, DWORD> {
    let stride = match level {
        0 => 8,
        1 => 16,
        _ => return Err(ERROR_INVALID_LEVEL),
    };
    let size = count
        .checked_mul(stride)
        .ok_or(net::ERROR_INVALID_PARAMETER)?;
    readable(buffer, size).map_err(|_| net::ERROR_INVALID_PARAMETER)?;
    let mut names = Vec::new();
    for i in 0..count {
        let row = buffer.add((i * stride) as usize);
        let name = required_name(row.cast::<LPCWSTR>().read_unaligned())?;
        if level == 1
            && !matches!(
                row.add(8).cast::<DWORD>().read_unaligned(),
                0 | GROUP_ATTRIBUTES
            )
        {
            return Err(net::ERROR_INVALID_PARAMETER);
        }
        names.push(name);
    }
    Ok(names)
}

enum Users {
    One(LPCWSTR, bool),
    Replace(DWORD, *const u8, DWORD),
}

unsafe fn change_users(server: LPCWSTR, name: LPCWSTR, input: Users) -> Result<(), DWORD> {
    net::local_request(server)?;
    let name = required_name(name)?;
    let domain = open_domain(&make_domain_sid())?;
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = account_id(&domain, Objects::Groups, &name)?.ok_or(NERR_GROUP_NOT_FOUND)?;
    if id < 1000 {
        return Err(SPECIAL_GROUP);
    }
    let group = open_group(&domain, id)?;
    let prev = current(&group, id, &state)?;
    let mut edits = Vec::new();
    match input {
        Users::One(ptr, add) => {
            let user = resolve_user(&domain, &state, &required_name(ptr)?)?;
            if prev.contains(&user) == add {
                return Err(if add {
                    USER_IN_GROUP
                } else {
                    USER_NOT_IN_GROUP
                });
            }
            edits.push(Edit {
                group: 0,
                user,
                add,
            });
        }
        Users::Replace(level, buffer, count) => {
            let mut target = BTreeSet::new();
            for name in names(level, buffer, count)? {
                let user = resolve_user(&domain, &state, &name)?;
                if !target.insert(user) {
                    return Err(USER_IN_GROUP);
                }
            }
            for &user in prev.symmetric_difference(&target) {
                edits.push(Edit {
                    group: 0,
                    user,
                    add: target.contains(&user),
                });
            }
        }
    }
    commit(&mut state, &[(id, group)], &edits)
}

pub unsafe extern "win64" fn NetGroupAddUser(
    server: LPCWSTR,
    name: LPCWSTR,
    user: LPCWSTR,
) -> DWORD {
    change_users(server, name, Users::One(user, true))
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn NetGroupDelUser(
    server: LPCWSTR,
    name: LPCWSTR,
    user: LPCWSTR,
) -> DWORD {
    change_users(server, name, Users::One(user, false))
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn NetGroupSetUsers(
    server: LPCWSTR,
    name: LPCWSTR,
    level: DWORD,
    buffer: *const u8,
    count: DWORD,
) -> DWORD {
    change_users(server, name, Users::Replace(level, buffer, count))
        .err()
        .unwrap_or(0)
}

unsafe fn change_groups(
    server: LPCWSTR,
    user: LPCWSTR,
    level: DWORD,
    buffer: *const u8,
    count: DWORD,
) -> Result<(), DWORD> {
    net::local_request(server)?;
    let user = required_name(user)?;
    let names = names(level, buffer, count)?;
    let domain = open_domain(&make_domain_sid())?;
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let user = resolve_user(&domain, &state, &user)?;
    let groups = domain_items(&domain, Objects::Groups)?;
    let mut target = BTreeSet::new();
    for name in names {
        let id = matching_id(&groups, &name).ok_or(NERR_GROUP_NOT_FOUND)?;
        if !target.insert(id) {
            return Err(USER_IN_GROUP);
        }
    }
    let mut handles = Vec::new();
    let mut edits = Vec::new();
    for (id, _) in groups {
        // Only supplemental groups may change. The primary group remains
        // the one reported by USER_INFO_3, regardless of the input list.
        if id < 1000 {
            continue;
        }
        let group = open_group(&domain, id)?;
        let add = target.contains(&id);
        if current(&group, id, &state)?.contains(&user) != add {
            edits.push(Edit {
                group: handles.len(),
                user,
                add,
            });
            handles.push((id, group));
        }
    }
    commit(&mut state, &handles, &edits)
}

pub unsafe extern "win64" fn NetUserSetGroups(
    server: LPCWSTR,
    user: LPCWSTR,
    level: DWORD,
    buffer: *const u8,
    count: DWORD,
) -> DWORD {
    change_groups(server, user, level, buffer, count)
        .err()
        .unwrap_or(0)
}

const GROUP_WRITE_ACCOUNT: DWORD = 2;

fn descriptor(units: &mut [u16]) -> sam::SamUnicodeString {
    let len = (units.len() * 2) as u16;
    sam::SamUnicodeString {
        len,
        max: len,
        buf: units.as_mut_ptr(),
    }
}

unsafe fn store(group: HANDLE, class: DWORD, text: &str) -> Result<(), DWORD> {
    let mut units: Vec<_> = text.encode_utf16().collect();
    let mut field = descriptor(&mut units);
    check(sam::SamSetInformationGroup(
        group,
        class,
        std::ptr::addr_of_mut!(field).cast(),
    ))
}

unsafe fn info(
    level: DWORD,
    row: *const u8,
    add: bool,
    field: *mut DWORD,
) -> Result<(Option<String>, Option<String>), DWORD> {
    if !field.is_null() {
        writable(field, 1).map_err(|_| net::ERROR_INVALID_PARAMETER)?;
        field.write_unaligned(0);
    }
    let bytes = match level {
        0 => 8,
        1 => 16,
        2 => 24,
        3 => 32,
        1002 if !add => 8,
        1005 if !add => 4,
        _ => return Err(ERROR_INVALID_LEVEL),
    };
    readable(row, bytes).map_err(|_| net::ERROR_INVALID_PARAMETER)?;
    let name = if level < 1000 {
        let ptr = row.cast::<LPCWSTR>().read_unaligned();
        if ptr.is_null() && !add && level != 0 {
            None
        } else {
            let name = string(ptr.cast(), true).map_err(|_| net::parameter_error(field, 1))?;
            let units: Vec<_> = name.encode_utf16().chain([0]).collect();
            Some(net::checked_alias(units.as_ptr(), field)?)
        }
    } else {
        None
    };
    let comment = if matches!(level, 1..=3 | 1002) {
        let ptr = row
            .add(if level == 1002 { 0 } else { 8 })
            .cast::<LPCWSTR>()
            .read_unaligned();
        let text = string(ptr.cast(), true).map_err(|_| net::parameter_error(field, 2))?;
        if text.encode_utf16().count() > net::MAXCOMMENTSZ {
            return Err(net::parameter_error(field, 2));
        }
        Some(text)
    } else {
        None
    };
    // All groups in this SAM have fixed mandatory/default/enabled flags.
    let offset = match level {
        2 => Some(20),
        3 => Some(24),
        1005 => Some(0),
        _ => None,
    };
    if let Some(offset) = offset {
        let flags = row.add(offset).cast::<DWORD>().read_unaligned();
        if flags != GROUP_ATTRIBUTES && !(add && flags == 0) {
            return Err(net::parameter_error(field, 3));
        }
    }
    Ok((name, comment))
}

unsafe fn create(
    server: LPCWSTR,
    level: DWORD,
    row: *const u8,
    field: *mut DWORD,
) -> Result<(), DWORD> {
    net::local_request(server)?;
    let (name, comment) = info(level, row, true, field)?;
    let name = name.ok_or(net::ERROR_INVALID_PARAMETER)?;
    let domain = open_domain(&make_domain_sid())?;
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    net::check_local_alias(&state, &name, None)?;
    check_new_alias(&name)?;
    let mut units: Vec<_> = name.encode_utf16().collect();
    let (mut handle, mut id) = (null_mut(), 0);
    check(sam::SamCreateGroupInDomain(
        domain.0,
        &descriptor(&mut units),
        GROUP_WRITE_ACCOUNT,
        &mut handle,
        &mut id,
    ))?;
    if let Some(comment) = comment {
        if let Err(error) = store(handle, 4, &comment) {
            check(sam::SamDeleteGroup(handle))?;
            return Err(error);
        }
    }
    drop(SamHandle(handle));
    Ok(())
}

pub unsafe extern "win64" fn NetGroupAdd(
    server: LPCWSTR,
    level: DWORD,
    row: *const u8,
    field: *mut DWORD,
) -> DWORD {
    create(server, level, row, field).err().unwrap_or(0)
}

unsafe fn modify(
    server: LPCWSTR,
    current: LPCWSTR,
    level: DWORD,
    row: *const u8,
    field: *mut DWORD,
) -> Result<(), DWORD> {
    net::local_request(server)?;
    let previous = required_name(current)?;
    let (name, comment) = info(level, row, false, field)?;
    let domain = open_domain(&make_domain_sid())?;
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = account_id(&domain, Objects::Groups, &previous)?.ok_or(NERR_GROUP_NOT_FOUND)?;
    if id < 1000 {
        return Err(SPECIAL_GROUP);
    }
    let mut handle = null_mut();
    check(sam::SamOpenGroup(
        domain.0,
        GROUP_WRITE_ACCOUNT,
        id,
        &mut handle,
    ))?;
    let group = SamHandle(handle);
    if let Some(name) = name {
        if !compare(&name, &previous).is_eq() {
            net::check_local_alias(&state, &name, None)?;
            check_new_alias(&name)?;
        }
        store(group.0, 2, &name)?;
    }
    if let Some(comment) = comment {
        store(group.0, 4, &comment)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn NetGroupSetInfo(
    server: LPCWSTR,
    current: LPCWSTR,
    level: DWORD,
    row: *const u8,
    field: *mut DWORD,
) -> DWORD {
    modify(server, current, level, row, field)
        .err()
        .unwrap_or(0)
}

unsafe fn delete(server: LPCWSTR, name: LPCWSTR) -> Result<(), DWORD> {
    net::local_request(server)?;
    let name = required_name(name)?;
    let domain = open_domain(&make_domain_sid())?;
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = account_id(&domain, Objects::Groups, &name)?.ok_or(NERR_GROUP_NOT_FOUND)?;
    if id < 1000 {
        return Err(SPECIAL_GROUP);
    }
    let group = open_group(&domain, id)?;
    check(sam::SamDeleteGroup(group.0))?;
    // SamDeleteGroup consumes the handle.
    std::mem::forget(group);
    for user in &mut state.added_users {
        user.groups.retain(|member| *member != id);
    }
    for alias in &mut state.added_groups {
        alias.members.retain(|member| *member != id);
    }
    Ok(())
}

pub unsafe extern "win64" fn NetGroupDel(server: LPCWSTR, name: LPCWSTR) -> DWORD {
    delete(server, name).err().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn global_group_lifecycle_preserves_rights_and_readback() {
        unsafe {
            let group_name = to_wide_z("PortableGuestSet");
            let comment = to_wide_z("initial label");
            let name = group_name.as_ptr();
            let row = [name, comment.as_ptr()];
            let mut field = 77;
            assert_eq!(NetGroupAdd(null(), 1, row.as_ptr().cast(), &mut field), 0);
            assert_eq!(field, 0);
            assert_eq!(
                NetGroupAdd(null(), 1, row.as_ptr().cast(), &mut field),
                net::NERR_GROUP_EXISTS
            );
            let info = group("portableguestset").unwrap();
            assert_eq!(info.comment, "initial label");
            let domain = open_domain(&make_domain_sid()).unwrap();
            let readonly = open_group(&domain, info.id).unwrap();
            assert_eq!(
                store(readonly.0, 4, "not written"),
                Err(net::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                sam::SamSetInformationGroup(domain.0, 4, null_mut()),
                sam::STATUS_INVALID_HANDLE
            );
            let mut writable_group = null_mut();
            assert_eq!(
                sam::SamOpenGroup(domain.0, GROUP_WRITE_ACCOUNT, info.id, &mut writable_group),
                sam::STATUS_SUCCESS
            );
            let writable_group = SamHandle(writable_group);
            assert_eq!(
                sam::SamSetInformationGroup(writable_group.0, 4, null_mut()),
                sam::STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                sam::SamSetInformationGroup(writable_group.0, 7, null_mut()),
                sam::STATUS_INVALID_INFO_CLASS
            );
            let mut builtin = null_mut();
            assert_eq!(
                sam::SamOpenGroup(
                    domain.0,
                    GROUP_WRITE_ACCOUNT,
                    net::DOMAIN_GROUP_RID_USERS,
                    &mut builtin
                ),
                sam::STATUS_SUCCESS
            );
            let builtin = SamHandle(builtin);
            assert_eq!(
                store(builtin.0, 2, "protected"),
                Err(net::ERROR_ACCESS_DENIED)
            );
            assert_eq!(group("portableguestset").unwrap().comment, "initial label");
            let guest = to_wide_z("Guest");
            let absent = to_wide_z("UnknownGuestSet");
            assert_eq!(NetGroupAddUser(null(), name, guest.as_ptr()), 0);
            assert_eq!(NetGroupAddUser(null(), name, guest.as_ptr()), USER_IN_GROUP);
            let invalid = [guest.as_ptr(), absent.as_ptr()];
            assert_eq!(
                NetGroupSetUsers(null(), name, 0, invalid.as_ptr().cast(), 2),
                net::NERR_USER_NOT_FOUND
            );
            assert_eq!(members("PortableGuestSet").unwrap()[0].name, "Guest");
            assert!(user_groups("Guest", None)
                .unwrap()
                .iter()
                .any(|g| g.name == "PortableGuestSet"));
            assert_eq!(NetGroupDelUser(null(), name, guest.as_ptr()), 0);
            assert_eq!(
                NetGroupDelUser(null(), name, guest.as_ptr()),
                USER_NOT_IN_GROUP
            );
            let renamed = to_wide_z("RenamedGuestSet");
            let renamed_row = [renamed.as_ptr(), absent.as_ptr()];
            assert_eq!(
                NetGroupSetInfo(null(), name, 1, renamed_row.as_ptr().cast(), null_mut()),
                0
            );
            assert_eq!(group("renamedguestset").unwrap().comment, "UnknownGuestSet");
            assert_eq!(NetGroupDel(null(), name), NERR_GROUP_NOT_FOUND);
            assert_eq!(NetGroupDel(null(), renamed.as_ptr()), 0);
            assert_eq!(
                store(writable_group.0, 2, "stale"),
                Err(NERR_GROUP_NOT_FOUND)
            );
        }
    }
}
