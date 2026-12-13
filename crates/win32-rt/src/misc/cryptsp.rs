// Ported from Wine 11.23 dlls/cryptsp/ (LGPL-2.1-or-later)
// CSP default and enumeration semantics adapted from Wine 12.0-rc2
// dlls/advapi32/crypt.c, Copyright 1999 Ian Schmidt, 2001 Travis Michielsen.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! `cryptsp.dll`: Windows Cryptographic Service Provider API router.
//!
//! Forwards core CryptoAPI (CAPI) exports directly to `crate::advapi32`,
//! implements the process-local provider catalog and defaults shared by both
//! DLLs, and forwards `SystemFunction006`..`035` to `crate::misc::cryptbase`.

use crate::advapi32;
use crate::misc::cryptbase::{self, UnicodeString, Ustring};
use crate::types::{err, BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, NTSTATUS, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const NTE_PROV_TYPE_NOT_DEF: u32 = 0x8009_0017;

const NTE_BAD_FLAGS: u32 = 0x8009_0009;
const NTE_BAD_PROVIDER: u32 = 0x8009_0013;
const NTE_BAD_PROV_TYPE: u32 = 0x8009_0014;
const NTE_PROV_TYPE_ENTRY_BAD: u32 = 0x8009_0018;

const CRYPT_MACHINE_DEFAULT: u32 = 1;
const CRYPT_USER_DEFAULT: u32 = 2;
const CRYPT_DELETE_DEFAULT: u32 = 4;

const PROV_RSA_FULL: u32 = 1;
const PROV_DSS: u32 = 3;
const PROV_DSS_DH: u32 = 13;
const PROV_RSA_AES: u32 = 24;

const BUILTIN_PROVIDERS: &[(u32, &str)] = &[
    (PROV_RSA_FULL, "Microsoft Base Cryptographic Provider v1.0"),
    (PROV_RSA_FULL, "Microsoft Enhanced Cryptographic Provider v1.0"),
    (PROV_RSA_FULL, "Microsoft Strong Cryptographic Provider"),
    (PROV_DSS, "Microsoft Base DSS Cryptographic Provider"),
    (PROV_DSS_DH, "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider"),
    (PROV_RSA_AES, "Microsoft Enhanced RSA and AES Cryptographic Provider"),
];

const BUILTIN_PROV_TYPES: &[(u32, &str)] = &[
    (PROV_RSA_FULL, "RSA Full (Signature and Key Exchange)"),
    (PROV_DSS, "DSS Signature"),
    (PROV_DSS_DH, "DSS Signature with Diffie-Hellman Key Exchange"),
    (PROV_RSA_AES, "RSA Full and AES"),
];

fn default_provider_name(prov_type: u32) -> Option<&'static str> {
    match prov_type {
        PROV_RSA_FULL => Some("Microsoft Strong Cryptographic Provider"),
        PROV_DSS => Some("Microsoft Base DSS Cryptographic Provider"),
        PROV_DSS_DH => Some("Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider"),
        PROV_RSA_AES => Some("Microsoft Enhanced RSA and AES Cryptographic Provider"),
        _ => None,
    }
}

// Keep machine and user preferences distinct. The names refer only to the
// catalog above. A stored None marks a deleted default, unlike an untouched
// scope that still has its built-in entry.
type ProviderDefaults = HashMap<(u32, bool), Option<&'static str>>;

fn default_prov_overrides() -> &'static Mutex<ProviderDefaults> {
    static OVERRIDES: OnceLock<Mutex<ProviderDefaults>> = OnceLock::new();
    OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn acquire_provider_name(prov_type: u32) -> Result<Option<&'static str>, u32> {
    let defaults = default_prov_overrides().lock().unwrap();
    if let Some(Some(name)) = defaults.get(&(prov_type, true)) {
        return Ok(Some(*name));
    }
    match defaults.get(&(prov_type, false)) {
        Some(Some(name)) => Ok(Some(*name)),
        Some(None) => Err(NTE_PROV_TYPE_ENTRY_BAD),
        None => Ok(default_provider_name(prov_type)),
    }
}

fn query_default(prov_type: u32, flags: u32) -> Result<&'static str, u32> {
    if flags & !(CRYPT_USER_DEFAULT | CRYPT_MACHINE_DEFAULT) != 0 {
        return Err(NTE_BAD_FLAGS);
    }
    if prov_type > 999 {
        return Err(NTE_BAD_PROV_TYPE);
    }
    let user = flags & CRYPT_USER_DEFAULT != 0;
    match default_prov_overrides().lock().unwrap().get(&(prov_type, user)) {
        Some(Some(name)) => Ok(*name),
        Some(None) => Err(NTE_PROV_TYPE_ENTRY_BAD),
        None => default_provider_name(prov_type).ok_or(NTE_PROV_TYPE_NOT_DEF),
    }
}

unsafe fn set_default(name: &str, prov_type: u32, flags: u32) -> BOOL {
    if prov_type > 999 {
        return set_err(NTE_BAD_PROV_TYPE);
    }
    if flags & !(CRYPT_MACHINE_DEFAULT | CRYPT_USER_DEFAULT | CRYPT_DELETE_DEFAULT) != 0
        || flags == CRYPT_DELETE_DEFAULT
    {
        return set_err(NTE_BAD_FLAGS);
    }
    if default_provider_name(prov_type).is_none() {
        return set_err(NTE_BAD_PROVIDER);
    }
    let value = if flags & CRYPT_DELETE_DEFAULT != 0 {
        None
    } else {
        let Some(&(_, canonical)) = BUILTIN_PROVIDERS
            .iter()
            .find(|(ty, provider)| *ty == prov_type && name.eq_ignore_ascii_case(provider))
        else {
            return set_err(NTE_BAD_PROVIDER);
        };
        Some(canonical)
    };
    let user = flags & CRYPT_USER_DEFAULT != 0;
    default_prov_overrides().lock().unwrap().insert((prov_type, user), value);
    TRUE
}

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

unsafe fn write_ansi_sized(s: &str, out: LPSTR, pcb: *mut u32) -> BOOL {
    if pcb.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let need = (s.len() + 1) as u32;
    if out.is_null() {
        std::ptr::write_unaligned(pcb, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb);
    std::ptr::write_unaligned(pcb, need);
    if cap < need {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), out, s.len());
    std::ptr::write_unaligned(out.add(s.len()), 0);
    TRUE
}

unsafe fn write_wide_sized(s: &str, out: LPWSTR, pcb: *mut u32) -> BOOL {
    if pcb.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let need_bytes = (wide.len() * 2) as u32;
    if out.is_null() {
        std::ptr::write_unaligned(pcb, need_bytes);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb);
    std::ptr::write_unaligned(pcb, need_bytes);
    if cap < need_bytes {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, out as *mut u8, wide.len() * 2);
    TRUE
}

// ============================================================================
// CryptoAPI Exports
// ============================================================================

pub unsafe extern "win64" fn CheckSignatureInFile(file: LPCSTR) -> BOOL {
    cryptbase::SystemFunction035(file)
}

pub unsafe extern "win64" fn CryptAcquireContextA(
    ph_prov: *mut usize,
    sz_container: LPCSTR,
    sz_provider: LPCSTR,
    dw_prov_type: u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptAcquireContextA(ph_prov, sz_container, sz_provider, dw_prov_type, dw_flags)
}

pub unsafe extern "win64" fn CryptAcquireContextW(
    ph_prov: *mut usize,
    sz_container: LPCWSTR,
    sz_provider: LPCWSTR,
    dw_prov_type: u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptAcquireContextW(ph_prov, sz_container, sz_provider, dw_prov_type, dw_flags)
}

pub unsafe extern "win64" fn CryptContextAddRef(
    h_prov: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptContextAddRef(h_prov, pdw_reserved, dw_flags)
}

pub unsafe extern "win64" fn CryptReleaseContext(h_prov: usize, dw_flags: u32) -> BOOL {
    advapi32::CryptReleaseContext(h_prov, dw_flags)
}

pub unsafe extern "win64" fn CryptCreateHash(
    h_prov: usize,
    alg_id: u32,
    h_key: usize,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    advapi32::CryptCreateHash(h_prov, alg_id, h_key, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CryptDestroyHash(h_hash: usize) -> BOOL {
    advapi32::CryptDestroyHash(h_hash)
}

pub unsafe extern "win64" fn CryptDuplicateHash(
    h_hash: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    advapi32::CryptDuplicateHash(h_hash, pdw_reserved, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CryptHashData(
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptHashData(h_hash, pb_data, dw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CryptHashSessionKey(
    h_hash: usize,
    h_key: usize,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptHashSessionKey(h_hash, h_key, dw_flags)
}

pub unsafe extern "win64" fn CryptGetHashParam(
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptGetHashParam(h_hash, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CryptSetHashParam(
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptSetHashParam(h_hash, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CryptGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptGenKey(h_prov, alg_id, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CryptDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptDeriveKey(h_prov, alg_id, h_base_data, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CryptDestroyKey(h_key: usize) -> BOOL {
    advapi32::CryptDestroyKey(h_key)
}

pub unsafe extern "win64" fn CryptDuplicateKey(
    h_key: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptDuplicateKey(h_key, pdw_reserved, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CryptGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    advapi32::CryptGetUserKey(h_prov, dw_key_spec, ph_user_key)
}

pub unsafe extern "win64" fn CryptGetKeyParam(
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptGetKeyParam(h_key, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CryptSetKeyParam(
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptSetKeyParam(h_key, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CryptExportKey(
    h_key: usize,
    h_exp_key: usize,
    dw_blob_type: u32,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    advapi32::CryptExportKey(h_key, h_exp_key, dw_blob_type, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CryptImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptImportKey(h_prov, pb_data, dw_data_len, h_pub_key, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CryptEncrypt(
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_buf_len: u32,
) -> BOOL {
    advapi32::CryptEncrypt(h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len, dw_buf_len)
}

pub unsafe extern "win64" fn CryptDecrypt(
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    advapi32::CryptDecrypt(h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CryptGenRandom(h_prov: usize, dw_len: u32, pb_buffer: *mut u8) -> BOOL {
    advapi32::CryptGenRandom(h_prov, dw_len, pb_buffer)
}

pub unsafe extern "win64" fn CryptGetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptGetProvParam(h_prov, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CryptSetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptSetProvParam(h_prov, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CryptSignHashA(
    h_hash: usize,
    dw_key_spec: u32,
    sz_description: LPCSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    advapi32::CryptSignHashA(h_hash, dw_key_spec, sz_description, dw_flags, pb_signature, pdw_sig_len)
}

pub unsafe extern "win64" fn CryptSignHashW(
    h_hash: usize,
    dw_key_spec: u32,
    sz_description: LPCWSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    advapi32::CryptSignHashW(h_hash, dw_key_spec, sz_description, dw_flags, pb_signature, pdw_sig_len)
}

pub unsafe extern "win64" fn CryptVerifySignatureA(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    sz_description: LPCSTR,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptVerifySignatureA(h_hash, pb_signature, dw_sig_len, h_pub_key, sz_description, dw_flags)
}

pub unsafe extern "win64" fn CryptVerifySignatureW(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    sz_description: LPCWSTR,
    dw_flags: u32,
) -> BOOL {
    advapi32::CryptVerifySignatureW(h_hash, pb_signature, dw_sig_len, h_pub_key, sz_description, dw_flags)
}

pub unsafe extern "win64" fn CryptEnumProvidersA(
    dw_index: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    pdw_prov_type: *mut u32,
    psz_prov_name: LPSTR,
    pcb_prov_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pdw_prov_type.is_null() || pcb_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_flags != 0 {
        return set_err(NTE_BAD_FLAGS);
    }
    let Some(&(pt, name)) = BUILTIN_PROVIDERS.get(dw_index as usize) else {
        return set_err(err::ERROR_NO_MORE_ITEMS);
    };
    std::ptr::write_unaligned(pdw_prov_type, pt);
    write_ansi_sized(name, psz_prov_name, pcb_prov_name)
}

pub unsafe extern "win64" fn CryptEnumProvidersW(
    dw_index: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    pdw_prov_type: *mut u32,
    psz_prov_name: LPWSTR,
    pcb_prov_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pdw_prov_type.is_null() || pcb_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_flags != 0 {
        return set_err(NTE_BAD_FLAGS);
    }
    let Some(&(pt, name)) = BUILTIN_PROVIDERS.get(dw_index as usize) else {
        return set_err(err::ERROR_NO_MORE_ITEMS);
    };
    std::ptr::write_unaligned(pdw_prov_type, pt);
    write_wide_sized(name, psz_prov_name, pcb_prov_name)
}

pub unsafe extern "win64" fn CryptEnumProviderTypesA(
    dw_index: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    pdw_prov_type: *mut u32,
    psz_type_name: LPSTR,
    pcb_type_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pdw_prov_type.is_null() || pcb_type_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_flags != 0 {
        return set_err(NTE_BAD_FLAGS);
    }
    let Some(&(pt, name)) = BUILTIN_PROV_TYPES.get(dw_index as usize) else {
        return set_err(err::ERROR_NO_MORE_ITEMS);
    };
    std::ptr::write_unaligned(pdw_prov_type, pt);
    write_ansi_sized(name, psz_type_name, pcb_type_name)
}

pub unsafe extern "win64" fn CryptEnumProviderTypesW(
    dw_index: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    pdw_prov_type: *mut u32,
    psz_type_name: LPWSTR,
    pcb_type_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pdw_prov_type.is_null() || pcb_type_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_flags != 0 {
        return set_err(NTE_BAD_FLAGS);
    }
    let Some(&(pt, name)) = BUILTIN_PROV_TYPES.get(dw_index as usize) else {
        return set_err(err::ERROR_NO_MORE_ITEMS);
    };
    std::ptr::write_unaligned(pdw_prov_type, pt);
    write_wide_sized(name, psz_type_name, pcb_type_name)
}

pub unsafe extern "win64" fn CryptGetDefaultProviderA(
    dw_prov_type: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    psz_prov_name: LPSTR,
    pcb_prov_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pcb_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let name = match query_default(dw_prov_type, dw_flags) {
        Ok(n) => n,
        Err(code) => return set_err(code),
    };
    write_ansi_sized(name, psz_prov_name, pcb_prov_name)
}

pub unsafe extern "win64" fn CryptGetDefaultProviderW(
    dw_prov_type: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    psz_prov_name: LPWSTR,
    pcb_prov_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pcb_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let name = match query_default(dw_prov_type, dw_flags) {
        Ok(n) => n,
        Err(code) => return set_err(code),
    };
    write_wide_sized(name, psz_prov_name, pcb_prov_name)
}

pub unsafe extern "win64" fn CryptSetProviderA(psz_prov_name: LPCSTR, dw_prov_type: u32) -> BOOL {
    CryptSetProviderExA(psz_prov_name, dw_prov_type, std::ptr::null(), CRYPT_USER_DEFAULT)
}

pub unsafe extern "win64" fn CryptSetProviderW(psz_prov_name: LPCWSTR, dw_prov_type: u32) -> BOOL {
    CryptSetProviderExW(psz_prov_name, dw_prov_type, std::ptr::null(), CRYPT_USER_DEFAULT)
}

pub unsafe extern "win64" fn CryptSetProviderExA(
    psz_prov_name: LPCSTR,
    dw_prov_type: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
) -> BOOL {
    if !pdw_reserved.is_null() || psz_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let name = crate::strings::from_ansi(psz_prov_name);
    set_default(&name, dw_prov_type, dw_flags)
}

pub unsafe extern "win64" fn CryptSetProviderExW(
    psz_prov_name: LPCWSTR,
    dw_prov_type: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
) -> BOOL {
    if !pdw_reserved.is_null() || psz_prov_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let name = crate::strings::from_wide(psz_prov_name);
    set_default(&name, dw_prov_type, dw_flags)
}

// ============================================================================
// SystemFunction006..035 forwards (exact Wine cryptsp.spec surface)
// ============================================================================

pub unsafe extern "win64" fn SystemFunction006(password: *const u8, hash: *mut u8) -> NTSTATUS {
    cryptbase::SystemFunction006(password, hash)
}

pub unsafe extern "win64" fn SystemFunction007(
    string: *const UnicodeString,
    hash: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction007(string, hash)
}

pub unsafe extern "win64" fn SystemFunction008(
    challenge: *const u8,
    hash: *const u8,
    response: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction008(challenge, hash, response)
}

pub unsafe extern "win64" fn SystemFunction009(
    challenge: *const u8,
    hash: *const u8,
    response: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction009(challenge, hash, response)
}

pub unsafe extern "win64" fn SystemFunction010(
    unknown: *mut c_void,
    data: *const u8,
    hash: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction010(unknown, data, hash)
}

pub unsafe extern "win64" fn SystemFunction011(
    unknown: *mut c_void,
    data: *const u8,
    hash: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction011(unknown, data, hash)
}

pub unsafe extern "win64" fn SystemFunction012(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction012(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction013(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction013(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction014(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction014(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction015(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction015(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction016(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction016(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction018(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction018(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction020(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction020(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction021(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction021(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction022(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction022(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction023(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction023(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction024(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction024(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction025(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction025(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction026(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction026(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction027(
    inp: *const u8,
    key: *const u8,
    out: *mut u8,
) -> NTSTATUS {
    cryptbase::SystemFunction027(inp, key, out)
}

pub unsafe extern "win64" fn SystemFunction030(b1: *const u8, b2: *const u8) -> BOOL {
    cryptbase::SystemFunction030(b1, b2)
}

pub unsafe extern "win64" fn SystemFunction031(b1: *const u8, b2: *const u8) -> BOOL {
    cryptbase::SystemFunction031(b1, b2)
}

pub unsafe extern "win64" fn SystemFunction032(
    data: *mut Ustring,
    key: *const Ustring,
) -> NTSTATUS {
    cryptbase::SystemFunction032(data, key)
}

pub unsafe extern "win64" fn SystemFunction033(
    data: *mut Ustring,
    key: *const Ustring,
) -> NTSTATUS {
    cryptbase::SystemFunction033(data, key)
}

pub unsafe extern "win64" fn SystemFunction035(file: LPCSTR) -> BOOL {
    CheckSignatureInFile(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CALG_SHA_256: u32 = 0x0000_800C;
    const CALG_AES_128: u32 = 0x0000_660E;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    const HP_HASHVAL: u32 = 0x0002;

    #[test]
    fn signature_aliases_never_accept_unverified_input() {
        type Check = unsafe extern "win64" fn(LPCSTR) -> BOOL;
        for verify in [
            cryptbase::SystemFunction035 as Check,
            CheckSignatureInFile,
            SystemFunction035,
        ] {
            unsafe {
                assert_eq!(verify(std::ptr::null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(verify(b"\0".as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(verify(b"unverified.dll\0".as_ptr()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            }
        }
    }

    #[test]
    fn local_provider_preferences_are_scoped_and_used_by_acquire() {
        use std::ptr::{null, null_mut};
        struct Restore(ProviderDefaults);
        impl Drop for Restore {
            fn drop(&mut self) {
                *default_prov_overrides().lock().unwrap() = std::mem::take(&mut self.0);
            }
        }
        let _restore = Restore(std::mem::take(&mut *default_prov_overrides().lock().unwrap()));
        unsafe {
            let machine = crate::strings::to_wide_z(BUILTIN_PROVIDERS[1].1);
            let user = b"Microsoft Base Cryptographic Provider v1.0\0";
            assert_eq!(advapi32::CryptSetProviderExW(machine.as_ptr(), 1, null(), CRYPT_MACHINE_DEFAULT), TRUE);
            assert_eq!(advapi32::CryptSetProviderA(user.as_ptr(), 1), TRUE);
            let mut len = 0;
            assert_eq!(CryptGetDefaultProviderA(1, null(), CRYPT_USER_DEFAULT, null_mut(), &mut len), TRUE);
            assert_eq!(len, user.len() as u32);
            assert_eq!(query_default(1, CRYPT_MACHINE_DEFAULT), Ok(BUILTIN_PROVIDERS[1].1));
            let mut prov = 0;
            assert_eq!(CryptAcquireContextA(&mut prov, null(), null(), 1, CRYPT_VERIFYCONTEXT), TRUE);
            let mut data = [0u8; 128];
            len = data.len() as u32;
            assert_eq!(CryptGetProvParam(prov, 4, data.as_mut_ptr(), &mut len, 0), TRUE);
            assert_eq!(&data[..len as usize], user);
            assert_eq!(CryptReleaseContext(prov, 0), TRUE);
            assert_eq!(CryptSetProviderExA(user.as_ptr(), 1, null(), CRYPT_DELETE_DEFAULT), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(CryptSetProviderA(b"not installed\0".as_ptr(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_PROVIDER);
            assert_eq!(CryptSetProviderExA(user.as_ptr(), 1, null(), CRYPT_USER_DEFAULT | CRYPT_DELETE_DEFAULT), TRUE);
            assert_eq!(query_default(1, CRYPT_USER_DEFAULT), Err(NTE_PROV_TYPE_ENTRY_BAD));
            assert_eq!(acquire_provider_name(1), Ok(Some(BUILTIN_PROVIDERS[1].1)));
            assert_eq!(query_default(1000, 0), Err(NTE_BAD_PROV_TYPE));
        }
    }

    #[test]
    fn capi_context_hash_addref_and_encrypt_roundtrip() {
        unsafe {
            let mut h_prov = 0usize;
            assert_eq!(
                CryptAcquireContextA(
                    &mut h_prov,
                    std::ptr::null(),
                    std::ptr::null(),
                    PROV_RSA_AES,
                    CRYPT_VERIFYCONTEXT,
                ),
                TRUE
            );
            assert_ne!(h_prov, 0);

            // AddRef / ReleaseContext balance
            assert_eq!(CryptContextAddRef(h_prov, std::ptr::null(), 0), TRUE);
            assert_eq!(CryptReleaseContext(h_prov, 0), TRUE);

            // Context is still alive after first release; hash SHA-256("abc")
            let mut h_hash = 0usize;
            assert_eq!(CryptCreateHash(h_prov, CALG_SHA_256, 0, 0, &mut h_hash), TRUE);
            assert_eq!(CryptHashData(h_hash, b"abc".as_ptr(), 3, 0), TRUE);
            let mut digest = [0u8; 32];
            let mut dlen = 32u32;
            assert_eq!(CryptGetHashParam(h_hash, HP_HASHVAL, digest.as_mut_ptr(), &mut dlen, 0), TRUE);
            assert_eq!(dlen, 32);
            assert_eq!(digest[0], 0xBA);
            assert_eq!(digest[1], 0x78);

            // Derive AES-128 key and encrypt/decrypt
            let mut h_key = 0usize;
            assert_eq!(CryptDeriveKey(h_prov, CALG_AES_128, h_hash, CRYPT_EXPORTABLE, &mut h_key), TRUE);
            let mut h_hash2 = 0usize;
            assert_eq!(CryptCreateHash(h_prov, CALG_SHA_256, 0, 0, &mut h_hash2), TRUE);
            assert_eq!(CryptHashSessionKey(h_hash2, h_key, 0), TRUE);
            assert_eq!(CryptDestroyHash(h_hash2), TRUE);

            let mut buf = [0u8; 64];
            buf[..11].copy_from_slice(b"Hello CAPI!");
            let mut len = 11u32;
            assert_eq!(CryptEncrypt(h_key, 0, TRUE, 0, buf.as_mut_ptr(), &mut len, 64), TRUE);
            assert_eq!(len, 16);
            assert_eq!(CryptDecrypt(h_key, 0, TRUE, 0, buf.as_mut_ptr(), &mut len), TRUE);
            assert_eq!(&buf[..len as usize], b"Hello CAPI!");

            assert_eq!(CryptDestroyKey(h_key), TRUE);
            assert_eq!(CryptDestroyHash(h_hash), TRUE);
            assert_eq!(CryptReleaseContext(h_prov, 0), TRUE);
        }
    }

    #[test]
    fn enum_providers_and_default_provider() {
        unsafe {
            let mut pt = 0u32;
            let mut len = 0u32;
            assert_eq!(CryptEnumProvidersA(0, std::ptr::null(), 0, &mut pt, std::ptr::null_mut(), &mut len), TRUE);
            assert!(len > 1);
            let mut name = vec![0u8; len as usize];
            assert_eq!(CryptEnumProvidersA(0, std::ptr::null(), 0, &mut pt, name.as_mut_ptr(), &mut len), TRUE);
            assert_eq!(pt, PROV_RSA_FULL);

            let mut dlen = 0u32;
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_AES, std::ptr::null(), 0, std::ptr::null_mut(), &mut dlen),
                TRUE
            );
            let mut wbuf = vec![0u16; (dlen / 2) as usize];
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_AES, std::ptr::null(), 0, wbuf.as_mut_ptr(), &mut dlen),
                TRUE
            );
            let s = crate::strings::from_wide(wbuf.as_ptr());
            assert!(s.contains("AES"));
        }
    }
}
