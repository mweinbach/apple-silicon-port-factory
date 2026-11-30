// Ported from Wine 11.23 dlls/rsaenh/ (LGPL-2.1-or-later)

//! `rsaenh.dll`: Microsoft Enhanced Cryptographic Provider (RSA / AES / RC2 / RC4 / DES / 3DES).
//!
//! Exports the full 25-function CAPI CSP SPI (`CPAcquireContext`..`CPVerifySignature`)
//! plus `DllRegisterServer` and `DllUnregisterServer`, backed directly by
//! `crate::advapi32` and `crate::misc::cryptsp`.

use crate::advapi32;
use crate::misc::cryptsp;
use crate::types::{err, BOOL, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const NTE_BAD_UID: u32 = 0x8009_0001;
const CRYPT_FIRST: u32 = 1;
const CRYPT_NEXT: u32 = 2;

const PROV_RSA_FULL: u32 = 1;
const PROV_RSA_AES: u32 = 24;

const PP_ENUMALGS: u32 = 1;
const PP_ENUMCONTAINERS: u32 = 2;
const PP_CONTAINER: u32 = 6;
const PP_PROVTYPE: u32 = 16;
const PP_ENUMALGS_EX: u32 = 22;
const PP_UNIQUE_CONTAINER: u32 = 36;
const PP_KEYSPEC: u32 = 39;

const AT_KEYEXCHANGE: u32 = 1;
const AT_SIGNATURE: u32 = 2;

const CRYPT_FLAG_SIGNING: u32 = 0x20;

const CALG_MD2: u32 = 0x0000_8001;
const CALG_MD4: u32 = 0x0000_8002;
const CALG_MD5: u32 = 0x0000_8003;
const CALG_SHA1: u32 = 0x0000_8004;
const CALG_SHA_256: u32 = 0x0000_800C;
const CALG_SHA_384: u32 = 0x0000_800D;
const CALG_SHA_512: u32 = 0x0000_800E;
const CALG_DES: u32 = 0x0000_6601;
const CALG_RC2: u32 = 0x0000_6602;
const CALG_3DES: u32 = 0x0000_6603;
const CALG_3DES_112: u32 = 0x0000_6609;
const CALG_AES_128: u32 = 0x0000_660E;
const CALG_AES_192: u32 = 0x0000_660F;
const CALG_AES_256: u32 = 0x0000_6610;
const CALG_RC4: u32 = 0x0000_6801;
const CALG_RSA_SIGN: u32 = 0x0000_2400;
const CALG_RSA_KEYX: u32 = 0x0000_A400;

/// Win64 `VTableProvStruc` passed by CryptoAPI to `CPAcquireContext`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VTableProvStruc {
    pub version: u32,
    pub _pad0: u32,
    pub func_verify_image: usize,
    pub func_return_hwnd: usize,
    pub dw_prov_type: u32,
    pub _pad1: u32,
    pub pb_context_info: *mut u8,
    pub cb_context_info: u32,
    pub _pad2: u32,
    pub psz_prov_name: LPCSTR,
}
const _: () = assert!(std::mem::size_of::<VTableProvStruc>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
struct ProvEnumAlgs {
    ai_algid: u32,
    dw_bit_len: u32,
    dw_name_len: u32,
    sz_name: [u8; 20],
}
const _: () = assert!(std::mem::size_of::<ProvEnumAlgs>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct ProvEnumAlgsEx {
    ai_algid: u32,
    dw_default_len: u32,
    dw_min_len: u32,
    dw_max_len: u32,
    dw_protocols: u32,
    dw_name_len: u32,
    sz_name: [u8; 20],
    dw_long_name_len: u32,
    sz_long_name: [u8; 40],
}
const _: () = assert!(std::mem::size_of::<ProvEnumAlgsEx>() == 88);

struct AlgEntry {
    alg_id: u32,
    def_len: u32,
    min_len: u32,
    max_len: u32,
    protocols: u32,
    name: &'static str,
    long_name: &'static str,
}

const RSAENH_ALGS: &[AlgEntry] = &[
    AlgEntry { alg_id: CALG_RC2, def_len: 128, min_len: 40, max_len: 128, protocols: 0, name: "RC2", long_name: "RSA Data Security's RC2" },
    AlgEntry { alg_id: CALG_RC4, def_len: 128, min_len: 40, max_len: 128, protocols: 0, name: "RC4", long_name: "RSA Data Security's RC4" },
    AlgEntry { alg_id: CALG_DES, def_len: 56, min_len: 56, max_len: 56, protocols: 0, name: "DES", long_name: "Data Encryption Standard (DES)" },
    AlgEntry { alg_id: CALG_3DES_112, def_len: 112, min_len: 112, max_len: 112, protocols: 0, name: "3DES TWO KEY", long_name: "Two Key Triple DES" },
    AlgEntry { alg_id: CALG_3DES, def_len: 168, min_len: 168, max_len: 168, protocols: 0, name: "3DES", long_name: "Three Key Triple DES" },
    AlgEntry { alg_id: CALG_AES_128, def_len: 128, min_len: 128, max_len: 128, protocols: 0, name: "AES-128", long_name: "Advanced Encryption Standard (AES-128)" },
    AlgEntry { alg_id: CALG_AES_192, def_len: 192, min_len: 192, max_len: 192, protocols: 0, name: "AES-192", long_name: "Advanced Encryption Standard (AES-192)" },
    AlgEntry { alg_id: CALG_AES_256, def_len: 256, min_len: 256, max_len: 256, protocols: 0, name: "AES-256", long_name: "Advanced Encryption Standard (AES-256)" },
    AlgEntry { alg_id: CALG_SHA1, def_len: 160, min_len: 160, max_len: 160, protocols: CRYPT_FLAG_SIGNING, name: "SHA-1", long_name: "Secure Hash Algorithm (SHA-1)" },
    AlgEntry { alg_id: CALG_SHA_256, def_len: 256, min_len: 256, max_len: 256, protocols: CRYPT_FLAG_SIGNING, name: "SHA-256", long_name: "Secure Hash Algorithm (SHA-256)" },
    AlgEntry { alg_id: CALG_SHA_384, def_len: 384, min_len: 384, max_len: 384, protocols: CRYPT_FLAG_SIGNING, name: "SHA-384", long_name: "Secure Hash Algorithm (SHA-384)" },
    AlgEntry { alg_id: CALG_SHA_512, def_len: 512, min_len: 512, max_len: 512, protocols: CRYPT_FLAG_SIGNING, name: "SHA-512", long_name: "Secure Hash Algorithm (SHA-512)" },
    AlgEntry { alg_id: CALG_MD2, def_len: 128, min_len: 128, max_len: 128, protocols: CRYPT_FLAG_SIGNING, name: "MD2", long_name: "Message Digest 2 (MD2)" },
    AlgEntry { alg_id: CALG_MD4, def_len: 128, min_len: 128, max_len: 128, protocols: CRYPT_FLAG_SIGNING, name: "MD4", long_name: "Message Digest 4 (MD4)" },
    AlgEntry { alg_id: CALG_MD5, def_len: 128, min_len: 128, max_len: 128, protocols: CRYPT_FLAG_SIGNING, name: "MD5", long_name: "Message Digest 5 (MD5)" },
    AlgEntry { alg_id: CALG_RSA_SIGN, def_len: 2048, min_len: 512, max_len: 4096, protocols: CRYPT_FLAG_SIGNING, name: "RSA_SIGN", long_name: "RSA Signature" },
    AlgEntry { alg_id: CALG_RSA_KEYX, def_len: 2048, min_len: 512, max_len: 4096, protocols: 0, name: "RSA_KEYX", long_name: "RSA Key Exchange" },
];

fn enum_cursors() -> &'static Mutex<HashMap<usize, usize>> {
    static CURSORS: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    CURSORS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

unsafe fn check_prov(h_prov: usize) -> bool {
    let mut pt = 0u32;
    let mut len = 4u32;
    advapi32::CryptGetProvParam(h_prov, PP_PROVTYPE, &mut pt as *mut u32 as *mut u8, &mut len, 0)
        != FALSE
}

fn fill_fixed_cstr<const N: usize>(s: &str) -> (u32, [u8; N]) {
    let mut buf = [0u8; N];
    let bytes = s.as_bytes();
    let n = bytes.len().min(N - 1);
    buf[..n].copy_from_slice(&bytes[..n]);
    ((n + 1) as u32, buf)
}

// ============================================================================
// CSP SPI Exports (rsaenh.spec)
// ============================================================================

pub unsafe extern "win64" fn CPAcquireContext(
    ph_prov: *mut usize,
    psz_container: LPCSTR,
    dw_flags: u32,
    p_vtable: *const VTableProvStruc,
) -> BOOL {
    let (prov_type, prov_name) = if !p_vtable.is_null() {
        let vt = std::ptr::read_unaligned(p_vtable);
        let pt = if vt.version >= 2 && vt.dw_prov_type != 0 {
            vt.dw_prov_type
        } else {
            PROV_RSA_AES
        };
        let pn = if vt.version >= 3 && !vt.psz_prov_name.is_null() {
            vt.psz_prov_name
        } else {
            std::ptr::null()
        };
        (pt, pn)
    } else {
        (PROV_RSA_FULL, std::ptr::null())
    };
    advapi32::CryptAcquireContextA(ph_prov, psz_container, prov_name, prov_type, dw_flags)
}

pub unsafe extern "win64" fn CPReleaseContext(h_prov: usize, dw_flags: u32) -> BOOL {
    enum_cursors().lock().unwrap().remove(&h_prov);
    advapi32::CryptReleaseContext(h_prov, dw_flags)
}

pub unsafe extern "win64" fn CPGenRandom(h_prov: usize, dw_len: u32, pb_buffer: *mut u8) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptGenRandom(h_prov, dw_len, pb_buffer)
}

pub unsafe extern "win64" fn CPCreateHash(
    h_prov: usize,
    alg_id: u32,
    h_key: usize,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    advapi32::CryptCreateHash(h_prov, alg_id, h_key, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CPHashData(
    h_prov: usize,
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptHashData(h_hash, pb_data, dw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPHashSessionKey(
    h_prov: usize,
    h_hash: usize,
    h_key: usize,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    cryptsp::CryptHashSessionKey(h_hash, h_key, dw_flags)
}

pub unsafe extern "win64" fn CPGetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptGetHashParam(h_hash, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptSetHashParam(h_hash, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPDestroyHash(h_prov: usize, h_hash: usize) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptDestroyHash(h_hash)
}

pub unsafe extern "win64" fn CPDuplicateHash(
    h_prov: usize,
    h_hash: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptDuplicateHash(h_hash, pdw_reserved, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CPGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptGenKey(h_prov, alg_id, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptDeriveKey(h_prov, alg_id, h_base_data, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    advapi32::CryptImportKey(h_prov, pb_data, dw_data_len, h_pub_key, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPExportKey(
    h_prov: usize,
    h_key: usize,
    h_pub_key: usize,
    dw_blob_type: u32,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptExportKey(h_key, h_pub_key, dw_blob_type, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CPDestroyKey(h_prov: usize, h_key: usize) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptDestroyKey(h_key)
}

pub unsafe extern "win64" fn CPDuplicateKey(
    h_prov: usize,
    h_key: usize,
    pdw_reserved: *const u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptDuplicateKey(h_key, pdw_reserved, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPEncrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_buf_len: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptEncrypt(h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len, dw_buf_len)
}

pub unsafe extern "win64" fn CPDecrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptDecrypt(h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CPSignHash(
    h_prov: usize,
    h_hash: usize,
    dw_key_spec: u32,
    sz_description: LPCWSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptSignHashW(h_hash, dw_key_spec, sz_description, dw_flags, pb_signature, pdw_sig_len)
}

pub unsafe extern "win64" fn CPVerifySignature(
    h_prov: usize,
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    sz_description: LPCWSTR,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptVerifySignatureW(
        h_hash,
        pb_signature,
        dw_sig_len,
        h_pub_key,
        sz_description,
        dw_flags,
    )
}

pub unsafe extern "win64" fn CPGetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    match dw_param {
        PP_ENUMALGS | PP_ENUMALGS_EX => {
            let need = if dw_param == PP_ENUMALGS {
                std::mem::size_of::<ProvEnumAlgs>() as u32
            } else {
                std::mem::size_of::<ProvEnumAlgsEx>() as u32
            };
            if pb_data.is_null() {
                if (dw_flags & CRYPT_FIRST) != 0 {
                    enum_cursors().lock().unwrap().insert(h_prov, 0);
                }
                std::ptr::write_unaligned(pdw_data_len, need);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            if cap < need {
                std::ptr::write_unaligned(pdw_data_len, need);
                return set_err(err::ERROR_MORE_DATA);
            }
            let idx = {
                let mut map = enum_cursors().lock().unwrap();
                let entry = map.entry(h_prov).or_insert(0);
                if (dw_flags & CRYPT_FIRST) != 0 {
                    *entry = 0;
                } else if (dw_flags & CRYPT_NEXT) == 0 && dw_flags != 0 {
                    return set_err(err::ERROR_INVALID_FLAGS);
                }
                let cur = *entry;
                if cur >= RSAENH_ALGS.len() {
                    return set_err(err::ERROR_NO_MORE_ITEMS);
                }
                *entry = cur + 1;
                cur
            };
            let a = &RSAENH_ALGS[idx];
            if dw_param == PP_ENUMALGS {
                let (dw_name_len, sz_name) = fill_fixed_cstr::<20>(a.name);
                let out = ProvEnumAlgs {
                    ai_algid: a.alg_id,
                    dw_bit_len: a.def_len,
                    dw_name_len,
                    sz_name,
                };
                std::ptr::write_unaligned(pb_data as *mut ProvEnumAlgs, out);
            } else {
                let (dw_name_len, sz_name) = fill_fixed_cstr::<20>(a.name);
                let (dw_long_name_len, sz_long_name) = fill_fixed_cstr::<40>(a.long_name);
                let out = ProvEnumAlgsEx {
                    ai_algid: a.alg_id,
                    dw_default_len: a.def_len,
                    dw_min_len: a.min_len,
                    dw_max_len: a.max_len,
                    dw_protocols: a.protocols,
                    dw_name_len,
                    sz_name,
                    dw_long_name_len,
                    sz_long_name,
                };
                std::ptr::write_unaligned(pb_data as *mut ProvEnumAlgsEx, out);
            }
            std::ptr::write_unaligned(pdw_data_len, need);
            TRUE
        }
        PP_ENUMCONTAINERS => set_err(err::ERROR_NO_MORE_ITEMS),
        PP_KEYSPEC => {
            let val = AT_KEYEXCHANGE | AT_SIGNATURE;
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, 4);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, 4);
            if cap < 4 {
                return set_err(err::ERROR_MORE_DATA);
            }
            std::ptr::write_unaligned(pb_data as *mut u32, val);
            TRUE
        }
        PP_UNIQUE_CONTAINER => {
            advapi32::CryptGetProvParam(h_prov, PP_CONTAINER, pb_data, pdw_data_len, dw_flags)
        }
        _ => advapi32::CryptGetProvParam(h_prov, dw_param, pb_data, pdw_data_len, dw_flags),
    }
}

pub unsafe extern "win64" fn CPSetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    cryptsp::CryptSetProvParam(h_prov, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptGetKeyParam(h_key, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    if !check_prov(h_prov) {
        return set_err(NTE_BAD_UID);
    }
    advapi32::CryptSetKeyParam(h_key, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    advapi32::CryptGetUserKey(h_prov, dw_key_spec, ph_user_key)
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

    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    const PUBLICKEYBLOB: u32 = 0x06;
    const HP_HASHVAL: u32 = 0x0002;

    #[test]
    fn rsaenh_enum_algs_hash_and_rsa_sign_verify() {
        unsafe {
            let mut h_prov = 0usize;
            let vt = VTableProvStruc {
                version: 2,
                _pad0: 0,
                func_verify_image: 0,
                func_return_hwnd: 0,
                dw_prov_type: PROV_RSA_AES,
                _pad1: 0,
                pb_context_info: std::ptr::null_mut(),
                cb_context_info: 0,
                _pad2: 0,
                psz_prov_name: std::ptr::null(),
            };
            assert_eq!(CPAcquireContext(&mut h_prov, std::ptr::null(), CRYPT_VERIFYCONTEXT, &vt), TRUE);

            // Enumerate algorithms
            let mut alg = std::mem::zeroed::<ProvEnumAlgsEx>();
            let mut alen = std::mem::size_of::<ProvEnumAlgsEx>() as u32;
            assert_eq!(
                CPGetProvParam(h_prov, PP_ENUMALGS_EX, &mut alg as *mut _ as *mut u8, &mut alen, CRYPT_FIRST),
                TRUE
            );
            assert_eq!(alg.ai_algid, CALG_RC2);
            let mut count = 1usize;
            while CPGetProvParam(h_prov, PP_ENUMALGS_EX, &mut alg as *mut _ as *mut u8, &mut alen, CRYPT_NEXT) == TRUE {
                count += 1;
            }
            assert_eq!(count, RSAENH_ALGS.len());

            // Random bytes
            let mut rnd = [0u8; 16];
            assert_eq!(CPGenRandom(h_prov, 16, rnd.as_mut_ptr()), TRUE);
            assert!(rnd.iter().any(|&b| b != 0));

            // Generate 1024-bit RSA signing key, sign SHA-256 hash, export pubkey, verify
            let mut h_key = 0usize;
            assert_eq!(
                CPGenKey(h_prov, AT_SIGNATURE, (1024u32 << 16) | CRYPT_EXPORTABLE, &mut h_key),
                TRUE
            );
            let mut h_hash = 0usize;
            assert_eq!(CPCreateHash(h_prov, CALG_SHA_256, 0, 0, &mut h_hash), TRUE);
            assert_eq!(CPHashData(h_prov, h_hash, b"rsaenh test payload".as_ptr(), 19, 0), TRUE);

            let mut sig_len = 0u32;
            assert_eq!(
                CPSignHash(h_prov, h_hash, AT_SIGNATURE, std::ptr::null(), 0, std::ptr::null_mut(), &mut sig_len),
                TRUE
            );
            assert_eq!(sig_len, 128);
            let mut sig = vec![0u8; sig_len as usize];
            assert_eq!(
                CPSignHash(h_prov, h_hash, AT_SIGNATURE, std::ptr::null(), 0, sig.as_mut_ptr(), &mut sig_len),
                TRUE
            );

            // Export public key and re-import to verify
            let mut pub_len = 0u32;
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut pub_len), TRUE);
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(CPExportKey(h_prov, h_key, 0, PUBLICKEYBLOB, 0, pub_blob.as_mut_ptr(), &mut pub_len), TRUE);
            let mut h_pub = 0usize;
            assert_eq!(CPImportKey(h_prov, pub_blob.as_ptr(), pub_len, 0, 0, &mut h_pub), TRUE);
            assert_eq!(
                CPVerifySignature(h_prov, h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0),
                TRUE
            );

            // Tampered signature must fail
            sig[0] ^= 0xFF;
            assert_eq!(
                CPVerifySignature(h_prov, h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0),
                FALSE
            );

            // Duplicate hash check
            let mut h_dup = 0usize;
            assert_eq!(CPDuplicateHash(h_prov, h_hash, std::ptr::null(), 0, &mut h_dup), TRUE);
            let mut d1 = [0u8; 32];
            let mut d2 = [0u8; 32];
            let mut l1 = 32u32;
            let mut l2 = 32u32;
            assert_eq!(CPGetHashParam(h_prov, h_hash, HP_HASHVAL, d1.as_mut_ptr(), &mut l1, 0), TRUE);
            assert_eq!(CPGetHashParam(h_prov, h_dup, HP_HASHVAL, d2.as_mut_ptr(), &mut l2, 0), TRUE);
            assert_eq!(d1, d2);

            assert_eq!(CPDestroyHash(h_prov, h_dup), TRUE);
            assert_eq!(CPDestroyHash(h_prov, h_hash), TRUE);
            assert_eq!(CPDestroyKey(h_prov, h_pub), TRUE);
            assert_eq!(CPDestroyKey(h_prov, h_key), TRUE);
            assert_eq!(CPReleaseContext(h_prov, 0), TRUE);
        }
    }
}
