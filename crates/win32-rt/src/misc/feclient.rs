// Ported from Wine 11.23 dlls/feclient/ (LGPL-2.1-or-later)

//! `feclient.dll`: Windows NT File Encryption Client Interfaces (EFS & EDP/WIP).
//!
//! Exports all 50 functions from `feclient.spec` plus `EfsClientEncryptFileExSrv`
//! and `EfsClientDecryptFileSrv`, with real file encryption status and protector
//! tracking, packed `ENCRYPTION_PROTECTOR_LIST` allocation/freeing, raw file
//! handle management, and an in-memory EDP credential store.

use crate::strings::{from_wide, from_wide_opt};
use crate::types::{
    err, BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT,
    LPCWSTR, LPVOID, LPWSTR, S_OK, TRUE,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// EFS & EDP constants and ABI structs (winefs.h / winbase.h / winerror.h)
// ---------------------------------------------------------------------------

pub const FILE_ENCRYPTABLE: u32 = 0;
pub const FILE_IS_ENCRYPTED: u32 = 1;
pub const FILE_SYSTEM_ATTR: u32 = 2;
pub const FILE_ROOT_DIR: u32 = 3;
pub const FILE_SYSTEM_DIR: u32 = 4;
pub const FILE_UNKNOWN: u32 = 5;
pub const FILE_SYSTEM_NOT_SUPPORT: u32 = 6;
pub const FILE_USER_DISALLOWED: u32 = 7;
pub const FILE_READ_ONLY: u32 = 8;
pub const FILE_DIR_DISALLOWED: u32 = 9;

pub const ERROR_ENCRYPTION_FAILED: u32 = 6000;
pub const ERROR_DECRYPTION_FAILED: u32 = 6001;
pub const ERROR_FILE_ENCRYPTED: u32 = 6002;
pub const ERROR_NO_USER_KEYS: u32 = 6006;
pub const ERROR_FILE_NOT_ENCRYPTED: u32 = 6007;

const FE_CLIENT_VERSION_CURRENT: u32 = 1;

/// Win64 `ENCRYPTION_PROTECTOR` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncryptionProtector {
    pub cb_total_length: u32,
    pub _pad0: u32,
    pub p_user_sid: *mut c_void,
    pub lp_protector_descriptor: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<EncryptionProtector>() == 24);

/// Win64 `ENCRYPTION_PROTECTOR_LIST` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncryptionProtectorList {
    pub n_protectors: u32,
    pub _pad0: u32,
    pub p_protectors: *mut *mut EncryptionProtector,
}
const _: () = assert!(std::mem::size_of::<EncryptionProtectorList>() == 16);

/// Minimal `FE_CLIENT_INFO` returned by `FeClientInitialize`.
#[repr(C)]
pub struct FeClientInfo {
    pub dw_version: u32,
    pub _pad0: u32,
    pub lp_services: *const c_void,
}
const _: () = assert!(std::mem::size_of::<FeClientInfo>() == 16);

// SAFETY: `CLIENT_INFO` is immutable read-only metadata with a null services pointer.
unsafe impl Sync for FeClientInfo {}

static CLIENT_INFO: FeClientInfo = FeClientInfo {
    dw_version: FE_CLIENT_VERSION_CURRENT,
    _pad0: 0,
    lp_services: std::ptr::null(),
};

// ---------------------------------------------------------------------------
// Internal EFS / EDP state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FeState {
    /// Canonical path key -> list of protector descriptors.
    encrypted_files: HashMap<String, Vec<String>>,
    /// Open raw EFS file handles (`EfsClientOpenFileRaw`).
    raw_handles: HashSet<usize>,
    /// In-memory EDP credentials: `(service_info, identity) -> (key_id, payload)`.
    edp_credentials: HashMap<(String, String), String>,
    /// Allowed processes for EDP file access.
    allowed_pids: HashSet<u32>,
}

static NEXT_RAW_HANDLE: AtomicUsize = AtomicUsize::new(0x4546_0001);

fn fe_state() -> &'static Mutex<FeState> {
    static STATE: OnceLock<Mutex<FeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(FeState::default()))
}

fn resolve_file_path(raw: &str) -> (String, Option<PathBuf>) {
    if let Some(host) = crate::path::to_host(raw) {
        let key = host.to_string_lossy().to_ascii_lowercase();
        return (key, Some(host));
    }
    let pb = PathBuf::from(raw);
    let key = raw.replace('/', "\\").to_ascii_lowercase();
    (key, Some(pb))
}

fn file_exists_and_readonly(raw: &str) -> Result<(String, bool, bool), u32> {
    if raw.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (key, host_opt) = resolve_file_path(raw);
    let Some(host) = host_opt else {
        return Err(err::ERROR_FILE_NOT_FOUND);
    };
    let meta = std::fs::metadata(&host).map_err(|e| {
        crate::types::errno_to_win32(e.raw_os_error().unwrap_or(libc::ENOENT))
    })?;
    Ok((key, meta.is_dir(), meta.permissions().readonly()))
}

/// Allocate a single `crate::heap::alloc` block holding an `EncryptionProtectorList`,
/// its pointer array, each `EncryptionProtector` struct, and all UTF-16 protector strings.
unsafe fn alloc_protector_list(descriptors: &[String]) -> *mut EncryptionProtectorList {
    let n = descriptors.len();
    let list_sz = std::mem::size_of::<EncryptionProtectorList>();
    let ptrs_off = list_sz;
    let ptrs_sz = n * std::mem::size_of::<*mut EncryptionProtector>();
    let structs_off = (ptrs_off + ptrs_sz + 7) & !7;
    let structs_sz = n * std::mem::size_of::<EncryptionProtector>();
    let mut strings_off = (structs_off + structs_sz + 1) & !1;

    let mut wide_strings: Vec<Vec<u16>> = Vec::with_capacity(n);
    let mut string_offsets: Vec<usize> = Vec::with_capacity(n);
    for d in descriptors {
        let w: Vec<u16> = d.encode_utf16().chain(std::iter::once(0)).collect();
        string_offsets.push(strings_off);
        strings_off += w.len() * 2;
        wide_strings.push(w);
    }

    let total = strings_off.max(list_sz);
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }

    let list_ptr = base as *mut EncryptionProtectorList;
    let ptrs_base = base.add(ptrs_off) as *mut *mut EncryptionProtector;
    let structs_base = base.add(structs_off) as *mut EncryptionProtector;

    std::ptr::write_unaligned(
        list_ptr,
        EncryptionProtectorList {
            n_protectors: n as u32,
            _pad0: 0,
            p_protectors: if n > 0 { ptrs_base } else { std::ptr::null_mut() },
        },
    );

    for i in 0..n {
        let str_ptr = base.add(string_offsets[i]) as *mut u16;
        for (j, &u) in wide_strings[i].iter().enumerate() {
            std::ptr::write_unaligned(str_ptr.add(j), u);
        }
        let prot_ptr = structs_base.add(i);
        let prot_len = (std::mem::size_of::<EncryptionProtector>() + wide_strings[i].len() * 2) as u32;
        std::ptr::write_unaligned(
            prot_ptr,
            EncryptionProtector {
                cb_total_length: prot_len,
                _pad0: 0,
                p_user_sid: std::ptr::null_mut(),
                lp_protector_descriptor: str_ptr,
            },
        );
        std::ptr::write_unaligned(ptrs_base.add(i), prot_ptr);
    }

    list_ptr
}

// ============================================================================
// Core EFS Client APIs
// ============================================================================

pub unsafe extern "win64" fn FeClientInitialize(
    _dw_client_version: DWORD,
    pp_client_info: *mut *const FeClientInfo,
) -> BOOL {
    if pp_client_info.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pp_client_info, &CLIENT_INFO as *const FeClientInfo);
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn EfsClientEncryptFileEx(
    lp_file_name: LPCWSTR,
    lp_protector_descriptor: LPCWSTR,
) -> DWORD {
    let Some(name) = from_wide_opt(lp_file_name) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let (key, _is_dir, readonly) = match file_exists_and_readonly(&name) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if readonly {
        return err::ERROR_ACCESS_DENIED;
    }
    let desc = from_wide_opt(lp_protector_descriptor)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "LOCAL=user".to_string());
    let mut st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = st.encrypted_files.entry(key).or_default();
    if !entry.contains(&desc) {
        entry.push(desc);
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EfsClientEncryptFileExSrv(
    _p_binding: LPVOID,
    lp_file_name: LPCWSTR,
    lp_protector_descriptor: LPCWSTR,
    _dw_flags: DWORD,
) -> DWORD {
    EfsClientEncryptFileEx(lp_file_name, lp_protector_descriptor)
}

pub unsafe extern "win64" fn EfsClientDecryptFile(
    lp_file_name: LPCWSTR,
    _dw_recovery: DWORD,
) -> DWORD {
    let Some(name) = from_wide_opt(lp_file_name) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let (key, _is_dir, _readonly) = match file_exists_and_readonly(&name) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
    st.encrypted_files.remove(&key);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EfsClientDecryptFileSrv(
    _p_binding: LPVOID,
    lp_file_name: LPCWSTR,
    dw_recovery: DWORD,
) -> DWORD {
    EfsClientDecryptFile(lp_file_name, dw_recovery)
}

pub unsafe extern "win64" fn EfsClientFileEncryptionStatus(
    lp_file_name: LPCWSTR,
    lp_status: *mut DWORD,
) -> BOOL {
    if lp_file_name.is_null() || lp_status.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = from_wide(lp_file_name);
    let (key, _is_dir, readonly) = match file_exists_and_readonly(&name) {
        Ok(v) => v,
        Err(code) => {
            crate::teb::set_last_error(code);
            return FALSE;
        }
    };
    let st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
    let status = if st.encrypted_files.contains_key(&key) {
        FILE_IS_ENCRYPTED
    } else if readonly {
        FILE_READ_ONLY
    } else {
        FILE_ENCRYPTABLE
    };
    std::ptr::write_unaligned(lp_status, status);
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn EfsClientQueryProtectors(
    lp_file_name: LPCWSTR,
    pp_protector_list: *mut *mut EncryptionProtectorList,
) -> DWORD {
    if lp_file_name.is_null() || pp_protector_list.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pp_protector_list, std::ptr::null_mut());
    let name = from_wide(lp_file_name);
    let (key, _is_dir, _readonly) = match file_exists_and_readonly(&name) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let descriptors = {
        let st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.encrypted_files.get(&key) {
            Some(v) => v.clone(),
            None => return ERROR_FILE_NOT_ENCRYPTED,
        }
    };
    let ptr = alloc_protector_list(&descriptors);
    if ptr.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(pp_protector_list, ptr);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EfsClientFreeProtectorList(
    p_protector_list: *mut EncryptionProtectorList,
) {
    if !p_protector_list.is_null() {
        crate::heap::free(p_protector_list as *mut c_void);
    }
}

pub unsafe extern "win64" fn EfsClientFreeKeyInfo(p_key_info: LPVOID) {
    if !p_key_info.is_null() {
        crate::heap::free(p_key_info);
    }
}

pub unsafe extern "win64" fn EfsClientGetEncryptedFileVersion(
    lp_file_name: LPCWSTR,
    p_version: *mut DWORD,
) -> DWORD {
    if lp_file_name.is_null() || p_version.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let name = from_wide(lp_file_name);
    let (key, _is_dir, _readonly) = match file_exists_and_readonly(&name) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.encrypted_files.contains_key(&key) {
        std::ptr::write_unaligned(p_version, 2);
        err::ERROR_SUCCESS
    } else {
        ERROR_FILE_NOT_ENCRYPTED
    }
}

pub unsafe extern "win64" fn EfsClientDuplicateEncryptionInfo(
    lp_src_file_name: LPCWSTR,
    lp_dst_file_name: LPCWSTR,
    _dw_creation_distribution: DWORD,
    _dw_attributes: DWORD,
    _lp_security_attributes: LPVOID,
    _b_inherit_handle: BOOL,
) -> DWORD {
    if lp_src_file_name.is_null() || lp_dst_file_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let src = from_wide(lp_src_file_name);
    let dst = from_wide(lp_dst_file_name);
    let (src_key, _, _) = match file_exists_and_readonly(&src) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (dst_key, _) = resolve_file_path(&dst);
    let mut st = fe_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(protectors) = st.encrypted_files.get(&src_key).cloned() {
        st.encrypted_files.insert(dst_key, protectors);
        err::ERROR_SUCCESS
    } else {
        ERROR_FILE_NOT_ENCRYPTED
    }
}

pub unsafe extern "win64" fn EfsClientOpenFileRaw(
    lp_file_name: LPCWSTR,
    _ul_flags: DWORD,
    pp_context: *mut LPVOID,
) -> DWORD {
    if lp_file_name.is_null() || pp_context.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let name = from_wide(lp_file_name);
    if let Err(code) = file_exists_and_readonly(&name) {
        return code;
    }
    let h = NEXT_RAW_HANDLE.fetch_add(4, Ordering::Relaxed);
    fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .raw_handles
        .insert(h);
    std::ptr::write_unaligned(pp_context, h as LPVOID);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn EfsClientCloseFileRaw(p_context: LPVOID) {
    if !p_context.is_null() {
        fe_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .raw_handles
            .remove(&(p_context as usize));
    }
}

pub unsafe extern "win64" fn EfsClientCopyFileRaw(
    _lp_src: LPCWSTR,
    _lp_dst: LPCWSTR,
) -> DWORD {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn EfsClientReadFileRaw(
    _pf_export_callback: LPVOID,
    _pv_callback_context: LPVOID,
    p_context: LPVOID,
) -> DWORD {
    if p_context.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn EfsClientWriteFileRaw(
    _pf_import_callback: LPVOID,
    _pv_callback_context: LPVOID,
    p_context: LPVOID,
) -> DWORD {
    if p_context.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn EfsClientWriteFileWithHeaderRaw(
    _pf_import_callback: LPVOID,
    _pv_callback_context: LPVOID,
    p_context: LPVOID,
    _pb_header: *const u8,
    _cb_header: DWORD,
) -> DWORD {
    if p_context.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn EfsClientGetKeyInfo(
    lp_file_name: LPCWSTR,
    _info_class: DWORD,
    pp_key_info: *mut LPVOID,
) -> DWORD {
    if lp_file_name.is_null() || pp_key_info.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pp_key_info, std::ptr::null_mut());
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn EfsUtilGetCurrentKey(
    _p_user_sid: LPVOID,
    _pdw_key_len: *mut DWORD,
    _ppb_key: *mut *mut u8,
) -> DWORD {
    ERROR_NO_USER_KEYS
}

pub unsafe extern "win64" fn EfsReprotectFile(
    lp_file_name: LPCWSTR,
    _dw_flags: DWORD,
) -> DWORD {
    if lp_file_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn OefsCheckSupport(
    _lp_path: LPCWSTR,
    pf_supported: *mut BOOL,
) -> DWORD {
    if !pf_supported.is_null() {
        std::ptr::write_unaligned(pf_supported, FALSE);
    }
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn GetLockSessionWrappedKey(
    _p_key: LPVOID,
    _pcb_key: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetLockSessionUnwrappedKey(
    _p_key: LPVOID,
    _pcb_key: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// EDP / Windows Information Protection APIs (feclient.spec)
// ============================================================================

pub unsafe extern "win64" fn EdpFree(pv_mem: LPVOID) {
    if !pv_mem.is_null() {
        crate::heap::free(pv_mem);
    }
}

pub unsafe extern "win64" fn EdpAllowFileAccessForProcess(
    dw_process_id: DWORD,
    _lp_file_path: LPCWSTR,
) -> HRESULT {
    fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allowed_pids
        .insert(dw_process_id);
    S_OK
}

pub unsafe extern "win64" fn EdpIsConsumerDataProtectionSupported(
    pf_supported: *mut BOOL,
) -> HRESULT {
    if pf_supported.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_supported, FALSE);
    S_OK
}

pub unsafe extern "win64" fn EdpIsConsumerDataProtectionEnforced(
    pf_enforced: *mut BOOL,
) -> HRESULT {
    if pf_enforced.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_enforced, FALSE);
    S_OK
}

pub unsafe extern "win64" fn EdpDplPolicyEnabledForUser(
    _p_user_sid: LPVOID,
    pf_enabled: *mut BOOL,
) -> HRESULT {
    if pf_enabled.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_enabled, FALSE);
    S_OK
}

pub unsafe extern "win64" fn EdpDplStartCredServiceIfDplEnabledForUser(
    _p_user_sid: LPVOID,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn EdpCredentialCreate(
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    lp_file_key: LPCWSTR,
    _pp_key_id: *mut LPWSTR,
) -> HRESULT {
    let (Some(svc), Some(ident)) = (from_wide_opt(lp_service_info), from_wide_opt(lp_identity))
    else {
        return E_INVALIDARG;
    };
    let val = from_wide_opt(lp_file_key).unwrap_or_default();
    fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .edp_credentials
        .insert((svc.to_ascii_lowercase(), ident.to_ascii_lowercase()), val);
    S_OK
}

pub unsafe extern "win64" fn EdpCredentialDelete(
    _dw_flags: DWORD,
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    _lp_key_id: LPCWSTR,
) -> HRESULT {
    let (Some(svc), Some(ident)) = (from_wide_opt(lp_service_info), from_wide_opt(lp_identity))
    else {
        return E_INVALIDARG;
    };
    fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .edp_credentials
        .remove(&(svc.to_ascii_lowercase(), ident.to_ascii_lowercase()));
    S_OK
}

pub unsafe extern "win64" fn EdpCredentialExists(
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    pf_exists: *mut BOOL,
) -> HRESULT {
    if pf_exists.is_null() {
        return E_POINTER;
    }
    let (Some(svc), Some(ident)) = (from_wide_opt(lp_service_info), from_wide_opt(lp_identity))
    else {
        return E_INVALIDARG;
    };
    let exists = fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .edp_credentials
        .contains_key(&(svc.to_ascii_lowercase(), ident.to_ascii_lowercase()));
    std::ptr::write_unaligned(pf_exists, if exists { TRUE } else { FALSE });
    S_OK
}

pub unsafe extern "win64" fn EdpCredentialQuery(
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    pp_key_value: *mut LPWSTR,
) -> HRESULT {
    if pp_key_value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_key_value, std::ptr::null_mut());
    let (Some(svc), Some(ident)) = (from_wide_opt(lp_service_info), from_wide_opt(lp_identity))
    else {
        return E_INVALIDARG;
    };
    let val = fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .edp_credentials
        .get(&(svc.to_ascii_lowercase(), ident.to_ascii_lowercase()))
        .cloned();
    let Some(v) = val else {
        return 0x8007_0490u32 as i32; // HRESULT_FROM_WIN32(ERROR_NOT_FOUND)
    };
    let w: Vec<u16> = v.encode_utf16().chain(std::iter::once(0)).collect();
    let p = crate::heap::alloc(w.len() * 2, false) as *mut u16;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    std::ptr::write_unaligned(pp_key_value, p);
    S_OK
}

pub unsafe extern "win64" fn EdpConsumerCredentialCreate(
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    lp_key: LPCWSTR,
    pp_key_id: *mut LPWSTR,
) -> HRESULT {
    EdpCredentialCreate(lp_service_info, lp_identity, lp_key, pp_key_id)
}

pub unsafe extern "win64" fn EdpConsumerCredentialQuery(
    lp_service_info: LPCWSTR,
    lp_identity: LPCWSTR,
    pp_key_value: *mut LPWSTR,
) -> HRESULT {
    EdpCredentialQuery(lp_service_info, lp_identity, pp_key_value)
}

pub unsafe extern "win64" fn EdpContainerizeFile(
    lp_file_path: LPCWSTR,
    lp_identity: LPCWSTR,
) -> HRESULT {
    let rc = EfsClientEncryptFileEx(lp_file_path, lp_identity);
    if rc == err::ERROR_SUCCESS {
        S_OK
    } else {
        (0x8007_0000u32 | (rc & 0xFFFF)) as i32
    }
}

pub unsafe extern "win64" fn EdpDecontainerizeFile(lp_file_path: LPCWSTR) -> HRESULT {
    let rc = EfsClientDecryptFile(lp_file_path, 0);
    if rc == err::ERROR_SUCCESS {
        S_OK
    } else {
        (0x8007_0000u32 | (rc & 0xFFFF)) as i32
    }
}

pub unsafe extern "win64" fn EdpUnprotectFile(
    lp_file_path: LPCWSTR,
    _lp_dst_path: LPCWSTR,
) -> HRESULT {
    EdpDecontainerizeFile(lp_file_path)
}

pub unsafe extern "win64" fn EdpGetContainerIdentity(
    lp_file_path: LPCWSTR,
    pp_identity: *mut LPWSTR,
) -> HRESULT {
    if lp_file_path.is_null() || pp_identity.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_identity, std::ptr::null_mut());
    let name = from_wide(lp_file_path);
    let (key, _) = resolve_file_path(&name);
    let first = fe_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .encrypted_files
        .get(&key)
        .and_then(|v| v.first().cloned());
    let Some(id) = first else {
        return S_OK;
    };
    let w: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let p = crate::heap::alloc(w.len() * 2, false) as *mut u16;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    std::ptr::write_unaligned(pp_identity, p);
    S_OK
}

pub unsafe extern "win64" fn EdpDplUpgradePinInfo(
    _p_sid: LPVOID,
    _lp_pin: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpDplUpgradeVerifyUser(_p_sid: LPVOID) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpDplUserCredentialsSet(
    _p_sid: LPVOID,
    _lp_cred: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpDplUserUnlockComplete(_p_sid: LPVOID) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpDplUserUnlockStart(
    _p_sid: LPVOID,
    _dw_flags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpGetCredServiceState(
    _p_sid: LPVOID,
    pdw_state: *mut DWORD,
) -> HRESULT {
    if pdw_state.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_state, 0);
    S_OK
}

pub unsafe extern "win64" fn EdpPurgeAppLearningEvents() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn EdpQueryCredServiceInfo(
    _p_sid: LPVOID,
    _dw_info: DWORD,
    pp_out: *mut LPVOID,
) -> HRESULT {
    if !pp_out.is_null() {
        std::ptr::write_unaligned(pp_out, std::ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpQueryDplEnforcedPolicyOwnerIds(
    _p_sid: LPVOID,
    pp_ids: *mut LPWSTR,
) -> HRESULT {
    if !pp_ids.is_null() {
        std::ptr::write_unaligned(pp_ids, std::ptr::null_mut());
    }
    S_OK
}

pub unsafe extern "win64" fn EdpQueryRevokedPolicyOwnerIds(
    _p_sid: LPVOID,
    pp_ids: *mut LPWSTR,
) -> HRESULT {
    if !pp_ids.is_null() {
        std::ptr::write_unaligned(pp_ids, std::ptr::null_mut());
    }
    S_OK
}

pub unsafe extern "win64" fn EdpRmsClearKeys() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn EdpSetCredServiceInfo(
    _p_sid: LPVOID,
    _dw_info: DWORD,
    _p_data: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn EdpWriteLogSiteLearningEvents(
    _h_event: HANDLE,
    _lp_url: LPCWSTR,
) -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn exports_present_in_feclient_table() {
        let required = [
            "EfsUtilGetCurrentKey",
            "EdpAllowFileAccessForProcess",
            "EdpConsumerCredentialCreate",
            "EdpConsumerCredentialQuery",
            "EdpContainerizeFile",
            "EdpCredentialCreate",
            "EdpCredentialDelete",
            "EdpCredentialExists",
            "EdpCredentialQuery",
            "EdpDecontainerizeFile",
            "EdpDplPolicyEnabledForUser",
            "EdpDplStartCredServiceIfDplEnabledForUser",
            "EdpDplUpgradePinInfo",
            "EdpDplUpgradeVerifyUser",
            "EdpDplUserCredentialsSet",
            "EdpDplUserUnlockComplete",
            "EdpDplUserUnlockStart",
            "EdpFree",
            "EdpGetContainerIdentity",
            "EdpGetCredServiceState",
            "EdpIsConsumerDataProtectionEnforced",
            "EdpIsConsumerDataProtectionSupported",
            "EdpPurgeAppLearningEvents",
            "EdpQueryCredServiceInfo",
            "EdpQueryDplEnforcedPolicyOwnerIds",
            "EdpQueryRevokedPolicyOwnerIds",
            "EdpRmsClearKeys",
            "EdpSetCredServiceInfo",
            "EdpUnprotectFile",
            "EdpWriteLogSiteLearningEvents",
            "EfsClientCloseFileRaw",
            "EfsClientCopyFileRaw",
            "EfsClientDecryptFile",
            "EfsClientDecryptFileSrv",
            "EfsClientDuplicateEncryptionInfo",
            "EfsClientEncryptFileEx",
            "EfsClientEncryptFileExSrv",
            "EfsClientFileEncryptionStatus",
            "EfsClientFreeKeyInfo",
            "EfsClientFreeProtectorList",
            "EfsClientGetEncryptedFileVersion",
            "EfsClientGetKeyInfo",
            "EfsClientOpenFileRaw",
            "EfsClientQueryProtectors",
            "EfsClientReadFileRaw",
            "EfsClientWriteFileRaw",
            "EfsClientWriteFileWithHeaderRaw",
            "EfsReprotectFile",
            "FeClientInitialize",
            "GetLockSessionUnwrappedKey",
            "GetLockSessionWrappedKey",
            "OefsCheckSupport",
        ];
        assert_eq!(required.len(), 52);
        for sym in required {
            assert!(
                crate::lookup("feclient.dll", sym).is_some(),
                "missing feclient.dll!{sym}"
            );
        }
    }

    #[test]
    fn feclient_encrypt_query_protectors_status_and_decrypt_roundtrip() {
        let dir = std::env::temp_dir().join("win32_rt_feclient_test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("sample_efs.txt");
        std::fs::write(&file, b"secret efs test").unwrap();
        let wpath = to_wide_z(&file.to_string_lossy());
        let wprot = to_wide_z("SID=S-1-5-21-1001");

        unsafe {
            // FeClientInitialize
            let mut info: *const FeClientInfo = std::ptr::null();
            assert_eq!(FeClientInitialize(1, &mut info), TRUE);
            assert!(!info.is_null());

            // Initially encryptable, not encrypted
            let mut status = 99u32;
            assert_eq!(EfsClientFileEncryptionStatus(wpath.as_ptr(), &mut status), TRUE);
            assert_eq!(status, FILE_ENCRYPTABLE);

            let mut list: *mut EncryptionProtectorList = std::ptr::null_mut();
            assert_eq!(
                EfsClientQueryProtectors(wpath.as_ptr(), &mut list),
                ERROR_FILE_NOT_ENCRYPTED
            );
            assert!(list.is_null());

            // Encrypt via EfsClientEncryptFileExSrv
            assert_eq!(
                EfsClientEncryptFileExSrv(std::ptr::null_mut(), wpath.as_ptr(), wprot.as_ptr(), 0),
                err::ERROR_SUCCESS
            );
            assert_eq!(EfsClientFileEncryptionStatus(wpath.as_ptr(), &mut status), TRUE);
            assert_eq!(status, FILE_IS_ENCRYPTED);

            // Query protectors
            assert_eq!(
                EfsClientQueryProtectors(wpath.as_ptr(), &mut list),
                err::ERROR_SUCCESS
            );
            assert!(!list.is_null());
            let lst = std::ptr::read_unaligned(list);
            assert_eq!(lst.n_protectors, 1);
            let prot_ptr = std::ptr::read_unaligned(lst.p_protectors);
            let prot = std::ptr::read_unaligned(prot_ptr);
            assert_eq!(from_wide(prot.lp_protector_descriptor), "SID=S-1-5-21-1001");
            EfsClientFreeProtectorList(list);

            // Version check
            let mut ver = 0u32;
            assert_eq!(
                EfsClientGetEncryptedFileVersion(wpath.as_ptr(), &mut ver),
                err::ERROR_SUCCESS
            );
            assert_eq!(ver, 2);

            // Decrypt via EfsClientDecryptFileSrv
            assert_eq!(
                EfsClientDecryptFileSrv(std::ptr::null_mut(), wpath.as_ptr(), 0),
                err::ERROR_SUCCESS
            );
            assert_eq!(EfsClientFileEncryptionStatus(wpath.as_ptr(), &mut status), TRUE);
            assert_eq!(status, FILE_ENCRYPTABLE);

            // Raw open/close
            let mut raw_ctx: LPVOID = std::ptr::null_mut();
            assert_eq!(EfsClientOpenFileRaw(wpath.as_ptr(), 0, &mut raw_ctx), err::ERROR_SUCCESS);
            assert!(!raw_ctx.is_null());
            EfsClientCloseFileRaw(raw_ctx);

            // EDP credentials roundtrip
            let svc = to_wide_z("edp-svc");
            let id = to_wide_z("corp@example.com");
            let key = to_wide_z("key-material-1");
            assert_eq!(
                EdpCredentialCreate(svc.as_ptr(), id.as_ptr(), key.as_ptr(), std::ptr::null_mut()),
                S_OK
            );
            let mut exists = FALSE;
            assert_eq!(EdpCredentialExists(svc.as_ptr(), id.as_ptr(), &mut exists), S_OK);
            assert_eq!(exists, TRUE);
            let mut out_val: LPWSTR = std::ptr::null_mut();
            assert_eq!(EdpCredentialQuery(svc.as_ptr(), id.as_ptr(), &mut out_val), S_OK);
            assert_eq!(from_wide(out_val), "key-material-1");
            EdpFree(out_val as LPVOID);
            assert_eq!(
                EdpCredentialDelete(0, svc.as_ptr(), id.as_ptr(), std::ptr::null()),
                S_OK
            );
            assert_eq!(EdpCredentialExists(svc.as_ptr(), id.as_ptr(), &mut exists), S_OK);
            assert_eq!(exists, FALSE);
        }

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }
}
