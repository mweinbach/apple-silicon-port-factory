// Ported from Wine 11.23 dlls/msdrm/ (LGPL-2.1-or-later)

//! `msdrm.dll`: Windows Active Directory Rights Management Services (AD RMS) Client.
//!
//! Exports all 89 functions from `msdrm.spec`, including stateful handle management
//! for environments, client sessions, license storage sessions, publishing licenses,
//! users, rights, and libraries, plus client version reporting, Base64 encode/decode,
//! certificate chain packing, window protection tracking, and content registration.

use crate::strings::{from_wide, from_wide_opt, write_wide_z};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HRESULT, HWND, LPCWSTR, LPVOID, LPWSTR,
    SYSTEMTIME, S_OK, TRUE,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Types, constants, and MSDRM HRESULT codes (msdrmdefs.h / msdrmerror.h)
// ---------------------------------------------------------------------------

pub type DRMHANDLE = u32;
pub type DRMHSESSION = DRMHANDLE;
pub type DRMENVHANDLE = DRMHANDLE;
pub type DRMPUBHANDLE = DRMHANDLE;
pub type DRMQUERYHANDLE = DRMHANDLE;

pub const DRMHANDLE_INVALID: DRMHANDLE = 0;
pub const DRMCLIENTSTRUCTVERSION: u32 = 1;

// Activation flags
pub const DRM_ACTIVATE_MACHINE: u32 = 0x01;
pub const DRM_ACTIVATE_GROUPIDENTITY: u32 = 0x02;
pub const DRM_ACTIVATE_TEMPORARY: u32 = 0x04;
pub const DRM_ACTIVATE_CANCEL: u32 = 0x08;
pub const DRM_ACTIVATE_SILENT: u32 = 0x10;
pub const DRM_ACTIVATE_SHARED_GROUPIDENTITY: u32 = 0x20;
pub const DRM_ACTIVATE_DELAYED: u32 = 0x40;

// Encoding types (DRMENCODINGTYPE)
pub const DRMENCODINGTYPE_BASE64: u32 = 0;
pub const DRMENCODINGTYPE_STRING: u32 = 1;
pub const DRMENCODINGTYPE_LONG: u32 = 2;
pub const DRMENCODINGTYPE_TIME: u32 = 3;
pub const DRMENCODINGTYPE_UINT: u32 = 4;
pub const DRMENCODINGTYPE_RAW: u32 = 5;

// MSDRM HRESULT error codes (msdrmerror.h)
pub const E_DRM_INVALID_LICENSE: HRESULT = 0x8004_CF00u32 as i32;
pub const E_DRM_INFO_NOT_IN_LICENSE: HRESULT = 0x8004_CF01u32 as i32;
pub const E_DRM_INVALID_VERSION: HRESULT = 0x8004_CF06u32 as i32;
pub const E_DRM_INVALID_ENCODING_TYPE: HRESULT = 0x8004_CF07u32 as i32;
pub const E_DRM_INFO_NOT_FOUND: HRESULT = 0x8004_CF11u32 as i32;
pub const E_DRM_INVALID_HANDLE: HRESULT = 0x8004_CF27u32 as i32;
pub const E_DRM_NO_MORE_DATA: HRESULT = 0x8004_CF33u32 as i32;
pub const E_DRM_NEEDS_MACHINE_ACTIVATION: HRESULT = 0x8004_CF3Du32 as i32;
pub const E_DRM_NEEDS_GROUPIDENTITY_ACTIVATION: HRESULT = 0x8004_CF3Eu32 as i32;
pub const E_DRM_SERVER_NOT_FOUND: HRESULT = 0x8004_CF50u32 as i32;
pub const E_DRM_NOT_SET: HRESULT = 0x8004_CF59u32 as i32;
pub const E_DRM_METADATA_NOT_SET: HRESULT = 0x8004_CF5Au32 as i32;
pub const E_DRM_REVOCATIONINFO_NOT_SET: HRESULT = 0x8004_CF5Bu32 as i32;
pub const E_DRM_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

/// Win64 `DRM_CLIENT_VERSION_INFO` (msdrmdefs.h).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmClientVersionInfo {
    pub u_struct_version: u32,
    pub dw_version: [u32; 4],
    pub wsz_hierarchy: [u16; 256],
    pub wsz_product_id: [u16; 256],
    pub wsz_product_description: [u16; 256],
}
const _: () = assert!(std::mem::size_of::<DrmClientVersionInfo>() == 1556);

/// Win64 `DRM_ACTSERV_INFO` (msdrmdefs.h).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmActServInfo {
    pub u_version: u32,
    pub _pad0: u32,
    pub wsz_pub_key: LPWSTR,
    pub wsz_url: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<DrmActServInfo>() == 24);

/// Win64 `DRM_ID` (msdrmdefs.h).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmId {
    pub u_version: u32,
    pub _pad0: u32,
    pub wsz_id_type: LPWSTR,
    pub wsz_id: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<DrmId>() == 24);

// ---------------------------------------------------------------------------
// Internal handle table and state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RevocationPoint {
    id: String,
    id_type: String,
    url: String,
    frequency: SYSTEMTIME,
    name: String,
    public_key: String,
}

#[derive(Clone)]
struct UsagePolicy {
    policy_type: u32,
    application_name: String,
    min_version: String,
    max_version: String,
    public_key: String,
    digest_algorithm: String,
    digest: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
struct PubUserRecord {
    name: String,
    id_type: String,
    id: String,
}

#[derive(Clone)]
struct PubRightRecord {
    name: String,
    valid_from: Option<SYSTEMTIME>,
    valid_until: Option<SYSTEMTIME>,
    extended_info: BTreeMap<String, String>,
}

#[derive(Clone)]
struct IssuanceLicenseState {
    valid_from: Option<SYSTEMTIME>,
    valid_until: Option<SYSTEMTIME>,
    referral_info_name: String,
    referral_info_url: String,
    content_id: String,
    content_id_type: String,
    sku_id: String,
    sku_id_type: String,
    content_type: String,
    content_name: String,
    has_metadata: bool,
    app_data: Vec<(String, String)>,
    names_descs: Vec<(u32, String, String)>,
    user_rights: Vec<(PubUserRecord, PubRightRecord)>,
    interval_days: Option<u32>,
    revocation_point: Option<RevocationPoint>,
    usage_policy: Option<UsagePolicy>,
}

#[derive(Clone)]
enum HandleKind {
    Environment {
        security_provider_type: u32,
        spec_type: u32,
        security_provider: String,
        machine_cert: String,
    },
    Library {
        name: String,
    },
    ClientSession {
        group_id_provider_type: String,
        group_id: String,
        machine_activated: bool,
        user_activated: bool,
    },
    LicenseStorageSession {
        licenses: Vec<String>,
    },
    PubUser(PubUserRecord),
    PubRight(PubRightRecord),
    PubIssuanceLicense(Box<IssuanceLicenseState>),
    UnboundLicense {
        xml: String,
    },
}

struct HandleEntry {
    kind: HandleKind,
}

struct MsdrmState {
    handles: HashMap<DRMHANDLE, HandleEntry>,
    protected_windows: HashSet<usize>,
    global_options: u32,
}

impl Default for MsdrmState {
    fn default() -> Self {
        Self {
            handles: HashMap::new(),
            protected_windows: HashSet::new(),
            global_options: 0,
        }
    }
}

static NEXT_HANDLE: AtomicU32 = AtomicU32::new(0x4D53_0001);
static CONTENT_REGISTERED: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<MsdrmState> {
    static STATE: OnceLock<Mutex<MsdrmState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MsdrmState::default()))
}

fn alloc_handle(st: &mut MsdrmState, kind: HandleKind) -> DRMHANDLE {
    loop {
        let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        if h != DRMHANDLE_INVALID && !st.handles.contains_key(&h) {
            st.handles.insert(h, HandleEntry { kind });
            return h;
        }
    }
}

unsafe fn write_wide_sized(s: &str, pc_len: *mut u32, wsz_out: LPWSTR) -> HRESULT {
    if pc_len.is_null() {
        return E_INVALIDARG;
    }
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = units.len() as u32;
    let cap = std::ptr::read_unaligned(pc_len);
    std::ptr::write_unaligned(pc_len, needed);
    if wsz_out.is_null() {
        return S_OK;
    }
    if cap < needed {
        return E_DRM_INSUFFICIENT_BUFFER;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(wsz_out.add(i), u);
    }
    S_OK
}

unsafe fn write_bytes_sized(data: &[u8], pc_len: *mut u32, pb_out: *mut u8) -> HRESULT {
    if pc_len.is_null() {
        return E_INVALIDARG;
    }
    let needed = data.len() as u32;
    let cap = std::ptr::read_unaligned(pc_len);
    std::ptr::write_unaligned(pc_len, needed);
    if pb_out.is_null() {
        return S_OK;
    }
    if cap < needed {
        return E_DRM_INSUFFICIENT_BUFFER;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), pb_out, data.len());
    }
    S_OK
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let filtered: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if filtered.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((filtered.len() / 4) * 3);
    for chunk in filtered.chunks_exact(4) {
        let a = val(chunk[0])? as u32;
        let b = val(chunk[1])? as u32;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if pad2 && !pad3 {
            return None;
        }
        let c = if pad2 { 0 } else { val(chunk[2])? as u32 };
        let d = if pad3 { 0 } else { val(chunk[3])? as u32 };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

fn current_utc_systemtime() -> SYSTEMTIME {
    let mut st = SYSTEMTIME::default();
    unsafe {
        crate::kernel32::time::GetSystemTime(&mut st);
    }
    st
}

// ============================================================================
// Exported Win64 APIs (msdrm.spec — all 89 exports)
// ============================================================================

pub unsafe extern "win64" fn DRMGetClientVersion(
    p_drm_client_version_info: *mut DrmClientVersionInfo,
) -> HRESULT {
    if p_drm_client_version_info.is_null() {
        return E_INVALIDARG;
    }
    // Only read `u_struct_version`; callers legitimately leave the remaining `[out]` fields uninit.
    let ver = std::ptr::read_unaligned(std::ptr::addr_of!(
        (*p_drm_client_version_info).u_struct_version
    ));
    if ver != 0 && ver != DRMCLIENTSTRUCTVERSION {
        return E_DRM_INVALID_VERSION;
    }
    let mut info = DrmClientVersionInfo {
        u_struct_version: DRMCLIENTSTRUCTVERSION,
        dw_version: [6, 1, 7601, 17514],
        wsz_hierarchy: [0u16; 256],
        wsz_product_id: [0u16; 256],
        wsz_product_description: [0u16; 256],
    };
    write_wide_z(info.wsz_hierarchy.as_mut_ptr(), 256, "Production");
    write_wide_z(info.wsz_product_id.as_mut_ptr(), 256, "00000-00000-00000-00000");
    write_wide_z(
        info.wsz_product_description.as_mut_ptr(),
        256,
        "Windows Rights Management Services Client",
    );
    std::ptr::write_unaligned(p_drm_client_version_info, info);
    S_OK
}

pub unsafe extern "win64" fn DRMInitEnvironment(
    e_security_provider_type: u32,
    e_specification: u32,
    wsz_security_provider: LPCWSTR,
    wsz_manifest_credentials: LPCWSTR,
    wsz_machine_credentials: LPCWSTR,
    ph_env: *mut DRMENVHANDLE,
    ph_default_library: *mut DRMHANDLE,
) -> HRESULT {
    if ph_env.is_null() || ph_default_library.is_null() {
        return E_INVALIDARG;
    }
    let _ = from_wide_opt(wsz_manifest_credentials);
    let provider = from_wide_opt(wsz_security_provider)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Software".to_string());
    let machine_cert = from_wide_opt(wsz_machine_credentials).unwrap_or_default();

    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let env_h = alloc_handle(
        &mut st,
        HandleKind::Environment {
            security_provider_type: e_security_provider_type,
            spec_type: e_specification,
            security_provider: provider.clone(),
            machine_cert,
        },
    );
    let lib_h = alloc_handle(&mut st, HandleKind::Library { name: provider });
    std::ptr::write_unaligned(ph_env, env_h);
    std::ptr::write_unaligned(ph_default_library, lib_h);
    S_OK
}

pub unsafe extern "win64" fn DRMCloseEnvironmentHandle(h_env: DRMENVHANDLE) -> HRESULT {
    if h_env == DRMHANDLE_INVALID {
        return E_DRM_INVALID_HANDLE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_env) {
        Some(HandleEntry { kind: HandleKind::Environment { .. } }) => {
            st.handles.remove(&h_env);
            S_OK
        }
        _ => E_DRM_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn DRMCloseHandle(handle: DRMHANDLE) -> HRESULT {
    if handle == DRMHANDLE_INVALID {
        return E_DRM_INVALID_HANDLE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if st.handles.remove(&handle).is_some() {
        S_OK
    } else {
        E_DRM_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn DRMClosePubHandle(h_pub: DRMPUBHANDLE) -> HRESULT {
    if h_pub == DRMHANDLE_INVALID {
        return E_DRM_INVALID_HANDLE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_pub) {
        Some(HandleEntry {
            kind:
                HandleKind::PubIssuanceLicense(_)
                | HandleKind::PubUser(_)
                | HandleKind::PubRight(_),
        }) => {
            st.handles.remove(&h_pub);
            S_OK
        }
        _ => E_DRM_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn DRMCloseQueryHandle(h_query: DRMQUERYHANDLE) -> HRESULT {
    if h_query == DRMHANDLE_INVALID {
        return E_DRM_INVALID_HANDLE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_query) {
        Some(HandleEntry { kind: HandleKind::UnboundLicense { .. } }) => {
            st.handles.remove(&h_query);
            S_OK
        }
        _ => E_DRM_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn DRMCloseSession(h_session: DRMHSESSION) -> HRESULT {
    if h_session == DRMHANDLE_INVALID {
        return E_DRM_INVALID_HANDLE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_session) {
        Some(HandleEntry {
            kind: HandleKind::ClientSession { .. } | HandleKind::LicenseStorageSession { .. },
        }) => {
            st.handles.remove(&h_session);
            S_OK
        }
        _ => E_DRM_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn DRMDuplicateHandle(
    h_to_copy: DRMHANDLE,
    ph_copy: *mut DRMHANDLE,
) -> HRESULT {
    if ph_copy.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cloned) = st.handles.get(&h_to_copy).map(|e| e.kind.clone()) else {
        return E_DRM_INVALID_HANDLE;
    };
    let dup = alloc_handle(&mut st, cloned);
    std::ptr::write_unaligned(ph_copy, dup);
    S_OK
}

pub unsafe extern "win64" fn DRMDuplicateEnvironmentHandle(
    h_to_copy: DRMENVHANDLE,
    ph_copy: *mut DRMENVHANDLE,
) -> HRESULT {
    if ph_copy.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cloned) = st.handles.get(&h_to_copy).and_then(|e| match &e.kind {
        HandleKind::Environment { .. } => Some(e.kind.clone()),
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let dup = alloc_handle(&mut st, cloned);
    std::ptr::write_unaligned(ph_copy, dup);
    S_OK
}

pub unsafe extern "win64" fn DRMDuplicatePubHandle(
    h_pub_in: DRMPUBHANDLE,
    ph_pub_out: *mut DRMPUBHANDLE,
) -> HRESULT {
    if ph_pub_out.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cloned) = st.handles.get(&h_pub_in).and_then(|e| match &e.kind {
        HandleKind::PubIssuanceLicense(_)
        | HandleKind::PubUser(_)
        | HandleKind::PubRight(_) => Some(e.kind.clone()),
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let dup = alloc_handle(&mut st, cloned);
    std::ptr::write_unaligned(ph_pub_out, dup);
    S_OK
}

pub unsafe extern "win64" fn DRMDuplicateSession(
    h_session_in: DRMHSESSION,
    ph_session_out: *mut DRMHSESSION,
) -> HRESULT {
    if ph_session_out.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(cloned) = st.handles.get(&h_session_in).and_then(|e| match &e.kind {
        HandleKind::ClientSession { .. } | HandleKind::LicenseStorageSession { .. } => {
            Some(e.kind.clone())
        }
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let dup = alloc_handle(&mut st, cloned);
    std::ptr::write_unaligned(ph_session_out, dup);
    S_OK
}

pub unsafe extern "win64" fn DRMCreateClientSession(
    _pfn_callback: LPVOID,
    u_callback_version: u32,
    wsz_group_id_provider_type: LPCWSTR,
    wsz_group_id: LPCWSTR,
    ph_client: *mut DRMHSESSION,
) -> HRESULT {
    if ph_client.is_null() {
        return E_INVALIDARG;
    }
    if u_callback_version != 0 && u_callback_version != 1 {
        return E_DRM_INVALID_VERSION;
    }
    let provider_type = from_wide_opt(wsz_group_id_provider_type).unwrap_or_default();
    let group_id = from_wide_opt(wsz_group_id).unwrap_or_default();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(
        &mut st,
        HandleKind::ClientSession {
            group_id_provider_type: provider_type,
            group_id,
            machine_activated: false,
            user_activated: false,
        },
    );
    std::ptr::write_unaligned(ph_client, h);
    S_OK
}

pub unsafe extern "win64" fn DRMCreateLicenseStorageSession(
    h_env: DRMENVHANDLE,
    _h_default_library: DRMHANDLE,
    h_client: DRMHSESSION,
    _dw_flags: u32,
    wsz_issuance_license: LPCWSTR,
    ph_license_storage: *mut DRMHSESSION,
) -> HRESULT {
    if ph_license_storage.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    if !matches!(
        st.handles.get(&h_client),
        Some(HandleEntry { kind: HandleKind::ClientSession { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    let mut licenses = Vec::new();
    if let Some(il) = from_wide_opt(wsz_issuance_license) {
        if !il.is_empty() {
            licenses.push(il);
        }
    }
    let h = alloc_handle(&mut st, HandleKind::LicenseStorageSession { licenses });
    std::ptr::write_unaligned(ph_license_storage, h);
    S_OK
}

pub unsafe extern "win64" fn DRMIsActivated(
    h_client: DRMHSESSION,
    u_flags: u32,
    _p_act_serv_info: *const DrmActServInfo,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind:
            HandleKind::ClientSession {
                machine_activated,
                user_activated,
                ..
            },
    }) = st.handles.get(&h_client)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if (u_flags & DRM_ACTIVATE_MACHINE) != 0 && !*machine_activated {
        return E_DRM_NEEDS_MACHINE_ACTIVATION;
    }
    if (u_flags & DRM_ACTIVATE_GROUPIDENTITY) != 0 && !*user_activated {
        return E_DRM_NEEDS_GROUPIDENTITY_ACTIVATION;
    }
    if (u_flags & (DRM_ACTIVATE_MACHINE | DRM_ACTIVATE_GROUPIDENTITY)) == 0 {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn DRMRegisterContent(f_register: BOOL) -> HRESULT {
    CONTENT_REGISTERED.store(f_register != FALSE, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn DRMRegisterProtectedWindow(
    h_env: DRMENVHANDLE,
    hwnd: HWND,
) -> HRESULT {
    if hwnd.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    st.protected_windows.insert(hwnd as usize);
    S_OK
}

pub unsafe extern "win64" fn DRMIsWindowProtected(
    hwnd: HWND,
    pf_is_protected: *mut BOOL,
) -> HRESULT {
    if pf_is_protected.is_null() {
        return E_INVALIDARG;
    }
    let protected = if hwnd.is_null() {
        false
    } else {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .protected_windows
            .contains(&(hwnd as usize))
    };
    std::ptr::write_unaligned(pf_is_protected, if protected { TRUE } else { FALSE });
    S_OK
}

pub unsafe extern "win64" fn DRMGetTime(
    h_env: DRMENVHANDLE,
    _e_timer_id_type: u32,
    po_time_object: *mut SYSTEMTIME,
) -> HRESULT {
    if po_time_object.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    drop(st);
    std::ptr::write_unaligned(po_time_object, current_utc_systemtime());
    S_OK
}

pub unsafe extern "win64" fn DRMSetGlobalOptions(
    e_global_options: u32,
    _pv_data: LPVOID,
    _dw_len: DWORD,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.global_options = e_global_options;
    S_OK
}

pub unsafe extern "win64" fn DRMEncode(
    wsz_alg_id: LPCWSTR,
    u_data_len: u32,
    pb_decoded_data: *const u8,
    pu_encoded_string_length: *mut u32,
    wsz_encoded_string: LPWSTR,
) -> HRESULT {
    if pu_encoded_string_length.is_null() || (u_data_len > 0 && pb_decoded_data.is_null()) {
        return E_INVALIDARG;
    }
    let alg = from_wide_opt(wsz_alg_id).unwrap_or_else(|| "base64".to_string());
    if !alg.eq_ignore_ascii_case("base64") && !alg.is_empty() {
        return E_DRM_INVALID_ENCODING_TYPE;
    }
    let data = if u_data_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(pb_decoded_data, u_data_len as usize)
    };
    let encoded = base64_encode(data);
    write_wide_sized(&encoded, pu_encoded_string_length, wsz_encoded_string)
}

pub unsafe extern "win64" fn DRMDecode(
    wsz_alg_id: LPCWSTR,
    wsz_encoded_string: LPCWSTR,
    pu_decoded_data_len: *mut u32,
    pb_decoded_data: *mut u8,
) -> HRESULT {
    if wsz_encoded_string.is_null() || pu_decoded_data_len.is_null() {
        return E_INVALIDARG;
    }
    let alg = from_wide_opt(wsz_alg_id).unwrap_or_else(|| "base64".to_string());
    if !alg.eq_ignore_ascii_case("base64") && !alg.is_empty() {
        return E_DRM_INVALID_ENCODING_TYPE;
    }
    let enc = from_wide(wsz_encoded_string);
    let Some(decoded) = base64_decode(&enc) else {
        return E_INVALIDARG;
    };
    write_bytes_sized(&decoded, pu_decoded_data_len, pb_decoded_data)
}

pub unsafe extern "win64" fn DRMGetSecurityProvider(
    _dw_flags: u32,
    pu_type_len: *mut u32,
    wsz_type: LPWSTR,
    pu_path_len: *mut u32,
    wsz_path: LPWSTR,
) -> HRESULT {
    if pu_type_len.is_null() || pu_path_len.is_null() {
        return E_INVALIDARG;
    }
    let hr1 = write_wide_sized("Software", pu_type_len, wsz_type);
    let hr2 = write_wide_sized("msdrm.dll", pu_path_len, wsz_path);
    if hr1 != S_OK {
        hr1
    } else {
        hr2
    }
}

pub unsafe extern "win64" fn DRMGetEnvironmentInfo(
    h_handle: DRMENVHANDLE,
    wsz_attribute: LPCWSTR,
    pe_encoding: *mut u32,
    pc_buffer: *mut u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if wsz_attribute.is_null() || pe_encoding.is_null() || pc_buffer.is_null() {
        return E_INVALIDARG;
    }
    let attr = from_wide(wsz_attribute);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind:
            HandleKind::Environment {
                security_provider,
                machine_cert,
                security_provider_type,
                spec_type,
            },
    }) = st.handles.get(&h_handle)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let val_str = match attr.to_ascii_lowercase().as_str() {
        "security-provider" | "provider-name" => security_provider.clone(),
        "machine-certificate" => machine_cert.clone(),
        "hierarchy" => "Production".to_string(),
        "security-provider-type" => {
            std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_UINT);
            return write_bytes_sized(&security_provider_type.to_le_bytes(), pc_buffer, pb_buffer);
        }
        "specification" => {
            std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_UINT);
            return write_bytes_sized(&spec_type.to_le_bytes(), pc_buffer, pb_buffer);
        }
        _ => return E_DRM_INFO_NOT_FOUND,
    };
    std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_STRING);
    let bytes: Vec<u8> = val_str
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|u| u.to_le_bytes())
        .collect();
    write_bytes_sized(&bytes, pc_buffer, pb_buffer)
}

pub unsafe extern "win64" fn DRMGetInfo(
    h_handle: DRMHANDLE,
    wsz_attribute: LPCWSTR,
    pe_encoding: *mut u32,
    pc_buffer: *mut u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if wsz_attribute.is_null() || pe_encoding.is_null() || pc_buffer.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.handles.get(&h_handle) else {
        return E_DRM_INVALID_HANDLE;
    };
    match &entry.kind {
        HandleKind::Environment { .. } => {
            drop(st);
            DRMGetEnvironmentInfo(h_handle, wsz_attribute, pe_encoding, pc_buffer, pb_buffer)
        }
        HandleKind::ClientSession {
            group_id,
            group_id_provider_type,
            ..
        } => {
            let attr = from_wide(wsz_attribute);
            let value = if attr.eq_ignore_ascii_case("group-identity") {
                group_id
            } else if attr.eq_ignore_ascii_case("group-identity-provider-type") {
                group_id_provider_type
            } else {
                return E_DRM_INFO_NOT_FOUND;
            };
            std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_STRING);
            let bytes: Vec<u8> = value
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect();
            write_bytes_sized(&bytes, pc_buffer, pb_buffer)
        }
        HandleKind::Library { name } => {
            let attr = from_wide(wsz_attribute);
            if attr.eq_ignore_ascii_case("library-name") || attr.eq_ignore_ascii_case("provider-name") {
                std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_STRING);
                let bytes: Vec<u8> = name
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(|u| u.to_le_bytes())
                    .collect();
                write_bytes_sized(&bytes, pc_buffer, pb_buffer)
            } else {
                E_DRM_INFO_NOT_FOUND
            }
        }
        _ => E_DRM_INFO_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn DRMAddLicense(
    h_license_storage: DRMHSESSION,
    _u_flags: u32,
    wsz_license: LPCWSTR,
) -> HRESULT {
    if wsz_license.is_null() {
        return E_INVALIDARG;
    }
    let lic = from_wide(wsz_license);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::LicenseStorageSession { licenses, .. },
    }) = st.handles.get_mut(&h_license_storage)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    licenses.push(lic);
    S_OK
}

pub unsafe extern "win64" fn DRMEnumerateLicense(
    h_session: DRMHSESSION,
    _u_flags: u32,
    u_index: u32,
    pf_shared_flag: *mut BOOL,
    pu_certificate_data_len: *mut u32,
    wsz_certificate_data: LPWSTR,
) -> HRESULT {
    if pu_certificate_data_len.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::LicenseStorageSession { licenses, .. },
    }) = st.handles.get(&h_session)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some(lic) = licenses.get(u_index as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    if !pf_shared_flag.is_null() {
        std::ptr::write_unaligned(pf_shared_flag, FALSE);
    }
    write_wide_sized(lic, pu_certificate_data_len, wsz_certificate_data)
}

pub unsafe extern "win64" fn DRMDeleteLicense(
    h_session: DRMHSESSION,
    wsz_license_id: LPCWSTR,
) -> HRESULT {
    if wsz_license_id.is_null() {
        return E_INVALIDARG;
    }
    let id = from_wide(wsz_license_id);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::LicenseStorageSession { licenses, .. },
    }) = st.handles.get_mut(&h_session)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let before = licenses.len();
    licenses.retain(|l| l != &id && !l.contains(&id));
    if licenses.len() == before {
        E_DRM_INVALID_LICENSE
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn DRMConstructCertificateChain(
    c_certificates: u32,
    rgwsz_certificates: *const LPCWSTR,
    pc_chain: *mut u32,
    wsz_chain: LPWSTR,
) -> HRESULT {
    if pc_chain.is_null() || (c_certificates > 0 && rgwsz_certificates.is_null()) {
        return E_INVALIDARG;
    }
    let mut parts = Vec::with_capacity(c_certificates as usize);
    for i in 0..c_certificates as usize {
        let p = std::ptr::read_unaligned(rgwsz_certificates.add(i));
        if p.is_null() {
            return E_INVALIDARG;
        }
        parts.push(from_wide(p));
    }
    let chain = format!("<CERTIFICATECHAIN>{}</CERTIFICATECHAIN>", parts.join("<!--CERT-->"));
    write_wide_sized(&chain, pc_chain, wsz_chain)
}

fn split_cert_chain(chain: &str) -> Vec<&str> {
    let trimmed = chain.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<CERTIFICATECHAIN>")
        .and_then(|s| s.strip_suffix("</CERTIFICATECHAIN>"))
    {
        if inner.is_empty() {
            Vec::new()
        } else {
            inner.split("<!--CERT-->").collect()
        }
    } else if trimmed.is_empty() {
        Vec::new()
    } else {
        vec![trimmed]
    }
}

pub unsafe extern "win64" fn DRMGetCertificateChainCount(
    wsz_chain: LPCWSTR,
    pc_cert_count: *mut u32,
) -> HRESULT {
    if wsz_chain.is_null() || pc_cert_count.is_null() {
        return E_INVALIDARG;
    }
    let chain = from_wide(wsz_chain);
    let count = split_cert_chain(&chain).len() as u32;
    std::ptr::write_unaligned(pc_cert_count, count);
    S_OK
}

pub unsafe extern "win64" fn DRMDeconstructCertificateChain(
    wsz_chain: LPCWSTR,
    i_which: u32,
    pc_cert: *mut u32,
    wsz_cert: LPWSTR,
) -> HRESULT {
    if wsz_chain.is_null() || pc_cert.is_null() {
        return E_INVALIDARG;
    }
    let chain = from_wide(wsz_chain);
    let parts = split_cert_chain(&chain);
    let Some(cert) = parts.get(i_which as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    write_wide_sized(cert, pc_cert, wsz_cert)
}

// ---------------------------------------------------------------------------
// Publishing APIs (Issuance Licenses, Users, Rights, Metadata)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DRMCreateUser(
    wsz_user_name: LPCWSTR,
    wsz_user_id: LPCWSTR,
    wsz_user_id_type: LPCWSTR,
    ph_user: *mut DRMPUBHANDLE,
) -> HRESULT {
    if ph_user.is_null() || wsz_user_name.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(
        &mut st,
        HandleKind::PubUser(PubUserRecord {
            name: from_wide(wsz_user_name),
            id: from_wide_opt(wsz_user_id).unwrap_or_default(),
            id_type: from_wide_opt(wsz_user_id_type).unwrap_or_else(|| "Windows".to_string()),
        }),
    );
    std::ptr::write_unaligned(ph_user, h);
    S_OK
}

pub unsafe extern "win64" fn DRMGetUserInfo(
    h_user: DRMPUBHANDLE,
    pu_user_name_length: *mut u32,
    wsz_user_name: LPWSTR,
    pu_user_id_length: *mut u32,
    wsz_user_id: LPWSTR,
    pu_user_id_type_length: *mut u32,
    wsz_user_id_type: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubUser(PubUserRecord { name, id_type, id }),
    }) = st.handles.get(&h_user)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let mut hr = S_OK;
    if !pu_user_name_length.is_null() {
        let r = write_wide_sized(name, pu_user_name_length, wsz_user_name);
        if hr == S_OK {
            hr = r;
        }
    }
    if !pu_user_id_length.is_null() {
        let r = write_wide_sized(id, pu_user_id_length, wsz_user_id);
        if hr == S_OK {
            hr = r;
        }
    }
    if !pu_user_id_type_length.is_null() {
        let r = write_wide_sized(id_type, pu_user_id_type_length, wsz_user_id_type);
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMCreateRight(
    wsz_right_name: LPCWSTR,
    pst_from: *const SYSTEMTIME,
    pst_until: *const SYSTEMTIME,
    c_extended_info: u32,
    pwsz_extended_info_name: *const LPWSTR,
    pwsz_extended_info_value: *const LPWSTR,
    ph_right: *mut DRMPUBHANDLE,
) -> HRESULT {
    if wsz_right_name.is_null() || ph_right.is_null() {
        return E_INVALIDARG;
    }
    if c_extended_info > 0
        && (pwsz_extended_info_name.is_null() || pwsz_extended_info_value.is_null())
    {
        return E_INVALIDARG;
    }
    let mut extended_info = BTreeMap::new();
    for i in 0..c_extended_info as usize {
        let np = std::ptr::read_unaligned(pwsz_extended_info_name.add(i));
        let vp = std::ptr::read_unaligned(pwsz_extended_info_value.add(i));
        if !np.is_null() {
            extended_info.insert(from_wide(np), from_wide_opt(vp).unwrap_or_default());
        }
    }
    let valid_from = (!pst_from.is_null()).then(|| std::ptr::read_unaligned(pst_from));
    let valid_until = (!pst_until.is_null()).then(|| std::ptr::read_unaligned(pst_until));
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(
        &mut st,
        HandleKind::PubRight(PubRightRecord {
            name: from_wide(wsz_right_name),
            valid_from,
            valid_until,
            extended_info,
        }),
    );
    std::ptr::write_unaligned(ph_right, h);
    S_OK
}

pub unsafe extern "win64" fn DRMGetRightInfo(
    h_right: DRMPUBHANDLE,
    pu_right_name_length: *mut u32,
    wsz_right_name: LPWSTR,
    pst_from: *mut SYSTEMTIME,
    pst_until: *mut SYSTEMTIME,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind:
            HandleKind::PubRight(PubRightRecord {
                name,
                valid_from,
                valid_until,
                ..
            }),
    }) = st.handles.get(&h_right)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if !pst_from.is_null() {
        std::ptr::write_unaligned(pst_from, valid_from.unwrap_or_default());
    }
    if !pst_until.is_null() {
        std::ptr::write_unaligned(pst_until, valid_until.unwrap_or_default());
    }
    if !pu_right_name_length.is_null() {
        write_wide_sized(name, pu_right_name_length, wsz_right_name)
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn DRMGetRightExtendedInfo(
    h_right: DRMPUBHANDLE,
    u_index: u32,
    pu_extended_info_name_length: *mut u32,
    wsz_extended_info_name: LPWSTR,
    pu_extended_info_value_length: *mut u32,
    wsz_extended_info_value: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubRight(PubRightRecord { extended_info, .. }),
    }) = st.handles.get(&h_right)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some((k, v)) = extended_info.iter().nth(u_index as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    let mut hr = S_OK;
    if !pu_extended_info_name_length.is_null() {
        hr = write_wide_sized(k, pu_extended_info_name_length, wsz_extended_info_name);
    }
    if !pu_extended_info_value_length.is_null() {
        let r = write_wide_sized(v, pu_extended_info_value_length, wsz_extended_info_value);
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMCreateIssuanceLicense(
    pst_time_from: *const SYSTEMTIME,
    pst_time_until: *const SYSTEMTIME,
    wsz_referral_info_name: LPCWSTR,
    wsz_referral_info_url: LPCWSTR,
    _h_owner: DRMPUBHANDLE,
    _wsz_issuance_license: LPCWSTR,
    _h_bound_license: DRMHANDLE,
    ph_issuance_license: *mut DRMPUBHANDLE,
) -> HRESULT {
    if ph_issuance_license.is_null() {
        return E_INVALIDARG;
    }
    let il = IssuanceLicenseState {
        valid_from: (!pst_time_from.is_null()).then(|| std::ptr::read_unaligned(pst_time_from)),
        valid_until: (!pst_time_until.is_null()).then(|| std::ptr::read_unaligned(pst_time_until)),
        referral_info_name: from_wide_opt(wsz_referral_info_name).unwrap_or_default(),
        referral_info_url: from_wide_opt(wsz_referral_info_url).unwrap_or_default(),
        content_id: String::new(),
        content_id_type: String::new(),
        sku_id: String::new(),
        sku_id_type: String::new(),
        content_type: String::new(),
        content_name: String::new(),
        has_metadata: false,
        app_data: Vec::new(),
        names_descs: Vec::new(),
        user_rights: Vec::new(),
        interval_days: None,
        revocation_point: None,
        usage_policy: None,
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(&mut st, HandleKind::PubIssuanceLicense(Box::new(il)));
    std::ptr::write_unaligned(ph_issuance_license, h);
    S_OK
}

pub unsafe extern "win64" fn DRMAddRightWithUser(
    h_issuance_license: DRMPUBHANDLE,
    h_right: DRMPUBHANDLE,
    h_user: DRMPUBHANDLE,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(right_rec) = st.handles.get(&h_right).and_then(|e| match &e.kind {
        HandleKind::PubRight(r) => Some(r.clone()),
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some(user_rec) = st.handles.get(&h_user).and_then(|e| match &e.kind {
        HandleKind::PubUser(u) => Some(u.clone()),
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    il.user_rights.push((user_rec, right_rec));
    S_OK
}

pub unsafe extern "win64" fn DRMClearAllRights(h_issuance_license: DRMPUBHANDLE) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    il.user_rights.clear();
    S_OK
}

pub unsafe extern "win64" fn DRMGetUsers(
    h_issuance_license: DRMPUBHANDLE,
    u_index: u32,
    ph_user: *mut DRMPUBHANDLE,
) -> HRESULT {
    if ph_user.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let unique_users: Vec<PubUserRecord> = {
        let Some(HandleEntry {
            kind: HandleKind::PubIssuanceLicense(il),
        }) = st.handles.get(&h_issuance_license)
        else {
            return E_DRM_INVALID_HANDLE;
        };
        let mut seen: Vec<PubUserRecord> = Vec::new();
        for (u, _) in &il.user_rights {
            if !seen.contains(u) {
                seen.push(u.clone());
            }
        }
        seen
    };
    let Some(user_rec) = unique_users.into_iter().nth(u_index as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    let h_dup = alloc_handle(&mut st, HandleKind::PubUser(user_rec));
    std::ptr::write_unaligned(ph_user, h_dup);
    S_OK
}

pub unsafe extern "win64" fn DRMGetUserRights(
    h_issuance_license: DRMPUBHANDLE,
    h_user: DRMPUBHANDLE,
    u_index: u32,
    ph_right: *mut DRMPUBHANDLE,
) -> HRESULT {
    if ph_right.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(target_user) = st.handles.get(&h_user).and_then(|e| match &e.kind {
        HandleKind::PubUser(u) => Some(u.clone()),
        _ => None,
    }) else {
        return E_DRM_INVALID_HANDLE;
    };
    let right_rec: Option<PubRightRecord> = {
        let Some(HandleEntry {
            kind: HandleKind::PubIssuanceLicense(il),
        }) = st.handles.get(&h_issuance_license)
        else {
            return E_DRM_INVALID_HANDLE;
        };
        il.user_rights
            .iter()
            .filter(|(u, _)| u == &target_user)
            .nth(u_index as usize)
            .map(|(_, r)| r.clone())
    };
    let Some(r) = right_rec else {
        return E_DRM_NO_MORE_DATA;
    };
    let h_dup = alloc_handle(&mut st, HandleKind::PubRight(r));
    std::ptr::write_unaligned(ph_right, h_dup);
    S_OK
}

pub unsafe extern "win64" fn DRMSetMetaData(
    h_issuance_license: DRMPUBHANDLE,
    wsz_content_id: LPCWSTR,
    wsz_content_id_type: LPCWSTR,
    wsz_sku_id: LPCWSTR,
    wsz_sku_id_type: LPCWSTR,
    wsz_content_type: LPCWSTR,
    wsz_content_name: LPCWSTR,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    il.content_id = from_wide_opt(wsz_content_id).unwrap_or_default();
    il.content_id_type = from_wide_opt(wsz_content_id_type).unwrap_or_default();
    il.sku_id = from_wide_opt(wsz_sku_id).unwrap_or_default();
    il.sku_id_type = from_wide_opt(wsz_sku_id_type).unwrap_or_default();
    il.content_type = from_wide_opt(wsz_content_type).unwrap_or_default();
    il.content_name = from_wide_opt(wsz_content_name).unwrap_or_default();
    il.has_metadata = true;
    S_OK
}

pub unsafe extern "win64" fn DRMGetMetaData(
    h_issuance_license: DRMPUBHANDLE,
    pu_content_id_len: *mut u32,
    wsz_content_id: LPWSTR,
    pu_content_id_type_len: *mut u32,
    wsz_content_id_type: LPWSTR,
    pu_sku_id_len: *mut u32,
    wsz_sku_id: LPWSTR,
    pu_sku_id_type_len: *mut u32,
    wsz_sku_id_type: LPWSTR,
    pu_content_type_len: *mut u32,
    wsz_content_type: LPWSTR,
    pu_content_name_len: *mut u32,
    wsz_content_name: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if !il.has_metadata {
        return E_DRM_METADATA_NOT_SET;
    }
    let mut hr = S_OK;
    let fields = [
        (&il.content_id, pu_content_id_len, wsz_content_id),
        (&il.content_id_type, pu_content_id_type_len, wsz_content_id_type),
        (&il.sku_id, pu_sku_id_len, wsz_sku_id),
        (&il.sku_id_type, pu_sku_id_type_len, wsz_sku_id_type),
        (&il.content_type, pu_content_type_len, wsz_content_type),
        (&il.content_name, pu_content_name_len, wsz_content_name),
    ];
    for (val, plen, pbuf) in fields {
        if !plen.is_null() {
            let r = write_wide_sized(val, plen, pbuf);
            if hr == S_OK {
                hr = r;
            }
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMSetApplicationSpecificData(
    h_issuance_license: DRMPUBHANDLE,
    f_delete: BOOL,
    wsz_name: LPCWSTR,
    wsz_value: LPCWSTR,
) -> HRESULT {
    if wsz_name.is_null() {
        return E_INVALIDARG;
    }
    let name = from_wide(wsz_name);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if f_delete != FALSE {
        il.app_data.retain(|(k, _)| k != &name);
    } else {
        let val = from_wide_opt(wsz_value).unwrap_or_default();
        if let Some((_, v)) = il.app_data.iter_mut().find(|(k, _)| k == &name) {
            *v = val;
        } else {
            il.app_data.push((name, val));
        }
    }
    S_OK
}

pub unsafe extern "win64" fn DRMGetApplicationSpecificData(
    h_issuance_license: DRMPUBHANDLE,
    u_index: u32,
    pu_name_length: *mut u32,
    wsz_name: LPWSTR,
    pu_value_length: *mut u32,
    wsz_value: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some((k, v)) = il.app_data.get(u_index as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    let mut hr = S_OK;
    if !pu_name_length.is_null() {
        hr = write_wide_sized(k, pu_name_length, wsz_name);
    }
    if !pu_value_length.is_null() {
        let r = write_wide_sized(v, pu_value_length, wsz_value);
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMSetNameAndDescription(
    h_issuance_license: DRMPUBHANDLE,
    f_delete: BOOL,
    lcid: u32,
    wsz_name: LPCWSTR,
    wsz_description: LPCWSTR,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if f_delete != FALSE {
        il.names_descs.retain(|(id, _, _)| *id != lcid);
    } else {
        let name = from_wide_opt(wsz_name).unwrap_or_default();
        let desc = from_wide_opt(wsz_description).unwrap_or_default();
        if let Some(entry) = il.names_descs.iter_mut().find(|(id, _, _)| *id == lcid) {
            entry.1 = name;
            entry.2 = desc;
        } else {
            il.names_descs.push((lcid, name, desc));
        }
    }
    S_OK
}

pub unsafe extern "win64" fn DRMGetNameAndDescription(
    h_issuance_license: DRMPUBHANDLE,
    u_index: u32,
    pulcid: *mut u32,
    pu_name_length: *mut u32,
    wsz_name: LPWSTR,
    pu_description_length: *mut u32,
    wsz_description: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some((lcid, name, desc)) = il.names_descs.get(u_index as usize) else {
        return E_DRM_NO_MORE_DATA;
    };
    if !pulcid.is_null() {
        std::ptr::write_unaligned(pulcid, *lcid);
    }
    let mut hr = S_OK;
    if !pu_name_length.is_null() {
        hr = write_wide_sized(name, pu_name_length, wsz_name);
    }
    if !pu_description_length.is_null() {
        let r = write_wide_sized(desc, pu_description_length, wsz_description);
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMSetIntervalTime(
    h_issuance_license: DRMPUBHANDLE,
    c_days: u32,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    il.interval_days = Some(c_days);
    S_OK
}

pub unsafe extern "win64" fn DRMGetIntervalTime(
    h_issuance_license: DRMPUBHANDLE,
    pc_days: *mut u32,
) -> HRESULT {
    if pc_days.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some(days) = il.interval_days else {
        return E_DRM_NOT_SET;
    };
    std::ptr::write_unaligned(pc_days, days);
    S_OK
}

pub unsafe extern "win64" fn DRMGetIssuanceLicenseInfo(
    h_issuance_license: DRMPUBHANDLE,
    pst_time_from: *mut SYSTEMTIME,
    pst_time_until: *mut SYSTEMTIME,
    _u_flags: u32,
    pu_distribution_point_name_len: *mut u32,
    wsz_distribution_point_name: LPWSTR,
    pu_distribution_point_url_len: *mut u32,
    wsz_distribution_point_url: LPWSTR,
    ph_owner: *mut DRMPUBHANDLE,
    pf_official: *mut BOOL,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if !pst_time_from.is_null() {
        std::ptr::write_unaligned(pst_time_from, il.valid_from.unwrap_or_default());
    }
    if !pst_time_until.is_null() {
        std::ptr::write_unaligned(pst_time_until, il.valid_until.unwrap_or_default());
    }
    if !ph_owner.is_null() {
        std::ptr::write_unaligned(ph_owner, DRMHANDLE_INVALID);
    }
    if !pf_official.is_null() {
        std::ptr::write_unaligned(pf_official, FALSE);
    }
    let mut hr = S_OK;
    if !pu_distribution_point_name_len.is_null() {
        hr = write_wide_sized(
            &il.referral_info_name,
            pu_distribution_point_name_len,
            wsz_distribution_point_name,
        );
    }
    if !pu_distribution_point_url_len.is_null() {
        let r = write_wide_sized(
            &il.referral_info_url,
            pu_distribution_point_url_len,
            wsz_distribution_point_url,
        );
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMSetRevocationPoint(
    h_issuance_license: DRMPUBHANDLE,
    f_delete: BOOL,
    wsz_id: LPCWSTR,
    wsz_id_type: LPCWSTR,
    wsz_url: LPCWSTR,
    pst_frequency: *const SYSTEMTIME,
    wsz_name: LPCWSTR,
    wsz_public_key: LPCWSTR,
) -> HRESULT {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if f_delete != FALSE {
        il.revocation_point = None;
    } else {
        il.revocation_point = Some(RevocationPoint {
            id: from_wide_opt(wsz_id).unwrap_or_default(),
            id_type: from_wide_opt(wsz_id_type).unwrap_or_default(),
            url: from_wide_opt(wsz_url).unwrap_or_default(),
            frequency: (!pst_frequency.is_null())
                .then(|| std::ptr::read_unaligned(pst_frequency))
                .unwrap_or_default(),
            name: from_wide_opt(wsz_name).unwrap_or_default(),
            public_key: from_wide_opt(wsz_public_key).unwrap_or_default(),
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DRMGetRevocationPoint(
    h_issuance_license: DRMPUBHANDLE,
    pu_id_len: *mut u32,
    wsz_id: LPWSTR,
    pu_id_type_len: *mut u32,
    wsz_id_type: LPWSTR,
    pu_url_len: *mut u32,
    wsz_url: LPWSTR,
    pst_frequency: *mut SYSTEMTIME,
    pu_name_len: *mut u32,
    wsz_name: LPWSTR,
    pu_public_key_len: *mut u32,
    wsz_public_key: LPWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let Some(rp) = &il.revocation_point else {
        return E_DRM_REVOCATIONINFO_NOT_SET;
    };
    if !pst_frequency.is_null() {
        std::ptr::write_unaligned(pst_frequency, rp.frequency);
    }
    let mut hr = S_OK;
    for (val, plen, pbuf) in [
        (&rp.id, pu_id_len, wsz_id),
        (&rp.id_type, pu_id_type_len, wsz_id_type),
        (&rp.url, pu_url_len, wsz_url),
        (&rp.name, pu_name_len, wsz_name),
        (&rp.public_key, pu_public_key_len, wsz_public_key),
    ] {
        if !plen.is_null() {
            let r = write_wide_sized(val, plen, pbuf);
            if hr == S_OK {
                hr = r;
            }
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMSetUsagePolicy(
    h_issuance_license: DRMPUBHANDLE,
    e_usage_policy_type: u32,
    f_delete: BOOL,
    _f_exclusion: BOOL,
    wsz_name: LPCWSTR,
    wsz_min_version: LPCWSTR,
    wsz_max_version: LPCWSTR,
    wsz_public_key: LPCWSTR,
    wsz_digest_algorithm: LPCWSTR,
    pb_digest: *const u8,
    cb_digest: usize,
) -> HRESULT {
    let cb_digest = cb_digest as u32;
    if cb_digest > 0 && pb_digest.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get_mut(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if f_delete != FALSE {
        il.usage_policy = None;
    } else {
        let digest = if cb_digest == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(pb_digest, cb_digest as usize).to_vec()
        };
        il.usage_policy = Some(UsagePolicy {
            policy_type: e_usage_policy_type,
            application_name: from_wide_opt(wsz_name).unwrap_or_default(),
            min_version: from_wide_opt(wsz_min_version).unwrap_or_default(),
            max_version: from_wide_opt(wsz_max_version).unwrap_or_default(),
            public_key: from_wide_opt(wsz_public_key).unwrap_or_default(),
            digest_algorithm: from_wide_opt(wsz_digest_algorithm).unwrap_or_default(),
            digest,
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DRMGetUsagePolicy(
    h_issuance_license: DRMPUBHANDLE,
    u_index: u32,
    pe_usage_policy_type: *mut u32,
    pf_exclusion: *mut BOOL,
    pu_name_len: *mut u32,
    wsz_name: LPWSTR,
    pu_min_version_len: *mut u32,
    wsz_min_version: LPWSTR,
    pu_max_version_len: *mut u32,
    wsz_max_version: LPWSTR,
    pu_public_key_len: *mut u32,
    wsz_public_key: LPWSTR,
    pu_digest_algorithm_len: *mut u32,
    wsz_digest_algorithm: LPWSTR,
    pcb_digest: *mut u32,
    pb_digest: *mut u8,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if u_index != 0 {
        return E_DRM_NO_MORE_DATA;
    }
    let Some(up) = &il.usage_policy else {
        return E_DRM_NO_MORE_DATA;
    };
    if !pe_usage_policy_type.is_null() {
        std::ptr::write_unaligned(pe_usage_policy_type, up.policy_type);
    }
    if !pf_exclusion.is_null() {
        std::ptr::write_unaligned(pf_exclusion, FALSE);
    }
    let mut hr = S_OK;
    for (val, plen, pbuf) in [
        (&up.application_name, pu_name_len, wsz_name),
        (&up.min_version, pu_min_version_len, wsz_min_version),
        (&up.max_version, pu_max_version_len, wsz_max_version),
        (&up.public_key, pu_public_key_len, wsz_public_key),
        (&up.digest_algorithm, pu_digest_algorithm_len, wsz_digest_algorithm),
    ] {
        if !plen.is_null() {
            let r = write_wide_sized(val, plen, pbuf);
            if hr == S_OK {
                hr = r;
            }
        }
    }
    if !pcb_digest.is_null() {
        let r = write_bytes_sized(&up.digest, pcb_digest, pb_digest);
        if hr == S_OK {
            hr = r;
        }
    }
    hr
}

pub unsafe extern "win64" fn DRMParseUnboundLicense(
    wsz_certificate: LPCWSTR,
    ph_query_root: *mut DRMQUERYHANDLE,
) -> HRESULT {
    if wsz_certificate.is_null() || ph_query_root.is_null() {
        return E_INVALIDARG;
    }
    let xml = from_wide(wsz_certificate);
    if xml.trim().is_empty() {
        return E_DRM_INVALID_LICENSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(&mut st, HandleKind::UnboundLicense { xml });
    std::ptr::write_unaligned(ph_query_root, h);
    S_OK
}

// ---------------------------------------------------------------------------
// Remaining AD RMS server / lockbox-dependent APIs (honest error returns)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DRMAcquireAdvisories(
    h_license_storage: DRMHSESSION,
    wsz_license: LPCWSTR,
    _wsz_url: LPCWSTR,
    _pv_context: LPVOID,
) -> HRESULT {
    if wsz_license.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_license_storage) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_SERVER_NOT_FOUND
}

pub unsafe extern "win64" fn DRMAcquireIssuanceLicenseTemplate(
    h_client: DRMHSESSION,
    _u_flags: u32,
    _pv_reserved: LPVOID,
    _c_guids: u32,
    _pwsz_guids: *const LPWSTR,
    _wsz_url: LPCWSTR,
    _pv_context: LPVOID,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_client) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_SERVER_NOT_FOUND
}

pub unsafe extern "win64" fn DRMAcquireLicense(
    h_session: DRMHSESSION,
    _u_flags: u32,
    _wsz_group_identity_credential: LPCWSTR,
    _wsz_requested_rights: LPCWSTR,
    _wsz_custom_data: LPCWSTR,
    _wsz_url: LPCWSTR,
    _pv_context: LPVOID,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_session) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_SERVER_NOT_FOUND
}

pub unsafe extern "win64" fn DRMActivate(
    h_client: DRMHSESSION,
    _u_flags: u32,
    _u_lang_id: u32,
    _p_act_serv_info: *const DrmActServInfo,
    _pv_context: LPVOID,
    _h_parent_wnd: HWND,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_client),
        Some(HandleEntry { kind: HandleKind::ClientSession { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_SERVER_NOT_FOUND
}

pub unsafe extern "win64" fn DRMAttest(
    _h_enabling_principal: DRMHANDLE,
    _wsz_data: LPCWSTR,
    _e_type: u32,
    _pc_signed_data: *mut u32,
    _wsz_signed_data: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMCheckSecurity(
    h_env: DRMENVHANDLE,
    _c_level: u32,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn DRMCreateBoundLicense(
    h_env: DRMENVHANDLE,
    _p_params: LPVOID,
    _wsz_license_chain: LPCWSTR,
    ph_bound_license: *mut DRMHANDLE,
    _ph_error_log: *mut DRMHANDLE,
) -> HRESULT {
    if ph_bound_license.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_env) {
        return E_DRM_INVALID_HANDLE;
    }
    std::ptr::write_unaligned(ph_bound_license, DRMHANDLE_INVALID);
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMCreateEnablingBitsDecryptor(
    _h_bound_license: DRMHANDLE,
    _wsz_right: LPCWSTR,
    _h_aux_lib: DRMHANDLE,
    _wsz_aux_plug: LPCWSTR,
    ph_decryptor: *mut DRMHANDLE,
) -> HRESULT {
    if !ph_decryptor.is_null() {
        std::ptr::write_unaligned(ph_decryptor, DRMHANDLE_INVALID);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMCreateEnablingBitsEncryptor(
    _h_bound_license: DRMHANDLE,
    _wsz_right: LPCWSTR,
    _h_aux_lib: DRMHANDLE,
    _wsz_aux_plug: LPCWSTR,
    ph_encryptor: *mut DRMHANDLE,
) -> HRESULT {
    if !ph_encryptor.is_null() {
        std::ptr::write_unaligned(ph_encryptor, DRMHANDLE_INVALID);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMCreateEnablingPrincipal(
    h_env: DRMENVHANDLE,
    _h_library: DRMHANDLE,
    _wsz_object: LPCWSTR,
    _pid_principal: *const DrmId,
    _wsz_credentials: LPCWSTR,
    ph_enabling_principal: *mut DRMHANDLE,
) -> HRESULT {
    if ph_enabling_principal.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_env) {
        return E_DRM_INVALID_HANDLE;
    }
    std::ptr::write_unaligned(ph_enabling_principal, DRMHANDLE_INVALID);
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMDecrypt(
    _h_crypto_provider: DRMHANDLE,
    _i_position: u32,
    _c_num_in_bytes: u32,
    _pb_in_data: *const u8,
    _pc_num_out_bytes: *mut u32,
    _pb_out_data: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMEncrypt(
    _h_crypto_provider: DRMHANDLE,
    _i_position: u32,
    _c_num_in_bytes: u32,
    _pb_in_data: *const u8,
    _pc_num_out_bytes: *mut u32,
    _pb_out_data: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMGetBoundLicenseAttribute(
    _h_query_root: DRMHANDLE,
    _wsz_attribute: LPCWSTR,
    _i_which: u32,
    _pe_encoding: *mut u32,
    _pc_buffer: *mut u32,
    _pb_buffer: *mut u8,
) -> HRESULT {
    E_DRM_INVALID_HANDLE
}

pub unsafe extern "win64" fn DRMGetBoundLicenseAttributeCount(
    _h_query_root: DRMHANDLE,
    _wsz_attribute: LPCWSTR,
    pc_attributes: *mut u32,
) -> HRESULT {
    if pc_attributes.is_null() {
        return E_INVALIDARG;
    }
    E_DRM_INVALID_HANDLE
}

pub unsafe extern "win64" fn DRMGetBoundLicenseObject(
    _h_query_root: DRMHANDLE,
    _wsz_sub_object_type: LPCWSTR,
    _i_which: u32,
    ph_sub_object: *mut DRMHANDLE,
) -> HRESULT {
    if ph_sub_object.is_null() {
        return E_INVALIDARG;
    }
    E_DRM_INVALID_HANDLE
}

pub unsafe extern "win64" fn DRMGetBoundLicenseObjectCount(
    _h_query_root: DRMHANDLE,
    _wsz_sub_object_type: LPCWSTR,
    pc_sub_objects: *mut u32,
) -> HRESULT {
    if pc_sub_objects.is_null() {
        return E_INVALIDARG;
    }
    E_DRM_INVALID_HANDLE
}

pub unsafe extern "win64" fn DRMGetIssuanceLicenseTemplate(
    h_issuance_license: DRMPUBHANDLE,
    pu_template_len: *mut u32,
    wsz_template: LPWSTR,
) -> HRESULT {
    if pu_template_len.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::PubIssuanceLicense(il),
    }) = st.handles.get(&h_issuance_license)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    let xml = format!(
        "<XrML version=\"1.2\"><BODY type=\"Microsoft Rights Label\"><WORK><OBJECT><ID type=\"{}\">{}</ID></OBJECT></WORK></BODY></XrML>",
        il.content_id_type, il.content_id
    );
    write_wide_sized(&xml, pu_template_len, wsz_template)
}

pub unsafe extern "win64" fn DRMGetOwnerLicense(
    _h_issuance_license: DRMPUBHANDLE,
    _pu_owner_license_len: *mut u32,
    _wsz_owner_license: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMGetProcAddress(
    h_library: DRMHANDLE,
    wsz_proc_name: LPCWSTR,
    ppfn_proc_address: *mut LPVOID,
) -> HRESULT {
    if wsz_proc_name.is_null() || ppfn_proc_address.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_library),
        Some(HandleEntry { kind: HandleKind::Library { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    std::ptr::write_unaligned(ppfn_proc_address, std::ptr::null_mut());
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMGetServiceLocation(
    h_client: DRMHSESSION,
    _u_service_type: u32,
    _u_service_location: u32,
    _wsz_issuance_license: LPCWSTR,
    pu_service_url_length: *mut u32,
    _wsz_service_url: LPWSTR,
) -> HRESULT {
    if pu_service_url_length.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.handles.contains_key(&h_client) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_SERVER_NOT_FOUND
}

pub unsafe extern "win64" fn DRMGetSignedIssuanceLicense(
    _h_env: DRMENVHANDLE,
    _h_issuance_license: DRMPUBHANDLE,
    _u_flags: u32,
    _pb_sym_key: *mut u8,
    _cb_sym_key: u32,
    _wsz_sym_key_type: LPCWSTR,
    _wsz_client_licensor_certificate: LPCWSTR,
    _pfn_callback: LPVOID,
    _wsz_url: LPCWSTR,
    _pv_context: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMGetSignedIssuanceLicenseEx(
    _h_env: DRMENVHANDLE,
    _h_issuance_license: DRMPUBHANDLE,
    _u_flags: u32,
    _pb_sym_key: *mut u8,
    _cb_sym_key: u32,
    _wsz_sym_key_type: LPCWSTR,
    _pv_reserved: LPVOID,
    _h_enabling_principal: DRMHANDLE,
    _h_bound_license_clc: usize,
    _pfn_callback: LPVOID,
    _pv_context: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DRMGetUnboundLicenseAttribute(
    h_query_root: DRMQUERYHANDLE,
    wsz_attribute_type: LPCWSTR,
    i_which: u32,
    pe_encoding: *mut u32,
    pc_buffer: *mut u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if wsz_attribute_type.is_null() || pe_encoding.is_null() || pc_buffer.is_null() {
        return E_INVALIDARG;
    }
    let attr = from_wide(wsz_attribute_type);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::UnboundLicense { xml },
    }) = st.handles.get(&h_query_root)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    if i_which == 0 && attr.eq_ignore_ascii_case("raw-xml") {
        std::ptr::write_unaligned(pe_encoding, DRMENCODINGTYPE_STRING);
        let bytes: Vec<u8> = xml
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(|u| u.to_le_bytes())
            .collect();
        return write_bytes_sized(&bytes, pc_buffer, pb_buffer);
    }
    E_DRM_INFO_NOT_IN_LICENSE
}

pub unsafe extern "win64" fn DRMGetUnboundLicenseAttributeCount(
    h_query_root: DRMQUERYHANDLE,
    wsz_attribute_type: LPCWSTR,
    pc_attributes: *mut u32,
) -> HRESULT {
    if wsz_attribute_type.is_null() || pc_attributes.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(HandleEntry {
        kind: HandleKind::UnboundLicense { .. },
    }) = st.handles.get(&h_query_root)
    else {
        return E_DRM_INVALID_HANDLE;
    };
    std::ptr::write_unaligned(pc_attributes, 0);
    S_OK
}

pub unsafe extern "win64" fn DRMGetUnboundLicenseObject(
    h_query_root: DRMQUERYHANDLE,
    wsz_sub_object_type: LPCWSTR,
    _i_which: u32,
    ph_sub_object: *mut DRMQUERYHANDLE,
) -> HRESULT {
    if wsz_sub_object_type.is_null() || ph_sub_object.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_query_root),
        Some(HandleEntry { kind: HandleKind::UnboundLicense { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    E_DRM_NO_MORE_DATA
}

pub unsafe extern "win64" fn DRMGetUnboundLicenseObjectCount(
    h_query_root: DRMQUERYHANDLE,
    wsz_sub_object_type: LPCWSTR,
    pc_sub_objects: *mut u32,
) -> HRESULT {
    if wsz_sub_object_type.is_null() || pc_sub_objects.is_null() {
        return E_INVALIDARG;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_query_root),
        Some(HandleEntry { kind: HandleKind::UnboundLicense { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    std::ptr::write_unaligned(pc_sub_objects, 0);
    S_OK
}

pub unsafe extern "win64" fn DRMLoadLibrary(
    h_env: DRMENVHANDLE,
    _e_specification: u32,
    wsz_library_provider: LPCWSTR,
    _wsz_credentials: LPCWSTR,
    ph_library: *mut DRMHANDLE,
) -> HRESULT {
    if ph_library.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    let name = from_wide_opt(wsz_library_provider).unwrap_or_else(|| "default".to_string());
    let h = alloc_handle(&mut st, HandleKind::Library { name });
    std::ptr::write_unaligned(ph_library, h);
    S_OK
}

pub unsafe extern "win64" fn DRMRegisterRevocationList(
    h_env: DRMENVHANDLE,
    _wsz_revocation_list: LPCWSTR,
) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(
        st.handles.get(&h_env),
        Some(HandleEntry { kind: HandleKind::Environment { .. } })
    ) {
        return E_DRM_INVALID_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn DRMRepair() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DRMVerify(
    _wsz_data: LPCWSTR,
    _pc_expiration_time: *mut u32,
    _wsz_expiration_time: LPWSTR,
    _pe_encoding: *mut u32,
    _pc_data: *mut u32,
    _pb_data: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn __AddMachineCertToLicenseStore(
    _wsz_cert: LPCWSTR,
    _dw_flags: u32,
) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// COM DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn exports_present_in_msdrm_table() {
        let required = [
            "DRMAcquireAdvisories",
            "DRMAcquireIssuanceLicenseTemplate",
            "DRMAcquireLicense",
            "DRMActivate",
            "DRMAddLicense",
            "DRMAddRightWithUser",
            "DRMAttest",
            "DRMCheckSecurity",
            "DRMClearAllRights",
            "DRMCloseEnvironmentHandle",
            "DRMCloseHandle",
            "DRMClosePubHandle",
            "DRMCloseQueryHandle",
            "DRMCloseSession",
            "DRMConstructCertificateChain",
            "DRMCreateBoundLicense",
            "DRMCreateClientSession",
            "DRMCreateEnablingBitsDecryptor",
            "DRMCreateEnablingBitsEncryptor",
            "DRMCreateEnablingPrincipal",
            "DRMCreateIssuanceLicense",
            "DRMCreateLicenseStorageSession",
            "DRMCreateRight",
            "DRMCreateUser",
            "DRMDecode",
            "DRMDeconstructCertificateChain",
            "DRMDecrypt",
            "DRMDeleteLicense",
            "DRMDuplicateEnvironmentHandle",
            "DRMDuplicateHandle",
            "DRMDuplicatePubHandle",
            "DRMDuplicateSession",
            "DRMEncode",
            "DRMEncrypt",
            "DRMEnumerateLicense",
            "DRMGetApplicationSpecificData",
            "DRMGetBoundLicenseAttribute",
            "DRMGetBoundLicenseAttributeCount",
            "DRMGetBoundLicenseObject",
            "DRMGetBoundLicenseObjectCount",
            "DRMGetCertificateChainCount",
            "DRMGetClientVersion",
            "DRMGetEnvironmentInfo",
            "DRMGetInfo",
            "DRMGetIntervalTime",
            "DRMGetIssuanceLicenseInfo",
            "DRMGetIssuanceLicenseTemplate",
            "DRMGetMetaData",
            "DRMGetNameAndDescription",
            "DRMGetOwnerLicense",
            "DRMGetProcAddress",
            "DRMGetRevocationPoint",
            "DRMGetRightExtendedInfo",
            "DRMGetRightInfo",
            "DRMGetSecurityProvider",
            "DRMGetServiceLocation",
            "DRMGetSignedIssuanceLicense",
            "DRMGetSignedIssuanceLicenseEx",
            "DRMGetTime",
            "DRMGetUnboundLicenseAttribute",
            "DRMGetUnboundLicenseAttributeCount",
            "DRMGetUnboundLicenseObject",
            "DRMGetUnboundLicenseObjectCount",
            "DRMGetUsagePolicy",
            "DRMGetUserInfo",
            "DRMGetUserRights",
            "DRMGetUsers",
            "DRMInitEnvironment",
            "DRMIsActivated",
            "DRMIsWindowProtected",
            "DRMLoadLibrary",
            "DRMParseUnboundLicense",
            "DRMRegisterContent",
            "DRMRegisterProtectedWindow",
            "DRMRegisterRevocationList",
            "DRMRepair",
            "DRMSetApplicationSpecificData",
            "DRMSetGlobalOptions",
            "DRMSetIntervalTime",
            "DRMSetMetaData",
            "DRMSetNameAndDescription",
            "DRMSetRevocationPoint",
            "DRMSetUsagePolicy",
            "DRMVerify",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "__AddMachineCertToLicenseStore",
        ];
        assert_eq!(required.len(), 89);
        for sym in required {
            assert!(
                crate::lookup("msdrm.dll", sym).is_some(),
                "missing msdrm.dll!{sym}"
            );
        }
    }

    #[test]
    fn msdrm_environment_session_and_activation_lifecycle() {
        unsafe {
            // Version query
            let mut ver = std::mem::zeroed::<DrmClientVersionInfo>();
            ver.u_struct_version = DRMCLIENTSTRUCTVERSION;
            assert_eq!(DRMGetClientVersion(&mut ver), S_OK);
            assert_eq!(ver.dw_version[0], 6);
            assert_eq!(from_wide(ver.wsz_hierarchy.as_ptr()), "Production");

            ver.u_struct_version = 99;
            assert_eq!(DRMGetClientVersion(&mut ver), E_DRM_INVALID_VERSION);
            assert_eq!(DRMGetClientVersion(std::ptr::null_mut()), E_INVALIDARG);

            // Environment + default library
            let mut h_env: DRMENVHANDLE = 0;
            let mut h_lib: DRMHANDLE = 0;
            assert_eq!(
                DRMInitEnvironment(
                    0,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_env,
                    &mut h_lib
                ),
                S_OK
            );
            assert_ne!(h_env, DRMHANDLE_INVALID);
            assert_ne!(h_lib, DRMHANDLE_INVALID);

            // Client session + activation check
            let mut h_client: DRMHSESSION = 0;
            assert_eq!(
                DRMCreateClientSession(
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_client
                ),
                S_OK
            );
            assert_eq!(
                DRMIsActivated(h_client, DRM_ACTIVATE_MACHINE, std::ptr::null()),
                E_DRM_NEEDS_MACHINE_ACTIVATION
            );
            assert_eq!(
                DRMIsActivated(h_client, DRM_ACTIVATE_GROUPIDENTITY, std::ptr::null()),
                E_DRM_NEEDS_GROUPIDENTITY_ACTIVATION
            );

            // License storage session + add/enum/delete license
            let mut h_store: DRMHSESSION = 0;
            let lic1 = to_wide_z("<XrML>lic-1</XrML>");
            assert_eq!(
                DRMCreateLicenseStorageSession(
                    h_env,
                    h_lib,
                    h_client,
                    0,
                    lic1.as_ptr(),
                    &mut h_store
                ),
                S_OK
            );
            let mut len = 0u32;
            let mut shared = 0;
            assert_eq!(
                DRMEnumerateLicense(h_store, 0, 0, &mut shared, &mut len, std::ptr::null_mut()),
                S_OK
            );
            let mut buf = vec![0u16; len as usize];
            assert_eq!(
                DRMEnumerateLicense(h_store, 0, 0, &mut shared, &mut len, buf.as_mut_ptr()),
                S_OK
            );
            assert_eq!(from_wide(buf.as_ptr()), "<XrML>lic-1</XrML>");
            assert_eq!(
                DRMEnumerateLicense(h_store, 0, 1, &mut shared, &mut len, std::ptr::null_mut()),
                E_DRM_NO_MORE_DATA
            );

            // Window protection tracking
            let fake_hwnd = 0x1234usize as HWND;
            let mut prot = TRUE;
            assert_eq!(DRMIsWindowProtected(fake_hwnd, &mut prot), S_OK);
            assert_eq!(prot, FALSE);
            assert_eq!(DRMRegisterProtectedWindow(h_env, fake_hwnd), S_OK);
            assert_eq!(DRMIsWindowProtected(fake_hwnd, &mut prot), S_OK);
            assert_eq!(prot, TRUE);

            // Cleanup
            assert_eq!(DRMCloseSession(h_store), S_OK);
            assert_eq!(DRMCloseSession(h_client), S_OK);
            assert_eq!(DRMCloseHandle(h_lib), S_OK);
            assert_eq!(DRMCloseEnvironmentHandle(h_env), S_OK);
            assert_eq!(DRMCloseEnvironmentHandle(h_env), E_DRM_INVALID_HANDLE);
        }
    }

    #[test]
    fn msdrm_base64_and_publishing_roundtrip() {
        unsafe {
            let alg = to_wide_z("base64");
            let payload = b"Hello AD RMS!";
            let mut enc_len = 0u32;
            assert_eq!(
                DRMEncode(
                    alg.as_ptr(),
                    payload.len() as u32,
                    payload.as_ptr(),
                    &mut enc_len,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            let mut enc_buf = vec![0u16; enc_len as usize];
            assert_eq!(
                DRMEncode(
                    alg.as_ptr(),
                    payload.len() as u32,
                    payload.as_ptr(),
                    &mut enc_len,
                    enc_buf.as_mut_ptr()
                ),
                S_OK
            );

            let mut dec_len = 0u32;
            assert_eq!(
                DRMDecode(alg.as_ptr(), enc_buf.as_ptr(), &mut dec_len, std::ptr::null_mut()),
                S_OK
            );
            let mut dec_buf = vec![0u8; dec_len as usize];
            assert_eq!(
                DRMDecode(alg.as_ptr(), enc_buf.as_ptr(), &mut dec_len, dec_buf.as_mut_ptr()),
                S_OK
            );
            assert_eq!(&dec_buf, payload);

            // Issuance license + metadata + user + right
            let mut h_il = 0;
            let mut h_user = 0;
            let mut h_right = 0;
            let uname = to_wide_z("alice@example.com");
            let rname = to_wide_z("VIEW");
            assert_eq!(
                DRMCreateIssuanceLicense(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &mut h_il
                ),
                S_OK
            );
            assert_eq!(
                DRMCreateUser(uname.as_ptr(), std::ptr::null(), std::ptr::null(), &mut h_user),
                S_OK
            );
            assert_eq!(
                DRMCreateRight(
                    rname.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_right
                ),
                S_OK
            );
            assert_eq!(DRMAddRightWithUser(h_il, h_right, h_user), S_OK);
            assert_eq!(DRMSetIntervalTime(h_il, 30), S_OK);
            let mut days = 0u32;
            assert_eq!(DRMGetIntervalTime(h_il, &mut days), S_OK);
            assert_eq!(days, 30);

            assert_eq!(DRMClosePubHandle(h_il), S_OK);
            assert_eq!(DRMClosePubHandle(h_user), S_OK);
            assert_eq!(DRMClosePubHandle(h_right), S_OK);
            assert_eq!(DRMRegisterContent(TRUE), S_OK);
        }
    }

    #[test]
    fn msdrm_certificate_chain_and_unaligned_version_query() {
        unsafe {
            let c1 = to_wide_z("<CERT>1</CERT>");
            let c2 = to_wide_z("<CERT>2</CERT>");
            let arr = [c1.as_ptr(), c2.as_ptr()];
            let mut chain_len = 0u32;
            assert_eq!(
                DRMConstructCertificateChain(2, arr.as_ptr(), &mut chain_len, std::ptr::null_mut()),
                S_OK
            );
            let mut chain = vec![0u16; chain_len as usize];
            assert_eq!(
                DRMConstructCertificateChain(2, arr.as_ptr(), &mut chain_len, chain.as_mut_ptr()),
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(DRMGetCertificateChainCount(chain.as_ptr(), &mut count), S_OK);
            assert_eq!(count, 2);

            let mut part_len = 0u32;
            assert_eq!(
                DRMDeconstructCertificateChain(chain.as_ptr(), 1, &mut part_len, std::ptr::null_mut()),
                S_OK
            );
            let mut part = vec![0u16; part_len as usize];
            assert_eq!(
                DRMDeconstructCertificateChain(chain.as_ptr(), 1, &mut part_len, part.as_mut_ptr()),
                S_OK
            );
            assert_eq!(from_wide(part.as_ptr()), "<CERT>2</CERT>");
            assert_eq!(
                DRMDeconstructCertificateChain(chain.as_ptr(), 2, &mut part_len, std::ptr::null_mut()),
                E_DRM_NO_MORE_DATA
            );

            // Unaligned DrmClientVersionInfo write
            let mut raw = vec![0u8; std::mem::size_of::<DrmClientVersionInfo>() + 8];
            let unaligned = raw.as_mut_ptr().add(1) as *mut DrmClientVersionInfo;
            assert_eq!(DRMGetClientVersion(unaligned), S_OK);
            let info = std::ptr::read_unaligned(unaligned);
            assert_eq!(info.u_struct_version, DRMCLIENTSTRUCTVERSION);

            // MaybeUninit DrmClientVersionInfo where only u_struct_version is initialized
            let mut uninit = std::mem::MaybeUninit::<DrmClientVersionInfo>::uninit();
            let ptr = uninit.as_mut_ptr();
            std::ptr::addr_of_mut!((*ptr).u_struct_version).write(DRMCLIENTSTRUCTVERSION);
            assert_eq!(DRMGetClientVersion(ptr), S_OK);
            let init_info = uninit.assume_init();
            assert_eq!(init_info.u_struct_version, DRMCLIENTSTRUCTVERSION);
            assert_eq!(from_wide(init_info.wsz_hierarchy.as_ptr()), "Production");
        }
    }

    #[test]
    fn msdrm_enum_users_and_rights_after_closing_source_handles() {
        unsafe {
            let mut h_il = 0;
            let mut h_user = 0;
            let mut h_r1 = 0;
            let mut h_r2 = 0;
            let uname = to_wide_z("bob@example.com");
            let r1_name = to_wide_z("VIEW");
            let r2_name = to_wide_z("EDIT");

            assert_eq!(
                DRMCreateIssuanceLicense(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &mut h_il,
                ),
                S_OK
            );
            assert_eq!(
                DRMCreateUser(uname.as_ptr(), std::ptr::null(), std::ptr::null(), &mut h_user),
                S_OK
            );
            assert_eq!(
                DRMCreateRight(
                    r1_name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_r1,
                ),
                S_OK
            );
            assert_eq!(
                DRMCreateRight(
                    r2_name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut h_r2,
                ),
                S_OK
            );

            assert_eq!(DRMAddRightWithUser(h_il, h_r1, h_user), S_OK);
            assert_eq!(DRMAddRightWithUser(h_il, h_r2, h_user), S_OK);

            // Close original handles immediately; IssuanceLicense must retain snapshotted records.
            assert_eq!(DRMClosePubHandle(h_user), S_OK);
            assert_eq!(DRMClosePubHandle(h_r1), S_OK);
            assert_eq!(DRMClosePubHandle(h_r2), S_OK);

            // Enumerate user handle via DRMGetUsers
            let mut h_enum_user = 0;
            assert_eq!(DRMGetUsers(h_il, 0, &mut h_enum_user), S_OK);
            assert_eq!(DRMGetUsers(h_il, 1, &mut h_enum_user), E_DRM_NO_MORE_DATA);

            let mut ulen = 0u32;
            assert_eq!(
                DRMGetUserInfo(
                    h_enum_user,
                    &mut ulen,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            let mut ubuf = vec![0u16; ulen as usize];
            assert_eq!(
                DRMGetUserInfo(
                    h_enum_user,
                    &mut ulen,
                    ubuf.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(from_wide(ubuf.as_ptr()), "bob@example.com");

            // Enumerate rights using the fresh handle returned by DRMGetUsers
            let mut out_r0 = 0;
            let mut out_r1 = 0;
            let mut out_r2 = 0;
            assert_eq!(DRMGetUserRights(h_il, h_enum_user, 0, &mut out_r0), S_OK);
            assert_eq!(DRMGetUserRights(h_il, h_enum_user, 1, &mut out_r1), S_OK);
            assert_eq!(DRMGetUserRights(h_il, h_enum_user, 2, &mut out_r2), E_DRM_NO_MORE_DATA);

            let mut names = Vec::new();
            for hr_handle in [out_r0, out_r1] {
                let mut rlen = 0u32;
                assert_eq!(
                    DRMGetRightInfo(
                        hr_handle,
                        &mut rlen,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    S_OK
                );
                let mut rbuf = vec![0u16; rlen as usize];
                assert_eq!(
                    DRMGetRightInfo(
                        hr_handle,
                        &mut rlen,
                        rbuf.as_mut_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    S_OK
                );
                names.push(from_wide(rbuf.as_ptr()));
                assert_eq!(DRMClosePubHandle(hr_handle), S_OK);
            }
            assert_eq!(names, vec!["VIEW".to_string(), "EDIT".to_string()]);

            assert_eq!(DRMClosePubHandle(h_enum_user), S_OK);
            assert_eq!(DRMClosePubHandle(h_il), S_OK);
        }
    }
}
