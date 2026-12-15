//! Standalone guest LSA policy, Win64 structures and notifications.
//! Wine 12.0-rc2 dlls/advapi32/{lsa.c,tests/lsa.c}, include/ntsecapi.h.
//! Copyright 1999 Juergen Schmied, 2002 Andriy Palamarchuk,
//! 2004 Mike McCormack, 2005 Hans Leidekker.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::ntdll::{STATUS_INVALID_INFO_CLASS, STATUS_OBJECT_NAME_NOT_FOUND};
use std::sync::Weak;

const POLICY_VIEW_AUDIT_INFORMATION: u32 = 2;
const POLICY_TRUST_ADMIN: u32 = 8;
const POLICY_SET_DEFAULT_QUOTA_LIMITS: u32 = 128;
const POLICY_SET_AUDIT_REQUIREMENTS: u32 = 256;
const POLICY_AUDIT_LOG_ADMIN: u32 = 512;
const POLICY_SERVER_ADMIN: u32 = 1024;

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

#[derive(Default)]
struct Notifications {
    by_class: HashMap<u32, Vec<Weak<handles::Event>>>,
    account_domain: Option<String>,
}

static NOTIFICATIONS: LazyLock<Mutex<Notifications>> = LazyLock::new(Mutex::default);

fn observe_account_domain(domain: &str) {
    let mut state = NOTIFICATIONS.lock().unwrap();
    let previous = state.account_domain.replace(domain.to_owned());
    if previous.is_none_or(|s| s == domain) {
        return;
    }
    let events: Vec<_> = state
        .by_class
        .get(&2)
        .into_iter()
        .flatten()
        .filter_map(Weak::upgrade)
        .collect();
    drop(state);
    for event in events {
        event.set();
    }
}

// Use the event object identity, as an event handle can be duplicated and its
// numeric slot can be used again after close. Administrative policy classes
// are immutable in the standalone guest, so registration itself never signals.
fn notify(class: u32, event: HANDLE, register: bool) -> NTSTATUS {
    if !(1..=8).contains(&class) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(object) = handles::get_as::<handles::Event>(event) else {
        return STATUS_INVALID_HANDLE;
    };
    if class == 2 {
        observe_account_domain(&crate::config::app_config().computer_name);
    }
    let weak = Arc::downgrade(&object);
    let mut state = NOTIFICATIONS.lock().unwrap();
    let entries = state.by_class.entry(class).or_default();
    entries.retain(|e| e.strong_count() != 0);
    match (
        register,
        entries.iter().position(|e| Weak::ptr_eq(e, &weak)),
    ) {
        (true, None) => {
            if entries.try_reserve(1).is_err() {
                return STATUS_NO_MEMORY;
            }
            entries.push(weak);
        }
        (true, Some(_)) => (),
        (false, Some(index)) => {
            entries.swap_remove(index);
        }
        (false, None) => return STATUS_OBJECT_NAME_NOT_FOUND,
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LsaRegisterPolicyChangeNotification(
    class: u32,
    event: HANDLE,
) -> NTSTATUS {
    notify(class, event, true)
}

pub unsafe extern "win64" fn LsaUnregisterPolicyChangeNotification(
    class: u32,
    event: HANDLE,
) -> NTSTATUS {
    notify(class, event, false)
}

// LSA_UNICODE_STRING holds a 16-bit byte count, including space for the
// terminator in MaximumLength. These two guest names need not be ASCII.
fn named_block(fixed: usize, text: &str, sid: Option<&[u8]>) -> Result<Block, NTSTATUS> {
    let bytes = text.encode_utf16().count() * 2;
    if bytes > 65532 || text.is_empty() || text.contains('\0') {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let tail = (bytes + 2).next_multiple_of(4);
    let mut block = Block::new(fixed, tail + sid.map_or(0, <[u8]>::len))?;
    block.put(0, &(bytes as u16).to_le_bytes());
    block.put(2, &((bytes + 2) as u16).to_le_bytes());
    block.pointer(8, fixed);
    for (i, c) in text.encode_utf16().enumerate() {
        block.put(fixed + 2 * i, &c.to_le_bytes());
    }
    block.tail += tail;
    if let Some(sid) = sid {
        block.sid(16, sid);
    }
    Ok(block)
}

pub unsafe extern "win64" fn LsaGetUserName(user: *mut *mut u8, domain: *mut *mut u8) -> NTSTATUS {
    if user.is_null() || !valid_outputs(&[(user as usize, 8), (domain as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        // Match Secur32's guest SAM name, independent of later environment edits.
        let (_, name) = crate::process::initial_env_vars()
            .into_iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("USERNAME"))
            .ok_or(STATUS_NONE_MAPPED)?;
        let user_block = named_block(16, &name, None)?;
        if !domain.is_null() {
            let computer = crate::config::app_config().computer_name;
            let domain_block = named_block(16, &computer, None)?;
            observe_account_domain(&computer);
            domain_block.publish(domain);
        }
        user_block.publish(user);
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaQueryInformationPolicy(
    handle: HANDLE,
    class: u32,
    output: *mut *mut u8,
) -> NTSTATUS {
    if output.is_null() || !valid_outputs(&[(output as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    status((|| {
        let access = match class {
            1 | 2 | 11 => POLICY_VIEW_AUDIT_INFORMATION,
            3 | 5..=9 | 12..=14 => POLICY_VIEW_LOCAL_INFORMATION,
            4 => POLICY_GET_PRIVATE_INFORMATION,
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        check_policy(handle, access)?;
        let result = match class {
            // Primary-domain information for a standalone workstation has
            // a workgroup name and a null SID, matching NetGetJoinInformation.
            3 => named_block(24, &crate::misc::netapi32::workgroup(), None)?,
            5 | 14 => {
                let computer = crate::config::app_config().computer_name;
                let sid = super::super::build_sid(5, &crate::advapi32::ACCOUNT_DOMAIN_SUBS);
                let block = named_block(24, &computer, Some(&sid))?;
                observe_account_domain(&computer);
                block
            }
            6 => {
                // PolicyServerRolePrimary, the local SAM is authoritative.
                let mut block = Block::new(4, 0)?;
                block.dword(0, 3);
                block
            }
            // Standalone workstation is PolicyServerRolePrimary and has no replica source.
            // POLICY_REPLICA_SOURCE_INFO holds two empty LSA_UNICODE_STRINGs (32 bytes on Win64).
            7 => Block::new(32, 0)?,
            // POLICY_DEFAULT_QUOTA_INFO wraps QUOTA_LIMITS (48 bytes on Win64).
            // Working-set defaults match kernel32::psapi::watch (50 / 345 4 KiB pages).
            8 => {
                let mut block = Block::new(48, 0)?;
                block.put(16, &(50u64 * 4096).to_le_bytes());
                block.put(24, &(345u64 * 4096).to_le_bytes());
                block
            }
            // POLICY_MODIFICATION_INFO: ModifiedId + DatabaseCreationTime (16 bytes).
            9 => {
                let mut block = Block::new(16, 0)?;
                block.put(0, &1i64.to_le_bytes());
                block.put(
                    8,
                    &(crate::kernel32::time::process_start_filetime() as i64).to_le_bytes(),
                );
                block
            }
            // No Active Directory domain, forest, GUID or domain SID.
            12 | 13 => named_block(72, &crate::misc::netapi32::workgroup(), None)?,
            1 | 2 | 4 | 11 => {
                log::warn!(
                    "LsaQueryInformationPolicy class {class} denied: audit/private policy requires administrative guest rights"
                );
                return Err(STATUS_ACCESS_DENIED);
            }
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        result.publish(output);
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaSetInformationPolicy(
    handle: HANDLE,
    class: u32,
    data: *const u8,
) -> NTSTATUS {
    if data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let access = match class {
        1 | 10 => POLICY_AUDIT_LOG_ADMIN,
        2 => POLICY_SET_AUDIT_REQUIREMENTS,
        3 | 5 | 12..=14 => POLICY_TRUST_ADMIN,
        6 | 7 => POLICY_SERVER_ADMIN,
        8 => POLICY_SET_DEFAULT_QUOTA_LIMITS,
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    policy_write(handle, access)
}

fn policy_write(handle: HANDLE, required: u32) -> NTSTATUS {
    debug_assert_ne!(required & !POLICY_EXECUTE, 0);
    if let Err(e) = check_policy(handle, required) {
        return e;
    }
    log::warn!(
        "LSA policy write denied (required={required:#x}): standalone guest policy is read-only"
    );
    STATUS_ACCESS_DENIED
}

fn guest_sid(sid: *const u8) -> Result<Vec<u8>, NTSTATUS> {
    let header = read::<8>(sid as usize).map_err(|_| STATUS_INVALID_SID)?;
    if header[0] != 1 || header[1] > 15 {
        return Err(STATUS_INVALID_SID);
    }
    let mut bytes = vec![0; 8 + 4 * header[1] as usize];
    if !copy_in(sid as usize, &mut bytes) || bytes[..8] != header {
        return Err(STATUS_INVALID_SID);
    }
    Ok(bytes)
}

fn read_right(ptr: *const u8) -> Result<String, NTSTATUS> {
    let name = unicode_string(ptr as usize)?;
    if !PRIVILEGES
        .iter()
        .any(|(privilege, _)| name.eq_ignore_ascii_case(privilege))
        && !accounts::SYSTEM_ACCESS_RIGHTS
            .iter()
            .any(|(_, right)| name.eq_ignore_ascii_case(right))
    {
        return Err(STATUS_NO_SUCH_PRIVILEGE);
    }
    Ok(name)
}

pub unsafe extern "win64" fn LsaOpenAccount(
    policy: HANDLE,
    sid: *const u8,
    desired: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    accounts::open_account(policy, sid, desired, out)
}

pub unsafe extern "win64" fn LsaGetSystemAccessAccount(handle: HANDLE, out: *mut u32) -> NTSTATUS {
    accounts::get_system_access_account(handle, out)
}

pub unsafe extern "win64" fn LsaEnumeratePrivilegesOfAccount(
    handle: HANDLE,
    out: *mut *mut u8,
) -> NTSTATUS {
    accounts::enumerate_privileges_of_account(handle, out)
}

fn valid_array_output(out: *mut *mut u8, count: *mut u32) -> bool {
    !out.is_null() && !count.is_null() && valid_outputs(&[(out as usize, 8), (count as usize, 4)])
}

pub unsafe extern "win64" fn LsaEnumerateAccountRights(
    handle: HANDLE,
    sid: *const u8,
    out: *mut *mut u8,
    count: *mut u32,
) -> NTSTATUS {
    if !valid_array_output(out, count) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    count.write_unaligned(0);
    status((|| {
        check_lookup(handle)?;
        let rights = accounts::account_rights_for_sid(&guest_sid(sid)?)
            .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
        if rights.is_empty() {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        let mut block = Block::new(
            rights.len() * 16,
            rights.iter().map(|r| string_space(r)).sum(),
        )?;
        for (i, name) in rights.iter().enumerate() {
            block.string(i * 16, name);
        }
        block.publish(out);
        count.write_unaligned(rights.len() as u32);
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaEnumerateAccountsWithUserRight(
    handle: HANDLE,
    name: *const u8,
    out: *mut *mut u8,
    count: *mut u32,
) -> NTSTATUS {
    if !valid_array_output(out, count) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    count.write_unaligned(0);
    status((|| {
        check_policy(handle, POLICY_VIEW_LOCAL_INFORMATION | POLICY_LOOKUP_NAMES)?;
        let filter = (!name.is_null()).then(|| read_right(name)).transpose()?;
        let sids = accounts::sids_with_user_right(filter.as_deref());
        if sids.is_empty() {
            return Err(STATUS_NO_MORE_ENTRIES);
        }
        let mut block = Block::new(sids.len() * 8, sids.iter().map(Vec::len).sum())?;
        for (i, sid) in sids.iter().enumerate() {
            block.sid(i * 8, sid);
        }
        block.publish(out);
        count.write_unaligned(sids.len() as u32);
        Ok(())
    })())
}

pub unsafe extern "win64" fn LsaEnumerateAccounts(
    handle: HANDLE,
    cursor: *mut u32,
    out: *mut *mut u8,
    preferred: u32,
    count: *mut u32,
) -> NTSTATUS {
    accounts::enumerate_accounts(handle, cursor, out, preferred, count)
}

pub unsafe extern "win64" fn LsaEnumerateTrustedDomains(
    handle: HANDLE,
    cursor: *mut u32,
    out: *mut *mut u8,
    preferred: u32,
    count: *mut u32,
) -> NTSTATUS {
    trust::enumerate_trusted_domains(handle, cursor, out, preferred, count, false)
}

pub unsafe extern "win64" fn LsaEnumerateTrustedDomainsEx(
    handle: HANDLE,
    cursor: *mut u32,
    out: *mut *mut u8,
    preferred: u32,
    count: *mut u32,
) -> NTSTATUS {
    trust::enumerate_trusted_domains(handle, cursor, out, preferred, count, true)
}

fn change_rights(
    handle: HANDLE,
    sid: *const u8,
    names: *const u8,
    count: u32,
    remove: bool,
    remove_all: bool,
) -> NTSTATUS {
    status((|| {
        check_lookup(handle)?;
        let sid = guest_sid(sid)?;
        let mut rights = Vec::new();
        if !remove_all {
            if names.is_null() || !(1..=1024).contains(&count) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for i in 0..count {
                rights.push(read_right(names.wrapping_add(i as usize * 16))?);
            }
        }
        accounts::change_rights(handle, sid, &rights, remove, remove_all)
    })())
}

pub unsafe extern "win64" fn LsaAddAccountRights(
    handle: HANDLE,
    sid: *const u8,
    names: *const u8,
    count: u32,
) -> NTSTATUS {
    change_rights(handle, sid, names, count, false, false)
}

pub unsafe extern "win64" fn LsaRemoveAccountRights(
    handle: HANDLE,
    sid: *const u8,
    all: u8,
    names: *const u8,
    count: u32,
) -> NTSTATUS {
    change_rights(handle, sid, names, count, true, all != 0)
}

pub unsafe extern "win64" fn LsaQueryTrustedDomainInfo(
    handle: HANDLE,
    sid: *const u8,
    class: u32,
    out: *mut *mut u8,
) -> NTSTATUS {
    trust::query_trusted_domain_by_sid(handle, sid, class, out)
}

pub unsafe extern "win64" fn LsaQueryTrustedDomainInfoByName(
    handle: HANDLE,
    name: *const u8,
    class: u32,
    out: *mut *mut u8,
) -> NTSTATUS {
    trust::query_trusted_domain_by_name(handle, name, class, out)
}

pub unsafe extern "win64" fn LsaOpenTrustedDomainByName(
    handle: HANDLE,
    name: *const u8,
    access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    trust::open_trusted_domain_by_name(handle, name, access, out)
}

pub unsafe extern "win64" fn LsaSetTrustedDomainInformation(
    handle: HANDLE,
    sid: *const u8,
    class: u32,
    data: *const u8,
) -> NTSTATUS {
    trust::set_trusted_domain_by_sid(handle, sid, class, data)
}

pub unsafe extern "win64" fn LsaSetTrustedDomainInfoByName(
    handle: HANDLE,
    name: *const u8,
    class: u32,
    data: *const u8,
) -> NTSTATUS {
    trust::set_trusted_domain_by_name(handle, name, class, data)
}

pub unsafe extern "win64" fn LsaDeleteTrustedDomain(handle: HANDLE, sid: *const u8) -> NTSTATUS {
    trust::delete_trusted_domain(handle, sid)
}

pub unsafe extern "win64" fn LsaCreateTrustedDomainEx(
    handle: HANDLE,
    domain: *const u8,
    auth: *const u8,
    access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    trust::create_trusted_domain_ex(handle, domain, auth, access, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    unsafe fn open(access: u32) -> HANDLE {
        let mut handle = null_mut();
        assert_eq!(
            LsaOpenPolicy(null(), [0; 48].as_ptr(), access, &mut handle),
            STATUS_SUCCESS
        );
        handle
    }

    #[test]
    fn domain_queries_have_owned_counted_names_and_a_standalone_identity() {
        unsafe {
            let policy = open(1);
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                LsaQueryInformationPolicy(policy, 2, out),
                STATUS_ACCESS_DENIED
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(LsaQueryInformationPolicy(policy, 3, out), STATUS_SUCCESS);
            let domain = out.read_unaligned();
            assert_eq!(unicode_string(domain as usize).unwrap(), "WORKGROUP");
            assert!(domain.add(16).cast::<*mut u8>().read_unaligned().is_null());
            assert_eq!(LsaFreeMemory(domain), STATUS_SUCCESS);
            assert_eq!(LsaQueryInformationPolicy(policy, 5, out), STATUS_SUCCESS);
            let domain = out.read_unaligned();
            assert_eq!(
                unicode_string(domain as usize).unwrap(),
                crate::config::app_config().computer_name
            );
            assert_eq!(
                guest_sid(domain.add(16).cast::<*const u8>().read_unaligned()).unwrap(),
                crate::advapi32::build_sid(5, &[21, 1000, 2000, 3000])
            );
            assert_eq!(LsaFreeMemory(domain), STATUS_SUCCESS);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
            assert_eq!(
                LsaQueryInformationPolicy(policy, 5, out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaGetUserName(null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let b = named_block(16, "玩家", None).unwrap();
            b.publish(out);
            let name = out.read_unaligned();
            assert_eq!(unicode_string(name as usize).unwrap(), "玩家");
            assert_eq!(LsaFreeMemory(name), STATUS_SUCCESS);
        }
    }

    #[test]
    fn account_view_is_independent_of_policy_access_and_lifetime() {
        unsafe {
            let policy = open(0);
            let mut storage = [0x55u8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut sid = crate::advapi32::token_user_sid();
            assert_eq!(
                LsaOpenAccount(policy, null(), 1, out),
                STATUS_INVALID_PARAMETER
            );
            sid[8] ^= 1;
            assert_eq!(
                LsaOpenAccount(policy, sid.as_ptr(), 1, out),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            sid[8] ^= 1;
            assert_eq!(
                LsaOpenAccount(policy, sid.as_ptr(), 2, out),
                STATUS_ACCESS_DENIED
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                LsaOpenAccount(policy, sid.as_ptr(), GENERIC_EXECUTE, out),
                0
            );
            let denied = out.read_unaligned();
            let mut mask = 99;
            assert_eq!(
                LsaGetSystemAccessAccount(denied, &mut mask),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(mask, 99);
            assert_eq!(LsaClose(denied), 0);
            assert_eq!(
                LsaOpenAccount(policy, sid.as_ptr(), MAXIMUM_ALLOWED, out),
                0
            );
            let account = out.read_unaligned();
            assert_eq!(LsaClose(policy), 0);
            assert_eq!(LsaGetSystemAccessAccount(account, &mut mask), 0);
            assert_eq!(mask, 0);
            assert_eq!(LsaEnumeratePrivilegesOfAccount(account, out.cast()), 0);
            let set = out.read_unaligned().cast::<u8>();
            assert_eq!((storage[0], storage[9]), (0x55, 0x55));
            assert_eq!(LsaClose(account), 0);
            assert_eq!(
                LsaGetSystemAccessAccount(account, &mut mask),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(set.cast::<u32>().read_unaligned(), 1);
            assert_eq!(set.add(8).cast::<u64>().read_unaligned(), 23);
            assert_eq!(LsaFreeMemory(set), 0);
        }
    }

    #[test]
    fn named_rights_share_account_handles_and_delete_empty_objects() {
        let _admin = crate::advapi32::test_admin_token();
        unsafe {
            let policy = open(POLICY_ALL_ACCESS);
            let sid = crate::advapi32::build_sid(5, &[21, 111, 222, 333, 2299]);
            let names = ["SeBatchLogonRight", "SeBackupPrivilege"];
            let mut block = Block::new(32, names.iter().map(|name| string_space(name)).sum()).unwrap();
            for (i, name) in names.iter().enumerate() {
                block.string(i * 16, name);
            }
            let mut rights = null_mut();
            block.publish(&mut rights);
            assert_eq!(LsaAddAccountRights(policy, sid.as_ptr(), rights, 2), STATUS_SUCCESS);
            let mut handle = null_mut();
            assert_eq!(LsaOpenAccount(policy, sid.as_ptr(), 1, &mut handle), STATUS_SUCCESS);
            let mut mask = 0;
            assert_eq!(LsaGetSystemAccessAccount(handle, &mut mask), STATUS_SUCCESS);
            assert_eq!(mask, 4);
            assert_eq!(LsaRemoveAccountRights(policy, sid.as_ptr(), 0, rights, 1), STATUS_SUCCESS);
            assert_eq!(LsaGetSystemAccessAccount(handle, &mut mask), STATUS_SUCCESS);
            assert_eq!(mask, 0);
            let mut result = null_mut();
            let mut count = 0;
            assert_eq!(LsaEnumerateAccountRights(policy, sid.as_ptr(), &mut result, &mut count), STATUS_SUCCESS);
            assert_eq!(count, 1);
            assert_eq!(unicode_string(result as usize).unwrap(), names[1]);
            assert_eq!(LsaFreeMemory(result), STATUS_SUCCESS);
            assert_eq!(LsaRemoveAccountRights(policy, sid.as_ptr(), 0, rights.add(16), 1), STATUS_SUCCESS);
            assert_eq!(LsaGetSystemAccessAccount(handle, &mut mask), STATUS_OBJECT_NAME_NOT_FOUND);
            assert_eq!(LsaFreeMemory(rights), STATUS_SUCCESS);
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn account_paging_filters_and_unavailable_administration() {
        unsafe {
            let policy = open(POLICY_EXECUTE);
            let mut accounts = null_mut();
            let mut count = 7;
            let mut cursor = 0;
            assert_eq!(
                LsaEnumerateTrustedDomainsEx(policy, &mut cursor, &mut accounts, 128, &mut count),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!((cursor, count), (0, 0));
            assert_eq!(
                LsaEnumerateAccounts(policy, &mut cursor, &mut accounts, 1, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!((cursor, count), (1, 1));
            let sid = accounts.cast::<*const u8>().read_unaligned();
            assert_eq!(guest_sid(sid).unwrap(), crate::advapi32::token_user_sid());
            let mut rights = null_mut();
            assert_eq!(
                LsaEnumerateAccountRights(policy, sid, &mut rights, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!(
                unicode_string(rights as usize).unwrap(),
                "SeChangeNotifyPrivilege"
            );
            assert_eq!(
                LsaAddAccountRights(policy, sid, rights, count),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaRemoveAccountRights(policy, sid, 1, null(), 0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(LsaFreeMemory(accounts), STATUS_SUCCESS);
            assert_eq!(
                LsaEnumerateAccountsWithUserRight(policy, rights, &mut accounts, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!(LsaFreeMemory(accounts), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(rights), STATUS_SUCCESS);
            assert_eq!(
                LsaEnumerateAccounts(policy, &mut cursor, &mut accounts, 1, &mut count),
                STATUS_NO_MORE_ENTRIES
            );
            assert!(accounts.is_null());
            assert_eq!(count, 0);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn policy_watchers_use_event_identity_and_do_not_signal_at_registration() {
        unsafe {
            let e = Arc::new(handles::Event::new(true, false, None));
            let first = handles::insert(e.clone());
            let other = handles::insert(e);
            assert_eq!(
                LsaRegisterPolicyChangeNotification(0, first),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaRegisterPolicyChangeNotification(2, first),
                STATUS_SUCCESS
            );
            assert!(handles::close(first));
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(other, 0), 258);
            observe_account_domain("test-policy-change");
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(other, 0), 0);
            assert_eq!(
                LsaUnregisterPolicyChangeNotification(2, other),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaUnregisterPolicyChangeNotification(2, other),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert!(handles::close(other));
            observe_account_domain(&crate::config::app_config().computer_name);
        }
    }

    #[test]
    fn standalone_replica_quota_modification_and_denied_writes() {
        unsafe {
            let policy = open(POLICY_VIEW_LOCAL_INFORMATION);
            let mut out = null_mut();
            // Class 7: PolicyReplicaSourceInformation (two empty LSA_UNICODE_STRINGs)
            assert_eq!(
                LsaQueryInformationPolicy(policy, 7, &mut out),
                STATUS_SUCCESS
            );
            assert!(!out.is_null());
            assert_eq!(std::slice::from_raw_parts(out, 32), &[0u8; 32]);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Class 8: PolicyDefaultQuotaInformation (QUOTA_LIMITS, 48 bytes)
            assert_eq!(
                LsaQueryInformationPolicy(policy, 8, &mut out),
                STATUS_SUCCESS
            );
            let quota = std::slice::from_raw_parts(out, 48);
            assert_eq!(u64::from_le_bytes(quota[0..8].try_into().unwrap()), 0);
            assert_eq!(u64::from_le_bytes(quota[8..16].try_into().unwrap()), 0);
            assert_eq!(
                u64::from_le_bytes(quota[16..24].try_into().unwrap()),
                50 * 4096
            );
            assert_eq!(
                u64::from_le_bytes(quota[24..32].try_into().unwrap()),
                345 * 4096
            );
            assert_eq!(u64::from_le_bytes(quota[32..40].try_into().unwrap()), 0);
            assert_eq!(u64::from_le_bytes(quota[40..48].try_into().unwrap()), 0);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Class 9: PolicyModificationInformation (ModifiedId + DatabaseCreationTime)
            assert_eq!(
                LsaQueryInformationPolicy(policy, 9, &mut out),
                STATUS_SUCCESS
            );
            let modi = std::slice::from_raw_parts(out, 16);
            assert_eq!(i64::from_le_bytes(modi[0..8].try_into().unwrap()), 1);
            assert_eq!(
                u64::from_le_bytes(modi[8..16].try_into().unwrap()),
                crate::kernel32::time::process_start_filetime()
            );
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Audit & private classes require rights never granted by LsaOpenPolicy.
            for denied_class in [1, 2, 4, 11] {
                assert_eq!(
                    LsaQueryInformationPolicy(policy, denied_class, &mut out),
                    STATUS_ACCESS_DENIED
                );
                assert!(out.is_null());
            }
            assert_eq!(
                LsaQueryInformationPolicy(policy, 10, &mut out),
                STATUS_INVALID_INFO_CLASS
            );

            // Policy write APIs reject non-admin handles with STATUS_ACCESS_DENIED
            // and invalid handles with STATUS_INVALID_HANDLE.
            let dummy = [0u8; 32];
            assert_eq!(
                LsaSetInformationPolicy(policy, 3, dummy.as_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaSetInformationPolicy(null_mut(), 3, dummy.as_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaStorePrivateData(policy, dummy.as_ptr(), null()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaDeleteTrustedDomain(policy, dummy.as_ptr()),
                STATUS_ACCESS_DENIED
            );
            let mut trust_handle = 1usize as HANDLE;
            assert_eq!(
                LsaCreateTrustedDomainEx(
                    policy,
                    dummy.as_ptr(),
                    dummy.as_ptr(),
                    0,
                    &mut trust_handle
                ),
                STATUS_ACCESS_DENIED
            );
            assert!(trust_handle.is_null());
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }
}
