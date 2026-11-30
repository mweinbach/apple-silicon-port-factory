// Ported from Wine 11.23 dlls/winbio/ (LGPL-2.1-or-later)

//! `winbio.dll`: Windows Biometric Framework (WBF).
//!
//! Exports all 74 functions from `winbio.spec` (including ordinals 1 and 2:
//! `WinBioNotifyPasswordChange` and `_BioLogonIdentifiedUser`), with real
//! session and framework handle management, service provider / unit / database
//! enumeration, `WinBioFree`, `WinBioGetProperty`/`WinBioSetProperty`, policy
//! & credential state queries, and DPAPI-backed `WinBioProtectData`/
//! `WinBioUnprotectData`.

use crate::com::{guid, Guid};
use crate::misc::crypt32;
use crate::strings::write_wide_z;
use crate::types::{
    BOOL, BOOLEAN, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT,
    LPCWSTR, LPVOID, S_OK,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "WinBioNotifyPasswordChange"),
    (2, "_BioLogonIdentifiedUser"),
];

// ---------------------------------------------------------------------------
// WinBio types, constants, and error codes (winbio_types.h / winbio_err.h)
// ---------------------------------------------------------------------------

pub type WINBIO_SESSION_HANDLE = u32;
pub type WINBIO_FRAMEWORK_HANDLE = u32;
pub type WINBIO_UNIT_ID = u32;
pub type WINBIO_BIOMETRIC_TYPE = u32;
pub type WINBIO_POOL_TYPE = u32;
pub type WINBIO_PROPERTY_TYPE = u32;
pub type WINBIO_PROPERTY_ID = u32;
pub type WINBIO_BIOMETRIC_SUBTYPE = u8;

pub const WINBIO_MAX_STRING_LEN: usize = 256;

// Biometric factor bitmask flags
pub const WINBIO_TYPE_MULTIPLE: u32 = 0x8000_0000;
pub const WINBIO_TYPE_FACIAL_FEATURES: u32 = 0x0000_0002;
pub const WINBIO_TYPE_VOICE: u32 = 0x0000_0004;
pub const WINBIO_TYPE_FINGERPRINT: u32 = 0x0000_0008;
pub const WINBIO_TYPE_IRIS: u32 = 0x0000_0010;
pub const WINBIO_TYPE_RETINA: u32 = 0x0000_0020;
pub const WINBIO_TYPE_HAND_GEOMETRY: u32 = 0x0000_0040;
pub const WINBIO_TYPE_SIGNATURE_DYNAMICS: u32 = 0x0000_0080;
pub const WINBIO_TYPE_KEYSTROKE_DYNAMICS: u32 = 0x0000_0100;
pub const WINBIO_TYPE_LIP_MOVEMENT: u32 = 0x0000_0200;
pub const WINBIO_TYPE_THERMAL_FACE_IMAGE: u32 = 0x0000_0400;
pub const WINBIO_TYPE_THERMAL_HAND_IMAGE: u32 = 0x0000_0800;
pub const WINBIO_TYPE_GAIT: u32 = 0x0000_1000;
pub const WINBIO_TYPE_SCENT: u32 = 0x0000_2000;
pub const WINBIO_TYPE_DNA: u32 = 0x0000_4000;
pub const WINBIO_TYPE_EAR_SHAPE: u32 = 0x0000_8000;
pub const WINBIO_TYPE_FINGER_GEOMETRY: u32 = 0x0001_0000;
pub const WINBIO_TYPE_PALM_PRINT: u32 = 0x0002_0000;
pub const WINBIO_TYPE_VEIN_PATTERN: u32 = 0x0004_0000;
pub const WINBIO_TYPE_FOOT_PRINT: u32 = 0x0008_0000;

// Pool types
pub const WINBIO_POOL_UNKNOWN: u32 = 0;
pub const WINBIO_POOL_SYSTEM: u32 = 1;
pub const WINBIO_POOL_PRIVATE: u32 = 2;

// Property types & IDs
pub const WINBIO_PROPERTY_TYPE_SESSION: u32 = 1;
pub const WINBIO_PROPERTY_TYPE_UNIT: u32 = 2;
pub const WINBIO_PROPERTY_TYPE_TEMPLATE: u32 = 3;
pub const WINBIO_PROPERTY_TYPE_ACCOUNT: u32 = 4;

pub const WINBIO_PROPERTY_SAMPLE_HINT: u32 = 1;
pub const WINBIO_PROPERTY_EXTENDED_SENSOR_INFO: u32 = 2;
pub const WINBIO_PROPERTY_ANTI_SPOOF_POLICY: u32 = 3;

// Setting source & credential state
pub const WINBIO_SETTING_SOURCE_DEFAULT: u32 = 1;
pub const WINBIO_CREDENTIAL_SET: u32 = 1;
pub const WINBIO_CREDENTIAL_NOT_SET: u32 = 2;

// Error codes (winbio_err.h)
pub const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
pub const WINBIO_E_UNSUPPORTED_FACTOR: HRESULT = 0x8009_8001u32 as i32;
pub const WINBIO_E_INVALID_UNIT: HRESULT = 0x8009_8002u32 as i32;
pub const WINBIO_E_UNKNOWN_ID: HRESULT = 0x8009_8003u32 as i32;
pub const WINBIO_E_NO_MATCH: HRESULT = 0x8009_8005u32 as i32;
pub const WINBIO_E_DATABASE_NO_MORE_RECORDS: HRESULT = 0x8009_8020u32 as i32;
pub const WINBIO_E_INVALID_PROPERTY_TYPE: HRESULT = 0x8009_8034u32 as i32;
pub const WINBIO_E_INVALID_PROPERTY_ID: HRESULT = 0x8009_8035u32 as i32;
pub const WINBIO_E_UNSUPPORTED_PROPERTY: HRESULT = 0x8009_8036u32 as i32;
pub const WINBIO_E_DISABLED: HRESULT = 0x8009_8045u32 as i32;

const DEFAULT_BSP_GUID: Guid = guid("0c580f12-2d1b-4449-9072-73156b2f6c10");

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WinBioVersion {
    pub major_version: u32,
    pub minor_version: u32,
}
const _: () = assert!(std::mem::size_of::<WinBioVersion>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinBioUnitSchema {
    pub unit_id: WINBIO_UNIT_ID,
    pub pool_type: WINBIO_POOL_TYPE,
    pub biometric_factor: WINBIO_BIOMETRIC_TYPE,
    pub sensor_sub_type: u32,
    pub capabilities: u32,
    pub device_instance_id: [u16; WINBIO_MAX_STRING_LEN],
    pub description: [u16; WINBIO_MAX_STRING_LEN],
    pub manufacturer: [u16; WINBIO_MAX_STRING_LEN],
    pub model: [u16; WINBIO_MAX_STRING_LEN],
    pub serial_number: [u16; WINBIO_MAX_STRING_LEN],
    pub firmware_version: WinBioVersion,
}
const _: () = assert!(std::mem::size_of::<WinBioUnitSchema>() == 2588);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinBioStorageSchema {
    pub biometric_factor: WINBIO_BIOMETRIC_TYPE,
    pub database_id: Guid,
    pub data_format: Guid,
    pub attributes: u32,
    pub file_path: [u16; WINBIO_MAX_STRING_LEN],
    pub connection_string: [u16; WINBIO_MAX_STRING_LEN],
}
const _: () = assert!(std::mem::size_of::<WinBioStorageSchema>() == 1064);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinBioBspSchema {
    pub biometric_factor: WINBIO_BIOMETRIC_TYPE,
    pub bsp_id: Guid,
    pub description: [u16; WINBIO_MAX_STRING_LEN],
    pub vendor: [u16; WINBIO_MAX_STRING_LEN],
    pub version: WinBioVersion,
}
const _: () = assert!(std::mem::size_of::<WinBioBspSchema>() == 1052);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WinBioAntiSpoofPolicy {
    pub action: u32,
    pub source: u32,
}
const _: () = assert!(std::mem::size_of::<WinBioAntiSpoofPolicy>() == 8);

// ---------------------------------------------------------------------------
// Internal session & framework state
// ---------------------------------------------------------------------------

struct BioSession {
    factor: WINBIO_BIOMETRIC_TYPE,
    pool_type: WINBIO_POOL_TYPE,
    properties: HashMap<(u32, u32), Vec<u8>>,
}

#[derive(Default)]
struct WinBioState {
    sessions: HashMap<WINBIO_SESSION_HANDLE, BioSession>,
    frameworks: HashSet<WINBIO_FRAMEWORK_HANDLE>,
    ngc_sessions: HashSet<usize>,
}

static NEXT_SESSION: AtomicU32 = AtomicU32::new(0x5742_0001);
static NEXT_FRAMEWORK: AtomicU32 = AtomicU32::new(0x5746_0001);

fn bio_state() -> &'static Mutex<WinBioState> {
    static STATE: OnceLock<Mutex<WinBioState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WinBioState::default()))
}

fn is_valid_factor(factor: WINBIO_BIOMETRIC_TYPE) -> bool {
    factor != 0
}

fn has_session(h: WINBIO_SESSION_HANDLE) -> bool {
    h != 0
        && bio_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .contains_key(&h)
}

// ============================================================================
// Core WinBio session, enumeration, memory, and property APIs
// ============================================================================

pub unsafe extern "win64" fn WinBioOpenSession(
    factor: WINBIO_BIOMETRIC_TYPE,
    pool_type: WINBIO_POOL_TYPE,
    _flags: u32,
    _unit_array: *const WINBIO_UNIT_ID,
    _unit_count: usize,
    _database_id: *const Guid,
    session_handle: *mut WINBIO_SESSION_HANDLE,
) -> HRESULT {
    if session_handle.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(session_handle, 0);
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    if pool_type != WINBIO_POOL_SYSTEM && pool_type != WINBIO_POOL_PRIVATE {
        return E_INVALIDARG;
    }
    let h = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sessions
        .insert(
            h,
            BioSession {
                factor,
                pool_type,
                properties: HashMap::new(),
            },
        );
    std::ptr::write_unaligned(session_handle, h);
    S_OK
}

pub unsafe extern "win64" fn WinBioCloseSession(session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    if session_handle == 0 {
        return E_HANDLE;
    }
    let removed = bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sessions
        .remove(&session_handle)
        .is_some();
    if removed { S_OK } else { E_HANDLE }
}

pub unsafe extern "win64" fn WinBioFree(address: LPVOID) -> HRESULT {
    if !address.is_null() {
        crate::heap::free(address);
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioEnumBiometricUnits(
    factor: WINBIO_BIOMETRIC_TYPE,
    unit_schema_array: *mut *mut WinBioUnitSchema,
    unit_count: *mut usize,
) -> HRESULT {
    if unit_schema_array.is_null() || unit_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(unit_schema_array, std::ptr::null_mut());
    std::ptr::write_unaligned(unit_count, 0);
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    // No Windows WBDI hardware biometric units are attached on Apple Silicon hosts.
    S_OK
}

pub unsafe extern "win64" fn WinBioEnumDatabases(
    factor: WINBIO_BIOMETRIC_TYPE,
    storage_schema_array: *mut *mut WinBioStorageSchema,
    storage_count: *mut usize,
) -> HRESULT {
    if storage_schema_array.is_null() || storage_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(storage_schema_array, std::ptr::null_mut());
    std::ptr::write_unaligned(storage_count, 0);
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioEnumServiceProviders(
    factor: WINBIO_BIOMETRIC_TYPE,
    bsp_schema_array: *mut *mut WinBioBspSchema,
    bsp_count: *mut usize,
) -> HRESULT {
    if bsp_schema_array.is_null() || bsp_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(bsp_schema_array, std::ptr::null_mut());
    std::ptr::write_unaligned(bsp_count, 0);
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    let ptr = crate::heap::alloc(std::mem::size_of::<WinBioBspSchema>(), true) as *mut WinBioBspSchema;
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut schema = WinBioBspSchema {
        biometric_factor: factor,
        bsp_id: DEFAULT_BSP_GUID,
        description: [0u16; WINBIO_MAX_STRING_LEN],
        vendor: [0u16; WINBIO_MAX_STRING_LEN],
        version: WinBioVersion {
            major_version: 1,
            minor_version: 0,
        },
    };
    write_wide_z(
        schema.description.as_mut_ptr(),
        WINBIO_MAX_STRING_LEN,
        "Windows Biometric Service Provider",
    );
    write_wide_z(
        schema.vendor.as_mut_ptr(),
        WINBIO_MAX_STRING_LEN,
        "Microsoft Corporation",
    );
    std::ptr::write_unaligned(ptr, schema);
    std::ptr::write_unaligned(bsp_schema_array, ptr);
    std::ptr::write_unaligned(bsp_count, 1);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetProperty(
    session_handle: WINBIO_SESSION_HANDLE,
    property_type: WINBIO_PROPERTY_TYPE,
    property_id: WINBIO_PROPERTY_ID,
    _unit_id: WINBIO_UNIT_ID,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    property_buffer: *mut LPVOID,
    property_buffer_size: *mut usize,
) -> HRESULT {
    if property_buffer.is_null() || property_buffer_size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(property_buffer, std::ptr::null_mut());
    std::ptr::write_unaligned(property_buffer_size, 0);

    let custom = {
        let st = bio_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(sess) = st.sessions.get(&session_handle) else {
            return E_HANDLE;
        };
        let _ = (sess.factor, sess.pool_type);
        sess.properties.get(&(property_type, property_id)).cloned()
    };

    if let Some(bytes) = custom {
        let buf = crate::heap::alloc(bytes.len().max(1), true) as *mut u8;
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        }
        std::ptr::write_unaligned(property_buffer, buf as LPVOID);
        std::ptr::write_unaligned(property_buffer_size, bytes.len());
        return S_OK;
    }

    match property_id {
        WINBIO_PROPERTY_SAMPLE_HINT => {
            let buf = crate::heap::alloc(4, true) as *mut u32;
            if buf.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(buf, 4u32);
            std::ptr::write_unaligned(property_buffer, buf as LPVOID);
            std::ptr::write_unaligned(property_buffer_size, 4);
            S_OK
        }
        WINBIO_PROPERTY_ANTI_SPOOF_POLICY => {
            let sz = std::mem::size_of::<WinBioAntiSpoofPolicy>();
            let buf = crate::heap::alloc(sz, true) as *mut WinBioAntiSpoofPolicy;
            if buf.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(buf, WinBioAntiSpoofPolicy { action: 0, source: 0 });
            std::ptr::write_unaligned(property_buffer, buf as LPVOID);
            std::ptr::write_unaligned(property_buffer_size, sz);
            S_OK
        }
        WINBIO_PROPERTY_EXTENDED_SENSOR_INFO => WINBIO_E_INVALID_UNIT,
        0 => WINBIO_E_INVALID_PROPERTY_ID,
        _ => WINBIO_E_UNSUPPORTED_PROPERTY,
    }
}

pub unsafe extern "win64" fn WinBioSetProperty(
    session_handle: WINBIO_SESSION_HANDLE,
    property_type: WINBIO_PROPERTY_TYPE,
    property_id: WINBIO_PROPERTY_ID,
    _unit_id: WINBIO_UNIT_ID,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    property_buffer: LPVOID,
    property_buffer_size: usize,
) -> HRESULT {
    if property_buffer_size > 0 && property_buffer.is_null() {
        return E_INVALIDARG;
    }
    if property_type == 0 {
        return WINBIO_E_INVALID_PROPERTY_TYPE;
    }
    if property_id == 0 {
        return WINBIO_E_INVALID_PROPERTY_ID;
    }
    let data = if property_buffer_size == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(property_buffer as *const u8, property_buffer_size).to_vec()
    };
    let mut st = bio_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = st.sessions.get_mut(&session_handle) else {
        return E_HANDLE;
    };
    sess.properties.insert((property_type, property_id), data);
    S_OK
}

// ============================================================================
// Settings, Policy, Credentials, Focus & Protection APIs
// ============================================================================

pub unsafe extern "win64" fn WinBioGetEnabledSetting(
    value: *mut BOOLEAN,
    source: *mut u32,
) -> HRESULT {
    if value.is_null() || source.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 0);
    std::ptr::write_unaligned(source, WINBIO_SETTING_SOURCE_DEFAULT);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetLogonSetting(
    value: *mut BOOLEAN,
    source: *mut u32,
) -> HRESULT {
    WinBioGetEnabledSetting(value, source)
}

pub unsafe extern "win64" fn WinBioGetDomainLogonSetting(
    value: *mut BOOLEAN,
    source: *mut u32,
) -> HRESULT {
    WinBioGetEnabledSetting(value, source)
}

pub unsafe extern "win64" fn WinBioGetEnrolledFactors(
    _account_owner: LPVOID,
    enrolled_factors: *mut WINBIO_BIOMETRIC_TYPE,
) -> HRESULT {
    if enrolled_factors.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(enrolled_factors, 0);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetCredentialState(
    _identity: LPVOID,
    _cred_type: u32,
    credential_state: *mut u32,
) -> HRESULT {
    if credential_state.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(credential_state, WINBIO_CREDENTIAL_NOT_SET);
    S_OK
}

pub unsafe extern "win64" fn WinBioAcquireFocus() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioReleaseFocus() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioWait(session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    if has_session(session_handle) { S_OK } else { E_HANDLE }
}

pub unsafe extern "win64" fn WinBioCancel(session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    if has_session(session_handle) { S_OK } else { E_HANDLE }
}

pub unsafe extern "win64" fn WinBioAsyncOpenFramework(
    _notification_method: u32,
    _target_window: HANDLE,
    _message_code: u32,
    _callback_routine: LPVOID,
    _user_data: LPVOID,
    _asynchronous_open: BOOL,
    framework_handle: *mut WINBIO_FRAMEWORK_HANDLE,
) -> HRESULT {
    if framework_handle.is_null() {
        return E_POINTER;
    }
    let h = NEXT_FRAMEWORK.fetch_add(1, Ordering::Relaxed);
    bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .frameworks
        .insert(h);
    std::ptr::write_unaligned(framework_handle, h);
    S_OK
}

pub unsafe extern "win64" fn WinBioCloseFramework(
    framework_handle: WINBIO_FRAMEWORK_HANDLE,
) -> HRESULT {
    if framework_handle == 0 {
        return E_HANDLE;
    }
    let removed = bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .frameworks
        .remove(&framework_handle);
    if removed { S_OK } else { E_HANDLE }
}

pub unsafe extern "win64" fn WinBioAsyncOpenSession(
    factor: WINBIO_BIOMETRIC_TYPE,
    pool_type: WINBIO_POOL_TYPE,
    flags: u32,
    unit_array: *const WINBIO_UNIT_ID,
    unit_count: usize,
    database_id: *const Guid,
    _notification_method: u32,
    _target_window: HANDLE,
    _message_code: usize,
    _callback_routine: LPVOID,
    _user_data: LPVOID,
    _asynchronous_open: usize,
    session_handle: *mut WINBIO_SESSION_HANDLE,
) -> HRESULT {
    WinBioOpenSession(
        factor,
        pool_type,
        flags,
        unit_array,
        unit_count,
        database_id,
        session_handle,
    )
}

pub unsafe extern "win64" fn WinBioProtectData(
    _identity: LPVOID,
    _factor: WINBIO_BIOMETRIC_TYPE,
    data: *const u8,
    data_size: usize,
    protected_data: *mut *mut u8,
    protected_data_size: *mut usize,
) -> HRESULT {
    if protected_data.is_null() || protected_data_size.is_null() || (data_size > 0 && data.is_null()) {
        return E_INVALIDARG;
    }
    let plain = if data_size == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data, data_size)
    };
    let Some(enc) = crypt32::dpapi_protect_bytes(false, "WinBioProtectData", b"winbio-v1", plain)
    else {
        return E_OUTOFMEMORY;
    };
    let out = crate::heap::alloc(enc.len().max(1), false) as *mut u8;
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    if !enc.is_empty() {
        std::ptr::copy_nonoverlapping(enc.as_ptr(), out, enc.len());
    }
    std::ptr::write_unaligned(protected_data, out);
    std::ptr::write_unaligned(protected_data_size, enc.len());
    S_OK
}

pub unsafe extern "win64" fn WinBioProtectDataWithPolicy(
    identity: LPVOID,
    factor: WINBIO_BIOMETRIC_TYPE,
    data: *const u8,
    data_size: usize,
    _policy: LPVOID,
    protected_data: *mut *mut u8,
    protected_data_size: *mut usize,
) -> HRESULT {
    WinBioProtectData(
        identity,
        factor,
        data,
        data_size,
        protected_data,
        protected_data_size,
    )
}

pub unsafe extern "win64" fn WinBioUnprotectData(
    protected_data: *const u8,
    protected_data_size: usize,
    data: *mut *mut u8,
    data_size: *mut usize,
) -> HRESULT {
    if protected_data.is_null() || data.is_null() || data_size.is_null() {
        return E_INVALIDARG;
    }
    let blob = std::slice::from_raw_parts(protected_data, protected_data_size);
    let Some((_, plain)) = crypt32::dpapi_unprotect_bytes(b"winbio-v1", blob) else {
        return E_INVALIDARG;
    };
    let out = crate::heap::alloc(plain.len().max(1), false) as *mut u8;
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    if !plain.is_empty() {
        std::ptr::copy_nonoverlapping(plain.as_ptr(), out, plain.len());
    }
    std::ptr::write_unaligned(data, out);
    std::ptr::write_unaligned(data_size, plain.len());
    S_OK
}

// ============================================================================
// Remaining WinBio exports (winbio.spec — full 74-export parity)
// ============================================================================

pub unsafe extern "win64" fn WinBioNotifyPasswordChange(
    _user_sid: LPVOID,
    _old_password: LPCWSTR,
    _new_password: LPCWSTR,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn _BioLogonIdentifiedUser(_session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioAsyncEnumBiometricUnits(
    framework_handle: WINBIO_FRAMEWORK_HANDLE,
    factor: WINBIO_BIOMETRIC_TYPE,
) -> HRESULT {
    if !bio_state().lock().unwrap_or_else(|e| e.into_inner()).frameworks.contains(&framework_handle) {
        return E_HANDLE;
    }
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioAsyncEnumDatabases(
    framework_handle: WINBIO_FRAMEWORK_HANDLE,
    factor: WINBIO_BIOMETRIC_TYPE,
) -> HRESULT {
    if !bio_state().lock().unwrap_or_else(|e| e.into_inner()).frameworks.contains(&framework_handle) {
        return E_HANDLE;
    }
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioAsyncEnumServiceProviders(
    framework_handle: WINBIO_FRAMEWORK_HANDLE,
    factor: WINBIO_BIOMETRIC_TYPE,
) -> HRESULT {
    if !bio_state().lock().unwrap_or_else(|e| e.into_inner()).frameworks.contains(&framework_handle) {
        return E_HANDLE;
    }
    if !is_valid_factor(factor) {
        return WINBIO_E_UNSUPPORTED_FACTOR;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioAsyncMonitorFrameworkChanges(
    framework_handle: WINBIO_FRAMEWORK_HANDLE,
    _change_type: u32,
) -> HRESULT {
    if !bio_state().lock().unwrap_or_else(|e| e.into_inner()).frameworks.contains(&framework_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioCaptureSample(
    session_handle: WINBIO_SESSION_HANDLE,
    _purpose: u8,
    _format: u8,
    _unit_id: *mut WINBIO_UNIT_ID,
    _sample: *mut LPVOID,
    _sample_size: *mut usize,
    _reject_detail: *mut u32,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioCaptureSampleWithCallback(
    session_handle: WINBIO_SESSION_HANDLE,
    _purpose: u8,
    _format: u8,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioControlUnit(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
    _component: u32,
    _control_code: u32,
    _send_buffer: *const u8,
    _send_buffer_size: usize,
    _receive_buffer: *mut u8,
    _receive_buffer_size: usize,
    _receive_data_size: *mut usize,
    _operation_status: *mut u32,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioControlUnitPrivileged(
    session_handle: WINBIO_SESSION_HANDLE,
    unit_id: WINBIO_UNIT_ID,
    component: u32,
    control_code: u32,
    send_buffer: *const u8,
    send_buffer_size: usize,
    receive_buffer: *mut u8,
    receive_buffer_size: usize,
    receive_data_size: *mut usize,
    operation_status: *mut u32,
) -> HRESULT {
    WinBioControlUnit(
        session_handle,
        unit_id,
        component,
        control_code,
        send_buffer,
        send_buffer_size,
        receive_buffer,
        receive_buffer_size,
        receive_data_size,
        operation_status,
    )
}

pub unsafe extern "win64" fn WinBioDeleteTemplate(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioDiscardTicket(
    session_handle: WINBIO_SESSION_HANDLE,
    _ticket: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioEnrollAuthorize(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
    _nonce: *const u8,
    _nonce_size: usize,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnrollBegin(
    session_handle: WINBIO_SESSION_HANDLE,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    _unit_id: WINBIO_UNIT_ID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnrollCapture(
    session_handle: WINBIO_SESSION_HANDLE,
    _reject_detail: *mut u32,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnrollCaptureWithCallback(
    session_handle: WINBIO_SESSION_HANDLE,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnrollCommit(
    session_handle: WINBIO_SESSION_HANDLE,
    _identity: LPVOID,
    _is_new_template: *mut BOOLEAN,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnrollDiscard(session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioEnrollRevoke(session_handle: WINBIO_SESSION_HANDLE) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioEnrollSelect(
    session_handle: WINBIO_SESSION_HANDLE,
    _selector_value: u64,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioEnumEnrollments(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
    _identity: LPVOID,
    sub_factor_array: *mut *mut WINBIO_BIOMETRIC_SUBTYPE,
    sub_factor_count: *mut usize,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    if sub_factor_array.is_null() || sub_factor_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(sub_factor_array, std::ptr::null_mut());
    std::ptr::write_unaligned(sub_factor_count, 0);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetCredentialWithTicket(
    session_handle: WINBIO_SESSION_HANDLE,
    _ticket: LPVOID,
    _cred_buffer: *mut *mut u8,
    _cred_size: *mut usize,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioGetGestureMetadata(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
    _metadata: *mut LPVOID,
    _metadata_size: *mut usize,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioGetLastBioUseTime(
    _identity: LPVOID,
    last_use_time: *mut u64,
) -> HRESULT {
    if last_use_time.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(last_use_time, 0);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetPolicyProtectionSupport(
    _factor: WINBIO_BIOMETRIC_TYPE,
    is_supported: *mut BOOL,
) -> HRESULT {
    if is_supported.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(is_supported, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WinBioGetProtectionPolicy(
    _identity: LPVOID,
    _factor: WINBIO_BIOMETRIC_TYPE,
    _policy: *mut LPVOID,
    _policy_size: *mut usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioIdentify(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: *mut WINBIO_UNIT_ID,
    _identity: LPVOID,
    _sub_factor: *mut WINBIO_BIOMETRIC_SUBTYPE,
    _reject_detail: *mut u32,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioIdentifyAndReleaseTicket(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: *mut WINBIO_UNIT_ID,
    _identity: LPVOID,
    _sub_factor: *mut WINBIO_BIOMETRIC_SUBTYPE,
    _reject_detail: *mut u32,
    _ticket: *mut LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioIdentifyWithCallback(
    session_handle: WINBIO_SESSION_HANDLE,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioLocateSensor(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: *mut WINBIO_UNIT_ID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioLocateSensorWithCallback(
    session_handle: WINBIO_SESSION_HANDLE,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioLockUnit(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioLogonIdentifiedUser(
    session_handle: WINBIO_SESSION_HANDLE,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_UNKNOWN_ID
}

pub unsafe extern "win64" fn WinBioMonitorPresence(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioNgcOpenAuthorizationSession(
    _factor: WINBIO_BIOMETRIC_TYPE,
    _identity: LPVOID,
    session_handle: *mut HANDLE,
) -> HRESULT {
    if session_handle.is_null() {
        return E_POINTER;
    }
    let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed) as usize;
    bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ngc_sessions
        .insert(id);
    std::ptr::write_unaligned(session_handle, id as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn WinBioNgcCloseAuthorizationSession(session_handle: HANDLE) -> HRESULT {
    if session_handle.is_null() {
        return E_HANDLE;
    }
    let removed = bio_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ngc_sessions
        .remove(&(session_handle as usize));
    if removed { S_OK } else { E_HANDLE }
}

pub unsafe extern "win64" fn WinBioNgcAuthorizeEnrollment(
    _session_handle: HANDLE,
    _nonce: *const u8,
    _nonce_size: usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioNgcGetAuthorizationWithTicket(
    _session_handle: HANDLE,
    _ticket: LPVOID,
    _auth_buffer: *mut *mut u8,
    _auth_size: *mut usize,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioRegisterEventMonitor(
    session_handle: WINBIO_SESSION_HANDLE,
    _event_type: u32,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioUnregisterEventMonitor(
    session_handle: WINBIO_SESSION_HANDLE,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn WinBioRegisterServiceMonitor(
    _event_type: u32,
    _callback: LPVOID,
    _callback_context: LPVOID,
    _handle: *mut HANDLE,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WinBioUnregisterServiceMonitor(_handle: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioRemoveAllCredentials() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioRemoveAllDomainCredentials() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioRemoveCredential(
    _identity: LPVOID,
    _cred_type: u32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WinBioSetCredential(
    _cred_type: u32,
    _cred_buffer: *const u8,
    _cred_size: usize,
    _cred_format: u32,
) -> HRESULT {
    WINBIO_E_DISABLED
}

pub unsafe extern "win64" fn WinBioSetMSACredential(
    _identity: LPVOID,
    _cred_buffer: *const u8,
    _cred_size: usize,
) -> HRESULT {
    WINBIO_E_DISABLED
}

pub unsafe extern "win64" fn WinBioUnlockUnit(
    session_handle: WINBIO_SESSION_HANDLE,
    _unit_id: WINBIO_UNIT_ID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioVerify(
    session_handle: WINBIO_SESSION_HANDLE,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    _unit_id: *mut WINBIO_UNIT_ID,
    match_out: *mut BOOLEAN,
    _reject_detail: *mut u32,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    if !match_out.is_null() {
        std::ptr::write_unaligned(match_out, 0);
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioVerifyAndReleaseTicket(
    session_handle: WINBIO_SESSION_HANDLE,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    _unit_id: *mut WINBIO_UNIT_ID,
    match_out: *mut BOOLEAN,
    _reject_detail: *mut u32,
    _ticket: *mut LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    if !match_out.is_null() {
        std::ptr::write_unaligned(match_out, 0);
    }
    WINBIO_E_INVALID_UNIT
}

pub unsafe extern "win64" fn WinBioVerifyWithCallback(
    session_handle: WINBIO_SESSION_HANDLE,
    _identity: LPVOID,
    _sub_factor: WINBIO_BIOMETRIC_SUBTYPE,
    _callback: LPVOID,
    _callback_context: LPVOID,
) -> HRESULT {
    if !has_session(session_handle) {
        return E_HANDLE;
    }
    WINBIO_E_INVALID_UNIT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;

    #[test]
    fn exports_and_ordinals_present_in_winbio_table() {
        let required = [
            "WinBioNotifyPasswordChange",
            "_BioLogonIdentifiedUser",
            "WinBioAcquireFocus",
            "WinBioAsyncEnumBiometricUnits",
            "WinBioAsyncEnumDatabases",
            "WinBioAsyncEnumServiceProviders",
            "WinBioAsyncMonitorFrameworkChanges",
            "WinBioAsyncOpenFramework",
            "WinBioAsyncOpenSession",
            "WinBioCancel",
            "WinBioCaptureSample",
            "WinBioCaptureSampleWithCallback",
            "WinBioCloseFramework",
            "WinBioCloseSession",
            "WinBioControlUnit",
            "WinBioControlUnitPrivileged",
            "WinBioDeleteTemplate",
            "WinBioDiscardTicket",
            "WinBioEnrollAuthorize",
            "WinBioEnrollBegin",
            "WinBioEnrollCapture",
            "WinBioEnrollCaptureWithCallback",
            "WinBioEnrollCommit",
            "WinBioEnrollDiscard",
            "WinBioEnrollRevoke",
            "WinBioEnrollSelect",
            "WinBioEnumBiometricUnits",
            "WinBioEnumDatabases",
            "WinBioEnumEnrollments",
            "WinBioEnumServiceProviders",
            "WinBioFree",
            "WinBioGetCredentialState",
            "WinBioGetCredentialWithTicket",
            "WinBioGetDomainLogonSetting",
            "WinBioGetEnabledSetting",
            "WinBioGetEnrolledFactors",
            "WinBioGetGestureMetadata",
            "WinBioGetLastBioUseTime",
            "WinBioGetLogonSetting",
            "WinBioGetPolicyProtectionSupport",
            "WinBioGetProperty",
            "WinBioGetProtectionPolicy",
            "WinBioIdentify",
            "WinBioIdentifyAndReleaseTicket",
            "WinBioIdentifyWithCallback",
            "WinBioLocateSensor",
            "WinBioLocateSensorWithCallback",
            "WinBioLockUnit",
            "WinBioLogonIdentifiedUser",
            "WinBioMonitorPresence",
            "WinBioNgcAuthorizeEnrollment",
            "WinBioNgcCloseAuthorizationSession",
            "WinBioNgcGetAuthorizationWithTicket",
            "WinBioNgcOpenAuthorizationSession",
            "WinBioOpenSession",
            "WinBioProtectData",
            "WinBioProtectDataWithPolicy",
            "WinBioRegisterEventMonitor",
            "WinBioRegisterServiceMonitor",
            "WinBioReleaseFocus",
            "WinBioRemoveAllCredentials",
            "WinBioRemoveAllDomainCredentials",
            "WinBioRemoveCredential",
            "WinBioSetCredential",
            "WinBioSetMSACredential",
            "WinBioSetProperty",
            "WinBioUnlockUnit",
            "WinBioUnprotectData",
            "WinBioUnregisterEventMonitor",
            "WinBioUnregisterServiceMonitor",
            "WinBioVerify",
            "WinBioVerifyAndReleaseTicket",
            "WinBioVerifyWithCallback",
            "WinBioWait",
        ];
        assert_eq!(required.len(), 74);
        for sym in required {
            assert!(
                crate::lookup("winbio.dll", sym).is_some(),
                "missing winbio.dll!{sym}"
            );
        }
        assert_eq!(ORDINALS.len(), 2);
        assert_eq!(ORDINALS[0], (1, "WinBioNotifyPasswordChange"));
        assert_eq!(ORDINALS[1], (2, "_BioLogonIdentifiedUser"));
    }

    #[test]
    fn winbio_session_enum_properties_and_protect_roundtrip() {
        unsafe {
            // Enum biometric units & databases (0 hardware sensors)
            let mut units: *mut WinBioUnitSchema = std::ptr::null_mut();
            let mut ucount = 99usize;
            assert_eq!(WinBioEnumBiometricUnits(WINBIO_TYPE_FINGERPRINT, &mut units, &mut ucount), S_OK);
            assert!(units.is_null());
            assert_eq!(ucount, 0);
            assert_eq!(
                WinBioEnumBiometricUnits(0, &mut units, &mut ucount),
                WINBIO_E_UNSUPPORTED_FACTOR
            );

            let mut dbs: *mut WinBioStorageSchema = std::ptr::null_mut();
            let mut dbcount = 99usize;
            assert_eq!(WinBioEnumDatabases(WINBIO_TYPE_FINGERPRINT, &mut dbs, &mut dbcount), S_OK);
            assert!(dbs.is_null());
            assert_eq!(dbcount, 0);

            // Enum service providers returns Microsoft BSP freed via WinBioFree
            let mut bsps: *mut WinBioBspSchema = std::ptr::null_mut();
            let mut bcount = 0usize;
            assert_eq!(
                WinBioEnumServiceProviders(WINBIO_TYPE_FINGERPRINT, &mut bsps, &mut bcount),
                S_OK
            );
            assert_eq!(bcount, 1);
            assert!(!bsps.is_null());
            let bsp = std::ptr::read_unaligned(bsps);
            assert_eq!(bsp.biometric_factor, WINBIO_TYPE_FINGERPRINT);
            assert_eq!(from_wide(bsp.vendor.as_ptr()), "Microsoft Corporation");
            assert_eq!(WinBioFree(bsps as LPVOID), S_OK);

            // Session open + properties + close
            let mut sess: WINBIO_SESSION_HANDLE = 0;
            assert_eq!(
                WinBioOpenSession(
                    WINBIO_TYPE_FINGERPRINT,
                    WINBIO_POOL_SYSTEM,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &mut sess
                ),
                S_OK
            );
            assert_ne!(sess, 0);

            let mut prop_buf: LPVOID = std::ptr::null_mut();
            let mut prop_sz = 0usize;
            assert_eq!(
                WinBioGetProperty(
                    sess,
                    WINBIO_PROPERTY_TYPE_SESSION,
                    WINBIO_PROPERTY_SAMPLE_HINT,
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut prop_buf,
                    &mut prop_sz
                ),
                S_OK
            );
            assert_eq!(prop_sz, 4);
            assert_eq!(std::ptr::read_unaligned(prop_buf as *const u32), 4);
            assert_eq!(WinBioFree(prop_buf), S_OK);

            assert_eq!(WinBioCloseSession(sess), S_OK);
            assert_eq!(WinBioCloseSession(sess), E_HANDLE);

            // Protect/Unprotect roundtrip
            let plain = b"biometric-token-42";
            let mut enc: *mut u8 = std::ptr::null_mut();
            let mut enc_sz = 0usize;
            assert_eq!(
                WinBioProtectData(
                    std::ptr::null_mut(),
                    WINBIO_TYPE_FINGERPRINT,
                    plain.as_ptr(),
                    plain.len(),
                    &mut enc,
                    &mut enc_sz
                ),
                S_OK
            );
            let mut dec: *mut u8 = std::ptr::null_mut();
            let mut dec_sz = 0usize;
            assert_eq!(WinBioUnprotectData(enc, enc_sz, &mut dec, &mut dec_sz), S_OK);
            assert_eq!(std::slice::from_raw_parts(dec, dec_sz), plain);
            assert_eq!(WinBioFree(enc as LPVOID), S_OK);
            assert_eq!(WinBioFree(dec as LPVOID), S_OK);
        }
    }
}
