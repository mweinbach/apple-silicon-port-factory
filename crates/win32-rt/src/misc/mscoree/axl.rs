//! Authenticode / AXL strong-name token helpers and structure cleanup.
//!
//! Contracts follow Microsoft Learn's unmanaged Authenticode reference
//! (`_AxlPublicKeyBlobToPublicKeyToken`, `_AxlRSAKeyValueToPublicKeyToken`,
//! `CertFreeAuthenticodeSignerInfo`, `CertFreeAuthenticodeTimestamperInfo`,
//! `AXL_AUTHENTICODE_SIGNER_INFO`, `AXL_AUTHENTICODE_TIMESTAMPER_INFO`) and
//! the .NET Reference Source (`System.Security.Cryptography.Xml` /
//! `SafeAxlBufferHandle`, which releases returned UTF-16 token buffers via
//! `HeapFree(GetProcessHeap(), 0, ...)`).

use super::tokens::{token, MAX_KEY};
use crate::kernel32::memory::{
    inaccessible, read_guest_io_bytes, GetProcessHeap, HeapAlloc, HeapFree,
};
use crate::misc::bcrypt::RsaPublicKey;
use crate::misc::crypt32::CertFreeCertificateChain;
use crate::strings::le_u32;
use crate::types::{
    E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FILETIME, HRESULT, LPWSTR, S_OK,
};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null_mut};

const CALG_RSA_SIGN: u32 = 0x0000_2400;
const CALG_RSA_KEYX: u32 = 0x0000_a400;
const CALG_SHA1: u32 = 0x0000_8004;
const MAX_B64_BYTES: usize = 8192;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CryptDataBlob {
    pub cb_data: u32,
    pub pb_data: *const u8,
}

const _: () = {
    assert!(size_of::<CryptDataBlob>() == 16);
    assert!(offset_of!(CryptDataBlob, pb_data) == 8);
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AxlAuthenticodeSignerInfo {
    pub cb_size: u32,
    pub dw_error: HRESULT,
    pub alg_hash: u32,
    pub pwsz_hash: LPWSTR,
    pub pwsz_description: LPWSTR,
    pub pwsz_description_url: LPWSTR,
    pub p_chain_context: *mut c_void,
}

const _: () = {
    assert!(size_of::<AxlAuthenticodeSignerInfo>() == 48);
    assert!(offset_of!(AxlAuthenticodeSignerInfo, pwsz_hash) == 16);
    assert!(offset_of!(AxlAuthenticodeSignerInfo, pwsz_description) == 24);
    assert!(offset_of!(AxlAuthenticodeSignerInfo, pwsz_description_url) == 32);
    assert!(offset_of!(AxlAuthenticodeSignerInfo, p_chain_context) == 40);
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AxlAuthenticodeTimestamperInfo {
    pub cb_size: u32,
    pub dw_error: HRESULT,
    pub alg_hash: u32,
    pub ft_timestamp: FILETIME,
    pub p_chain_context: *mut c_void,
}

const _: () = {
    assert!(size_of::<AxlAuthenticodeTimestamperInfo>() == 32);
    assert!(offset_of!(AxlAuthenticodeTimestamperInfo, ft_timestamp) == 12);
    assert!(offset_of!(AxlAuthenticodeTimestamperInfo, p_chain_context) == 24);
};

unsafe fn read_blob(blob: *const CryptDataBlob, max_len: usize) -> Result<Vec<u8>, HRESULT> {
    if blob.is_null() || inaccessible(blob as usize, size_of::<CryptDataBlob>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    let header = blob.read_unaligned();
    let len = header.cb_data as usize;
    if len == 0 || len > max_len || header.pb_data.is_null() {
        return Err(E_INVALIDARG);
    }
    if inaccessible(header.pb_data as usize, len, false).is_some() {
        return Err(E_POINTER);
    }
    let mut out = vec![0u8; len];
    read_guest_io_bytes(header.pb_data, &mut out).map_err(|_| E_POINTER)?;
    Ok(out)
}

unsafe fn alloc_hex_token_wide(token_bytes: &[u8; 8]) -> Result<LPWSTR, HRESULT> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut wide = [0u16; 17];
    for (i, &b) in token_bytes.iter().enumerate() {
        wide[2 * i] = u16::from(HEX[(b >> 4) as usize]);
        wide[2 * i + 1] = u16::from(HEX[(b & 0x0f) as usize]);
    }
    let mem = HeapAlloc(GetProcessHeap(), 0, wide.len() * size_of::<u16>());
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), mem.cast::<u8>(), wide.len() * 2);
    Ok(mem.cast::<u16>())
}

fn capi_public_blob_to_token(capi: &[u8]) -> Result<[u8; 8], HRESULT> {
    if capi.len() < 20 || capi.len() > MAX_KEY - 12 {
        return Err(E_INVALIDARG);
    }
    if capi[0] != 0x06 || capi[1] != 0x02 || capi[2] != 0 || capi[3] != 0 || &capi[8..12] != b"RSA1"
    {
        return Err(E_INVALIDARG);
    }
    let alg = le_u32(capi, 4).ok_or(E_INVALIDARG)?;
    if alg != CALG_RSA_SIGN && alg != CALG_RSA_KEYX {
        return Err(E_INVALIDARG);
    }
    let bits = le_u32(capi, 12).ok_or(E_INVALIDARG)? as usize;
    let exp = le_u32(capi, 16).ok_or(E_INVALIDARG)?;
    if bits == 0 || bits % 8 != 0 || bits / 8 != capi.len() - 20 || exp < 3 || exp % 2 == 0 {
        return Err(E_INVALIDARG);
    }
    let mut sn = Vec::with_capacity(12 + capi.len());
    sn.extend_from_slice(&CALG_RSA_SIGN.to_le_bytes());
    sn.extend_from_slice(&CALG_SHA1.to_le_bytes());
    sn.extend_from_slice(&(capi.len() as u32).to_le_bytes());
    sn.extend_from_slice(capi);
    // Strong-name public key blobs canonicalize aiKeyAlg to CALG_RSA_SIGN.
    sn[16..20].copy_from_slice(&CALG_RSA_SIGN.to_le_bytes());
    token(&sn)
}

fn decode_base64(input: &[u8]) -> Result<Vec<u8>, HRESULT> {
    let mut cleaned = Vec::with_capacity(input.len());
    for &b in input {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        cleaned.push(b);
    }
    if cleaned.is_empty() || cleaned.len() % 4 != 0 {
        return Err(E_INVALIDARG);
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let chunks = cleaned.len() / 4;
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == chunks;
        let a = val(chunk[0]).ok_or(E_INVALIDARG)?;
        let b = val(chunk[1]).ok_or(E_INVALIDARG)?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' || (b & 0x0f) != 0 {
                return Err(E_INVALIDARG);
            }
            out.push((a << 2) | (b >> 4));
        } else if chunk[3] == b'=' {
            if !is_last {
                return Err(E_INVALIDARG);
            }
            let c = val(chunk[2]).ok_or(E_INVALIDARG)?;
            if (c & 0x03) != 0 {
                return Err(E_INVALIDARG);
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        } else {
            let c = val(chunk[2]).ok_or(E_INVALIDARG)?;
            let d = val(chunk[3]).ok_or(E_INVALIDARG)?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn _AxlPublicKeyBlobToPublicKeyToken(
    p_csp_public_key_blob: *const c_void,
    ppwsz_public_key_token: *mut LPWSTR,
) -> HRESULT {
    if ppwsz_public_key_token.is_null()
        || inaccessible(ppwsz_public_key_token as usize, size_of::<LPWSTR>(), true).is_some()
    {
        return E_INVALIDARG;
    }
    ppwsz_public_key_token.write_unaligned(null_mut());
    let capi = match read_blob(p_csp_public_key_blob.cast(), MAX_KEY - 12) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let tok = match capi_public_blob_to_token(&capi) {
        Ok(tok) => tok,
        Err(hr) => return hr,
    };
    match alloc_hex_token_wide(&tok) {
        Ok(ptr) => {
            ppwsz_public_key_token.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn _AxlRSAKeyValueToPublicKeyToken(
    p_modulus_blob: *const c_void,
    p_exponent_blob: *const c_void,
    ppwsz_public_key_token: *mut LPWSTR,
) -> HRESULT {
    if ppwsz_public_key_token.is_null()
        || inaccessible(ppwsz_public_key_token as usize, size_of::<LPWSTR>(), true).is_some()
    {
        return E_INVALIDARG;
    }
    ppwsz_public_key_token.write_unaligned(null_mut());
    let (mod_b64, exp_b64) = match (
        read_blob(p_modulus_blob.cast(), MAX_B64_BYTES),
        read_blob(p_exponent_blob.cast(), MAX_B64_BYTES),
    ) {
        (Ok(m), Ok(e)) => (m, e),
        (Err(hr), _) | (_, Err(hr)) => return hr,
    };
    let (modulus_raw, exponent_raw) = match (decode_base64(&mod_b64), decode_base64(&exp_b64)) {
        (Ok(m), Ok(e)) => (m, e),
        (Err(hr), _) | (_, Err(hr)) => return hr,
    };
    let exp_trim = match exponent_raw.iter().position(|&b| b != 0) {
        Some(pos) => &exponent_raw[pos..],
        None => return E_INVALIDARG,
    };
    if exp_trim.len() > 4 {
        return E_INVALIDARG;
    }
    let mut exp_be = [0u8; 4];
    exp_be[4 - exp_trim.len()..].copy_from_slice(exp_trim);
    let pubexp = u32::from_be_bytes(exp_be);
    if pubexp < 3 || pubexp % 2 == 0 {
        return E_INVALIDARG;
    }
    let modulus = if modulus_raw.len() > 1 && modulus_raw[0] == 0 {
        &modulus_raw[1..]
    } else {
        &modulus_raw[..]
    };
    if modulus.is_empty()
        || modulus.len() > RsaPublicKey::MAX_MODULUS_BYTES
        || modulus[modulus.len() - 1] & 1 == 0
    {
        return E_INVALIDARG;
    }
    let bitlen = (modulus.len() * 8) as u32;
    let mut capi = Vec::with_capacity(20 + modulus.len());
    capi.extend_from_slice(&[0x06, 0x02, 0x00, 0x00]);
    capi.extend_from_slice(&CALG_RSA_SIGN.to_le_bytes());
    capi.extend_from_slice(b"RSA1");
    capi.extend_from_slice(&bitlen.to_le_bytes());
    capi.extend_from_slice(&pubexp.to_le_bytes());
    capi.extend(modulus.iter().rev().copied());
    let tok = match capi_public_blob_to_token(&capi) {
        Ok(tok) => tok,
        Err(hr) => return hr,
    };
    match alloc_hex_token_wide(&tok) {
        Ok(ptr) => {
            ppwsz_public_key_token.write_unaligned(ptr);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CertFreeAuthenticodeSignerInfo(p_signer_info: *mut c_void) -> HRESULT {
    if p_signer_info.is_null() {
        return S_OK;
    }
    if inaccessible(
        p_signer_info as usize,
        size_of::<AxlAuthenticodeSignerInfo>(),
        true,
    )
    .is_some()
    {
        return E_POINTER;
    }
    let info_ptr = p_signer_info.cast::<AxlAuthenticodeSignerInfo>();
    let mut info = info_ptr.read_unaligned();
    if (info.cb_size as usize) < size_of::<AxlAuthenticodeSignerInfo>() {
        return E_INVALIDARG;
    }
    let hash = info.pwsz_hash;
    let desc = info.pwsz_description;
    let url = info.pwsz_description_url;
    let chain = info.p_chain_context;
    info.pwsz_hash = null_mut();
    info.pwsz_description = null_mut();
    info.pwsz_description_url = null_mut();
    info.p_chain_context = null_mut();
    info_ptr.write_unaligned(info);
    let heap = GetProcessHeap();
    for p in [hash, desc, url] {
        if !p.is_null() {
            HeapFree(heap, 0, p.cast());
        }
    }
    if !chain.is_null() {
        CertFreeCertificateChain(chain);
    }
    S_OK
}

pub unsafe extern "win64" fn CertFreeAuthenticodeTimestamperInfo(
    p_timestamper_info: *mut c_void,
) -> HRESULT {
    if p_timestamper_info.is_null() {
        return S_OK;
    }
    if inaccessible(
        p_timestamper_info as usize,
        size_of::<AxlAuthenticodeTimestamperInfo>(),
        true,
    )
    .is_some()
    {
        return E_POINTER;
    }
    let info_ptr = p_timestamper_info.cast::<AxlAuthenticodeTimestamperInfo>();
    let mut info = info_ptr.read_unaligned();
    if (info.cb_size as usize) < size_of::<AxlAuthenticodeTimestamperInfo>() {
        return E_INVALIDARG;
    }
    let chain = info.p_chain_context;
    info.p_chain_context = null_mut();
    info_ptr.write_unaligned(info);
    if !chain.is_null() {
        CertFreeCertificateChain(chain);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::bcrypt::RsaKey;
    use crate::misc::mscoree::{StrongNameFreeBuffer, StrongNameTokenFromPublicKey};
    use crate::strings::from_wide;

    fn encode_base64(input: &[u8]) -> Vec<u8> {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
            out.push(TABLE[(b0 >> 2) as usize]);
            out.push(TABLE[(((b0 & 3) << 4) | (b1 >> 4)) as usize]);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize]);
            } else {
                out.push(b'=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize]);
            } else {
                out.push(b'=');
            }
        }
        out
    }

    #[test]
    fn axl_tokens_match_strongname_token_for_both_blob_and_rsa_xml() {
        let key = RsaKey::generate(1024).unwrap();
        let capi_sign = key.to_capi_public_blob(CALG_RSA_SIGN).unwrap();
        let capi_keyx = key.to_capi_public_blob(CALG_RSA_KEYX).unwrap();
        let mut sn_pub = Vec::with_capacity(12 + capi_sign.len());
        sn_pub.extend_from_slice(&CALG_RSA_SIGN.to_le_bytes());
        sn_pub.extend_from_slice(&CALG_SHA1.to_le_bytes());
        sn_pub.extend_from_slice(&(capi_sign.len() as u32).to_le_bytes());
        sn_pub.extend_from_slice(&capi_sign);

        unsafe {
            let mut sn_tok: *mut u8 = null_mut();
            let mut sn_len = 0u32;
            assert_eq!(
                StrongNameTokenFromPublicKey(
                    sn_pub.as_ptr(),
                    sn_pub.len() as u32,
                    &mut sn_tok,
                    &mut sn_len
                ),
                1
            );
            assert_eq!(sn_len, 8);
            let expected: String = std::slice::from_raw_parts(sn_tok, 8)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            StrongNameFreeBuffer(sn_tok);

            // Both CALG_RSA_SIGN and CALG_RSA_KEYX blobs produce the canonical token.
            for capi in [&capi_sign, &capi_keyx] {
                let blob = CryptDataBlob {
                    cb_data: capi.len() as u32,
                    pb_data: capi.as_ptr(),
                };
                let mut unaligned = [0xeeu8; 10];
                let out_ptr = unaligned.as_mut_ptr().add(1).cast::<LPWSTR>();
                assert_eq!(
                    _AxlPublicKeyBlobToPublicKeyToken(&blob as *const _ as *const c_void, out_ptr),
                    S_OK
                );
                let wide_ptr = out_ptr.read_unaligned();
                assert!(!wide_ptr.is_null());
                assert_eq!(from_wide(wide_ptr), expected);
                assert_eq!(HeapFree(GetProcessHeap(), 0, wide_ptr.cast()), 1);
                assert_eq!([unaligned[0], unaligned[9]], [0xee, 0xee]);
            }

            // XML <Modulus> and <Exponent> Base64 (with whitespace) produce the same token.
            let mut mod_b64 = encode_base64(&key.pub_key.n);
            mod_b64.insert(8, b'\n');
            let exp_b64 = encode_base64(&key.pub_key.e);
            let mod_blob = CryptDataBlob {
                cb_data: mod_b64.len() as u32,
                pb_data: mod_b64.as_ptr(),
            };
            let exp_blob = CryptDataBlob {
                cb_data: exp_b64.len() as u32,
                pb_data: exp_b64.as_ptr(),
            };
            let mut rsa_tok: LPWSTR = null_mut();
            assert_eq!(
                _AxlRSAKeyValueToPublicKeyToken(
                    &mod_blob as *const _ as *const c_void,
                    &exp_blob as *const _ as *const c_void,
                    &mut rsa_tok
                ),
                S_OK
            );
            assert_eq!(from_wide(rsa_tok), expected);
            assert_eq!(HeapFree(GetProcessHeap(), 0, rsa_tok.cast()), 1);

            // Invalid inputs fail cleanly without leaking.
            let bad_blob = CryptDataBlob {
                cb_data: 3,
                pb_data: b"***".as_ptr(),
            };
            let mut out_err: LPWSTR = 0x1234 as LPWSTR;
            assert_eq!(
                _AxlRSAKeyValueToPublicKeyToken(
                    &bad_blob as *const _ as *const c_void,
                    &exp_blob as *const _ as *const c_void,
                    &mut out_err
                ),
                E_INVALIDARG
            );
            assert!(out_err.is_null());
            assert_eq!(
                _AxlPublicKeyBlobToPublicKeyToken(null_mut(), &mut out_err),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn cert_free_authenticode_info_validates_sizes_and_clears_owned_fields() {
        unsafe {
            assert_eq!(CertFreeAuthenticodeSignerInfo(null_mut()), S_OK);
            assert_eq!(CertFreeAuthenticodeTimestamperInfo(null_mut()), S_OK);

            let heap = GetProcessHeap();
            let mut signer = AxlAuthenticodeSignerInfo {
                cb_size: size_of::<AxlAuthenticodeSignerInfo>() as u32,
                dw_error: S_OK,
                alg_hash: CALG_SHA1,
                pwsz_hash: HeapAlloc(heap, 0, 16).cast(),
                pwsz_description: HeapAlloc(heap, 0, 16).cast(),
                pwsz_description_url: HeapAlloc(heap, 0, 16).cast(),
                p_chain_context: null_mut(),
            };
            assert_eq!(
                CertFreeAuthenticodeSignerInfo(&mut signer as *mut _ as *mut c_void),
                S_OK
            );
            assert!(signer.pwsz_hash.is_null());
            assert!(signer.pwsz_description.is_null());
            assert!(signer.pwsz_description_url.is_null());
            assert!(signer.p_chain_context.is_null());

            signer.cb_size = 4;
            assert_eq!(
                CertFreeAuthenticodeSignerInfo(&mut signer as *mut _ as *mut c_void),
                E_INVALIDARG
            );

            let mut ts = AxlAuthenticodeTimestamperInfo {
                cb_size: size_of::<AxlAuthenticodeTimestamperInfo>() as u32,
                dw_error: S_OK,
                alg_hash: CALG_SHA1,
                ft_timestamp: FILETIME::default(),
                p_chain_context: null_mut(),
            };
            assert_eq!(
                CertFreeAuthenticodeTimestamperInfo(&mut ts as *mut _ as *mut c_void),
                S_OK
            );
            ts.cb_size = 8;
            assert_eq!(
                CertFreeAuthenticodeTimestamperInfo(&mut ts as *mut _ as *mut c_void),
                E_INVALIDARG
            );
        }
    }
}
