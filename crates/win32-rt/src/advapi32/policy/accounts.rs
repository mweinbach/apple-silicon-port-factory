//! Process-local guest LSA Account object database and privilege/system-access APIs.
//!
//! Prototypes, access masks, `PRIVILEGE_SET` packing, and system-access mode bits follow:
//! - `[MS-LSAD]` §2.2.1.1.2 (Account Object Access Values), §2.2.1.2 (Account System Access
//!   Values), §2.2.5.4 (`LSAPR_PRIVILEGE_SET`), §3.1.4.5.1 (`LsarCreateAccount`, Opnum 10),
//!   §3.1.4.5.2 (`LsarEnumerateAccounts`, Opnum 11), §3.1.4.5.3 (`LsarOpenAccount`, Opnum 17),
//!   §3.1.4.5.4 (`LsarEnumeratePrivilegesAccount`, Opnum 18), §3.1.4.5.5
//!   (`LsarAddPrivilegesToAccount`, Opnum 19), §3.1.4.5.6
//!   (`LsarRemovePrivilegesFromAccount`, Opnum 20), §3.1.4.5.7
//!   (`LsarGetSystemAccessAccount`, Opnum 23), §3.1.4.5.8
//!   (`LsarSetSystemAccessAccount`, Opnum 24), and §3.1.4.9.4 (`LsarDeleteObject`, Opnum 34).
//! - Windows SDK / MinGW-w64 `winnt.h` (`PRIVILEGE_SET`, `LUID_AND_ATTRIBUTES` under
//!   `pshpack4.h`) and `ntsecapi.h` (`POLICY_CREATE_ACCOUNT`, `SE_*_LOGON_NAME`).
//!
//! All state lives strictly inside a bounded, process-local, isolated guest policy database.
//! No runtime process/thread tokens, effective privileges, or host LSA/OS state are ever
//! read or modified. Administrative policy and account handle access rights are enforced
//! on every entry point without ACL bypass.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    caller_is_admin, check_policy, copy_in, read, valid_outputs, Block, GENERIC_ALL,
    GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, MAXIMUM_ALLOWED, POLICY_VIEW_LOCAL_INFORMATION,
    PRIVILEGES, STATUS_INVALID_SID, STATUS_NO_SUCH_PRIVILEGE,
};
use crate::handles;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_MORE_ENTRIES,
    STATUS_NO_MEMORY, STATUS_NO_MORE_ENTRIES, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const POLICY_CREATE_ACCOUNT: u32 = 0x0000_0010;

// [MS-LSAD] §2.2.1.1.2 Account Object Access Values.
const ACCOUNT_VIEW: u32 = 0x0000_0001;
const ACCOUNT_ADJUST_PRIVILEGES: u32 = 0x0000_0002;
const ACCOUNT_ADJUST_QUOTAS: u32 = 0x0000_0004;
const ACCOUNT_ADJUST_SYSTEM_ACCESS: u32 = 0x0000_0008;

const DELETE: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const STANDARD_RIGHTS_REQUIRED: u32 = DELETE | READ_CONTROL | WRITE_DAC | WRITE_OWNER;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;

const ACCOUNT_READ: u32 = READ_CONTROL | ACCOUNT_VIEW;
const ACCOUNT_WRITE: u32 =
    READ_CONTROL | ACCOUNT_ADJUST_PRIVILEGES | ACCOUNT_ADJUST_QUOTAS | ACCOUNT_ADJUST_SYSTEM_ACCESS;
const ACCOUNT_EXECUTE: u32 = READ_CONTROL;
const ACCOUNT_ALL_ACCESS: u32 = STANDARD_RIGHTS_REQUIRED
    | ACCOUNT_VIEW
    | ACCOUNT_ADJUST_PRIVILEGES
    | ACCOUNT_ADJUST_QUOTAS
    | ACCOUNT_ADJUST_SYSTEM_ACCESS;

// Non-administrative callers may only view/read existing accounts; mutations and
// deletion always require administrative rights.
const ACCOUNT_STANDARD_USER_ACCESS: u32 = ACCOUNT_READ | ACCOUNT_EXECUTE;

// [MS-LSAD] §2.2.1.2 Account System Access Values (`POLICY_MODE_*` / `SECURITY_ACCESS_*`).
const POLICY_MODE_INTERACTIVE: u32 = 0x0000_0001;
const POLICY_MODE_NETWORK: u32 = 0x0000_0002;
const POLICY_MODE_BATCH: u32 = 0x0000_0004;
const POLICY_MODE_SERVICE: u32 = 0x0000_0010;
const POLICY_MODE_DENY_INTERACTIVE: u32 = 0x0000_0040;
const POLICY_MODE_DENY_NETWORK: u32 = 0x0000_0080;
const POLICY_MODE_DENY_BATCH: u32 = 0x0000_0100;
const POLICY_MODE_DENY_SERVICE: u32 = 0x0000_0200;
const POLICY_MODE_REMOTE_INTERACTIVE: u32 = 0x0000_0400;
const POLICY_MODE_DENY_REMOTE_INTERACTIVE: u32 = 0x0000_0800;

const POLICY_MODE_ALL: u32 = POLICY_MODE_INTERACTIVE
    | POLICY_MODE_NETWORK
    | POLICY_MODE_BATCH
    | POLICY_MODE_SERVICE
    | POLICY_MODE_DENY_INTERACTIVE
    | POLICY_MODE_DENY_NETWORK
    | POLICY_MODE_DENY_BATCH
    | POLICY_MODE_DENY_SERVICE
    | POLICY_MODE_REMOTE_INTERACTIVE
    | POLICY_MODE_DENY_REMOTE_INTERACTIVE;

pub(super) const SYSTEM_ACCESS_RIGHTS: &[(u32, &str)] = &[
    (POLICY_MODE_INTERACTIVE, "SeInteractiveLogonRight"),
    (POLICY_MODE_NETWORK, "SeNetworkLogonRight"),
    (POLICY_MODE_BATCH, "SeBatchLogonRight"),
    (POLICY_MODE_SERVICE, "SeServiceLogonRight"),
    (POLICY_MODE_DENY_INTERACTIVE, "SeDenyInteractiveLogonRight"),
    (POLICY_MODE_DENY_NETWORK, "SeDenyNetworkLogonRight"),
    (POLICY_MODE_DENY_BATCH, "SeDenyBatchLogonRight"),
    (POLICY_MODE_DENY_SERVICE, "SeDenyServiceLogonRight"),
    (
        POLICY_MODE_REMOTE_INTERACTIVE,
        "SeRemoteInteractiveLogonRight",
    ),
    (
        POLICY_MODE_DENY_REMOTE_INTERACTIVE,
        "SeDenyRemoteInteractiveLogonRight",
    ),
];

// Defensive bounds for the isolated process-local guest account policy database.
const MAX_ACCOUNTS: usize = 256;
const MAX_PRIVILEGES_PER_CALL: usize = 256;
const LUID_AND_ATTRIBUTES_SIZE: usize = 12;

struct AccountObject {
    sid: Vec<u8>,
    deleted: bool,
    privileges: Vec<(u64, u32)>,
    system_access: u32,
}

/// Kernel-object backing for an open `LSA_HANDLE` referencing a guest LSA Account object.
/// Wire `accounts::is_account_handle(handle)` into `policy::LsaClose` and
/// `accounts::delete_account_handle(handle)` into `secrets::LsaDelete`.
pub(super) struct AccountHandle {
    access: u32,
    object: Arc<Mutex<AccountObject>>,
}

impl handles::KObject for AccountHandle {
    fn type_name(&self) -> &'static str {
        "LsaAccount"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct AccountStore {
    records: Vec<Arc<Mutex<AccountObject>>>,
}

impl AccountStore {
    fn new() -> Self {
        // Seed the isolated policy database with the standalone guest user account
        // matching the default token's baseline privilege catalog. Subsequent edits
        // to this policy record never modify actual runtime token privileges.
        let default_account = Arc::new(Mutex::new(AccountObject {
            sid: super::super::token_user_sid(),
            deleted: false,
            privileges: super::super::token_default_privileges(),
            system_access: 0,
        }));
        Self {
            records: vec![default_account],
        }
    }
}

static ACCOUNTS: LazyLock<Mutex<AccountStore>> = LazyLock::new(|| Mutex::new(AccountStore::new()));

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

fn is_known_privilege(luid: u64) -> bool {
    PRIVILEGES.iter().any(|(_, id)| u64::from(*id) == luid)
}

fn read_sid(addr: usize) -> Result<Vec<u8>, NTSTATUS> {
    if addr == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let header = read::<8>(addr).map_err(|_| STATUS_INVALID_SID)?;
    if header[0] != 1 || header[1] > 15 {
        return Err(STATUS_INVALID_SID);
    }
    let mut bytes = vec![0u8; 8 + 4 * header[1] as usize];
    if !copy_in(addr, &mut bytes) || bytes[..8] != header {
        return Err(STATUS_INVALID_SID);
    }
    Ok(bytes)
}

fn resolve_account_access(desired: u32, max_allowed: u32) -> Result<u32, NTSTATUS> {
    if desired & ACCESS_SYSTEM_SECURITY != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    let want_max = desired & MAXIMUM_ALLOWED != 0;
    let mut mapped = desired
        & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED);
    if desired & GENERIC_READ != 0 {
        mapped |= ACCOUNT_READ;
    }
    if desired & GENERIC_WRITE != 0 {
        mapped |= ACCOUNT_WRITE;
    }
    if desired & GENERIC_EXECUTE != 0 {
        mapped |= ACCOUNT_EXECUTE;
    }
    if desired & GENERIC_ALL != 0 {
        mapped |= ACCOUNT_ALL_ACCESS;
    }
    if mapped & !ACCOUNT_ALL_ACCESS != 0 || mapped & !max_allowed != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(if want_max { max_allowed } else { mapped })
}

fn resolve_account_handle(handle: HANDLE, required: u32) -> Result<Arc<AccountHandle>, NTSTATUS> {
    let account = handles::get_as::<AccountHandle>(handle).ok_or(STATUS_INVALID_HANDLE)?;
    if account.access & required != required {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(account)
}

// Parse and validate an entire Win64 `PRIVILEGE_SET` (packed 12-byte
// `LUID_AND_ATTRIBUTES` records starting at offset 8) before any mutation so
// partial invalid sets fail atomically.
fn read_privilege_set(addr: usize) -> Result<Vec<(u64, u32)>, NTSTATUS> {
    if addr == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let hdr = read::<8>(addr)?;
    let count = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
    if count > MAX_PRIVILEGES_PER_CALL {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let entries_addr = addr.checked_add(8).ok_or(STATUS_INVALID_PARAMETER)?;
    let total_bytes = count
        .checked_mul(LUID_AND_ATTRIBUTES_SIZE)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    let mut raw = vec![0u8; total_bytes];
    if !copy_in(entries_addr, &mut raw) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut entries = Vec::with_capacity(count);
    for chunk in raw.chunks_exact(LUID_AND_ATTRIBUTES_SIZE) {
        let luid = u64::from_le_bytes(chunk[0..8].try_into().unwrap());
        let attrs = u32::from_le_bytes(chunk[8..12].try_into().unwrap());
        if !is_known_privilege(luid) {
            return Err(STATUS_NO_SUCH_PRIVILEGE);
        }
        entries.push((luid, attrs));
    }
    Ok(entries)
}

/// `[MS-LSAD]` §3.1.4.5.1 (`LsarCreateAccount`, Opnum 10).
///
/// Creates a new Account object in the isolated guest LSA policy database with no
/// privileges and zero system-access flags. Requires a valid `Policy` handle holding
/// `POLICY_CREATE_ACCOUNT`.
pub unsafe extern "win64" fn LsaCreateAccount(
    policy_handle: HANDLE,
    account_sid: *const u8,
    desired_access: u32,
    account_handle: *mut HANDLE,
) -> NTSTATUS {
    if account_handle.is_null() || !valid_outputs(&[(account_handle as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    account_handle.write_unaligned(null_mut());
    if account_sid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(policy_handle, POLICY_CREATE_ACCOUNT)?;
        let sid = read_sid(account_sid as usize)?;
        let granted = resolve_account_access(desired_access, ACCOUNT_ALL_ACCESS)?;

        let mut store = ACCOUNTS.lock().unwrap();
        if store.records.iter().any(|entry| entry.lock().unwrap().sid == sid) {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        if store.records.len() >= MAX_ACCOUNTS {
            return Err(STATUS_NO_MEMORY);
        }
        let object = Arc::new(Mutex::new(AccountObject {
            sid,
            deleted: false,
            privileges: Vec::new(),
            system_access: 0,
        }));
        store.records.push(Arc::clone(&object));
        drop(store);

        account_handle.write_unaligned(handles::insert(Arc::new(AccountHandle {
            access: granted,
            object,
        })));
        Ok(())
    })())
}

/// `[MS-LSAD]` §3.1.4.5.5 (`LsarAddPrivilegesToAccount`, Opnum 19).
///
/// Atomically adds privileges (or updates attributes of existing privileges) on an
/// isolated guest LSA Account object. Requires `ACCOUNT_ADJUST_PRIVILEGES`. Does not
/// alter any runtime process or thread token.
pub unsafe extern "win64" fn LsaAddPrivilegesToAccount(
    account_handle: HANDLE,
    privileges: *const u8,
) -> NTSTATUS {
    if privileges.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        let account = resolve_account_handle(account_handle, ACCOUNT_ADJUST_PRIVILEGES)?;
        let entries = read_privilege_set(privileges as usize)?;
        let mut obj = account.object.lock().unwrap();
        if obj.deleted {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        for (luid, attrs) in entries {
            if let Some(existing) = obj.privileges.iter_mut().find(|(id, _)| *id == luid) {
                existing.1 = attrs;
            } else {
                obj.privileges.push((luid, attrs));
            }
        }
        Ok(())
    })())
}

/// `[MS-LSAD]` §3.1.4.5.6 (`LsarRemovePrivilegesFromAccount`, Opnum 20).
///
/// Atomically removes all privileges (`all_privileges != 0`, `privileges == NULL`) or
/// the specified privilege LUIDs (`all_privileges == 0`, `privileges != NULL`) from an
/// isolated guest LSA Account object. Requires `ACCOUNT_ADJUST_PRIVILEGES`.
pub unsafe extern "win64" fn LsaRemovePrivilegesFromAccount(
    account_handle: HANDLE,
    all_privileges: u8,
    privileges: *const u8,
) -> NTSTATUS {
    let remove_all = all_privileges != 0;
    if (remove_all && !privileges.is_null()) || (!remove_all && privileges.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        let account = resolve_account_handle(account_handle, ACCOUNT_ADJUST_PRIVILEGES)?;
        let to_remove = if remove_all {
            Vec::new()
        } else {
            read_privilege_set(privileges as usize)?
        };
        let mut obj = account.object.lock().unwrap();
        if obj.deleted {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        if remove_all {
            obj.privileges.clear();
        } else {
            obj.privileges
                .retain(|(id, _)| !to_remove.iter().any(|(rem, _)| rem == id));
        }
        Ok(())
    })())
}

/// `[MS-LSAD]` §3.1.4.5.8 (`LsarSetSystemAccessAccount`, Opnum 24).
///
/// Replaces the `POLICY_MODE_*` system-access logon flags on an isolated guest LSA
/// Account object. Requires `ACCOUNT_ADJUST_SYSTEM_ACCESS`.
pub unsafe extern "win64" fn LsaSetSystemAccessAccount(
    account_handle: HANDLE,
    system_access: u32,
) -> NTSTATUS {
    status((|| {
        let account = resolve_account_handle(account_handle, ACCOUNT_ADJUST_SYSTEM_ACCESS)?;
        if system_access & !POLICY_MODE_ALL != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut obj = account.object.lock().unwrap();
        if obj.deleted {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        obj.system_access = system_access;
        Ok(())
    })())
}

// ---------------------------------------------------------------------------
// Integration helpers for parent wiring into policy.rs, policy_state.rs, and
// policy/secrets.rs (LsaClose, LsaDelete, LsaOpenAccount, account queries,
// and account/right enumerations).
// ---------------------------------------------------------------------------

/// Returns `true` when `handle` refers to an open `AccountHandle` (for `LsaClose`
/// and wrong-object-type detection in `secrets::resolve_secret_handle`).
pub(super) fn is_account_handle(handle: HANDLE) -> bool {
    handles::get_as::<AccountHandle>(handle).is_some()
}

/// MS-LSAD 3.1.4.5. Add/remove named rights against the same records as the
/// account-handle operations. Resolve the entire input before changing a SID.
pub(super) fn change_rights(
    policy: HANDLE,
    sid: Vec<u8>,
    names: &[String],
    remove: bool,
    all: bool,
) -> Result<(), NTSTATUS> {
    if !caller_is_admin() {
        return Err(STATUS_ACCESS_DENIED);
    }
    let mut modes = 0;
    let mut ids = Vec::new();
    for name in names {
        if let Some(&(bit, _)) = SYSTEM_ACCESS_RIGHTS.iter().find(|(_, r)| r.eq_ignore_ascii_case(name)) {
            modes |= bit;
        } else if let Some(&(_, id)) = PRIVILEGES.iter().find(|(p, _)| p.eq_ignore_ascii_case(name)) {
            ids.push(u64::from(id));
        } else {
            return Err(STATUS_NO_SUCH_PRIVILEGE);
        }
    }
    let mut store = ACCOUNTS.lock().unwrap();
    let index = match store.records.iter().position(|r| r.lock().unwrap().sid == sid) {
        Some(index) => index,
        None if remove => return Err(STATUS_OBJECT_NAME_NOT_FOUND),
        None => {
            check_policy(policy, POLICY_CREATE_ACCOUNT)?;
            if store.records.len() >= MAX_ACCOUNTS {
                return Err(STATUS_NO_MEMORY);
            }
            store.records.push(Arc::new(Mutex::new(AccountObject {
                sid, deleted: false, system_access: 0, privileges: Vec::new(),
            })));
            store.records.len() - 1
        }
    };
    let mut obj = store.records[index].lock().unwrap();
    if !remove {
        obj.system_access |= modes;
        for id in ids {
            if !obj.privileges.iter().any(|&(existing, _)| existing == id) {
                obj.privileges.push((id, 0));
            }
        }
    } else {
        obj.system_access &= !modes;
        obj.privileges.retain(|(id, _)| !ids.contains(id));
        if all || (obj.privileges.is_empty() && obj.system_access == 0) {
            obj.deleted = true;
            obj.privileges.clear();
            obj.system_access = 0;
            drop(obj);
            store.records.remove(index);
        }
    }
    Ok(())
}

/// Handles `LsaDelete` when `handle` refers to an `AccountHandle`.
/// Returns `None` if `handle` is not an `AccountHandle`.
pub(super) fn delete_account_handle(handle: HANDLE) -> Option<NTSTATUS> {
    let account = handles::get_as::<AccountHandle>(handle)?;
    if account.access & DELETE == 0 {
        return Some(STATUS_ACCESS_DENIED);
    }
    {
        let mut store = ACCOUNTS.lock().unwrap();
        let mut obj = account.object.lock().unwrap();
        if obj.deleted {
            return Some(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        obj.deleted = true;
        obj.privileges.clear();
        obj.system_access = 0;
        store
            .records
            .retain(|entry| !Arc::ptr_eq(entry, &account.object));
    }
    if handles::close(handle) {
        Some(STATUS_SUCCESS)
    } else {
        Some(STATUS_INVALID_HANDLE)
    }
}

/// Helper for `policy_state::LsaOpenAccount` (`[MS-LSAD]` §3.1.4.5.3, Opnum 17).
/// Opens an `AccountHandle` for any existing account in the isolated guest policy DB,
/// enforcing `ACCOUNT_STANDARD_USER_ACCESS` for standard callers and `ACCOUNT_ALL_ACCESS`
/// for elevated administrative callers.
pub(super) unsafe fn open_account(
    policy: HANDLE,
    sid: *const u8,
    desired: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    status((|| {
        // PolicyHandle must be valid, but access is checked against the account object.
        check_policy(policy, 0)?;
        let sid_bytes = read_sid(sid as usize)?;
        let object = {
            let store = ACCOUNTS.lock().unwrap();
            store
                .records
                .iter()
                .find(|entry| entry.lock().unwrap().sid == sid_bytes)
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
        };
        let max_allowed = if caller_is_admin() {
            ACCOUNT_ALL_ACCESS
        } else {
            ACCOUNT_STANDARD_USER_ACCESS
        };
        let granted = resolve_account_access(desired, max_allowed)?;
        out.write_unaligned(handles::insert(Arc::new(AccountHandle {
            access: granted,
            object,
        })));
        Ok(())
    })())
}

/// Helper for `policy_state::LsaGetSystemAccessAccount` (`[MS-LSAD]` §3.1.4.5.7, Opnum 23).
pub(super) unsafe fn get_system_access_account(handle: HANDLE, out: *mut u32) -> NTSTATUS {
    status((|| {
        let account = resolve_account_handle(handle, ACCOUNT_VIEW)?;
        if out.is_null() || !valid_outputs(&[(out as usize, 4)]) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let obj = account.object.lock().unwrap();
        if obj.deleted {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        out.write_unaligned(obj.system_access);
        Ok(())
    })())
}

/// Helper for `policy_state::LsaEnumeratePrivilegesOfAccount` (`[MS-LSAD]` §3.1.4.5.4, Opnum 18).
pub(super) unsafe fn enumerate_privileges_of_account(
    handle: HANDLE,
    out: *mut *mut u8,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    status((|| {
        let account = resolve_account_handle(handle, ACCOUNT_VIEW)?;
        let privileges = {
            let obj = account.object.lock().unwrap();
            if obj.deleted {
                return Err(STATUS_OBJECT_NAME_NOT_FOUND);
            }
            obj.privileges.clone()
        };
        // PRIVILEGE_SET has a zero Control field and packed 12-byte
        // LUID_AND_ATTRIBUTES records, even on Win64.
        let mut block = Block::new(8 + LUID_AND_ATTRIBUTES_SIZE * privileges.len(), 0)?;
        block.dword(0, privileges.len() as u32);
        for (i, (id, attributes)) in privileges.iter().enumerate() {
            block.put(8 + i * LUID_AND_ATTRIBUTES_SIZE, &id.to_le_bytes());
            block.dword(16 + i * LUID_AND_ATTRIBUTES_SIZE, *attributes);
        }
        block.publish(out);
        Ok(())
    })())
}

/// Helper for `policy_state::LsaEnumerateAccounts` (`[MS-LSAD]` §3.1.4.5.2, Opnum 11).
/// Pages active account SIDs from the isolated policy database honoring `PreferredMaximumLength`.
pub(super) unsafe fn enumerate_accounts(
    handle: HANDLE,
    cursor: *mut u32,
    out: *mut *mut u8,
    preferred: u32,
    count: *mut u32,
) -> NTSTATUS {
    if cursor.is_null()
        || out.is_null()
        || count.is_null()
        || !valid_outputs(&[
            (cursor as usize, 4),
            (out as usize, 8),
            (count as usize, 4),
        ])
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw) = read::<4>(cursor as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let start = u32::from_le_bytes(raw) as usize;
    out.write_unaligned(null_mut());
    count.write_unaligned(0);
    if let Err(st) = check_policy(handle, POLICY_VIEW_LOCAL_INFORMATION) {
        return st;
    }
    let sids: Vec<Vec<u8>> = {
        let store = ACCOUNTS.lock().unwrap();
        store
            .records
            .iter()
            .filter_map(|entry| {
                let obj = entry.lock().unwrap();
                (!obj.deleted).then(|| obj.sid.clone())
            })
            .collect()
    };
    if start >= sids.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    const ENTRY_SIZE: usize = 8;
    let mut take = 0usize;
    let mut tail = 0usize;
    for sid in &sids[start..] {
        take += 1;
        tail += sid.len();
        if take * ENTRY_SIZE + tail >= preferred as usize {
            break;
        }
    }
    let mut block = match Block::new(take * ENTRY_SIZE, tail) {
        Ok(block) => block,
        Err(st) => return st,
    };
    let end = start + take;
    for (i, sid) in sids[start..end].iter().enumerate() {
        block.sid(i * ENTRY_SIZE, sid);
    }
    block.publish(out);
    count.write_unaligned(take as u32);
    cursor.write_unaligned(end as u32);
    if end < sids.len() {
        STATUS_MORE_ENTRIES
    } else {
        STATUS_SUCCESS
    }
}

/// Helper for `policy_state::LsaEnumerateAccountRights`.
/// Returns `None` if `sid` is not present in the isolated account database, or `Some(rights)`
/// containing both assigned privilege names and `POLICY_MODE_*` logon right names.
pub(super) fn account_rights_for_sid(sid: &[u8]) -> Option<Vec<&'static str>> {
    let store = ACCOUNTS.lock().unwrap();
    let entry = store
        .records
        .iter()
        .find(|entry| entry.lock().unwrap().sid == sid)?;
    let obj = entry.lock().unwrap();
    if obj.deleted {
        return None;
    }
    let mut rights = Vec::new();
    for &(luid, _) in &obj.privileges {
        if let Some(&(name, _)) = PRIVILEGES.iter().find(|(_, id)| u64::from(*id) == luid) {
            rights.push(name);
        }
    }
    for &(bit, name) in SYSTEM_ACCESS_RIGHTS {
        if obj.system_access & bit != 0 {
            rights.push(name);
        }
    }
    Some(rights)
}

/// Helper for `policy_state::LsaEnumerateAccountsWithUserRight`.
/// When `right` is `None`, returns all active account SIDs in the database.
/// When `right` is `Some(name)`, returns all active account SIDs holding that privilege or logon right.
pub(super) fn sids_with_user_right(right: Option<&str>) -> Vec<Vec<u8>> {
    let filter_luid = right.and_then(|name| {
        PRIVILEGES
            .iter()
            .find(|(p, _)| p.eq_ignore_ascii_case(name))
            .map(|&(_, id)| u64::from(id))
    });
    let filter_mode = right.and_then(|name| {
        SYSTEM_ACCESS_RIGHTS
            .iter()
            .find(|(_, r)| r.eq_ignore_ascii_case(name))
            .map(|&(bit, _)| bit)
    });
    let store = ACCOUNTS.lock().unwrap();
    store
        .records
        .iter()
        .filter_map(|entry| {
            let obj = entry.lock().unwrap();
            if obj.deleted {
                return None;
            }
            let matches = match right {
                None => true,
                Some(_) => {
                    filter_luid.is_some_and(|id| obj.privileges.iter().any(|(p, _)| *p == id))
                        || filter_mode.is_some_and(|bit| obj.system_access & bit != 0)
                }
            };
            matches.then(|| obj.sid.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{LsaClose, LsaFreeMemory, LsaOpenPolicy, POLICY_ALL_ACCESS, POLICY_EXECUTE};
    use super::*;
    use std::ptr::null;

    struct AccountStoreGuard {
        sids: Vec<Vec<u8>>,
    }

    impl AccountStoreGuard {
        fn new(sids: &[&[u8]]) -> Self {
            Self {
                sids: sids.iter().map(|s| s.to_vec()).collect(),
            }
        }
    }

    impl Drop for AccountStoreGuard {
        fn drop(&mut self) {
            let mut store = ACCOUNTS.lock().unwrap();
            store.records.retain(|entry| {
                let obj = entry.lock().unwrap();
                !self.sids.contains(&obj.sid)
            });
        }
    }

    fn make_account_sid(domain_id: u32, rid: u32) -> Vec<u8> {
        super::super::super::build_sid(5, &[21, 9100, domain_id, rid])
    }

    unsafe fn open_policy(access: u32) -> HANDLE {
        let mut handle = null_mut();
        assert_eq!(
            LsaOpenPolicy(null(), [0u8; 48].as_ptr(), access, &mut handle),
            STATUS_SUCCESS
        );
        assert!(!handle.is_null());
        handle
    }

    // Build an unaligned Win64 PRIVILEGE_SET placed at byte offset 1 with sentinel guard bytes.
    fn pack_unaligned_priv_set(control: u32, items: &[(u64, u32)]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(2 + 8 + items.len() * LUID_AND_ATTRIBUTES_SIZE);
        raw.push(0xA5);
        raw.extend_from_slice(&(items.len() as u32).to_le_bytes());
        raw.extend_from_slice(&control.to_le_bytes());
        for &(luid, attrs) in items {
            raw.extend_from_slice(&luid.to_le_bytes());
            raw.extend_from_slice(&attrs.to_le_bytes());
        }
        raw.push(0xA5);
        raw
    }

    // Build an unaligned SID placed at byte offset 1 with sentinel guard bytes.
    fn pack_unaligned_sid(sid: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(sid.len() + 2);
        raw.push(0x5A);
        raw.extend_from_slice(sid);
        raw.push(0x5A);
        raw
    }

    unsafe fn read_enumerated_privs(buf: *const u8) -> Vec<(u64, u32)> {
        let count = buf.cast::<u32>().read_unaligned() as usize;
        let control = buf.add(4).cast::<u32>().read_unaligned();
        assert_eq!(control, 0);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let base = buf.add(8 + i * LUID_AND_ATTRIBUTES_SIZE);
            let luid = base.cast::<u64>().read_unaligned();
            let attrs = base.add(8).cast::<u32>().read_unaligned();
            out.push((luid, attrs));
        }
        out
    }

    #[test]
    fn negative_access_validation_and_handle_type_boundaries() {
        unsafe {
            // Standard non-admin guest cannot obtain POLICY_CREATE_ACCOUNT via real LsaOpenPolicy.
            let mut denied_pol = 0x1234usize as HANDLE;
            assert_eq!(
                LsaOpenPolicy(
                    null(),
                    [0u8; 48].as_ptr(),
                    POLICY_CREATE_ACCOUNT,
                    &mut denied_pol
                ),
                STATUS_ACCESS_DENIED
            );
            assert!(denied_pol.is_null());

            let std_pol = open_policy(POLICY_EXECUTE);
            let sid = make_account_sid(1, 5001);
            let unaligned_sid = pack_unaligned_sid(&sid);
            let mut hslot = [0x33u8; 10];
            let hout = hslot.as_mut_ptr().add(1).cast::<HANDLE>();

            // NULL output handle, NULL SID, invalid policy handle, and standard-user policy handle.
            assert_eq!(
                LsaCreateAccount(std_pol, unaligned_sid.as_ptr().add(1), ACCOUNT_ALL_ACCESS, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            hout.write_unaligned(0x1111usize as HANDLE);
            assert_eq!(
                LsaCreateAccount(std_pol, null(), ACCOUNT_ALL_ACCESS, hout),
                STATUS_INVALID_PARAMETER
            );
            assert!(hout.read_unaligned().is_null());
            assert_eq!((hslot[0], hslot[9]), (0x33, 0x33));

            hout.write_unaligned(0x2222usize as HANDLE);
            assert_eq!(
                LsaCreateAccount(null_mut(), unaligned_sid.as_ptr().add(1), ACCOUNT_ALL_ACCESS, hout),
                STATUS_INVALID_HANDLE
            );
            assert!(hout.read_unaligned().is_null());

            hout.write_unaligned(0x3333usize as HANDLE);
            assert_eq!(
                LsaCreateAccount(std_pol, unaligned_sid.as_ptr().add(1), ACCOUNT_ALL_ACCESS, hout),
                STATUS_ACCESS_DENIED
            );
            assert!(hout.read_unaligned().is_null());

            // Non-account handles (Policy, NULL, Event) rejected with STATUS_INVALID_HANDLE.
            let privs = pack_unaligned_priv_set(0, &[(17, 2)]);
            let ev = handles::insert(Arc::new(handles::Event::new(true, false, None)));
            for bad_h in [null_mut(), std_pol, ev] {
                assert_eq!(LsaAddPrivilegesToAccount(bad_h, null()), STATUS_INVALID_PARAMETER);
                assert_eq!(
                    LsaAddPrivilegesToAccount(bad_h, privs.as_ptr().add(1)),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(
                    LsaRemovePrivilegesFromAccount(bad_h, 0, null()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    LsaRemovePrivilegesFromAccount(bad_h, 1, privs.as_ptr().add(1)),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    LsaRemovePrivilegesFromAccount(bad_h, 1, null()),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(
                    LsaRemovePrivilegesFromAccount(bad_h, 0, privs.as_ptr().add(1)),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(
                    LsaSetSystemAccessAccount(bad_h, POLICY_MODE_INTERACTIVE),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(delete_account_handle(bad_h), None);
                assert!(!is_account_handle(bad_h));
            }
            assert!(handles::close(ev));

            // Standard user opening seeded guest user account gets view-only access:
            // all write/delete operations must fail with STATUS_ACCESS_DENIED.
            let default_sid = super::super::super::token_user_sid();
            assert_eq!(
                open_account(std_pol, default_sid.as_ptr(), ACCOUNT_ADJUST_PRIVILEGES, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                open_account(std_pol, default_sid.as_ptr(), ACCOUNT_ADJUST_SYSTEM_ACCESS, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                open_account(std_pol, default_sid.as_ptr(), DELETE, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                open_account(std_pol, default_sid.as_ptr(), MAXIMUM_ALLOWED, hout),
                STATUS_SUCCESS
            );
            let ro_acct = hout.read_unaligned();
            assert!(is_account_handle(ro_acct));
            assert_eq!(
                LsaAddPrivilegesToAccount(ro_acct, privs.as_ptr().add(1)),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaRemovePrivilegesFromAccount(ro_acct, 1, null()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaRemovePrivilegesFromAccount(ro_acct, 0, privs.as_ptr().add(1)),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaSetSystemAccessAccount(ro_acct, POLICY_MODE_INTERACTIVE),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(delete_account_handle(ro_acct), Some(STATUS_ACCESS_DENIED));
            assert_eq!(LsaClose(ro_acct), STATUS_SUCCESS);
            assert_eq!(LsaClose(std_pol), STATUS_SUCCESS);
        }
    }

    #[test]
    fn full_account_lifecycle_privileges_system_access_enumeration_and_isolation() {
        unsafe {
            let sid1 = make_account_sid(2, 6001);
            let sid2 = make_account_sid(2, 6002);
            let _guard = AccountStoreGuard::new(&[&sid1, &sid2]);

            // Snapshot actual runtime process token privileges before any LSA DB edits.
            let runtime_privs_before = super::super::super::TokenObj::resolve(-4isize as HANDLE, 0x0008)
                .unwrap()
                .snapshot()
                .privileges;

            let _admin = crate::advapi32::test_admin_token();
            let admin_pol = open_policy(POLICY_ALL_ACCESS);

            let unaligned_sid1 = pack_unaligned_sid(&sid1);
            let mut hslot = [0x77u8; 10];
            let hout = hslot.as_mut_ptr().add(1).cast::<HANDLE>();

            // Even with an elevated admin token, a POLICY_EXECUTE-only policy handle
            // lacks POLICY_CREATE_ACCOUNT and must fail with STATUS_ACCESS_DENIED.
            let exec_pol = open_policy(POLICY_EXECUTE);
            assert_eq!(
                LsaCreateAccount(exec_pol, unaligned_sid1.as_ptr().add(1), ACCOUNT_ALL_ACCESS, hout),
                STATUS_ACCESS_DENIED
            );
            assert!(hout.read_unaligned().is_null());
            assert_eq!(LsaClose(exec_pol), STATUS_SUCCESS);

            // Reject malformed SID, ACCESS_SYSTEM_SECURITY, and unknown access bits without creating.
            let bad_sid = [2u8, 1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0];
            assert_eq!(
                LsaCreateAccount(admin_pol, bad_sid.as_ptr(), ACCOUNT_ALL_ACCESS, hout),
                STATUS_INVALID_SID
            );
            assert_eq!(
                LsaCreateAccount(admin_pol, unaligned_sid1.as_ptr().add(1), ACCESS_SYSTEM_SECURITY, hout),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                LsaCreateAccount(admin_pol, unaligned_sid1.as_ptr().add(1), 0x0000_0010, hout),
                STATUS_ACCESS_DENIED
            );

            // Seeded guest account SID collides on LsaCreateAccount.
            let default_sid = super::super::super::token_user_sid();
            assert_eq!(
                LsaCreateAccount(admin_pol, default_sid.as_ptr(), ACCOUNT_ALL_ACCESS, hout),
                STATUS_OBJECT_NAME_COLLISION
            );

            // Create sid1 via unaligned SID + unaligned output slot.
            assert_eq!(
                LsaCreateAccount(admin_pol, unaligned_sid1.as_ptr().add(1), ACCOUNT_ALL_ACCESS, hout),
                STATUS_SUCCESS
            );
            let acct1 = hout.read_unaligned();
            assert!(!acct1.is_null() && is_account_handle(acct1));
            assert_eq!((hslot[0], hslot[9]), (0x77, 0x77));
            assert_eq!((unaligned_sid1[0], unaligned_sid1[unaligned_sid1.len() - 1]), (0x5A, 0x5A));

            // Duplicate creation collides.
            assert_eq!(
                LsaCreateAccount(admin_pol, sid1.as_ptr(), ACCOUNT_ALL_ACCESS, hout),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(hout.read_unaligned().is_null());

            // Initial state: 0 system access, 0 privileges, empty rights.
            let mut mask_raw = [0xEEu8; 6];
            let mask_out = mask_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(get_system_access_account(acct1, mask_out), STATUS_SUCCESS);
            assert_eq!(mask_out.read_unaligned(), 0);
            assert_eq!((mask_raw[0], mask_raw[5]), (0xEE, 0xEE));

            let mut buf_out = null_mut();
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert!(read_enumerated_privs(buf_out).is_empty());
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);
            assert_eq!(account_rights_for_sid(&sid1), Some(Vec::new()));

            // Add privileges (unaligned PRIVILEGE_SET) including SeBackup (17) and SeRestore (18).
            let add1 = pack_unaligned_priv_set(0, &[(17, 2), (18, 1)]);
            assert_eq!(LsaAddPrivilegesToAccount(acct1, add1.as_ptr().add(1)), STATUS_SUCCESS);
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert_eq!(read_enumerated_privs(buf_out), vec![(17, 2), (18, 1)]);
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);

            // Atomicity: a set containing valid SeDebug (20) + unknown LUID (99999) must fail
            // with STATUS_NO_SUCH_PRIVILEGE and leave the account untouched.
            let bad_add = pack_unaligned_priv_set(0, &[(20, 2), (99999, 0)]);
            assert_eq!(
                LsaAddPrivilegesToAccount(acct1, bad_add.as_ptr().add(1)),
                STATUS_NO_SUCH_PRIVILEGE
            );
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert_eq!(read_enumerated_privs(buf_out), vec![(17, 2), (18, 1)]);
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);

            // Re-adding an existing privilege updates attributes in place without duplicating;
            // duplicates inside the same call keep the last attributes.
            let upd = pack_unaligned_priv_set(1, &[(17, 1), (17, 3), (20, 2)]);
            assert_eq!(LsaAddPrivilegesToAccount(acct1, upd.as_ptr().add(1)), STATUS_SUCCESS);
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert_eq!(read_enumerated_privs(buf_out), vec![(17, 3), (18, 1), (20, 2)]);
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);

            // Zero-count privilege set is a valid no-op.
            let empty_set = pack_unaligned_priv_set(0, &[]);
            assert_eq!(LsaAddPrivilegesToAccount(acct1, empty_set.as_ptr().add(1)), STATUS_SUCCESS);
            assert_eq!(
                LsaRemovePrivilegesFromAccount(acct1, 0, empty_set.as_ptr().add(1)),
                STATUS_SUCCESS
            );

            // Over-limit PrivilegeCount (> MAX_PRIVILEGES_PER_CALL) rejected cleanly.
            let mut huge_hdr = [0u8; 8];
            huge_hdr[0..4].copy_from_slice(&((MAX_PRIVILEGES_PER_CALL as u32) + 1).to_le_bytes());
            assert_eq!(
                LsaAddPrivilegesToAccount(acct1, huge_hdr.as_ptr()),
                STATUS_INVALID_PARAMETER
            );

            // Atomic remove failure: valid LUID + unknown LUID must not remove the valid one.
            let bad_rem = pack_unaligned_priv_set(0, &[(17, 0), (88888, 0)]);
            assert_eq!(
                LsaRemovePrivilegesFromAccount(acct1, 0, bad_rem.as_ptr().add(1)),
                STATUS_NO_SUCH_PRIVILEGE
            );
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert_eq!(read_enumerated_privs(buf_out), vec![(17, 3), (18, 1), (20, 2)]);
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);

            // Remove specific LUIDs (including a valid-but-absent LUID 19 as no-op).
            let rem_some = pack_unaligned_priv_set(0, &[(18, 0), (19, 0)]);
            assert_eq!(
                LsaRemovePrivilegesFromAccount(acct1, 0, rem_some.as_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert_eq!(read_enumerated_privs(buf_out), vec![(17, 3), (20, 2)]);
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);

            // System access flags: reject reserved/unknown bits atomically; accept valid mask.
            assert_eq!(
                LsaSetSystemAccessAccount(acct1, 0x0000_0008),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaSetSystemAccessAccount(acct1, 0x0000_0020),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaSetSystemAccessAccount(acct1, 0x0000_1000),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(get_system_access_account(acct1, mask_out), STATUS_SUCCESS);
            assert_eq!(mask_out.read_unaligned(), 0);

            let modes = POLICY_MODE_INTERACTIVE
                | POLICY_MODE_SERVICE
                | POLICY_MODE_DENY_NETWORK
                | POLICY_MODE_REMOTE_INTERACTIVE;
            assert_eq!(LsaSetSystemAccessAccount(acct1, modes), STATUS_SUCCESS);
            assert_eq!(get_system_access_account(acct1, mask_out), STATUS_SUCCESS);
            assert_eq!(mask_out.read_unaligned(), modes);

            // Enumeration helpers reflect privileges + logon rights and page across accounts.
            let rights = account_rights_for_sid(&sid1).unwrap();
            assert_eq!(
                rights,
                vec![
                    "SeBackupPrivilege",
                    "SeDebugPrivilege",
                    "SeInteractiveLogonRight",
                    "SeServiceLogonRight",
                    "SeDenyNetworkLogonRight",
                    "SeRemoteInteractiveLogonRight",
                ]
            );
            assert!(sids_with_user_right(Some("SeBackupPrivilege")).contains(&sid1));
            assert!(sids_with_user_right(Some("seservicelogonright")).contains(&sid1));
            assert!(!sids_with_user_right(Some("SeBatchLogonRight")).contains(&sid1));

            // Create sid2 with narrow ACCOUNT_ADJUST_SYSTEM_ACCESS only: cannot adjust privileges or view.
            assert_eq!(
                LsaCreateAccount(admin_pol, sid2.as_ptr(), ACCOUNT_ADJUST_SYSTEM_ACCESS, hout),
                STATUS_SUCCESS
            );
            let acct2_sysonly = hout.read_unaligned();
            assert_eq!(
                LsaSetSystemAccessAccount(acct2_sysonly, POLICY_MODE_BATCH),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaAddPrivilegesToAccount(acct2_sysonly, add1.as_ptr().add(1)),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                get_system_access_account(acct2_sysonly, mask_out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                enumerate_privileges_of_account(acct2_sysonly, &mut buf_out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(LsaClose(acct2_sysonly), STATUS_SUCCESS);

            // Paging enumerate_accounts returns both newly created accounts across 1-entry pages.
            let mut cursor = 0u32;
            let mut collected = Vec::new();
            loop {
                let mut page_buf = null_mut();
                let mut page_count = 0u32;
                let st = enumerate_accounts(admin_pol, &mut cursor, &mut page_buf, 1, &mut page_count);
                if st == STATUS_NO_MORE_ENTRIES {
                    assert!(page_buf.is_null() && page_count == 0);
                    break;
                }
                assert!(st == STATUS_MORE_ENTRIES || st == STATUS_SUCCESS);
                assert_eq!(page_count, 1);
                let sid_ptr = page_buf.cast::<*const u8>().read_unaligned();
                collected.push(read_sid(sid_ptr as usize).unwrap());
                assert_eq!(LsaFreeMemory(page_buf), STATUS_SUCCESS);
                if st == STATUS_SUCCESS {
                    break;
                }
            }
            assert!(collected.contains(&default_sid));
            assert!(collected.contains(&sid1));
            assert!(collected.contains(&sid2));

            // Remove all privileges on acct1 and clear system access.
            assert_eq!(
                LsaRemovePrivilegesFromAccount(acct1, 1, null()),
                STATUS_SUCCESS
            );
            assert_eq!(enumerate_privileges_of_account(acct1, &mut buf_out), STATUS_SUCCESS);
            assert!(read_enumerated_privs(buf_out).is_empty());
            assert_eq!(LsaFreeMemory(buf_out), STATUS_SUCCESS);
            assert_eq!(LsaSetSystemAccessAccount(acct1, 0), STATUS_SUCCESS);
            assert_eq!(get_system_access_account(acct1, mask_out), STATUS_SUCCESS);
            assert_eq!(mask_out.read_unaligned(), 0);

            // Open a second handle via open_account (zero-access policy handle works per MS-LSAD).
            let zero_pol = open_policy(0);
            let mut stale_h = null_mut();
            assert_eq!(
                open_account(zero_pol, sid1.as_ptr(), ACCOUNT_VIEW | ACCOUNT_ADJUST_SYSTEM_ACCESS, &mut stale_h),
                STATUS_SUCCESS
            );
            assert_eq!(LsaClose(zero_pol), STATUS_SUCCESS);

            // Delete acct1 via delete_account_handle: removes from store and closes acct1.
            assert_eq!(delete_account_handle(acct1), Some(STATUS_SUCCESS));
            assert_eq!(LsaClose(acct1), STATUS_INVALID_HANDLE);
            assert_eq!(account_rights_for_sid(&sid1), None);

            // Stale handle observes deletion with STATUS_OBJECT_NAME_NOT_FOUND and closes cleanly.
            assert_eq!(
                get_system_access_account(stale_h, mask_out),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                LsaSetSystemAccessAccount(stale_h, POLICY_MODE_INTERACTIVE),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(LsaClose(stale_h), STATUS_SUCCESS);

            // Re-creating sid1 succeeds after deletion.
            assert_eq!(
                LsaCreateAccount(admin_pol, sid1.as_ptr(), ACCOUNT_ALL_ACCESS, hout),
                STATUS_SUCCESS
            );
            let recreated = hout.read_unaligned();

            // Dropping admin impersonation immediately restricts subsequent open_account calls
            // to standard-user read access, even when reusing admin_pol.
            drop(_admin);
            assert_eq!(
                open_account(admin_pol, sid1.as_ptr(), ACCOUNT_ADJUST_PRIVILEGES, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                open_account(admin_pol, sid1.as_ptr(), ACCOUNT_VIEW, hout),
                STATUS_SUCCESS
            );
            let std_ro = hout.read_unaligned();
            assert_eq!(
                LsaSetSystemAccessAccount(std_ro, POLICY_MODE_INTERACTIVE),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(LsaClose(std_ro), STATUS_SUCCESS);
            assert_eq!(delete_account_handle(recreated), Some(STATUS_SUCCESS));

            // Verify actual runtime process token privileges were completely untouched!
            let runtime_privs_after = super::super::super::TokenObj::resolve(-4isize as HANDLE, 0x0008)
                .unwrap()
                .snapshot()
                .privileges;
            assert_eq!(runtime_privs_before, runtime_privs_after);

            assert_eq!(LsaClose(admin_pol), STATUS_SUCCESS);
        }
    }

    #[test]
    fn bounded_account_store_enforces_capacity_and_reclaims_deleted_slots() {
        unsafe {
            let _admin = crate::advapi32::test_admin_token();
            let admin_pol = open_policy(POLICY_CREATE_ACCOUNT);

            let mut guard = AccountStoreGuard { sids: Vec::new() };
            let mut created_handles = Vec::new();
            let current_len = ACCOUNTS.lock().unwrap().records.len();
            let to_fill = MAX_ACCOUNTS.saturating_sub(current_len);
            for i in 0..to_fill {
                let sid = make_account_sid(99, 10_000 + i as u32);
                guard.sids.push(sid.clone());
                let mut h = null_mut();
                assert_eq!(
                    LsaCreateAccount(admin_pol, sid.as_ptr(), ACCOUNT_ALL_ACCESS, &mut h),
                    STATUS_SUCCESS
                );
                created_handles.push(h);
            }
            let overflow_sid = make_account_sid(99, 99_999);
            guard.sids.push(overflow_sid.clone());
            let mut overflow_h = 0x9999usize as HANDLE;
            assert_eq!(
                LsaCreateAccount(admin_pol, overflow_sid.as_ptr(), ACCOUNT_ALL_ACCESS, &mut overflow_h),
                STATUS_NO_MEMORY
            );
            assert!(overflow_h.is_null());

            // Deleting one account frees a slot so creation succeeds again.
            if let Some(first_h) = created_handles.pop() {
                assert_eq!(delete_account_handle(first_h), Some(STATUS_SUCCESS));
                assert_eq!(
                    LsaCreateAccount(admin_pol, overflow_sid.as_ptr(), ACCOUNT_ALL_ACCESS, &mut overflow_h),
                    STATUS_SUCCESS
                );
                assert_eq!(delete_account_handle(overflow_h), Some(STATUS_SUCCESS));
            }
            for h in created_handles {
                assert_eq!(delete_account_handle(h), Some(STATUS_SUCCESS));
            }
            assert_eq!(LsaClose(admin_pol), STATUS_SUCCESS);
        }
    }

    #[test]
    fn published_account_entry_points_match_win64_abi() {
        macro_rules! binding {
            ($name:ident($($arg:ty),*)) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> NTSTATUS = $name;
                assert_eq!(
                    crate::lookup("advapi32.dll", stringify!($name)),
                    Some(f as *const ())
                );
            }};
        }
        binding!(LsaCreateAccount(HANDLE, *const u8, u32, *mut HANDLE));
        binding!(LsaAddPrivilegesToAccount(HANDLE, *const u8));
        binding!(LsaRemovePrivilegesFromAccount(HANDLE, u8, *const u8));
        binding!(LsaSetSystemAccessAccount(HANDLE, u32));
    }
}
