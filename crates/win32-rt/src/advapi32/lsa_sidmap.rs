//! Guest-local reversible SID-to-name mapping table for
//! `sechost!LsaLookupManageSidNameMapping`.
//!
//! Corroborated Win64 ABI and semantics from primary sources:
//! - Windows internal LSA header `lsalookupi.h`:
//!   - `LSA_SID_NAME_MAPPING_OPERATION_TYPE` (zero-based enum):
//!     `LsaSidNameMappingOperation_Add = 0`,
//!     `LsaSidNameMappingOperation_Remove = 1`,
//!     `LsaSidNameMappingOperation_AddMultiple = 2`.
//!   - `LSA_MAXIMUM_NUMBER_OF_CHARACTERS_IN_NAMES_FOR_SNMC = 0x400` (1024 UTF-16 code units).
//!   - `LSA_MAXIMUM_NUMBER_OF_MAPPINGS_IN_ADD_MULTIPLE_INPUT = 0x1000` (4096).
//!   - `LSA_SID_NAME_MAPPING_OPERATION_ERROR` (`Success = 0`, `NonMappingError = 1`,
//!     `NameCollision = 2`, `SidCollision = 3`, `DomainNotFound = 4`,
//!     `DomainSidPrefixMismatch = 5`, `MappingNotFound = 6`).
//!   - Win64 structure layouts: `ADD_INPUT` (48 bytes), `REMOVE_INPUT` (32 bytes),
//!     `ADD_MULTIPLE_INPUT` (16 bytes), `INPUT` union (48 bytes), `OUTPUT` (4 bytes).
//!   - `NTSTATUS LsaLookupManageSidNameMapping(
//!       LSA_SID_NAME_MAPPING_OPERATION_TYPE OperationType,
//!       PLSA_SID_NAME_MAPPING_OPERATION_INPUT OperationInput,
//!       PLSA_SID_NAME_MAPPING_OPERATION_OUTPUT *OperationOutput);`
//! - James Forshaw ("Using LsaManageSidNameMapping to add a name to a SID", Oct 2020)
//!   and `tyranid/setsidmapping` (`SetSidMapping/Program.cs`):
//!   - Caller must hold enabled `SeTcbPrivilege` (LUID 7).
//!   - Mapped SIDs must belong to `SECURITY_NT_AUTHORITY` (5) with first RID in `80..=111`.
//!   - Parent domain SID must be registered before child account SIDs.
//!   - Mappings are ephemeral and process-local.
//! - `[MS-LSAT]` SID/name translation contracts.
//!
//! Scope & security boundaries:
//! - Strictly process-local, ephemeral, in-memory guest mapping table backing real guest lookups
//!   (`LookupAccountName{A,W}`, `LookupAccountNameLocal{A,W}`, `LookupAccountSid{A,W,LocalA,LocalW}`,
//!   `LsaLookupNames`, `LsaLookupNames2`, `LsaLookupSids`, `LsaLookupTranslateNames`,
//!   `LsaLookupTranslateSids`).
//! - Never reads or modifies host users, host LSA policy, or host directory services.
//! - Enforces effective guest `SeTcbPrivilege` (LUID 7 enabled, non-anonymous token, impersonation
//!   level `>= SecurityImpersonation`); unprivileged calls fail with `STATUS_PRIVILEGE_NOT_HELD`
//!   and never mutate state.
//! - Enforces `SECURITY_NT_AUTHORITY` (5) and first RID in `80..=111` inclusive.
//! - Account SIDs must be a direct single-RID child of their registered domain SID
//!   (`account.SubAuthorityCount == domain.SubAuthorityCount + 1`) so legacy `LsaLookupNames`
//!   always yields a coherent `(ReferencedDomain.Sid, RelativeId)` pair; multi-RID account SIDs
//!   are rejected with `STATUS_INVALID_PARAMETER` / `DomainSidPrefixMismatch`.
//! - Built-in well-known SIDs and reserved domain names cannot be overwritten or removed.
//! - Nonzero `Flags` in `LSA_SID_NAME_MAPPING_OPERATION_ADD_INPUT` are rejected as
//!   `STATUS_INVALID_PARAMETER` because no public flag bits are defined.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{copy_in, names, read, sid, valid_outputs, Block};
use crate::advapi32::{TokenObj, SECURITY_IMPERSONATION, SE_PRIVILEGE_ENABLED};
use crate::kernel32::memory::inaccessible;
use crate::ntdll::{
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

// LSA_SID_NAME_MAPPING_OPERATION_TYPE (lsalookupi.h — zero-based enum)
const OP_ADD: u32 = 0;
const OP_REMOVE: u32 = 1;
const OP_ADD_MULTIPLE: u32 = 2;

// LSA_SID_NAME_MAPPING_OPERATION_ERROR (lsalookupi.h)
const ERR_SUCCESS: u32 = 0;
#[allow(dead_code)]
const ERR_NON_MAPPING_ERROR: u32 = 1;
const ERR_NAME_COLLISION: u32 = 2;
const ERR_SID_COLLISION: u32 = 3;
const ERR_DOMAIN_NOT_FOUND: u32 = 4;
const ERR_DOMAIN_SID_PREFIX_MISMATCH: u32 = 5;
const ERR_MAPPING_NOT_FOUND: u32 = 6;

// LSA_MAXIMUM_NUMBER_OF_CHARACTERS_IN_NAMES_FOR_SNMC (lsalookupi.h)
const MAX_NAME_CHARS: usize = 0x400;
// LSA_MAXIMUM_NUMBER_OF_MAPPINGS_IN_ADD_MULTIPLE_INPUT (lsalookupi.h)
const MAX_BATCH_MAPPINGS: usize = 0x1000;
const MAX_TOTAL_MAPPINGS: usize = 8192;

// Win64 structure sizes (lsalookupi.h)
const ADD_INPUT_SIZE: usize = 48;
const REMOVE_INPUT_SIZE: usize = 32;
const ADD_MULTIPLE_INPUT_SIZE: usize = 16;

// Effective caller privilege & SID authority/RID policy (lsasrv!LsarManageSidNameMapping)
const SE_TCB_PRIVILEGE: u64 = 7;
const TOKEN_QUERY: u32 = 0x0008;
const NT_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 5];
const MIN_FIRST_RID: u32 = 80;
const MAX_FIRST_RID: u32 = 111;

// SID_NAME_USE (winnt.h)
const SID_TYPE_DOMAIN: u32 = 3;
const SID_TYPE_WELL_KNOWN_GROUP: u32 = 5;

#[derive(Clone)]
struct DomainEntry {
    name: String,
    sid: Vec<u8>,
}

#[derive(Clone)]
struct AccountEntry {
    domain: String,
    account: String,
    domain_key: String,
    account_key: String,
    sid: Vec<u8>,
}

#[derive(Clone)]
enum SidTarget {
    Domain(String),
    Account(String, String),
}

#[derive(Clone, Default)]
struct SidNameMap {
    domains: HashMap<String, DomainEntry>,
    accounts: HashMap<(String, String), AccountEntry>,
    by_sid: HashMap<Vec<u8>, SidTarget>,
}

static SID_MAP: LazyLock<Mutex<SidNameMap>> = LazyLock::new(Mutex::default);

struct BuiltinCollisions {
    sids: HashSet<Vec<u8>>,
    reserved_domains: HashSet<String>,
}

// Built directly from static tables so collision checks never re-enter `names::known_*`
// while `SID_MAP` is locked.
static BUILTINS: LazyLock<BuiltinCollisions> = LazyLock::new(|| {
    let mut sids = HashSet::new();
    let mut reserved_domains = HashSet::new();
    for &(kind, account, domain, _) in names::ACCOUNTS {
        if let Some(bytes) = sid::fixed_sid(kind) {
            sids.insert(bytes);
        }
        if !domain.is_empty() {
            reserved_domains.insert(domain.to_lowercase());
        } else {
            reserved_domains.insert(account.to_lowercase());
        }
    }
    BuiltinCollisions {
        sids,
        reserved_domains,
    }
});

struct ParsedAdd {
    domain: String,
    account: String,
    sid: Vec<u8>,
}

struct ParsedRemove {
    domain: String,
    account: String,
}

fn caller_has_tcb_privilege() -> bool {
    TokenObj::resolve(-6isize as HANDLE, TOKEN_QUERY).is_ok_and(|tok| {
        tok.imp_level >= SECURITY_IMPERSONATION
            && !tok.anonymous
            && tok.snapshot().privileges.iter().any(|&(luid, attrs)| {
                luid == SE_TCB_PRIVILEGE && attrs & SE_PRIVILEGE_ENABLED != 0
            })
    })
}

fn is_allowed_sid_range(sid: &[u8]) -> bool {
    if sid.len() < 12 || sid[0] != 1 || sid[1] == 0 || sid[1] > 15 {
        return false;
    }
    if sid[2..8] != NT_AUTHORITY {
        return false;
    }
    let first_rid = u32::from_le_bytes(sid[8..12].try_into().unwrap());
    (MIN_FIRST_RID..=MAX_FIRST_RID).contains(&first_rid)
}

fn read_name_unicode_string(addr: usize, allow_empty: bool) -> Result<String, NTSTATUS> {
    let raw = read::<16>(addr)?;
    let len = u16::from_le_bytes([raw[0], raw[1]]) as usize;
    let max = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let buf = usize::from_le_bytes(raw[8..16].try_into().unwrap());
    if len > max || (len & 1) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 0 {
        return if allow_empty {
            Ok(String::new())
        } else {
            Err(STATUS_INVALID_PARAMETER)
        };
    }
    let chars = len / 2;
    if buf == 0 || chars > MAX_NAME_CHARS {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = vec![0u8; len];
    if !copy_in(buf, &mut bytes) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let text = String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER)?;
    if text.contains('\0') || text.contains('\\') {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(text)
}

fn read_input_sid(addr: usize) -> Result<Vec<u8>, NTSTATUS> {
    if addr == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let header = read::<8>(addr)?;
    let rev = header[0];
    let sub_count = header[1];
    if rev != 1 || sub_count == 0 || sub_count > 15 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let total = 8 + 4 * sub_count as usize;
    let mut bytes = vec![0u8; total];
    if !copy_in(addr, &mut bytes) || bytes[..8] != header {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(bytes)
}

fn parse_add_input(addr: usize) -> Result<ParsedAdd, NTSTATUS> {
    if addr == 0 || inaccessible(addr, ADD_INPUT_SIZE, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let domain = read_name_unicode_string(addr, false)?;
    let account = read_name_unicode_string(addr + 16, true)?;
    let sid_ptr = usize::from_le_bytes(read::<8>(addr + 32)?);
    let flags = u32::from_le_bytes(read::<4>(addr + 40)?);
    if flags != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let sid = read_input_sid(sid_ptr)?;
    Ok(ParsedAdd {
        domain,
        account,
        sid,
    })
}

fn parse_remove_input(addr: usize) -> Result<ParsedRemove, NTSTATUS> {
    if addr == 0 || inaccessible(addr, REMOVE_INPUT_SIZE, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let domain = read_name_unicode_string(addr, false)?;
    let account = read_name_unicode_string(addr + 16, true)?;
    Ok(ParsedRemove { domain, account })
}

fn parse_add_multiple_input(addr: usize) -> Result<Vec<ParsedAdd>, NTSTATUS> {
    if addr == 0 || inaccessible(addr, ADD_MULTIPLE_INPUT_SIZE, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let count = u32::from_le_bytes(read::<4>(addr)?) as usize;
    let mappings_ptr = usize::from_le_bytes(read::<8>(addr + 8)?);
    if count == 0 || count > MAX_BATCH_MAPPINGS || mappings_ptr == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let total_bytes = count
        .checked_mul(ADD_INPUT_SIZE)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    if inaccessible(mappings_ptr, total_bytes, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut parsed = Vec::with_capacity(count);
    for i in 0..count {
        let entry_addr = mappings_ptr
            .checked_add(i * ADD_INPUT_SIZE)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        parsed.push(parse_add_input(entry_addr)?);
    }
    Ok(parsed)
}

/// Account SIDs must be a direct single-RID child of their registered domain SID
/// (`account.SubAuthorityCount == domain.SubAuthorityCount + 1`) so legacy
/// `LsaLookupNames` always yields a coherent `(ReferencedDomain.Sid, RelativeId)`.
fn is_direct_child_sid(domain_sid: &[u8], account_sid: &[u8]) -> bool {
    domain_sid.len() >= 12
        && account_sid.len() == domain_sid.len() + 4
        && account_sid[0] == domain_sid[0]
        && account_sid[1] == domain_sid[1] + 1
        && account_sid[2..8] == domain_sid[2..8]
        && account_sid[8..domain_sid.len()] == domain_sid[8..domain_sid.len()]
}

impl SidNameMap {
    fn total_len(&self) -> usize {
        self.domains.len() + self.accounts.len()
    }

    fn apply_add(&mut self, item: ParsedAdd) -> Result<(), Result<u32, NTSTATUS>> {
        if self.total_len() >= MAX_TOTAL_MAPPINGS {
            return Err(Err(STATUS_NO_MEMORY));
        }
        let domain_key = item.domain.to_lowercase();
        if item.account.is_empty() {
            if BUILTINS.reserved_domains.contains(&domain_key)
                || self.domains.contains_key(&domain_key)
            {
                return Err(Ok(ERR_NAME_COLLISION));
            }
            if BUILTINS.sids.contains(&item.sid) || self.by_sid.contains_key(&item.sid) {
                return Err(Ok(ERR_SID_COLLISION));
            }
            self.by_sid
                .insert(item.sid.clone(), SidTarget::Domain(domain_key.clone()));
            self.domains.insert(
                domain_key,
                DomainEntry {
                    name: item.domain,
                    sid: item.sid,
                },
            );
            Ok(())
        } else {
            let Some(dom) = self.domains.get(&domain_key).cloned() else {
                return Err(Ok(ERR_DOMAIN_NOT_FOUND));
            };
            if !is_direct_child_sid(&dom.sid, &item.sid) {
                return Err(Ok(ERR_DOMAIN_SID_PREFIX_MISMATCH));
            }
            let account_key = item.account.to_lowercase();
            let key = (domain_key.clone(), account_key.clone());
            if self.accounts.contains_key(&key) {
                return Err(Ok(ERR_NAME_COLLISION));
            }
            if BUILTINS.sids.contains(&item.sid) || self.by_sid.contains_key(&item.sid) {
                return Err(Ok(ERR_SID_COLLISION));
            }
            self.by_sid.insert(
                item.sid.clone(),
                SidTarget::Account(domain_key.clone(), account_key.clone()),
            );
            self.accounts.insert(
                key,
                AccountEntry {
                    domain: dom.name,
                    account: item.account,
                    domain_key,
                    account_key,
                    sid: item.sid,
                },
            );
            Ok(())
        }
    }

    fn apply_remove(&mut self, item: ParsedRemove) -> Result<(), u32> {
        let domain_key = item.domain.to_lowercase();
        if item.account.is_empty() {
            let Some(dom) = self.domains.remove(&domain_key) else {
                return Err(ERR_MAPPING_NOT_FOUND);
            };
            self.by_sid.remove(&dom.sid);
            let child_keys: Vec<(String, String)> = self
                .accounts
                .iter()
                .filter_map(|(k, v)| (v.domain_key == domain_key).then_some(k.clone()))
                .collect();
            for key in child_keys {
                if let Some(acc) = self.accounts.remove(&key) {
                    self.by_sid.remove(&acc.sid);
                }
            }
            Ok(())
        } else {
            let key = (domain_key, item.account.to_lowercase());
            let Some(acc) = self.accounts.remove(&key) else {
                return Err(ERR_MAPPING_NOT_FOUND);
            };
            self.by_sid.remove(&acc.sid);
            Ok(())
        }
    }
}

/// Resolve a SID against guest-local custom mappings.
/// Returns `(account_name, domain_name, sid_name_use)`.
pub(in crate::advapi32) fn lookup_sid(sid: &[u8]) -> Option<(String, String, u32)> {
    let map = SID_MAP.lock().unwrap();
    match map.by_sid.get(sid)? {
        SidTarget::Domain(domain_key) => {
            let dom = map.domains.get(domain_key)?;
            Some((dom.name.clone(), dom.name.clone(), SID_TYPE_DOMAIN))
        }
        SidTarget::Account(domain_key, account_key) => {
            let acc = map.accounts.get(&(domain_key.clone(), account_key.clone()))?;
            Some((
                acc.account.clone(),
                acc.domain.clone(),
                SID_TYPE_WELL_KNOWN_GROUP,
            ))
        }
    }
}

/// Resolve an account or domain name (`DOMAIN\Account` or unqualified `Name`)
/// against guest-local custom mappings.
/// Returns `(sid_bytes, domain_name, sid_name_use)`.
pub(in crate::advapi32) fn lookup_account(value: &str) -> Option<(Vec<u8>, String, u32)> {
    let map = SID_MAP.lock().unwrap();
    if let Some((qualifier, name)) = value.split_once('\\') {
        let dk = qualifier.to_lowercase();
        let ak = name.to_lowercase();
        if let Some(acc) = map.accounts.get(&(dk.clone(), ak.clone())) {
            return Some((
                acc.sid.clone(),
                acc.domain.clone(),
                SID_TYPE_WELL_KNOWN_GROUP,
            ));
        }
        if dk == ak {
            if let Some(dom) = map.domains.get(&dk) {
                return Some((dom.sid.clone(), dom.name.clone(), SID_TYPE_DOMAIN));
            }
        }
        return None;
    }

    let key = value.to_lowercase();
    if let Some(dom) = map.domains.get(&key) {
        return Some((dom.sid.clone(), dom.name.clone(), SID_TYPE_DOMAIN));
    }
    let mut matched: Option<&AccountEntry> = None;
    for acc in map.accounts.values() {
        if acc.account_key == key {
            if matched.is_some() {
                // Ambiguous unqualified account name across multiple custom domains.
                return None;
            }
            matched = Some(acc);
        }
    }
    matched.map(|acc| {
        (
            acc.sid.clone(),
            acc.domain.clone(),
            SID_TYPE_WELL_KNOWN_GROUP,
        )
    })
}

/// Resolve a custom domain name by its exact domain SID prefix (for unmapped
/// single-RID SIDs under a registered custom domain during `LsaLookupSids`).
pub(in crate::advapi32) fn lookup_domain_by_prefix(prefix: &[u8]) -> Option<String> {
    let map = SID_MAP.lock().unwrap();
    match map.by_sid.get(prefix)? {
        SidTarget::Domain(domain_key) => map.domains.get(domain_key).map(|d| d.name.clone()),
        SidTarget::Account(_, _) => None,
    }
}

pub unsafe extern "win64" fn LsaLookupManageSidNameMapping(
    operation_type: u32,
    operation_input: *const u8,
    operation_output: *mut *mut u8,
) -> NTSTATUS {
    if operation_output.is_null() || !valid_outputs(&[(operation_output as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    if operation_input.is_null() {
        operation_output.write_unaligned(null_mut());
        return STATUS_INVALID_PARAMETER;
    }

    let input_addr = operation_input as usize;
    enum ParsedOp {
        Add(ParsedAdd),
        Remove(ParsedRemove),
        AddMultiple(Vec<ParsedAdd>),
    }

    let op = match operation_type {
        OP_ADD => match parse_add_input(input_addr) {
            Ok(v) => ParsedOp::Add(v),
            Err(status) => {
                operation_output.write_unaligned(null_mut());
                return status;
            }
        },
        OP_REMOVE => match parse_remove_input(input_addr) {
            Ok(v) => ParsedOp::Remove(v),
            Err(status) => {
                operation_output.write_unaligned(null_mut());
                return status;
            }
        },
        OP_ADD_MULTIPLE => match parse_add_multiple_input(input_addr) {
            Ok(v) => ParsedOp::AddMultiple(v),
            Err(status) => {
                operation_output.write_unaligned(null_mut());
                return status;
            }
        },
        _ => {
            operation_output.write_unaligned(null_mut());
            return STATUS_INVALID_PARAMETER;
        }
    };

    if !caller_has_tcb_privilege() {
        operation_output.write_unaligned(null_mut());
        return STATUS_PRIVILEGE_NOT_HELD;
    }

    let sids_allowed = match &op {
        ParsedOp::Add(item) => is_allowed_sid_range(&item.sid),
        ParsedOp::Remove(_) => true,
        ParsedOp::AddMultiple(items) => items.iter().all(|item| is_allowed_sid_range(&item.sid)),
    };
    if !sids_allowed {
        operation_output.write_unaligned(null_mut());
        return STATUS_INVALID_PARAMETER;
    }

    // Allocate the 4-byte LSA_SID_NAME_MAPPING_OPERATION_OUTPUT before mutating state
    // so an OOM cannot leave a partial update.
    let mut out_block = match Block::new(4, 0) {
        Ok(block) => block,
        Err(status) => {
            operation_output.write_unaligned(null_mut());
            return status;
        }
    };

    let outcome: Result<(NTSTATUS, u32), NTSTATUS> = {
        let mut map = SID_MAP.lock().unwrap();
        match op {
            ParsedOp::Add(item) => match map.apply_add(item) {
                Ok(()) => Ok((STATUS_SUCCESS, ERR_SUCCESS)),
                Err(Ok(op_err)) => Ok((STATUS_INVALID_PARAMETER, op_err)),
                Err(Err(status)) => Err(status),
            },
            ParsedOp::Remove(item) => match map.apply_remove(item) {
                Ok(()) => Ok((STATUS_SUCCESS, ERR_SUCCESS)),
                Err(op_err) => Ok((STATUS_INVALID_PARAMETER, op_err)),
            },
            ParsedOp::AddMultiple(items) => {
                let mut staged = map.clone();
                let mut batch_res: Result<(), Result<u32, NTSTATUS>> = Ok(());
                for item in items {
                    if let Err(e) = staged.apply_add(item) {
                        batch_res = Err(e);
                        break;
                    }
                }
                match batch_res {
                    Ok(()) => {
                        *map = staged;
                        Ok((STATUS_SUCCESS, ERR_SUCCESS))
                    }
                    Err(Ok(op_err)) => Ok((STATUS_INVALID_PARAMETER, op_err)),
                    Err(Err(status)) => Err(status),
                }
            }
        }
    };

    match outcome {
        Ok((status, op_err)) => {
            out_block.dword(0, op_err);
            out_block.publish(operation_output);
            status
        }
        Err(status) => {
            operation_output.write_unaligned(null_mut());
            status
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        build_well_known_sid, current_thread_impersonation_token,
        set_current_thread_impersonation_token, test_admin_token, token_state::State,
        LookupAccountNameA, LookupAccountNameW, LookupAccountSidA, LookupAccountSidLocalW,
        LookupAccountSidW, LsaClose, LsaFreeMemory, LsaLookupNames, LsaLookupNames2,
        LsaLookupSids, LsaOpenPolicy, ERROR_NONE_MAPPED, NEXT_LUID,
        SE_PRIVILEGE_ENABLED_BY_DEFAULT, TOKEN_IMPERSONATION,
    };
    use crate::strings;
    use crate::types::err::ERROR_INSUFFICIENT_BUFFER;
    use crate::types::{FALSE, TRUE};
    use std::ptr::null;
    use std::sync::{atomic::Ordering, Arc};

    struct ThreadTokenGuard(Option<Arc<TokenObj>>);
    impl Drop for ThreadTokenGuard {
        fn drop(&mut self) {
            set_current_thread_impersonation_token(self.0.take());
        }
    }

    fn install_test_token(
        imp_level: u32,
        privileges: &[(u64, u32)],
        anonymous: bool,
    ) -> ThreadTokenGuard {
        let prev = current_thread_impersonation_token();
        let mut state = State::process();
        state.privileges = privileges.to_vec();
        let tok = Arc::new(TokenObj {
            token_type: TOKEN_IMPERSONATION,
            imp_level,
            access: 0x000f_01ff,
            token_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
            auth_id: 0x3e7,
            state: Arc::new(Mutex::new(state)),
            anonymous,
        });
        set_current_thread_impersonation_token(Some(tok));
        ThreadTokenGuard(prev)
    }

    fn test_tcb_token() -> ThreadTokenGuard {
        install_test_token(
            SECURITY_IMPERSONATION,
            &[
                (23, SE_PRIVILEGE_ENABLED),
                (SE_TCB_PRIVILEGE, SE_PRIVILEGE_ENABLED),
            ],
            false,
        )
    }

    struct GuardedUtf16 {
        buf: Vec<u8>,
        byte_len: u16,
    }

    impl GuardedUtf16 {
        fn new(text: &str) -> Self {
            let units: Vec<u16> = text.encode_utf16().collect();
            let byte_len = (units.len() * 2) as u16;
            let mut buf = Vec::with_capacity(byte_len as usize + 2);
            buf.push(0x5a);
            for u in units {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            buf.push(0x5a);
            Self { buf, byte_len }
        }

        fn ptr(&self) -> usize {
            if self.byte_len == 0 {
                0
            } else {
                unsafe { self.buf.as_ptr().add(1) as usize }
            }
        }

        fn write_ustr(&self, dst: &mut [u8]) {
            dst[0..2].copy_from_slice(&self.byte_len.to_le_bytes());
            dst[2..4].copy_from_slice(&self.byte_len.to_le_bytes());
            dst[4..8].fill(0);
            dst[8..16].copy_from_slice(&self.ptr().to_le_bytes());
        }

        fn verify_guards(&self) {
            assert_eq!(self.buf[0], 0x5a);
            assert_eq!(*self.buf.last().unwrap(), 0x5a);
        }
    }

    fn make_add_bytes(
        dom: &GuardedUtf16,
        acc: &GuardedUtf16,
        sid_bytes: &[u8],
        flags: u32,
    ) -> ([u8; ADD_INPUT_SIZE], Vec<u8>) {
        let mut sid_buf = Vec::with_capacity(sid_bytes.len() + 2);
        sid_buf.push(0xa5);
        sid_buf.extend_from_slice(sid_bytes);
        sid_buf.push(0xa5);
        let sid_ptr = if sid_bytes.is_empty() {
            0usize
        } else {
            unsafe { sid_buf.as_ptr().add(1) as usize }
        };
        let mut raw = [0u8; ADD_INPUT_SIZE];
        dom.write_ustr(&mut raw[0..16]);
        acc.write_ustr(&mut raw[16..32]);
        raw[32..40].copy_from_slice(&sid_ptr.to_le_bytes());
        raw[40..44].copy_from_slice(&flags.to_le_bytes());
        (raw, sid_buf)
    }

    fn make_remove_bytes(dom: &GuardedUtf16, acc: &GuardedUtf16) -> [u8; REMOVE_INPUT_SIZE] {
        let mut raw = [0u8; REMOVE_INPUT_SIZE];
        dom.write_ustr(&mut raw[0..16]);
        acc.write_ustr(&mut raw[16..32]);
        raw
    }

    unsafe fn call_add(
        domain: &str,
        account: &str,
        sid: &[u8],
        flags: u32,
    ) -> (NTSTATUS, Option<u32>) {
        let dom = GuardedUtf16::new(domain);
        let acc = GuardedUtf16::new(account);
        let (input, sid_buf) = make_add_bytes(&dom, &acc, sid, flags);
        let mut odd_in = [0x3cu8; ADD_INPUT_SIZE + 2];
        odd_in[1..1 + ADD_INPUT_SIZE].copy_from_slice(&input);
        let mut odd_out = [0x66u8; 10];
        let out_slot = odd_out.as_mut_ptr().add(1).cast::<*mut u8>();
        let st = LsaLookupManageSidNameMapping(OP_ADD, odd_in.as_ptr().add(1), out_slot);
        assert_eq!((odd_in[0], odd_in[ADD_INPUT_SIZE + 1]), (0x3c, 0x3c));
        assert_eq!((odd_out[0], odd_out[9]), (0x66, 0x66));
        assert_eq!((sid_buf[0], *sid_buf.last().unwrap()), (0xa5, 0xa5));
        dom.verify_guards();
        acc.verify_guards();
        let out_ptr = out_slot.read_unaligned();
        let err_code = if out_ptr.is_null() {
            None
        } else {
            let code = out_ptr.cast::<u32>().read_unaligned();
            assert_eq!(LsaFreeMemory(out_ptr), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(out_ptr), STATUS_INVALID_PARAMETER);
            Some(code)
        };
        (st, err_code)
    }

    unsafe fn call_remove(domain: &str, account: &str) -> (NTSTATUS, Option<u32>) {
        let dom = GuardedUtf16::new(domain);
        let acc = GuardedUtf16::new(account);
        let input = make_remove_bytes(&dom, &acc);
        let mut odd_in = [0x7du8; REMOVE_INPUT_SIZE + 2];
        odd_in[1..1 + REMOVE_INPUT_SIZE].copy_from_slice(&input);
        let mut odd_out = [0x99u8; 10];
        let out_slot = odd_out.as_mut_ptr().add(1).cast::<*mut u8>();
        let st = LsaLookupManageSidNameMapping(OP_REMOVE, odd_in.as_ptr().add(1), out_slot);
        assert_eq!((odd_in[0], odd_in[REMOVE_INPUT_SIZE + 1]), (0x7d, 0x7d));
        assert_eq!((odd_out[0], odd_out[9]), (0x99, 0x99));
        dom.verify_guards();
        acc.verify_guards();
        let out_ptr = out_slot.read_unaligned();
        let err_code = if out_ptr.is_null() {
            None
        } else {
            let code = out_ptr.cast::<u32>().read_unaligned();
            assert_eq!(LsaFreeMemory(out_ptr), STATUS_SUCCESS);
            Some(code)
        };
        (st, err_code)
    }

    unsafe fn read_lsa_ustr(addr: *const u8) -> String {
        let len = addr.cast::<u16>().read_unaligned() as usize;
        let max = addr.add(2).cast::<u16>().read_unaligned() as usize;
        let ptr = addr.add(8).cast::<*const u16>().read_unaligned();
        assert_eq!(len & 1, 0);
        assert!(max >= len + 2);
        assert!(!ptr.is_null());
        let units: Vec<u16> = (0..len / 2)
            .map(|i| ptr.add(i).read_unaligned())
            .collect();
        assert_eq!(ptr.add(len / 2).read_unaligned(), 0);
        String::from_utf16(&units).unwrap()
    }

    struct DomainCleanup(String);
    impl DomainCleanup {
        fn new(name: impl Into<String>) -> Self {
            Self(name.into())
        }
    }
    impl Drop for DomainCleanup {
        fn drop(&mut self) {
            let _tcb = test_tcb_token();
            unsafe {
                let _ = call_remove(&self.0, "");
            }
        }
    }

    #[test]
    fn privilege_enforcement_requires_enabled_tcb_and_impersonation_level() {
        let _clean = DomainCleanup::new("LsaSidMapPrivDom");
        unsafe {
            let dom_sid = build_well_known_sid(5, &[80, 1]);
            let acc_sid = build_well_known_sid(5, &[80, 1, 10]);

            // Default process token lacks SeTcbPrivilege -> denied without mutation.
            assert_eq!(
                call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                (STATUS_PRIVILEGE_NOT_HELD, None)
            );
            assert!(lookup_sid(&dom_sid).is_none());
            assert!(lookup_account("LsaSidMapPrivDom").is_none());

            // AddMultiple from default token -> denied without mutation.
            let dom_u = GuardedUtf16::new("LsaSidMapPrivDom");
            let empty_u = GuardedUtf16::new("");
            let (entry, _s) = make_add_bytes(&dom_u, &empty_u, &dom_sid, 0);
            let mut multi = [0u8; ADD_MULTIPLE_INPUT_SIZE];
            multi[0..4].copy_from_slice(&1u32.to_le_bytes());
            multi[8..16].copy_from_slice(&(entry.as_ptr() as usize).to_le_bytes());
            let mut out: *mut u8 = 0x1234usize as *mut u8;
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, multi.as_ptr(), &mut out),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert!(out.is_null());
            assert!(lookup_sid(&dom_sid).is_none());

            // Elevated Administrators token without SeTcbPrivilege -> still denied.
            {
                let _admin = test_admin_token();
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                    (STATUS_PRIVILEGE_NOT_HELD, None)
                );
                assert!(lookup_sid(&dom_sid).is_none());
            }

            // SeTcbPrivilege present but disabled (0 or ENABLED_BY_DEFAULT only) -> denied.
            for disabled_attrs in [0u32, SE_PRIVILEGE_ENABLED_BY_DEFAULT] {
                let _tok = install_test_token(
                    SECURITY_IMPERSONATION,
                    &[(SE_TCB_PRIVILEGE, disabled_attrs)],
                    false,
                );
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                    (STATUS_PRIVILEGE_NOT_HELD, None)
                );
                assert!(lookup_sid(&dom_sid).is_none());
            }

            // SeTcbPrivilege enabled but impersonation level < SecurityImpersonation -> denied.
            for low_level in [0u32, 1u32] {
                let _tok = install_test_token(
                    low_level,
                    &[(SE_TCB_PRIVILEGE, SE_PRIVILEGE_ENABLED)],
                    false,
                );
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                    (STATUS_PRIVILEGE_NOT_HELD, None)
                );
                assert!(lookup_sid(&dom_sid).is_none());
            }

            // Anonymous token with SeTcbPrivilege enabled -> denied.
            {
                let _tok = install_test_token(
                    SECURITY_IMPERSONATION,
                    &[(SE_TCB_PRIVILEGE, SE_PRIVILEGE_ENABLED)],
                    true,
                );
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                    (STATUS_PRIVILEGE_NOT_HELD, None)
                );
                assert!(lookup_sid(&dom_sid).is_none());
            }

            // Scoped private token with enabled SeTcbPrivilege at SecurityImpersonation succeeds.
            {
                let _tcb = test_tcb_token();
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "", &dom_sid, 0),
                    (STATUS_SUCCESS, Some(ERR_SUCCESS))
                );
                assert_eq!(
                    call_add("LsaSidMapPrivDom", "PrivAcc", &acc_sid, 0),
                    (STATUS_SUCCESS, Some(ERR_SUCCESS))
                );
            }

            // After dropping the privileged token, unprivileged Remove is denied without mutation.
            assert_eq!(
                call_remove("LsaSidMapPrivDom", "PrivAcc"),
                (STATUS_PRIVILEGE_NOT_HELD, None)
            );
            assert_eq!(
                call_remove("LsaSidMapPrivDom", ""),
                (STATUS_PRIVILEGE_NOT_HELD, None)
            );
            assert!(lookup_sid(&dom_sid).is_some());
            assert!(lookup_sid(&acc_sid).is_some());

            // SecurityDelegation (3) with enabled SeTcbPrivilege also succeeds.
            {
                let _deleg = install_test_token(
                    3,
                    &[(SE_TCB_PRIVILEGE, SE_PRIVILEGE_ENABLED)],
                    false,
                );
                assert_eq!(
                    call_remove("LsaSidMapPrivDom", ""),
                    (STATUS_SUCCESS, Some(ERR_SUCCESS))
                );
            }
            assert!(lookup_sid(&dom_sid).is_none());
            assert!(lookup_sid(&acc_sid).is_none());
        }
    }

    #[test]
    fn add_lookup_and_remove_domain_and_account_round_trip() {
        let _clean = DomainCleanup::new("LsaSidMapDom1");
        let _clean_lo = DomainCleanup::new("LsaSidMapLo80");
        let _clean_hi = DomainCleanup::new("LsaSidMapHi111");
        let _tcb = test_tcb_token();
        unsafe {
            let dom_sid = build_well_known_sid(5, &[88, 10]);
            let acc_sid = build_well_known_sid(5, &[88, 10, 1001]);
            let deep_sid = build_well_known_sid(5, &[88, 10, 200, 300]);
            let alt_sid = build_well_known_sid(5, &[88, 10, 1002]);
            let unknown_in_dom = build_well_known_sid(5, &[88, 10, 9999]);
            let lo_dom_sid = build_well_known_sid(5, &[80]);
            let lo_acc_sid = build_well_known_sid(5, &[80, 7]);
            let hi_dom_sid = build_well_known_sid(5, &[111]);
            let hi_acc_sid = build_well_known_sid(5, &[111, 9]);

            // Inclusive boundary first RIDs 80 and 111 succeed.
            assert_eq!(
                call_add("LsaSidMapLo80", "", &lo_dom_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaSidMapLo80", "LoSvc", &lo_acc_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaSidMapHi111", "", &hi_dom_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaSidMapHi111", "HiSvc", &hi_acc_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );

            assert_eq!(
                call_add("LsaSidMapDom1", "", &dom_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("lsasidmapdom1", "SvcOne", &acc_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            // Multi-RID account cannot yield a coherent single RelativeId in LsaLookupNames.
            assert_eq!(
                call_add("LsaSidMapDom1", "SvcDeep", &deep_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_SID_PREFIX_MISMATCH))
            );
            assert!(lookup_sid(&deep_sid).is_none());

            // Direct helper checks.
            assert_eq!(
                lookup_sid(&dom_sid),
                Some(("LsaSidMapDom1".into(), "LsaSidMapDom1".into(), SID_TYPE_DOMAIN))
            );
            assert_eq!(
                lookup_sid(&acc_sid),
                Some((
                    "SvcOne".into(),
                    "LsaSidMapDom1".into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );
            assert_eq!(
                lookup_account("lsasidmapdom1\\svcone"),
                Some((
                    acc_sid.clone(),
                    "LsaSidMapDom1".into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );
            assert_eq!(
                lookup_account("svcone"),
                Some((
                    acc_sid.clone(),
                    "LsaSidMapDom1".into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );
            assert_eq!(
                lookup_domain_by_prefix(&dom_sid),
                Some("LsaSidMapDom1".into())
            );

            // Real LookupAccountNameW / LookupAccountSidLocalW / LookupAccountNameA / LookupAccountSidA.
            let mut sid_len = 0u32;
            let mut dom_len = 0u32;
            let mut usage = 0u32;
            let q = strings::to_wide_z("lsasidmapdom1\\svcone");
            assert_eq!(
                LookupAccountNameW(
                    null(),
                    q.as_ptr(),
                    null_mut(),
                    &mut sid_len,
                    null_mut(),
                    &mut dom_len,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(sid_len as usize, acc_sid.len());
            assert_eq!(dom_len as usize, "LsaSidMapDom1".len() + 1);

            let mut out_sid = vec![0u8; sid_len as usize];
            let mut out_dom = vec![0u16; dom_len as usize];
            assert_eq!(
                LookupAccountNameW(
                    null(),
                    q.as_ptr(),
                    out_sid.as_mut_ptr(),
                    &mut sid_len,
                    out_dom.as_mut_ptr(),
                    &mut dom_len,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(out_sid, acc_sid);
            assert_eq!(strings::from_wide(out_dom.as_ptr()), "LsaSidMapDom1");
            assert_eq!(usage, SID_TYPE_WELL_KNOWN_GROUP);

            let mut name_buf = [0u16; 32];
            let mut name_cap = 32u32;
            let mut dom_buf = [0u16; 32];
            let mut dom_cap = 32u32;
            assert_eq!(
                LookupAccountSidLocalW(
                    acc_sid.as_ptr(),
                    name_buf.as_mut_ptr(),
                    &mut name_cap,
                    dom_buf.as_mut_ptr(),
                    &mut dom_cap,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(strings::from_wide(name_buf.as_ptr()), "SvcOne");
            assert_eq!(strings::from_wide(dom_buf.as_ptr()), "LsaSidMapDom1");
            assert_eq!(usage, SID_TYPE_WELL_KNOWN_GROUP);

            let mut ansi_name = [0u8; 32];
            let mut ansi_name_cap = 32u32;
            let mut ansi_dom = [0u8; 32];
            let mut ansi_dom_cap = 32u32;
            assert_eq!(
                LookupAccountSidA(
                    null(),
                    dom_sid.as_ptr(),
                    ansi_name.as_mut_ptr(),
                    &mut ansi_name_cap,
                    ansi_dom.as_mut_ptr(),
                    &mut ansi_dom_cap,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(strings::from_ansi(ansi_name.as_ptr()), "LsaSidMapDom1");
            assert_eq!(strings::from_ansi(ansi_dom.as_ptr()), "LsaSidMapDom1");
            assert_eq!(usage, SID_TYPE_DOMAIN);

            // Real LsaLookupNames2, LsaLookupNames, and LsaLookupSids round-trips.
            let mut policy: HANDLE = null_mut();
            assert_eq!(
                LsaOpenPolicy(null(), [0u8; 48].as_ptr(), 0x0800, &mut policy),
                STATUS_SUCCESS
            );

            let lookup_u = GuardedUtf16::new("LsaSidMapDom1\\SvcOne");
            let mut ustr = [0u8; 16];
            lookup_u.write_ustr(&mut ustr);
            let mut ref_doms: *mut u8 = null_mut();
            let mut trans_sids: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupNames2(
                    policy,
                    0,
                    1,
                    ustr.as_ptr(),
                    &mut ref_doms,
                    &mut trans_sids
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                trans_sids.cast::<u32>().read_unaligned(),
                SID_TYPE_WELL_KNOWN_GROUP
            );
            let got_sid_ptr = trans_sids.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(
                std::slice::from_raw_parts(got_sid_ptr, acc_sid.len()),
                acc_sid.as_slice()
            );
            assert_eq!(trans_sids.add(16).cast::<u32>().read_unaligned(), 0);
            let dom_arr = ref_doms.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(read_lsa_ustr(dom_arr), "LsaSidMapDom1");
            let dom_sid_ptr = dom_arr.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(
                std::slice::from_raw_parts(dom_sid_ptr, dom_sid.len()),
                dom_sid.as_slice()
            );
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_sids), STATUS_SUCCESS);

            // Coherent relative RID lookup via LsaLookupNames: ReferencedDomain.Sid + RID == acc_sid.
            assert_eq!(
                LsaLookupNames(policy, 1, ustr.as_ptr(), &mut ref_doms, &mut trans_sids),
                STATUS_SUCCESS
            );
            assert_eq!(
                trans_sids.cast::<u32>().read_unaligned(),
                SID_TYPE_WELL_KNOWN_GROUP
            );
            assert_eq!(trans_sids.add(4).cast::<u32>().read_unaligned(), 1001);
            assert_eq!(trans_sids.add(8).cast::<u32>().read_unaligned(), 0);
            let dom_arr = ref_doms.add(8).cast::<*const u8>().read_unaligned();
            let dom_sid_ptr = dom_arr.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(
                std::slice::from_raw_parts(dom_sid_ptr, dom_sid.len()),
                dom_sid.as_slice()
            );
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_sids), STATUS_SUCCESS);

            // LsaLookupSids on mapped account + unmapped single-RID in custom domain.
            let sid_ptrs = [acc_sid.as_ptr(), unknown_in_dom.as_ptr()];
            let mut trans_names: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupSids(
                    policy,
                    2,
                    sid_ptrs.as_ptr(),
                    &mut ref_doms,
                    &mut trans_names
                ),
                0x107 // STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(
                trans_names.cast::<u32>().read_unaligned(),
                SID_TYPE_WELL_KNOWN_GROUP
            );
            assert_eq!(read_lsa_ustr(trans_names.add(8)), "SvcOne");
            assert_eq!(trans_names.add(24).cast::<u32>().read_unaligned(), 0);
            assert_eq!(trans_names.add(32).cast::<u32>().read_unaligned(), 8); // SidTypeUnknown
            assert_eq!(read_lsa_ustr(trans_names.add(32 + 8)), "9999");
            assert_eq!(trans_names.add(32 + 24).cast::<u32>().read_unaligned(), 0);
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_names), STATUS_SUCCESS);

            // Remove single account -> LookupAccountSid/Name immediately fail; re-add to new SID succeeds.
            assert_eq!(
                call_remove("LSASIDMAPDOM1", "svcone"),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            name_cap = 32;
            dom_cap = 32;
            assert_eq!(
                LookupAccountSidW(
                    null(),
                    acc_sid.as_ptr(),
                    name_buf.as_mut_ptr(),
                    &mut name_cap,
                    dom_buf.as_mut_ptr(),
                    &mut dom_cap,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NONE_MAPPED);
            assert_eq!(
                call_add("LsaSidMapDom1", "SvcOne", &alt_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                lookup_account("LsaSidMapDom1\\SvcOne"),
                Some((
                    alt_sid.clone(),
                    "LsaSidMapDom1".into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );

            // Removing domain removes both domain and all child accounts.
            assert_eq!(
                call_remove("LsaSidMapDom1", ""),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert!(lookup_sid(&dom_sid).is_none());
            assert!(lookup_sid(&alt_sid).is_none());

            let mut a_sid = [0u8; 32];
            let mut a_sid_len = 32u32;
            let mut a_dom = [0u8; 32];
            let mut a_dom_len = 32u32;
            assert_eq!(
                LookupAccountNameA(
                    null(),
                    b"LsaSidMapDom1\\SvcOne\0".as_ptr(),
                    a_sid.as_mut_ptr(),
                    &mut a_sid_len,
                    a_dom.as_mut_ptr(),
                    &mut a_dom_len,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NONE_MAPPED);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn add_multiple_is_atomic_and_supports_domain_then_accounts() {
        let _clean1 = DomainCleanup::new("LsaSidMapBatchOk");
        let _clean2 = DomainCleanup::new("LsaSidMapBatchFail");
        let _clean3 = DomainCleanup::new("LsaSidMapBatchRangeFail");
        let _clean4 = DomainCleanup::new("LsaSidMapBatchMultiRid");
        let _tcb = test_tcb_token();
        unsafe {
            let d1 = build_well_known_sid(5, &[89, 1]);
            let a1 = build_well_known_sid(5, &[89, 1, 10]);
            let a2 = build_well_known_sid(5, &[89, 1, 20]);

            let dom_u = GuardedUtf16::new("LsaSidMapBatchOk");
            let empty_u = GuardedUtf16::new("");
            let alpha_u = GuardedUtf16::new("Alpha");
            let beta_u = GuardedUtf16::new("Beta");
            let (e0, _s0) = make_add_bytes(&dom_u, &empty_u, &d1, 0);
            let (e1, _s1) = make_add_bytes(&dom_u, &alpha_u, &a1, 0);
            let (e2, _s2) = make_add_bytes(&dom_u, &beta_u, &a2, 0);

            let mut arr = vec![0x44u8; 1 + 3 * ADD_INPUT_SIZE + 1];
            arr[1..1 + ADD_INPUT_SIZE].copy_from_slice(&e0);
            arr[1 + ADD_INPUT_SIZE..1 + 2 * ADD_INPUT_SIZE].copy_from_slice(&e1);
            arr[1 + 2 * ADD_INPUT_SIZE..1 + 3 * ADD_INPUT_SIZE].copy_from_slice(&e2);

            let mut multi = [0x22u8; 1 + ADD_MULTIPLE_INPUT_SIZE + 1];
            multi[1..5].copy_from_slice(&3u32.to_le_bytes());
            multi[5..9].fill(0);
            multi[9..17].copy_from_slice(&(arr.as_ptr().add(1) as usize).to_le_bytes());

            let mut out: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, multi.as_ptr().add(1), &mut out),
                STATUS_SUCCESS
            );
            assert!(!out.is_null());
            assert_eq!(out.cast::<u32>().read_unaligned(), ERR_SUCCESS);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);
            assert!(lookup_sid(&d1).is_some());
            assert!(lookup_sid(&a1).is_some());
            assert!(lookup_sid(&a2).is_some());

            // Atomic rollback on SID collision: entry 0 valid domain, entry 1 collides with `a1`.
            let d2 = build_well_known_sid(5, &[89, 2]);
            let dom2_u = GuardedUtf16::new("LsaSidMapBatchFail");
            let clash_u = GuardedUtf16::new("Clash");
            let (f0, _fs0) = make_add_bytes(&dom2_u, &empty_u, &d2, 0);
            let (f1, _fs1) = make_add_bytes(&dom_u, &clash_u, &a1, 0);
            let mut bad_arr = vec![0u8; 2 * ADD_INPUT_SIZE];
            bad_arr[0..ADD_INPUT_SIZE].copy_from_slice(&f0);
            bad_arr[ADD_INPUT_SIZE..].copy_from_slice(&f1);
            let mut bad_multi = [0u8; ADD_MULTIPLE_INPUT_SIZE];
            bad_multi[0..4].copy_from_slice(&2u32.to_le_bytes());
            bad_multi[8..16].copy_from_slice(&(bad_arr.as_ptr() as usize).to_le_bytes());

            let mut out2: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, bad_multi.as_ptr(), &mut out2),
                STATUS_INVALID_PARAMETER
            );
            assert!(!out2.is_null());
            assert_eq!(out2.cast::<u32>().read_unaligned(), ERR_SID_COLLISION);
            assert_eq!(LsaFreeMemory(out2), STATUS_SUCCESS);
            assert!(lookup_sid(&d2).is_none());
            assert!(lookup_account("LsaSidMapBatchFail").is_none());

            // Atomic rollback on disallowed SID range in entry 1 (first RID 79).
            let d3 = build_well_known_sid(5, &[89, 3]);
            let bad_range = build_well_known_sid(5, &[79, 1]);
            let dom3_u = GuardedUtf16::new("LsaSidMapBatchRangeFail");
            let bad_dom_u = GuardedUtf16::new("LsaSidMapBadRangeDom");
            let (r0, _rs0) = make_add_bytes(&dom3_u, &empty_u, &d3, 0);
            let (r1, _rs1) = make_add_bytes(&bad_dom_u, &empty_u, &bad_range, 0);
            let mut range_arr = vec![0u8; 2 * ADD_INPUT_SIZE];
            range_arr[0..ADD_INPUT_SIZE].copy_from_slice(&r0);
            range_arr[ADD_INPUT_SIZE..].copy_from_slice(&r1);
            let mut range_multi = [0u8; ADD_MULTIPLE_INPUT_SIZE];
            range_multi[0..4].copy_from_slice(&2u32.to_le_bytes());
            range_multi[8..16].copy_from_slice(&(range_arr.as_ptr() as usize).to_le_bytes());

            let mut out3: *mut u8 = 0x1234usize as *mut u8;
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, range_multi.as_ptr(), &mut out3),
                STATUS_INVALID_PARAMETER
            );
            assert!(out3.is_null());
            assert!(lookup_sid(&d3).is_none());

            // Atomic rollback on multi-RID account in entry 1.
            let d4 = build_well_known_sid(5, &[89, 4]);
            let deep4 = build_well_known_sid(5, &[89, 4, 1, 2]);
            let dom4_u = GuardedUtf16::new("LsaSidMapBatchMultiRid");
            let (m0, _ms0) = make_add_bytes(&dom4_u, &empty_u, &d4, 0);
            let (m1, _ms1) = make_add_bytes(&dom4_u, &alpha_u, &deep4, 0);
            let mut multi_rid_arr = vec![0u8; 2 * ADD_INPUT_SIZE];
            multi_rid_arr[0..ADD_INPUT_SIZE].copy_from_slice(&m0);
            multi_rid_arr[ADD_INPUT_SIZE..].copy_from_slice(&m1);
            let mut multi_rid_in = [0u8; ADD_MULTIPLE_INPUT_SIZE];
            multi_rid_in[0..4].copy_from_slice(&2u32.to_le_bytes());
            multi_rid_in[8..16].copy_from_slice(&(multi_rid_arr.as_ptr() as usize).to_le_bytes());

            let mut out4: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, multi_rid_in.as_ptr(), &mut out4),
                STATUS_INVALID_PARAMETER
            );
            assert!(!out4.is_null());
            assert_eq!(
                out4.cast::<u32>().read_unaligned(),
                ERR_DOMAIN_SID_PREFIX_MISMATCH
            );
            assert_eq!(LsaFreeMemory(out4), STATUS_SUCCESS);
            assert!(lookup_sid(&d4).is_none());
        }
    }

    #[test]
    fn sid_range_collision_prefix_mismatch_and_not_found_report_exact_errors() {
        let _clean = DomainCleanup::new("LsaSidMapErrDom");
        let _tcb = test_tcb_token();
        unsafe {
            let dom_sid = build_well_known_sid(5, &[91, 1]);
            let acc_sid = build_well_known_sid(5, &[91, 1, 50]);
            let acc_sid2 = build_well_known_sid(5, &[91, 1, 51]);
            let multi_rid_sid = build_well_known_sid(5, &[91, 1, 50, 60]);
            let wrong_prefix = build_well_known_sid(5, &[91, 2, 50]);

            // Disallowed authorities (must be NT authority 5).
            let everyone = build_well_known_sid(1, &[0]);
            let app_pkg = build_well_known_sid(15, &[2, 1]);
            let integrity = build_well_known_sid(16, &[0x2000]);
            for bad in [&everyone, &app_pkg, &integrity] {
                assert_eq!(
                    call_add("LsaSidMapErrDom", "", bad, 0),
                    (STATUS_INVALID_PARAMETER, None)
                );
            }

            // Disallowed first RIDs under NT authority 5 (must be 80..=111 inclusive).
            for bad_first_rid in [18u32, 21, 32, 79, 112, 1000] {
                let bad_sid = build_well_known_sid(5, &[bad_first_rid, 1]);
                assert_eq!(
                    call_add("LsaSidMapErrDom", "", &bad_sid, 0),
                    (STATUS_INVALID_PARAMETER, None)
                );
            }

            // Account before domain -> DomainNotFound (including built-in domain name).
            assert_eq!(
                call_add("LsaSidMapErrDom", "Orphan", &acc_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_NOT_FOUND))
            );
            assert_eq!(
                call_add("BUILTIN", "CustomUnderBuiltin", &acc_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_NOT_FOUND))
            );
            // Built-in reserved domain name collision.
            assert_eq!(
                call_add("BUILTIN", "", &dom_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_NAME_COLLISION))
            );

            assert_eq!(
                call_add("LsaSidMapErrDom", "", &dom_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            // Duplicate domain name (case-insensitive) and duplicate domain SID.
            assert_eq!(
                call_add("lsasidmaperrdom", "", &wrong_prefix, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_NAME_COLLISION))
            );
            assert_eq!(
                call_add("LsaSidMapErrDomOther", "", &dom_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_SID_COLLISION))
            );
            // Wrong prefix, equal-length (no child RID), and multi-RID -> DomainSidPrefixMismatch.
            assert_eq!(
                call_add("LsaSidMapErrDom", "BadPref", &wrong_prefix, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_SID_PREFIX_MISMATCH))
            );
            assert_eq!(
                call_add("LsaSidMapErrDom", "NoRid", &dom_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_SID_PREFIX_MISMATCH))
            );
            assert_eq!(
                call_add("LsaSidMapErrDom", "MultiRid", &multi_rid_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_DOMAIN_SID_PREFIX_MISMATCH))
            );

            // Account name & SID collisions.
            assert_eq!(
                call_add("LsaSidMapErrDom", "UserA", &acc_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaSidMapErrDom", "usera", &acc_sid2, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_NAME_COLLISION))
            );
            assert_eq!(
                call_add("LsaSidMapErrDom", "UserB", &acc_sid, 0),
                (STATUS_INVALID_PARAMETER, Some(ERR_SID_COLLISION))
            );

            // Remove nonexistent & built-in -> MappingNotFound.
            assert_eq!(
                call_remove("LsaSidMapErrDom", "NoSuchAcc"),
                (STATUS_INVALID_PARAMETER, Some(ERR_MAPPING_NOT_FOUND))
            );
            assert_eq!(
                call_remove("NoSuchDom", ""),
                (STATUS_INVALID_PARAMETER, Some(ERR_MAPPING_NOT_FOUND))
            );
            assert_eq!(
                call_remove("BUILTIN", "Users"),
                (STATUS_INVALID_PARAMETER, Some(ERR_MAPPING_NOT_FOUND))
            );
        }
    }

    #[test]
    fn invalid_abi_parameters_max_length_unicode_roundtrip_and_ambiguity() {
        let max_dom_name = "D".repeat(MAX_NAME_CHARS);
        let max_acc_name = "A".repeat(MAX_NAME_CHARS);
        let over_name = "X".repeat(MAX_NAME_CHARS + 1);
        let _clean1 = DomainCleanup::new("LsaAmbDom1");
        let _clean2 = DomainCleanup::new("LsaAmbDom2");
        let _clean3 = DomainCleanup::new("Dom\u{00E9}");
        let _clean4 = DomainCleanup::new(max_dom_name.clone());
        let _tcb = test_tcb_token();
        unsafe {
            let valid_sid = build_well_known_sid(5, &[92, 1]);
            let mut out: *mut u8 = 0x1234usize as *mut u8;

            // NULL output / NULL input / unknown OpType (valid enum values are 0, 1, 2).
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD, null(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD, null(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.is_null());
            out = 0x1234usize as *mut u8;
            assert_eq!(
                LsaLookupManageSidNameMapping(3, [0u8; 48].as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.is_null());
            out = 0x1234usize as *mut u8;
            assert_eq!(
                LsaLookupManageSidNameMapping(u32::MAX, [0u8; 48].as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.is_null());

            // Invalid flags, empty domain, backslash, embedded NUL, bad SIDs.
            assert_eq!(
                call_add("LsaBadFlag", "", &valid_sid, 1),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add("", "", &valid_sid, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add("Bad\\Dom", "", &valid_sid, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add("Bad\0Dom", "", &valid_sid, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add("BadSidNull", "", &[], 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            let bad_rev = [2, 1, 0, 0, 0, 0, 0, 5, 92, 0, 0, 0];
            assert_eq!(
                call_add("BadSidRev", "", &bad_rev, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            let zero_sub = [1, 0, 0, 0, 0, 0, 0, 5];
            assert_eq!(
                call_add("BadSidZeroSub", "", &zero_sub, 0),
                (STATUS_INVALID_PARAMETER, None)
            );

            // AddMultiple count == 0 and count > 0x1000.
            let mut bad_m = [0u8; ADD_MULTIPLE_INPUT_SIZE];
            bad_m[8..16].copy_from_slice(&(valid_sid.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, bad_m.as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.is_null());
            bad_m[0..4].copy_from_slice(&0x1001u32.to_le_bytes());
            assert_eq!(
                LsaLookupManageSidNameMapping(OP_ADD_MULTIPLE, bad_m.as_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.is_null());

            // Exact 1024-char (0x400) name limit from lsalookupi.h: 1024 accepted, 1025 rejected.
            let max_dom_sid = build_well_known_sid(5, &[92, 2]);
            let max_acc_sid = build_well_known_sid(5, &[92, 2, 3]);
            assert_eq!(
                call_add(&over_name, "", &max_dom_sid, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add(&max_dom_name, "", &max_dom_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add(&max_dom_name, &over_name, &max_acc_sid, 0),
                (STATUS_INVALID_PARAMETER, None)
            );
            assert_eq!(
                call_add(&max_dom_name, &max_acc_name, &max_acc_sid, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                lookup_sid(&max_acc_sid),
                Some((
                    max_acc_name.clone(),
                    max_dom_name.clone(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );
            assert_eq!(
                call_remove(&max_dom_name, ""),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert!(lookup_sid(&max_acc_sid).is_none());

            // Non-ASCII Unicode domain + account end-to-end round-trip across helpers,
            // LookupAccountNameW/SidLocalW, and LsaLookupNames/Names2/Sids.
            let u_dom = build_well_known_sid(5, &[92, 5]);
            let u_acc = build_well_known_sid(5, &[92, 5, 7]);
            let u_dom_name = "Dom\u{00E9}"; // 4 UTF-16 code units, 5 UTF-8 bytes
            let u_acc_name = "Acc\u{03B1}"; // 4 UTF-16 code units, 5 UTF-8 bytes
            let u_dom_wlen = u_dom_name.encode_utf16().count();
            let u_acc_wlen = u_acc_name.encode_utf16().count();
            assert_eq!((u_dom_wlen, u_acc_wlen), (4, 4));

            assert_eq!(
                call_add(u_dom_name, "", &u_dom, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("dom\u{00E9}", u_acc_name, &u_acc, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                lookup_sid(&u_acc),
                Some((
                    u_acc_name.into(),
                    u_dom_name.into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );
            assert_eq!(
                lookup_account("DOM\u{00C9}\\ACC\u{0391}"),
                Some((
                    u_acc.clone(),
                    u_dom_name.into(),
                    SID_TYPE_WELL_KNOWN_GROUP
                ))
            );

            // LookupAccountNameW must measure & copy UTF-16 code units (4 + NUL = 5).
            let q_uni = strings::to_wide_z("DOM\u{00C9}\\ACC\u{0391}");
            let (mut sid_len, mut dom_len, mut usage) = (0u32, 0u32, 0u32);
            assert_eq!(
                LookupAccountNameW(
                    null(),
                    q_uni.as_ptr(),
                    null_mut(),
                    &mut sid_len,
                    null_mut(),
                    &mut dom_len,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(sid_len as usize, u_acc.len());
            assert_eq!(dom_len as usize, u_dom_wlen + 1);
            let mut got_sid = vec![0u8; sid_len as usize];
            let mut got_dom = vec![0u16; dom_len as usize];
            assert_eq!(
                LookupAccountNameW(
                    null(),
                    q_uni.as_ptr(),
                    got_sid.as_mut_ptr(),
                    &mut sid_len,
                    got_dom.as_mut_ptr(),
                    &mut dom_len,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(got_sid, u_acc);
            assert_eq!(dom_len as usize, u_dom_wlen);
            assert_eq!(strings::from_wide(got_dom.as_ptr()), u_dom_name);
            assert_eq!(usage, SID_TYPE_WELL_KNOWN_GROUP);

            // LookupAccountSidLocalW must measure & copy UTF-16 code units (4 each).
            let (mut name_cap, mut dom_cap) = (0u32, 0u32);
            assert_eq!(
                LookupAccountSidLocalW(
                    u_acc.as_ptr(),
                    null_mut(),
                    &mut name_cap,
                    null_mut(),
                    &mut dom_cap,
                    &mut usage
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(name_cap as usize, u_acc_wlen + 1);
            assert_eq!(dom_cap as usize, u_dom_wlen + 1);
            let mut got_name = vec![0u16; name_cap as usize];
            let mut got_dom2 = vec![0u16; dom_cap as usize];
            assert_eq!(
                LookupAccountSidLocalW(
                    u_acc.as_ptr(),
                    got_name.as_mut_ptr(),
                    &mut name_cap,
                    got_dom2.as_mut_ptr(),
                    &mut dom_cap,
                    &mut usage
                ),
                TRUE
            );
            assert_eq!(name_cap as usize, u_acc_wlen);
            assert_eq!(dom_cap as usize, u_dom_wlen);
            assert_eq!(strings::from_wide(got_name.as_ptr()), u_acc_name);
            assert_eq!(strings::from_wide(got_dom2.as_ptr()), u_dom_name);

            // LsaLookupNames, LsaLookupNames2, and LsaLookupSids Unicode round-trip.
            let mut policy: HANDLE = null_mut();
            assert_eq!(
                LsaOpenPolicy(null(), [0u8; 48].as_ptr(), 0x0800, &mut policy),
                STATUS_SUCCESS
            );
            let q_lsa = GuardedUtf16::new("DOM\u{00C9}\\ACC\u{0391}");
            let mut q_ustr = [0u8; 16];
            q_lsa.write_ustr(&mut q_ustr);
            let mut ref_doms: *mut u8 = null_mut();
            let mut trans_sids: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupNames2(
                    policy,
                    0,
                    1,
                    q_ustr.as_ptr(),
                    &mut ref_doms,
                    &mut trans_sids
                ),
                STATUS_SUCCESS
            );
            let dom_arr = ref_doms.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(read_lsa_ustr(dom_arr), u_dom_name);
            let got_sid_ptr = trans_sids.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(
                std::slice::from_raw_parts(got_sid_ptr, u_acc.len()),
                u_acc.as_slice()
            );
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_sids), STATUS_SUCCESS);

            assert_eq!(
                LsaLookupNames(policy, 1, q_ustr.as_ptr(), &mut ref_doms, &mut trans_sids),
                STATUS_SUCCESS
            );
            let dom_arr = ref_doms.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(read_lsa_ustr(dom_arr), u_dom_name);
            assert_eq!(trans_sids.add(4).cast::<u32>().read_unaligned(), 7);
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_sids), STATUS_SUCCESS);

            let sid_ptrs = [u_acc.as_ptr()];
            let mut trans_names: *mut u8 = null_mut();
            assert_eq!(
                LsaLookupSids(
                    policy,
                    1,
                    sid_ptrs.as_ptr(),
                    &mut ref_doms,
                    &mut trans_names
                ),
                STATUS_SUCCESS
            );
            let dom_arr = ref_doms.add(8).cast::<*const u8>().read_unaligned();
            assert_eq!(read_lsa_ustr(dom_arr), u_dom_name);
            assert_eq!(read_lsa_ustr(trans_names.add(8)), u_acc_name);
            assert_eq!(LsaFreeMemory(ref_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(trans_names), STATUS_SUCCESS);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);

            // Unqualified ambiguity across two custom domains requires qualification.
            let d1 = build_well_known_sid(5, &[92, 10]);
            let a1 = build_well_known_sid(5, &[92, 10, 1]);
            let d2 = build_well_known_sid(5, &[92, 11]);
            let a2 = build_well_known_sid(5, &[92, 11, 1]);
            assert_eq!(
                call_add("LsaAmbDom1", "", &d1, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaAmbDom1", "SharedSvc", &a1, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaAmbDom2", "", &d2, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(
                call_add("LsaAmbDom2", "SharedSvc", &a2, 0),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert!(lookup_account("SharedSvc").is_none());
            assert_eq!(
                lookup_account("LsaAmbDom1\\SharedSvc").map(|v| v.0),
                Some(a1.clone())
            );
            assert_eq!(lookup_account("LsaAmbDom2\\SharedSvc").map(|v| v.0), Some(a2));
            assert_eq!(
                call_remove("LsaAmbDom2", "SharedSvc"),
                (STATUS_SUCCESS, Some(ERR_SUCCESS))
            );
            assert_eq!(lookup_account("SharedSvc").map(|v| v.0), Some(a1));
        }
    }
}
