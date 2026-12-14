//! Translation of well-known and guest-local Windows account and privilege names.
//! There is no host LSA connection, account database, or grant of policy rights.
//!
//! Adapted from Wine 12.0-rc2 dlls/advapi32/lsa.c (Copyright 1999 Juergen
//! Schmied, 2002 Andriy Palamarchuk, 2004 Mike McCormack, 2005 Hans Leidekker),
//! dlls/advapi32/tests/lsa.c and include/{ntsecapi,ntstatus}.h. Layout, limits,
//! unmapped RID fallback and access checks follow the Win64 LSA API contracts.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{is_local_machine, names, sid, trustee::valid_outputs, PRIVILEGES};
use crate::kernel32::memory::inaccessible;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_MORE_ENTRIES,
    STATUS_NO_MEMORY, STATUS_NO_MORE_ENTRIES, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use crate::{crash, handles};
use std::collections::HashMap;
use std::fmt::Write;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

#[path = "lsa_sidmap.rs"]
pub(super) mod sidmap;
pub use self::sidmap::LsaLookupManageSidNameMapping;

const STATUS_SOME_NOT_MAPPED: NTSTATUS = 0x107;
const STATUS_NO_SUCH_PRIVILEGE: NTSTATUS = 0xc0000060u32 as i32;
const STATUS_NONE_MAPPED: NTSTATUS = 0xc0000073u32 as i32;
const STATUS_INVALID_SID: NTSTATUS = 0xc0000078u32 as i32;
const STATUS_TOO_MANY_NAMES: NTSTATUS = 0xc00000cdu32 as i32;
const STATUS_TOO_MANY_SIDS: NTSTATUS = 0xc000017eu32 as i32;
const RPC_NT_SERVER_UNAVAILABLE: NTSTATUS = 0xc0020017u32 as i32;
const POLICY_VIEW_LOCAL_INFORMATION: u32 = 1;
const POLICY_GET_PRIVATE_INFORMATION: u32 = 4;
const POLICY_CREATE_SECRET: u32 = 32;
const POLICY_LOOKUP_NAMES: u32 = 0x0800;
const POLICY_READ: u32 = 0x0002_0006;
const POLICY_WRITE: u32 = 0x0002_07F8;
const POLICY_EXECUTE: u32 = 0x0002_0001 | POLICY_LOOKUP_NAMES;
const POLICY_ALL_ACCESS: u32 = 0x000F_0FFF;
const POLICY_MAX_VALID: u32 = 0x000F_1FFF;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const LSA_LOOKUP_ISOLATED_AS_LOCAL: u32 = 0x8000_0000;
const SID_DOMAIN: u32 = 3;
const SID_UNKNOWN: u32 = 8;
const NO_DOMAIN: u32 = u32::MAX;

struct Policy {
    access: u32,
}

impl handles::KObject for Policy {
    fn type_name(&self) -> &'static str {
        "LsaPolicy"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn check_policy(handle: HANDLE, access: u32) -> Result<(), NTSTATUS> {
    let policy = handles::get_as::<Policy>(handle).ok_or(STATUS_INVALID_HANDLE)?;
    if policy.access & access != access {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(())
}

fn check_lookup(handle: HANDLE) -> Result<(), NTSTATUS> {
    check_policy(handle, POLICY_LOOKUP_NAMES)
}

fn copy_in(addr: usize, data: &mut [u8]) -> bool {
    inaccessible(addr, data.len(), false).is_none() && crash::safe_read(addr as u64, data)
}

fn read<const N: usize>(addr: usize) -> Result<[u8; N], NTSTATUS> {
    let mut bytes = [0; N];
    if copy_in(addr, &mut bytes) {
        Ok(bytes)
    } else {
        Err(STATUS_INVALID_PARAMETER)
    }
}

// Counted UTF-16 may be unaligned and need not have a terminator.
pub(super) fn unicode_units(addr: usize) -> Result<Vec<u16>, NTSTATUS> {
    let raw = read::<16>(addr)?;
    let len = u16::from_le_bytes([raw[0], raw[1]]);
    let max = u16::from_le_bytes([raw[2], raw[3]]);
    let buffer = usize::from_le_bytes(raw[8..].try_into().unwrap());
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = vec![0; len as usize];
    if len > max || len & 1 != 0 || !copy_in(buffer, &mut bytes) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect())
}

fn unicode_string(addr: usize) -> Result<String, NTSTATUS> {
    String::from_utf16(&unicode_units(addr)?).map_err(|_| STATUS_INVALID_PARAMETER)
}

fn caller_is_admin() -> bool {
    super::TokenObj::resolve(-6isize as HANDLE, 0x0008).is_ok_and(|tok| {
        tok.imp_level >= super::SECURITY_IMPERSONATION
            && !tok.anonymous
            && super::token_is_elevated(&tok.snapshot())
    })
}

fn map_policy_access(desired: u32) -> u32 {
    let mut mask =
        desired & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED);
    if desired & GENERIC_READ != 0 {
        mask |= POLICY_READ;
    }
    if desired & GENERIC_WRITE != 0 {
        mask |= POLICY_WRITE;
    }
    if desired & GENERIC_EXECUTE != 0 {
        mask |= POLICY_EXECUTE;
    }
    if desired & GENERIC_ALL != 0 {
        mask |= POLICY_ALL_ACCESS;
    }
    mask
}

pub unsafe extern "win64" fn LsaOpenPolicy(
    system: *const u8,
    attributes: *const u8,
    desired_access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    // LSA_OBJECT_ATTRIBUTES fields are reserved. Windows callers use both
    // a zero-initialized structure and one with Length set.
    let Ok(attrs) = read::<48>(attributes as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !matches!(u32::from_le_bytes(attrs[..4].try_into().unwrap()), 0 | 48) {
        return STATUS_INVALID_PARAMETER;
    }
    if !system.is_null() {
        let Ok(name) = unicode_string(system as usize) else {
            return STATUS_INVALID_PARAMETER;
        };
        if !is_local_machine(Some(&name)) {
            return RPC_NT_SERVER_UNAVAILABLE;
        }
    }
    // Standard guest tokens can translate names and query local workstation info.
    // Elevated administrative tokens (BUILTIN\Administrators) can also request
    // administrative policy rights such as secret and private-data access.
    let admin = caller_is_admin();
    let max_granted = if admin {
        POLICY_ALL_ACCESS
    } else {
        POLICY_EXECUTE
    };
    let allowed_request = if admin {
        POLICY_MAX_VALID
    } else {
        POLICY_EXECUTE
    };
    let explicit = map_policy_access(desired_access);
    if explicit & !allowed_request != 0 {
        return STATUS_ACCESS_DENIED;
    }
    let access = if desired_access & MAXIMUM_ALLOWED != 0 {
        max_granted | explicit
    } else {
        explicit
    };
    out.write_unaligned(handles::insert(Arc::new(Policy { access })));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LsaClose(handle: HANDLE) -> NTSTATUS {
    if (handles::get_as::<Policy>(handle).is_some()
        || accounts::is_account_handle(handle)
        || handles::get_as::<trust::TrustedDomain>(handle).is_some()
        || handles::get_as::<secrets::SecretHandle>(handle).is_some())
        && handles::close(handle)
    {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

// Each result is one aligned allocation, including any nested strings, domain
// entries and SIDs. Only a published base address can be released by the guest.
static BUFFERS: LazyLock<Mutex<HashMap<usize, Vec<u64>>>> = LazyLock::new(Mutex::default);

pub unsafe extern "win64" fn LsaFreeMemory(buffer: *mut u8) -> NTSTATUS {
    if buffer.is_null() || BUFFERS.lock().unwrap().remove(&(buffer as usize)).is_some() {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

struct Block {
    words: Vec<u64>,
    tail: usize,
}

fn string_space(text: &str) -> usize {
    (text.encode_utf16().count() * 2 + 2).next_multiple_of(4)
}

impl Block {
    fn new(fixed: usize, tail_bytes: usize) -> Result<Self, NTSTATUS> {
        let length = (fixed + tail_bytes).div_ceil(8);
        let mut words = Vec::new();
        words
            .try_reserve_exact(length)
            .map_err(|_| STATUS_NO_MEMORY)?;
        words.resize(length, 0);
        Ok(Self { words, tail: fixed })
    }

    fn put(&mut self, offset: usize, data: &[u8]) {
        // The allocation was sized in full before storing any interior pointers.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast(), self.words.len() * 8)
        };
        bytes[offset..offset + data.len()].copy_from_slice(data);
    }

    fn dword(&mut self, offset: usize, value: u32) {
        self.put(offset, &value.to_le_bytes());
    }

    fn pointer(&mut self, field: usize, offset: usize) {
        let ptr = self.words.as_ptr() as usize + offset;
        self.put(field, &ptr.to_le_bytes());
    }

    fn sid(&mut self, field: usize, sid: &[u8]) {
        if !sid.is_empty() {
            self.pointer(field, self.tail);
            self.put(self.tail, sid);
            self.tail += sid.len();
        }
    }

    fn string(&mut self, field: usize, name: &str) {
        let len = (name.encode_utf16().count() * 2) as u16;
        self.put(field, &len.to_le_bytes());
        self.put(field + 2, &(len + 2).to_le_bytes());
        self.pointer(field + 8, self.tail);
        for (i, unit) in name.encode_utf16().enumerate() {
            self.put(self.tail + i * 2, &unit.to_le_bytes());
        }
        self.tail += string_space(name);
    }

    unsafe fn publish(mut self, out: *mut *mut u8) {
        let addr = self.words.as_mut_ptr().cast();
        BUFFERS.lock().unwrap().insert(addr as usize, self.words);
        out.write_unaligned(addr);
    }
}

// MS-LSAD §3.1.4.8.1 (opnum 2) and Appendix A, LSAPR_POLICY_PRIVILEGE_DEF.
// A definition describes a known privilege, not its possession by an account.
// The Win32 entry separates EntriesRead from the returned array. The opaque
// enumeration handle is a DWORD cursor, including on 64-bit Windows.
pub unsafe extern "win64" fn LsaEnumeratePrivileges(
    handle: HANDLE,
    cursor: *mut u32,
    buffer: *mut *mut u8,
    preferred: u32,
    returned: *mut u32,
) -> NTSTATUS {
    if cursor.is_null()
        || buffer.is_null()
        || returned.is_null()
        || !valid_outputs(&[
            (cursor as usize, 4),
            (buffer as usize, 8),
            (returned as usize, 4),
        ])
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw) = read::<4>(cursor as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let start = u32::from_le_bytes(raw) as usize;
    buffer.write_unaligned(null_mut());
    returned.write_unaligned(0);
    if let Err(status) = check_policy(handle, POLICY_VIEW_LOCAL_INFORMATION) {
        return status;
    }
    if start >= PRIVILEGES.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    // PreferredMaximumLength is a target. Include the entry that reaches
    // the threshold so a tiny or zero preference still makes progress.
    const ENTRY_SIZE: usize = 24;
    let mut count = 0;
    let mut tail = 0;
    for &(name, _) in &PRIVILEGES[start..] {
        count += 1;
        tail += string_space(name);
        if count * ENTRY_SIZE + tail >= preferred as usize {
            break;
        }
    }
    let mut block = match Block::new(count * ENTRY_SIZE, tail) {
        Ok(block) => block,
        Err(status) => return status,
    };
    let end = start + count;
    for (i, &(name, id)) in PRIVILEGES[start..end].iter().enumerate() {
        block.string(i * ENTRY_SIZE, name);
        block.put(i * ENTRY_SIZE + 16, &u64::from(id).to_le_bytes());
    }
    block.publish(buffer);
    returned.write_unaligned(count as u32);
    cursor.write_unaligned(end as u32);
    if end < PRIVILEGES.len() {
        STATUS_MORE_ENTRIES
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn LsaLookupPrivilegeName(
    handle: HANDLE,
    luid: *const u64,
    name: *mut *mut u8,
) -> NTSTATUS {
    if name.is_null() || !valid_outputs(&[(name as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    if handle.is_null() || luid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    name.write_unaligned(null_mut());
    if let Err(status) = check_lookup(handle) {
        return status;
    }
    let Ok(raw) = read::<8>(luid as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let id = u64::from_le_bytes(raw);
    let Some(&(privilege, _)) = PRIVILEGES.iter().find(|(_, n)| u64::from(*n) == id) else {
        return STATUS_NO_SUCH_PRIVILEGE;
    };
    let Ok(mut block) = Block::new(16, string_space(privilege)) else {
        return STATUS_NO_MEMORY;
    };
    block.string(0, privilege);
    block.publish(name);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LsaLookupPrivilegeDisplayName(
    policy: HANDLE,
    name: *const u8,
    display: *mut *mut u8,
    language: *mut u16,
) -> NTSTATUS {
    if display.is_null()
        || language.is_null()
        || name.is_null()
        || !valid_outputs(&[(display as usize, 8), (language as usize, 2)])
    {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(status) = check_lookup(policy) {
        return status;
    }
    let Ok(text) = unicode_string(name as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    display.write_unaligned(null_mut());
    let Some(label) = names::privilege_display_name(&text) else {
        return STATUS_NO_SUCH_PRIVILEGE;
    };
    let Ok(mut block) = Block::new(16, string_space(label)) else {
        return STATUS_NO_MEMORY;
    };
    block.string(0, label);
    block.publish(display);
    language.write_unaligned(names::DISPLAY_LANGID);
    STATUS_SUCCESS
}

fn split_account(sid: &[u8]) -> Option<(Vec<u8>, u32)> {
    if sid[1] == 0 {
        return None;
    }
    let at = sid.len() - 4;
    let mut domain = sid[..at].to_vec();
    domain[1] -= 1;
    Some((domain, u32::from_le_bytes(sid[at..].try_into().unwrap())))
}

fn unmapped_domain(prefix: &[u8]) -> Option<String> {
    static AUTHORITIES: LazyLock<HashMap<Vec<u8>, &'static str>> = LazyLock::new(|| {
        names::ACCOUNTS
            .iter()
            .filter(|&&(_, _, _, usage)| usage != SID_DOMAIN)
            .filter_map(|&(kind, _, name, _)| {
                Some((split_account(&sid::fixed_sid(kind)?)?.0, name))
            })
            .collect()
    });
    AUTHORITIES.get(prefix).map(|&s| s.to_owned()).or_else(|| sidmap::lookup_domain_by_prefix(prefix))
}

fn text_sid(sid: &[u8]) -> String {
    // SID_IDENTIFIER_AUTHORITY is six bytes in network order.
    let authority = sid[2..8].iter().fold(0u64, |v, b| (v << 8) | u64::from(*b));
    let mut text = if authority > u64::from(u32::MAX) {
        format!("S-1-0x{authority:012x}")
    } else {
        format!("S-1-{authority}")
    };
    for part in sid[8..].chunks_exact(4) {
        let _ = write!(text, "-{}", u32::from_le_bytes(part.try_into().unwrap()));
    }
    text
}

struct Translation {
    usage: u32,
    domain: u32,
    sid: Vec<u8>,
    rid: u32,
    name: String,
}

#[derive(Default)]
struct Batch {
    domains: Vec<(Vec<u8>, String)>,
    entries: Vec<Translation>,
    mapped: usize,
}

#[derive(Clone, Copy)]
enum Output {
    RelativeSid,
    FullSid,
    Name,
}

impl Batch {
    fn domain(&mut self, sid: Vec<u8>, name: String) -> u32 {
        if let Some(i) = self.domains.iter().position(|d| d.0 == sid) {
            return i as u32;
        }
        let i = self.domains.len();
        self.domains.push((sid, name));
        i as u32
    }

    fn known(&mut self, sid: Vec<u8>, usage: u32, account: &str, domain: String) {
        // Only account SIDs have a relative identifier. Domain SIDs are
        // themselves the complete key of a referenced domain.
        let (prefix, rid) = if usage == SID_DOMAIN {
            (sid.clone(), 0)
        } else {
            split_account(&sid).expect("well-known account has a RID")
        };
        let domain = self.domain(prefix, domain);
        self.mapped += 1;
        self.entries.push(Translation {
            usage,
            domain,
            sid,
            rid,
            name: account.to_owned(),
        });
    }

    fn by_name(&mut self, text: &str) {
        if let Some((sid, domain, usage)) = names::known_account(text) {
            self.known(sid, usage, "", domain);
        } else {
            // A qualified name can identify a referenced domain even when
            // the account itself has no mapping.
            let domain = text
                .split_once('\\')
                .and_then(|(name, _)| sidmap::lookup_account(name))
                .filter(|(_, _, usage)| *usage == SID_DOMAIN)
                .map(|(sid, name, _)| self.domain(sid, name))
                .unwrap_or(NO_DOMAIN);
            self.entries.push(Translation {
                usage: SID_UNKNOWN,
                domain,
                sid: Vec::new(),
                rid: 0,
                name: String::new(),
            });
        }
    }

    fn by_sid(&mut self, addr: usize) -> Result<(), NTSTATUS> {
        let prefix = read::<8>(addr).map_err(|_| STATUS_INVALID_SID)?;
        if prefix[0] != 1 || prefix[1] > 15 {
            return Err(STATUS_INVALID_SID);
        }
        let mut sid = vec![0; 8 + 4 * prefix[1] as usize];
        if !copy_in(addr, &mut sid) || sid[..8] != prefix {
            return Err(STATUS_INVALID_SID);
        }
        if let Some((name, domain, usage)) = names::known_sid(&sid) {
            self.known(sid, usage, &name, domain);
        } else {
            // The LSA contract returns a decimal RID for unrecognized accounts
            // in a known domain, and the entire SID for an unknown domain.
            let (domain, name) = split_account(&sid)
                .and_then(|(prefix, rid)| {
                    let name = unmapped_domain(&prefix)?;
                    Some((self.domain(prefix, name), rid.to_string()))
                })
                .unwrap_or_else(|| (NO_DOMAIN, text_sid(&sid)));
            self.entries.push(Translation {
                usage: SID_UNKNOWN,
                domain,
                sid,
                rid: 0,
                name,
            });
        }
        Ok(())
    }

    fn domains_block(&self) -> Result<Block, NTSTATUS> {
        let tail = self
            .domains
            .iter()
            .map(|(sid, text)| sid.len() + string_space(text))
            .sum();
        let mut block = Block::new(16 + 24 * self.domains.len(), tail)?;
        block.dword(0, self.domains.len() as u32);
        if !self.domains.is_empty() {
            block.pointer(8, 16);
        }
        for (i, (sid, name)) in self.domains.iter().enumerate() {
            let offset = 16 + 24 * i;
            block.string(offset, name);
            block.sid(offset + 16, sid);
        }
        Ok(block)
    }

    fn translations_block(&self, output: Output) -> Result<Block, NTSTATUS> {
        let (stride, tail) = match output {
            Output::RelativeSid => (12, 0),
            Output::FullSid => (24, self.entries.iter().map(|t| t.sid.len()).sum()),
            Output::Name => (32, self.entries.iter().map(|t| string_space(&t.name)).sum()),
        };
        let mut block = Block::new(stride * self.entries.len(), tail)?;
        for (i, t) in self.entries.iter().enumerate() {
            let offset = stride * i;
            block.dword(offset, t.usage);
            match output {
                Output::RelativeSid => {
                    block.dword(offset + 4, t.rid);
                    block.dword(offset + 8, t.domain);
                }
                Output::FullSid => {
                    block.sid(offset + 8, &t.sid);
                    block.dword(offset + 16, t.domain);
                    // No forest or external-domain flags apply.
                }
                Output::Name => {
                    block.string(offset + 8, &t.name);
                    block.dword(offset + 24, t.domain);
                }
            }
        }
        Ok(block)
    }

    fn status(&self) -> NTSTATUS {
        if self.mapped == self.entries.len() {
            STATUS_SUCCESS
        } else if self.mapped == 0 {
            STATUS_NONE_MAPPED
        } else {
            STATUS_SOME_NOT_MAPPED
        }
    }
}

unsafe fn lookup(
    policy: HANDLE,
    flags: u32,
    count: u32,
    input: *const u8,
    domains: *mut *mut u8,
    translations: *mut *mut u8,
    output: Output,
) -> Result<NTSTATUS, NTSTATUS> {
    check_lookup(policy)?;
    if count == 0
        || input.is_null()
        || domains.is_null()
        || translations.is_null()
        || flags & !LSA_LOOKUP_ISOLATED_AS_LOCAL != 0
        || !valid_outputs(&[(domains as usize, 8), (translations as usize, 8)])
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let stride = match output {
        Output::Name if count > 20_480 => return Err(STATUS_TOO_MANY_SIDS),
        Output::Name => 8,
        _ if count > 1_000 => return Err(STATUS_TOO_MANY_NAMES),
        _ => 16,
    };
    let mut batch = Batch::default();
    let length = stride * count as usize;
    if inaccessible(input as usize, length, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    for i in 0..count as usize {
        let addr = input as usize + stride * i;
        match output {
            Output::Name => batch.by_sid(usize::from_le_bytes(read::<8>(addr)?))?,
            _ => batch.by_name(&unicode_string(addr)?),
        }
    }
    // Publish the two independently freeable blocks together even for
    // STATUS_NONE_MAPPED and STATUS_SOME_NOT_MAPPED. No partial publication
    // on invalid input or failure to allocate the second block.
    let domain_list = batch.domains_block()?;
    let entries = batch.translations_block(output)?;
    domain_list.publish(domains);
    entries.publish(translations);
    Ok(batch.status())
}

pub unsafe extern "win64" fn LsaLookupNames(
    policy: HANDLE,
    count: u32,
    names: *const u8,
    domains: *mut *mut u8,
    sids: *mut *mut u8,
) -> NTSTATUS {
    lookup(policy, 0, count, names, domains, sids, Output::RelativeSid)
        .unwrap_or_else(|status| status)
}

pub unsafe extern "win64" fn LsaLookupNames2(
    policy: HANDLE,
    flags: u32,
    count: u32,
    names: *const u8,
    domains: *mut *mut u8,
    sids: *mut *mut u8,
) -> NTSTATUS {
    lookup(policy, flags, count, names, domains, sids, Output::FullSid)
        .unwrap_or_else(|status| status)
}

pub unsafe extern "win64" fn LsaLookupSids(
    policy: HANDLE,
    count: u32,
    sids: *const *const u8,
    domains: *mut *mut u8,
    names: *mut *mut u8,
) -> NTSTATUS {
    lookup(policy, 0, count, sids.cast(), domains, names, Output::Name)
        .unwrap_or_else(|status| status)
}

#[path = "policy_state.rs"]
mod state;
#[path = "policy/accounts.rs"]
mod accounts;
pub use self::accounts::{
    LsaCreateAccount, LsaAddPrivilegesToAccount, LsaRemovePrivilegesFromAccount,
    LsaSetSystemAccessAccount,
};
#[path = "policy/secrets.rs"]
mod secrets;
#[path = "policy/trust.rs"]
mod trust;
pub(crate) use self::trust::outbound_trust_names;
pub use self::trust::{
    LsaCreateTrustedDomain, LsaOpenTrustedDomain, LsaQueryInfoTrustedDomain,
    LsaSetInformationTrustedDomain,
};
pub use self::secrets::{
    LsaCreateSecret, LsaDelete, LsaOpenSecret, LsaQuerySecret, LsaRetrievePrivateData,
    LsaSetSecret, LsaStorePrivateData,
};
pub use self::state::{
    LsaAddAccountRights, LsaCreateTrustedDomainEx, LsaDeleteTrustedDomain,
    LsaEnumerateAccountRights, LsaEnumerateAccounts, LsaEnumerateAccountsWithUserRight,
    LsaEnumeratePrivilegesOfAccount, LsaGetSystemAccessAccount, LsaOpenAccount,
    LsaEnumerateTrustedDomains, LsaEnumerateTrustedDomainsEx, LsaGetUserName,
    LsaOpenTrustedDomainByName, LsaQueryInformationPolicy, LsaQueryTrustedDomainInfo,
    LsaQueryTrustedDomainInfoByName, LsaRegisterPolicyChangeNotification, LsaRemoveAccountRights,
    LsaSetInformationPolicy, LsaSetTrustedDomainInfoByName, LsaSetTrustedDomainInformation,
    LsaUnregisterPolicyChangeNotification,
};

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
        assert!(!handle.is_null());
        handle
    }

    unsafe fn field<T: Copy>(ptr: *const u8, offset: usize) -> T {
        ptr.add(offset).cast::<T>().read_unaligned()
    }

    unsafe fn counted(out: *mut u8, text: &str) -> Vec<u8> {
        let mut bytes = vec![0];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let length = (bytes.len() - 1) as u16;
        out.cast::<u16>().write_unaligned(length);
        out.add(2).cast::<u16>().write_unaligned(length);
        out.add(8)
            .cast::<*const u8>()
            .write_unaligned(bytes.as_ptr().add(1));
        bytes
    }

    unsafe fn verify_name(addr: *const u8, expected: &str) {
        assert_eq!(unicode_string(addr as usize).unwrap(), expected);
        let len = field::<u16>(addr, 0) as usize;
        assert_eq!(field::<u16>(addr, 2) as usize, len + 2);
        let ptr = field::<*const u8>(addr, 8);
        assert!(!ptr.is_null());
        assert_eq!(field::<u16>(ptr, len), 0);
    }

    #[test]
    fn privilege_catalog_paging_honors_view_rights_and_returns_complete_records() {
        unsafe {
            let func: unsafe extern "win64" fn(
                HANDLE,
                *mut u32,
                *mut *mut u8,
                u32,
                *mut u32,
            ) -> NTSTATUS = LsaEnumeratePrivileges;
            assert_eq!(
                crate::lookup("advapi32.dll", "LsaEnumeratePrivileges"),
                Some(func as *const ())
            );
            let mut raw = [0xa5u8; 18];
            let cursor = raw.as_mut_ptr().add(1).cast::<u32>();
            let buffer = raw.as_mut_ptr().add(5).cast::<*mut u8>();
            let count = raw.as_mut_ptr().add(13).cast::<u32>();
            let denied = open(POLICY_LOOKUP_NAMES);
            cursor.write_unaligned(0);
            assert_eq!(func(denied, cursor, buffer, 1, count), STATUS_ACCESS_DENIED);
            assert_eq!(cursor.read_unaligned(), 0);
            assert_eq!(count.read_unaligned(), 0);
            assert!(buffer.read_unaligned().is_null());
            assert_eq!(LsaClose(denied), STATUS_SUCCESS);
            assert_eq!(
                func(denied, cursor, buffer, 1, count),
                STATUS_INVALID_HANDLE
            );
            let policy = open(POLICY_VIEW_LOCAL_INFORMATION);
            assert_eq!(
                func(policy, cursor, buffer, 1, cursor),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                func(policy, null_mut(), buffer, 1, count),
                STATUS_INVALID_PARAMETER
            );
            for preferred in [0, 1, 96, 128, 256, u32::MAX] {
                cursor.write_unaligned(0);
                let mut index = 0;
                while index < PRIVILEGES.len() {
                    let status = func(policy, cursor, buffer, preferred, count);
                    let entries = count.read_unaligned() as usize;
                    assert!(entries > 0 && index + entries <= PRIVILEGES.len());
                    if preferred < 2 {
                        assert_eq!(entries, 1);
                    }
                    if preferred == u32::MAX {
                        assert_eq!(entries, PRIVILEGES.len());
                    }
                    let out = buffer.read_unaligned();
                    for i in 0..entries {
                        let (name, id) = PRIVILEGES[index + i];
                        verify_name(out.add(i * 24), name);
                        assert_eq!(field::<u64>(out, i * 24 + 16), id as u64);
                    }
                    index += entries;
                    assert_eq!(cursor.read_unaligned() as usize, index);
                    assert_eq!(
                        status,
                        if index < PRIVILEGES.len() {
                            STATUS_MORE_ENTRIES
                        } else {
                            STATUS_SUCCESS
                        }
                    );
                    assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);
                }
                assert_eq!(
                    func(policy, cursor, buffer, preferred, count),
                    STATUS_NO_MORE_ENTRIES
                );
                assert_eq!(count.read_unaligned(), 0);
                assert!(buffer.read_unaligned().is_null());
            }
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn counted_privilege_labels_and_null_luid_sentinel() {
        unsafe {
            let policy = open(POLICY_LOOKUP_NAMES);
            let mut display = 0x1234usize as *mut u8;
            assert_eq!(
                LsaLookupPrivilegeName(policy, null(), &mut display),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(display as usize, 0x1234);
            let mut args = [0xffu8; 20];
            let input = args.as_mut_ptr().add(1);
            let language = input.add(16).cast::<u16>();
            for &(name, _) in PRIVILEGES {
                let _text = counted(input, &name.to_ascii_lowercase());
                let label = names::privilege_display_name(name).unwrap();
                assert_eq!(
                    LsaLookupPrivilegeDisplayName(policy, input, &mut display, language),
                    STATUS_SUCCESS
                );
                assert_eq!(language.read_unaligned(), 0x409);
                assert_eq!(args[19], 0xff);
                verify_name(display, label);
                assert_eq!(LsaFreeMemory(display), STATUS_SUCCESS);
            }
            language.write_unaligned(0xfeed);
            let _text = counted(input, "UnsupportedPrivilege");
            assert_eq!(
                LsaLookupPrivilegeDisplayName(policy, input, &mut display, language),
                STATUS_NO_SUCH_PRIVILEGE
            );
            assert!(display.is_null());
            assert_eq!(language.read_unaligned(), 0xfeed);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn access_lifetime_locality_and_privilege_luid() {
        unsafe {
            let mut bytes = [0u8; 50];
            let attrs = bytes.as_mut_ptr().add(1);
            attrs.cast::<u32>().write_unaligned(48);
            let mut outputs = [0u8; 18];
            let slot = outputs.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut server = [0; 16];
            let _bytes = counted(server.as_mut_ptr(), r"\\unavailable-guest-system");
            assert_eq!(
                LsaOpenPolicy(server.as_ptr(), attrs, POLICY_LOOKUP_NAMES, slot),
                RPC_NT_SERVER_UNAVAILABLE
            );
            assert_eq!(
                LsaOpenPolicy(null(), attrs, 0xf0fff, slot),
                STATUS_ACCESS_DENIED
            );
            assert!(slot.read_unaligned().is_null());
            let handle = open(1); // POLICY_VIEW_LOCAL_INFORMATION alone
            let mut name = null_mut();
            assert_eq!(
                LsaLookupPrivilegeName(handle, &23, &mut name),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
            assert_eq!(LsaClose(handle), STATUS_INVALID_HANDLE);
            assert_eq!(
                LsaLookupPrivilegeName(handle, &23, &mut name),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaOpenPolicy(null(), attrs, GENERIC_EXECUTE, slot),
                STATUS_SUCCESS
            );
            let handle = slot.read_unaligned();
            let output = outputs.as_mut_ptr().add(9).cast::<*mut u8>();
            let luid = attrs.cast::<u64>();
            for &(text, id) in PRIVILEGES {
                luid.write_unaligned(id as u64);
                assert_eq!(LsaLookupPrivilegeName(handle, luid, output), STATUS_SUCCESS);
                name = output.read_unaligned();
                verify_name(name, text);
                assert_eq!(LsaFreeMemory(name.add(16)), STATUS_INVALID_PARAMETER);
                assert_eq!(LsaFreeMemory(name), STATUS_SUCCESS);
                assert_eq!(LsaFreeMemory(name), STATUS_INVALID_PARAMETER);
            }
            luid.write_unaligned(0x100000017);
            assert_eq!(
                LsaLookupPrivilegeName(handle, luid, output),
                STATUS_NO_SUCH_PRIVILEGE
            );
            assert!(output.read_unaligned().is_null());
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
        }
    }

    #[test]
    fn counted_names_are_not_terminated_and_domains_are_reused() {
        unsafe {
            let handle = open(POLICY_LOOKUP_NAMES);
            let mut bytes = [0; 65];
            let input = bytes.as_mut_ptr().add(1);
            let _texts = [
                counted(input, "LOCAL SERVICE"),
                counted(input.add(16), "LOCAL SERVIC"),
                counted(input.add(32), r"NT AUTHORITY\LocalService"),
                counted(input.add(48), r"BUILTIN\users"),
            ];
            let mut output = [0u8; 17];
            let d = output.as_mut_ptr().add(1).cast::<*mut u8>();
            let s = output.as_mut_ptr().add(9).cast::<*mut u8>();
            assert_eq!(
                LsaLookupNames2(handle, LSA_LOOKUP_ISOLATED_AS_LOCAL, 4, input, d, s),
                STATUS_SOME_NOT_MAPPED
            );
            let domains = d.read_unaligned();
            let entries = s.read_unaligned();
            assert_eq!(field::<u32>(domains, 0), 2);
            let list = field::<*const u8>(domains, 8);
            verify_name(list, "NT AUTHORITY");
            verify_name(list.add(24), "BUILTIN");
            assert_eq!(
                field::<[u8; 8]>(field(list, 16), 0).to_vec(),
                sid::fixed_sid(7).unwrap()
            );
            for (i, (usage, index)) in [(5, 0), (8, NO_DOMAIN), (5, 0), (4, 1)]
                .into_iter()
                .enumerate()
            {
                let e = entries.add(24 * i);
                assert_eq!(field::<u32>(e, 0), usage);
                assert_eq!(field::<u32>(e, 16), index);
                assert_eq!(field::<u32>(e, 20), 0);
                let addr = field::<*const u8>(e, 8);
                if i == 1 {
                    assert!(addr.is_null());
                } else {
                    let sid = sid::fixed_sid(if i == 3 { 27 } else { 23 }).unwrap();
                    assert_eq!(std::slice::from_raw_parts(addr, sid.len()), sid);
                }
            }
            assert_eq!(LsaFreeMemory(domains), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(entries), STATUS_SUCCESS);
            assert_eq!(
                LsaLookupNames(handle, 4, input, d, s),
                STATUS_SOME_NOT_MAPPED
            );
            let entries = s.read_unaligned();
            for (i, triple) in [[5, 19, 0], [8, 0, NO_DOMAIN], [5, 19, 0], [4, 545, 1]]
                .into_iter()
                .enumerate()
            {
                assert_eq!(field::<[u32; 3]>(entries, i * 12), triple);
            }
            assert_eq!(LsaFreeMemory(entries), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(d.read_unaligned()), STATUS_SUCCESS);
            assert_eq!(
                LsaLookupNames2(handle, 0, 1, input.add(16), d, s),
                STATUS_NONE_MAPPED
            );
            assert_eq!(field::<u32>(d.read_unaligned(), 0), 0);
            assert_eq!(field::<u32>(s.read_unaligned(), 0), SID_UNKNOWN);
            assert_eq!(LsaFreeMemory(s.read_unaligned()), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(d.read_unaligned()), STATUS_SUCCESS);
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
        }
    }

    #[test]
    fn unmapped_sids_use_decimal_known_rids_or_full_text() {
        unsafe {
            let handle = open(MAXIMUM_ALLOWED);
            let everyone = sid::fixed_sid(1).unwrap();
            let users = sid::fixed_sid(27).unwrap();
            let mut unrecognized = users.clone();
            unrecognized[12..].copy_from_slice(&77777u32.to_le_bytes());
            let outside: [u8; 16] = [1, 2, 0, 0, 0, 0, 4, 210, 1, 0, 0, 0, 2, 0, 0, 0];
            let mut array = [0u8; 33];
            let addresses = array.as_mut_ptr().add(1).cast::<*const u8>();
            for (i, p) in [
                everyone.as_ptr(),
                users.as_ptr(),
                unrecognized.as_ptr(),
                outside.as_ptr(),
            ]
            .into_iter()
            .enumerate()
            {
                addresses.add(i).write_unaligned(p);
            }
            let (mut d, mut n) = (null_mut(), null_mut());
            assert_eq!(
                LsaLookupSids(handle, 4, addresses, &mut d, &mut n),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(field::<u32>(d, 0), 2);
            let list = field::<*const u8>(d, 8);
            verify_name(list, "");
            verify_name(list.add(24), "BUILTIN");
            for (i, (usage, name, domain)) in [
                (5, "Everyone", 0),
                (4, "Users", 1),
                (8, "77777", 1),
                (8, "S-1-1234-1-2", NO_DOMAIN),
            ]
            .into_iter()
            .enumerate()
            {
                let row = n.add(i * 32);
                assert_eq!(field::<u32>(row, 0), usage);
                assert_eq!(field::<u32>(row, 24), domain);
                verify_name(row.add(8), name);
            }
            assert_eq!(LsaFreeMemory(d), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(n), STATUS_SUCCESS);
            assert_eq!(
                LsaLookupSids(handle, 1, addresses.add(3), &mut d, &mut n),
                STATUS_NONE_MAPPED
            );
            assert_eq!(field::<u32>(d, 0), 0);
            assert_eq!(LsaFreeMemory(n), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(d), STATUS_SUCCESS);
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
        }
    }

    #[test]
    fn limits_invalid_input_and_overlapping_slots_do_not_publish() {
        unsafe {
            let handle = open(POLICY_LOOKUP_NAMES);
            let mut domain = 1usize as *mut u8;
            let mut items = 2usize as *mut u8;
            let mut name = [0; 16];
            let _text = counted(name.as_mut_ptr(), "abc");
            name[0] = 5;
            let sid = [1u8, 16, 0, 0, 0, 0, 0, 5];
            let bad_sid = sid.as_ptr();
            assert_eq!(
                LsaLookupNames(handle, 1001, name.as_ptr(), &mut domain, &mut items),
                STATUS_TOO_MANY_NAMES
            );
            assert_eq!(
                LsaLookupSids(handle, 20481, &bad_sid, &mut domain, &mut items),
                STATUS_TOO_MANY_SIDS
            );
            assert_eq!(
                LsaLookupSids(handle, 1, &bad_sid, &mut domain, &mut items),
                STATUS_INVALID_SID
            );
            assert_eq!(
                LsaLookupNames2(handle, 2, 1, name.as_ptr(), &mut domain, &mut items),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaLookupNames(handle, 1, name.as_ptr(), &mut domain, &mut items),
                STATUS_INVALID_PARAMETER
            );
            let same = &mut domain as *mut _;
            assert_eq!(
                LsaLookupNames(handle, 1, name.as_ptr(), same, same),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(domain as usize, 1);
            assert_eq!(items as usize, 2);
            assert_eq!(LsaClose(handle), STATUS_SUCCESS);
        }
    }

    #[test]
    fn published_policy_entry_points_match_win64_abi() {
        macro_rules! binding {
            ($name:ident($($arg:ty),*)) => {{
                let f:unsafe extern "win64" fn($($arg),*) -> NTSTATUS = $name;
                assert_eq!(crate::lookup("advapi32.dll",stringify!($name)),Some(f as *const ()));
            }};
        }
        binding!(LsaOpenPolicy(*const u8, *const u8, u32, *mut HANDLE));
        binding!(LsaClose(HANDLE));
        binding!(LsaLookupPrivilegeDisplayName(HANDLE, *const u8, *mut *mut u8, *mut u16));
        binding!(LsaFreeMemory(*mut u8));
        binding!(LsaLookupPrivilegeName(HANDLE, *const u64, *mut *mut u8));
        binding!(LsaLookupNames(HANDLE, u32, *const u8, *mut *mut u8, *mut *mut u8));
        binding!(LsaLookupNames2(HANDLE, u32, u32, *const u8, *mut *mut u8, *mut *mut u8));
        binding!(LsaLookupSids(HANDLE, u32, *const *const u8, *mut *mut u8, *mut *mut u8));
    }
}
