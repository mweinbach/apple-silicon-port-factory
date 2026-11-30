// Ported from Wine 11.23 dlls/authz/ and include/authz.h (LGPL-2.1-or-later)

//! `authz.dll`: Windows Authorization API (`AuthzInitializeResourceManager`,
//! `AuthzFreeResourceManager`, `AuthzInitializeContextFromSid`,
//! `AuthzInitializeContextFromToken`, `AuthzInitializeContextFromAuthzContext`,
//! `AuthzFreeContext`, `AuthzAccessCheck`, `AuthzCachedAccessCheck`,
//! `AuthzGetInformationFromContext`, `AuthzAddSidsToContext`, and audit/event APIs).
//!
//! Performs real Windows Security Descriptor DACL evaluation (both absolute and
//! self-relative formats, Deny/Allow ACE ordering, `MAXIMUM_ALLOWED` resolution).

use crate::advapi32;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const DEFAULT_MAX_ACCESS: u32 = 0x001F_0FFF;

const SE_DACL_PRESENT: u16 = 0x0004;
const SE_SELF_RELATIVE: u16 = 0x8000;

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x00;
const ACCESS_DENIED_ACE_TYPE: u8 = 0x01;
const INHERIT_ONLY_ACE: u8 = 0x08;

const SE_GROUP_ENABLED: u32 = 0x0000_0004;

const AUTHZ_CONTEXT_INFO_USER_SID: u32 = 1;
const AUTHZ_CONTEXT_INFO_GROUPS_SIDS: u32 = 2;
const AUTHZ_CONTEXT_INFO_RESTRICTED_SIDS: u32 = 3;
const AUTHZ_CONTEXT_INFO_PRIVILEGES: u32 = 4;
const AUTHZ_CONTEXT_INFO_EXPIRATION_TIME: u32 = 5;
const AUTHZ_CONTEXT_INFO_IDENTIFIER: u32 = 7;

/// Win64 `AUTHZ_ACCESS_REQUEST` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AuthzAccessRequest {
    pub desired_access: u32,
    pub _pad0: u32,
    pub principal_self_sid: *const u8,
    pub object_type_list: *const c_void,
    pub object_type_list_length: u32,
    pub _pad1: u32,
    pub optional_arguments: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<AuthzAccessRequest>() == 40);

/// Win64 `AUTHZ_ACCESS_REPLY` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AuthzAccessReply {
    pub result_list_length: u32,
    pub _pad: u32,
    pub granted_access_mask: *mut u32,
    pub sacl_evaluation_results: *mut u32,
    pub error: *mut u32,
}
const _: () = assert!(std::mem::size_of::<AuthzAccessReply>() == 32);

/// Win64 `SID_AND_ATTRIBUTES` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct SidAndAttributes {
    sid: *const u8,
    attributes: u32,
    _pad: u32,
}
const _: () = assert!(std::mem::size_of::<SidAndAttributes>() == 16);

#[derive(Clone)]
struct ResourceManager {
    _flags: u32,
    _name: String,
}

#[derive(Clone)]
struct SidEntry {
    sid: Vec<u8>,
    attrs: u32,
}

#[derive(Clone)]
struct ClientContext {
    user_sid: Vec<u8>,
    groups: Vec<SidEntry>,
    restricted_sids: Vec<SidEntry>,
    expire_time: i64,
    identifier: u64,
}

struct CachedAccessResult {
    _granted: u32,
}

struct AuditEvent {
    _flags: u32,
}

static NEXT_AUTHZ_HANDLE: AtomicUsize = AtomicUsize::new(0x0A07_0001);

fn alloc_handle() -> HANDLE {
    NEXT_AUTHZ_HANDLE.fetch_add(1, Ordering::Relaxed) as HANDLE
}

fn resource_managers() -> &'static Mutex<HashMap<usize, ResourceManager>> {
    static MAP: OnceLock<Mutex<HashMap<usize, ResourceManager>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn client_contexts() -> &'static Mutex<HashMap<usize, ClientContext>> {
    static MAP: OnceLock<Mutex<HashMap<usize, ClientContext>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_results() -> &'static Mutex<HashMap<usize, CachedAccessResult>> {
    static MAP: OnceLock<Mutex<HashMap<usize, CachedAccessResult>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn audit_events() -> &'static Mutex<HashMap<usize, AuditEvent>> {
    static MAP: OnceLock<Mutex<HashMap<usize, AuditEvent>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn build_sid(authority: u8, subs: &[u32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + 4 * subs.len());
    v.push(1); // SID_REVISION
    v.push(subs.len() as u8);
    v.extend_from_slice(&[0, 0, 0, 0, 0, authority]);
    for &s in subs {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

fn default_groups() -> Vec<SidEntry> {
    vec![
        SidEntry { sid: build_sid(1, &[0]), attrs: SE_GROUP_ENABLED }, // Everyone (S-1-1-0)
        SidEntry { sid: build_sid(5, &[11]), attrs: SE_GROUP_ENABLED }, // Authenticated Users (S-1-5-11)
        SidEntry { sid: build_sid(5, &[32, 545]), attrs: SE_GROUP_ENABLED }, // BUILTIN\Users
        SidEntry { sid: build_sid(5, &[32, 544]), attrs: SE_GROUP_ENABLED }, // BUILTIN\Administrators
    ]
}

unsafe fn read_sid_bytes_bounded(sid: *const u8, max_bytes: usize) -> Option<Vec<u8>> {
    if sid.is_null() || max_bytes < 8 {
        return None;
    }
    let rev = std::ptr::read_unaligned(sid);
    let sub_count = std::ptr::read_unaligned(sid.add(1));
    if rev != 1 || sub_count > 15 {
        return None;
    }
    let len = 8 + 4 * (sub_count as usize);
    if len > max_bytes {
        return None;
    }
    let mut out = vec![0u8; len];
    std::ptr::copy_nonoverlapping(sid, out.as_mut_ptr(), len);
    Some(out)
}

unsafe fn read_sid_bytes(sid: *const u8) -> Option<Vec<u8>> {
    read_sid_bytes_bounded(sid, usize::MAX)
}

fn context_has_sid(ctx: &ClientContext, sid: &[u8]) -> bool {
    if ctx.user_sid == sid {
        return true;
    }
    ctx.groups.iter().any(|g| (g.attrs & SE_GROUP_ENABLED) != 0 && g.sid == sid)
}

/// Evaluate a Windows `SECURITY_DESCRIPTOR` (absolute or self-relative) against `ctx`.
/// Returns `(granted_mask, win32_error)`.
unsafe fn evaluate_security_descriptor(
    ctx: &ClientContext,
    sd: *const u8,
    desired_access: u32,
) -> (u32, u32) {
    let want_max = (desired_access & MAXIMUM_ALLOWED) != 0;
    let effective_desired = if want_max {
        DEFAULT_MAX_ACCESS
    } else if (desired_access & GENERIC_ALL) != 0 {
        (desired_access & !GENERIC_ALL) | DEFAULT_MAX_ACCESS
    } else {
        desired_access
    };

    if sd.is_null() {
        return (effective_desired, err::ERROR_SUCCESS);
    }

    let rev = std::ptr::read_unaligned(sd);
    if rev != 1 {
        return (0, err::ERROR_INVALID_PARAMETER);
    }
    let control = std::ptr::read_unaligned(sd.add(2) as *const u16);

    // No DACL present => full access granted (standard Windows semantics).
    if (control & SE_DACL_PRESENT) == 0 {
        return (effective_desired, err::ERROR_SUCCESS);
    }

    let dacl_ptr: *const u8 = if (control & SE_SELF_RELATIVE) != 0 {
        // SECURITY_DESCRIPTOR_RELATIVE: Revision(0), Sbz1(1), Control(2..4), Owner(4..8), Group(8..12), Sacl(12..16), Dacl(16..20)
        let dacl_off = std::ptr::read_unaligned(sd.add(16) as *const u32);
        if dacl_off == 0 {
            return (effective_desired, err::ERROR_SUCCESS);
        }
        sd.add(dacl_off as usize)
    } else {
        // SECURITY_DESCRIPTOR (Win64): Revision(0), Sbz1(1), Control(2..4), pad(4..8), Owner(8..16), Group(16..24), Sacl(24..32), Dacl(32..40)
        let p = std::ptr::read_unaligned(sd.add(32) as *const *const u8);
        if p.is_null() {
            return (effective_desired, err::ERROR_SUCCESS);
        }
        p
    };

    // ACL header (8 bytes): AclRevision(0), Sbz1(1), AclSize(2..4), AceCount(4..6), Sbz2(6..8)
    let acl_size = std::ptr::read_unaligned(dacl_ptr.add(2) as *const u16) as usize;
    let ace_count = std::ptr::read_unaligned(dacl_ptr.add(4) as *const u16) as usize;

    let mut allowed = 0u32;
    let mut denied = 0u32;
    let mut off = 8usize;

    for _ in 0..ace_count {
        if off + 8 > acl_size {
            break;
        }
        let ace = dacl_ptr.add(off);
        let ace_type = std::ptr::read_unaligned(ace);
        let ace_flags = std::ptr::read_unaligned(ace.add(1));
        let ace_size = std::ptr::read_unaligned(ace.add(2) as *const u16) as usize;
        // Minimum ACCESS_ALLOWED/DENIED ACE is 4-byte header + 4-byte mask + 8-byte SID header = 16 bytes.
        if ace_size < 16 || off + ace_size > acl_size {
            break;
        }
        off += ace_size;
        if (ace_flags & INHERIT_ONLY_ACE) != 0 {
            continue;
        }
        let mask = std::ptr::read_unaligned(ace.add(4) as *const u32);
        let Some(ace_sid) = read_sid_bytes_bounded(ace.add(8), ace_size - 8) else {
            continue;
        };
        if !context_has_sid(ctx, &ace_sid) {
            continue;
        }
        match ace_type {
            ACCESS_DENIED_ACE_TYPE => {
                denied |= mask & !allowed;
            }
            ACCESS_ALLOWED_ACE_TYPE => {
                allowed |= mask & !denied;
            }
            _ => {}
        }
    }

    if want_max {
        if allowed != 0 {
            (allowed, err::ERROR_SUCCESS)
        } else {
            (0, err::ERROR_ACCESS_DENIED)
        }
    } else if (allowed & effective_desired) == effective_desired && (denied & effective_desired) == 0 {
        (effective_desired, err::ERROR_SUCCESS)
    } else {
        (0, err::ERROR_ACCESS_DENIED)
    }
}

unsafe fn write_sid_groups(
    sids: &[SidEntry],
    buf: *mut u8,
    buf_len: u32,
    size_req: *mut u32,
) -> BOOL {
    let header_sz = 8 + sids.len() * 16; // DWORD GroupCount + 4 pad + N * SID_AND_ATTRIBUTES(16)
    let sid_bytes: usize = sids.iter().map(|s| s.sid.len()).sum();
    let need = (header_sz + sid_bytes) as u32;
    std::ptr::write_unaligned(size_req, need);
    if buf.is_null() || buf_len < need {
        return set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::write_bytes(buf, 0, need as usize);
    std::ptr::write_unaligned(buf as *mut u32, sids.len() as u32);
    let mut data_off = header_sz;
    for (i, entry) in sids.iter().enumerate() {
        let dst = buf.add(data_off);
        std::ptr::copy_nonoverlapping(entry.sid.as_ptr(), dst, entry.sid.len());
        let slot = buf.add(8 + i * 16);
        std::ptr::write_unaligned(slot as *mut usize, dst as usize);
        std::ptr::write_unaligned(slot.add(8) as *mut u32, entry.attrs);
        data_off += entry.sid.len();
    }
    TRUE
}

// ============================================================================
// Core Authorization API Exports (authz.spec)
// ============================================================================

pub unsafe extern "win64" fn AuthzInitializeResourceManager(
    flags: u32,
    _access_checker: *const c_void,
    _compute_dyn_groups: *const c_void,
    _free_dyn_groups: *const c_void,
    manager_name: LPCWSTR,
    ph_rm: *mut HANDLE,
) -> BOOL {
    if ph_rm.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let name = crate::strings::from_wide_opt(manager_name).unwrap_or_default();
    let h = alloc_handle();
    resource_managers()
        .lock()
        .unwrap()
        .insert(h as usize, ResourceManager { _flags: flags, _name: name });
    std::ptr::write_unaligned(ph_rm, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzFreeResourceManager(h_rm: HANDLE) -> BOOL {
    if resource_managers().lock().unwrap().remove(&(h_rm as usize)).is_some() {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE)
    }
}

pub unsafe extern "win64" fn AuthzInitializeContextFromSid(
    _flags: u32,
    user_sid: *const u8,
    h_rm: HANDLE,
    expire_time: *const i64,
    identifier: u64,
    _dynamic_group_args: *mut c_void,
    ph_ctx: *mut HANDLE,
) -> BOOL {
    if ph_ctx.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !resource_managers().lock().unwrap().contains_key(&(h_rm as usize)) {
        return set_err(err::ERROR_INVALID_HANDLE);
    }
    let Some(sid) = read_sid_bytes(user_sid) else {
        return set_err(err::ERROR_INVALID_PARAMETER);
    };
    let exp = if expire_time.is_null() { i64::MAX } else { std::ptr::read_unaligned(expire_time) };
    let h = alloc_handle();
    client_contexts().lock().unwrap().insert(
        h as usize,
        ClientContext {
            user_sid: sid,
            groups: default_groups(),
            restricted_sids: Vec::new(),
            expire_time: exp,
            identifier,
        },
    );
    std::ptr::write_unaligned(ph_ctx, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzInitializeContextFromToken(
    _flags: u32,
    token_handle: HANDLE,
    h_rm: HANDLE,
    expire_time: *const i64,
    identifier: u64,
    _dynamic_group_args: *mut c_void,
    ph_ctx: *mut HANDLE,
) -> BOOL {
    if ph_ctx.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !resource_managers().lock().unwrap().contains_key(&(h_rm as usize)) {
        return set_err(err::ERROR_INVALID_HANDLE);
    }
    if token_handle.is_null() {
        return set_err(err::ERROR_INVALID_HANDLE);
    }
    // Query TokenUser (class 1) from advapi32 to validate token and extract user SID.
    let mut need = 0u32;
    advapi32::GetTokenInformation(token_handle, 1, std::ptr::null_mut(), 0, &mut need);
    let user_sid = if need >= 24 {
        let mut buf = vec![0u8; need as usize];
        if advapi32::GetTokenInformation(token_handle, 1, buf.as_mut_ptr(), need, &mut need) == TRUE {
            let sid_ptr = std::ptr::read_unaligned(buf.as_ptr() as *const *const u8);
            read_sid_bytes(sid_ptr).unwrap_or_else(|| build_sid(5, &[21, 0, 0, 0, 1000]))
        } else {
            return set_err(err::ERROR_INVALID_HANDLE);
        }
    } else {
        return set_err(err::ERROR_INVALID_HANDLE);
    };

    let exp = if expire_time.is_null() { i64::MAX } else { std::ptr::read_unaligned(expire_time) };
    let h = alloc_handle();
    client_contexts().lock().unwrap().insert(
        h as usize,
        ClientContext {
            user_sid,
            groups: default_groups(),
            restricted_sids: Vec::new(),
            expire_time: exp,
            identifier,
        },
    );
    std::ptr::write_unaligned(ph_ctx, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzInitializeContextFromAuthzContext(
    _flags: u32,
    h_existing: HANDLE,
    expire_time: *const i64,
    identifier: u64,
    _dynamic_group_args: *mut c_void,
    ph_new: *mut HANDLE,
) -> BOOL {
    if ph_new.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut map = client_contexts().lock().unwrap();
    let Some(mut cloned) = map.get(&(h_existing as usize)).cloned() else {
        return set_err(err::ERROR_INVALID_HANDLE);
    };
    if !expire_time.is_null() {
        cloned.expire_time = std::ptr::read_unaligned(expire_time);
    }
    cloned.identifier = identifier;
    let h = alloc_handle();
    map.insert(h as usize, cloned);
    std::ptr::write_unaligned(ph_new, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzFreeContext(h_ctx: HANDLE) -> BOOL {
    if client_contexts().lock().unwrap().remove(&(h_ctx as usize)).is_some() {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE)
    }
}

pub unsafe extern "win64" fn AuthzAddSidsToContext(
    h_ctx: HANDLE,
    sids: *const c_void,
    sid_count: u32,
    restricted_sids: *const c_void,
    restricted_count: u32,
    ph_new_ctx: *mut HANDLE,
) -> BOOL {
    if ph_new_ctx.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if (sid_count > 0 && sids.is_null()) || (restricted_count > 0 && restricted_sids.is_null()) {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut ctx = {
        let map = client_contexts().lock().unwrap();
        let Some(orig) = map.get(&(h_ctx as usize)) else {
            return set_err(err::ERROR_INVALID_HANDLE);
        };
        orig.clone()
    };
    for i in 0..(sid_count as usize) {
        let entry = std::ptr::read_unaligned((sids as *const SidAndAttributes).add(i));
        let Some(bytes) = read_sid_bytes(entry.sid) else {
            return set_err(err::ERROR_INVALID_PARAMETER);
        };
        ctx.groups.push(SidEntry {
            sid: bytes,
            attrs: if entry.attributes == 0 { SE_GROUP_ENABLED } else { entry.attributes },
        });
    }
    for i in 0..(restricted_count as usize) {
        let entry = std::ptr::read_unaligned((restricted_sids as *const SidAndAttributes).add(i));
        let Some(bytes) = read_sid_bytes(entry.sid) else {
            return set_err(err::ERROR_INVALID_PARAMETER);
        };
        ctx.restricted_sids.push(SidEntry { sid: bytes, attrs: entry.attributes });
    }
    let h = alloc_handle();
    client_contexts().lock().unwrap().insert(h as usize, ctx);
    std::ptr::write_unaligned(ph_new_ctx, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzGetInformationFromContext(
    h_ctx: HANDLE,
    info_class: u32,
    buf_size: u32,
    p_size_required: *mut u32,
    buffer: *mut u8,
) -> BOOL {
    if p_size_required.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let map = client_contexts().lock().unwrap();
    let Some(ctx) = map.get(&(h_ctx as usize)) else {
        return set_err(err::ERROR_INVALID_HANDLE);
    };
    match info_class {
        AUTHZ_CONTEXT_INFO_USER_SID => {
            let need = (16 + ctx.user_sid.len()) as u32;
            std::ptr::write_unaligned(p_size_required, need);
            if buffer.is_null() || buf_size < need {
                return set_err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            std::ptr::write_bytes(buffer, 0, need as usize);
            let dst = buffer.add(16);
            std::ptr::copy_nonoverlapping(ctx.user_sid.as_ptr(), dst, ctx.user_sid.len());
            std::ptr::write_unaligned(buffer as *mut usize, dst as usize);
            TRUE
        }
        AUTHZ_CONTEXT_INFO_GROUPS_SIDS => write_sid_groups(&ctx.groups, buffer, buf_size, p_size_required),
        AUTHZ_CONTEXT_INFO_RESTRICTED_SIDS => {
            write_sid_groups(&ctx.restricted_sids, buffer, buf_size, p_size_required)
        }
        AUTHZ_CONTEXT_INFO_PRIVILEGES => {
            let need = 4u32;
            std::ptr::write_unaligned(p_size_required, need);
            if buffer.is_null() || buf_size < need {
                return set_err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            std::ptr::write_unaligned(buffer as *mut u32, 0);
            TRUE
        }
        AUTHZ_CONTEXT_INFO_EXPIRATION_TIME => {
            let need = 8u32;
            std::ptr::write_unaligned(p_size_required, need);
            if buffer.is_null() || buf_size < need {
                return set_err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            std::ptr::write_unaligned(buffer as *mut i64, ctx.expire_time);
            TRUE
        }
        AUTHZ_CONTEXT_INFO_IDENTIFIER => {
            let need = 8u32;
            std::ptr::write_unaligned(p_size_required, need);
            if buffer.is_null() || buf_size < need {
                return set_err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            std::ptr::write_unaligned(buffer as *mut u64, ctx.identifier);
            TRUE
        }
        _ => set_err(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn AuthzAccessCheck(
    _flags: u32,
    h_ctx: HANDLE,
    p_request: *const AuthzAccessRequest,
    _h_audit: HANDLE,
    p_sd: *const u8,
    _opt_sd_array: *const *const u8,
    _opt_sd_count: u32,
    p_reply: *mut AuthzAccessReply,
    ph_access_check_results: *mut HANDLE,
) -> BOOL {
    if p_request.is_null() || p_reply.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let ctx = {
        let map = client_contexts().lock().unwrap();
        let Some(c) = map.get(&(h_ctx as usize)) else {
            return set_err(err::ERROR_INVALID_HANDLE);
        };
        c.clone()
    };
    let req = std::ptr::read_unaligned(p_request);
    let reply = std::ptr::read_unaligned(p_reply);
    if reply.result_list_length == 0
        || reply.granted_access_mask.is_null()
        || reply.error.is_null()
    {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let (granted, status_err) = evaluate_security_descriptor(&ctx, p_sd, req.desired_access);
    for i in 0..(reply.result_list_length as usize) {
        std::ptr::write_unaligned(reply.granted_access_mask.add(i), granted);
        std::ptr::write_unaligned(reply.error.add(i), status_err);
        if !reply.sacl_evaluation_results.is_null() {
            std::ptr::write_unaligned(reply.sacl_evaluation_results.add(i), 0);
        }
    }
    if !ph_access_check_results.is_null() {
        let h = alloc_handle();
        cached_results()
            .lock()
            .unwrap()
            .insert(h as usize, CachedAccessResult { _granted: granted });
        std::ptr::write_unaligned(ph_access_check_results, h);
    }
    TRUE
}

pub unsafe extern "win64" fn AuthzCachedAccessCheck(
    flags: u32,
    h_access_check_results: HANDLE,
    p_request: *const AuthzAccessRequest,
    h_audit: HANDLE,
    p_reply: *mut AuthzAccessReply,
) -> BOOL {
    if p_request.is_null() || p_reply.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let cached = {
        let map = cached_results().lock().unwrap();
        let Some(r) = map.get(&(h_access_check_results as usize)) else {
            return set_err(err::ERROR_INVALID_HANDLE);
        };
        r._granted
    };
    let _ = (flags, h_audit);
    let reply = std::ptr::read_unaligned(p_reply);
    if reply.result_list_length == 0
        || reply.granted_access_mask.is_null()
        || reply.error.is_null()
    {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let req = std::ptr::read_unaligned(p_request);
    let ok = (req.desired_access & MAXIMUM_ALLOWED) != 0
        || (cached & req.desired_access) == req.desired_access;
    for i in 0..(reply.result_list_length as usize) {
        std::ptr::write_unaligned(reply.granted_access_mask.add(i), if ok { cached } else { 0 });
        std::ptr::write_unaligned(
            reply.error.add(i),
            if ok { err::ERROR_SUCCESS } else { err::ERROR_ACCESS_DENIED },
        );
    }
    TRUE
}

pub unsafe extern "win64" fn AuthzFreeHandle(h_access_check_results: HANDLE) -> BOOL {
    if cached_results().lock().unwrap().remove(&(h_access_check_results as usize)).is_some() {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE)
    }
}

pub unsafe extern "win64" fn AuthzInitializeObjectAccessAuditEvent(
    flags: u32,
    _h_audit_event_type: HANDLE,
    _sz_operation_type: LPCWSTR,
    _sz_object_type: LPCWSTR,
    _sz_object_name: LPCWSTR,
    _sz_additional_info: LPCWSTR,
    ph_audit_event: *mut HANDLE,
    _dw_additional_parameter_count: u32,
) -> BOOL {
    if ph_audit_event.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let h = alloc_handle();
    audit_events().lock().unwrap().insert(h as usize, AuditEvent { _flags: flags });
    std::ptr::write_unaligned(ph_audit_event, h);
    TRUE
}

pub unsafe extern "win64" fn AuthzInitializeObjectAccessAuditEvent2(
    flags: u32,
    h_audit_event_type: HANDLE,
    sz_operation_type: LPCWSTR,
    sz_object_type: LPCWSTR,
    sz_object_name: LPCWSTR,
    sz_additional_info: LPCWSTR,
    _sz_additional_info2: LPCWSTR,
    ph_audit_event: *mut HANDLE,
    dw_additional_parameter_count: u32,
) -> BOOL {
    AuthzInitializeObjectAccessAuditEvent(
        flags,
        h_audit_event_type,
        sz_operation_type,
        sz_object_type,
        sz_object_name,
        sz_additional_info,
        ph_audit_event,
        dw_additional_parameter_count,
    )
}

pub unsafe extern "win64" fn AuthzFreeAuditEvent(h_audit_event: HANDLE) -> BOOL {
    if audit_events().lock().unwrap().remove(&(h_audit_event as usize)).is_some() {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_HANDLE)
    }
}

pub unsafe extern "win64" fn AuthzEvaluateSacl(
    _h_ctx: HANDLE,
    _p_request: *const AuthzAccessRequest,
    _p_sacl: *const c_void,
    _granted: u32,
    _access_granted: BOOL,
    pb_generate_audit: *mut BOOL,
) -> BOOL {
    if !pb_generate_audit.is_null() {
        std::ptr::write_unaligned(pb_generate_audit, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn AuthzInstallSecurityEventSource(
    _flags: u32,
    registration: *const c_void,
) -> BOOL {
    if registration.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthzUninstallSecurityEventSource(
    _flags: u32,
    _sz_event_source_name: LPCWSTR,
) -> BOOL {
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthzRegisterSecurityEventSource(
    _flags: u32,
    _sz_event_source_name: LPCWSTR,
    _ph_event_provider: *mut HANDLE,
) -> BOOL {
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthzUnregisterSecurityEventSource(
    _flags: u32,
    _ph_event_provider: *mut HANDLE,
) -> BOOL {
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthzEnumerateSecurityEventSources(
    _flags: u32,
    _buffer: *mut c_void,
    _pdw_count: *mut u32,
    _pdw_length: *mut u32,
) -> BOOL {
    set_err(err::ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn AuthzOpenObjectAudit(
    _flags: u32,
    _h_ctx: HANDLE,
    _p_request: *const AuthzAccessRequest,
    _h_audit: HANDLE,
    _p_sd: *const c_void,
    _opt_sd: *const *const c_void,
    _opt_sd_count: u32,
    _p_reply: *const AuthzAccessReply,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn AuthzReportSecurityEvent() -> BOOL {
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthzReportSecurityEventFromParams(
    _flags: u32,
    _h_event_provider: HANDLE,
    _audit_id: u32,
    _p_user_sid: *const c_void,
    _p_params: *const c_void,
) -> BOOL {
    set_err(err::ERROR_CALL_NOT_IMPLEMENTED)
}

pub unsafe extern "win64" fn AuthziCheckContextMembership(
    h_ctx: HANDLE,
    _flags: u32,
    p_sid: *const u8,
    pf_is_member: *mut BOOL,
) -> BOOL {
    if pf_is_member.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let Some(sid) = read_sid_bytes(p_sid) else {
        return set_err(err::ERROR_INVALID_PARAMETER);
    };
    let map = client_contexts().lock().unwrap();
    let Some(ctx) = map.get(&(h_ctx as usize)) else {
        return set_err(err::ERROR_INVALID_HANDLE);
    };
    std::ptr::write_unaligned(pf_is_member, if context_has_sid(ctx, &sid) { TRUE } else { FALSE });
    TRUE
}

pub unsafe extern "win64" fn AuthziInitializeContextFromSid(
    flags: u32,
    user_sid: *const u8,
    h_rm: HANDLE,
    expire_time: *const i64,
    identifier: u64,
    dynamic_group_args: *mut c_void,
    ph_ctx: *mut HANDLE,
) -> BOOL {
    AuthzInitializeContextFromSid(flags, user_sid, h_rm, expire_time, identifier, dynamic_group_args, ph_ctx)
}

pub unsafe extern "win64" fn AuthziAllocateAuditParams() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziFreeAuditEventType() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziFreeAuditParams() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziFreeAuditQueue() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziGenerateAdminAlertAuditW() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditEvent() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditEventType() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditParams() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditParamsFromArray() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditParamsWithRM() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziInitializeAuditQueue() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziLogAuditEvent() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziModifyAuditEvent() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziModifyAuditEvent2() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziModifyAuditEventType() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziModifyAuditQueue() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn AuthziSourceAudit() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }

#[cfg(test)]
mod tests {
    use super::*;

    fn build_self_relative_sd_with_dacl(aces: &[(u8, u32, &[u8])]) -> Vec<u8> {
        let mut acl = vec![2u8, 0, 0, 0, 0, 0, 0, 0]; // ACL_REVISION = 2
        for &(ace_type, mask, sid) in aces {
            let ace_sz = (8 + sid.len()) as u16;
            acl.push(ace_type);
            acl.push(0); // flags
            acl.extend_from_slice(&ace_sz.to_le_bytes());
            acl.extend_from_slice(&mask.to_le_bytes());
            acl.extend_from_slice(sid);
        }
        let acl_len = acl.len() as u16;
        acl[2..4].copy_from_slice(&acl_len.to_le_bytes());
        acl[4..6].copy_from_slice(&(aces.len() as u16).to_le_bytes());

        let mut sd = vec![0u8; 20 + acl.len()];
        sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
        let ctrl: u16 = SE_SELF_RELATIVE | SE_DACL_PRESENT;
        sd[2..4].copy_from_slice(&ctrl.to_le_bytes());
        sd[16..20].copy_from_slice(&20u32.to_le_bytes()); // Dacl offset
        sd[20..].copy_from_slice(&acl);
        sd
    }

    #[test]
    fn authz_context_sid_dacl_access_check_and_info() {
        unsafe {
            let mut h_rm: HANDLE = std::ptr::null_mut();
            assert_eq!(
                AuthzInitializeResourceManager(
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_rm,
                ),
                TRUE
            );

            let user_sid = build_sid(5, &[21, 100, 200, 300, 1001]);
            let extra_sid = build_sid(5, &[21, 100, 200, 300, 2002]);
            let mut h_ctx: HANDLE = std::ptr::null_mut();
            assert_eq!(
                AuthzInitializeContextFromSid(
                    0,
                    user_sid.as_ptr(),
                    h_rm,
                    std::ptr::null(),
                    0x1234_5678,
                    std::ptr::null_mut(),
                    &mut h_ctx,
                ),
                TRUE
            );

            // Query User SID & Identifier
            let mut need = 0u32;
            assert_eq!(
                AuthzGetInformationFromContext(h_ctx, AUTHZ_CONTEXT_INFO_USER_SID, 0, &mut need, std::ptr::null_mut()),
                FALSE
            );
            assert!(need >= 16 + user_sid.len() as u32);
            let mut buf = vec![0u8; need as usize];
            assert_eq!(
                AuthzGetInformationFromContext(h_ctx, AUTHZ_CONTEXT_INFO_USER_SID, need, &mut need, buf.as_mut_ptr()),
                TRUE
            );
            let mut id_out = 0u64;
            let mut id_sz = 0u32;
            assert_eq!(
                AuthzGetInformationFromContext(h_ctx, AUTHZ_CONTEXT_INFO_IDENTIFIER, 8, &mut id_sz, &mut id_out as *mut u64 as *mut u8),
                TRUE
            );
            assert_eq!(id_out, 0x1234_5678);

            // Add extra SID into derived context
            let saa = SidAndAttributes { sid: extra_sid.as_ptr(), attributes: SE_GROUP_ENABLED, _pad: 0 };
            let mut h_ctx2: HANDLE = std::ptr::null_mut();
            assert_eq!(
                AuthzAddSidsToContext(h_ctx, &saa as *const _ as *const c_void, 1, std::ptr::null(), 0, &mut h_ctx2),
                TRUE
            );

            // DACL: Deny 0x0002 to user_sid, Allow 0x0003 to extra_sid -> only 0x0001 allowed
            let sd = build_self_relative_sd_with_dacl(&[
                (ACCESS_DENIED_ACE_TYPE, 0x0002, &user_sid),
                (ACCESS_ALLOWED_ACE_TYPE, 0x0003, &extra_sid),
            ]);
            let req_read = AuthzAccessRequest {
                desired_access: 0x0001,
                _pad0: 0,
                principal_self_sid: std::ptr::null(),
                object_type_list: std::ptr::null(),
                object_type_list_length: 0,
                _pad1: 0,
                optional_arguments: std::ptr::null_mut(),
            };
            let mut granted = 0u32;
            let mut err_out = 999u32;
            let mut reply = AuthzAccessReply {
                result_list_length: 1,
                _pad: 0,
                granted_access_mask: &mut granted,
                sacl_evaluation_results: std::ptr::null_mut(),
                error: &mut err_out,
            };
            let mut h_res: HANDLE = std::ptr::null_mut();
            assert_eq!(
                AuthzAccessCheck(0, h_ctx2, &req_read, std::ptr::null_mut(), sd.as_ptr(), std::ptr::null(), 0, &mut reply, &mut h_res),
                TRUE
            );
            assert_eq!(err_out, err::ERROR_SUCCESS);
            assert_eq!(granted, 0x0001);

            // Denied bit 0x0002 must fail with ERROR_ACCESS_DENIED
            let req_write = AuthzAccessRequest { desired_access: 0x0002, ..req_read };
            assert_eq!(
                AuthzAccessCheck(0, h_ctx2, &req_write, std::ptr::null_mut(), sd.as_ptr(), std::ptr::null(), 0, &mut reply, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(err_out, err::ERROR_ACCESS_DENIED);
            assert_eq!(granted, 0);

            // Truncated ACEs (ace_size = 12, or ace_size = 16 with sub_count = 5) must be skipped safely
            let mut trunc_sd = vec![0u8; 20];
            trunc_sd[0] = 1;
            trunc_sd[2..4].copy_from_slice(&(SE_DACL_PRESENT | SE_SELF_RELATIVE).to_le_bytes());
            trunc_sd[16..20].copy_from_slice(&20u32.to_le_bytes());
            // ACL header (8) + 16-byte ACE whose SID claims sub_count = 5 (needs 28 bytes) + 12-byte truncated ACE
            let acl_total = (8 + 16 + 12) as u16;
            trunc_sd.extend_from_slice(&[2, 0]);
            trunc_sd.extend_from_slice(&acl_total.to_le_bytes());
            trunc_sd.extend_from_slice(&2u16.to_le_bytes());
            trunc_sd.extend_from_slice(&[0, 0]);
            // ACE 1: size 16, valid rev=1 but sub_count=5 exceeds remaining 8 bytes
            trunc_sd.extend_from_slice(&[ACCESS_ALLOWED_ACE_TYPE, 0]);
            trunc_sd.extend_from_slice(&16u16.to_le_bytes());
            trunc_sd.extend_from_slice(&0xFFFFu32.to_le_bytes());
            trunc_sd.extend_from_slice(&[1, 5, 0, 0, 0, 0, 0, 5]);
            // ACE 2: truncated size 12 (< 16)
            trunc_sd.extend_from_slice(&[ACCESS_ALLOWED_ACE_TYPE, 0]);
            trunc_sd.extend_from_slice(&12u16.to_le_bytes());
            trunc_sd.extend_from_slice(&0xFFFFu32.to_le_bytes());
            trunc_sd.extend_from_slice(&[1, 0, 0, 0]);

            assert_eq!(
                AuthzAccessCheck(0, h_ctx2, &req_read, std::ptr::null_mut(), trunc_sd.as_ptr(), std::ptr::null(), 0, &mut reply, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(err_out, err::ERROR_ACCESS_DENIED);
            assert_eq!(granted, 0);

            assert_eq!(AuthzFreeHandle(h_res), TRUE);
            assert_eq!(AuthzFreeContext(h_ctx2), TRUE);
            assert_eq!(AuthzFreeContext(h_ctx), TRUE);
            assert_eq!(AuthzFreeResourceManager(h_rm), TRUE);
        }
    }
}
