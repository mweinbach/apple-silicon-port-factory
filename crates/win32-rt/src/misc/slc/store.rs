// SPDX-License-Identifier: MIT OR Apache-2.0
//! Guest-local Software Licensing (`slc.dll` / `sppc.dll`) license, product-key,
//! right-consumption, offline IID/CID, authentication-result, and extended
//! genuineness store (`slpublic.h`).
//!
//! # ABI evidence
//! - 12 shared `slc.dll` exports (auto-forwarded from `sppc.dll` via
//!   `tools/wine_bindings.py` `PEERS`) plus `sppc.dll!SLSetCurrentProductKey`:
//!   verified against `windows-sys` (`Windows.Win32.Security.Authentication.Identity`).
//! - `sppc.dll!SLInstallProofOfPurchaseEx`, `SLGetAuthenticationResult`, and
//!   `SLIsGenuineLocalEx`: verified against public Microsoft Learn `slpublic.h`
//!   declarations.
//!
//! # Scope and honesty
//! - Strictly process-local guest store; nothing is persisted to the host.
//! - **Never fakes Windows activation or genuineness:** `SLIsGenuineLocalEx`
//!   always reports `SL_GEN_STATE_INVALID_LICENSE` (`1`), `SLConsumeRight`
//!   returns `SL_E_RIGHT_NOT_GRANTED` for `WINDOWS_APPLICATION_ID` or when no
//!   matching license/right was installed in the session, `SLSetCurrentProductKey`
//!   rejects `WINDOWS_DESKTOP_SKU_ID` with `SL_E_OPERATION_NOT_ALLOWED`, and
//!   `SLGetAuthenticationResult` returns `SL_E_AUTHN_CHALLENGE_NOT_SET` because
//!   `SLSetAuthenticationData` is not implemented.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, Mutex};

use super::events::is_administrator;
use super::inventory::document as is_valid_xml;
use super::queries::{
    key, name as read_name, outputs, read_id, valid as valid_hslc, Id, Output,
    WINDOWS_APPLICATION_ID,
};
use super::{
    LMEM_ZEROINIT, SL_DATA_BINARY, SL_DATA_SZ, SL_E_RIGHT_NOT_GRANTED, SL_E_VALUE_NOT_FOUND,
    SL_GEN_STATE_INVALID_LICENSE, WINDOWS_DESKTOP_SKU_ID,
};
use crate::kernel32::memory::{inaccessible, LocalAlloc};
use crate::misc::webservices::xml::decode_xml_bytes;
use crate::strings::to_wide_z;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, GUID, HANDLE, HRESULT, LPCWSTR, LPWSTR, S_OK};

const SL_E_INVALID_OFFLINE_BLOB: HRESULT = 0xC004_C329_u32 as i32;
const SL_E_PKEY_INVALID_ALGORITHM: HRESULT = 0xC004_E018_u32 as i32;
const SL_E_INVALID_PKEY: HRESULT = 0xC004_F010_u32 as i32;
const SL_E_LICENSE_FILE_NOT_INSTALLED: HRESULT = 0xC004_F011_u32 as i32;
const SL_E_PKEY_NOT_INSTALLED: HRESULT = 0xC004_F014_u32 as i32;
const SL_E_PRODUCT_SKU_NOT_INSTALLED: HRESULT = 0xC004_F015_u32 as i32;
const SL_E_LUA_ACCESSDENIED: HRESULT = 0xC004_F025_u32 as i32;
const SL_E_OPERATION_NOT_ALLOWED: HRESULT = 0xC004_F06A_u32 as i32;
const SL_E_AUTHN_CHALLENGE_NOT_SET: HRESULT = 0xC004_F079_u32 as i32;

const MAX_LICENSE_BYTES: usize = 64 * 1024;
const MAX_SPECIFIC_BYTES: usize = 4096;
const MAX_PKEY_CHARS: usize = 128;
const MAX_LICENSES: usize = 256;
const MAX_PKEYS: usize = 256;
const MAX_XML_ATTRS: usize = 64;
const OFFLINE_IID_DIGITS: usize = 63;
const OFFLINE_CID_DIGITS: usize = 48;

const FNV_SEED_LO: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_SEED_HI: u64 = 0x8422_2325_CBF2_9CE4;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

#[derive(Clone)]
struct LicenseRecord {
    raw: Arc<[u8]>,
    attrs: BTreeMap<String, String>,
    app_id: Option<Id>,
    sku_id: Option<Id>,
    rights: Vec<String>,
}

#[derive(Clone)]
struct PKeyRecord {
    algorithm: String,
    partial_key: String,
    specific_data: Arc<[u8]>,
    sku_id: Option<Id>,
}

#[derive(Default)]
struct SlStore {
    licenses: BTreeMap<Id, LicenseRecord>,
    pkeys: BTreeMap<Id, PKeyRecord>,
    current_pkeys: BTreeMap<Id, Id>,
    offline_iids: BTreeMap<Id, String>,
    offline_cids: BTreeMap<Id, String>,
}

static STORE: Mutex<SlStore> = Mutex::new(SlStore {
    licenses: BTreeMap::new(),
    pkeys: BTreeMap::new(),
    current_pkeys: BTreeMap::new(),
    offline_iids: BTreeMap::new(),
    offline_cids: BTreeMap::new(),
});

// ---------------------------------------------------------------------------
// Deterministic non-cryptographic IDs, IIDs, and bounded XML attribute scan
// ---------------------------------------------------------------------------

#[inline]
fn fnv_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn id_from_parts(parts: &[&[u8]]) -> GUID {
    let mut lo = FNV_SEED_LO;
    let mut hi = FNV_SEED_HI;
    for part in parts {
        lo = fnv_update(lo, part);
        hi = fnv_update(hi, part);
    }
    let mut raw = [0u8; 16];
    raw[0..8].copy_from_slice(&lo.to_le_bytes());
    raw[8..16].copy_from_slice(&hi.to_le_bytes());
    // Tag deterministic UUIDv5-like version/variant bits identically in Rust & Blood.
    raw[7] = (raw[7] & 0x0F) | 0x50;
    raw[8] = (raw[8] & 0x3F) | 0x80;
    GUID {
        data1: u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        data2: u16::from_le_bytes([raw[4], raw[5]]),
        data3: u16::from_le_bytes([raw[6], raw[7]]),
        data4: [
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ],
    }
}

fn id_bytes(id: Id) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&id.0.to_le_bytes());
    out[4..6].copy_from_slice(&id.1.to_le_bytes());
    out[6..8].copy_from_slice(&id.2.to_le_bytes());
    out[8..16].copy_from_slice(&id.3);
    out
}

fn generate_iid_digits(sku: Id, pkey: Id) -> String {
    let sku_b = id_bytes(sku);
    let pkey_b = id_bytes(pkey);
    let mut h = fnv_update(fnv_update(fnv_update(FNV_SEED_LO, b"iid:"), &sku_b), &pkey_b);
    let mut out = String::with_capacity(OFFLINE_IID_DIGITS);
    for _ in 0..OFFLINE_IID_DIGITS {
        h ^= h >> 17;
        h = h.wrapping_mul(FNV_PRIME);
        let digit = (h % 10) as u8;
        out.push((b'0' + digit) as char);
    }
    out
}

fn parse_guid_text(raw: &str) -> Option<Id> {
    let s = raw.trim().strip_prefix('{').unwrap_or(raw.trim());
    let s = s.strip_suffix('}').unwrap_or(s);
    let b = s.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let hex_byte = |i: usize| -> Option<u8> {
        let hi = (b[i] as char).to_digit(16)? as u8;
        let lo = (b[i + 1] as char).to_digit(16)? as u8;
        Some((hi << 4) | lo)
    };
    let d1 = u32::from_be_bytes([hex_byte(0)?, hex_byte(2)?, hex_byte(4)?, hex_byte(6)?]);
    let d2 = u16::from_be_bytes([hex_byte(9)?, hex_byte(11)?]);
    let d3 = u16::from_be_bytes([hex_byte(14)?, hex_byte(16)?]);
    let d4 = [
        hex_byte(19)?,
        hex_byte(21)?,
        hex_byte(24)?,
        hex_byte(26)?,
        hex_byte(28)?,
        hex_byte(30)?,
        hex_byte(32)?,
        hex_byte(34)?,
    ];
    Some((d1, d2, d3, d4))
}

fn is_protected_attr(lower: &str) -> bool {
    lower.starts_with("security-spp-")
        || matches!(
            lower,
            "isgenuine"
                | "genuinestate"
                | "sl_genuine_result"
                | "licensestatus"
                | "activated"
        )
}

fn parse_license_metadata(raw: &[u8]) -> (BTreeMap<String, String>, Option<Id>, Option<Id>, Vec<String>) {
    let mut attrs = BTreeMap::new();
    let mut app_id = None;
    let mut sku_id = None;
    let mut rights = Vec::new();
    let Ok(decoded) = decode_xml_bytes(raw, 0) else {
        return (attrs, app_id, sku_id, rights);
    };
    let text = decoded.strip_suffix('\0').unwrap_or(&decoded);
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n && attrs.len() < MAX_XML_ATTRS {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        i += 1;
        if i >= n {
            break;
        }
        if bytes[i] == b'?' || bytes[i] == b'!' || bytes[i] == b'/' {
            while i < n && bytes[i] != b'>' {
                i += 1;
            }
            continue;
        }
        while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
            i += 1;
        }
        while i < n && attrs.len() < MAX_XML_ATTRS {
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= n || bytes[i] == b'>' || bytes[i] == b'/' {
                break;
            }
            let ns = i;
            while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'>' {
                i += 1;
            }
            let attr_name = &text[ns..i];
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= n || bytes[i] != b'=' {
                break;
            }
            i += 1;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= n || (bytes[i] != b'"' && bytes[i] != b'\'') {
                break;
            }
            let q = bytes[i];
            i += 1;
            let vs = i;
            while i < n && bytes[i] != q {
                i += 1;
            }
            if i >= n {
                break;
            }
            let val = &text[vs..i];
            i += 1;
            let local = attr_name.rsplit(':').next().unwrap_or(attr_name);
            let lower = local.to_ascii_lowercase();
            if lower == "appid" && app_id.is_none() {
                app_id = parse_guid_text(val);
            } else if lower == "skuid" && sku_id.is_none() {
                sku_id = parse_guid_text(val);
            } else if lower == "right" && !val.is_empty() && rights.len() < 16 {
                rights.push(val.to_ascii_lowercase());
            }
            if !is_protected_attr(&lower) && !attrs.contains_key(&lower) {
                attrs.insert(lower, val.to_owned());
            }
        }
    }
    (attrs, app_id, sku_id, rights)
}

unsafe fn read_blob(ptr: *const u8, len: u32, max_len: usize) -> Option<Vec<u8>> {
    let len = len as usize;
    if ptr.is_null() || len == 0 || len > max_len || inaccessible(ptr as usize, len, false).is_some()
    {
        return None;
    }
    let mut bytes = vec![0u8; len];
    if !crate::crash::safe_read(ptr as u64, &mut bytes) {
        return None;
    }
    Some(bytes)
}

fn validate_pkey_inputs(alg: &str, pkey: &str) -> Result<(String, String, String), HRESULT> {
    if alg.is_empty() {
        return Err(E_INVALIDARG);
    }
    let alg_lower = alg.to_ascii_lowercase();
    if !matches!(
        alg_lower.as_str(),
        "msft:rm/algorithm/pkey/2005"
            | "msft:rm/algorithm/pkey/2009"
            | "msft:rm/algorithm/pkey/detect"
    ) {
        return Err(SL_E_PKEY_INVALID_ALGORITHM);
    }
    if pkey.is_empty() || pkey.len() > MAX_PKEY_CHARS {
        return Err(SL_E_INVALID_PKEY);
    }
    let mut norm = String::with_capacity(pkey.len());
    for ch in pkey.chars() {
        if ch.is_ascii_alphanumeric() {
            norm.push(ch.to_ascii_uppercase());
        } else if ch != '-' {
            return Err(SL_E_INVALID_PKEY);
        }
    }
    if norm.len() < 5 {
        return Err(SL_E_INVALID_PKEY);
    }
    let partial = norm[norm.len() - 5..].to_owned();
    Ok((alg_lower, norm, partial))
}

unsafe fn read_opt_specific_data(cb: u32, pb: *const u8) -> Option<Vec<u8>> {
    if cb == 0 {
        if pb.is_null() {
            Some(Vec::new())
        } else {
            None
        }
    } else {
        read_blob(pb, cb, MAX_SPECIFIC_BYTES)
    }
}

unsafe fn write_raw_output(output: Output, kind: u32, data: &[u8]) -> HRESULT {
    let mem = LocalAlloc(LMEM_ZEROINIT, data.len()).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if !data.is_empty() {
        ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
    }
    if !output.kind.is_null() {
        output.kind.write_unaligned(kind);
    }
    output.bytes.write_unaligned(data.len() as u32);
    output.value.write_unaligned(mem);
    S_OK
}

fn is_ascii_digits(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len && s.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------------------
// 12 shared slc.dll exports (sppc.dll auto-forwards via wine_bindings PEERS)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SLGetLicenseFileId(
    h_slc: HANDLE,
    cb_license_blob: u32,
    pb_license_blob: *const u8,
    p_license_file_id: *mut GUID,
) -> HRESULT {
    if !valid_hslc(h_slc)
        || !outputs(&[(p_license_file_id as usize, size_of::<GUID>())])
    {
        return E_INVALIDARG;
    }
    let Some(bytes) = read_blob(pb_license_blob, cb_license_blob, MAX_LICENSE_BYTES) else {
        return E_INVALIDARG;
    };
    if !is_valid_xml(&bytes) {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    }
    let id = id_from_parts(&[b"lic:", &bytes]);
    p_license_file_id.write_unaligned(id);
    S_OK
}

pub unsafe extern "win64" fn SLInstallLicense(
    h_slc: HANDLE,
    cb_license_blob: u32,
    pb_license_blob: *const u8,
    p_license_file_id: *mut GUID,
) -> HRESULT {
    if !valid_hslc(h_slc)
        || !outputs(&[(p_license_file_id as usize, size_of::<GUID>())])
    {
        return E_INVALIDARG;
    }
    let Some(bytes) = read_blob(pb_license_blob, cb_license_blob, MAX_LICENSE_BYTES) else {
        return E_INVALIDARG;
    };
    if !is_valid_xml(&bytes) {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    }
    let guid = id_from_parts(&[b"lic:", &bytes]);
    let id = key(guid);
    let (attrs, app_id, sku_id, rights) = parse_license_metadata(&bytes);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if !store.licenses.contains_key(&id) && store.licenses.len() >= MAX_LICENSES {
        return E_OUTOFMEMORY;
    }
    store.licenses.insert(
        id,
        LicenseRecord {
            raw: Arc::from(bytes),
            attrs,
            app_id,
            sku_id,
            rights,
        },
    );
    p_license_file_id.write_unaligned(guid);
    S_OK
}

pub unsafe extern "win64" fn SLGetLicense(
    h_slc: HANDLE,
    p_license_file_id: *const GUID,
    pcb_license_file: *mut u32,
    ppb_license_file: *mut *mut u8,
) -> HRESULT {
    if !valid_hslc(h_slc)
        || !outputs(&[
            (pcb_license_file as usize, 4),
            (ppb_license_file as usize, size_of::<*mut u8>()),
        ])
    {
        return E_INVALIDARG;
    }
    let Some(id) = read_id(p_license_file_id) else {
        return E_INVALIDARG;
    };
    let raw = STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .licenses
        .get(&id)
        .map(|r| r.raw.clone());
    let Some(raw) = raw else {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    };
    let mem = LocalAlloc(LMEM_ZEROINIT, raw.len()).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(raw.as_ptr(), mem, raw.len());
    pcb_license_file.write_unaligned(raw.len() as u32);
    ppb_license_file.write_unaligned(mem);
    S_OK
}

pub unsafe extern "win64" fn SLGetLicenseInformation(
    h_slc: HANDLE,
    p_sl_license_id: *const GUID,
    pwsz_value_name: LPCWSTR,
    pe_data_type: *mut u32,
    pcb_value: *mut u32,
    ppb_value: *mut *mut u8,
) -> HRESULT {
    let output = Output {
        kind: pe_data_type,
        bytes: pcb_value,
        value: ppb_value,
    };
    if !valid_hslc(h_slc) || !output.valid() {
        return E_INVALIDARG;
    }
    let Some(id) = read_id(p_sl_license_id) else {
        return E_INVALIDARG;
    };
    let Some(vname) = read_name(pwsz_value_name) else {
        return E_INVALIDARG;
    };
    if vname.is_empty() {
        return E_INVALIDARG;
    }
    let lower = vname.to_ascii_lowercase();
    let val = {
        let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = store.licenses.get(&id) else {
            return SL_E_LICENSE_FILE_NOT_INSTALLED;
        };
        rec.attrs.get(&lower).cloned()
    };
    let Some(val) = val else {
        return SL_E_VALUE_NOT_FOUND;
    };
    let wide: Vec<u8> = to_wide_z(&val).into_iter().flat_map(u16::to_le_bytes).collect();
    write_raw_output(output, SL_DATA_SZ, &wide)
}

pub unsafe extern "win64" fn SLUninstallLicense(
    h_slc: HANDLE,
    p_license_file_id: *const GUID,
) -> HRESULT {
    if !valid_hslc(h_slc) {
        return E_INVALIDARG;
    }
    let Some(id) = read_id(p_license_file_id) else {
        return E_INVALIDARG;
    };
    let admin = is_administrator();
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if !store.licenses.contains_key(&id) {
        return SL_E_LICENSE_FILE_NOT_INSTALLED;
    }
    if !admin {
        return SL_E_LUA_ACCESSDENIED;
    }
    store.licenses.remove(&id);
    S_OK
}

unsafe fn install_pkey_inner(
    h_slc: HANDLE,
    sku_id: Option<Id>,
    pwsz_alg: LPCWSTR,
    pwsz_pkey: LPCWSTR,
    cb_specific: u32,
    pb_specific: *const u8,
    p_pkey_id: *mut GUID,
) -> HRESULT {
    if !valid_hslc(h_slc) || !outputs(&[(p_pkey_id as usize, size_of::<GUID>())]) {
        return E_INVALIDARG;
    }
    let Some(alg) = read_name(pwsz_alg) else {
        return E_INVALIDARG;
    };
    let Some(pkey) = read_name(pwsz_pkey) else {
        return E_INVALIDARG;
    };
    let Some(specific) = read_opt_specific_data(cb_specific, pb_specific) else {
        return E_INVALIDARG;
    };
    let (alg_lower, norm, partial) = match validate_pkey_inputs(&alg, &pkey) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let guid = id_from_parts(&[b"pkey:", alg_lower.as_bytes(), b"\0", norm.as_bytes(), b"\0", &specific]);
    let id = key(guid);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if !store.pkeys.contains_key(&id) && store.pkeys.len() >= MAX_PKEYS {
        return E_OUTOFMEMORY;
    }
    store.pkeys.insert(
        id,
        PKeyRecord {
            algorithm: alg_lower,
            partial_key: partial,
            specific_data: Arc::from(specific),
            sku_id,
        },
    );
    p_pkey_id.write_unaligned(guid);
    S_OK
}

pub unsafe extern "win64" fn SLInstallProofOfPurchase(
    h_slc: HANDLE,
    pwsz_pkey_algorithm: LPCWSTR,
    pwsz_pkey_string: LPCWSTR,
    cb_pkey_specific_data: u32,
    pb_pkey_specific_data: *const u8,
    p_pkey_id: *mut GUID,
) -> HRESULT {
    install_pkey_inner(
        h_slc,
        None,
        pwsz_pkey_algorithm,
        pwsz_pkey_string,
        cb_pkey_specific_data,
        pb_pkey_specific_data,
        p_pkey_id,
    )
}

pub unsafe extern "win64" fn SLGetPKeyId(
    h_slc: HANDLE,
    pwsz_pkey_algorithm: LPCWSTR,
    pwsz_pkey_string: LPCWSTR,
    cb_pkey_specific_data: u32,
    pb_pkey_specific_data: *const u8,
    p_pkey_id: *mut GUID,
) -> HRESULT {
    if !valid_hslc(h_slc) || !outputs(&[(p_pkey_id as usize, size_of::<GUID>())]) {
        return E_INVALIDARG;
    }
    let Some(alg) = read_name(pwsz_pkey_algorithm) else {
        return E_INVALIDARG;
    };
    let Some(pkey) = read_name(pwsz_pkey_string) else {
        return E_INVALIDARG;
    };
    let Some(specific) = read_opt_specific_data(cb_pkey_specific_data, pb_pkey_specific_data) else {
        return E_INVALIDARG;
    };
    let (alg_lower, norm, _) = match validate_pkey_inputs(&alg, &pkey) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let guid = id_from_parts(&[b"pkey:", alg_lower.as_bytes(), b"\0", norm.as_bytes(), b"\0", &specific]);
    let id = key(guid);
    let present = STORE.lock().unwrap_or_else(|e| e.into_inner()).pkeys.contains_key(&id);
    if !present {
        return SL_E_PKEY_NOT_INSTALLED;
    }
    p_pkey_id.write_unaligned(guid);
    S_OK
}

pub unsafe extern "win64" fn SLGetPKeyInformation(
    h_slc: HANDLE,
    p_pkey_id: *const GUID,
    pwsz_value_name: LPCWSTR,
    pe_data_type: *mut u32,
    pcb_value: *mut u32,
    ppb_value: *mut *mut u8,
) -> HRESULT {
    let output = Output {
        kind: pe_data_type,
        bytes: pcb_value,
        value: ppb_value,
    };
    if !valid_hslc(h_slc) || !output.valid() {
        return E_INVALIDARG;
    }
    let Some(id) = read_id(p_pkey_id) else {
        return E_INVALIDARG;
    };
    let Some(vname) = read_name(pwsz_value_name) else {
        return E_INVALIDARG;
    };
    if vname.is_empty() {
        return E_INVALIDARG;
    }
    let rec = STORE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pkeys
        .get(&id)
        .cloned();
    let Some(rec) = rec else {
        return SL_E_PKEY_NOT_INSTALLED;
    };
    match vname.to_ascii_lowercase().as_str() {
        "partialproductkey" => {
            let wide: Vec<u8> = to_wide_z(&rec.partial_key)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            write_raw_output(output, SL_DATA_SZ, &wide)
        }
        "algorithm" => {
            let wide: Vec<u8> = to_wide_z(&rec.algorithm)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            write_raw_output(output, SL_DATA_SZ, &wide)
        }
        "pkeyspecificdata" if !rec.specific_data.is_empty() => {
            write_raw_output(output, SL_DATA_BINARY, &rec.specific_data)
        }
        _ => SL_E_VALUE_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn SLUninstallProofOfPurchase(
    h_slc: HANDLE,
    p_pkey_id: *const GUID,
) -> HRESULT {
    if !valid_hslc(h_slc) {
        return E_INVALIDARG;
    }
    let Some(id) = read_id(p_pkey_id) else {
        return E_INVALIDARG;
    };
    let admin = is_administrator();
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if !store.pkeys.contains_key(&id) {
        return SL_E_PKEY_NOT_INSTALLED;
    }
    if !admin {
        return SL_E_LUA_ACCESSDENIED;
    }
    store.pkeys.remove(&id);
    let dropped_skus: Vec<Id> = store
        .current_pkeys
        .iter()
        .filter_map(|(&sku, &pk)| (pk == id).then_some(sku))
        .collect();
    for sku in dropped_skus {
        store.current_pkeys.remove(&sku);
        store.offline_iids.remove(&sku);
        store.offline_cids.remove(&sku);
    }
    S_OK
}

pub unsafe extern "win64" fn SLConsumeRight(
    h_slc: HANDLE,
    p_app_id: *const GUID,
    p_product_sku_id: *const GUID,
    pwsz_right_name: LPCWSTR,
    pv_reserved: *const c_void,
) -> HRESULT {
    if !valid_hslc(h_slc) || !pv_reserved.is_null() {
        return E_INVALIDARG;
    }
    let Some(app_id) = read_id(p_app_id) else {
        return E_INVALIDARG;
    };
    let sku_filter = if p_product_sku_id.is_null() {
        None
    } else {
        let Some(s) = read_id(p_product_sku_id) else {
            return E_INVALIDARG;
        };
        Some(s)
    };
    let right_filter = if pwsz_right_name.is_null() {
        None
    } else {
        let Some(r) = read_name(pwsz_right_name) else {
            return E_INVALIDARG;
        };
        if r.is_empty() {
            return SL_E_RIGHT_NOT_GRANTED;
        }
        Some(r.to_ascii_lowercase())
    };
    // Never grant Windows OS licensing rights from the guest-local store.
    if app_id == key(WINDOWS_APPLICATION_ID)
        || sku_filter == Some(key(WINDOWS_DESKTOP_SKU_ID))
    {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let granted = store.licenses.values().any(|lic| {
        if lic.app_id != Some(app_id) {
            return false;
        }
        if let Some(sku) = sku_filter {
            if lic.sku_id != Some(sku) {
                return false;
            }
        }
        match &right_filter {
            Some(r) => lic.rights.iter().any(|item| item == r),
            None => !lic.rights.is_empty(),
        }
    });
    if granted {
        S_OK
    } else {
        SL_E_RIGHT_NOT_GRANTED
    }
}

pub unsafe extern "win64" fn SLGenerateOfflineInstallationId(
    h_slc: HANDLE,
    p_product_sku_id: *const GUID,
    ppwsz_installation_id: *mut LPWSTR,
) -> HRESULT {
    if !valid_hslc(h_slc)
        || !outputs(&[(ppwsz_installation_id as usize, size_of::<LPWSTR>())])
    {
        return E_INVALIDARG;
    }
    let Some(sku_id) = read_id(p_product_sku_id) else {
        return E_INVALIDARG;
    };
    let iid = {
        let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&pkey_id) = store.current_pkeys.get(&sku_id) else {
            let known_sku = sku_id == key(WINDOWS_DESKTOP_SKU_ID)
                || store.licenses.values().any(|l| l.sku_id == Some(sku_id));
            return if known_sku {
                SL_E_PKEY_NOT_INSTALLED
            } else {
                SL_E_PRODUCT_SKU_NOT_INSTALLED
            };
        };
        let digits = generate_iid_digits(sku_id, pkey_id);
        store.offline_iids.insert(sku_id, digits.clone());
        digits
    };
    let wide: Vec<u8> = to_wide_z(&iid).into_iter().flat_map(u16::to_le_bytes).collect();
    let mem = LocalAlloc(LMEM_ZEROINIT, wide.len()).cast::<u16>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(wide.as_ptr(), mem.cast::<u8>(), wide.len());
    ppwsz_installation_id.write_unaligned(mem);
    S_OK
}

pub unsafe extern "win64" fn SLDepositOfflineConfirmationId(
    h_slc: HANDLE,
    p_product_sku_id: *const GUID,
    pwsz_installation_id: LPCWSTR,
    pwsz_confirmation_id: LPCWSTR,
) -> HRESULT {
    if !valid_hslc(h_slc) {
        return E_INVALIDARG;
    }
    let Some(sku_id) = read_id(p_product_sku_id) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_name(pwsz_installation_id) else {
        return E_INVALIDARG;
    };
    let Some(cid) = read_name(pwsz_confirmation_id) else {
        return E_INVALIDARG;
    };
    if !is_ascii_digits(&iid, OFFLINE_IID_DIGITS) || !is_ascii_digits(&cid, OFFLINE_CID_DIGITS) {
        return SL_E_INVALID_OFFLINE_BLOB;
    }
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(expected) = store.offline_iids.get(&sku_id) else {
        return if store.current_pkeys.contains_key(&sku_id) {
            SL_E_INVALID_OFFLINE_BLOB
        } else {
            SL_E_PRODUCT_SKU_NOT_INSTALLED
        };
    };
    if expected != &iid {
        return SL_E_INVALID_OFFLINE_BLOB;
    }
    // Persist in guest-local store only; never alters genuine/activation state.
    store.offline_cids.insert(sku_id, cid);
    S_OK
}

// ---------------------------------------------------------------------------
// 4 sppc.dll-only exports (re-exported by sppc.rs, absent from slc.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SLInstallProofOfPurchaseEx(
    h_slc: HANDLE,
    p_application_id: *const GUID,
    p_product_sku_id: *const GUID,
    pwsz_pkey_algorithm: LPCWSTR,
    pwsz_pkey_string: LPCWSTR,
    cb_pkey_specific_data: u32,
    pb_pkey_specific_data: *const u8,
    p_pkey_id: *mut GUID,
) -> HRESULT {
    let Some(_app_id) = read_id(p_application_id) else {
        return E_INVALIDARG;
    };
    let sku_id = if p_product_sku_id.is_null() {
        None
    } else {
        let Some(s) = read_id(p_product_sku_id) else {
            return E_INVALIDARG;
        };
        Some(s)
    };
    install_pkey_inner(
        h_slc,
        sku_id,
        pwsz_pkey_algorithm,
        pwsz_pkey_string,
        cb_pkey_specific_data,
        pb_pkey_specific_data,
        p_pkey_id,
    )
}

pub unsafe extern "win64" fn SLSetCurrentProductKey(
    h_slc: HANDLE,
    p_product_sku_id: *const GUID,
    p_product_key_id: *const GUID,
) -> HRESULT {
    if !valid_hslc(h_slc) {
        return E_INVALIDARG;
    }
    let Some(sku_id) = read_id(p_product_sku_id) else {
        return E_INVALIDARG;
    };
    let Some(pkey_id) = read_id(p_product_key_id) else {
        return E_INVALIDARG;
    };
    if sku_id == key(WINDOWS_DESKTOP_SKU_ID) {
        return SL_E_OPERATION_NOT_ALLOWED;
    }
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pk) = store.pkeys.get(&pkey_id) else {
        return SL_E_PKEY_NOT_INSTALLED;
    };
    let sku_known = pk.sku_id == Some(sku_id)
        || store.licenses.values().any(|l| l.sku_id == Some(sku_id));
    if !sku_known {
        return SL_E_PRODUCT_SKU_NOT_INSTALLED;
    }
    store.current_pkeys.insert(sku_id, pkey_id);
    store.offline_iids.remove(&sku_id);
    store.offline_cids.remove(&sku_id);
    S_OK
}

pub unsafe extern "win64" fn SLGetAuthenticationResult(
    h_slc: HANDLE,
    pcb_value: *mut u32,
    ppb_value: *mut *mut u8,
) -> HRESULT {
    if !valid_hslc(h_slc)
        || !outputs(&[
            (pcb_value as usize, 4),
            (ppb_value as usize, size_of::<*mut u8>()),
        ])
    {
        return E_INVALIDARG;
    }
    // SLSetAuthenticationData is withheld (T3); no challenge can be set.
    SL_E_AUTHN_CHALLENGE_NOT_SET
}

pub unsafe extern "win64" fn SLIsGenuineLocalEx(
    p_app_id: *const GUID,
    p_sku_id: *const GUID,
    p_genuine_state: *mut u32,
) -> HRESULT {
    if !outputs(&[(p_genuine_state as usize, 4)]) || read_id(p_app_id).is_none() {
        return E_INVALIDARG;
    }
    if !p_sku_id.is_null() && read_id(p_sku_id).is_none() {
        return E_INVALIDARG;
    }
    // Never fake genuine activation status.
    p_genuine_state.write_unaligned(SL_GEN_STATE_INVALID_LICENSE);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::misc::slc::{SLClose, SLOpen};
    use crate::strings::from_wide;
    use std::ptr::{null, null_mut};

    const APP: GUID = GUID {
        data1: 0x1122_3344,
        data2: 0x5566,
        data3: 0x7788,
        data4: [0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01],
    };
    const SKU: GUID = GUID {
        data1: 0x2233_4455,
        data2: 0x6677,
        data3: 0x8899,
        data4: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x12],
    };

    struct Cleanup(Vec<Id>, Vec<Id>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
            for id in &self.0 {
                store.licenses.remove(id);
            }
            for id in &self.1 {
                store.pkeys.remove(id);
            }
            store.current_pkeys.remove(&key(SKU));
            store.offline_iids.remove(&key(SKU));
            store.offline_cids.remove(&key(SKU));
        }
    }

    #[test]
    fn store_exports_registered_and_honest() {
        for sym in [
            "SLConsumeRight",
            "SLDepositOfflineConfirmationId",
            "SLGenerateOfflineInstallationId",
            "SLGetLicense",
            "SLGetLicenseFileId",
            "SLGetLicenseInformation",
            "SLGetPKeyId",
            "SLGetPKeyInformation",
            "SLInstallLicense",
            "SLInstallProofOfPurchase",
            "SLUninstallLicense",
            "SLUninstallProofOfPurchase",
        ] {
            let fp = crate::lookup("slc.dll", sym).expect(sym);
            assert!(!crate::is_wine_stub(fp), "slc still stub: {sym}");
        }
        for sym in [
            "SLGetAuthenticationResult",
            "SLInstallProofOfPurchaseEx",
            "SLIsGenuineLocalEx",
            "SLSetCurrentProductKey",
        ] {
            let fp = crate::lookup("sppc.dll", sym).expect(sym);
            assert!(!crate::is_wine_stub(fp), "sppc still stub: {sym}");
            assert!(crate::lookup("slc.dll", sym).is_none(), "unexpected slc!{sym}");
        }
    }

    #[test]
    fn license_pkey_offline_and_honesty_roundtrip() {
        let mut cleanup = Cleanup(Vec::new(), Vec::new());
        unsafe {
            let mut h: HANDLE = null_mut();
            assert_eq!(SLOpen(&mut h), S_OK);

            // Genuine local ex is always INVALID_LICENSE (never faked)
            let mut gstate = 99u32;
            assert_eq!(SLIsGenuineLocalEx(null(), null(), &mut gstate), E_INVALIDARG);
            assert_eq!(SLIsGenuineLocalEx(&WINDOWS_APPLICATION_ID, null(), &mut gstate), S_OK);
            assert_eq!(gstate, SL_GEN_STATE_INVALID_LICENSE);

            // Auth result honestly reports challenge not set
            let mut cb = 0u32;
            let mut pb: *mut u8 = null_mut();
            assert_eq!(SLGetAuthenticationResult(h, &mut cb, &mut pb), SL_E_AUTHN_CHALLENGE_NOT_SET);
            assert_eq!(SLGetAuthenticationResult(null_mut(), &mut cb, &mut pb), E_INVALIDARG);

            // Consume right rejected before install & always rejected for Windows
            let right = to_wide_z("RUN");
            assert_eq!(SLConsumeRight(h, &APP, &SKU, right.as_ptr(), null()), SL_E_RIGHT_NOT_GRANTED);
            assert_eq!(SLConsumeRight(h, &WINDOWS_APPLICATION_ID, null(), right.as_ptr(), null()), SL_E_RIGHT_NOT_GRANTED);
            assert_eq!(SLConsumeRight(h, &APP, null(), right.as_ptr(), 1usize as *const c_void), E_INVALIDARG);

            // Install license & match SLGetLicenseFileId
            let xml = b"<license appId='11223344-5566-7788-99AA-BBCCDDEEFF01' skuId='22334455-6677-8899-AABB-CCDDEEFF0012' name='DemoLic' right='RUN' isGenuine='true'/>";
            let mut pre_id: GUID = std::mem::zeroed();
            let mut lic_id: GUID = std::mem::zeroed();
            assert_eq!(SLGetLicenseFileId(h, xml.len() as u32, xml.as_ptr(), &mut pre_id), S_OK);
            assert_eq!(SLInstallLicense(h, xml.len() as u32, xml.as_ptr(), &mut lic_id), S_OK);
            cleanup.0.push(key(lic_id));
            assert_eq!(key(pre_id), key(lic_id));
            assert_eq!(SLInstallLicense(h, 2, b"<>".as_ptr(), &mut lic_id), SL_E_LICENSE_FILE_NOT_INSTALLED);

            // Retrieve license & info (protected isGenuine rejected as VALUE_NOT_FOUND)
            assert_eq!(SLGetLicense(h, &lic_id, &mut cb, &mut pb), S_OK);
            assert_eq!(std::slice::from_raw_parts(pb, cb as usize), xml);
            assert!(LocalFree(pb.cast()).is_null());

            let mut kind = 0u32;
            let name_k = to_wide_z("Name");
            assert_eq!(SLGetLicenseInformation(h, &lic_id, name_k.as_ptr(), &mut kind, &mut cb, &mut pb), S_OK);
            assert_eq!(kind, SL_DATA_SZ);
            assert_eq!(from_wide(pb.cast()), "DemoLic");
            assert!(LocalFree(pb.cast()).is_null());
            let prot_k = to_wide_z("isGenuine");
            assert_eq!(SLGetLicenseInformation(h, &lic_id, prot_k.as_ptr(), &mut kind, &mut cb, &mut pb), SL_E_VALUE_NOT_FOUND);

            // Consume matching right succeeds; unknown right fails
            assert_eq!(SLConsumeRight(h, &APP, &SKU, right.as_ptr(), null()), S_OK);
            let bad_right = to_wide_z("ADMIN");
            assert_eq!(SLConsumeRight(h, &APP, &SKU, bad_right.as_ptr(), null()), SL_E_RIGHT_NOT_GRANTED);

            // PKey install, lookup, info, set current, reject Windows SKU
            let alg = to_wide_z("msft:rm/algorithm/pkey/2009");
            let bad_alg = to_wide_z("msft:rm/algorithm/pkey/fake");
            let pkey = to_wide_z("AAAAA-BBBBB-CCCCC-DDDDD-12345");
            let mut pk_id: GUID = std::mem::zeroed();
            assert_eq!(SLInstallProofOfPurchase(h, bad_alg.as_ptr(), pkey.as_ptr(), 0, null(), &mut pk_id), SL_E_PKEY_INVALID_ALGORITHM);
            assert_eq!(SLGetPKeyId(h, alg.as_ptr(), pkey.as_ptr(), 0, null(), &mut pk_id), SL_E_PKEY_NOT_INSTALLED);
            assert_eq!(SLInstallProofOfPurchaseEx(h, &APP, &SKU, alg.as_ptr(), pkey.as_ptr(), 3, b"xyz".as_ptr(), &mut pk_id), S_OK);
            cleanup.1.push(key(pk_id));
            let mut pk_id2: GUID = std::mem::zeroed();
            assert_eq!(SLGetPKeyId(h, alg.as_ptr(), pkey.as_ptr(), 3, b"xyz".as_ptr(), &mut pk_id2), S_OK);
            assert_eq!(key(pk_id), key(pk_id2));

            let partial_k = to_wide_z("PartialProductKey");
            assert_eq!(SLGetPKeyInformation(h, &pk_id, partial_k.as_ptr(), &mut kind, &mut cb, &mut pb), S_OK);
            assert_eq!(from_wide(pb.cast()), "12345");
            assert!(LocalFree(pb.cast()).is_null());
            let chan_k = to_wide_z("Channel");
            assert_eq!(SLGetPKeyInformation(h, &pk_id, chan_k.as_ptr(), &mut kind, &mut cb, &mut pb), SL_E_VALUE_NOT_FOUND);

            assert_eq!(SLSetCurrentProductKey(h, &WINDOWS_DESKTOP_SKU_ID, &pk_id), SL_E_OPERATION_NOT_ALLOWED);
            assert_eq!(SLSetCurrentProductKey(h, &SKU, &pk_id), S_OK);

            // Offline IID/CID (still never flips SLIsGenuineLocalEx)
            let mut iid_ptr: LPWSTR = null_mut();
            assert_eq!(SLGenerateOfflineInstallationId(h, &SKU, &mut iid_ptr), S_OK);
            let iid_str = from_wide(iid_ptr);
            assert_eq!(iid_str.len(), OFFLINE_IID_DIGITS);
            let bad_cid = to_wide_z("1234");
            let ok_cid = to_wide_z(&"7".repeat(OFFLINE_CID_DIGITS));
            assert_eq!(SLDepositOfflineConfirmationId(h, &SKU, iid_ptr, bad_cid.as_ptr()), SL_E_INVALID_OFFLINE_BLOB);
            assert_eq!(SLDepositOfflineConfirmationId(h, &SKU, iid_ptr, ok_cid.as_ptr()), S_OK);
            assert!(LocalFree(iid_ptr.cast()).is_null());
            assert_eq!(SLIsGenuineLocalEx(&APP, &SKU, &mut gstate), S_OK);
            assert_eq!(gstate, SL_GEN_STATE_INVALID_LICENSE);

            // Uninstall reflects admin check
            let admin = is_administrator();
            assert_eq!(SLUninstallProofOfPurchase(h, &pk_id), if admin { S_OK } else { SL_E_LUA_ACCESSDENIED });
            assert_eq!(SLUninstallLicense(h, &lic_id), if admin { S_OK } else { SL_E_LUA_ACCESSDENIED });
            assert_eq!(SLClose(h), S_OK);
        }
    }
}
