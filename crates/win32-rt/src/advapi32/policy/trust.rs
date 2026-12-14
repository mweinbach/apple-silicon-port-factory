//! Guest-local LSA Trusted Domain Object (TDO) creation, opening, query, and update.
//!
//! Prototypes, access masks, information classes, and Win64 structure layouts follow:
//! - `[MS-LSAD]` §2.2.1.1.3 (Trusted Domain Access Values), §2.2.7 (Trusted Domain
//!   Information Classes and Structures), §3.1.4.7.1 (`LsarOpenTrustedDomain`, Opnum 25),
//!   §3.1.4.7.2 (`LsarQueryInfoTrustedDomain`, Opnum 26), §3.1.4.7.6
//!   (`LsarSetInformationTrustedDomain`, Opnum 27), and §3.1.4.7.10
//!   (`LsarCreateTrustedDomain`, Opnum 12).
//! - Wine 12.0-rc2 `dlls/advapi32/advapi32.spec` and `include/ntsecapi.h`.
//! - Windows SDK / MinGW-w64 `ntsecapi.h` (`TRUSTED_INFORMATION_CLASS`,
//!   `LSA_TRUST_INFORMATION`, `TRUSTED_DOMAIN_*`, `LSA_AUTH_INFORMATION`).
//!
//! All state stays strictly process-local inside the guest runtime. No host LSA
//! database, domain controller, network endpoint, or host credential store is
//! queried or modified. Policy and trusted-domain handle access rights are
//! enforced on every call without any ACL bypass.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    caller_is_admin, check_policy, copy_in, read, unicode_units, valid_outputs, Block,
    GENERIC_EXECUTE, MAXIMUM_ALLOWED, POLICY_GET_PRIVATE_INFORMATION,
    POLICY_VIEW_LOCAL_INFORMATION, STATUS_INVALID_SID,
};
use crate::handles;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_MORE_ENTRIES, STATUS_NO_MEMORY, STATUS_NO_MORE_ENTRIES,
    STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_PRIVILEGE_NOT_HELD,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const POLICY_TRUST_ADMIN: u32 = 0x0000_0008;

// [MS-LSAD] §2.2.1.1.3 Trusted Domain Access Values.
const TRUSTED_QUERY_DOMAIN_NAME: u32 = 0x0000_0001;
const TRUSTED_QUERY_CONTROLLERS: u32 = 0x0000_0002;
const TRUSTED_SET_CONTROLLERS: u32 = 0x0000_0004;
const TRUSTED_QUERY_POSIX: u32 = 0x0000_0008;
const TRUSTED_SET_POSIX: u32 = 0x0000_0010;
const TRUSTED_SET_AUTH: u32 = 0x0000_0020;
const TRUSTED_QUERY_AUTH: u32 = 0x0000_0040;

const DELETE: u32 = 0x0001_0000;
const STANDARD_RIGHTS_READ: u32 = 0x0002_0000;
const STANDARD_RIGHTS_WRITE: u32 = 0x0002_0000;
const STANDARD_RIGHTS_EXECUTE: u32 = 0x0002_0000;
const STANDARD_RIGHTS_REQUIRED: u32 = 0x000F_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;

const TRUSTED_READ: u32 = STANDARD_RIGHTS_READ | TRUSTED_QUERY_DOMAIN_NAME;
const TRUSTED_WRITE: u32 =
    STANDARD_RIGHTS_WRITE | TRUSTED_SET_CONTROLLERS | TRUSTED_SET_POSIX | TRUSTED_SET_AUTH;
const TRUSTED_EXECUTE: u32 =
    STANDARD_RIGHTS_EXECUTE | TRUSTED_QUERY_CONTROLLERS | TRUSTED_QUERY_POSIX;
const TRUSTED_ALL_ACCESS: u32 = STANDARD_RIGHTS_REQUIRED
    | TRUSTED_QUERY_DOMAIN_NAME
    | TRUSTED_QUERY_CONTROLLERS
    | TRUSTED_SET_CONTROLLERS
    | TRUSTED_QUERY_POSIX
    | TRUSTED_SET_POSIX
    | TRUSTED_SET_AUTH
    | TRUSTED_QUERY_AUTH;

// Standard (non-administrator) guest callers may only obtain non-secret read/execute
// rights on an existing TDO; secrets and mutations always require administrative rights.
const TRUSTED_STANDARD_USER_ACCESS: u32 = TRUSTED_READ | TRUSTED_EXECUTE;

// TRUSTED_INFORMATION_CLASS values from ntsecapi.h / [MS-LSAD] §2.2.7.1.
const TRUSTED_DOMAIN_NAME_INFORMATION: u32 = 1;
const TRUSTED_CONTROLLERS_INFORMATION: u32 = 2;
const TRUSTED_POSIX_OFFSET_INFORMATION: u32 = 3;
const TRUSTED_PASSWORD_INFORMATION: u32 = 4;
const TRUSTED_DOMAIN_INFORMATION_BASIC: u32 = 5;
const TRUSTED_DOMAIN_INFORMATION_EX: u32 = 6;
const TRUSTED_DOMAIN_AUTH_INFORMATION: u32 = 7;
const TRUSTED_DOMAIN_FULL_INFORMATION: u32 = 8;
const TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES: u32 = 13;

// Trust direction, type, attribute, and auth-type ranges from ntsecapi.h.
const TRUST_DIRECTION_OUTBOUND: u32 = 2;
const TRUST_DIRECTION_BIDIRECTIONAL: u32 = 3;
const TRUST_TYPE_DOWNLEVEL: u32 = 1;
const TRUST_TYPE_MIT: u32 = 3;
const TRUST_TYPE_AAD: u32 = 5;
const TRUST_ATTRIBUTES_VALID: u32 = 0xFF03_FFFF;
const TRUST_AUTH_TYPE_NONE: u32 = 0;
const TRUST_AUTH_TYPE_VERSION: u32 = 3;

// Defensive bounds for guest-supplied trust records and auth blobs.
const MAX_TRUSTED_DOMAINS: usize = 256;
const MAX_STRING_BYTES: usize = 65_532;
const MAX_AUTH_INFOS: usize = 64;
const MAX_AUTH_BLOB_BYTES: usize = 64 * 1024;

// Win64 fixed structure sizes (corroborated against MinGW-w64 ntsecapi.h).
const LSA_TRUST_INFO_SIZE: usize = 24;
const TRUSTED_NAME_INFO_SIZE: usize = 16;
const TRUSTED_POSIX_INFO_SIZE: usize = 4;
const TRUSTED_PASSWORD_INFO_SIZE: usize = 32;
const TRUSTED_INFO_EX_SIZE: usize = 56;
const LSA_AUTH_INFO_SIZE: usize = 24;
const TRUSTED_AUTH_INFO_SIZE: usize = 48;
const TRUSTED_FULL_INFO_SIZE: usize = 112;
const TRUSTED_ENCTYPES_INFO_SIZE: usize = 4;

/// Kernel-object backing for an open `LSA_HANDLE` referencing a guest Trusted Domain Object.
/// Wire `handles::get_as::<trust::TrustedDomain>(handle).is_some()` into `policy::LsaClose`.
pub(super) struct TrustedDomain {
    id: u64,
    access: u32,
}

impl handles::KObject for TrustedDomain {
    fn type_name(&self) -> &'static str {
        "LsaTrustedDomain"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Clone, Default)]
struct AuthEntry {
    last_update_time: i64,
    auth_type: u32,
    auth_info: Vec<u8>,
}

impl AuthEntry {
    fn wipe(&mut self) {
        self.auth_info.fill(0);
        self.auth_info.clear();
    }
}

#[derive(Clone, Default)]
struct AuthData {
    incoming: Vec<AuthEntry>,
    incoming_previous: Vec<AuthEntry>,
    outgoing: Vec<AuthEntry>,
    outgoing_previous: Vec<AuthEntry>,
}

impl AuthData {
    fn wipe(&mut self) {
        for list in [
            &mut self.incoming,
            &mut self.incoming_previous,
            &mut self.outgoing,
            &mut self.outgoing_previous,
        ] {
            for entry in list.iter_mut() {
                entry.wipe();
            }
            list.clear();
        }
    }
}

#[derive(Clone)]
struct TrustedDomainRecord {
    id: u64,
    name: Vec<u16>,
    flat_name: Vec<u16>,
    sid: Vec<u8>,
    trust_direction: u32,
    trust_type: u32,
    trust_attributes: u32,
    posix_offset: u32,
    password: Vec<u16>,
    old_password: Vec<u16>,
    auth_info: AuthData,
    supported_encryption_types: u32,
}

impl TrustedDomainRecord {
    fn wipe_secrets(&mut self) {
        self.password.fill(0);
        self.password.clear();
        self.old_password.fill(0);
        self.old_password.clear();
        self.auth_info.wipe();
    }
}

#[derive(Default)]
struct TrustedDomainStore {
    next_id: u64,
    records: Vec<TrustedDomainRecord>,
}

static TRUSTED_DOMAINS: LazyLock<Mutex<TrustedDomainStore>> = LazyLock::new(Mutex::default);

/// Netlogon exposes the flat names of directly trusted domains, never the
/// corresponding authentication records or names of inbound-only trusts.
pub(crate) fn outbound_trust_names() -> Vec<Vec<u16>> {
    TRUSTED_DOMAINS.lock().unwrap().records.iter()
        .filter(|record| record.trust_direction & TRUST_DIRECTION_OUTBOUND != 0)
        .map(|record| record.flat_name.clone())
        .collect()
}

fn status(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

fn resolve_trusted_access(desired: u32, max_allowed: u32) -> Result<u32, NTSTATUS> {
    if desired & ACCESS_SYSTEM_SECURITY != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    let want_max = desired & MAXIMUM_ALLOWED != 0;
    let mut mapped =
        desired & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL | MAXIMUM_ALLOWED);
    if desired & GENERIC_READ != 0 {
        mapped |= TRUSTED_READ;
    }
    if desired & GENERIC_WRITE != 0 {
        mapped |= TRUSTED_WRITE;
    }
    if desired & GENERIC_EXECUTE != 0 {
        mapped |= TRUSTED_EXECUTE;
    }
    if desired & GENERIC_ALL != 0 {
        mapped |= TRUSTED_ALL_ACCESS;
    }
    if mapped & !TRUSTED_ALL_ACCESS != 0 || mapped & !max_allowed != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(if want_max { max_allowed } else { mapped })
}

fn fold_utf16(units: &[u16]) -> String {
    String::from_utf16_lossy(units).to_uppercase()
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

fn read_required_name(addr: usize) -> Result<Vec<u16>, NTSTATUS> {
    let units = unicode_units(addr)?;
    if units.is_empty()
        || units.len() * 2 > MAX_STRING_BYTES
        || units.contains(&0)
        || String::from_utf16(&units).is_err()
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(units)
}

fn read_optional_secret_string(addr: usize) -> Result<Vec<u16>, NTSTATUS> {
    let units = unicode_units(addr)?;
    if units.len() * 2 > MAX_STRING_BYTES {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(units)
}

struct InfoExCreate {
    name: Vec<u16>,
    flat_name: Vec<u16>,
    sid: Vec<u8>,
    trust_direction: u32,
    trust_type: u32,
    trust_attributes: u32,
}

fn read_info_ex_create(addr: usize) -> Result<InfoExCreate, NTSTATUS> {
    let raw = read::<TRUSTED_INFO_EX_SIZE>(addr)?;
    let name = read_required_name(addr)?;
    let flat_name = read_required_name(addr + 16)?;
    let sid_ptr = usize::from_le_bytes(raw[32..40].try_into().unwrap());
    let trust_direction = u32::from_le_bytes(raw[40..44].try_into().unwrap());
    let trust_type = u32::from_le_bytes(raw[44..48].try_into().unwrap());
    let trust_attributes = u32::from_le_bytes(raw[48..52].try_into().unwrap());
    if trust_direction > TRUST_DIRECTION_BIDIRECTIONAL
        || !(TRUST_TYPE_DOWNLEVEL..=TRUST_TYPE_AAD).contains(&trust_type)
        || trust_attributes & !TRUST_ATTRIBUTES_VALID != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let sid = if sid_ptr == 0 {
        if trust_type == TRUST_TYPE_MIT {
            Vec::new()
        } else {
            return Err(STATUS_INVALID_PARAMETER);
        }
    } else {
        read_sid(sid_ptr)?
    };
    Ok(InfoExCreate {
        name,
        flat_name,
        sid,
        trust_direction,
        trust_type,
        trust_attributes,
    })
}

struct InfoExUpdate {
    name: Vec<u16>,
    flat_name: Vec<u16>,
    trust_direction: u32,
    trust_type: u32,
    trust_attributes: u32,
}

fn read_info_ex(addr: usize, expected_sid: &[u8]) -> Result<InfoExUpdate, NTSTATUS> {
    let raw = read::<TRUSTED_INFO_EX_SIZE>(addr)?;
    let name = read_required_name(addr)?;
    let flat_name = read_required_name(addr + 16)?;
    let sid_ptr = usize::from_le_bytes(raw[32..40].try_into().unwrap());
    if sid_ptr != 0 && read_sid(sid_ptr)? != expected_sid {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let trust_direction = u32::from_le_bytes(raw[40..44].try_into().unwrap());
    let trust_type = u32::from_le_bytes(raw[44..48].try_into().unwrap());
    let trust_attributes = u32::from_le_bytes(raw[48..52].try_into().unwrap());
    if trust_direction > TRUST_DIRECTION_BIDIRECTIONAL
        || !(TRUST_TYPE_DOWNLEVEL..=TRUST_TYPE_AAD).contains(&trust_type)
        || trust_attributes & !TRUST_ATTRIBUTES_VALID != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(InfoExUpdate {
        name,
        flat_name,
        trust_direction,
        trust_type,
        trust_attributes,
    })
}

fn read_auth_array(
    count: u32,
    ptr: usize,
    allow_null: bool,
) -> Result<Vec<AuthEntry>, NTSTATUS> {
    let count = count as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_AUTH_INFOS {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if ptr == 0 {
        return if allow_null {
            Ok(Vec::new())
        } else {
            Err(STATUS_INVALID_PARAMETER)
        };
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let entry_addr = ptr
            .checked_add(i * LSA_AUTH_INFO_SIZE)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        let raw = read::<LSA_AUTH_INFO_SIZE>(entry_addr)?;
        let last_update_time = i64::from_le_bytes(raw[0..8].try_into().unwrap());
        let auth_type = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let auth_info_length = u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize;
        let auth_info_ptr = usize::from_le_bytes(raw[16..24].try_into().unwrap());
        if auth_type > TRUST_AUTH_TYPE_VERSION
            || auth_info_length > MAX_AUTH_BLOB_BYTES
            || (auth_type == TRUST_AUTH_TYPE_NONE && auth_info_length != 0)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut auth_info = Vec::new();
        if auth_info_length > 0 {
            if auth_info_ptr == 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            auth_info
                .try_reserve_exact(auth_info_length)
                .map_err(|_| STATUS_NO_MEMORY)?;
            auth_info.resize(auth_info_length, 0);
            if !copy_in(auth_info_ptr, &mut auth_info) {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        entries.push(AuthEntry {
            last_update_time,
            auth_type,
            auth_info,
        });
    }
    Ok(entries)
}

fn read_auth_data(addr: usize) -> Result<AuthData, NTSTATUS> {
    let raw = read::<TRUSTED_AUTH_INFO_SIZE>(addr)?;
    let incoming_count = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let incoming_ptr = usize::from_le_bytes(raw[8..16].try_into().unwrap());
    let incoming_prev_ptr = usize::from_le_bytes(raw[16..24].try_into().unwrap());
    let outgoing_count = u32::from_le_bytes(raw[24..28].try_into().unwrap());
    let outgoing_ptr = usize::from_le_bytes(raw[32..40].try_into().unwrap());
    let outgoing_prev_ptr = usize::from_le_bytes(raw[40..48].try_into().unwrap());
    Ok(AuthData {
        incoming: read_auth_array(incoming_count, incoming_ptr, false)?,
        incoming_previous: read_auth_array(incoming_count, incoming_prev_ptr, true)?,
        outgoing: read_auth_array(outgoing_count, outgoing_ptr, false)?,
        outgoing_previous: read_auth_array(outgoing_count, outgoing_prev_ptr, true)?,
    })
}

fn utf16_space(units: &[u16]) -> usize {
    if units.is_empty() {
        0
    } else {
        (units.len() * 2 + 2).next_multiple_of(8)
    }
}

fn sid_space(sid: &[u8]) -> usize {
    sid.len().next_multiple_of(8)
}

fn auth_array_space(entries: &[AuthEntry]) -> usize {
    if entries.is_empty() {
        0
    } else {
        entries.len() * LSA_AUTH_INFO_SIZE
            + entries
                .iter()
                .map(|e| e.auth_info.len().next_multiple_of(8))
                .sum::<usize>()
    }
}

fn auth_data_space(auth: &AuthData) -> usize {
    auth_array_space(&auth.incoming)
        + auth_array_space(&auth.incoming_previous)
        + auth_array_space(&auth.outgoing)
        + auth_array_space(&auth.outgoing_previous)
}

fn put_utf16(block: &mut Block, field: usize, units: &[u16]) {
    if units.is_empty() {
        return;
    }
    let byte_len = (units.len() * 2) as u16;
    block.put(field, &byte_len.to_le_bytes());
    block.put(field + 2, &(byte_len + 2).to_le_bytes());
    block.pointer(field + 8, block.tail);
    for (i, unit) in units.iter().enumerate() {
        block.put(block.tail + i * 2, &unit.to_le_bytes());
    }
    block.tail += utf16_space(units);
}

fn put_sid_aligned(block: &mut Block, field: usize, sid: &[u8]) {
    if sid.is_empty() {
        return;
    }
    block.pointer(field, block.tail);
    block.put(block.tail, sid);
    block.tail += sid_space(sid);
}

fn put_auth_array(block: &mut Block, field: usize, entries: &[AuthEntry]) {
    if entries.is_empty() {
        return;
    }
    let base = block.tail;
    block.pointer(field, base);
    block.tail += entries.len() * LSA_AUTH_INFO_SIZE;
    for (i, entry) in entries.iter().enumerate() {
        let off = base + i * LSA_AUTH_INFO_SIZE;
        block.put(off, &entry.last_update_time.to_le_bytes());
        block.dword(off + 8, entry.auth_type);
        block.dword(off + 12, entry.auth_info.len() as u32);
        if !entry.auth_info.is_empty() {
            block.pointer(off + 16, block.tail);
            block.put(block.tail, &entry.auth_info);
            block.tail += entry.auth_info.len().next_multiple_of(8);
        }
    }
}

fn put_auth_data(block: &mut Block, offset: usize, auth: &AuthData) {
    block.dword(offset, auth.incoming.len() as u32);
    put_auth_array(block, offset + 8, &auth.incoming);
    put_auth_array(block, offset + 16, &auth.incoming_previous);
    block.dword(offset + 24, auth.outgoing.len() as u32);
    put_auth_array(block, offset + 32, &auth.outgoing);
    put_auth_array(block, offset + 40, &auth.outgoing_previous);
}

fn put_info_ex(block: &mut Block, offset: usize, record: &TrustedDomainRecord) {
    put_utf16(block, offset, &record.name);
    put_utf16(block, offset + 16, &record.flat_name);
    put_sid_aligned(block, offset + 32, &record.sid);
    block.dword(offset + 40, record.trust_direction);
    block.dword(offset + 44, record.trust_type);
    block.dword(offset + 48, record.trust_attributes);
}

fn has_name_collision(
    records: &[TrustedDomainRecord],
    ignore_id: Option<u64>,
    name: &[u16],
    flat_name: &[u16],
) -> bool {
    let want_name = fold_utf16(name);
    let want_flat = fold_utf16(flat_name);
    records.iter().any(|existing| {
        if ignore_id == Some(existing.id) {
            return false;
        }
        let ex_name = fold_utf16(&existing.name);
        let ex_flat = fold_utf16(&existing.flat_name);
        ex_name == want_name
            || ex_flat == want_name
            || ex_name == want_flat
            || ex_flat == want_flat
    })
}

fn matches_name(record: &TrustedDomainRecord, folded: &str) -> bool {
    fold_utf16(&record.name) == folded || fold_utf16(&record.flat_name) == folded
}

enum TrustTarget {
    Sid(*const u8),
    Name(*const u8),
}

fn find_id(target: TrustTarget) -> Result<u64, NTSTATUS> {
    match target {
        TrustTarget::Sid(ptr) => {
            let sid = read_sid(ptr as usize)?;
            let store = TRUSTED_DOMAINS.lock().unwrap();
            store
                .records
                .iter()
                .find(|r| r.sid == sid)
                .map(|r| r.id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
        }
        TrustTarget::Name(ptr) => {
            let name = read_required_name(ptr as usize)?;
            let folded = fold_utf16(&name);
            let store = TRUSTED_DOMAINS.lock().unwrap();
            store
                .records
                .iter()
                .find(|r| matches_name(r, &folded))
                .map(|r| r.id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
        }
    }
}

fn find_record(target: TrustTarget) -> Result<TrustedDomainRecord, NTSTATUS> {
    match target {
        TrustTarget::Sid(ptr) => {
            let sid = read_sid(ptr as usize)?;
            let store = TRUSTED_DOMAINS.lock().unwrap();
            store
                .records
                .iter()
                .find(|r| r.sid == sid)
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
        }
        TrustTarget::Name(ptr) => {
            let name = read_required_name(ptr as usize)?;
            let folded = fold_utf16(&name);
            let store = TRUSTED_DOMAINS.lock().unwrap();
            store
                .records
                .iter()
                .find(|r| matches_name(r, &folded))
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
        }
    }
}

fn serialize_record(
    record: &TrustedDomainRecord,
    information_class: u32,
) -> Result<Block, NTSTATUS> {
    match information_class {
        TRUSTED_DOMAIN_NAME_INFORMATION => {
            let mut b = Block::new(TRUSTED_NAME_INFO_SIZE, utf16_space(&record.name))?;
            put_utf16(&mut b, 0, &record.name);
            Ok(b)
        }
        TRUSTED_POSIX_OFFSET_INFORMATION => {
            let mut b = Block::new(TRUSTED_POSIX_INFO_SIZE, 0)?;
            b.dword(0, record.posix_offset);
            Ok(b)
        }
        TRUSTED_PASSWORD_INFORMATION => {
            let tail = utf16_space(&record.password) + utf16_space(&record.old_password);
            let mut b = Block::new(TRUSTED_PASSWORD_INFO_SIZE, tail)?;
            put_utf16(&mut b, 0, &record.password);
            put_utf16(&mut b, 16, &record.old_password);
            Ok(b)
        }
        TRUSTED_DOMAIN_INFORMATION_EX => {
            let tail = utf16_space(&record.name)
                + utf16_space(&record.flat_name)
                + sid_space(&record.sid);
            let mut b = Block::new(TRUSTED_INFO_EX_SIZE, tail)?;
            put_info_ex(&mut b, 0, record);
            Ok(b)
        }
        TRUSTED_DOMAIN_AUTH_INFORMATION => {
            let mut b = Block::new(TRUSTED_AUTH_INFO_SIZE, auth_data_space(&record.auth_info))?;
            put_auth_data(&mut b, 0, &record.auth_info);
            Ok(b)
        }
        TRUSTED_DOMAIN_FULL_INFORMATION => {
            let tail = utf16_space(&record.name)
                + utf16_space(&record.flat_name)
                + sid_space(&record.sid)
                + auth_data_space(&record.auth_info);
            let mut b = Block::new(TRUSTED_FULL_INFO_SIZE, tail)?;
            put_info_ex(&mut b, 0, record);
            b.dword(TRUSTED_INFO_EX_SIZE, record.posix_offset);
            put_auth_data(&mut b, 64, &record.auth_info);
            Ok(b)
        }
        TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES => {
            let mut b = Block::new(TRUSTED_ENCTYPES_INFO_SIZE, 0)?;
            b.dword(0, record.supported_encryption_types);
            Ok(b)
        }
        _ => Err(STATUS_INVALID_INFO_CLASS),
    }
}

fn required_set_access(information_class: u32) -> Result<u32, NTSTATUS> {
    match information_class {
        TRUSTED_POSIX_OFFSET_INFORMATION
        | TRUSTED_DOMAIN_INFORMATION_EX
        | TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES => Ok(TRUSTED_SET_POSIX),
        TRUSTED_PASSWORD_INFORMATION | TRUSTED_DOMAIN_AUTH_INFORMATION => Ok(TRUSTED_SET_AUTH),
        TRUSTED_DOMAIN_FULL_INFORMATION => Ok(TRUSTED_SET_POSIX | TRUSTED_SET_AUTH),
        TRUSTED_DOMAIN_NAME_INFORMATION
        | TRUSTED_CONTROLLERS_INFORMATION
        | TRUSTED_DOMAIN_INFORMATION_BASIC => Err(STATUS_INVALID_PARAMETER),
        _ => Err(STATUS_INVALID_INFO_CLASS),
    }
}

fn apply_set_info(id: u64, information_class: u32, addr: usize) -> Result<(), NTSTATUS> {
    match information_class {
        TRUSTED_POSIX_OFFSET_INFORMATION => {
            let offset = u32::from_le_bytes(read::<TRUSTED_POSIX_INFO_SIZE>(addr)?);
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.posix_offset = offset;
        }
        TRUSTED_PASSWORD_INFORMATION => {
            let _ = read::<TRUSTED_PASSWORD_INFO_SIZE>(addr)?;
            let password = read_optional_secret_string(addr)?;
            let old_password = read_optional_secret_string(addr + 16)?;
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.password.fill(0);
            rec.old_password.fill(0);
            rec.password = password;
            rec.old_password = old_password;
        }
        TRUSTED_DOMAIN_INFORMATION_EX => {
            let expected_sid = {
                let store = TRUSTED_DOMAINS.lock().unwrap();
                store
                    .records
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.sid.clone())
                    .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
            };
            let update = read_info_ex(addr, &expected_sid)?;
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            if has_name_collision(&store.records, Some(id), &update.name, &update.flat_name) {
                return Err(STATUS_OBJECT_NAME_COLLISION);
            }
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.name = update.name;
            rec.flat_name = update.flat_name;
            rec.trust_direction = update.trust_direction;
            rec.trust_type = update.trust_type;
            rec.trust_attributes = update.trust_attributes;
        }
        TRUSTED_DOMAIN_AUTH_INFORMATION => {
            let auth = read_auth_data(addr)?;
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.auth_info.wipe();
            rec.auth_info = auth;
        }
        TRUSTED_DOMAIN_FULL_INFORMATION => {
            let _ = read::<TRUSTED_FULL_INFO_SIZE>(addr)?;
            let expected_sid = {
                let store = TRUSTED_DOMAINS.lock().unwrap();
                store
                    .records
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.sid.clone())
                    .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
            };
            let update = read_info_ex(addr, &expected_sid)?;
            let posix_offset =
                u32::from_le_bytes(read::<TRUSTED_POSIX_INFO_SIZE>(addr + TRUSTED_INFO_EX_SIZE)?);
            let auth = read_auth_data(addr + 64)?;
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            if has_name_collision(&store.records, Some(id), &update.name, &update.flat_name) {
                return Err(STATUS_OBJECT_NAME_COLLISION);
            }
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.name = update.name;
            rec.flat_name = update.flat_name;
            rec.trust_direction = update.trust_direction;
            rec.trust_type = update.trust_type;
            rec.trust_attributes = update.trust_attributes;
            rec.posix_offset = posix_offset;
            rec.auth_info.wipe();
            rec.auth_info = auth;
        }
        TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES => {
            let enctypes = u32::from_le_bytes(read::<TRUSTED_ENCTYPES_INFO_SIZE>(addr)?);
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            let rec = store
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?;
            rec.supported_encryption_types = enctypes;
        }
        _ => return Err(STATUS_INVALID_INFO_CLASS),
    }
    Ok(())
}

unsafe fn open_target(
    policy_handle: HANDLE,
    target: TrustTarget,
    desired_access: u32,
    trusted_domain_handle: *mut HANDLE,
) -> NTSTATUS {
    if trusted_domain_handle.is_null() || !valid_outputs(&[(trusted_domain_handle as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    trusted_domain_handle.write_unaligned(null_mut());
    status((|| {
        check_policy(policy_handle, 0)?;
        let id = find_id(target)?;
        let max_allowed = if caller_is_admin() {
            TRUSTED_ALL_ACCESS
        } else {
            TRUSTED_STANDARD_USER_ACCESS
        };
        let granted = resolve_trusted_access(desired_access, max_allowed)?;
        trusted_domain_handle.write_unaligned(handles::insert(Arc::new(TrustedDomain {
            id,
            access: granted,
        })));
        Ok(())
    })())
}

unsafe fn query_target(
    handle: HANDLE,
    target: TrustTarget,
    information_class: u32,
    out: *mut *mut u8,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    status((|| {
        let required_policy = match information_class {
            TRUSTED_DOMAIN_NAME_INFORMATION
            | TRUSTED_POSIX_OFFSET_INFORMATION
            | TRUSTED_DOMAIN_INFORMATION_EX
            | TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES => POLICY_VIEW_LOCAL_INFORMATION,
            TRUSTED_PASSWORD_INFORMATION
            | TRUSTED_DOMAIN_AUTH_INFORMATION
            | TRUSTED_DOMAIN_FULL_INFORMATION => POLICY_GET_PRIVATE_INFORMATION,
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        check_policy(handle, required_policy)?;
        let record = find_record(target)?;
        let block = serialize_record(&record, information_class)?;
        block.publish(out);
        Ok(())
    })())
}

unsafe fn set_target(
    handle: HANDLE,
    target: TrustTarget,
    information_class: u32,
    data: *const u8,
) -> NTSTATUS {
    if data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(handle, POLICY_TRUST_ADMIN)?;
        let _ = required_set_access(information_class)?;
        let id = find_id(target)?;
        apply_set_info(id, information_class, data as usize)
    })())
}

pub(super) unsafe fn enumerate_trusted_domains(
    handle: HANDLE,
    cursor: *mut u32,
    out: *mut *mut u8,
    preferred: u32,
    count: *mut u32,
    ex: bool,
) -> NTSTATUS {
    if cursor.is_null()
        || out.is_null()
        || count.is_null()
        || !valid_outputs(&[(cursor as usize, 4), (out as usize, 8), (count as usize, 4)])
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(raw) = read::<4>(cursor as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let start = u32::from_le_bytes(raw) as usize;
    out.write_unaligned(null_mut());
    count.write_unaligned(0);
    if let Err(err) = check_policy(handle, POLICY_VIEW_LOCAL_INFORMATION) {
        return err;
    }
    let records: Vec<TrustedDomainRecord> = {
        let store = TRUSTED_DOMAINS.lock().unwrap();
        if ex {
            store.records.clone()
        } else {
            // [MS-LSAD] §3.1.4.7.8: LsaEnumerateTrustedDomains only enumerates TDOs with a SID.
            store
                .records
                .iter()
                .filter(|r| !r.sid.is_empty())
                .cloned()
                .collect()
        }
    };
    if start >= records.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    let entry_size = if ex {
        TRUSTED_INFO_EX_SIZE
    } else {
        LSA_TRUST_INFO_SIZE
    };
    let mut taken = 0usize;
    let mut tail = 0usize;
    for rec in &records[start..] {
        taken += 1;
        tail += if ex {
            utf16_space(&rec.name) + utf16_space(&rec.flat_name) + sid_space(&rec.sid)
        } else {
            utf16_space(&rec.flat_name) + sid_space(&rec.sid)
        };
        if taken * entry_size + tail >= preferred as usize {
            break;
        }
    }
    let mut block = match Block::new(taken * entry_size, tail) {
        Ok(block) => block,
        Err(err) => return err,
    };
    let end = start + taken;
    for (i, rec) in records[start..end].iter().enumerate() {
        let offset = i * entry_size;
        if ex {
            put_info_ex(&mut block, offset, rec);
        } else {
            put_utf16(&mut block, offset, &rec.flat_name);
            put_sid_aligned(&mut block, offset + 16, &rec.sid);
        }
    }
    block.publish(out);
    count.write_unaligned(taken as u32);
    cursor.write_unaligned(end as u32);
    if end < records.len() {
        STATUS_MORE_ENTRIES
    } else {
        STATUS_SUCCESS
    }
}

pub(super) unsafe fn open_trusted_domain_by_name(
    handle: HANDLE,
    name: *const u8,
    desired_access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    open_target(handle, TrustTarget::Name(name), desired_access, out)
}

pub(super) unsafe fn query_trusted_domain_by_sid(
    handle: HANDLE,
    sid: *const u8,
    class: u32,
    out: *mut *mut u8,
) -> NTSTATUS {
    query_target(handle, TrustTarget::Sid(sid), class, out)
}

pub(super) unsafe fn query_trusted_domain_by_name(
    handle: HANDLE,
    name: *const u8,
    class: u32,
    out: *mut *mut u8,
) -> NTSTATUS {
    query_target(handle, TrustTarget::Name(name), class, out)
}

pub(super) unsafe fn set_trusted_domain_by_sid(
    handle: HANDLE,
    sid: *const u8,
    class: u32,
    data: *const u8,
) -> NTSTATUS {
    set_target(handle, TrustTarget::Sid(sid), class, data)
}

pub(super) unsafe fn set_trusted_domain_by_name(
    handle: HANDLE,
    name: *const u8,
    class: u32,
    data: *const u8,
) -> NTSTATUS {
    set_target(handle, TrustTarget::Name(name), class, data)
}

pub(super) unsafe fn delete_trusted_domain(handle: HANDLE, sid: *const u8) -> NTSTATUS {
    if sid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(handle, POLICY_TRUST_ADMIN)?;
        let sid = read_sid(sid as usize)?;
        let mut store = TRUSTED_DOMAINS.lock().unwrap();
        let Some(pos) = store.records.iter().position(|r| r.sid == sid) else {
            return Err(STATUS_OBJECT_NAME_NOT_FOUND);
        };
        let mut removed = store.records.remove(pos);
        removed.wipe_secrets();
        Ok(())
    })())
}

pub(super) unsafe fn create_trusted_domain_ex(
    handle: HANDLE,
    domain: *const u8,
    auth: *const u8,
    desired_access: u32,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || !valid_outputs(&[(out as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    if domain.is_null() || auth.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(handle, POLICY_TRUST_ADMIN)?;
        let info = read_info_ex_create(domain as usize)?;
        let auth_info = read_auth_data(auth as usize)?;
        let granted = resolve_trusted_access(desired_access, TRUSTED_ALL_ACCESS)?;

        let mut store = TRUSTED_DOMAINS.lock().unwrap();
        if (!info.sid.is_empty() && store.records.iter().any(|r| r.sid == info.sid))
            || has_name_collision(&store.records, None, &info.name, &info.flat_name)
        {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        if store.records.len() >= MAX_TRUSTED_DOMAINS {
            return Err(STATUS_NO_MEMORY);
        }
        store.next_id += 1;
        let id = store.next_id;
        store.records.push(TrustedDomainRecord {
            id,
            name: info.name,
            flat_name: info.flat_name,
            sid: info.sid,
            trust_direction: info.trust_direction,
            trust_type: info.trust_type,
            trust_attributes: info.trust_attributes,
            posix_offset: 0,
            password: Vec::new(),
            old_password: Vec::new(),
            auth_info,
            supported_encryption_types: 0,
        });
        drop(store);

        out.write_unaligned(handles::insert(Arc::new(TrustedDomain {
            id,
            access: granted,
        })));
        Ok(())
    })())
}

/// Integrates guest `TrustedDomain` handles with `LsaDelete` (`[MS-LSAD]` §3.1.4.9.4).
pub(super) fn delete_handle(handle: HANDLE) -> Option<NTSTATUS> {
    let tdo = handles::get_as::<TrustedDomain>(handle)?;
    if tdo.access & DELETE == 0 {
        return Some(STATUS_ACCESS_DENIED);
    }
    {
        let mut store = TRUSTED_DOMAINS.lock().unwrap();
        let Some(pos) = store.records.iter().position(|r| r.id == tdo.id) else {
            return Some(STATUS_OBJECT_NAME_NOT_FOUND);
        };
        let mut removed = store.records.remove(pos);
        removed.wipe_secrets();
    }
    Some(if handles::close(handle) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    })
}

/// `[MS-LSAD]` §3.1.4.7.10 (`LsarCreateTrustedDomain`, Opnum 12).
///
/// Creates a guest-local Trusted Domain Object with downlevel outbound defaults
/// (`TRUST_DIRECTION_OUTBOUND`, `TRUST_TYPE_DOWNLEVEL`). Requires a valid `Policy`
/// handle holding `POLICY_TRUST_ADMIN`.
pub unsafe extern "win64" fn LsaCreateTrustedDomain(
    policy_handle: HANDLE,
    trusted_domain_information: *const u8,
    desired_access: u32,
    trusted_domain_handle: *mut HANDLE,
) -> NTSTATUS {
    if trusted_domain_handle.is_null() || !valid_outputs(&[(trusted_domain_handle as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    trusted_domain_handle.write_unaligned(null_mut());
    if trusted_domain_information.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        check_policy(policy_handle, POLICY_TRUST_ADMIN)?;
        let raw = read::<LSA_TRUST_INFO_SIZE>(trusted_domain_information as usize)?;
        let name = read_required_name(trusted_domain_information as usize)?;
        let sid_ptr = usize::from_le_bytes(raw[16..24].try_into().unwrap());
        let sid = read_sid(sid_ptr)?;
        let granted = resolve_trusted_access(desired_access, TRUSTED_ALL_ACCESS)?;

        let mut store = TRUSTED_DOMAINS.lock().unwrap();
        if store.records.iter().any(|r| r.sid == sid)
            || has_name_collision(&store.records, None, &name, &name)
        {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        if store.records.len() >= MAX_TRUSTED_DOMAINS {
            return Err(STATUS_NO_MEMORY);
        }
        store.next_id += 1;
        let id = store.next_id;
        store.records.push(TrustedDomainRecord {
            id,
            name: name.clone(),
            flat_name: name,
            sid,
            trust_direction: TRUST_DIRECTION_OUTBOUND,
            trust_type: TRUST_TYPE_DOWNLEVEL,
            trust_attributes: 0,
            posix_offset: 0,
            password: Vec::new(),
            old_password: Vec::new(),
            auth_info: AuthData::default(),
            supported_encryption_types: 0,
        });
        drop(store);

        trusted_domain_handle.write_unaligned(handles::insert(Arc::new(TrustedDomain {
            id,
            access: granted,
        })));
        Ok(())
    })())
}

/// `[MS-LSAD]` §3.1.4.7.1 (`LsarOpenTrustedDomain`, Opnum 25).
///
/// Opens a handle to an existing guest-local Trusted Domain Object identified by SID.
/// Requires a valid `Policy` handle; requested TDO access rights are checked strictly
/// against `caller_is_admin()` without any policy-handle ACL bypass.
pub unsafe extern "win64" fn LsaOpenTrustedDomain(
    policy_handle: HANDLE,
    trusted_domain_sid: *const u8,
    desired_access: u32,
    trusted_domain_handle: *mut HANDLE,
) -> NTSTATUS {
    open_target(
        policy_handle,
        TrustTarget::Sid(trusted_domain_sid),
        desired_access,
        trusted_domain_handle,
    )
}

/// `[MS-LSAD]` §3.1.4.7.2 (`LsarQueryInfoTrustedDomain`, Opnum 26).
///
/// Queries a `TRUSTED_INFORMATION_CLASS` from an open `TrustedDomain` handle, enforcing
/// per-class `TRUSTED_QUERY_*` access rights and returning a single `LsaFreeMemory`-owned
/// block. Obsolete and internal RPC-encrypted classes return `STATUS_INVALID_INFO_CLASS`.
pub unsafe extern "win64" fn LsaQueryInfoTrustedDomain(
    trusted_domain_handle: HANDLE,
    information_class: u32,
    buffer: *mut *mut u8,
) -> NTSTATUS {
    if buffer.is_null() || !valid_outputs(&[(buffer as usize, 8)]) {
        return STATUS_INVALID_PARAMETER;
    }
    buffer.write_unaligned(null_mut());
    status((|| {
        let tdo =
            handles::get_as::<TrustedDomain>(trusted_domain_handle).ok_or(STATUS_INVALID_HANDLE)?;
        let required = match information_class {
            TRUSTED_DOMAIN_NAME_INFORMATION | TRUSTED_DOMAIN_INFORMATION_EX => {
                TRUSTED_QUERY_DOMAIN_NAME
            }
            TRUSTED_POSIX_OFFSET_INFORMATION | TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES => {
                TRUSTED_QUERY_POSIX
            }
            TRUSTED_PASSWORD_INFORMATION | TRUSTED_DOMAIN_AUTH_INFORMATION => TRUSTED_QUERY_AUTH,
            TRUSTED_DOMAIN_FULL_INFORMATION => {
                TRUSTED_QUERY_DOMAIN_NAME | TRUSTED_QUERY_POSIX | TRUSTED_QUERY_AUTH
            }
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        if tdo.access & required != required {
            return Err(STATUS_ACCESS_DENIED);
        }
        let record = {
            let store = TRUSTED_DOMAINS.lock().unwrap();
            store
                .records
                .iter()
                .find(|r| r.id == tdo.id)
                .cloned()
                .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)?
        };
        let block = serialize_record(&record, information_class)?;
        block.publish(buffer);
        Ok(())
    })())
}

/// `[MS-LSAD]` §3.1.4.7.6 (`LsarSetInformationTrustedDomain`, Opnum 27).
///
/// Atomically updates writable `TRUSTED_INFORMATION_CLASS` fields on an open
/// `TrustedDomain` handle, enforcing per-class `TRUSTED_SET_*` access rights.
pub unsafe extern "win64" fn LsaSetInformationTrustedDomain(
    trusted_domain_handle: HANDLE,
    information_class: u32,
    buffer: *const u8,
) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    status((|| {
        let tdo =
            handles::get_as::<TrustedDomain>(trusted_domain_handle).ok_or(STATUS_INVALID_HANDLE)?;
        let required = required_set_access(information_class)?;
        if tdo.access & required != required {
            return Err(STATUS_ACCESS_DENIED);
        }
        apply_set_info(tdo.id, information_class, buffer as usize)
    })())
}

#[cfg(test)]
mod tests {
    use super::super::{
        LsaClose, LsaCreateTrustedDomainEx, LsaDelete, LsaDeleteTrustedDomain,
        LsaEnumerateTrustedDomains, LsaEnumerateTrustedDomainsEx, LsaFreeMemory, LsaOpenPolicy,
        LsaOpenTrustedDomainByName, LsaQueryTrustedDomainInfo, LsaQueryTrustedDomainInfoByName,
        LsaSetTrustedDomainInfoByName, LsaSetTrustedDomainInformation, POLICY_ALL_ACCESS,
        POLICY_EXECUTE,
    };
    use super::*;
    use std::ptr::null;

    struct StoreGuard {
        sids: Vec<Vec<u8>>,
        names: Vec<String>,
    }

    impl StoreGuard {
        fn new(sids: &[&[u8]], names: &[&str]) -> Self {
            Self {
                sids: sids.iter().map(|s| s.to_vec()).collect(),
                names: names.iter().map(|n| n.to_uppercase()).collect(),
            }
        }
    }

    impl Drop for StoreGuard {
        fn drop(&mut self) {
            let mut store = TRUSTED_DOMAINS.lock().unwrap();
            store.records.retain(|r| {
                (!r.sid.is_empty() && !self.sids.contains(&r.sid))
                    || (r.sid.is_empty()
                        && !self.names.contains(&fold_utf16(&r.name))
                        && !self.names.contains(&fold_utf16(&r.flat_name)))
            });
        }
    }

    fn make_domain_sid(id0: u32, id1: u32, id2: u32) -> Vec<u8> {
        crate::advapi32::build_sid(5, &[21, id0, id1, id2])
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

    unsafe fn open_admin_policy(access: u32) -> HANDLE {
        let _admin = crate::advapi32::test_admin_token();
        open_policy(access)
    }

    unsafe fn field<T: Copy>(ptr: *const u8, offset: usize) -> T {
        ptr.add(offset).cast::<T>().read_unaligned()
    }

    unsafe fn write_lsa_string(dst: *mut u8, text: &str) -> Vec<u8> {
        // Place UTF-16 bytes at offset 1 so callers exercise unaligned Buffer pointers.
        let mut backing = vec![0xEEu8];
        backing.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let len = (backing.len() - 1) as u16;
        dst.cast::<u16>().write_unaligned(len);
        dst.add(2).cast::<u16>().write_unaligned(len);
        dst.add(4).cast::<u32>().write_unaligned(0);
        dst.add(8)
            .cast::<*const u8>()
            .write_unaligned(backing.as_ptr().add(1));
        backing
    }

    unsafe fn read_lsa_string(src: *const u8) -> String {
        let len = field::<u16>(src, 0) as usize;
        let max = field::<u16>(src, 2) as usize;
        let buf = field::<*const u8>(src, 8);
        if len == 0 {
            assert!(buf.is_null());
            return String::new();
        }
        assert_eq!(max, len + 2);
        assert!(!buf.is_null());
        assert_eq!(field::<u16>(buf, len), 0);
        let units: Vec<u16> = (0..len / 2).map(|i| field::<u16>(buf, i * 2)).collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn netlogon_reads_live_outbound_names_into_owned_multisz() {
        use crate::misc::netapi32::{NetApiBufferFree, NetApiBufferSize, NetEnumerateTrustedDomains};
        unsafe {
            let policy = open_admin_policy(POLICY_TRUST_ADMIN);
            let mut domains = Vec::new();
            for (id, name) in [(41, "ALPHA"), (42, "BRAVO")] {
                let sid = make_domain_sid(923, 421, id);
                let mut info = [0u8; 24];
                let _backing = write_lsa_string(info.as_mut_ptr(), name);
                info[16..].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
                let mut handle = null_mut();
                assert_eq!(LsaCreateTrustedDomain(policy, info.as_ptr(), DELETE, &mut handle), 0);
                domains.push(handle);
            }
            let mut names = null_mut();
            assert_eq!(NetEnumerateTrustedDomains(null(), &mut names), 0);
            for handle in domains {
                assert_eq!(crate::advapi32::LsaDelete(handle), 0);
            }
            let expected: Vec<_> = "ALPHA\0BRAVO\0\0".encode_utf16().collect();
            let mut size = 0;
            assert_eq!(NetApiBufferSize(names.cast(), &mut size), 0);
            assert_eq!(size as usize, expected.len() * 2);
            for (index, unit) in expected.into_iter().enumerate() {
                assert_eq!(names.add(index).read_unaligned(), unit);
            }
            assert_eq!(NetApiBufferFree(names.cast()), 0);
            assert_eq!(NetEnumerateTrustedDomains(null(), &mut names), 0);
            assert_eq!(names.cast::<u32>().read_unaligned(), 0);
            assert_eq!(NetApiBufferFree(names.cast()), 0);
            assert_eq!(LsaClose(policy), 0);
        }
    }

    #[test]
    fn negative_validation_access_checks_and_wrong_handle_types() {
        unsafe {
            // Non-admin caller cannot open Policy with POLICY_TRUST_ADMIN.
            let mut denied_pol = 1usize as HANDLE;
            assert_eq!(
                LsaOpenPolicy(null(), [0u8; 48].as_ptr(), POLICY_TRUST_ADMIN, &mut denied_pol),
                STATUS_ACCESS_DENIED
            );
            assert!(denied_pol.is_null());

            let std_policy = open_policy(POLICY_EXECUTE);
            let admin_policy = open_admin_policy(POLICY_EXECUTE | POLICY_TRUST_ADMIN);

            let sid = make_domain_sid(9001, 10, 1);
            let mut raw_info = [0xAAu8; LSA_TRUST_INFO_SIZE + 2];
            let info = raw_info.as_mut_ptr().add(1);
            let _name_buf = write_lsa_string(info, "NEG-TRUST.LOCAL");
            info.add(16).cast::<*const u8>().write_unaligned(sid.as_ptr());

            let mut out_storage = [0x5Au8; 10];
            let out_handle = out_storage.as_mut_ptr().add(1).cast::<HANDLE>();

            // Null / invalid outputs and inputs.
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, TRUSTED_ALL_ACCESS, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            out_handle.write_unaligned(0x1234usize as HANDLE);
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, null(), TRUSTED_ALL_ACCESS, out_handle),
                STATUS_INVALID_PARAMETER
            );
            assert!(out_handle.read_unaligned().is_null());
            assert_eq!((out_storage[0], out_storage[9]), (0x5A, 0x5A));

            // Standard user policy handle lacks POLICY_TRUST_ADMIN.
            out_handle.write_unaligned(0x1234usize as HANDLE);
            assert_eq!(
                LsaCreateTrustedDomain(std_policy, info, TRUSTED_ALL_ACCESS, out_handle),
                STATUS_ACCESS_DENIED
            );
            assert!(out_handle.read_unaligned().is_null());

            // Invalid policy handle.
            assert_eq!(
                LsaCreateTrustedDomain(null_mut(), info, TRUSTED_ALL_ACCESS, out_handle),
                STATUS_INVALID_HANDLE
            );

            // Empty name, odd length, interior NUL, and malformed SID are rejected.
            let mut bad_info = [0u8; LSA_TRUST_INFO_SIZE];
            bad_info[16..24].copy_from_slice(&(sid.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, bad_info.as_ptr(), TRUSTED_ALL_ACCESS, out_handle),
                STATUS_INVALID_PARAMETER
            );
            let _nul_name = write_lsa_string(bad_info.as_mut_ptr(), "BAD\0NAME");
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, bad_info.as_ptr(), TRUSTED_ALL_ACCESS, out_handle),
                STATUS_INVALID_PARAMETER
            );
            let _good_name = write_lsa_string(bad_info.as_mut_ptr(), "BAD-SID");
            let bad_sid = [2u8, 1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0];
            bad_info[16..24].copy_from_slice(&(bad_sid.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, bad_info.as_ptr(), TRUSTED_ALL_ACCESS, out_handle),
                STATUS_INVALID_SID
            );

            // Unknown access bits / ACCESS_SYSTEM_SECURITY rejected without creating a record.
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, ACCESS_SYSTEM_SECURITY, out_handle),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, 0x0000_0080, out_handle),
                STATUS_ACCESS_DENIED
            );

            // LsaOpenTrustedDomain negative cases.
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid.as_ptr(), TRUSTED_READ, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaOpenTrustedDomain(null_mut(), sid.as_ptr(), TRUSTED_READ, out_handle),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, null(), TRUSTED_READ, out_handle),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, bad_sid.as_ptr(), TRUSTED_READ, out_handle),
                STATUS_INVALID_SID
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid.as_ptr(), TRUSTED_READ, out_handle),
                STATUS_OBJECT_NAME_NOT_FOUND
            );

            // Passing a Policy handle to Query/Set TrustedDomain fails with STATUS_INVALID_HANDLE.
            let mut buf_out = 0x5678usize as *mut u8;
            assert_eq!(
                LsaQueryInfoTrustedDomain(std_policy, TRUSTED_DOMAIN_NAME_INFORMATION, &mut buf_out),
                STATUS_INVALID_HANDLE
            );
            assert!(buf_out.is_null());
            assert_eq!(
                LsaQueryInfoTrustedDomain(std_policy, TRUSTED_DOMAIN_NAME_INFORMATION, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let posix = 42u32.to_le_bytes();
            assert_eq!(
                LsaSetInformationTrustedDomain(std_policy, TRUSTED_POSIX_OFFSET_INFORMATION, posix.as_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaSetInformationTrustedDomain(std_policy, TRUSTED_POSIX_OFFSET_INFORMATION, null()),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!(LsaClose(std_policy), STATUS_SUCCESS);
            assert_eq!(LsaClose(admin_policy), STATUS_SUCCESS);
            assert_eq!((raw_info[0], raw_info[LSA_TRUST_INFO_SIZE + 1]), (0xAA, 0xAA));
        }
    }

    #[test]
    fn full_trusted_domain_lifecycle_classes_access_and_atomicity() {
        unsafe {
            let sid1 = make_domain_sid(9002, 20, 1);
            let sid2 = make_domain_sid(9002, 20, 2);
            let _guard = StoreGuard::new(&[&sid1, &sid2], &[]);

            let std_policy = open_policy(POLICY_EXECUTE);
            let admin_policy = open_admin_policy(POLICY_EXECUTE | POLICY_TRUST_ADMIN);

            // Create trust #1 via unaligned LSA_TRUST_INFORMATION and unaligned output handle.
            let mut raw_info = [0xCCu8; LSA_TRUST_INFO_SIZE + 2];
            let info = raw_info.as_mut_ptr().add(1);
            let _n1 = write_lsa_string(info, "CONTOSO-域");
            info.add(16).cast::<*const u8>().write_unaligned(sid1.as_ptr());

            let mut hslot = [0x33u8; 10];
            let hout = hslot.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, TRUSTED_ALL_ACCESS, hout),
                STATUS_SUCCESS
            );
            let tdo_admin = hout.read_unaligned();
            assert!(!tdo_admin.is_null());
            assert_eq!((hslot[0], hslot[9]), (0x33, 0x33));

            // Duplicate SID and case-insensitive duplicate name collide.
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, TRUSTED_ALL_ACCESS, hout),
                STATUS_OBJECT_NAME_COLLISION
            );
            let mut dup_name = [0u8; LSA_TRUST_INFO_SIZE];
            let _ndup = write_lsa_string(dup_name.as_mut_ptr(), "contoso-域");
            dup_name[16..24].copy_from_slice(&(sid2.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, dup_name.as_ptr(), TRUSTED_ALL_ACCESS, hout),
                STATUS_OBJECT_NAME_COLLISION
            );

            // Create trust #2 for cross-record rename collision checks.
            let _n2 = write_lsa_string(dup_name.as_mut_ptr(), "FABRIKAM");
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, dup_name.as_ptr(), TRUSTED_READ, hout),
                STATUS_SUCCESS
            );
            let tdo_other = hout.read_unaligned();

            // Query initial defaults on trust #1 (Classes 1, 3, 4, 6, 7, 8, 13).
            let mut out = null_mut();
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_DOMAIN_NAME_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "CONTOSO-域");
            assert_eq!(LsaFreeMemory(out.add(8)), STATUS_INVALID_PARAMETER);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(out), STATUS_INVALID_PARAMETER);

            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_DOMAIN_INFORMATION_EX, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "CONTOSO-域");
            assert_eq!(read_lsa_string(out.add(16)), "CONTOSO-域");
            let ret_sid = field::<*const u8>(out, 32);
            assert_eq!(std::slice::from_raw_parts(ret_sid, sid1.len()), sid1.as_slice());
            assert_eq!(field::<u32>(out, 40), TRUST_DIRECTION_OUTBOUND);
            assert_eq!(field::<u32>(out, 44), TRUST_TYPE_DOWNLEVEL);
            assert_eq!(field::<u32>(out, 48), 0);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Unsupported / obsolete / internal classes fail with STATUS_INVALID_INFO_CLASS.
            for bad_class in [0u32, 2, 5, 9, 10, 11, 12, 14, 15, 99] {
                assert_eq!(
                    LsaQueryInfoTrustedDomain(tdo_admin, bad_class, &mut out),
                    STATUS_INVALID_INFO_CLASS
                );
                assert!(out.is_null());
            }

            // Set & query PosixOffset (Class 3) with unaligned buffer.
            let mut posix_buf = [0x77u8; 6];
            posix_buf[1..5].copy_from_slice(&0x0010_0000u32.to_le_bytes());
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    posix_buf.as_ptr().add(1)
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_POSIX_OFFSET_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(out, 0), 0x0010_0000);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Set & query SupportedEncryptionTypes (Class 13).
            let enc = 0x1Cu32.to_le_bytes(); // RC4 | AES128 | AES256
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    enc.as_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(
                    tdo_admin,
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    &mut out
                ),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(out, 0), 0x1C);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Set & query PasswordInformation (Class 4).
            let mut pw_info = [0u8; TRUSTED_PASSWORD_INFO_SIZE];
            let _pw_cur = write_lsa_string(pw_info.as_mut_ptr(), "SyntheticTrustSecret!1");
            let _pw_old = write_lsa_string(pw_info.as_mut_ptr().add(16), "PrevSecret!0");
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_PASSWORD_INFORMATION,
                    pw_info.as_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_PASSWORD_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "SyntheticTrustSecret!1");
            assert_eq!(read_lsa_string(out.add(16)), "PrevSecret!0");
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Set InformationEx (Class 6): reject mismatched SID and collision with FABRIKAM.
            let mut ex = [0u8; TRUSTED_INFO_EX_SIZE];
            let _ex_name = write_lsa_string(ex.as_mut_ptr(), "contoso.example");
            let _ex_flat = write_lsa_string(ex.as_mut_ptr().add(16), "CONTOSO");
            ex[32..40].copy_from_slice(&(sid2.as_ptr() as usize).to_le_bytes());
            ex[40..44].copy_from_slice(&TRUST_DIRECTION_BIDIRECTIONAL.to_le_bytes());
            ex[44..48].copy_from_slice(&2u32.to_le_bytes()); // TRUST_TYPE_UPLEVEL
            ex[48..52].copy_from_slice(&0x0000_0008u32.to_le_bytes()); // FOREST_TRANSITIVE
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, TRUSTED_DOMAIN_INFORMATION_EX, ex.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            ex[32..40].copy_from_slice(&(sid1.as_ptr() as usize).to_le_bytes());
            let _ex_collide = write_lsa_string(ex.as_mut_ptr().add(16), "fabrikam");
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, TRUSTED_DOMAIN_INFORMATION_EX, ex.as_ptr()),
                STATUS_OBJECT_NAME_COLLISION
            );
            let _ex_flat2 = write_lsa_string(ex.as_mut_ptr().add(16), "CONTOSO");
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, TRUSTED_DOMAIN_INFORMATION_EX, ex.as_ptr()),
                STATUS_SUCCESS
            );

            // Set AuthInformation (Class 7) and FullInformation (Class 8) with atomicity check.
            let in_payload = b"in-blob-1234";
            let out_payload = b"out-blob-5678";
            let mut in_entry = [0u8; LSA_AUTH_INFO_SIZE];
            in_entry[0..8].copy_from_slice(&133_000_000i64.to_le_bytes());
            in_entry[8..12].copy_from_slice(&2u32.to_le_bytes()); // CLEAR
            in_entry[12..16].copy_from_slice(&(in_payload.len() as u32).to_le_bytes());
            in_entry[16..24].copy_from_slice(&(in_payload.as_ptr() as usize).to_le_bytes());

            let mut out_entry = [0u8; LSA_AUTH_INFO_SIZE];
            out_entry[0..8].copy_from_slice(&133_000_001i64.to_le_bytes());
            out_entry[8..12].copy_from_slice(&3u32.to_le_bytes()); // VERSION
            out_entry[12..16].copy_from_slice(&(out_payload.len() as u32).to_le_bytes());
            out_entry[16..24].copy_from_slice(&(out_payload.as_ptr() as usize).to_le_bytes());

            let mut auth = [0u8; TRUSTED_AUTH_INFO_SIZE];
            auth[0..4].copy_from_slice(&1u32.to_le_bytes());
            auth[8..16].copy_from_slice(&(in_entry.as_ptr() as usize).to_le_bytes());
            // IncomingPrevious left NULL intentionally.
            auth[24..28].copy_from_slice(&1u32.to_le_bytes());
            auth[32..40].copy_from_slice(&(out_entry.as_ptr() as usize).to_le_bytes());
            auth[40..48].copy_from_slice(&(out_entry.as_ptr() as usize).to_le_bytes());

            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_DOMAIN_AUTH_INFORMATION,
                    auth.as_ptr()
                ),
                STATUS_SUCCESS
            );

            // FullInformation atomic failure: invalid AuthType=99 must NOT mutate PosixOffset!
            let mut full = [0u8; TRUSTED_FULL_INFO_SIZE];
            full[0..TRUSTED_INFO_EX_SIZE].copy_from_slice(&ex);
            full[56..60].copy_from_slice(&0x0020_0000u32.to_le_bytes());
            let mut bad_entry = in_entry;
            bad_entry[8..12].copy_from_slice(&99u32.to_le_bytes());
            let mut bad_auth = auth;
            bad_auth[8..16].copy_from_slice(&(bad_entry.as_ptr() as usize).to_le_bytes());
            full[64..112].copy_from_slice(&bad_auth);
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_DOMAIN_FULL_INFORMATION,
                    full.as_ptr()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_POSIX_OFFSET_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(out, 0), 0x0010_0000);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Valid FullInformation updates all sections atomically and reads back cleanly.
            full[64..112].copy_from_slice(&auth);
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_DOMAIN_FULL_INFORMATION,
                    full.as_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_DOMAIN_FULL_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "contoso.example");
            assert_eq!(read_lsa_string(out.add(16)), "CONTOSO");
            assert_eq!(field::<u32>(out, 40), TRUST_DIRECTION_BIDIRECTIONAL);
            assert_eq!(field::<u32>(out, 44), 2);
            assert_eq!(field::<u32>(out, 48), 0x0000_0008);
            assert_eq!(field::<u32>(out, 56), 0x0020_0000);
            assert_eq!(field::<u32>(out, 64), 1);
            let q_in = field::<*const u8>(out, 72);
            assert!(!q_in.is_null());
            assert!(field::<*const u8>(out, 80).is_null());
            assert_eq!(field::<i64>(q_in, 0), 133_000_000);
            assert_eq!(field::<u32>(q_in, 8), 2);
            assert_eq!(field::<u32>(q_in, 12), in_payload.len() as u32);
            let q_in_ptr = field::<*const u8>(q_in, 16);
            assert_eq!(
                std::slice::from_raw_parts(q_in_ptr, in_payload.len()),
                in_payload
            );
            assert_eq!(field::<u32>(out, 88), 1);
            let q_out_prev = field::<*const u8>(out, 104);
            assert!(!q_out_prev.is_null());
            assert_eq!(field::<u32>(q_out_prev, 12), out_payload.len() as u32);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Disallowed SetInformation classes return STATUS_INVALID_PARAMETER / STATUS_INVALID_INFO_CLASS.
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, TRUSTED_DOMAIN_NAME_INFORMATION, ex.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, TRUSTED_CONTROLLERS_INFORMATION, ex.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaSetInformationTrustedDomain(tdo_admin, 9, ex.as_ptr()),
                STATUS_INVALID_INFO_CLASS
            );

            // LsaOpenTrustedDomain as standard user (no admin token): denied write/auth, granted read/execute.
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid1.as_ptr(), TRUSTED_SET_POSIX, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid1.as_ptr(), TRUSTED_QUERY_AUTH, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid1.as_ptr(), GENERIC_WRITE, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaOpenTrustedDomain(std_policy, sid1.as_ptr(), MAXIMUM_ALLOWED, hout),
                STATUS_SUCCESS
            );
            let tdo_std = hout.read_unaligned();
            assert!(!tdo_std.is_null());

            // Standard user handle outlives its Policy handle and enforces per-class ACLs.
            assert_eq!(LsaClose(std_policy), STATUS_SUCCESS);
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_std, TRUSTED_DOMAIN_NAME_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "contoso.example");
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_std, TRUSTED_POSIX_OFFSET_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(out, 0), 0x0020_0000);
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_std, TRUSTED_PASSWORD_INFORMATION, &mut out),
                STATUS_ACCESS_DENIED
            );
            assert!(out.is_null());
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_std, TRUSTED_DOMAIN_AUTH_INFORMATION, &mut out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_std, TRUSTED_DOMAIN_FULL_INFORMATION, &mut out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_std,
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    posix_buf.as_ptr().add(1)
                ),
                STATUS_ACCESS_DENIED
            );

            // Narrow handle (TRUSTED_READ only) rejects TRUSTED_QUERY_POSIX.
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_other, TRUSTED_POSIX_OFFSET_INFORMATION, &mut out),
                STATUS_ACCESS_DENIED
            );

            // Non-admin caller cannot bypass TDO ACL even by passing an admin Policy handle.
            assert_eq!(
                LsaOpenTrustedDomain(admin_policy, sid1.as_ptr(), TRUSTED_SET_POSIX, hout),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaOpenTrustedDomain(admin_policy, sid1.as_ptr(), DELETE, hout),
                STATUS_ACCESS_DENIED
            );

            // Elevated token can open TRUSTED_ALL_ACCESS via LsaOpenTrustedDomain on a non-admin Policy handle.
            let std_policy2 = open_policy(POLICY_EXECUTE);
            {
                let _admin_tok = crate::advapi32::test_admin_token();
                assert_eq!(
                    LsaOpenTrustedDomain(std_policy2, sid1.as_ptr(), GENERIC_ALL, hout),
                    STATUS_SUCCESS
                );
            }
            let tdo_elev = hout.read_unaligned();
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_elev, TRUSTED_PASSWORD_INFORMATION, &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(out), "SyntheticTrustSecret!1");
            assert_eq!(LsaFreeMemory(out), STATUS_SUCCESS);

            // Cleanly close all handles and verify use-after-close returns STATUS_INVALID_HANDLE.
            for h in [tdo_admin, tdo_other, tdo_std, tdo_elev, admin_policy, std_policy2] {
                assert_eq!(LsaClose(h), STATUS_SUCCESS);
            }
            assert_eq!(LsaClose(tdo_admin), STATUS_INVALID_HANDLE);
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo_admin, TRUSTED_DOMAIN_NAME_INFORMATION, &mut out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaSetInformationTrustedDomain(
                    tdo_admin,
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    posix_buf.as_ptr().add(1)
                ),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn cross_api_trusted_domain_round_trips_enumeration_and_deletion() {
        unsafe {
            let sid1 = make_domain_sid(9003, 30, 1);
            let sid2 = make_domain_sid(9003, 30, 2);
            let _guard = StoreGuard::new(&[&sid1, &sid2], &["MIT.REALM.LOCAL", "MITREALM"]);

            let std_policy = open_policy(POLICY_EXECUTE);
            let admin_policy = open_admin_policy(POLICY_ALL_ACCESS);

            // Create trust #1 via LsaCreateTrustedDomain.
            let mut raw_info = [0xAAu8; LSA_TRUST_INFO_SIZE + 2];
            let info = raw_info.as_mut_ptr().add(1);
            let _n1 = write_lsa_string(info, "CROSS-ALPHA.LOCAL");
            info.add(16).cast::<*const u8>().write_unaligned(sid1.as_ptr());

            let mut tdo1 = null_mut();
            assert_eq!(
                LsaCreateTrustedDomain(admin_policy, info, TRUSTED_ALL_ACCESS, &mut tdo1),
                STATUS_SUCCESS
            );
            assert!(!tdo1.is_null());

            // Create trust #2 via LsaCreateTrustedDomainEx (uplevel with SID + auth data).
            let mut ex2 = [0u8; TRUSTED_INFO_EX_SIZE];
            let _n2 = write_lsa_string(ex2.as_mut_ptr(), "cross-beta.example");
            let _f2 = write_lsa_string(ex2.as_mut_ptr().add(16), "CROSSBETA");
            ex2[32..40].copy_from_slice(&(sid2.as_ptr() as usize).to_le_bytes());
            ex2[40..44].copy_from_slice(&TRUST_DIRECTION_BIDIRECTIONAL.to_le_bytes());
            ex2[44..48].copy_from_slice(&2u32.to_le_bytes()); // TRUST_TYPE_UPLEVEL
            ex2[48..52].copy_from_slice(&0x0000_0008u32.to_le_bytes());

            let in_blob = b"beta-in-secret";
            let mut in_auth = [0u8; LSA_AUTH_INFO_SIZE];
            in_auth[0..8].copy_from_slice(&133_100_000i64.to_le_bytes());
            in_auth[8..12].copy_from_slice(&2u32.to_le_bytes()); // CLEAR
            in_auth[12..16].copy_from_slice(&(in_blob.len() as u32).to_le_bytes());
            in_auth[16..24].copy_from_slice(&(in_blob.as_ptr() as usize).to_le_bytes());
            let mut auth2 = [0u8; TRUSTED_AUTH_INFO_SIZE];
            auth2[0..4].copy_from_slice(&1u32.to_le_bytes());
            auth2[8..16].copy_from_slice(&(in_auth.as_ptr() as usize).to_le_bytes());

            // Standard policy handle cannot call LsaCreateTrustedDomainEx.
            let mut tdo2 = 1usize as HANDLE;
            assert_eq!(
                LsaCreateTrustedDomainEx(
                    std_policy,
                    ex2.as_ptr(),
                    auth2.as_ptr(),
                    TRUSTED_ALL_ACCESS,
                    &mut tdo2
                ),
                STATUS_ACCESS_DENIED
            );
            assert!(tdo2.is_null());

            // Non-MIT trust with NULL SID rejected by LsaCreateTrustedDomainEx.
            let mut bad_ex = ex2;
            bad_ex[32..40].copy_from_slice(&0usize.to_le_bytes());
            assert_eq!(
                LsaCreateTrustedDomainEx(
                    admin_policy,
                    bad_ex.as_ptr(),
                    auth2.as_ptr(),
                    TRUSTED_ALL_ACCESS,
                    &mut tdo2
                ),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!(
                LsaCreateTrustedDomainEx(
                    admin_policy,
                    ex2.as_ptr(),
                    auth2.as_ptr(),
                    TRUSTED_ALL_ACCESS,
                    &mut tdo2
                ),
                STATUS_SUCCESS
            );
            assert!(!tdo2.is_null());

            // Duplicate creation via LsaCreateTrustedDomainEx collides.
            let mut dup = 1usize as HANDLE;
            assert_eq!(
                LsaCreateTrustedDomainEx(
                    admin_policy,
                    ex2.as_ptr(),
                    auth2.as_ptr(),
                    TRUSTED_READ,
                    &mut dup
                ),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(dup.is_null());

            // Create trust #3 via LsaCreateTrustedDomainEx as TRUST_TYPE_MIT with NULL SID.
            let mut ex_mit = [0u8; TRUSTED_INFO_EX_SIZE];
            let _n3 = write_lsa_string(ex_mit.as_mut_ptr(), "MIT.REALM.LOCAL");
            let _f3 = write_lsa_string(ex_mit.as_mut_ptr().add(16), "MITREALM");
            ex_mit[40..44].copy_from_slice(&TRUST_DIRECTION_OUTBOUND.to_le_bytes());
            ex_mit[44..48].copy_from_slice(&TRUST_TYPE_MIT.to_le_bytes());
            let empty_auth = [0u8; TRUSTED_AUTH_INFO_SIZE];
            let mut tdo_mit = null_mut();
            assert_eq!(
                LsaCreateTrustedDomainEx(
                    admin_policy,
                    ex_mit.as_ptr(),
                    empty_auth.as_ptr(),
                    TRUSTED_ALL_ACCESS,
                    &mut tdo_mit
                ),
                STATUS_SUCCESS
            );
            assert!(!tdo_mit.is_null());

            // Enumerate with LsaEnumerateTrustedDomains (only SID-backed trusts: #1 and #2) using small preferred length.
            let mut enum_raw = [0x66u8; 18];
            let cursor = enum_raw.as_mut_ptr().add(1).cast::<u32>();
            let list_out = enum_raw.as_mut_ptr().add(5).cast::<*mut u8>();
            let count_out = enum_raw.as_mut_ptr().add(13).cast::<u32>();
            cursor.write_unaligned(0);

            let mut seen_downlevel = Vec::new();
            loop {
                let st = LsaEnumerateTrustedDomains(std_policy, cursor, list_out, 1, count_out);
                if st == STATUS_NO_MORE_ENTRIES {
                    assert!(list_out.read_unaligned().is_null());
                    assert_eq!(count_out.read_unaligned(), 0);
                    break;
                }
                assert!(st == STATUS_MORE_ENTRIES || st == STATUS_SUCCESS);
                let n = count_out.read_unaligned() as usize;
                assert_eq!(n, 1);
                let buf = list_out.read_unaligned();
                seen_downlevel.push(read_lsa_string(buf));
                let entry_sid = field::<*const u8>(buf, 16);
                assert!(!entry_sid.is_null());
                assert_eq!(LsaFreeMemory(buf), STATUS_SUCCESS);
                if st == STATUS_SUCCESS {
                    assert_eq!(
                        LsaEnumerateTrustedDomains(std_policy, cursor, list_out, 1, count_out),
                        STATUS_NO_MORE_ENTRIES
                    );
                    break;
                }
            }
            assert_eq!(seen_downlevel, vec!["CROSS-ALPHA.LOCAL", "CROSSBETA"]);
            assert_eq!((enum_raw[0], enum_raw[17]), (0x66, 0x66));

            // Enumerate with LsaEnumerateTrustedDomainsEx (all 3 trusts including MIT with NULL SID).
            cursor.write_unaligned(0);
            assert_eq!(
                LsaEnumerateTrustedDomainsEx(std_policy, cursor, list_out, u32::MAX, count_out),
                STATUS_SUCCESS
            );
            assert_eq!(count_out.read_unaligned(), 3);
            let ex_buf = list_out.read_unaligned();
            assert_eq!(read_lsa_string(ex_buf), "CROSS-ALPHA.LOCAL");
            assert_eq!(read_lsa_string(ex_buf.add(TRUSTED_INFO_EX_SIZE)), "cross-beta.example");
            assert_eq!(
                read_lsa_string(ex_buf.add(TRUSTED_INFO_EX_SIZE + 16)),
                "CROSSBETA"
            );
            assert_eq!(
                read_lsa_string(ex_buf.add(2 * TRUSTED_INFO_EX_SIZE)),
                "MIT.REALM.LOCAL"
            );
            assert!(field::<*const u8>(ex_buf.add(2 * TRUSTED_INFO_EX_SIZE), 32).is_null());
            assert_eq!(LsaFreeMemory(ex_buf), STATUS_SUCCESS);
            assert_eq!(
                LsaEnumerateTrustedDomainsEx(std_policy, cursor, list_out, u32::MAX, count_out),
                STATUS_NO_MORE_ENTRIES
            );

            // Cross-API set by SID and by Name, observed through query by Name, query by SID, and open-by-name handle.
            let mut beta_flat_raw = [0x44u8; 18];
            let beta_flat = beta_flat_raw.as_mut_ptr().add(1);
            let _bf = write_lsa_string(beta_flat, "crossbeta");

            let posix_val = 0x0040_0000u32.to_le_bytes();
            assert_eq!(
                LsaSetTrustedDomainInformation(
                    std_policy,
                    sid2.as_ptr(),
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    posix_val.as_ptr()
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaSetTrustedDomainInformation(
                    admin_policy,
                    sid2.as_ptr(),
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    posix_val.as_ptr()
                ),
                STATUS_SUCCESS
            );

            let enc_val = 0x18u32.to_le_bytes();
            assert_eq!(
                LsaSetTrustedDomainInfoByName(
                    std_policy,
                    beta_flat,
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    enc_val.as_ptr()
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaSetTrustedDomainInfoByName(
                    admin_policy,
                    beta_flat,
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    enc_val.as_ptr()
                ),
                STATUS_SUCCESS
            );

            // Observe updates via LsaQueryTrustedDomainInfo (by SID) and LsaQueryTrustedDomainInfoByName (by FlatName).
            let mut qbuf = null_mut();
            assert_eq!(
                LsaQueryTrustedDomainInfoByName(
                    std_policy,
                    beta_flat,
                    TRUSTED_POSIX_OFFSET_INFORMATION,
                    &mut qbuf
                ),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(qbuf, 0), 0x0040_0000);
            assert_eq!(LsaFreeMemory(qbuf), STATUS_SUCCESS);

            assert_eq!(
                LsaQueryTrustedDomainInfo(
                    std_policy,
                    sid2.as_ptr(),
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    &mut qbuf
                ),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(qbuf, 0), 0x18);
            assert_eq!(LsaFreeMemory(qbuf), STATUS_SUCCESS);

            // Secret/auth classes require POLICY_GET_PRIVATE_INFORMATION on LsaQueryTrustedDomainInfo{,ByName}.
            assert_eq!(
                LsaQueryTrustedDomainInfo(
                    std_policy,
                    sid2.as_ptr(),
                    TRUSTED_DOMAIN_AUTH_INFORMATION,
                    &mut qbuf
                ),
                STATUS_ACCESS_DENIED
            );
            assert!(qbuf.is_null());
            assert_eq!(
                LsaQueryTrustedDomainInfoByName(
                    admin_policy,
                    beta_flat,
                    TRUSTED_DOMAIN_AUTH_INFORMATION,
                    &mut qbuf
                ),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(qbuf, 0), 1);
            let q_in = field::<*const u8>(qbuf, 8);
            assert_eq!(field::<u32>(q_in, 12), in_blob.len() as u32);
            assert_eq!(
                std::slice::from_raw_parts(field::<*const u8>(q_in, 16), in_blob.len()),
                in_blob
            );
            assert_eq!(LsaFreeMemory(qbuf), STATUS_SUCCESS);

            // LsaOpenTrustedDomainByName enforces caller_is_admin() without policy-handle bypass.
            let mut h_by_name = null_mut();
            assert_eq!(
                LsaOpenTrustedDomainByName(admin_policy, beta_flat, TRUSTED_SET_POSIX, &mut h_by_name),
                STATUS_ACCESS_DENIED
            );
            assert!(h_by_name.is_null());
            assert_eq!(
                LsaOpenTrustedDomainByName(std_policy, beta_flat, MAXIMUM_ALLOWED, &mut h_by_name),
                STATUS_SUCCESS
            );
            assert!(!h_by_name.is_null());
            assert_eq!(
                LsaQueryInfoTrustedDomain(
                    h_by_name,
                    TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES,
                    &mut qbuf
                ),
                STATUS_SUCCESS
            );
            assert_eq!(field::<u32>(qbuf, 0), 0x18);
            assert_eq!(LsaFreeMemory(qbuf), STATUS_SUCCESS);

            // LsaDelete on handle without DELETE right returns STATUS_ACCESS_DENIED and leaves handle/record intact.
            assert_eq!(LsaDelete(h_by_name), STATUS_ACCESS_DENIED);
            assert_eq!(
                LsaQueryInfoTrustedDomain(h_by_name, TRUSTED_DOMAIN_NAME_INFORMATION, &mut qbuf),
                STATUS_SUCCESS
            );
            assert_eq!(read_lsa_string(qbuf), "cross-beta.example");
            assert_eq!(LsaFreeMemory(qbuf), STATUS_SUCCESS);

            // Elevated LsaOpenTrustedDomainByName grants DELETE and LsaDelete deletes + closes handle.
            let mut h_del = null_mut();
            {
                let _admin = crate::advapi32::test_admin_token();
                assert_eq!(
                    LsaOpenTrustedDomainByName(std_policy, beta_flat, DELETE, &mut h_del),
                    STATUS_SUCCESS
                );
            }
            assert_eq!(LsaDelete(h_del), STATUS_SUCCESS);
            assert_eq!(LsaClose(h_del), STATUS_INVALID_HANDLE);
            assert_eq!(LsaDelete(h_del), STATUS_INVALID_HANDLE);

            // Stale handles to deleted trust #2 observe STATUS_OBJECT_NAME_NOT_FOUND and still close cleanly.
            assert_eq!(
                LsaQueryInfoTrustedDomain(h_by_name, TRUSTED_DOMAIN_NAME_INFORMATION, &mut qbuf),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(LsaDelete(tdo2), STATUS_OBJECT_NAME_NOT_FOUND);
            assert_eq!(LsaClose(h_by_name), STATUS_SUCCESS);
            assert_eq!(LsaClose(tdo2), STATUS_SUCCESS);
            assert_eq!(
                LsaQueryTrustedDomainInfoByName(
                    std_policy,
                    beta_flat,
                    TRUSTED_DOMAIN_NAME_INFORMATION,
                    &mut qbuf
                ),
                STATUS_OBJECT_NAME_NOT_FOUND
            );

            // Delete MIT trust via LsaDelete on handle from LsaCreateTrustedDomainEx.
            assert_eq!(LsaDelete(tdo_mit), STATUS_SUCCESS);
            assert_eq!(LsaClose(tdo_mit), STATUS_INVALID_HANDLE);

            // Delete trust #1 via LsaDeleteTrustedDomain: standard policy denied, admin policy succeeds.
            assert_eq!(
                LsaDeleteTrustedDomain(std_policy, sid1.as_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaDeleteTrustedDomain(admin_policy, sid1.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                LsaDeleteTrustedDomain(admin_policy, sid1.as_ptr()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                LsaQueryInfoTrustedDomain(tdo1, TRUSTED_DOMAIN_NAME_INFORMATION, &mut qbuf),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(LsaClose(tdo1), STATUS_SUCCESS);

            // Enumeration is now empty again.
            cursor.write_unaligned(0);
            assert_eq!(
                LsaEnumerateTrustedDomainsEx(std_policy, cursor, list_out, u32::MAX, count_out),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!(LsaClose(std_policy), STATUS_SUCCESS);
            assert_eq!(LsaClose(admin_policy), STATUS_SUCCESS);
            assert_eq!((beta_flat_raw[0], beta_flat_raw[17]), (0x44, 0x44));
        }
    }

    #[test]
    fn published_trusted_domain_entry_points_match_win64_abi() {
        macro_rules! binding {
            ($name:ident($($arg:ty),*)) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> NTSTATUS = $name;
                assert_eq!(
                    crate::lookup("advapi32.dll", stringify!($name)),
                    Some(f as *const ())
                );
            }};
        }
        binding!(LsaCreateTrustedDomain(HANDLE, *const u8, u32, *mut HANDLE));
        binding!(LsaCreateTrustedDomainEx(HANDLE, *const u8, *const u8, u32, *mut HANDLE));
        binding!(LsaOpenTrustedDomain(HANDLE, *const u8, u32, *mut HANDLE));
        binding!(LsaOpenTrustedDomainByName(HANDLE, *const u8, u32, *mut HANDLE));
        binding!(LsaQueryInfoTrustedDomain(HANDLE, u32, *mut *mut u8));
        binding!(LsaQueryTrustedDomainInfo(HANDLE, *const u8, u32, *mut *mut u8));
        binding!(LsaQueryTrustedDomainInfoByName(HANDLE, *const u8, u32, *mut *mut u8));
        binding!(LsaSetInformationTrustedDomain(HANDLE, u32, *const u8));
        binding!(LsaSetTrustedDomainInformation(HANDLE, *const u8, u32, *const u8));
        binding!(LsaSetTrustedDomainInfoByName(HANDLE, *const u8, u32, *const u8));
        binding!(LsaEnumerateTrustedDomains(HANDLE, *mut u32, *mut *mut u8, u32, *mut u32));
        binding!(LsaEnumerateTrustedDomainsEx(HANDLE, *mut u32, *mut *mut u8, u32, *mut u32));
        binding!(LsaDeleteTrustedDomain(HANDLE, *const u8));
        binding!(LsaDelete(HANDLE));
    }
}
