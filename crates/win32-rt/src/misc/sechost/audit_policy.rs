//! Guest-local Windows security audit policy, per-user audit policy, audit
//! security descriptor, and global SACL state.
//!
//! Prototypes, structure layouts (`AUDIT_POLICY_INFORMATION`,
//! `POLICY_AUDIT_SID_ARRAY`), and flag contracts follow Windows SDK
//! `ntsecapi.h`, MS-LSAT, and Microsoft Learn documentation.
//!
//! All state stays process-local in memory inside the guest runtime; no host
//! LSA database, kernel audit subsystem, or Security Event Log is queried or
//! modified.

use super::audit_catalog::{alloc_audit_bytes, alloc_audit_zeroed, category_guid_for_subcategory};
use crate::advapi32::{build_well_known_sid, descriptor, token_user_sid};
use crate::kernel32::memory::{inaccessible, read_terminated_text, LocalAlloc};
use crate::ntdll::{RtlValidAcl, STATUS_SUCCESS};
use crate::types::err::*;
use crate::types::LPCWSTR;
use std::collections::BTreeMap;
use std::ptr::{self, null_mut};
use std::sync::{LazyLock, Mutex};

const POLICY_AUDIT_EVENT_UNCHANGED: u32 = 0x0000_0000;
const POLICY_AUDIT_EVENT_SUCCESS: u32 = 0x0000_0001;
const POLICY_AUDIT_EVENT_FAILURE: u32 = 0x0000_0002;
const POLICY_AUDIT_EVENT_NONE: u32 = 0x0000_0004;
const POLICY_AUDIT_EVENT_MASK: u32 =
    POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE | POLICY_AUDIT_EVENT_NONE;

const PER_USER_POLICY_UNCHANGED: u32 = 0x0000_0000;
const PER_USER_AUDIT_SUCCESS_INCLUDE: u32 = 0x0000_0001;
const PER_USER_AUDIT_SUCCESS_EXCLUDE: u32 = 0x0000_0002;
const PER_USER_AUDIT_FAILURE_INCLUDE: u32 = 0x0000_0004;
const PER_USER_AUDIT_FAILURE_EXCLUDE: u32 = 0x0000_0008;
const PER_USER_AUDIT_NONE: u32 = 0x0000_0010;
const VALID_PER_USER_AUDIT_POLICY_FLAG: u32 = PER_USER_AUDIT_SUCCESS_INCLUDE
    | PER_USER_AUDIT_SUCCESS_EXCLUDE
    | PER_USER_AUDIT_FAILURE_INCLUDE
    | PER_USER_AUDIT_FAILURE_EXCLUDE
    | PER_USER_AUDIT_NONE;

const AUDIT_POLICY_INFO_SIZE: usize = 36; // GUID (16) + ULONG (4) + GUID (16)
const POLICY_AUDIT_SID_ARRAY_SIZE: usize = 16; // ULONG (4) + pad (4) + PSID* (8)
const MAX_POLICY_COUNT: usize = 4096;
const MAX_PER_USER_SIDS: usize = 4096;

const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const SACL_SECURITY_INFORMATION: u32 = 0x0000_0008;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const UNPROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x2000_0000;
const PROTECTED_SACL_SECURITY_INFORMATION: u32 = 0x4000_0000;
const UNPROTECTED_SACL_SECURITY_INFORMATION: u32 = 0x1000_0000;

const SE_DACL_PRESENT: u16 = 0x0004;
const SE_DACL_DEFAULTED: u16 = 0x0008;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_SACL_DEFAULTED: u16 = 0x0020;
const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_SACL_PROTECTED: u16 = 0x2000;
const SE_SELF_RELATIVE: u16 = 0x8000;

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const AUDIT_GENERIC_ALL: u32 = 0x000F_007F;

const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;

#[derive(Clone)]
struct AuditSecurityObject {
    control: u16,
    dacl: Option<Vec<u8>>,
    sacl: Option<Vec<u8>>,
}

impl AuditSecurityObject {
    fn default_object() -> Self {
        let sids = [
            build_well_known_sid(5, &[18]),      // NT AUTHORITY\SYSTEM
            build_well_known_sid(5, &[32, 544]), // BUILTIN\Administrators
            token_user_sid(),                    // Current guest process user
        ];
        let mut acl = vec![0u8; 8];
        for sid in &sids {
            let ace_len = (8 + sid.len()).next_multiple_of(4);
            let start = acl.len();
            acl.push(ACCESS_ALLOWED_ACE_TYPE);
            acl.push(0);
            acl.extend_from_slice(&(ace_len as u16).to_le_bytes());
            acl.extend_from_slice(&AUDIT_GENERIC_ALL.to_le_bytes());
            acl.extend_from_slice(sid);
            acl.resize(start + ace_len, 0);
        }
        let acl_size = acl.len() as u16;
        acl[0] = 2; // ACL_REVISION
        acl[2..4].copy_from_slice(&acl_size.to_le_bytes());
        acl[4..6].copy_from_slice(&(sids.len() as u16).to_le_bytes());

        Self {
            control: SE_DACL_PRESENT | SE_DACL_DEFAULTED,
            dacl: Some(acl),
            sacl: None,
        }
    }

    fn serialize_self_relative(&self, relevant_info: u32) -> Vec<u8> {
        let mut sd = vec![0u8; 20];
        sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
        let mut ctrl = SE_SELF_RELATIVE;
        let mut sacl_off = 0u32;
        let mut dacl_off = 0u32;

        if relevant_info & SACL_SECURITY_INFORMATION != 0 {
            ctrl |= self.control & (SE_SACL_PRESENT | SE_SACL_DEFAULTED | SE_SACL_PROTECTED);
            if ctrl & SE_SACL_PRESENT != 0 {
                if let Some(bytes) = &self.sacl {
                    sacl_off = sd.len() as u32;
                    sd.extend_from_slice(bytes);
                    let padded = sd.len().next_multiple_of(4);
                    sd.resize(padded, 0);
                }
            }
        }

        if relevant_info & DACL_SECURITY_INFORMATION != 0 {
            ctrl |= self.control & (SE_DACL_PRESENT | SE_DACL_DEFAULTED | SE_DACL_PROTECTED);
            if ctrl & SE_DACL_PRESENT != 0 {
                if let Some(bytes) = &self.dacl {
                    dacl_off = sd.len() as u32;
                    sd.extend_from_slice(bytes);
                    let padded = sd.len().next_multiple_of(4);
                    sd.resize(padded, 0);
                }
            }
        }

        sd[2..4].copy_from_slice(&ctrl.to_le_bytes());
        sd[12..16].copy_from_slice(&sacl_off.to_le_bytes());
        sd[16..20].copy_from_slice(&dacl_off.to_le_bytes());
        sd
    }
}

struct AuditPolicyState {
    system_policy: BTreeMap<[u8; 16], u32>,
    per_user_policy: BTreeMap<Vec<u8>, BTreeMap<[u8; 16], u32>>,
    security: AuditSecurityObject,
    global_sacls: BTreeMap<&'static str, Vec<u8>>,
}

impl Default for AuditPolicyState {
    fn default() -> Self {
        Self {
            system_policy: BTreeMap::new(),
            per_user_policy: BTreeMap::new(),
            security: AuditSecurityObject::default_object(),
            global_sacls: BTreeMap::new(),
        }
    }
}

static AUDIT_POLICY_STATE: LazyLock<Mutex<AuditPolicyState>> = LazyLock::new(Mutex::default);

fn finish_bool(res: Result<(), u32>) -> u8 {
    match res {
        Ok(()) => 1,
        Err(err) => {
            crate::teb::set_last_error(err);
            0
        }
    }
}

fn check_out_ptr<T>(ptr: *mut T) -> Result<(), u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_some() {
        return Err(ERROR_NOACCESS);
    }
    Ok(())
}

unsafe fn read_sid_param(sid: *const u8) -> Result<Vec<u8>, u32> {
    if sid.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(sid as usize, 8, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let rev = sid.read_unaligned();
    let sub_count = sid.add(1).read_unaligned();
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let len = 8 + 4 * (sub_count as usize);
    if inaccessible(sid as usize, len, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = vec![0u8; len];
    for (i, b) in out.iter_mut().enumerate() {
        *b = sid.add(i).read_unaligned();
    }
    Ok(out)
}

unsafe fn read_subcategory_guids(
    guids: *const u8,
    count: u32,
) -> Result<Vec<([u8; 16], [u8; 16])>, u32> {
    let n = count as usize;
    if n == 0 || n > MAX_POLICY_COUNT || guids.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let total_bytes = n.checked_mul(16).ok_or(ERROR_INVALID_PARAMETER)?;
    if inaccessible(guids as usize, total_bytes, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = guids.add(i * 16);
        let mut sub_guid = [0u8; 16];
        for (j, b) in sub_guid.iter_mut().enumerate() {
            *b = base.add(j).read_unaligned();
        }
        let cat_guid = category_guid_for_subcategory(&sub_guid).ok_or(ERROR_INVALID_PARAMETER)?;
        out.push((sub_guid, cat_guid));
    }
    Ok(out)
}

unsafe fn read_policy_entries(policy: *const u8, count: u32) -> Result<Vec<([u8; 16], u32)>, u32> {
    let n = count as usize;
    if n == 0 || n > MAX_POLICY_COUNT || policy.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let total_bytes = n
        .checked_mul(AUDIT_POLICY_INFO_SIZE)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if inaccessible(policy as usize, total_bytes, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = policy.add(i * AUDIT_POLICY_INFO_SIZE);
        let mut sub_guid = [0u8; 16];
        for (j, b) in sub_guid.iter_mut().enumerate() {
            *b = base.add(j).read_unaligned();
        }
        if category_guid_for_subcategory(&sub_guid).is_none() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut flag_bytes = [0u8; 4];
        for (j, b) in flag_bytes.iter_mut().enumerate() {
            *b = base.add(16 + j).read_unaligned();
        }
        let flags = u32::from_le_bytes(flag_bytes);
        out.push((sub_guid, flags));
    }
    Ok(out)
}

fn validate_system_flags(flags: u32) -> Result<(), u32> {
    if flags & !POLICY_AUDIT_EVENT_MASK != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & POLICY_AUDIT_EVENT_NONE != 0 && flags != POLICY_AUDIT_EVENT_NONE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn validate_per_user_flags(flags: u32) -> Result<(), u32> {
    if flags & !VALID_PER_USER_AUDIT_POLICY_FLAG != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & PER_USER_AUDIT_NONE != 0 && flags != PER_USER_AUDIT_NONE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & PER_USER_AUDIT_SUCCESS_INCLUDE != 0 && flags & PER_USER_AUDIT_SUCCESS_EXCLUDE != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & PER_USER_AUDIT_FAILURE_INCLUDE != 0 && flags & PER_USER_AUDIT_FAILURE_EXCLUDE != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn compute_effective_flags(sys_flags: u32, user_flags: u32) -> u32 {
    let mut effective = 0u32;
    if user_flags & PER_USER_AUDIT_SUCCESS_INCLUDE != 0 {
        effective |= POLICY_AUDIT_EVENT_SUCCESS;
    } else if user_flags & PER_USER_AUDIT_SUCCESS_EXCLUDE == 0
        && sys_flags & POLICY_AUDIT_EVENT_SUCCESS != 0
    {
        effective |= POLICY_AUDIT_EVENT_SUCCESS;
    }

    if user_flags & PER_USER_AUDIT_FAILURE_INCLUDE != 0 {
        effective |= POLICY_AUDIT_EVENT_FAILURE;
    } else if user_flags & PER_USER_AUDIT_FAILURE_EXCLUDE == 0
        && sys_flags & POLICY_AUDIT_EVENT_FAILURE != 0
    {
        effective |= POLICY_AUDIT_EVENT_FAILURE;
    }

    effective
}

unsafe fn alloc_policy_info_array(entries: &[([u8; 16], u32, [u8; 16])]) -> Result<*mut u8, u32> {
    let mut buf = Vec::with_capacity(entries.len() * AUDIT_POLICY_INFO_SIZE);
    for &(sub_guid, flags, cat_guid) in entries {
        buf.extend_from_slice(&sub_guid);
        buf.extend_from_slice(&flags.to_le_bytes());
        buf.extend_from_slice(&cat_guid);
    }
    alloc_audit_bytes(&buf)
}

unsafe fn read_valid_acl(acl: *const u8) -> Result<Vec<u8>, u32> {
    if inaccessible(acl as usize, 8, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    if RtlValidAcl(acl) == 0 {
        return Err(ERROR_INVALID_ACL);
    }
    let size =
        u16::from_le_bytes([acl.add(2).read_unaligned(), acl.add(3).read_unaligned()]) as usize;
    if size < 8 {
        return Err(ERROR_INVALID_ACL);
    }
    if inaccessible(acl as usize, size, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut bytes = vec![0u8; size];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = acl.add(i).read_unaligned();
    }
    Ok(bytes)
}

fn validate_sacl_aces(acl: &[u8]) -> Result<(), u32> {
    if acl.len() < 8 {
        return Err(ERROR_INVALID_ACL);
    }
    let ace_count = u16::from_le_bytes([acl[4], acl[5]]) as usize;
    let mut pos = 8usize;
    for _ in 0..ace_count {
        if pos + 4 > acl.len() {
            return Err(ERROR_INVALID_ACL);
        }
        let ace_type = acl[pos];
        let ace_size = u16::from_le_bytes([acl[pos + 2], acl[pos + 3]]) as usize;
        if ace_size < 4 || pos + ace_size > acl.len() {
            return Err(ERROR_INVALID_ACL);
        }
        // Reject DACL-only ACE types in a Global SACL.
        if matches!(ace_type, 0 | 1 | 5 | 6 | 9 | 10 | 11 | 12) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        pos += ace_size;
    }
    Ok(())
}

fn canonical_global_sacl_object_type(name: &str) -> Result<&'static str, u32> {
    if name.eq_ignore_ascii_case("file") {
        Ok("file")
    } else if name.eq_ignore_ascii_case("key") {
        Ok("key")
    } else {
        Err(ERROR_INVALID_PARAMETER)
    }
}

pub(crate) unsafe fn compute_effective_policy_for_sid(
    sid: &[u8],
    sub_category_guids: *const u8,
    policy_count: u32,
    out_policy: *mut *mut u8,
) -> Result<(), u32> {
    check_out_ptr(out_policy)?;
    let requested = read_subcategory_guids(sub_category_guids, policy_count)?;
    let entries: Vec<([u8; 16], u32, [u8; 16])> = {
        let state = AUDIT_POLICY_STATE.lock().unwrap();
        let user_map = state.per_user_policy.get(sid);
        requested
            .into_iter()
            .map(|(sub_guid, cat_guid)| {
                let sys_flags = state.system_policy.get(&sub_guid).copied().unwrap_or(0);
                let user_flags = user_map
                    .and_then(|m| m.get(&sub_guid).copied())
                    .unwrap_or(PER_USER_POLICY_UNCHANGED);
                (
                    sub_guid,
                    compute_effective_flags(sys_flags, user_flags),
                    cat_guid,
                )
            })
            .collect()
    };
    let ptr = alloc_policy_info_array(&entries)?;
    out_policy.write_unaligned(ptr);
    Ok(())
}

pub(crate) unsafe fn query_global_sacl_by_name(
    object_type_name: &str,
    out_acl: *mut *mut u8,
) -> Result<(), u32> {
    check_out_ptr(out_acl)?;
    let kind = canonical_global_sacl_object_type(object_type_name)?;
    let maybe_acl = {
        let state = AUDIT_POLICY_STATE.lock().unwrap();
        state.global_sacls.get(kind).cloned()
    };
    match maybe_acl {
        None => {
            out_acl.write_unaligned(null_mut());
            Ok(())
        }
        Some(bytes) => {
            // Per Microsoft Learn, AuditQueryGlobalSaclA/W allocates the returned
            // ACL with LocalAlloc and callers free it with LocalFree.
            let ptr = LocalAlloc(0, bytes.len()) as *mut u8;
            if ptr.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            out_acl.write_unaligned(ptr);
            Ok(())
        }
    }
}

pub(crate) unsafe fn set_global_sacl_by_name(
    object_type_name: &str,
    acl: *const u8,
) -> Result<(), u32> {
    let kind = canonical_global_sacl_object_type(object_type_name)?;
    let new_acl = if acl.is_null() {
        None
    } else {
        let bytes = read_valid_acl(acl)?;
        validate_sacl_aces(&bytes)?;
        Some(bytes)
    };
    let mut state = AUDIT_POLICY_STATE.lock().unwrap();
    match new_acl {
        Some(bytes) => {
            state.global_sacls.insert(kind, bytes);
        }
        None => {
            state.global_sacls.remove(kind);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn AuditSetSystemPolicy(
    audit_policy: *const u8,
    policy_count: u32,
) -> u8 {
    finish_bool((|| {
        let entries = read_policy_entries(audit_policy, policy_count)?;
        for &(_, flags) in &entries {
            validate_system_flags(flags)?;
        }
        let mut state = AUDIT_POLICY_STATE.lock().unwrap();
        for (sub_guid, flags) in entries {
            match flags {
                POLICY_AUDIT_EVENT_UNCHANGED => {}
                POLICY_AUDIT_EVENT_NONE => {
                    state.system_policy.remove(&sub_guid);
                }
                v => {
                    state.system_policy.insert(sub_guid, v);
                }
            }
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditQuerySystemPolicy(
    sub_category_guids: *const u8,
    policy_count: u32,
    out_policy: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_policy)?;
        let requested = read_subcategory_guids(sub_category_guids, policy_count)?;
        let entries: Vec<([u8; 16], u32, [u8; 16])> = {
            let state = AUDIT_POLICY_STATE.lock().unwrap();
            requested
                .into_iter()
                .map(|(sub_guid, cat_guid)| {
                    let flags = state
                        .system_policy
                        .get(&sub_guid)
                        .copied()
                        .unwrap_or(POLICY_AUDIT_EVENT_UNCHANGED);
                    (sub_guid, flags, cat_guid)
                })
                .collect()
        };
        let ptr = alloc_policy_info_array(&entries)?;
        out_policy.write_unaligned(ptr);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditSetPerUserPolicy(
    sid: *const u8,
    audit_policy: *const u8,
    policy_count: u32,
) -> u8 {
    finish_bool((|| {
        let sid_bytes = read_sid_param(sid)?;
        let entries = read_policy_entries(audit_policy, policy_count)?;
        for &(_, flags) in &entries {
            validate_per_user_flags(flags)?;
        }
        let mut state = AUDIT_POLICY_STATE.lock().unwrap();
        if !state.per_user_policy.contains_key(&sid_bytes)
            && state.per_user_policy.len() >= MAX_PER_USER_SIDS
        {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut user_map = state
            .per_user_policy
            .get(&sid_bytes)
            .cloned()
            .unwrap_or_default();
        for (sub_guid, flags) in entries {
            match flags {
                PER_USER_POLICY_UNCHANGED => {}
                PER_USER_AUDIT_NONE => {
                    user_map.remove(&sub_guid);
                }
                v => {
                    user_map.insert(sub_guid, v);
                }
            }
        }
        if user_map.is_empty() {
            state.per_user_policy.remove(&sid_bytes);
        } else {
            state.per_user_policy.insert(sid_bytes, user_map);
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditQueryPerUserPolicy(
    sid: *const u8,
    sub_category_guids: *const u8,
    policy_count: u32,
    out_policy: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_policy)?;
        let sid_bytes = read_sid_param(sid)?;
        let requested = read_subcategory_guids(sub_category_guids, policy_count)?;
        let entries: Vec<([u8; 16], u32, [u8; 16])> = {
            let state = AUDIT_POLICY_STATE.lock().unwrap();
            let Some(user_map) = state.per_user_policy.get(&sid_bytes) else {
                return Err(ERROR_FILE_NOT_FOUND);
            };
            requested
                .into_iter()
                .map(|(sub_guid, cat_guid)| {
                    let flags = user_map
                        .get(&sub_guid)
                        .copied()
                        .unwrap_or(PER_USER_POLICY_UNCHANGED);
                    (sub_guid, flags, cat_guid)
                })
                .collect()
        };
        let ptr = alloc_policy_info_array(&entries)?;
        out_policy.write_unaligned(ptr);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditEnumeratePerUserPolicy(out_sid_array: *mut *mut u8) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_sid_array)?;
        let sids: Vec<Vec<u8>> = {
            let state = AUDIT_POLICY_STATE.lock().unwrap();
            state.per_user_policy.keys().cloned().collect()
        };
        if sids.is_empty() {
            let base = alloc_audit_zeroed(POLICY_AUDIT_SID_ARRAY_SIZE)?;
            out_sid_array.write_unaligned(base);
            return Ok(());
        }
        let ptr_table_off = POLICY_AUDIT_SID_ARRAY_SIZE;
        let ptr_table_bytes = sids.len().checked_mul(8).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let sid_data_off = ptr_table_off
            .checked_add(ptr_table_bytes)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let mut total_size = sid_data_off;
        for sid in &sids {
            let aligned = sid.len().next_multiple_of(4);
            total_size = total_size
                .checked_add(aligned)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        }

        let base = alloc_audit_zeroed(total_size)?;
        base.cast::<u32>().write_unaligned(sids.len() as u32);
        base.add(8)
            .cast::<usize>()
            .write_unaligned(base.add(ptr_table_off) as usize);

        let mut cursor = sid_data_off;
        for (i, sid) in sids.iter().enumerate() {
            let dst = base.add(cursor);
            ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
            base.add(ptr_table_off + i * 8)
                .cast::<usize>()
                .write_unaligned(dst as usize);
            cursor += sid.len().next_multiple_of(4);
        }
        out_sid_array.write_unaligned(base);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditComputeEffectivePolicyBySid(
    sid: *const u8,
    sub_category_guids: *const u8,
    policy_count: u32,
    out_policy: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_policy)?;
        let sid_bytes = read_sid_param(sid)?;
        compute_effective_policy_for_sid(&sid_bytes, sub_category_guids, policy_count, out_policy)
    })())
}

pub unsafe extern "win64" fn AuditQuerySecurity(
    security_information: u32,
    out_sd: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_sd)?;
        let relevant =
            security_information & (DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION);
        if relevant == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let sd_bytes = {
            let state = AUDIT_POLICY_STATE.lock().unwrap();
            state.security.serialize_self_relative(relevant)
        };
        let ptr = alloc_audit_bytes(&sd_bytes)?;
        out_sd.write_unaligned(ptr);
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditSetSecurity(security_information: u32, sd: *const u8) -> u8 {
    finish_bool((|| {
        let relevant =
            security_information & (DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION);
        if relevant == 0 || sd.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(sd as usize, 20, false).is_some() {
            return Err(ERROR_NOACCESS);
        }
        if descriptor::valid(sd) == 0 {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        let mut in_control = 0u16;
        let mut in_rev = 0u32;
        if descriptor::get_control(sd, &mut in_control, &mut in_rev) != STATUS_SUCCESS {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }

        let dacl_update = if relevant & DACL_SECURITY_INFORMATION != 0 {
            let mut present = 0u8;
            let mut acl_ptr: *mut u8 = null_mut();
            let mut defaulted = 0u8;
            if descriptor::get_acl(sd, &mut present, &mut acl_ptr, &mut defaulted, false)
                != STATUS_SUCCESS
            {
                return Err(ERROR_INVALID_SECURITY_DESCR);
            }
            if present == 0 {
                return Err(ERROR_INVALID_SECURITY_DESCR);
            }
            let bytes = if acl_ptr.is_null() {
                None
            } else {
                Some(read_valid_acl(acl_ptr)?)
            };
            let mut bits = SE_DACL_PRESENT;
            if defaulted != 0 {
                bits |= SE_DACL_DEFAULTED;
            }
            if security_information & PROTECTED_DACL_SECURITY_INFORMATION != 0 {
                bits |= SE_DACL_PROTECTED;
            } else if security_information & UNPROTECTED_DACL_SECURITY_INFORMATION == 0 {
                bits |= in_control & SE_DACL_PROTECTED;
            }
            Some((bits, bytes))
        } else {
            None
        };

        let sacl_update = if relevant & SACL_SECURITY_INFORMATION != 0 {
            let mut present = 0u8;
            let mut acl_ptr: *mut u8 = null_mut();
            let mut defaulted = 0u8;
            if descriptor::get_acl(sd, &mut present, &mut acl_ptr, &mut defaulted, true)
                != STATUS_SUCCESS
            {
                return Err(ERROR_INVALID_SECURITY_DESCR);
            }
            if present == 0 {
                Some((0u16, None))
            } else {
                let bytes = if acl_ptr.is_null() {
                    None
                } else {
                    Some(read_valid_acl(acl_ptr)?)
                };
                let mut bits = SE_SACL_PRESENT;
                if defaulted != 0 {
                    bits |= SE_SACL_DEFAULTED;
                }
                if security_information & PROTECTED_SACL_SECURITY_INFORMATION != 0 {
                    bits |= SE_SACL_PROTECTED;
                } else if security_information & UNPROTECTED_SACL_SECURITY_INFORMATION == 0 {
                    bits |= in_control & SE_SACL_PROTECTED;
                }
                Some((bits, bytes))
            }
        } else {
            None
        };

        let mut state = AUDIT_POLICY_STATE.lock().unwrap();
        if let Some((bits, bytes)) = dacl_update {
            state.security.control = (state.security.control
                & !(SE_DACL_PRESENT | SE_DACL_DEFAULTED | SE_DACL_PROTECTED))
                | bits;
            state.security.dacl = bytes;
        }
        if let Some((bits, bytes)) = sacl_update {
            state.security.control = (state.security.control
                & !(SE_SACL_PRESENT | SE_SACL_DEFAULTED | SE_SACL_PROTECTED))
                | bits;
            state.security.sacl = bytes;
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn AuditQueryGlobalSaclW(
    object_type_name: LPCWSTR,
    out_acl: *mut *mut u8,
) -> u8 {
    finish_bool((|| {
        check_out_ptr(out_acl)?;
        if object_type_name.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let name = read_terminated_text(object_type_name as usize, true, 256)?;
        query_global_sacl_by_name(&name, out_acl)
    })())
}

pub unsafe extern "win64" fn AuditSetGlobalSaclW(object_type_name: LPCWSTR, acl: *const u8) -> u8 {
    finish_bool((|| {
        if object_type_name.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let name = read_terminated_text(object_type_name as usize, true, 256)?;
        set_global_sacl_by_name(&name, acl)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        AddAccessAllowedAce, AddAuditAccessAce, GetSecurityDescriptorDacl,
        GetSecurityDescriptorSacl, InitializeAcl, InitializeSecurityDescriptor, IsValidAcl,
        IsValidSecurityDescriptor, SetSecurityDescriptorDacl, SetSecurityDescriptorSacl,
    };
    use crate::kernel32::memory::LocalFree;
    use crate::misc::sechost::audit_catalog::{
        AuditEnumerateCategories, AuditEnumerateSubCategories, AuditFree,
    };
    use crate::types::{FALSE, TRUE};
    use std::ffi::c_void;
    use std::ptr::null;

    fn reset_state_for_test() {
        *AUDIT_POLICY_STATE.lock().unwrap() = AuditPolicyState::default();
    }

    fn sub_guid_bytes(d1: u32) -> [u8; 16] {
        let b1 = d1.to_le_bytes();
        let b2 = 0x69aeu16.to_le_bytes();
        let b3 = 0x11d9u16.to_le_bytes();
        [
            b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], 0xbe, 0xd3, 0x50, 0x50, 0x54,
            0x50, 0x30, 0x30,
        ]
    }

    fn cat_guid_bytes(d1: u32) -> [u8; 16] {
        let b1 = d1.to_le_bytes();
        let b2 = 0x797au16.to_le_bytes();
        let b3 = 0x11d9u16.to_le_bytes();
        [
            b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], 0xbe, 0xd3, 0x50, 0x50, 0x54,
            0x50, 0x30, 0x30,
        ]
    }

    fn pack_policy(sub: [u8; 16], flags: u32) -> [u8; 36] {
        let mut out = [0u8; 36];
        out[0..16].copy_from_slice(&sub);
        out[16..20].copy_from_slice(&flags.to_le_bytes());
        out
    }

    #[test]
    fn system_policy_round_trip_atomicity_and_unaligned_buffers() {
        reset_state_for_test();
        let logon = sub_guid_bytes(0x0cce9215); // Logon (Logon/Logoff)
        let logon_cat = cat_guid_bytes(0x69979849);
        let proc_create = sub_guid_bytes(0x0cce922b); // Process Creation (Detailed Tracking)
        let proc_cat = cat_guid_bytes(0x6997984c);

        unsafe {
            // Unaligned input array of 2 AUDIT_POLICY_INFORMATION entries.
            let mut raw = [0xAAu8; 73];
            raw[1..37].copy_from_slice(&pack_policy(
                logon,
                POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE,
            ));
            raw[37..73].copy_from_slice(&pack_policy(proc_create, POLICY_AUDIT_EVENT_SUCCESS));
            assert_eq!(AuditSetSystemPolicy(raw.as_ptr().add(1), 2), 1);

            // Query via unaligned GUID list and unaligned out pointer.
            let mut qguids = [0x55u8; 33];
            qguids[1..17].copy_from_slice(&logon);
            qguids[17..33].copy_from_slice(&proc_create);
            let mut out_raw = [0u8; 9];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                AuditQuerySystemPolicy(qguids.as_ptr().add(1), 2, out_ptr),
                1
            );
            let pol = out_ptr.read_unaligned();
            assert!(!pol.is_null());
            assert_eq!(std::slice::from_raw_parts(pol, 16), &logon);
            assert_eq!(pol.add(16).cast::<u32>().read_unaligned(), 3);
            assert_eq!(std::slice::from_raw_parts(pol.add(20), 16), &logon_cat);
            assert_eq!(std::slice::from_raw_parts(pol.add(36), 16), &proc_create);
            assert_eq!(pol.add(52).cast::<u32>().read_unaligned(), 1);
            assert_eq!(std::slice::from_raw_parts(pol.add(56), 16), &proc_cat);
            AuditFree(pol.cast());

            // UNCHANGED preserves previous value; NONE clears to 0.
            let mut upd = [0u8; 72];
            upd[0..36].copy_from_slice(&pack_policy(logon, POLICY_AUDIT_EVENT_UNCHANGED));
            upd[36..72].copy_from_slice(&pack_policy(proc_create, POLICY_AUDIT_EVENT_NONE));
            assert_eq!(AuditSetSystemPolicy(upd.as_ptr(), 2), 1);

            let mut pol2: *mut u8 = null_mut();
            assert_eq!(
                AuditQuerySystemPolicy(qguids.as_ptr().add(1), 2, &mut pol2),
                1
            );
            assert_eq!(pol2.add(16).cast::<u32>().read_unaligned(), 3);
            assert_eq!(pol2.add(52).cast::<u32>().read_unaligned(), 0);
            AuditFree(pol2.cast());

            // Atomicity: second entry has invalid flags (NONE | SUCCESS) -> first entry must NOT apply.
            let mut bad = [0u8; 72];
            bad[0..36].copy_from_slice(&pack_policy(logon, POLICY_AUDIT_EVENT_NONE));
            bad[36..72].copy_from_slice(&pack_policy(
                proc_create,
                POLICY_AUDIT_EVENT_NONE | POLICY_AUDIT_EVENT_SUCCESS,
            ));
            assert_eq!(AuditSetSystemPolicy(bad.as_ptr(), 2), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            let mut pol3: *mut u8 = null_mut();
            assert_eq!(AuditQuerySystemPolicy(logon.as_ptr(), 1, &mut pol3), 1);
            assert_eq!(pol3.add(16).cast::<u32>().read_unaligned(), 3);
            AuditFree(pol3.cast());

            // Negative checks: unknown GUID, zero count, null pointers.
            let unknown = [0xEEu8; 16];
            let mut sentinel = 0x1234usize as *mut u8;
            assert_eq!(
                AuditQuerySystemPolicy(unknown.as_ptr(), 1, &mut sentinel),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(sentinel as usize, 0x1234);
            assert_eq!(AuditQuerySystemPolicy(null(), 0, &mut sentinel), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(AuditSetSystemPolicy(null(), 1), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
        reset_state_for_test();
    }

    #[test]
    fn per_user_policy_enumeration_and_effective_policy_merge() {
        reset_state_for_test();
        let logon = sub_guid_bytes(0x0cce9215);
        let file_sys = sub_guid_bytes(0x0cce921d);
        let alice = build_well_known_sid(5, &[21, 100, 200, 300, 1001]);
        let bob = build_well_known_sid(5, &[21, 100, 200, 300, 1002]);

        unsafe {
            // Initially no per-user policies exist.
            let mut enum_ptr: *mut u8 = null_mut();
            assert_eq!(AuditEnumeratePerUserPolicy(&mut enum_ptr), 1);
            assert!(!enum_ptr.is_null());
            assert_eq!(enum_ptr.cast::<u32>().read_unaligned(), 0);
            assert_eq!(enum_ptr.add(8).cast::<usize>().read_unaligned(), 0);
            AuditFree(enum_ptr.cast());

            let mut out: *mut u8 = 0x9999usize as *mut u8;
            assert_eq!(
                AuditQueryPerUserPolicy(alice.as_ptr(), logon.as_ptr(), 1, &mut out),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);
            assert_eq!(out as usize, 0x9999);

            // Set system policy: logon = SUCCESS|FAILURE (3), file_sys = FAILURE (2).
            let mut sys = [0u8; 72];
            sys[0..36].copy_from_slice(&pack_policy(
                logon,
                POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE,
            ));
            sys[36..72].copy_from_slice(&pack_policy(file_sys, POLICY_AUDIT_EVENT_FAILURE));
            assert_eq!(AuditSetSystemPolicy(sys.as_ptr(), 2), 1);

            // Effective policy for Bob (no per-user policy) equals system policy.
            let mut guids = [0u8; 32];
            guids[0..16].copy_from_slice(&logon);
            guids[16..32].copy_from_slice(&file_sys);
            let mut eff: *mut u8 = null_mut();
            assert_eq!(
                AuditComputeEffectivePolicyBySid(bob.as_ptr(), guids.as_ptr(), 2, &mut eff),
                1
            );
            assert_eq!(eff.add(16).cast::<u32>().read_unaligned(), 3);
            assert_eq!(eff.add(52).cast::<u32>().read_unaligned(), 2);
            AuditFree(eff.cast());

            // Configure Alice: exclude logon success, include file_sys success + exclude file_sys failure.
            let mut alice_pol = [0u8; 72];
            alice_pol[0..36].copy_from_slice(&pack_policy(logon, PER_USER_AUDIT_SUCCESS_EXCLUDE));
            alice_pol[36..72].copy_from_slice(&pack_policy(
                file_sys,
                PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_FAILURE_EXCLUDE,
            ));
            assert_eq!(
                AuditSetPerUserPolicy(alice.as_ptr(), alice_pol.as_ptr(), 2),
                1
            );

            // Reject conflicting include+exclude flags.
            let conflict = pack_policy(
                logon,
                PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_SUCCESS_EXCLUDE,
            );
            assert_eq!(
                AuditSetPerUserPolicy(alice.as_ptr(), conflict.as_ptr(), 1),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Query Alice's per-user policy.
            let mut qpu: *mut u8 = null_mut();
            assert_eq!(
                AuditQueryPerUserPolicy(alice.as_ptr(), guids.as_ptr(), 2, &mut qpu),
                1
            );
            assert_eq!(
                qpu.add(16).cast::<u32>().read_unaligned(),
                PER_USER_AUDIT_SUCCESS_EXCLUDE
            );
            assert_eq!(
                qpu.add(52).cast::<u32>().read_unaligned(),
                PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_FAILURE_EXCLUDE
            );
            AuditFree(qpu.cast());

            // Effective policy for Alice: logon = FAILURE (2), file_sys = SUCCESS (1).
            let mut eff_a: *mut u8 = null_mut();
            assert_eq!(
                AuditComputeEffectivePolicyBySid(alice.as_ptr(), guids.as_ptr(), 2, &mut eff_a),
                1
            );
            assert_eq!(
                eff_a.add(16).cast::<u32>().read_unaligned(),
                POLICY_AUDIT_EVENT_FAILURE
            );
            assert_eq!(
                eff_a.add(52).cast::<u32>().read_unaligned(),
                POLICY_AUDIT_EVENT_SUCCESS
            );
            AuditFree(eff_a.cast());

            // Enumerate per-user policy SIDs -> contains Alice.
            let mut list: *mut u8 = null_mut();
            assert_eq!(AuditEnumeratePerUserPolicy(&mut list), 1);
            assert_eq!(list.cast::<u32>().read_unaligned(), 1);
            let arr = list.add(8).cast::<*const *const u8>().read_unaligned();
            assert!(!arr.is_null());
            let first_sid = arr.read_unaligned();
            assert_eq!(
                std::slice::from_raw_parts(first_sid, alice.len()),
                alice.as_slice()
            );
            AuditFree(list.cast());

            // Clear Alice's per-user policy with PER_USER_AUDIT_NONE -> disappears from enumeration.
            let mut clear = [0u8; 72];
            clear[0..36].copy_from_slice(&pack_policy(logon, PER_USER_AUDIT_NONE));
            clear[36..72].copy_from_slice(&pack_policy(file_sys, PER_USER_AUDIT_NONE));
            assert_eq!(AuditSetPerUserPolicy(alice.as_ptr(), clear.as_ptr(), 2), 1);

            let mut list2: *mut u8 = null_mut();
            assert_eq!(AuditEnumeratePerUserPolicy(&mut list2), 1);
            assert_eq!(list2.cast::<u32>().read_unaligned(), 0);
            AuditFree(list2.cast());
            assert_eq!(
                AuditQueryPerUserPolicy(alice.as_ptr(), logon.as_ptr(), 1, &mut out),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);

            // Invalid SID checks.
            let bad_sid = [2u8, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
            assert_eq!(
                AuditComputeEffectivePolicyBySid(bad_sid.as_ptr(), logon.as_ptr(), 1, &mut eff_a),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_SID);
            assert_eq!(
                AuditComputeEffectivePolicyBySid(null(), logon.as_ptr(), 1, &mut eff_a),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
        reset_state_for_test();
    }

    #[test]
    fn audit_security_descriptor_and_global_sacl_round_trip() {
        reset_state_for_test();
        let everyone = build_well_known_sid(1, &[0]);

        unsafe {
            // Query default DACL security descriptor (freed via AuditFree).
            let mut sd: *mut u8 = null_mut();
            assert_eq!(AuditQuerySecurity(DACL_SECURITY_INFORMATION, &mut sd), 1);
            assert!(!sd.is_null());
            assert_eq!(IsValidSecurityDescriptor(sd), TRUE);
            let mut present = 0;
            let mut dacl: *mut u8 = null_mut();
            let mut defaulted = 0;
            assert_eq!(
                GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
                TRUE
            );
            assert_eq!(present, TRUE);
            assert!(!dacl.is_null());
            assert_eq!(IsValidAcl(dacl), TRUE);
            AuditFree(sd.cast());

            // Unsupported SecurityInformation without DACL or SACL fails.
            assert_eq!(
                AuditQuerySecurity(1 /* OWNER_SECURITY_INFORMATION */, &mut sd),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(AuditSetSecurity(1, null()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Build custom absolute SD with DACL + SACL and apply via AuditSetSecurity.
            let mut abs_sd = [0u8; 40];
            assert_eq!(InitializeSecurityDescriptor(abs_sd.as_mut_ptr(), 1), TRUE);
            let mut new_dacl = [0u8; 64];
            assert_eq!(InitializeAcl(new_dacl.as_mut_ptr(), 64, 2), TRUE);
            assert_eq!(
                AddAccessAllowedAce(
                    new_dacl.as_mut_ptr(),
                    2,
                    AUDIT_GENERIC_ALL,
                    everyone.as_ptr()
                ),
                TRUE
            );
            let mut new_sacl = [0u8; 64];
            assert_eq!(InitializeAcl(new_sacl.as_mut_ptr(), 64, 2), TRUE);
            assert_eq!(
                AddAuditAccessAce(
                    new_sacl.as_mut_ptr(),
                    2,
                    0x0001,
                    everyone.as_ptr(),
                    TRUE,
                    FALSE
                ),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorDacl(abs_sd.as_mut_ptr(), TRUE, new_dacl.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                SetSecurityDescriptorSacl(abs_sd.as_mut_ptr(), TRUE, new_sacl.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                AuditSetSecurity(
                    DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION,
                    abs_sd.as_ptr(),
                ),
                1
            );

            let mut queried: *mut u8 = null_mut();
            assert_eq!(
                AuditQuerySecurity(
                    DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION,
                    &mut queried,
                ),
                1
            );
            assert_eq!(IsValidSecurityDescriptor(queried), TRUE);
            let mut sacl_present = 0;
            let mut sacl_ptr: *mut u8 = null_mut();
            let mut sacl_def = 0;
            assert_eq!(
                GetSecurityDescriptorSacl(queried, &mut sacl_present, &mut sacl_ptr, &mut sacl_def),
                TRUE
            );
            assert_eq!(sacl_present, TRUE);
            assert!(!sacl_ptr.is_null());
            assert_eq!(IsValidAcl(sacl_ptr), TRUE);
            AuditFree(queried.cast());

            // Global SACL: initially NULL for "File" and "Key", rejects other names.
            let file_w = crate::strings::to_wide_z("File");
            let key_w = crate::strings::to_wide_z("Key");
            let bad_w = crate::strings::to_wide_z("Process");
            let mut out_acl: *mut u8 = 0x7777usize as *mut u8;
            assert_eq!(AuditQueryGlobalSaclW(file_w.as_ptr(), &mut out_acl), 1);
            assert!(out_acl.is_null());
            assert_eq!(AuditQueryGlobalSaclW(bad_w.as_ptr(), &mut out_acl), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Reject DACL ACE in Global SACL.
            assert_eq!(AuditSetGlobalSaclW(file_w.as_ptr(), new_dacl.as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Set valid audit SACL for "File" and query back (freed with LocalFree!).
            assert_eq!(AuditSetGlobalSaclW(file_w.as_ptr(), new_sacl.as_ptr()), 1);
            assert_eq!(AuditQueryGlobalSaclW(file_w.as_ptr(), &mut out_acl), 1);
            assert!(!out_acl.is_null());
            assert_eq!(IsValidAcl(out_acl), TRUE);
            assert_eq!(out_acl.add(4).cast::<u16>().read_unaligned(), 1); // 1 ACE
            assert!(LocalFree(out_acl.cast::<c_void>()).is_null());

            // "Key" remains independent (NULL).
            assert_eq!(AuditQueryGlobalSaclW(key_w.as_ptr(), &mut out_acl), 1);
            assert!(out_acl.is_null());

            // Passing NULL clears the "File" global SACL.
            assert_eq!(AuditSetGlobalSaclW(file_w.as_ptr(), null()), 1);
            assert_eq!(AuditQueryGlobalSaclW(file_w.as_ptr(), &mut out_acl), 1);
            assert!(out_acl.is_null());

            // Sanity check catalog interop: enumerate categories/subcategories & AuditFree.
            let mut cats: *mut u8 = null_mut();
            let mut cat_cnt = 0u32;
            assert_eq!(AuditEnumerateCategories(&mut cats, &mut cat_cnt), 1);
            let mut subs: *mut u8 = null_mut();
            let mut sub_cnt = 0u32;
            assert_eq!(
                AuditEnumerateSubCategories(null(), 1, &mut subs, &mut sub_cnt),
                1
            );
            assert_eq!((cat_cnt, sub_cnt), (9, 59));
            AuditFree(subs.cast());
            AuditFree(cats.cast());
        }
        reset_state_for_test();
    }
}
