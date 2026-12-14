//! Additional documented CryptoAPI (`wincrypt.h`) CMS message and PKCS#8
//! key-conversion exports for `crypt32.dll`.
//!
//! Corroborated against public Microsoft Learn `wincrypt.h` documentation and
//! Wine 12.0-rc2 `include/wincrypt.h`:
//! - `CryptSignMessageWithKey`
//! - `CryptDecryptMessage`
//! - `CryptSignAndEncryptMessage`
//! - `CryptDecryptAndVerifyMessageSignature`
//! - `CryptMsgCountersignEncoded`
//! - `CryptExportPKCS8`
//! - `CryptImportPKCS8`

use super::{
    asn1::{
        self, ber_item_children, der_item_children, encode_der_tlv, encode_der_uint_be,
        minimal_der_length, parse_ber_item, parse_cert_der_parts, parse_der_item,
        strict_der_children, DerItem, PKCS_7_ASN_ENCODING,
    },
    crypt_error, guest_readable, guest_writable, headers, oid, pkcs, signature,
    signing::{self, Algorithm},
    store,
};
use crate::{
    advapi32 as capi,
    misc::{
        bcrypt::{Digest, RsaKey},
        ncrypt,
        wintrust::{self, CertInfo, CryptAlgId, CryptDataBlob},
    },
    strings::to_wide_z,
    types::{err, BOOL, FALSE, LPCSTR, TRUE},
};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};

const INVALID: u32 = 0x8007_0057; // E_INVALIDARG
const BAD_DATA: u32 = 0x8009_0005; // NTE_BAD_DATA
const BAD_ALG: u32 = 0x8009_1002; // CRYPT_E_UNKNOWN_ALGO
const BAD_ENCODING: u32 = 0x8009_1005; // CRYPT_E_UNEXPECTED_ENCODING
const INVALID_MSG_TYPE: u32 = 0x8009_200A; // CRYPT_E_INVALID_MSG_TYPE
const NO_DECRYPT_CERT: u32 = 0x8009_200C; // CRYPT_E_NO_DECRYPT_CERT
const ASN1_BADTAG: u32 = 0x8009_310B; // CRYPT_E_ASN1_BADTAG

const LIMIT: usize = 16 << 20;
const MAX_COUNT: usize = 512;
const CNG_KEY_SPEC: u32 = 0xFFFF_FFFF;
const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
const CRYPT_USER_PROTECTED: u32 = 0x0000_0002;
const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
const PRIVATEKEYBLOB: u32 = 0x07;
const CUR_BLOB_VERSION: u8 = 0x02;
const CALG_RSA_KEYX: u32 = 0x0000_A400;
const BCRYPT_RSAPRIVATE_MAGIC: u32 = 0x3241_5352; // "RSA2"
const NCRYPT_PAD_PKCS1_FLAG: u32 = 0x0000_0002;
const CRYPT_MESSAGE_SILENT_KEYSET_FLAG: u32 = 0x0000_0040;
const CRYPT_EXPORT_PKCS8_FLAG: u32 = 0x0000_8000;

const OID_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const OID_ENVELOPED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x03];
const OID_CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];
const OID_RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_AES_128_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02];
const OID_AES_192_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x16];
const OID_AES_256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A];
const OID_3DES_CBC: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x07];

const K_CC_DECRYPT: u32 = 1;
const K_CC_ALGORITHM_AES: u32 = 0;
const K_CC_ALGORITHM_3DES: u32 = 2;
const K_CC_OPTION_PKCS7_PADDING: u32 = 0x0001;

extern "C" {
    fn CCCrypt(
        op: u32,
        alg: u32,
        options: u32,
        key: *const c_void,
        key_length: usize,
        iv: *const c_void,
        data_in: *const c_void,
        data_in_length: usize,
        data_out: *mut c_void,
        data_out_available: usize,
        data_out_moved: *mut usize,
    ) -> i32;
}

fn der_seq(items: &[Vec<u8>]) -> Vec<u8> {
    encode_der_tlv(0x30, &items.concat())
}

fn der_oid(oid_bytes: &[u8]) -> Vec<u8> {
    encode_der_tlv(0x06, oid_bytes)
}

fn der_u32(n: u32) -> Vec<u8> {
    encode_der_uint_be(&n.to_be_bytes())
}

fn der_content_info(oid_bytes: &[u8], inner: &[u8]) -> Vec<u8> {
    der_seq(&[der_oid(oid_bytes), encode_der_tlv(0xA0, inner)])
}

fn rsa_algorithm_der() -> Vec<u8> {
    der_seq(&[der_oid(OID_RSA_ENCRYPTION), vec![0x05, 0x00]])
}

fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
}

fn strip_leading_zero(mut bytes: &[u8]) -> &[u8] {
    while bytes.len() > 1 && bytes[0] == 0 {
        bytes = &bytes[1..];
    }
    bytes
}

fn sign_algorithm(hash: Digest, rsa: bool) -> Result<Algorithm, u32> {
    let oid_str = match (rsa, hash) {
        (true, Digest::Md5) => "1.2.840.113549.1.1.4",
        (true, Digest::Sha1) => "1.2.840.113549.1.1.5",
        (true, Digest::Sha256) => "1.2.840.113549.1.1.11",
        (true, Digest::Sha384) => "1.2.840.113549.1.1.12",
        (true, Digest::Sha512) => "1.2.840.113549.1.1.13",
        (false, Digest::Sha256) => "1.2.840.10045.4.3.2",
        (false, Digest::Sha384) => "1.2.840.10045.4.3.3",
        (false, Digest::Sha512) => "1.2.840.10045.4.3.4",
        _ => return Err(BAD_ALG),
    };
    Algorithm::new(oid_str, if rsa { &[0x05, 0x00] } else { &[] })
}

fn parse_alg_id_item<'a>(elem: DerItem<'a>) -> Option<(&'a [u8], Option<DerItem<'a>>)> {
    if elem.tag != 0x30 {
        return None;
    }
    let kids = der_item_children(elem.val)?;
    let oid_item = kids.first()?;
    if oid_item.tag != 0x06 || !asn1::valid_der_oid(oid_item) {
        return None;
    }
    if kids.len() > 2 {
        return None;
    }
    Some((oid_item.val, kids.get(1).copied()))
}

fn cert_issuer_and_serial(cert_der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (seq_item, _) = parse_der_item(cert_der)?;
    let top = der_item_children(seq_item.val)?;
    let tbs = top.first()?;
    let kids = der_item_children(tbs.val)?;
    let mut idx = 0usize;
    if kids.get(idx)?.tag == 0xA0 {
        idx += 1;
    }
    let serial = *kids.get(idx)?;
    let issuer = *kids.get(idx + 2)?;
    (serial.tag == 0x02 && issuer.tag == 0x30).then_some((issuer.raw, serial.val))
}

fn cert_subject_key_id(cert_der: &[u8]) -> Option<Vec<u8>> {
    const OID_SKI: &[u8] = &[0x55, 0x1D, 0x0E];
    let parts = parse_cert_der_parts(cert_der)?;
    for &(ext_oid, _, val) in &parts.extensions {
        if ext_oid == OID_SKI {
            if let Some((oct, _)) = parse_der_item(val) {
                if oct.tag == 0x04 {
                    return Some(oct.val.to_vec());
                }
            }
        }
    }
    Some(Digest::Sha1.hash(parts.spki_key_bits))
}

// ---------------------------------------------------------------------------
// 1. CryptSignMessageWithKey
// ---------------------------------------------------------------------------

#[repr(C)]
struct KeySignMessageParaBase {
    cb_size: u32,
    dw_msg_and_cert_encoding_type: u32,
    h_crypt_prov: usize,
    dw_key_spec: u32,
    hash_algorithm: CryptAlgId,
    pv_hash_aux_info: *const c_void,
}

#[repr(C)]
struct KeySignMessageParaExt {
    base: KeySignMessageParaBase,
    pub_key_algorithm: CryptAlgId,
}

const _: () = assert!(size_of::<KeySignMessageParaBase>() == 56);
const _: () = assert!(size_of::<KeySignMessageParaExt>() == 80);

unsafe fn sign_message_with_key_inner(
    p_sign_para: *const c_void,
    pb_to_be_signed: *const u8,
    cb_to_be_signed: u32,
) -> Result<Vec<u8>, u32> {
    let base_ptr = p_sign_para.cast::<KeySignMessageParaBase>();
    if !guest_readable(base_ptr, 1) {
        return Err(INVALID);
    }
    let base = base_ptr.read_unaligned();
    if !matches!(base.cb_size, 56 | 80)
        || (base.dw_msg_and_cert_encoding_type & 0xFFFF_0000) != PKCS_7_ASN_ENCODING
        || base.h_crypt_prov == 0
        || !base.pv_hash_aux_info.is_null()
    {
        return Err(INVALID);
    }
    let data = signing::input(pb_to_be_signed, cb_to_be_signed)?;
    let hash = Algorithm::read(addr_of!(base.hash_algorithm).cast())?;
    if hash.asymmetric() {
        return Err(BAD_ALG);
    }
    let pub_key = signing::public(base.h_crypt_prov, base.dw_key_spec)?;
    if base.cb_size == 80 {
        let ext_ptr = p_sign_para.cast::<KeySignMessageParaExt>();
        if !guest_readable(ext_ptr, 1) {
            return Err(INVALID);
        }
        let ext = ext_ptr.read_unaligned();
        if !ext.pub_key_algorithm.psz_obj_id.is_null() {
            let pk_oid_bytes = oid::text_bounded(ext.pub_key_algorithm.psz_obj_id, 256)
                .map_err(|_| BAD_ALG)?;
            let pk_oid = std::str::from_utf8(&pk_oid_bytes).map_err(|_| BAD_ALG)?;
            let _ = signing::input(
                ext.pub_key_algorithm.parameters.pb_data,
                ext.pub_key_algorithm.parameters.cb_data,
            )?;
            let expected_ok = if pub_key.rsa() {
                matches!(
                    pk_oid,
                    "1.2.840.113549.1.1.1"
                        | "1.2.840.113549.1.1.4"
                        | "1.2.840.113549.1.1.5"
                        | "1.2.840.113549.1.1.11"
                        | "1.2.840.113549.1.1.12"
                        | "1.2.840.113549.1.1.13"
                )
            } else {
                matches!(
                    pk_oid,
                    "1.2.840.10045.2.1"
                        | "1.2.840.10045.4.1"
                        | "1.2.840.10045.4.3.2"
                        | "1.2.840.10045.4.3.3"
                        | "1.2.840.10045.4.3.4"
                )
            };
            if !expected_ok {
                return Err(BAD_ALG);
            }
        }
    }
    let sig_alg = sign_algorithm(hash.digest, pub_key.rsa())?;
    let sig = sig_alg.sign(base.h_crypt_prov, base.dw_key_spec, data)?;
    // Per Microsoft Learn, CryptSignMessageWithKey creates a placeholder SignerId.
    let placeholder_sid = der_seq(&[encode_der_tlv(0x30, &[]), der_u32(0)]);
    let sig_alg_field = if sig_alg.rsa() {
        rsa_algorithm_der()
    } else {
        sig_alg.der.clone()
    };
    let signer_info = der_seq(&[
        der_u32(1),
        placeholder_sid,
        hash.der.clone(),
        sig_alg_field,
        encode_der_tlv(0x04, &sig),
    ]);
    let encap_content = der_seq(&[
        der_oid(OID_DATA),
        encode_der_tlv(0xA0, &encode_der_tlv(0x04, data)),
    ]);
    let signed_data = der_seq(&[
        der_u32(1),
        encode_der_tlv(0x31, &hash.der),
        encap_content,
        encode_der_tlv(0x31, &signer_info),
    ]);
    Ok(der_content_info(OID_SIGNED_DATA, &signed_data))
}

pub unsafe extern "win64" fn CryptSignMessageWithKey(
    p_sign_para: *const c_void,
    pb_to_be_signed: *const u8,
    cb_to_be_signed: u32,
    pb_signed_blob: *mut u8,
    pcb_signed_blob: *mut u32,
) -> BOOL {
    if !guest_writable(pcb_signed_blob, 1) {
        return crypt_error(INVALID);
    }
    match sign_message_with_key_inner(p_sign_para, pb_to_be_signed, cb_to_be_signed) {
        Ok(bytes) => store::write_bytes(&bytes, pb_signed_blob, pcb_signed_blob),
        Err(e) => {
            pcb_signed_blob.write_unaligned(0);
            crypt_error(e)
        }
    }
}

// ---------------------------------------------------------------------------
// 2. CryptDecryptMessage
// ---------------------------------------------------------------------------

#[repr(C)]
struct DecryptMessageParaBase {
    cb_size: u32,
    dw_msg_and_cert_encoding_type: u32,
    c_cert_store: u32,
    rgh_cert_store: *const *mut c_void,
}

const _: () = assert!(size_of::<DecryptMessageParaBase>() == 24);

enum RecipientId<'a> {
    IssuerAndSerial {
        issuer_raw: &'a [u8],
        serial_be: &'a [u8],
    },
    SubjectKeyId(&'a [u8]),
}

struct ParsedRecipient<'a> {
    rid: RecipientId<'a>,
    encrypted_key: &'a [u8],
}

fn cipher_from_oid(oid_bytes: &[u8]) -> Result<(u32, usize, usize), u32> {
    match oid_bytes {
        OID_AES_128_CBC => Ok((K_CC_ALGORITHM_AES, 16, 16)),
        OID_AES_192_CBC => Ok((K_CC_ALGORITHM_AES, 24, 16)),
        OID_AES_256_CBC => Ok((K_CC_ALGORITHM_AES, 32, 16)),
        OID_3DES_CBC => Ok((K_CC_ALGORITHM_3DES, 24, 8)),
        _ => Err(BAD_ALG),
    }
}

fn extract_ber_octet_bytes(item: DerItem<'_>, depth: usize) -> Option<Vec<u8>> {
    if depth > 16 {
        return None;
    }
    if item.tag == 0x04 || item.tag == 0x80 {
        return Some(item.val.to_vec());
    }
    if item.tag == 0x24 || item.tag == 0xA0 {
        let kids = ber_item_children(item.val)?;
        let mut out = Vec::new();
        for kid in kids {
            let chunk = extract_ber_octet_bytes(kid, depth + 1)?;
            if out.len().saturating_add(chunk.len()) > LIMIT {
                return None;
            }
            out.extend_from_slice(&chunk);
        }
        return Some(out);
    }
    None
}

unsafe fn decrypt_cbc(alg: u32, key: &[u8], iv: &[u8], ct: &[u8]) -> Result<Vec<u8>, u32> {
    let block = match (alg, key.len(), iv.len()) {
        (K_CC_ALGORITHM_AES, 16 | 24 | 32, 16) => 16,
        (K_CC_ALGORITHM_3DES, 24, 8) => 8,
        _ => return Err(BAD_ALG),
    };
    if ct.is_empty() || ct.len() % block != 0 || ct.len() > LIMIT {
        return Err(BAD_DATA);
    }
    let mut out = vec![0u8; ct.len() + block];
    let mut moved = 0usize;
    let status = CCCrypt(
        K_CC_DECRYPT,
        alg,
        K_CC_OPTION_PKCS7_PADDING,
        key.as_ptr().cast(),
        key.len(),
        iv.as_ptr().cast(),
        ct.as_ptr().cast(),
        ct.len(),
        out.as_mut_ptr().cast(),
        out.len(),
        &mut moved,
    );
    if status != 0 {
        wipe(&mut out);
        return Err(BAD_DATA);
    }
    out.truncate(moved);
    Ok(out)
}

fn recipient_matches_cert(rid: &RecipientId<'_>, cert_der: &[u8]) -> bool {
    match rid {
        RecipientId::SubjectKeyId(ski) => {
            cert_subject_key_id(cert_der).as_deref() == Some(*ski)
        }
        RecipientId::IssuerAndSerial {
            issuer_raw,
            serial_be,
        } => cert_issuer_and_serial(cert_der).is_some_and(|(issuer, serial)| {
            issuer == *issuer_raw && strip_leading_zero(serial) == strip_leading_zero(serial_be)
        }),
    }
}

unsafe fn decrypt_cek_with_cert(cert_ctx: *const c_void, wrapped_be: &[u8]) -> Result<Vec<u8>, u32> {
    if wrapped_be.is_empty() || wrapped_be.len() > 1024 {
        return Err(BAD_DATA);
    }
    if let Ok(provider) = store::keys::for_signing(cert_ctx) {
        if provider.spec == CNG_KEY_SPEC {
            let mut out = vec![0u8; wrapped_be.len()];
            let mut out_len = 0u32;
            let st = ncrypt::NCryptDecrypt(
                provider.handle,
                wrapped_be.as_ptr(),
                wrapped_be.len() as u32,
                null_mut(),
                out.as_mut_ptr(),
                out.len() as u32,
                &mut out_len,
                NCRYPT_PAD_PKCS1_FLAG,
            );
            if st != 0 {
                wipe(&mut out);
                return Err(st as u32);
            }
            out.truncate(out_len as usize);
            return Ok(out);
        }
        let mut h_key = 0usize;
        if capi::CryptGetUserKey(provider.handle, provider.spec, &mut h_key) != FALSE {
            let mut buf = wrapped_be.to_vec();
            buf.reverse();
            let mut len = buf.len() as u32;
            let ok = capi::CryptDecrypt(h_key, 0, TRUE, 0, buf.as_mut_ptr(), &mut len);
            let err_code = crate::teb::last_error();
            capi::CryptDestroyKey(h_key);
            if ok != FALSE {
                buf.truncate(len as usize);
                return Ok(buf);
            }
            wipe(&mut buf);
            return Err(err_code);
        }
    }
    if let Some((_, mut pkcs8)) = store::lookup_cert_private_key_and_chain(cert_ctx) {
        let capi_res = pkcs8_der_to_capi_private_blob(&pkcs8, CALG_RSA_KEYX);
        wipe(&mut pkcs8);
        if let Ok(mut capi_blob) = capi_res {
            let rsa_opt = RsaKey::from_capi_blob(&capi_blob).map(|(k, _, _)| k);
            wipe(&mut capi_blob);
            if let Some(rsa) = rsa_opt {
                return rsa.decrypt_pkcs1(wrapped_be).map_err(|_| BAD_DATA);
            }
        }
    }
    Err(NO_DECRYPT_CERT)
}

unsafe fn decrypt_message_inner(
    p_decrypt_para: *const c_void,
    pb_encrypted_blob: *const u8,
    cb_encrypted_blob: u32,
) -> Result<(Vec<u8>, *mut c_void), u32> {
    let base_ptr = p_decrypt_para.cast::<DecryptMessageParaBase>();
    if !guest_readable(base_ptr, 1) {
        return Err(INVALID);
    }
    let base = base_ptr.read_unaligned();
    if !matches!(base.cb_size, 24 | 32)
        || (base.dw_msg_and_cert_encoding_type & 0xFFFF_0000) != PKCS_7_ASN_ENCODING
        || base.c_cert_store as usize > MAX_COUNT
    {
        return Err(INVALID);
    }
    if base.cb_size == 32 {
        let extra = p_decrypt_para.cast::<u8>().add(24);
        if !guest_readable(extra, 8) {
            return Err(INVALID);
        }
        let flags = extra.cast::<u32>().read_unaligned();
        if (flags & !CRYPT_MESSAGE_SILENT_KEYSET_FLAG) != 0 {
            return Err(INVALID);
        }
    }
    if base.c_cert_store > 0 && !guest_readable(base.rgh_cert_store, base.c_cert_store as usize) {
        return Err(INVALID);
    }
    if pb_encrypted_blob.is_null() || cb_encrypted_blob == 0 {
        return Err(INVALID);
    }
    let blob = signing::input(pb_encrypted_blob, cb_encrypted_blob)?;
    let (ci, trailing) = parse_ber_item(blob).ok_or(ASN1_BADTAG)?;
    if !trailing.is_empty() || ci.tag != 0x30 {
        return Err(ASN1_BADTAG);
    }
    let ci_kids = ber_item_children(ci.val).ok_or(ASN1_BADTAG)?;
    if ci_kids.len() < 2 || ci_kids[0].tag != 0x06 {
        return Err(ASN1_BADTAG);
    }
    if ci_kids[0].val != OID_ENVELOPED_DATA {
        return Err(INVALID_MSG_TYPE);
    }
    if ci_kids[1].tag != 0xA0 {
        return Err(ASN1_BADTAG);
    }
    let (env_seq, env_tail) = parse_ber_item(ci_kids[1].val).ok_or(ASN1_BADTAG)?;
    if !env_tail.is_empty() || env_seq.tag != 0x30 {
        return Err(ASN1_BADTAG);
    }
    let env_kids = ber_item_children(env_seq.val).ok_or(ASN1_BADTAG)?;
    if env_kids.len() < 3 || env_kids[0].tag != 0x02 {
        return Err(ASN1_BADTAG);
    }
    let mut idx = 1usize;
    if env_kids.get(idx).is_some_and(|e| e.tag == 0xA0) {
        idx += 1;
    }
    let ri_set = *env_kids.get(idx).ok_or(ASN1_BADTAG)?;
    let eci_seq = *env_kids.get(idx + 1).ok_or(ASN1_BADTAG)?;
    if ri_set.tag != 0x31 || eci_seq.tag != 0x30 {
        return Err(ASN1_BADTAG);
    }
    let ri_items = ber_item_children(ri_set.val).ok_or(ASN1_BADTAG)?;
    let mut recipients = Vec::new();
    for ri in ri_items {
        if ri.tag != 0x30 {
            continue;
        }
        let Some(fields) = ber_item_children(ri.val) else {
            continue;
        };
        if fields.len() < 4 || fields[0].tag != 0x02 || fields[3].tag != 0x04 {
            continue;
        }
        let Some((ke_oid, ke_params)) = parse_alg_id_item(fields[2]) else {
            continue;
        };
        if ke_oid != OID_RSA_ENCRYPTION
            || ke_params.is_some_and(|p| p.tag != 0x05 || !p.val.is_empty())
        {
            continue;
        }
        let rid = if fields[1].tag == 0x30 {
            let Some(ias) = der_item_children(fields[1].val) else {
                continue;
            };
            if ias.len() != 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
                continue;
            }
            RecipientId::IssuerAndSerial {
                issuer_raw: ias[0].raw,
                serial_be: ias[1].val,
            }
        } else if fields[1].tag == 0x80 && !fields[1].val.is_empty() {
            RecipientId::SubjectKeyId(fields[1].val)
        } else {
            continue;
        };
        recipients.push(ParsedRecipient {
            rid,
            encrypted_key: fields[3].val,
        });
    }
    let eci_kids = ber_item_children(eci_seq.val).ok_or(ASN1_BADTAG)?;
    if eci_kids.len() < 3 || eci_kids[0].tag != 0x06 || eci_kids[1].tag != 0x30 {
        return Err(ASN1_BADTAG);
    }
    let (ce_oid, ce_param) = parse_alg_id_item(eci_kids[1]).ok_or(BAD_ALG)?;
    let (cc_alg, key_len, iv_len) = cipher_from_oid(ce_oid)?;
    let iv_item = ce_param.ok_or(BAD_ALG)?;
    if iv_item.tag != 0x04 || iv_item.val.len() != iv_len {
        return Err(BAD_ALG);
    }
    let ciphertext = extract_ber_octet_bytes(eci_kids[2], 0).ok_or(ASN1_BADTAG)?;

    for store_idx in 0..base.c_cert_store as usize {
        let store_h = base.rgh_cert_store.add(store_idx).read_unaligned();
        if store_h.is_null() {
            continue;
        }
        let mut cur = super::CertEnumCertificatesInStore(store_h, null_mut());
        while !cur.is_null() {
            if let Ok(der) = signature::certificate(cur) {
                for r in &recipients {
                    if !recipient_matches_cert(&r.rid, der) {
                        continue;
                    }
                    if let Ok(mut cek) = decrypt_cek_with_cert(cur, r.encrypted_key) {
                        if cek.len() == key_len {
                            let plain_res = decrypt_cbc(cc_alg, &cek, iv_item.val, &ciphertext);
                            wipe(&mut cek);
                            match plain_res {
                                Ok(plain) => {
                                    let dup = super::CertDuplicateCertificateContext(cur);
                                    super::CertFreeCertificateContext(cur);
                                    if dup.is_null() {
                                        return Err(err::ERROR_OUTOFMEMORY);
                                    }
                                    return Ok((plain, dup));
                                }
                                Err(e) => {
                                    super::CertFreeCertificateContext(cur);
                                    return Err(e);
                                }
                            }
                        }
                        wipe(&mut cek);
                    }
                }
            }
            cur = super::CertEnumCertificatesInStore(store_h, cur);
        }
    }
    Err(NO_DECRYPT_CERT)
}

pub unsafe extern "win64" fn CryptDecryptMessage(
    p_decrypt_para: *const c_void,
    pb_encrypted_blob: *const u8,
    cb_encrypted_blob: u32,
    pb_decrypted: *mut u8,
    pcb_decrypted: *mut u32,
    pp_xchg_cert: *mut *mut c_void,
) -> BOOL {
    if !pp_xchg_cert.is_null() {
        if !guest_writable(pp_xchg_cert, 1) {
            return crypt_error(INVALID);
        }
        pp_xchg_cert.write_unaligned(null_mut());
    }
    if (!pb_decrypted.is_null() && pcb_decrypted.is_null())
        || (!pcb_decrypted.is_null() && !guest_writable(pcb_decrypted, 1))
    {
        return crypt_error(INVALID);
    }
    let (plain, xchg_cert) =
        match decrypt_message_inner(p_decrypt_para, pb_encrypted_blob, cb_encrypted_blob) {
            Ok(pair) => pair,
            Err(e) => {
                if !pcb_decrypted.is_null() {
                    pcb_decrypted.write_unaligned(0);
                }
                return crypt_error(e);
            }
        };
    if !pcb_decrypted.is_null() && store::write_bytes(&plain, pb_decrypted, pcb_decrypted) == FALSE
    {
        let err_code = crate::teb::last_error();
        super::CertFreeCertificateContext(xchg_cert);
        return crypt_error(err_code);
    }
    if !pp_xchg_cert.is_null() {
        pp_xchg_cert.write_unaligned(xchg_cert);
    } else {
        super::CertFreeCertificateContext(xchg_cert);
    }
    TRUE
}

// ---------------------------------------------------------------------------
// 3. CryptSignAndEncryptMessage
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptSignAndEncryptMessage(
    p_sign_para: *const c_void,
    p_encrypt_para: *const c_void,
    c_recipient_cert: u32,
    rgp_recipient_cert: *const *const c_void,
    pb_to_be_signed_and_encrypted: *const u8,
    cb_to_be_signed_and_encrypted: u32,
    pb_signed_and_encrypted_blob: *mut u8,
    pcb_signed_and_encrypted_blob: *mut u32,
) -> BOOL {
    if !guest_writable(pcb_signed_and_encrypted_blob, 1) {
        return crypt_error(INVALID);
    }
    if signing::input(pb_to_be_signed_and_encrypted, cb_to_be_signed_and_encrypted).is_err() {
        pcb_signed_and_encrypted_blob.write_unaligned(0);
        return crypt_error(INVALID);
    }
    let chunks = [pb_to_be_signed_and_encrypted];
    let sizes = [cb_to_be_signed_and_encrypted];
    let mut signed_len = 0u32;
    if pkcs::cms::CryptSignMessage(
        p_sign_para,
        FALSE,
        1,
        chunks.as_ptr(),
        sizes.as_ptr(),
        null_mut(),
        &mut signed_len,
    ) == FALSE
    {
        let err_code = crate::teb::last_error();
        pcb_signed_and_encrypted_blob.write_unaligned(0);
        return crypt_error(err_code);
    }
    // Allocate a small headroom in case an ECDSA signature DER length grows by 1-2 bytes on pass 2.
    let mut signed_buf = vec![0u8; signed_len as usize + 16];
    let mut cap = signed_buf.len() as u32;
    if pkcs::cms::CryptSignMessage(
        p_sign_para,
        FALSE,
        1,
        chunks.as_ptr(),
        sizes.as_ptr(),
        signed_buf.as_mut_ptr(),
        &mut cap,
    ) == FALSE
    {
        let err_code = crate::teb::last_error();
        pcb_signed_and_encrypted_blob.write_unaligned(0);
        return crypt_error(err_code);
    }
    signed_buf.truncate(cap as usize);
    pkcs::cms::CryptEncryptMessage(
        p_encrypt_para,
        c_recipient_cert,
        rgp_recipient_cert,
        signed_buf.as_ptr(),
        signed_buf.len() as u32,
        pb_signed_and_encrypted_blob,
        pcb_signed_and_encrypted_blob,
    )
}

// ---------------------------------------------------------------------------
// 4. CryptDecryptAndVerifyMessageSignature
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptDecryptAndVerifyMessageSignature(
    p_decrypt_para: *const c_void,
    p_verify_para: *const c_void,
    dw_signer_index: u32,
    pb_encrypted_blob: *const u8,
    cb_encrypted_blob: u32,
    pb_decrypted: *mut u8,
    pcb_decrypted: *mut u32,
    pp_xchg_cert: *mut *mut c_void,
    pp_signer_cert: *mut *mut c_void,
) -> BOOL {
    if !pp_xchg_cert.is_null() {
        if !guest_writable(pp_xchg_cert, 1) {
            return crypt_error(INVALID);
        }
        pp_xchg_cert.write_unaligned(null_mut());
    }
    if !pp_signer_cert.is_null() {
        if !guest_writable(pp_signer_cert, 1) {
            return crypt_error(INVALID);
        }
        pp_signer_cert.write_unaligned(null_mut());
    }
    if (!pb_decrypted.is_null() && pcb_decrypted.is_null())
        || (!pcb_decrypted.is_null() && !guest_writable(pcb_decrypted, 1))
    {
        return crypt_error(INVALID);
    }
    let (inner_signed, xchg_cert) =
        match decrypt_message_inner(p_decrypt_para, pb_encrypted_blob, cb_encrypted_blob) {
            Ok(pair) => pair,
            Err(e) => {
                if !pcb_decrypted.is_null() {
                    pcb_decrypted.write_unaligned(0);
                }
                return crypt_error(e);
            }
        };
    let ok = super::CryptVerifyMessageSignature(
        p_verify_para,
        dw_signer_index,
        inner_signed.as_ptr(),
        inner_signed.len() as u32,
        pb_decrypted,
        pcb_decrypted,
        pp_signer_cert,
    );
    if ok == FALSE {
        let err_code = crate::teb::last_error();
        super::CertFreeCertificateContext(xchg_cert);
        return crypt_error(err_code);
    }
    if !pp_xchg_cert.is_null() {
        pp_xchg_cert.write_unaligned(xchg_cert);
    } else {
        super::CertFreeCertificateContext(xchg_cert);
    }
    TRUE
}

// ---------------------------------------------------------------------------
// 5. CryptMsgCountersignEncoded
// ---------------------------------------------------------------------------

#[repr(C)]
struct CryptAttr {
    psz_obj_id: LPCSTR,
    c_value: u32,
    rg_value: *const CryptDataBlob,
}

#[repr(C)]
struct SignerEncodeInfo {
    cb_size: u32,
    p_cert_info: *const CertInfo,
    h_crypt_prov: usize,
    dw_key_spec: u32,
    hash_algorithm: CryptAlgId,
    pv_hash_aux_info: *const c_void,
    c_auth_attr: u32,
    rg_auth_attr: *const CryptAttr,
    c_unauth_attr: u32,
    rg_unauth_attr: *const CryptAttr,
}

const _: () = assert!(size_of::<SignerEncodeInfo>() == 96);

fn extract_signer_info_signature(bytes: &[u8]) -> Result<&[u8], u32> {
    let (outer, trailing) = parse_der_item(bytes).ok_or(BAD_ENCODING)?;
    if !trailing.is_empty() || outer.tag != 0x30 || !minimal_der_length(&outer) {
        return Err(BAD_ENCODING);
    }
    let fields = strict_der_children(outer.val, 7).ok_or(BAD_ENCODING)?;
    if fields.len() < 5 || fields[0].tag != 0x02 || !matches!(fields[1].tag, 0x30 | 0x80) {
        return Err(BAD_ENCODING);
    }
    if parse_alg_id_item(fields[2]).is_none() {
        return Err(BAD_ALG);
    }
    let has_auth = fields.get(3).is_some_and(|v| v.tag == 0xA0);
    let pos = 3 + usize::from(has_auth);
    if fields.get(pos).and_then(|v| parse_alg_id_item(*v)).is_none() {
        return Err(BAD_ALG);
    }
    let sig = fields
        .get(pos + 1)
        .filter(|v| v.tag == 0x04 && !v.val.is_empty())
        .ok_or(BAD_ENCODING)?;
    if fields.len() > pos + 3 || fields.get(pos + 2).is_some_and(|v| v.tag != 0xA1) {
        return Err(BAD_ENCODING);
    }
    Ok(sig.val)
}

unsafe fn encode_attr_list(
    count: u32,
    attrs: *const CryptAttr,
    forbid_signed_reserved: bool,
) -> Result<Vec<Vec<u8>>, u32> {
    if count as usize > 128 || (count > 0 && !guest_readable(attrs, count as usize)) {
        return Err(INVALID);
    }
    let mut result = Vec::new();
    let mut remaining = LIMIT;
    for i in 0..count as usize {
        let item = attrs.add(i).read_unaligned();
        let oid_bytes = oid::text_bounded(item.psz_obj_id, 256)?;
        let raw_oid = std::str::from_utf8(&oid_bytes)
            .ok()
            .and_then(wintrust::encode_oid_str)
            .ok_or(INVALID)?;
        if (forbid_signed_reserved
            && (raw_oid == OID_CONTENT_TYPE || raw_oid == OID_MESSAGE_DIGEST))
            || item.c_value == 0
            || item.c_value > 128
            || !guest_readable(item.rg_value, item.c_value as usize)
        {
            return Err(INVALID);
        }
        let mut values = Vec::new();
        for j in 0..item.c_value as usize {
            let blob = item.rg_value.add(j).read_unaligned();
            let bytes = signing::input(blob.pb_data, blob.cb_data)?;
            remaining = remaining.checked_sub(bytes.len()).ok_or(INVALID)?;
            if !matches!(parse_der_item(bytes), Some((ref v, [])) if minimal_der_length(v)) {
                return Err(BAD_ENCODING);
            }
            values.push(bytes.to_vec());
        }
        values.sort();
        result.push(der_seq(&[
            der_oid(&raw_oid),
            encode_der_tlv(0x31, &values.concat()),
        ]));
    }
    Ok(result)
}

pub(super) unsafe fn countersign_encoded_inner(
    dw_encoding_type: u32,
    pb_signer_info: *const u8,
    cb_signer_info: u32,
    c_countersigners: u32,
    rg_countersigners: *const c_void,
) -> Result<Vec<u8>, u32> {
    if (dw_encoding_type & 0xFFFF_0000) != PKCS_7_ASN_ENCODING
        || c_countersigners != 1
        || pb_signer_info.is_null()
        || cb_signer_info == 0
    {
        return Err(INVALID);
    }
    let original_bytes = signing::input(pb_signer_info, cb_signer_info)?;
    let target_signature = extract_signer_info_signature(original_bytes)?;
    let cs_ptr = rg_countersigners.cast::<SignerEncodeInfo>();
    if !guest_readable(cs_ptr, 1) {
        return Err(INVALID);
    }
    let cs = cs_ptr.read_unaligned();
    if !matches!(cs.cb_size, 96 | 168)
        || !cs.pv_hash_aux_info.is_null()
        || !guest_readable(cs.p_cert_info, 1)
    {
        return Err(INVALID);
    }
    if cs.cb_size == 168 {
        let ext = rg_countersigners.cast::<u8>().add(96);
        if !guest_readable(ext, 72) {
            return Err(INVALID);
        }
        let id_choice = ext.cast::<u32>().read_unaligned();
        let hash_enc_oid = ext.add(40).cast::<usize>().read_unaligned();
        let hash_enc_aux = ext.add(64).cast::<usize>().read_unaligned();
        if id_choice != 0 || hash_enc_oid != 0 || hash_enc_aux != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    let cert_info = cs.p_cert_info.read_unaligned();
    let issuer = signing::input(cert_info.issuer.pb_data, cert_info.issuer.cb_data)?;
    let mut serial = signing::input(
        cert_info.serial_number.pb_data,
        cert_info.serial_number.cb_data,
    )?
    .to_vec();
    if issuer.is_empty() || issuer.len() > 65536 || serial.is_empty() || serial.len() > 1024 {
        return Err(INVALID);
    }
    serial.reverse();
    let sid = der_seq(&[issuer.to_vec(), encode_der_uint_be(&serial)]);
    let hash = Algorithm::read(addr_of!(cs.hash_algorithm).cast())?;
    if hash.asymmetric() {
        return Err(BAD_ALG);
    }
    let pub_key = signing::public(cs.h_crypt_prov, cs.dw_key_spec)?;
    let sig_alg = sign_algorithm(hash.digest, pub_key.rsa())?;
    let mut auth = encode_attr_list(cs.c_auth_attr, cs.rg_auth_attr, true)?;
    let mut unauth = encode_attr_list(cs.c_unauth_attr, cs.rg_unauth_attr, false)?;

    let mut fields = vec![der_u32(1), sid, hash.der.clone()];
    let sig = if !auth.is_empty() {
        // Per RFC 2985 §5.3.6 & CryptMsgVerifyCountersignatureEncoded: countersignature
        // authenticated attributes carry messageDigest over the target encryptedDigest
        // and MUST NOT include contentType.
        auth.push(der_seq(&[
            der_oid(OID_MESSAGE_DIGEST),
            encode_der_tlv(0x31, &encode_der_tlv(0x04, &hash.digest.hash(target_signature))),
        ]));
        auth.sort();
        let mut attrs_der = encode_der_tlv(0x31, &auth.concat());
        let signed = sig_alg.sign(cs.h_crypt_prov, cs.dw_key_spec, &attrs_der)?;
        attrs_der[0] = 0xA0;
        fields.push(attrs_der);
        signed
    } else {
        sig_alg.sign(cs.h_crypt_prov, cs.dw_key_spec, target_signature)?
    };
    fields.push(if sig_alg.rsa() {
        rsa_algorithm_der()
    } else {
        sig_alg.der
    });
    fields.push(encode_der_tlv(0x04, &sig));
    if !unauth.is_empty() {
        unauth.sort();
        fields.push(encode_der_tlv(0xA1, &unauth.concat()));
    }
    Ok(der_seq(&fields))
}

pub unsafe extern "win64" fn CryptMsgCountersignEncoded(
    dw_encoding_type: u32,
    pb_signer_info: *const u8,
    cb_signer_info: u32,
    c_countersigners: u32,
    rg_countersigners: *const c_void,
    pb_countersignature: *mut u8,
    pcb_countersignature: *mut u32,
) -> BOOL {
    if !guest_writable(pcb_countersignature, 1) {
        return crypt_error(INVALID);
    }
    match countersign_encoded_inner(
        dw_encoding_type,
        pb_signer_info,
        cb_signer_info,
        c_countersigners,
        rg_countersigners,
    ) {
        Ok(bytes) => store::write_bytes(&bytes, pb_countersignature, pcb_countersignature),
        Err(e) => {
            pcb_countersignature.write_unaligned(0);
            crypt_error(e)
        }
    }
}

// ---------------------------------------------------------------------------
// 6 & 7. CryptExportPKCS8 / CryptImportPKCS8
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct CryptPkcs8ImportParams {
    private_key: CryptDataBlob,
    pub resolve_h_crypt_prov_func: usize,
    pub void_resolve_func: *mut c_void,
    pub decrypt_private_key_func: usize,
    pub void_decrypt_func: *mut c_void,
}

#[repr(C)]
struct CryptPrivateKeyInfo {
    version: u32,
    algorithm: CryptAlgId,
    private_key: CryptDataBlob,
    p_attributes: *mut c_void,
}

const _: () = assert!(size_of::<CryptPkcs8ImportParams>() == 48);
const _: () = assert!(size_of::<CryptPrivateKeyInfo>() == 56);

fn rev_copy(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.reverse();
    out
}

fn capi_private_blob_to_pkcs8_der(blob: &[u8]) -> Result<Vec<u8>, u32> {
    if blob.len() < 20 {
        return Err(BAD_DATA);
    }
    let b_type = blob[0];
    let b_ver = blob[1];
    let magic = u32::from_le_bytes(blob[8..12].try_into().unwrap());
    let bitlen = u32::from_le_bytes(blob[12..16].try_into().unwrap()) as usize;
    let pubexp = u32::from_le_bytes(blob[16..20].try_into().unwrap());
    if b_type != PRIVATEKEYBLOB as u8
        || b_ver != CUR_BLOB_VERSION
        || magic != BCRYPT_RSAPRIVATE_MAGIC
        || bitlen < 64
        || bitlen % 16 != 0
        || pubexp == 0
    {
        return Err(BAD_DATA);
    }
    let k = bitlen / 8;
    let half = k / 2;
    let expected = 20 + 2 * k + 5 * half;
    if blob.len() < expected {
        return Err(BAD_DATA);
    }
    let mut off = 20usize;
    let mut n = rev_copy(&blob[off..off + k]);
    off += k;
    let mut p = rev_copy(&blob[off..off + half]);
    off += half;
    let mut q = rev_copy(&blob[off..off + half]);
    off += half;
    let mut dp = rev_copy(&blob[off..off + half]);
    off += half;
    let mut dq = rev_copy(&blob[off..off + half]);
    off += half;
    let mut qinv = rev_copy(&blob[off..off + half]);
    off += half;
    let mut d = rev_copy(&blob[off..off + k]);

    let mut rsa_priv = der_seq(&[
        der_u32(0),
        encode_der_uint_be(&n),
        encode_der_uint_be(&pubexp.to_be_bytes()),
        encode_der_uint_be(&d),
        encode_der_uint_be(&p),
        encode_der_uint_be(&q),
        encode_der_uint_be(&dp),
        encode_der_uint_be(&dq),
        encode_der_uint_be(&qinv),
    ]);
    wipe(&mut n);
    wipe(&mut p);
    wipe(&mut q);
    wipe(&mut dp);
    wipe(&mut dq);
    wipe(&mut qinv);
    wipe(&mut d);

    let pkcs8 = der_seq(&[
        der_u32(0),
        rsa_algorithm_der(),
        encode_der_tlv(0x04, &rsa_priv),
    ]);
    wipe(&mut rsa_priv);
    Ok(pkcs8)
}

fn positive_der_uint<'a>(item: DerItem<'a>) -> Result<&'a [u8], u32> {
    if item.tag != 0x02 || item.val.is_empty() || (item.val[0] & 0x80) != 0 {
        return Err(BAD_ENCODING);
    }
    Ok(strip_leading_zero(item.val))
}

fn pad_be_to_le(be: &[u8], width: usize) -> Result<Vec<u8>, u32> {
    if be.len() > width {
        return Err(BAD_DATA);
    }
    let mut padded = vec![0u8; width];
    padded[width - be.len()..].copy_from_slice(be);
    padded.reverse();
    Ok(padded)
}

fn parse_pkcs8_private_key_info<'a>(
    der: &'a [u8],
) -> Result<(&'a [u8], &'a [u8], &'a [u8]), u32> {
    let (outer, trailing) = parse_der_item(der).ok_or(ASN1_BADTAG)?;
    if !trailing.is_empty() || outer.tag != 0x30 || !minimal_der_length(&outer) {
        return Err(BAD_ENCODING);
    }
    let kids = strict_der_children(outer.val, 4).ok_or(BAD_ENCODING)?;
    if kids.len() < 3 || kids[0].tag != 0x02 || kids[1].tag != 0x30 || kids[2].tag != 0x04 {
        return Err(BAD_ENCODING);
    }
    if kids.len() == 4 && kids[3].tag != 0xA0 {
        return Err(BAD_ENCODING);
    }
    let ver = positive_der_uint(kids[0])?;
    if ver != [0] {
        return Err(BAD_ENCODING);
    }
    let (alg_oid, alg_params) = parse_alg_id_item(kids[1]).ok_or(BAD_ALG)?;
    let params_raw = alg_params.map(|p| p.raw).unwrap_or(&[]);
    Ok((alg_oid, params_raw, kids[2].val))
}

fn pkcs8_der_to_capi_private_blob(pkcs8_der: &[u8], ai_key_alg: u32) -> Result<Vec<u8>, u32> {
    let (alg_oid, params_raw, rsa_priv_der) = parse_pkcs8_private_key_info(pkcs8_der)?;
    if alg_oid != OID_RSA_ENCRYPTION || !matches!(params_raw, [] | [0x05, 0x00]) {
        return Err(BAD_ALG);
    }
    let (rsa_seq, trailing) = parse_der_item(rsa_priv_der).ok_or(BAD_ENCODING)?;
    if !trailing.is_empty() || rsa_seq.tag != 0x30 || !minimal_der_length(&rsa_seq) {
        return Err(BAD_ENCODING);
    }
    let fields = strict_der_children(rsa_seq.val, 10).ok_or(BAD_ENCODING)?;
    if fields.len() < 9 {
        return Err(BAD_ENCODING);
    }
    let ver = positive_der_uint(fields[0])?;
    if ver != [0] {
        return Err(BAD_ENCODING);
    }
    let n = positive_der_uint(fields[1])?;
    let e = positive_der_uint(fields[2])?;
    let d = positive_der_uint(fields[3])?;
    let p = positive_der_uint(fields[4])?;
    let q = positive_der_uint(fields[5])?;
    let dp = positive_der_uint(fields[6])?;
    let dq = positive_der_uint(fields[7])?;
    let qinv = positive_der_uint(fields[8])?;

    let k = n.len();
    if k < 8 || k > 1024 || k % 2 != 0 || e.is_empty() || e.len() > 4 {
        return Err(BAD_DATA);
    }
    let mut e_arr = [0u8; 4];
    e_arr[4 - e.len()..].copy_from_slice(e);
    let pubexp = u32::from_be_bytes(e_arr);
    if pubexp == 0 {
        return Err(BAD_DATA);
    }
    let half = k / 2;
    let bitlen = (k * 8) as u32;
    let mut blob = Vec::with_capacity(20 + 2 * k + 5 * half);
    blob.push(PRIVATEKEYBLOB as u8);
    blob.push(CUR_BLOB_VERSION);
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(&ai_key_alg.to_le_bytes());
    blob.extend_from_slice(&BCRYPT_RSAPRIVATE_MAGIC.to_le_bytes());
    blob.extend_from_slice(&bitlen.to_le_bytes());
    blob.extend_from_slice(&pubexp.to_le_bytes());
    blob.extend_from_slice(&pad_be_to_le(n, k)?);
    blob.extend_from_slice(&pad_be_to_le(p, half)?);
    blob.extend_from_slice(&pad_be_to_le(q, half)?);
    blob.extend_from_slice(&pad_be_to_le(dp, half)?);
    blob.extend_from_slice(&pad_be_to_le(dq, half)?);
    blob.extend_from_slice(&pad_be_to_le(qinv, half)?);
    blob.extend_from_slice(&pad_be_to_le(d, k)?);
    if RsaKey::from_capi_blob(&blob).is_none() {
        wipe(&mut blob);
        return Err(BAD_DATA);
    }
    Ok(blob)
}

pub unsafe extern "win64" fn CryptExportPKCS8(
    h_crypt_prov: usize,
    dw_key_spec: u32,
    psz_private_key_obj_id: LPCSTR,
    dw_flags: u32,
    pv_aux_info: *mut c_void,
    pb_private_key_blob: *mut u8,
    pcb_private_key_blob: *mut u32,
) -> BOOL {
    if !guest_writable(pcb_private_key_blob, 1) {
        return crypt_error(INVALID);
    }
    if h_crypt_prov == 0
        || !matches!(dw_key_spec, 1 | 2)
        || !pv_aux_info.is_null()
        || (dw_flags & !CRYPT_EXPORT_PKCS8_FLAG) != 0
    {
        pcb_private_key_blob.write_unaligned(0);
        return crypt_error(INVALID);
    }
    let oid_text = match oid::text_bounded(psz_private_key_obj_id, 256) {
        Ok(text) => text,
        Err(e) => {
            pcb_private_key_blob.write_unaligned(0);
            return crypt_error(e);
        }
    };
    let encoded_oid = std::str::from_utf8(&oid_text)
        .ok()
        .and_then(wintrust::encode_oid_str);
    if encoded_oid.as_deref() != Some(OID_RSA_ENCRYPTION) {
        pcb_private_key_blob.write_unaligned(0);
        return crypt_error(BAD_ALG);
    }
    let mut h_key = 0usize;
    if capi::CryptGetUserKey(h_crypt_prov, dw_key_spec, &mut h_key) == FALSE {
        let err_code = crate::teb::last_error();
        pcb_private_key_blob.write_unaligned(0);
        return crypt_error(err_code);
    }
    let mut capi_len = 0u32;
    if capi::CryptExportKey(h_key, 0, PRIVATEKEYBLOB, 0, null_mut(), &mut capi_len) == FALSE {
        let err_code = crate::teb::last_error();
        capi::CryptDestroyKey(h_key);
        pcb_private_key_blob.write_unaligned(0);
        return crypt_error(err_code);
    }
    let mut capi_blob = vec![0u8; capi_len as usize];
    if capi::CryptExportKey(
        h_key,
        0,
        PRIVATEKEYBLOB,
        0,
        capi_blob.as_mut_ptr(),
        &mut capi_len,
    ) == FALSE
    {
        let err_code = crate::teb::last_error();
        wipe(&mut capi_blob);
        capi::CryptDestroyKey(h_key);
        pcb_private_key_blob.write_unaligned(0);
        return crypt_error(err_code);
    }
    capi::CryptDestroyKey(h_key);
    capi_blob.truncate(capi_len as usize);
    let pkcs8_res = capi_private_blob_to_pkcs8_der(&capi_blob);
    wipe(&mut capi_blob);
    let mut pkcs8 = match pkcs8_res {
        Ok(bytes) => bytes,
        Err(e) => {
            pcb_private_key_blob.write_unaligned(0);
            return crypt_error(e);
        }
    };
    let ok = store::write_bytes(&pkcs8, pb_private_key_blob, pcb_private_key_blob);
    wipe(&mut pkcs8);
    ok
}

// On Win64, CRYPT_PKCS8_IMPORT_PARAMS (48 bytes > 8 bytes) is passed indirectly by pointer in RCX.
pub unsafe extern "win64" fn CryptImportPKCS8(
    params_ptr: *const CryptPkcs8ImportParams,
    dw_flags: u32,
    ph_crypt_prov: *mut usize,
    pv_aux_info: *mut c_void,
) -> BOOL {
    if !ph_crypt_prov.is_null() {
        if !guest_writable(ph_crypt_prov, 1) {
            return crypt_error(INVALID);
        }
        ph_crypt_prov.write_unaligned(0);
    }
    if !guest_readable(params_ptr, 1)
        || !pv_aux_info.is_null()
        || (dw_flags & !(CRYPT_EXPORTABLE | CRYPT_USER_PROTECTED)) != 0
    {
        return crypt_error(INVALID);
    }
    let params = params_ptr.read_unaligned();
    if params.private_key.pb_data.is_null() || params.private_key.cb_data == 0 {
        return crypt_error(INVALID);
    }
    if (params.resolve_h_crypt_prov_func != 0
        && !headers::valid_callback(params.resolve_h_crypt_prov_func))
        || (params.decrypt_private_key_func != 0
            && !headers::valid_callback(params.decrypt_private_key_func))
    {
        return crypt_error(INVALID);
    }
    let raw_input = match signing::input(params.private_key.pb_data, params.private_key.cb_data) {
        Ok(bytes) => bytes,
        Err(e) => return crypt_error(e),
    };
    let (outer, trailing) = match parse_der_item(raw_input) {
        Some(v) => v,
        None => return crypt_error(ASN1_BADTAG),
    };
    if !trailing.is_empty() || outer.tag != 0x30 || !minimal_der_length(&outer) {
        return crypt_error(BAD_ENCODING);
    }
    let top_kids = match strict_der_children(outer.val, 4) {
        Some(k) => k,
        None => return crypt_error(BAD_ENCODING),
    };
    // Distinguish plaintext PrivateKeyInfo (first child INTEGER) vs
    // EncryptedPrivateKeyInfo (first child AlgorithmIdentifier SEQUENCE, second OCTET STRING).
    let mut decrypted_storage: Option<Vec<u8>> = None;
    let pkcs8_slice: &[u8] = if top_kids.len() == 2
        && top_kids[0].tag == 0x30
        && top_kids[1].tag == 0x04
    {
        if params.decrypt_private_key_func == 0 {
            return crypt_error(INVALID);
        }
        let Some((enc_oid, enc_param)) = parse_alg_id_item(top_kids[0]) else {
            return crypt_error(BAD_ALG);
        };
        let mut oid_str = wintrust::decode_oid_str(enc_oid).into_bytes();
        oid_str.push(0);
        let param_bytes = enc_param.map(|p| p.raw).unwrap_or(&[]);
        let alg_struct = CryptAlgId {
            psz_obj_id: oid_str.as_ptr(),
            parameters: signing::blob(param_bytes),
        };
        let enc_blob = signing::blob(top_kids[1].val);
        let mut clear_len = 0u32;
        let q = crate::call_guest8(
            params.decrypt_private_key_func,
            addr_of!(alg_struct) as u64,
            addr_of!(enc_blob) as u64,
            0,
            addr_of_mut!(clear_len) as u64,
            params.void_decrypt_func as u64,
            0,
            0,
            0,
        );
        if (q as u32) == 0 || clear_len == 0 || (clear_len as usize) > LIMIT {
            return FALSE;
        }
        let mut clear_buf = vec![0u8; clear_len as usize];
        let mut actual_len = clear_len;
        let ok = crate::call_guest8(
            params.decrypt_private_key_func,
            addr_of!(alg_struct) as u64,
            addr_of!(enc_blob) as u64,
            clear_buf.as_mut_ptr() as u64,
            addr_of_mut!(actual_len) as u64,
            params.void_decrypt_func as u64,
            0,
            0,
            0,
        );
        if (ok as u32) == 0 || actual_len == 0 || (actual_len as usize) > clear_buf.len() {
            wipe(&mut clear_buf);
            return FALSE;
        }
        clear_buf.truncate(actual_len as usize);
        decrypted_storage = Some(clear_buf);
        decrypted_storage.as_deref().unwrap()
    } else {
        raw_input
    };

    let (alg_oid, alg_params_raw, priv_key_bytes) = match parse_pkcs8_private_key_info(pkcs8_slice)
    {
        Ok(parts) => parts,
        Err(e) => {
            if let Some(ref mut s) = decrypted_storage {
                wipe(s);
            }
            return crypt_error(e);
        }
    };
    let mut capi_blob = match pkcs8_der_to_capi_private_blob(pkcs8_slice, CALG_RSA_KEYX) {
        Ok(blob) => blob,
        Err(e) => {
            if let Some(ref mut s) = decrypted_storage {
                wipe(s);
            }
            return crypt_error(e);
        }
    };

    let mut h_prov = 0usize;
    let mut owned_prov = false;
    if params.resolve_h_crypt_prov_func != 0 {
        let mut oid_str = wintrust::decode_oid_str(alg_oid).into_bytes();
        oid_str.push(0);
        let pki = CryptPrivateKeyInfo {
            version: 0,
            algorithm: CryptAlgId {
                psz_obj_id: oid_str.as_ptr(),
                parameters: signing::blob(alg_params_raw),
            },
            private_key: signing::blob(priv_key_bytes),
            p_attributes: null_mut(),
        };
        let resolved = crate::call_guest8(
            params.resolve_h_crypt_prov_func,
            addr_of!(pki) as u64,
            addr_of_mut!(h_prov) as u64,
            params.void_resolve_func as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if (resolved as u32) == 0 || h_prov == 0 {
            wipe(&mut capi_blob);
            if let Some(ref mut s) = decrypted_storage {
                wipe(s);
            }
            if (resolved as u32) != 0 {
                return crypt_error(INVALID);
            }
            return FALSE;
        }
    } else {
        let prov_name = to_wide_z("Microsoft Enhanced RSA and AES Cryptographic Provider");
        if capi::CryptAcquireContextW(
            &mut h_prov,
            null(),
            prov_name.as_ptr(),
            24,
            CRYPT_VERIFYCONTEXT,
        ) == FALSE
        {
            let err_code = crate::teb::last_error();
            wipe(&mut capi_blob);
            if let Some(ref mut s) = decrypted_storage {
                wipe(s);
            }
            return crypt_error(err_code);
        }
        owned_prov = true;
    }

    let mut h_key = 0usize;
    let import_ok = capi::CryptImportKey(
        h_prov,
        capi_blob.as_ptr(),
        capi_blob.len() as u32,
        0,
        dw_flags & CRYPT_EXPORTABLE,
        &mut h_key,
    );
    let import_err = crate::teb::last_error();
    wipe(&mut capi_blob);
    if let Some(ref mut s) = decrypted_storage {
        wipe(s);
    }
    if import_ok == FALSE {
        if owned_prov {
            capi::CryptReleaseContext(h_prov, 0);
        }
        return crypt_error(import_err);
    }
    capi::CryptDestroyKey(h_key);
    if !ph_crypt_prov.is_null() {
        ph_crypt_prov.write_unaligned(h_prov);
    } else if owned_prov {
        capi::CryptReleaseContext(h_prov, 0);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wintrust::CertContext;

    const ENC: u32 = asn1::X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    const SHA256_OID: &[u8] = b"2.16.840.1.101.3.4.2.1\0";
    const AES256_OID: &[u8] = b"2.16.840.1.101.3.4.1.42\0";
    const RSA_OID: &[u8] = b"1.2.840.113549.1.1.1\0";
    const EC_OID: &[u8] = b"1.2.840.10045.2.1\0";
    const CERT_STORE_PROV_MEMORY: *const u8 = 2usize as *const u8;
    const CERT_STORE_ADD_ALWAYS: u32 = 4;

    #[repr(C)]
    struct TestKeyVerifyPara {
        cb_size: u32,
        encoding: u32,
        provider: usize,
    }

    #[repr(C)]
    struct TestSignPara {
        size: u32,
        encoding: u32,
        cert: *const c_void,
        hash: CryptAlgId,
        aux: *const c_void,
        cert_count: u32,
        certs: *const *const c_void,
        crl_count: u32,
        crls: *const *const c_void,
        auth_count: u32,
        auth: *const CryptAttr,
        unauth_count: u32,
        unauth: *const CryptAttr,
        flags: u32,
        inner: u32,
    }

    #[repr(C)]
    struct TestEncryptPara {
        size: u32,
        encoding: u32,
        provider: usize,
        cipher: CryptAlgId,
        aux: *const c_void,
        flags: u32,
        inner: u32,
    }

    #[repr(C)]
    struct TestVerifyPara {
        cb_size: u32,
        encoding: u32,
        provider: usize,
        get_signer: usize,
        get_arg: *mut c_void,
    }

    unsafe fn make_self_signed_cert() -> *mut c_void {
        let subj = [0x30u8, 0x00];
        let name = CryptDataBlob {
            cb_data: subj.len() as u32,
            pb_data: subj.as_ptr(),
        };
        let cert = super::super::CertCreateSelfSignCertificate(
            0,
            addr_of!(name).cast(),
            0,
            null(),
            null(),
            null(),
            null(),
            null(),
        );
        assert!(!cert.is_null());
        cert
    }

    unsafe fn acquire_ephemeral_rsa_prov(key_spec: u32, exportable: bool) -> usize {
        let mut h_prov = 0usize;
        let prov = to_wide_z("Microsoft Enhanced RSA and AES Cryptographic Provider");
        assert_eq!(
            capi::CryptAcquireContextW(&mut h_prov, null(), prov.as_ptr(), 24, CRYPT_VERIFYCONTEXT),
            TRUE
        );
        let mut h_key = 0usize;
        let flags = (1024u32 << 16) | if exportable { CRYPT_EXPORTABLE } else { 0 };
        assert_eq!(capi::CryptGenKey(h_prov, key_spec, flags, &mut h_key), TRUE);
        assert_eq!(capi::CryptDestroyKey(h_key), TRUE);
        h_prov
    }

    #[test]
    fn sign_message_with_key_roundtrips_rsa_and_rejects_bad_inputs() {
        unsafe {
            let h_prov = acquire_ephemeral_rsa_prov(1, false);
            let mut spki_len = 0u32;
            assert_eq!(
                super::super::CryptExportPublicKeyInfo(h_prov, 1, asn1::X509_ASN_ENCODING, null_mut(), &mut spki_len),
                TRUE
            );
            let mut spki_buf = vec![0u8; spki_len as usize];
            assert_eq!(
                super::super::CryptExportPublicKeyInfo(
                    h_prov,
                    1,
                    asn1::X509_ASN_ENCODING,
                    spki_buf.as_mut_ptr().cast(),
                    &mut spki_len
                ),
                TRUE
            );

            // Base 56-byte struct + extended 80-byte struct with PubKeyAlgorithm.
            let para_ext = KeySignMessageParaExt {
                base: KeySignMessageParaBase {
                    cb_size: 80,
                    dw_msg_and_cert_encoding_type: ENC,
                    h_crypt_prov: h_prov,
                    dw_key_spec: 1,
                    hash_algorithm: CryptAlgId {
                        psz_obj_id: SHA256_OID.as_ptr(),
                        parameters: signing::blob(&[]),
                    },
                    pv_hash_aux_info: null(),
                },
                pub_key_algorithm: CryptAlgId {
                    psz_obj_id: RSA_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
            };
            let msg = b"crypt32-key-signed-payload";
            let mut sig_len = 0u32;
            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(para_ext).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    null_mut(),
                    &mut sig_len
                ),
                TRUE
            );
            assert!(sig_len > 64);

            // Too-small buffer -> ERROR_MORE_DATA.
            let mut small_len = sig_len - 1;
            let mut sig_buf = vec![0u8; sig_len as usize];
            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(para_ext).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    sig_buf.as_mut_ptr(),
                    &mut small_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(small_len, sig_len);

            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(para_ext).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    sig_buf.as_mut_ptr(),
                    &mut sig_len
                ),
                TRUE
            );

            // Verify via CryptVerifyMessageSignatureWithKey.
            let vp = TestKeyVerifyPara {
                cb_size: size_of::<TestKeyVerifyPara>() as u32,
                encoding: ENC,
                provider: 0,
            };
            let mut out = vec![0u8; 64];
            let mut out_len = out.len() as u32;
            assert_eq!(
                super::super::CryptVerifyMessageSignatureWithKey(
                    addr_of!(vp).cast(),
                    spki_buf.as_ptr().cast(),
                    sig_buf.as_ptr(),
                    sig_len,
                    out.as_mut_ptr(),
                    &mut out_len
                ),
                TRUE
            );
            assert_eq!(&out[..out_len as usize], msg);

            // Negative: mismatched PubKeyAlgorithm (EC OID for RSA key).
            let bad_ext = KeySignMessageParaExt {
                base: KeySignMessageParaBase {
                    cb_size: 80,
                    dw_msg_and_cert_encoding_type: ENC,
                    h_crypt_prov: h_prov,
                    dw_key_spec: 1,
                    hash_algorithm: CryptAlgId {
                        psz_obj_id: SHA256_OID.as_ptr(),
                        parameters: signing::blob(&[]),
                    },
                    pv_hash_aux_info: null(),
                },
                pub_key_algorithm: CryptAlgId {
                    psz_obj_id: EC_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
            };
            let mut bad_len = 0u32;
            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(bad_ext).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    null_mut(),
                    &mut bad_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), BAD_ALG);

            // Negative: bad cbSize & null output length.
            let bad_size = KeySignMessageParaBase {
                cb_size: 40,
                dw_msg_and_cert_encoding_type: ENC,
                h_crypt_prov: h_prov,
                dw_key_spec: 1,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
            };
            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(bad_size).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    null_mut(),
                    &mut bad_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(
                CryptSignMessageWithKey(
                    addr_of!(para_ext).cast(),
                    msg.as_ptr(),
                    msg.len() as u32,
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );

            assert_eq!(capi::CryptReleaseContext(h_prov, 0), TRUE);
        }
    }

    #[test]
    fn decrypt_message_and_sign_encrypt_verify_roundtrip_and_negatives() {
        unsafe {
            let recip = make_self_signed_cert();
            let signer = make_self_signed_cert();
            let other = make_self_signed_cert();

            let recip_store =
                super::super::CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, null());
            let other_store =
                super::super::CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, null());
            assert!(!recip_store.is_null() && !other_store.is_null());
            assert_eq!(
                super::super::CertAddCertificateContextToStore(
                    recip_store,
                    recip,
                    CERT_STORE_ADD_ALWAYS,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(
                super::super::CertAddCertificateContextToStore(
                    other_store,
                    other,
                    CERT_STORE_ADD_ALWAYS,
                    null_mut()
                ),
                TRUE
            );

            // 1. CryptEncryptMessage -> CryptDecryptMessage
            let enc_para = TestEncryptPara {
                size: size_of::<TestEncryptPara>() as u32,
                encoding: ENC,
                provider: 0,
                cipher: CryptAlgId {
                    psz_obj_id: AES256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                aux: null(),
                flags: 0,
                inner: 0,
            };
            let recipients = [recip as *const c_void];
            let secret = b"enveloped-secret-payload-2026";
            let mut enc_len = 0u32;
            assert_eq!(
                pkcs::cms::CryptEncryptMessage(
                    addr_of!(enc_para).cast(),
                    1,
                    recipients.as_ptr(),
                    secret.as_ptr(),
                    secret.len() as u32,
                    null_mut(),
                    &mut enc_len
                ),
                TRUE
            );
            let mut enc_blob = vec![0u8; enc_len as usize];
            assert_eq!(
                pkcs::cms::CryptEncryptMessage(
                    addr_of!(enc_para).cast(),
                    1,
                    recipients.as_ptr(),
                    secret.as_ptr(),
                    secret.len() as u32,
                    enc_blob.as_mut_ptr(),
                    &mut enc_len
                ),
                TRUE
            );

            let mut stores = [recip_store];
            let dec_para = DecryptMessageParaBase {
                cb_size: size_of::<DecryptMessageParaBase>() as u32,
                dw_msg_and_cert_encoding_type: ENC,
                c_cert_store: 1,
                rgh_cert_store: stores.as_ptr(),
            };
            let mut dec_len = 0u32;
            assert_eq!(
                CryptDecryptMessage(
                    addr_of!(dec_para).cast(),
                    enc_blob.as_ptr(),
                    enc_len,
                    null_mut(),
                    &mut dec_len,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(dec_len as usize, secret.len());

            // Too-small buffer -> ERROR_MORE_DATA without leaking xchg cert.
            let mut small = dec_len - 1;
            let mut dec_buf = vec![0u8; secret.len()];
            let mut xchg = 1usize as *mut c_void;
            assert_eq!(
                CryptDecryptMessage(
                    addr_of!(dec_para).cast(),
                    enc_blob.as_ptr(),
                    enc_len,
                    dec_buf.as_mut_ptr(),
                    &mut small,
                    &mut xchg
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert!(xchg.is_null());

            assert_eq!(
                CryptDecryptMessage(
                    addr_of!(dec_para).cast(),
                    enc_blob.as_ptr(),
                    enc_len,
                    dec_buf.as_mut_ptr(),
                    &mut dec_len,
                    &mut xchg
                ),
                TRUE
            );
            assert_eq!(&dec_buf[..dec_len as usize], secret);
            assert!(!xchg.is_null());
            assert_eq!(super::super::CertFreeCertificateContext(xchg), TRUE);

            // Negative: wrong store -> CRYPT_E_NO_DECRYPT_CERT.
            stores[0] = other_store;
            let wrong_para = DecryptMessageParaBase {
                cb_size: size_of::<DecryptMessageParaBase>() as u32,
                dw_msg_and_cert_encoding_type: ENC,
                c_cert_store: 1,
                rgh_cert_store: stores.as_ptr(),
            };
            assert_eq!(
                CryptDecryptMessage(
                    addr_of!(wrong_para).cast(),
                    enc_blob.as_ptr(),
                    enc_len,
                    null_mut(),
                    &mut dec_len,
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NO_DECRYPT_CERT);

            // 2. CryptSignAndEncryptMessage -> CryptDecryptAndVerifyMessageSignature
            let signer_certs = [signer as *const c_void];
            let sign_para = TestSignPara {
                size: size_of::<TestSignPara>() as u32,
                encoding: ENC,
                cert: signer,
                hash: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                aux: null(),
                cert_count: 1,
                certs: signer_certs.as_ptr(),
                crl_count: 0,
                crls: null(),
                auth_count: 0,
                auth: null(),
                unauth_count: 0,
                unauth: null(),
                flags: 0,
                inner: 0,
            };
            let combo_plain = b"signed-and-encrypted-cms-body";
            let mut combo_len = 0u32;
            assert_eq!(
                CryptSignAndEncryptMessage(
                    addr_of!(sign_para).cast(),
                    addr_of!(enc_para).cast(),
                    1,
                    recipients.as_ptr(),
                    combo_plain.as_ptr(),
                    combo_plain.len() as u32,
                    null_mut(),
                    &mut combo_len
                ),
                TRUE
            );
            let mut combo_blob = vec![0u8; combo_len as usize];
            assert_eq!(
                CryptSignAndEncryptMessage(
                    addr_of!(sign_para).cast(),
                    addr_of!(enc_para).cast(),
                    1,
                    recipients.as_ptr(),
                    combo_plain.as_ptr(),
                    combo_plain.len() as u32,
                    combo_blob.as_mut_ptr(),
                    &mut combo_len
                ),
                TRUE
            );

            stores[0] = recip_store;
            let good_dec_para = DecryptMessageParaBase {
                cb_size: size_of::<DecryptMessageParaBase>() as u32,
                dw_msg_and_cert_encoding_type: ENC,
                c_cert_store: 1,
                rgh_cert_store: stores.as_ptr(),
            };
            let verify_para = TestVerifyPara {
                cb_size: size_of::<TestVerifyPara>() as u32,
                encoding: ENC,
                provider: 0,
                get_signer: 0,
                get_arg: null_mut(),
            };
            let mut out = vec![0u8; 64];
            let mut out_len = out.len() as u32;
            let mut out_xchg = null_mut();
            let mut out_signer = null_mut();
            assert_eq!(
                CryptDecryptAndVerifyMessageSignature(
                    addr_of!(good_dec_para).cast(),
                    addr_of!(verify_para).cast(),
                    0,
                    combo_blob.as_ptr(),
                    combo_len,
                    out.as_mut_ptr(),
                    &mut out_len,
                    &mut out_xchg,
                    &mut out_signer
                ),
                TRUE
            );
            assert_eq!(&out[..out_len as usize], combo_plain);
            assert!(!out_xchg.is_null() && !out_signer.is_null());
            assert_eq!(super::super::CertFreeCertificateContext(out_xchg), TRUE);
            assert_eq!(super::super::CertFreeCertificateContext(out_signer), TRUE);

            // Negative: inner content is not SignedData (plain EnvelopedData) -> fails & nulls certs.
            let mut fail_xchg = 1usize as *mut c_void;
            let mut fail_signer = 1usize as *mut c_void;
            out_len = out.len() as u32;
            assert_eq!(
                CryptDecryptAndVerifyMessageSignature(
                    addr_of!(good_dec_para).cast(),
                    addr_of!(verify_para).cast(),
                    0,
                    enc_blob.as_ptr(),
                    enc_len,
                    out.as_mut_ptr(),
                    &mut out_len,
                    &mut fail_xchg,
                    &mut fail_signer
                ),
                FALSE
            );
            assert!(fail_xchg.is_null() && fail_signer.is_null());

            assert_eq!(super::super::CertCloseStore(recip_store, 0), TRUE);
            assert_eq!(super::super::CertCloseStore(other_store, 0), TRUE);
            assert_eq!(super::super::CertFreeCertificateContext(recip), TRUE);
            assert_eq!(super::super::CertFreeCertificateContext(signer), TRUE);
            assert_eq!(super::super::CertFreeCertificateContext(other), TRUE);
        }
    }

    #[test]
    fn countersign_encoded_verifies_with_crypt32_and_rejects_bad_inputs() {
        unsafe {
            let signer = make_self_signed_cert();
            let counter_cert = make_self_signed_cert();
            let counter_prov = store::keys::for_signing(counter_cert).unwrap();

            // Create a SignedData and extract its encoded SignerInfo.
            let sign_para = TestSignPara {
                size: size_of::<TestSignPara>() as u32,
                encoding: ENC,
                cert: signer,
                hash: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                aux: null(),
                cert_count: 0,
                certs: null(),
                crl_count: 0,
                crls: null(),
                auth_count: 0,
                auth: null(),
                unauth_count: 0,
                unauth: null(),
                flags: 0,
                inner: 0,
            };
            let payload = b"message-to-countersign";
            let ptrs = [payload.as_ptr()];
            let lens = [payload.len() as u32];
            let mut signed_len = 0u32;
            assert_eq!(
                pkcs::cms::CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    FALSE,
                    1,
                    ptrs.as_ptr(),
                    lens.as_ptr(),
                    null_mut(),
                    &mut signed_len
                ),
                TRUE
            );
            let mut signed = vec![0u8; signed_len as usize];
            assert_eq!(
                pkcs::cms::CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    FALSE,
                    1,
                    ptrs.as_ptr(),
                    lens.as_ptr(),
                    signed.as_mut_ptr(),
                    &mut signed_len
                ),
                TRUE
            );
            let parsed = pkcs::parse_cms_content_info(&signed).unwrap();
            let orig_si = &parsed.signers[0].signer_info_raw;

            let counter_ctx = counter_cert.cast::<CertContext>().read_unaligned();
            let signing_time_oid = b"1.2.840.113549.1.9.5\0";
            let utc_time = [
                0x17u8, 0x0D, b'2', b'6', b'1', b'2', b'1', b'3', b'1', b'2', b'0', b'0', b'0',
                b'0', b'Z',
            ];
            let time_blob = CryptDataBlob {
                cb_data: utc_time.len() as u32,
                pb_data: utc_time.as_ptr(),
            };
            let auth_attr = CryptAttr {
                psz_obj_id: signing_time_oid.as_ptr(),
                c_value: 1,
                rg_value: addr_of!(time_blob),
            };
            let cs_info = SignerEncodeInfo {
                cb_size: size_of::<SignerEncodeInfo>() as u32,
                p_cert_info: counter_ctx.p_cert_info,
                h_crypt_prov: counter_prov.handle,
                dw_key_spec: counter_prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 1,
                rg_auth_attr: addr_of!(auth_attr),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };

            let mut cs_len = 0u32;
            assert_eq!(
                CryptMsgCountersignEncoded(
                    ENC,
                    orig_si.as_ptr(),
                    orig_si.len() as u32,
                    1,
                    addr_of!(cs_info).cast(),
                    null_mut(),
                    &mut cs_len
                ),
                TRUE
            );
            let mut cs_buf = vec![0u8; cs_len as usize];
            assert_eq!(
                CryptMsgCountersignEncoded(
                    ENC,
                    orig_si.as_ptr(),
                    orig_si.len() as u32,
                    1,
                    addr_of!(cs_info).cast(),
                    cs_buf.as_mut_ptr(),
                    &mut cs_len
                ),
                TRUE
            );
            // Verify with CryptMsgVerifyCountersignatureEncoded.
            assert_eq!(
                pkcs::cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    orig_si.as_ptr(),
                    orig_si.len() as u32,
                    cs_buf.as_ptr(),
                    cs_len,
                    counter_ctx.p_cert_info.cast()
                ),
                TRUE
            );

            // Negative: cCountersigners != 1 and malformed SignerInfo.
            let mut bad_len = 0u32;
            assert_eq!(
                CryptMsgCountersignEncoded(
                    ENC,
                    orig_si.as_ptr(),
                    orig_si.len() as u32,
                    2,
                    addr_of!(cs_info).cast(),
                    null_mut(),
                    &mut bad_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            let bad_der = [0x30u8, 0x01, 0x05];
            assert_eq!(
                CryptMsgCountersignEncoded(
                    ENC,
                    bad_der.as_ptr(),
                    bad_der.len() as u32,
                    1,
                    addr_of!(cs_info).cast(),
                    null_mut(),
                    &mut bad_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), BAD_ENCODING);

            drop(counter_prov);
            assert_eq!(super::super::CertFreeCertificateContext(signer), TRUE);
            assert_eq!(super::super::CertFreeCertificateContext(counter_cert), TRUE);
        }
    }

    unsafe extern "win64" fn test_resolve_cb(
        p_pki: u64,
        ph_prov: u64,
        ctx: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p_pki = p_pki as *const CryptPrivateKeyInfo;
        let ph_prov = ph_prov as *mut usize;
        let ctx = ctx as *mut c_void;
        if p_pki.is_null() || ph_prov.is_null() || ctx.is_null() {
            return 0;
        }
        let target_prov = ctx.cast::<usize>().read_unaligned();
        ph_prov.write_unaligned(target_prov);
        1
    }

    unsafe extern "win64" fn test_xor_decrypt_cb(
        _alg: u64,
        enc: u64,
        clear: u64,
        clear_len: u64,
        ctx: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let enc = enc as *const CryptDataBlob;
        let clear = clear as *mut u8;
        let clear_len = clear_len as *mut u32;
        let ctx = ctx as *mut c_void;
        if enc.is_null() || clear_len.is_null() || ctx.is_null() {
            return 0;
        }
        let blob = enc.read_unaligned();
        let mask = ctx.cast::<u8>().read_unaligned();
        if clear.is_null() {
            clear_len.write_unaligned(blob.cb_data);
            return 1;
        }
        if clear_len.read_unaligned() < blob.cb_data {
            clear_len.write_unaligned(blob.cb_data);
            return 0;
        }
        let src = std::slice::from_raw_parts(blob.pb_data, blob.cb_data as usize);
        for (i, &b) in src.iter().enumerate() {
            clear.add(i).write_unaligned(b ^ mask);
        }
        clear_len.write_unaligned(blob.cb_data);
        1
    }

    #[test]
    fn export_and_import_pkcs8_roundtrip_plain_and_encrypted_and_negatives() {
        unsafe {
            let src_prov = acquire_ephemeral_rsa_prov(1, true);
            let mut pkcs8_len = 0u32;
            assert_eq!(
                CryptExportPKCS8(
                    src_prov,
                    1,
                    RSA_OID.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut pkcs8_len
                ),
                TRUE
            );
            assert!(pkcs8_len > 200);
            let mut pkcs8 = vec![0u8; pkcs8_len as usize];
            assert_eq!(
                CryptExportPKCS8(
                    src_prov,
                    1,
                    RSA_OID.as_ptr(),
                    CRYPT_EXPORT_PKCS8_FLAG,
                    null_mut(),
                    pkcs8.as_mut_ptr(),
                    &mut pkcs8_len
                ),
                TRUE
            );

            // Plaintext import with default provider resolution.
            let imp = CryptPkcs8ImportParams {
                private_key: signing::blob(&pkcs8),
                resolve_h_crypt_prov_func: 0,
                void_resolve_func: null_mut(),
                decrypt_private_key_func: 0,
                void_decrypt_func: null_mut(),
            };
            let mut dst_prov = 0usize;
            assert_eq!(
                CryptImportPKCS8(addr_of!(imp), CRYPT_EXPORTABLE, &mut dst_prov, null_mut()),
                TRUE
            );
            assert_ne!(dst_prov, 0);

            // Re-export from dst_prov must yield byte-for-byte identical PKCS#8 DER.
            let mut re_len = 0u32;
            assert_eq!(
                CryptExportPKCS8(
                    dst_prov,
                    1,
                    RSA_OID.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut re_len
                ),
                TRUE
            );
            let mut re_pkcs8 = vec![0u8; re_len as usize];
            assert_eq!(
                CryptExportPKCS8(
                    dst_prov,
                    1,
                    RSA_OID.as_ptr(),
                    CRYPT_EXPORT_PKCS8_FLAG,
                    null_mut(),
                    re_pkcs8.as_mut_ptr(),
                    &mut re_len
                ),
                TRUE
            );
            assert_eq!(pkcs8, re_pkcs8);
            assert_eq!(capi::CryptReleaseContext(dst_prov, 0), TRUE);

            // EncryptedPrivateKeyInfo import using both decrypt & resolve callbacks.
            let mask: u8 = 0x5A;
            let masked: Vec<u8> = pkcs8.iter().map(|b| b ^ mask).collect();
            let epki = der_seq(&[
                der_seq(&[der_oid(OID_AES_256_CBC), encode_der_tlv(0x04, &[0u8; 16])]),
                encode_der_tlv(0x04, &masked),
            ]);
            let mut custom_prov = 0usize;
            let prov_w = to_wide_z("Microsoft Enhanced RSA and AES Cryptographic Provider");
            assert_eq!(
                capi::CryptAcquireContextW(
                    &mut custom_prov,
                    null(),
                    prov_w.as_ptr(),
                    24,
                    CRYPT_VERIFYCONTEXT
                ),
                TRUE
            );
            let mut mask_var = mask;
            let mut prov_var = custom_prov;
            let resolve_cb = test_resolve_cb as *const () as usize;
            let decrypt_cb = test_xor_decrypt_cb as *const () as usize;
            crate::register_native_va(resolve_cb as u64, resolve_cb);
            crate::register_native_va(decrypt_cb as u64, decrypt_cb);
            let imp_enc = CryptPkcs8ImportParams {
                private_key: signing::blob(&epki),
                resolve_h_crypt_prov_func: resolve_cb,
                void_resolve_func: addr_of_mut!(prov_var).cast(),
                decrypt_private_key_func: decrypt_cb,
                void_decrypt_func: addr_of_mut!(mask_var).cast(),
            };
            let mut out_prov = 0usize;
            assert_eq!(
                CryptImportPKCS8(addr_of!(imp_enc), 0, &mut out_prov, null_mut()),
                TRUE
            );
            assert_eq!(out_prov, custom_prov);
            // Imported without CRYPT_EXPORTABLE -> CryptExportPKCS8 must fail!
            let mut non_exp_len = 0u32;
            assert_eq!(
                CryptExportPKCS8(
                    custom_prov,
                    1,
                    RSA_OID.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut non_exp_len
                ),
                FALSE
            );
            assert_eq!(capi::CryptReleaseContext(custom_prov, 0), TRUE);

            // Negatives: non-exportable key export fails; EncryptedPrivateKeyInfo without decrypt callback fails; bad OID fails.
            let non_exp_prov = acquire_ephemeral_rsa_prov(1, false);
            assert_eq!(
                CryptExportPKCS8(
                    non_exp_prov,
                    1,
                    RSA_OID.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut non_exp_len
                ),
                FALSE
            );
            assert_eq!(
                CryptExportPKCS8(
                    src_prov,
                    1,
                    EC_OID.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut non_exp_len
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), BAD_ALG);

            let imp_no_dec = CryptPkcs8ImportParams {
                private_key: signing::blob(&epki),
                resolve_h_crypt_prov_func: 0,
                void_resolve_func: null_mut(),
                decrypt_private_key_func: 0,
                void_decrypt_func: null_mut(),
            };
            assert_eq!(
                CryptImportPKCS8(addr_of!(imp_no_dec), 0, &mut out_prov, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);

            assert_eq!(capi::CryptReleaseContext(non_exp_prov, 0), TRUE);
            assert_eq!(capi::CryptReleaseContext(src_prov, 0), TRUE);
        }
    }
}
