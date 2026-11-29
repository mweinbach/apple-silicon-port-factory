// Ported from Wine 11.23 dlls/gpkcsp/ (LGPL-2.1-or-later)

//! `gpkcsp.dll`: Gemplus GemSAFE Smart Card Cryptographic Service Provider.
//!
//! Exports all 26 entry points from `gpkcsp.spec` (23 CAPI CSP SPI functions
//! plus `DllMain`, `DllRegisterServer`, and `DllUnregisterServer`), backed by
//! `crate::misc::rsaenh` with GemSAFE provider identity parameters.

use crate::misc::rsaenh::{self, VTableProvStruc};
use crate::types::{err, BOOL, DWORD, FALSE, HINSTANCE, HRESULT, LPCSTR, LPCWSTR, LPVOID, S_OK, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const PP_IMPTYPE: u32 = 3;
const PP_NAME: u32 = 4;
const PP_VERSION: u32 = 5;
const CRYPT_IMPL_MIXED: u32 = 3;
const GPKCSP_VERSION: u32 = 0x0000_0200;
const PROVIDER_NAME: &str = "Gemplus GemSAFE Card CSP v1.0";

// ============================================================================
// DLL entry points
// ============================================================================

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ============================================================================
// CSP SPI exports (gpkcsp.spec)
// ============================================================================

pub unsafe extern "win64" fn CPAcquireContext(
    ph_prov: *mut usize,
    psz_container: LPCSTR,
    dw_flags: u32,
    p_vtable: *const VTableProvStruc,
) -> BOOL {
    rsaenh::CPAcquireContext(ph_prov, psz_container, dw_flags, p_vtable)
}

pub unsafe extern "win64" fn CPReleaseContext(h_prov: usize, dw_flags: u32) -> BOOL {
    rsaenh::CPReleaseContext(h_prov, dw_flags)
}

pub unsafe extern "win64" fn CPGenRandom(h_prov: usize, dw_len: u32, pb_buffer: *mut u8) -> BOOL {
    rsaenh::CPGenRandom(h_prov, dw_len, pb_buffer)
}

pub unsafe extern "win64" fn CPCreateHash(
    h_prov: usize,
    alg_id: u32,
    h_key: usize,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    rsaenh::CPCreateHash(h_prov, alg_id, h_key, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CPHashData(
    h_prov: usize,
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPHashData(h_prov, h_hash, pb_data, dw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPHashSessionKey(
    h_prov: usize,
    h_hash: usize,
    h_key: usize,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPHashSessionKey(h_prov, h_hash, h_key, dw_flags)
}

pub unsafe extern "win64" fn CPGetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPGetHashParam(h_prov, h_hash, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetHashParam(h_prov, h_hash, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPDestroyHash(h_prov: usize, h_hash: usize) -> BOOL {
    rsaenh::CPDestroyHash(h_prov, h_hash)
}

pub unsafe extern "win64" fn CPGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPGenKey(h_prov, alg_id, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPDeriveKey(h_prov, alg_id, h_base_data, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPImportKey(h_prov, pb_data, dw_data_len, h_pub_key, dw_flags, ph_key)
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
    rsaenh::CPExportKey(h_prov, h_key, h_pub_key, dw_blob_type, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CPDestroyKey(h_prov: usize, h_key: usize) -> BOOL {
    rsaenh::CPDestroyKey(h_prov, h_key)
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
    rsaenh::CPEncrypt(
        h_prov,
        h_key,
        h_hash,
        final_block,
        dw_flags,
        pb_data,
        pdw_data_len,
        dw_buf_len,
    )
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
    rsaenh::CPDecrypt(h_prov, h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len)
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
    rsaenh::CPSignHash(h_prov, h_hash, dw_key_spec, sz_description, dw_flags, pb_signature, pdw_sig_len)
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
    rsaenh::CPVerifySignature(
        h_prov,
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
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match dw_param {
        PP_NAME => {
            // Verify provider handle first via rsaenh
            let mut probe = 0u32;
            if rsaenh::CPGetProvParam(h_prov, PP_VERSION, std::ptr::null_mut(), &mut probe, 0) == FALSE {
                return FALSE;
            }
            let bytes = PROVIDER_NAME.as_bytes();
            let need = (bytes.len() + 1) as u32;
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, need);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, need);
            if cap < need {
                crate::teb::set_last_error(err::ERROR_MORE_DATA);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
            std::ptr::write_unaligned(pb_data.add(bytes.len()), 0u8);
            TRUE
        }
        PP_IMPTYPE | PP_VERSION => {
            let mut probe = 0u32;
            if rsaenh::CPGetProvParam(h_prov, PP_VERSION, std::ptr::null_mut(), &mut probe, 0) == FALSE {
                return FALSE;
            }
            let val = if dw_param == PP_IMPTYPE { CRYPT_IMPL_MIXED } else { GPKCSP_VERSION };
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, 4);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, 4);
            if cap < 4 {
                crate::teb::set_last_error(err::ERROR_MORE_DATA);
                return FALSE;
            }
            std::ptr::write_unaligned(pb_data as *mut u32, val);
            TRUE
        }
        _ => rsaenh::CPGetProvParam(h_prov, dw_param, pb_data, pdw_data_len, dw_flags),
    }
}

pub unsafe extern "win64" fn CPSetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetProvParam(h_prov, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPGetKeyParam(h_prov, h_key, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetKeyParam(h_prov, h_key, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    rsaenh::CPGetUserKey(h_prov, dw_key_spec, ph_user_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_ansi;

    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CALG_SHA_256: u32 = 0x0000_800C;
    const HP_HASHVAL: u32 = 0x0002;

    #[test]
    fn exports_present_in_gpkcsp_table() {
        let required = [
            "CPAcquireContext",
            "CPCreateHash",
            "CPDecrypt",
            "CPDeriveKey",
            "CPDestroyHash",
            "CPDestroyKey",
            "CPEncrypt",
            "CPExportKey",
            "CPGenKey",
            "CPGenRandom",
            "CPGetHashParam",
            "CPGetKeyParam",
            "CPGetProvParam",
            "CPGetUserKey",
            "CPHashData",
            "CPHashSessionKey",
            "CPImportKey",
            "CPReleaseContext",
            "CPSetHashParam",
            "CPSetKeyParam",
            "CPSetProvParam",
            "CPSignHash",
            "CPVerifySignature",
            "DllMain",
            "DllRegisterServer",
            "DllUnregisterServer",
        ];
        assert_eq!(required.len(), 26);
        for sym in required {
            assert!(
                crate::lookup("gpkcsp.dll", sym).is_some(),
                "missing gpkcsp.dll!{sym}"
            );
        }
    }

    #[test]
    fn gpkcsp_context_params_rng_and_hash() {
        unsafe {
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut h_prov = 0usize;
            assert_eq!(
                CPAcquireContext(&mut h_prov, std::ptr::null(), CRYPT_VERIFYCONTEXT, std::ptr::null()),
                TRUE
            );

            let mut len = 0u32;
            assert_eq!(CPGetProvParam(h_prov, PP_NAME, std::ptr::null_mut(), &mut len, 0), TRUE);
            let mut buf = vec![0u8; len as usize];
            assert_eq!(CPGetProvParam(h_prov, PP_NAME, buf.as_mut_ptr(), &mut len, 0), TRUE);
            assert_eq!(from_ansi(buf.as_ptr()), PROVIDER_NAME);

            let mut imptype = 0u32;
            let mut ilen = 4u32;
            assert_eq!(
                CPGetProvParam(h_prov, PP_IMPTYPE, &mut imptype as *mut u32 as *mut u8, &mut ilen, 0),
                TRUE
            );
            assert_eq!(imptype, CRYPT_IMPL_MIXED);

            let mut rnd = [0u8; 16];
            assert_eq!(CPGenRandom(h_prov, 16, rnd.as_mut_ptr()), TRUE);

            let mut h_hash = 0usize;
            assert_eq!(CPCreateHash(h_prov, CALG_SHA_256, 0, 0, &mut h_hash), TRUE);
            let msg = b"gpkcsp test";
            assert_eq!(CPHashData(h_prov, h_hash, msg.as_ptr(), msg.len() as u32, 0), TRUE);
            let mut digest = [0u8; 32];
            let mut dlen = 32u32;
            assert_eq!(CPGetHashParam(h_prov, h_hash, HP_HASHVAL, digest.as_mut_ptr(), &mut dlen, 0), TRUE);
            assert_eq!(dlen, 32);
            assert_eq!(CPDestroyHash(h_prov, h_hash), TRUE);
            assert_eq!(CPReleaseContext(h_prov, 0), TRUE);
        }
    }
}
