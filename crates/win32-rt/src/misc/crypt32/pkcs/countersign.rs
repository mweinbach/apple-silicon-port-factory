//! `crypt32.dll!CryptMsgCountersign` — adds a PKCS#9/CMS countersignature
//! (`szOID_RSA_counterSign`, `1.2.840.113549.1.9.6`) as an unauthenticated
//! attribute on a signer inside a decoded `CMSG_SIGNED` message (`HCRYPTMSG`).
//!
//! Corroborated against Microsoft Learn (`CryptMsgCountersign`,
//! `CryptMsgCountersignEncoded`, `CMSG_SIGNER_ENCODE_INFO`), `wincrypt.h`,
//! and RFC 2985 §5.3.6 / RFC 5652 §5.3.

use super::super::{
    asn1::{
        ber_item_children, der_item_children_bounded, encode_der_tlv, minimal_der_length,
        parse_ber_item, parse_der_item, strict_der_children, DerItem,
    },
    crypt_error, extra_more,
};
use super::{parse_alg_id, Message, CMSG_SIGNED, MESSAGES, OID_SIGNED_DATA};
use crate::types::{err, BOOL, TRUE};
use std::ffi::c_void;

const INVALID: u32 = 0x8007_0057; // E_INVALIDARG
const MSG_ERROR: u32 = 0x8009_1001; // CRYPT_E_MSG_ERROR
const INVALID_MSG_TYPE: u32 = 0x8009_1004; // CRYPT_E_INVALID_MSG_TYPE
const BAD_ENCODING: u32 = 0x8009_1005; // CRYPT_E_UNEXPECTED_ENCODING
const SIGNER_NOT_FOUND: u32 = 0x8009_100E; // CRYPT_E_SIGNER_NOT_FOUND

// szOID_RSA_counterSign ("1.2.840.113549.1.9.6") DER OID value bytes.
const OID_COUNTERSIGN: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x06];
const MAX_UNAUTH_ATTRS: usize = 256;
const LIMIT: usize = 16 << 20;

#[derive(Clone)]
struct CountersignSnapshot {
    generation: u64,
    encoding_type: u32,
    signer_info_raw: Vec<u8>,
    bare_content: Vec<u8>,
    raw_encoded: Vec<u8>,
}

struct CountersignUpdate {
    signer_info_raw: Vec<u8>,
    unauth_attrs_raw: Vec<u8>,
    bare_content: Vec<u8>,
    raw_encoded: Vec<u8>,
}

/// Mirror `parse_cms_signed_data`'s `SignerInfo` acceptance predicate so signer
/// index mapping in `SignedData.signerInfos` matches `CmsSignedMessage.signers`.
fn is_valid_cms_signer_item(si: DerItem<'_>) -> bool {
    if si.tag != 0x30 {
        return false;
    }
    let Some(kids) = der_item_children_bounded(si.val, 16) else {
        return false;
    };
    if kids.len() < 5 || kids[0].tag != 0x02 {
        return false;
    }
    if kids[1].tag == 0x30 {
        let Some(ias) = der_item_children_bounded(kids[1].val, 4) else {
            return false;
        };
        if ias.len() < 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
            return false;
        }
    } else if !(kids[1].tag == 0x80 && !kids[1].val.is_empty()) {
        return false;
    }
    if parse_alg_id(kids[2]).is_none() {
        return false;
    }
    let mut pos = 3usize;
    if kids.get(pos).is_some_and(|e| e.tag == 0xA0) {
        pos += 1;
    }
    let Some(&enc_alg_elem) = kids.get(pos) else {
        return false;
    };
    if parse_alg_id(enc_alg_elem).is_none() {
        return false;
    }
    let Some(&sig_elem) = kids.get(pos + 1) else {
        return false;
    };
    sig_elem.tag == 0x04
}

/// Append a `szOID_RSA_counterSign` attribute carrying `countersig_der` to the
/// target DER `SignerInfo`'s `[1] IMPLICIT unsignedAttrs`, preserving all
/// signed fields (`version`..=`signature`) and any pre-existing unauthenticated
/// attributes byte-for-byte.
fn append_countersignature_to_signer_info(
    signer_info_raw: &[u8],
    countersig_der: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), u32> {
    let (outer, trailing) = parse_der_item(signer_info_raw).ok_or(BAD_ENCODING)?;
    if !trailing.is_empty() || outer.tag != 0x30 || !minimal_der_length(&outer) {
        return Err(BAD_ENCODING);
    }
    let fields = strict_der_children(outer.val, 7).ok_or(BAD_ENCODING)?;
    if fields.len() < 5 || fields[0].tag != 0x02 || !matches!(fields[1].tag, 0x30 | 0x80) {
        return Err(BAD_ENCODING);
    }
    if parse_alg_id(fields[2]).is_none() {
        return Err(BAD_ENCODING);
    }
    let has_auth = fields.get(3).is_some_and(|v| v.tag == 0xA0);
    let pos = 3 + usize::from(has_auth);
    if fields.get(pos).and_then(|v| parse_alg_id(*v)).is_none() {
        return Err(BAD_ENCODING);
    }
    let sig_ok = fields
        .get(pos + 1)
        .is_some_and(|v| v.tag == 0x04 && !v.val.is_empty());
    if !sig_ok || fields.len() > pos + 3 {
        return Err(BAD_ENCODING);
    }
    if fields.get(pos + 2).is_some_and(|v| v.tag != 0xA1) {
        return Err(BAD_ENCODING);
    }

    // RFC 2985 §5.3.6 Attribute ::= SEQUENCE {
    //     attrType OBJECT IDENTIFIER (1.2.840.113549.1.9.6),
    //     attrValues SET OF AttributeValue { countersig_der }
    // }
    let oid_tlv = encode_der_tlv(0x06, OID_COUNTERSIGN);
    let vals_tlv = encode_der_tlv(0x31, countersig_der);
    let mut attr_inner = Vec::with_capacity(oid_tlv.len() + vals_tlv.len());
    attr_inner.extend_from_slice(&oid_tlv);
    attr_inner.extend_from_slice(&vals_tlv);
    let new_attr_tlv = encode_der_tlv(0x30, &attr_inner);

    let mut unauth_inner = Vec::new();
    if let Some(existing_unauth) = fields.get(pos + 2) {
        let existing_attrs =
            der_item_children_bounded(existing_unauth.val, MAX_UNAUTH_ATTRS).ok_or(BAD_ENCODING)?;
        if existing_attrs.len() >= MAX_UNAUTH_ATTRS
            || existing_attrs.iter().any(|attr| attr.tag != 0x30)
        {
            return Err(BAD_ENCODING);
        }
        let next_unauth_len = existing_unauth
            .val
            .len()
            .checked_add(new_attr_tlv.len())
            .filter(|&n| n <= LIMIT)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        unauth_inner.reserve(next_unauth_len);
        unauth_inner.extend_from_slice(existing_unauth.val);
    }
    unauth_inner.extend_from_slice(&new_attr_tlv);
    let new_unauth_attrs_raw = encode_der_tlv(0xA1, &unauth_inner);

    let prefix_len: usize = fields[..=pos + 1].iter().map(|f| f.raw.len()).sum();
    let total_inner = prefix_len
        .checked_add(new_unauth_attrs_raw.len())
        .filter(|&n| n <= LIMIT)
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut si_inner = Vec::with_capacity(total_inner);
    for field in &fields[..=pos + 1] {
        si_inner.extend_from_slice(field.raw);
    }
    si_inner.extend_from_slice(&new_unauth_attrs_raw);
    let new_signer_info_raw = encode_der_tlv(0x30, &si_inner);
    Ok((new_signer_info_raw, new_unauth_attrs_raw))
}

/// Replace `signer_index`'s `SignerInfo` inside `SignedData` (`bare_content`)
/// and rebuild `raw_encoded` (preserving bare `CMSG_SIGNED` vs `ContentInfo`
/// framing and keeping every other field and signer byte-for-byte intact).
fn rebuild_signed_data_and_encoded(
    bare_content: &[u8],
    raw_encoded: &[u8],
    signer_index: usize,
    expected_old_signer: &[u8],
    new_signer_info_raw: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), u32> {
    let (sd_seq, trailing) = parse_ber_item(bare_content).ok_or(BAD_ENCODING)?;
    if !trailing.is_empty() || sd_seq.tag != 0x30 {
        return Err(BAD_ENCODING);
    }
    let sd_kids = ber_item_children(sd_seq.val).ok_or(BAD_ENCODING)?;
    if sd_kids.len() < 4 || sd_kids[0].tag != 0x02 || sd_kids[2].tag != 0x30 {
        return Err(BAD_ENCODING);
    }

    let mut valid_idx = 0usize;
    let mut replaced = false;
    let mut sd_inner = Vec::with_capacity(
        sd_seq
            .val
            .len()
            .saturating_add(new_signer_info_raw.len())
            .min(LIMIT),
    );
    for (kid_pos, &kid) in sd_kids.iter().enumerate() {
        if kid_pos >= 3 && kid.tag == 0x31 {
            let si_list = ber_item_children(kid.val).ok_or(BAD_ENCODING)?;
            let mut set_inner = Vec::with_capacity(
                kid.val
                    .len()
                    .saturating_add(new_signer_info_raw.len())
                    .min(LIMIT),
            );
            for si in si_list {
                if is_valid_cms_signer_item(si) {
                    if valid_idx == signer_index {
                        if si.raw != expected_old_signer {
                            return Err(BAD_ENCODING);
                        }
                        if set_inner.len().saturating_add(new_signer_info_raw.len()) > LIMIT {
                            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                        }
                        set_inner.extend_from_slice(new_signer_info_raw);
                        replaced = true;
                    } else {
                        if set_inner.len().saturating_add(si.raw.len()) > LIMIT {
                            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                        }
                        set_inner.extend_from_slice(si.raw);
                    }
                    valid_idx += 1;
                } else {
                    if set_inner.len().saturating_add(si.raw.len()) > LIMIT {
                        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                    }
                    set_inner.extend_from_slice(si.raw);
                }
            }
            let new_set = encode_der_tlv(0x31, &set_inner);
            if sd_inner.len().saturating_add(new_set.len()) > LIMIT {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            sd_inner.extend_from_slice(&new_set);
        } else {
            if sd_inner.len().saturating_add(kid.raw.len()) > LIMIT {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            sd_inner.extend_from_slice(kid.raw);
        }
    }
    if !replaced {
        return Err(SIGNER_NOT_FOUND);
    }
    let new_bare_content = encode_der_tlv(0x30, &sd_inner);
    if new_bare_content.len() > LIMIT {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }

    let new_raw_encoded = if raw_encoded == bare_content {
        new_bare_content.clone()
    } else {
        let (ci, ci_trailing) = parse_ber_item(raw_encoded).ok_or(BAD_ENCODING)?;
        if !ci_trailing.is_empty() || ci.tag != 0x30 {
            return Err(BAD_ENCODING);
        }
        let ci_kids = ber_item_children(ci.val).ok_or(BAD_ENCODING)?;
        if ci_kids.len() < 2
            || ci_kids[0].tag != 0x06
            || ci_kids[0].val != OID_SIGNED_DATA
            || ci_kids[1].tag != 0xA0
        {
            return Err(BAD_ENCODING);
        }
        let oid_tlv = encode_der_tlv(0x06, OID_SIGNED_DATA);
        let explicit_sd = encode_der_tlv(0xA0, &new_bare_content);
        let mut ci_inner = Vec::with_capacity(oid_tlv.len() + explicit_sd.len());
        ci_inner.extend_from_slice(&oid_tlv);
        ci_inner.extend_from_slice(&explicit_sd);
        let out = encode_der_tlv(0x30, &ci_inner);
        if out.len() > LIMIT {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        out
    };
    Ok((new_bare_content, new_raw_encoded))
}

fn snapshot_for_countersign(
    h_crypt_msg: *mut c_void,
    dw_index: u32,
) -> Result<CountersignSnapshot, u32> {
    let Some(res) = MESSAGES.with(h_crypt_msg as usize, |entry| {
        let m = match entry {
            Message::Decode(m) if m.hashed.is_none() => m,
            _ => return Err(INVALID_MSG_TYPE),
        };
        let Some(ref parsed) = m.parsed else {
            return Err(MSG_ERROR);
        };
        if parsed.msg_type != CMSG_SIGNED {
            return Err(INVALID_MSG_TYPE);
        }
        let Some(signer) = parsed.signers.get(dw_index as usize) else {
            return Err(SIGNER_NOT_FOUND);
        };
        Ok(CountersignSnapshot {
            generation: m.generation,
            encoding_type: m.encoding_type,
            signer_info_raw: signer.signer_info_raw.clone(),
            bare_content: parsed.bare_content.clone(),
            raw_encoded: parsed.raw_encoded.clone(),
        })
    }) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    res
}

unsafe fn build_countersigned_update(
    snapshot: &CountersignSnapshot,
    dw_index: u32,
    c_countersigners: u32,
    rg_countersigners: *const c_void,
) -> Result<CountersignUpdate, u32> {
    let si_len = u32::try_from(snapshot.signer_info_raw.len()).map_err(|_| BAD_ENCODING)?;
    let countersig_der = extra_more::countersign_encoded_inner(
        snapshot.encoding_type,
        snapshot.signer_info_raw.as_ptr(),
        si_len,
        c_countersigners,
        rg_countersigners,
    )?;
    let (signer_info_raw, unauth_attrs_raw) =
        append_countersignature_to_signer_info(&snapshot.signer_info_raw, &countersig_der)?;
    let (bare_content, raw_encoded) = rebuild_signed_data_and_encoded(
        &snapshot.bare_content,
        &snapshot.raw_encoded,
        dw_index as usize,
        &snapshot.signer_info_raw,
        &signer_info_raw,
    )?;
    Ok(CountersignUpdate {
        signer_info_raw,
        unauth_attrs_raw,
        bare_content,
        raw_encoded,
    })
}

fn commit_countersigned_update(
    h_crypt_msg: *mut c_void,
    dw_index: u32,
    snapshot: &CountersignSnapshot,
    update: CountersignUpdate,
) -> Result<(), u32> {
    let Some(res) = MESSAGES.with_mut(h_crypt_msg as usize, |entry| {
        let m = match entry {
            Message::Decode(m) if m.hashed.is_none() => m,
            _ => return Err(INVALID_MSG_TYPE),
        };
        if m.generation != snapshot.generation {
            return Err(MSG_ERROR);
        }
        let Some(ref mut parsed) = m.parsed else {
            return Err(MSG_ERROR);
        };
        if parsed.msg_type != CMSG_SIGNED {
            return Err(INVALID_MSG_TYPE);
        }
        let Some(signer) = parsed.signers.get(dw_index as usize) else {
            return Err(SIGNER_NOT_FOUND);
        };
        if signer.signer_info_raw != snapshot.signer_info_raw
            || parsed.bare_content != snapshot.bare_content
            || parsed.raw_encoded != snapshot.raw_encoded
        {
            return Err(MSG_ERROR);
        }
        let signer_mut = &mut parsed.signers[dw_index as usize];
        signer_mut.signer_info_raw = update.signer_info_raw;
        signer_mut.unauth_attrs_raw = Some(update.unauth_attrs_raw);
        parsed.bare_content = update.bare_content;
        parsed.raw_encoded = update.raw_encoded;
        m.generation = m.generation.wrapping_add(1);
        Ok(())
    }) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    res
}

pub unsafe extern "win64" fn CryptMsgCountersign(
    h_crypt_msg: *mut c_void,
    dw_index: u32,
    c_countersigners: u32,
    rg_countersigners: *const c_void,
) -> BOOL {
    if h_crypt_msg.is_null() || c_countersigners != 1 || rg_countersigners.is_null() {
        return crypt_error(INVALID);
    }
    let snapshot = match snapshot_for_countersign(h_crypt_msg, dw_index) {
        Ok(s) => s,
        Err(code) => return crypt_error(code),
    };
    let update = match build_countersigned_update(
        &snapshot,
        dw_index,
        c_countersigners,
        rg_countersigners,
    ) {
        Ok(u) => u,
        Err(code) => return crypt_error(code),
    };
    match commit_countersigned_update(h_crypt_msg, dw_index, &snapshot, update) {
        Ok(()) => TRUE,
        Err(code) => crypt_error(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::asn1::{PKCS_7_ASN_ENCODING, X509_ASN_ENCODING};
    use crate::misc::crypt32::pkcs::{
        cms, CMSG_BARE_CONTENT_PARAM, CMSG_DATA, CMSG_DETACHED_FLAG, CMSG_ENCODED_MESSAGE,
        CMSG_ENCODED_SIGNER, CMSG_SIGNER_INFO_PARAM, CMSG_SIGNER_UNAUTH_ATTR_PARAM,
    };
    use crate::misc::crypt32::store::{self, CRYPT_E_NOT_FOUND};
    use crate::misc::crypt32::{
        signing, CertCreateSelfSignCertificate, CertFreeCertificateContext, CryptHashMessage,
        CryptMsgClose, CryptMsgDuplicate, CryptMsgGetParam, CryptMsgOpenToDecode,
        CryptMsgOpenToEncode, CryptMsgUpdate, CryptVerifyMessageSignature,
    };
    use crate::misc::wintrust::{CertContext, CertInfo, CmsgSignerInfo, CryptAlgId, CryptDataBlob};
    use crate::types::{FALSE, LPCSTR};
    use std::ptr::{addr_of, null, null_mut};
    use std::sync::{Arc, Barrier};

    const ENC: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    const SHA256_OID: &[u8] = b"2.16.840.1.101.3.4.2.1\0";
    const AES256_OID: &[u8] = b"2.16.840.1.101.3.4.1.42\0";
    const SIGNING_TIME_OID: &[u8] = b"1.2.840.113549.1.9.5\0";
    const CONTENT_TYPE_OID: &[u8] = b"1.2.840.113549.1.9.3\0";

    #[repr(C)]
    struct TestCryptAttr {
        psz_obj_id: LPCSTR,
        c_value: u32,
        rg_value: *const CryptDataBlob,
    }

    #[repr(C)]
    struct TestCryptAttrs {
        c_attr: u32,
        rg_attr: *const TestCryptAttr,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestSignerEncode96 {
        cb_size: u32,
        p_cert_info: *const CertInfo,
        h_crypt_prov: usize,
        dw_key_spec: u32,
        hash_algorithm: CryptAlgId,
        pv_hash_aux_info: *const c_void,
        c_auth_attr: u32,
        rg_auth_attr: *const TestCryptAttr,
        c_unauth_attr: u32,
        rg_unauth_attr: *const TestCryptAttr,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestSignedEncode48 {
        cb_size: u32,
        c_signers: u32,
        rg_signers: *const TestSignerEncode96,
        c_cert_encoded: u32,
        rg_cert_encoded: *const CryptDataBlob,
        c_crl_encoded: u32,
        rg_crl_encoded: *const CryptDataBlob,
    }

    #[repr(C)]
    #[allow(dead_code)]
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
        auth: *const TestCryptAttr,
        unauth_count: u32,
        unauth: *const TestCryptAttr,
        flags: u32,
        inner: u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct TestVerifyPara {
        cb_size: u32,
        encoding: u32,
        provider: usize,
        get_signer: usize,
        get_arg: *mut c_void,
    }

    #[repr(C)]
    #[allow(dead_code)]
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
    #[allow(dead_code)]
    struct TestHashPara {
        cb_size: u32,
        encoding: u32,
        provider: usize,
        hash: CryptAlgId,
        aux: *mut c_void,
    }

    const _: () = {
        assert!(size_of::<TestSignerEncode96>() == 96);
        assert!(size_of::<TestSignedEncode48>() == 48);
        assert!(size_of::<TestSignPara>() == 120);
        assert!(size_of::<TestEncryptPara>() == 56);
        assert!(size_of::<TestHashPara>() == 48);
    };

    unsafe fn make_cert() -> *mut c_void {
        let subj = [0x30u8, 0x00];
        let name = CryptDataBlob {
            cb_data: subj.len() as u32,
            pb_data: subj.as_ptr(),
        };
        let cert = CertCreateSelfSignCertificate(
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

    unsafe fn sign_cms(
        signer_cert: *const c_void,
        payload: &[u8],
        detached: bool,
        flags: u32,
    ) -> Vec<u8> {
        let certs = [signer_cert];
        let para = TestSignPara {
            size: size_of::<TestSignPara>() as u32,
            encoding: ENC,
            cert: signer_cert,
            hash: CryptAlgId {
                psz_obj_id: SHA256_OID.as_ptr(),
                parameters: signing::blob(&[]),
            },
            aux: null(),
            cert_count: 1,
            certs: certs.as_ptr(),
            crl_count: 0,
            crls: null(),
            auth_count: 0,
            auth: null(),
            unauth_count: 0,
            unauth: null(),
            flags,
            inner: 0,
        };
        let ptrs = [payload.as_ptr()];
        let lens = [payload.len() as u32];
        let mut len = 0u32;
        assert_eq!(
            cms::CryptSignMessage(
                addr_of!(para).cast(),
                if detached { TRUE } else { FALSE },
                1,
                ptrs.as_ptr(),
                lens.as_ptr(),
                null_mut(),
                &mut len,
            ),
            TRUE
        );
        let mut out = vec![0u8; len as usize];
        assert_eq!(
            cms::CryptSignMessage(
                addr_of!(para).cast(),
                if detached { TRUE } else { FALSE },
                1,
                ptrs.as_ptr(),
                lens.as_ptr(),
                out.as_mut_ptr(),
                &mut len,
            ),
            TRUE
        );
        out.truncate(len as usize);
        out
    }

    unsafe fn get_param_bytes(hmsg: *mut c_void, param: u32, index: u32) -> Vec<u8> {
        let mut len = 0u32;
        assert_eq!(CryptMsgGetParam(hmsg, param, index, null_mut(), &mut len), TRUE);
        let mut buf = vec![0u8; len as usize];
        assert_eq!(
            CryptMsgGetParam(hmsg, param, index, buf.as_mut_ptr().cast(), &mut len),
            TRUE
        );
        buf.truncate(len as usize);
        buf
    }

    unsafe fn extract_unauth_countersigs(buf: &[u8]) -> Vec<(String, Vec<u8>)> {
        assert!(buf.len() >= size_of::<TestCryptAttrs>());
        let attrs = buf.as_ptr().cast::<TestCryptAttrs>().read_unaligned();
        let mut out = Vec::with_capacity(attrs.c_attr as usize);
        for i in 0..attrs.c_attr as usize {
            let attr = attrs.rg_attr.add(i).read_unaligned();
            let oid = crate::strings::from_ansi(attr.psz_obj_id);
            assert_eq!(attr.c_value, 1);
            let blob = attr.rg_value.read_unaligned();
            let bytes = std::slice::from_raw_parts(blob.pb_data, blob.cb_data as usize).to_vec();
            out.push((oid, bytes));
        }
        out
    }

    #[test]
    fn countersign_mutates_decoded_message_and_verifies_via_get_param_and_verify() {
        unsafe {
            let signer = make_cert();
            let cs1_cert = make_cert();
            let cs2_cert = make_cert();
            let cs1_prov = store::keys::for_signing(cs1_cert).unwrap();
            let cs2_prov = store::keys::for_signing(cs2_cert).unwrap();
            let cs1_info_ptr = cs1_cert.cast::<CertContext>().read_unaligned().p_cert_info;
            let cs2_info_ptr = cs2_cert.cast::<CertContext>().read_unaligned().p_cert_info;

            let payload = b"crypt32-countersign-decoded-message-payload";
            let signed = sign_cms(signer, payload, false, 0);

            let hmsg = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert!(!hmsg.is_null());
            assert_eq!(CryptMsgUpdate(hmsg, signed.as_ptr(), signed.len() as u32, TRUE), TRUE);

            // Before countersigning: no unauth attrs, original encoded signer & message available.
            let mut ua_len = 0u32;
            assert_eq!(
                CryptMsgGetParam(hmsg, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, null_mut(), &mut ua_len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
            let orig_si = get_param_bytes(hmsg, CMSG_ENCODED_SIGNER, 0);
            let orig_bare = get_param_bytes(hmsg, CMSG_BARE_CONTENT_PARAM, 0);
            let orig_msg = get_param_bytes(hmsg, CMSG_ENCODED_MESSAGE, 0);

            // Countersigner #1 with signingTime auth attr, placed at an unaligned (+1) offset.
            let utc_time = [
                0x17u8, 0x0D, b'2', b'6', b'1', b'2', b'1', b'3', b'1', b'2', b'0', b'0', b'0',
                b'0', b'Z',
            ];
            let time_blob = CryptDataBlob {
                cb_data: utc_time.len() as u32,
                pb_data: utc_time.as_ptr(),
            };
            let auth_attr = TestCryptAttr {
                psz_obj_id: SIGNING_TIME_OID.as_ptr(),
                c_value: 1,
                rg_value: addr_of!(time_blob),
            };
            let cs1 = TestSignerEncode96 {
                cb_size: 96,
                p_cert_info: cs1_info_ptr,
                h_crypt_prov: cs1_prov.handle,
                dw_key_spec: cs1_prov.spec,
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
            let mut cs1_raw = [0x55u8; 98];
            cs1_raw.as_mut_ptr().add(1).cast::<TestSignerEncode96>().write_unaligned(cs1);

            assert_eq!(CryptMsgCountersign(hmsg, 0, 1, cs1_raw.as_ptr().add(1).cast()), TRUE);
            assert_eq!((cs1_raw[0], cs1_raw[97]), (0x55, 0x55));

            // Observe via CMSG_SIGNER_UNAUTH_ATTR_PARAM, CMSG_SIGNER_INFO_PARAM,
            // CMSG_ENCODED_SIGNER, CMSG_BARE_CONTENT_PARAM, and CMSG_ENCODED_MESSAGE.
            let ua_buf = get_param_bytes(hmsg, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0);
            let ua_list = extract_unauth_countersigs(&ua_buf);
            assert_eq!(ua_list.len(), 1);
            assert_eq!(ua_list[0].0, "1.2.840.113549.1.9.6");
            let cs1_bytes = &ua_list[0].1;

            let si_struct_buf = get_param_bytes(hmsg, CMSG_SIGNER_INFO_PARAM, 0);
            let si_struct = si_struct_buf.as_ptr().cast::<CmsgSignerInfo>().read_unaligned();
            assert_eq!(si_struct.unauth_attrs_count, 1);
            let si_ua = si_struct.unauth_attrs_ptr.cast::<TestCryptAttr>().read_unaligned();
            assert_eq!(crate::strings::from_ansi(si_ua.psz_obj_id), "1.2.840.113549.1.9.6");
            assert_eq!(si_ua.c_value, 1);
            let si_ua_blob = si_ua.rg_value.read_unaligned();
            let si_ua_bytes =
                std::slice::from_raw_parts(si_ua_blob.pb_data, si_ua_blob.cb_data as usize);
            assert_eq!(si_ua_bytes, cs1_bytes.as_slice());

            let updated_si = get_param_bytes(hmsg, CMSG_ENCODED_SIGNER, 0);
            let updated_bare = get_param_bytes(hmsg, CMSG_BARE_CONTENT_PARAM, 0);
            let updated_msg = get_param_bytes(hmsg, CMSG_ENCODED_MESSAGE, 0);
            assert!(updated_si.len() > orig_si.len());
            assert!(updated_bare.len() > orig_bare.len());
            assert!(updated_msg.len() > orig_msg.len());

            // Verify actual countersignature cryptographically against both orig and updated SignerInfo.
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    orig_si.as_ptr(),
                    orig_si.len() as u32,
                    cs1_bytes.as_ptr(),
                    cs1_bytes.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                TRUE
            );
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si.as_ptr(),
                    updated_si.len() as u32,
                    cs1_bytes.as_ptr(),
                    cs1_bytes.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                TRUE
            );
            // Wrong cert & tampered countersignature must fail verification.
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si.as_ptr(),
                    updated_si.len() as u32,
                    cs1_bytes.as_ptr(),
                    cs1_bytes.len() as u32,
                    cs2_info_ptr.cast(),
                ),
                FALSE
            );
            let mut tampered = cs1_bytes.clone();
            *tampered.last_mut().unwrap() ^= 1;
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si.as_ptr(),
                    updated_si.len() as u32,
                    tampered.as_ptr(),
                    tampered.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                FALSE
            );

            // Re-decode the mutated CMSG_ENCODED_MESSAGE and verify both original signature
            // and persisted countersignature.
            let vp = TestVerifyPara {
                cb_size: size_of::<TestVerifyPara>() as u32,
                encoding: ENC,
                provider: 0,
                get_signer: 0,
                get_arg: null_mut(),
            };
            let mut dec = vec![0u8; 64];
            let mut dec_len = dec.len() as u32;
            assert_eq!(
                CryptVerifyMessageSignature(
                    addr_of!(vp).cast(),
                    0,
                    updated_msg.as_ptr(),
                    updated_msg.len() as u32,
                    dec.as_mut_ptr(),
                    &mut dec_len,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(&dec[..dec_len as usize], payload);

            let h_redec = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert!(!h_redec.is_null());
            assert_eq!(
                CryptMsgUpdate(h_redec, updated_msg.as_ptr(), updated_msg.len() as u32, TRUE),
                TRUE
            );
            let redec_ua = extract_unauth_countersigs(&get_param_bytes(
                h_redec,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            assert_eq!(redec_ua.len(), 1);
            assert_eq!(redec_ua[0].1, *cs1_bytes);
            assert_eq!(
                cms::CryptMsgGetAndVerifySigner(h_redec, 0, null(), 0, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(CryptMsgClose(h_redec), TRUE);

            // Second countersignature via CryptMsgDuplicate using 168-byte CMS extended struct.
            let dup = CryptMsgDuplicate(hmsg);
            assert!(!dup.is_null());
            let mut cs2_ext = [0u8; 168];
            let cs2_base = TestSignerEncode96 {
                cb_size: 168,
                p_cert_info: cs2_info_ptr,
                h_crypt_prov: cs2_prov.handle,
                dw_key_spec: cs2_prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };
            cs2_ext.as_mut_ptr().cast::<TestSignerEncode96>().write_unaligned(cs2_base);
            assert_eq!(CryptMsgCountersign(dup, 0, 1, cs2_ext.as_ptr().cast()), TRUE);

            // Both original handle and duplicate observe both countersignatures in order.
            let ua2 = extract_unauth_countersigs(&get_param_bytes(
                hmsg,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            assert_eq!(ua2.len(), 2);
            assert_eq!(ua2[0].0, "1.2.840.113549.1.9.6");
            assert_eq!(ua2[1].0, "1.2.840.113549.1.9.6");
            assert_eq!(ua2[0].1, *cs1_bytes);
            let updated_si2 = get_param_bytes(hmsg, CMSG_ENCODED_SIGNER, 0);
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si2.as_ptr(),
                    updated_si2.len() as u32,
                    ua2[0].1.as_ptr(),
                    ua2[0].1.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                TRUE
            );
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si2.as_ptr(),
                    updated_si2.len() as u32,
                    ua2[1].1.as_ptr(),
                    ua2[1].1.len() as u32,
                    cs2_info_ptr.cast(),
                ),
                TRUE
            );
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    updated_si2.as_ptr(),
                    updated_si2.len() as u32,
                    ua2[1].1.as_ptr(),
                    ua2[1].1.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                FALSE
            );

            assert_eq!(CryptMsgClose(dup), TRUE);
            assert_eq!(CryptMsgClose(hmsg), TRUE);
            drop(cs1_prov);
            drop(cs2_prov);
            assert_eq!(CertFreeCertificateContext(signer), TRUE);
            assert_eq!(CertFreeCertificateContext(cs1_cert), TRUE);
            assert_eq!(CertFreeCertificateContext(cs2_cert), TRUE);
        }
    }

    #[test]
    fn countersign_multi_signer_bare_and_detached_messages() {
        unsafe {
            let s0 = make_cert();
            let s1 = make_cert();
            let cs = make_cert();
            let p0 = store::keys::for_signing(s0).unwrap();
            let p1 = store::keys::for_signing(s1).unwrap();
            let pcs = store::keys::for_signing(cs).unwrap();
            let s0_ctx = s0.cast::<CertContext>().read_unaligned();
            let s1_ctx = s1.cast::<CertContext>().read_unaligned();
            let cs_ctx = cs.cast::<CertContext>().read_unaligned();

            // 1. Multi-signer message via CryptMsgSignCTL: countersign signer 1 only.
            let signers = [
                TestSignerEncode96 {
                    cb_size: 96,
                    p_cert_info: s0_ctx.p_cert_info,
                    h_crypt_prov: p0.handle,
                    dw_key_spec: p0.spec,
                    hash_algorithm: CryptAlgId {
                        psz_obj_id: SHA256_OID.as_ptr(),
                        parameters: signing::blob(&[]),
                    },
                    pv_hash_aux_info: null(),
                    c_auth_attr: 0,
                    rg_auth_attr: null(),
                    c_unauth_attr: 0,
                    rg_unauth_attr: null(),
                },
                TestSignerEncode96 {
                    cb_size: 96,
                    p_cert_info: s1_ctx.p_cert_info,
                    h_crypt_prov: p1.handle,
                    dw_key_spec: p1.spec,
                    hash_algorithm: CryptAlgId {
                        psz_obj_id: SHA256_OID.as_ptr(),
                        parameters: signing::blob(&[]),
                    },
                    pv_hash_aux_info: null(),
                    c_auth_attr: 0,
                    rg_auth_attr: null(),
                    c_unauth_attr: 0,
                    rg_unauth_attr: null(),
                },
            ];
            let cert_blobs = [
                CryptDataBlob {
                    cb_data: s0_ctx.cb_cert_encoded,
                    pb_data: s0_ctx.pb_cert_encoded,
                },
                CryptDataBlob {
                    cb_data: s1_ctx.cb_cert_encoded,
                    pb_data: s1_ctx.pb_cert_encoded,
                },
            ];
            let ctl_sign = TestSignedEncode48 {
                cb_size: 48,
                c_signers: 2,
                rg_signers: signers.as_ptr(),
                c_cert_encoded: 2,
                rg_cert_encoded: cert_blobs.as_ptr(),
                c_crl_encoded: 0,
                rg_crl_encoded: null(),
            };
            let ctl_body = [0x30u8, 0x03, 0x02, 0x01, 0x01];
            let mut ctl_len = 0u32;
            assert_eq!(
                cms::CryptMsgSignCTL(
                    ENC,
                    ctl_body.as_ptr(),
                    ctl_body.len() as u32,
                    addr_of!(ctl_sign).cast(),
                    0,
                    null_mut(),
                    &mut ctl_len,
                ),
                TRUE
            );
            let mut ctl_signed = vec![0u8; ctl_len as usize];
            assert_eq!(
                cms::CryptMsgSignCTL(
                    ENC,
                    ctl_body.as_ptr(),
                    ctl_body.len() as u32,
                    addr_of!(ctl_sign).cast(),
                    0,
                    ctl_signed.as_mut_ptr(),
                    &mut ctl_len,
                ),
                TRUE
            );

            let cs_info = TestSignerEncode96 {
                cb_size: 96,
                p_cert_info: cs_ctx.p_cert_info,
                h_crypt_prov: pcs.handle,
                dw_key_spec: pcs.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };

            let h_multi = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert!(!h_multi.is_null());
            assert_eq!(
                CryptMsgUpdate(h_multi, ctl_signed.as_ptr(), ctl_signed.len() as u32, TRUE),
                TRUE
            );
            let s0_before = get_param_bytes(h_multi, CMSG_ENCODED_SIGNER, 0);
            assert_eq!(CryptMsgCountersign(h_multi, 1, 1, addr_of!(cs_info).cast()), TRUE);

            // Signer 0 untouched; signer 1 countersigned and verified; signer 2 out of range.
            assert_eq!(get_param_bytes(h_multi, CMSG_ENCODED_SIGNER, 0), s0_before);
            let mut len0 = 0u32;
            assert_eq!(
                CryptMsgGetParam(h_multi, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, null_mut(), &mut len0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
            let s1_ua = extract_unauth_countersigs(&get_param_bytes(
                h_multi,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                1,
            ));
            assert_eq!(s1_ua.len(), 1);
            let s1_si = get_param_bytes(h_multi, CMSG_ENCODED_SIGNER, 1);
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    s1_si.as_ptr(),
                    s1_si.len() as u32,
                    s1_ua[0].1.as_ptr(),
                    s1_ua[0].1.len() as u32,
                    cs_ctx.p_cert_info.cast(),
                ),
                TRUE
            );
            assert_eq!(CryptMsgCountersign(h_multi, 2, 1, addr_of!(cs_info).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), SIGNER_NOT_FOUND);
            assert_eq!(CryptMsgClose(h_multi), TRUE);

            // 2. Bare (headerless) CMSG_SIGNED message preserves bare framing.
            let payload = b"bare-and-detached-payload";
            let bare_signed = sign_cms(s0, payload, false, 1);
            let h_bare = CryptMsgOpenToDecode(ENC, 0, CMSG_SIGNED, 0, null_mut(), null_mut());
            assert!(!h_bare.is_null());
            assert_eq!(
                CryptMsgUpdate(h_bare, bare_signed.as_ptr(), bare_signed.len() as u32, TRUE),
                TRUE
            );
            assert_eq!(CryptMsgCountersign(h_bare, 0, 1, addr_of!(cs_info).cast()), TRUE);
            let bare_out = get_param_bytes(h_bare, CMSG_BARE_CONTENT_PARAM, 0);
            let msg_out = get_param_bytes(h_bare, CMSG_ENCODED_MESSAGE, 0);
            assert_eq!(bare_out, msg_out);
            let h_bare_re = CryptMsgOpenToDecode(ENC, 0, CMSG_SIGNED, 0, null_mut(), null_mut());
            assert_eq!(
                CryptMsgUpdate(h_bare_re, msg_out.as_ptr(), msg_out.len() as u32, TRUE),
                TRUE
            );
            let bare_ua = extract_unauth_countersigs(&get_param_bytes(
                h_bare_re,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            let bare_si = get_param_bytes(h_bare_re, CMSG_ENCODED_SIGNER, 0);
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    bare_si.as_ptr(),
                    bare_si.len() as u32,
                    bare_ua[0].1.as_ptr(),
                    bare_ua[0].1.len() as u32,
                    cs_ctx.p_cert_info.cast(),
                ),
                TRUE
            );
            assert_eq!(CryptMsgClose(h_bare_re), TRUE);
            assert_eq!(CryptMsgClose(h_bare), TRUE);

            // 3. Detached CMSG_SIGNED message preserves detached verification & countersignature.
            let det_signed = sign_cms(s0, payload, true, 0);
            let h_det =
                CryptMsgOpenToDecode(ENC, CMSG_DETACHED_FLAG, 0, 0, null_mut(), null_mut());
            assert!(!h_det.is_null());
            assert_eq!(
                CryptMsgUpdate(h_det, det_signed.as_ptr(), det_signed.len() as u32, TRUE),
                TRUE
            );
            assert_eq!(CryptMsgUpdate(h_det, payload.as_ptr(), payload.len() as u32, TRUE), TRUE);
            assert_eq!(CryptMsgCountersign(h_det, 0, 1, addr_of!(cs_info).cast()), TRUE);
            assert_eq!(
                cms::CryptMsgGetAndVerifySigner(h_det, 0, null(), 0, null_mut(), null_mut()),
                TRUE
            );
            let det_ua = extract_unauth_countersigs(&get_param_bytes(
                h_det,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            let det_si = get_param_bytes(h_det, CMSG_ENCODED_SIGNER, 0);
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    det_si.as_ptr(),
                    det_si.len() as u32,
                    det_ua[0].1.as_ptr(),
                    det_ua[0].1.len() as u32,
                    cs_ctx.p_cert_info.cast(),
                ),
                TRUE
            );
            assert_eq!(CryptMsgClose(h_det), TRUE);

            drop(p0);
            drop(p1);
            drop(pcs);
            assert_eq!(CertFreeCertificateContext(s0), TRUE);
            assert_eq!(CertFreeCertificateContext(s1), TRUE);
            assert_eq!(CertFreeCertificateContext(cs), TRUE);
        }
    }

    #[test]
    fn countersign_rejects_invalid_inputs_and_wrong_message_types() {
        unsafe {
            let cert = make_cert();
            let prov = store::keys::for_signing(cert).unwrap();
            let cert_info = cert.cast::<CertContext>().read_unaligned().p_cert_info;
            let cs = TestSignerEncode96 {
                cb_size: 96,
                p_cert_info: cert_info,
                h_crypt_prov: prov.handle,
                dw_key_spec: prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };

            let signed = sign_cms(cert, b"negatives", false, 0);
            let h_signed = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(
                CryptMsgUpdate(h_signed, signed.as_ptr(), signed.len() as u32, TRUE),
                TRUE
            );

            // Null handle, bad cCountersigners, null rgCountersigners -> E_INVALIDARG.
            assert_eq!(CryptMsgCountersign(null_mut(), 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 0, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 2, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 1, null()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);

            // Unsupported 168-byte CMS field (SignerId.dwIdChoice != 0) -> ERROR_NOT_SUPPORTED.
            let mut cs_ext_bad = [0u8; 168];
            let mut cs_base_168 = TestSignerEncode96 {
                cb_size: 168,
                p_cert_info: cert_info,
                h_crypt_prov: prov.handle,
                dw_key_spec: prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };
            cs_ext_bad
                .as_mut_ptr()
                .cast::<TestSignerEncode96>()
                .write_unaligned(cs_base_168);
            cs_ext_bad.as_mut_ptr().add(96).cast::<u32>().write_unaligned(1);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 1, cs_ext_bad.as_ptr().cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Forbidden contentType auth attr -> E_INVALIDARG, leaving message unmutated.
            let dummy = [0x05u8, 0x00];
            let dummy_blob = CryptDataBlob {
                cb_data: dummy.len() as u32,
                pb_data: dummy.as_ptr(),
            };
            let forbidden = TestCryptAttr {
                psz_obj_id: CONTENT_TYPE_OID.as_ptr(),
                c_value: 1,
                rg_value: addr_of!(dummy_blob),
            };
            cs_base_168 = cs_ext_bad.as_ptr().cast::<TestSignerEncode96>().read_unaligned();
            cs_base_168.cb_size = 96;
            cs_base_168.c_auth_attr = 1;
            cs_base_168.rg_auth_attr = addr_of!(forbidden);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 1, addr_of!(cs_base_168).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID);
            let mut ua_len = 0u32;
            assert_eq!(
                CryptMsgGetParam(h_signed, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, null_mut(), &mut ua_len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);

            // Unfinalized decode message -> CRYPT_E_MSG_ERROR.
            let h_unfin = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgCountersign(h_unfin, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert_eq!(CryptMsgClose(h_unfin), TRUE);

            // Encode handle -> CRYPT_E_INVALID_MSG_TYPE.
            let h_enc = CryptMsgOpenToEncode(ENC, 0, CMSG_DATA, null(), null(), null());
            assert!(!h_enc.is_null());
            assert_eq!(CryptMsgCountersign(h_enc, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            assert_eq!(CryptMsgClose(h_enc), TRUE);

            // Decoded CMSG_DATA -> CRYPT_E_INVALID_MSG_TYPE.
            let h_data = CryptMsgOpenToDecode(ENC, 0, CMSG_DATA, 0, null_mut(), null_mut());
            let raw_data = b"plain-data";
            assert_eq!(CryptMsgUpdate(h_data, raw_data.as_ptr(), raw_data.len() as u32, TRUE), TRUE);
            assert_eq!(CryptMsgCountersign(h_data, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            assert_eq!(CryptMsgClose(h_data), TRUE);

            // Decoded CMSG_ENVELOPED -> CRYPT_E_INVALID_MSG_TYPE.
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
            let recips = [cert as *const c_void];
            let mut env_len = 0u32;
            assert_eq!(
                cms::CryptEncryptMessage(
                    addr_of!(enc_para).cast(),
                    1,
                    recips.as_ptr(),
                    raw_data.as_ptr(),
                    raw_data.len() as u32,
                    null_mut(),
                    &mut env_len,
                ),
                TRUE
            );
            let mut env_blob = vec![0u8; env_len as usize];
            assert_eq!(
                cms::CryptEncryptMessage(
                    addr_of!(enc_para).cast(),
                    1,
                    recips.as_ptr(),
                    raw_data.as_ptr(),
                    raw_data.len() as u32,
                    env_blob.as_mut_ptr(),
                    &mut env_len,
                ),
                TRUE
            );
            let h_env = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgUpdate(h_env, env_blob.as_ptr(), env_len, TRUE), TRUE);
            assert_eq!(CryptMsgCountersign(h_env, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            assert_eq!(CryptMsgClose(h_env), TRUE);

            // Decoded CMSG_HASHED -> CRYPT_E_INVALID_MSG_TYPE.
            let hp = TestHashPara {
                cb_size: size_of::<TestHashPara>() as u32,
                encoding: ENC,
                provider: 0,
                hash: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                aux: null_mut(),
            };
            let ptrs = [raw_data.as_ptr()];
            let lens = [raw_data.len() as u32];
            let mut hashed_len = 0u32;
            assert_eq!(
                CryptHashMessage(
                    addr_of!(hp).cast(),
                    FALSE,
                    1,
                    ptrs.as_ptr(),
                    lens.as_ptr(),
                    null_mut(),
                    &mut hashed_len,
                    null_mut(),
                    null_mut(),
                ),
                TRUE
            );
            let mut hashed_blob = vec![0u8; hashed_len as usize];
            assert_eq!(
                CryptHashMessage(
                    addr_of!(hp).cast(),
                    FALSE,
                    1,
                    ptrs.as_ptr(),
                    lens.as_ptr(),
                    hashed_blob.as_mut_ptr(),
                    &mut hashed_len,
                    null_mut(),
                    null_mut(),
                ),
                TRUE
            );
            let h_hash = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgUpdate(h_hash, hashed_blob.as_ptr(), hashed_len, TRUE), TRUE);
            assert_eq!(CryptMsgCountersign(h_hash, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            assert_eq!(CryptMsgClose(h_hash), TRUE);

            // Closed handle -> ERROR_INVALID_HANDLE.
            assert_eq!(CryptMsgClose(h_signed), TRUE);
            assert_eq!(CryptMsgCountersign(h_signed, 0, 1, addr_of!(cs).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            drop(prov);
            assert_eq!(CertFreeCertificateContext(cert), TRUE);
        }
    }

    #[test]
    fn countersign_rejects_stale_snapshots_deterministically_and_concurrently() {
        unsafe {
            let signer = make_cert();
            let cs1_cert = make_cert();
            let cs2_cert = make_cert();
            let cs1_prov = store::keys::for_signing(cs1_cert).unwrap();
            let cs2_prov = store::keys::for_signing(cs2_cert).unwrap();
            let cs1_info_ptr = cs1_cert.cast::<CertContext>().read_unaligned().p_cert_info;
            let cs2_info_ptr = cs2_cert.cast::<CertContext>().read_unaligned().p_cert_info;

            let cs1 = TestSignerEncode96 {
                cb_size: 96,
                p_cert_info: cs1_info_ptr,
                h_crypt_prov: cs1_prov.handle,
                dw_key_spec: cs1_prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };
            let cs2 = TestSignerEncode96 {
                cb_size: 96,
                p_cert_info: cs2_info_ptr,
                h_crypt_prov: cs2_prov.handle,
                dw_key_spec: cs2_prov.spec,
                hash_algorithm: CryptAlgId {
                    psz_obj_id: SHA256_OID.as_ptr(),
                    parameters: signing::blob(&[]),
                },
                pv_hash_aux_info: null(),
                c_auth_attr: 0,
                rg_auth_attr: null(),
                c_unauth_attr: 0,
                rg_unauth_attr: null(),
            };

            // 1. Deterministic stale snapshot: interleaved CryptMsgCountersign bumps generation.
            let payload = b"stale-snapshot-test-payload";
            let signed = sign_cms(signer, payload, false, 0);
            let hmsg = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgUpdate(hmsg, signed.as_ptr(), signed.len() as u32, TRUE), TRUE);

            let stale_snap = snapshot_for_countersign(hmsg, 0).unwrap();
            let stale_update =
                build_countersigned_update(&stale_snap, 0, 1, addr_of!(cs2).cast()).unwrap();

            // Interleave a live countersign while stale_snap is in flight.
            assert_eq!(CryptMsgCountersign(hmsg, 0, 1, addr_of!(cs1).cast()), TRUE);

            // Committing the stale snapshot MUST fail with CRYPT_E_MSG_ERROR and keep cs1 intact.
            assert_eq!(
                commit_countersigned_update(hmsg, 0, &stale_snap, stale_update),
                Err(MSG_ERROR)
            );
            let ua = extract_unauth_countersigs(&get_param_bytes(
                hmsg,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            assert_eq!(ua.len(), 1);
            let si = get_param_bytes(hmsg, CMSG_ENCODED_SIGNER, 0);
            assert_eq!(
                cms::CryptMsgVerifyCountersignatureEncoded(
                    0,
                    ENC,
                    si.as_ptr(),
                    si.len() as u32,
                    ua[0].1.as_ptr(),
                    ua[0].1.len() as u32,
                    cs1_info_ptr.cast(),
                ),
                TRUE
            );

            // 2. Deterministic stale snapshot: handle closed between snapshot and commit.
            let close_snap = snapshot_for_countersign(hmsg, 0).unwrap();
            let close_update =
                build_countersigned_update(&close_snap, 0, 1, addr_of!(cs2).cast()).unwrap();
            assert_eq!(CryptMsgClose(hmsg), TRUE);
            assert_eq!(
                commit_countersigned_update(hmsg, 0, &close_snap, close_update),
                Err(err::ERROR_INVALID_HANDLE)
            );

            // 3. Deterministic stale snapshot: detached CryptMsgUpdate between snapshot and commit.
            let det = sign_cms(signer, payload, true, 0);
            let h_det =
                CryptMsgOpenToDecode(ENC, CMSG_DETACHED_FLAG, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgUpdate(h_det, det.as_ptr(), det.len() as u32, TRUE), TRUE);
            let det_snap = snapshot_for_countersign(h_det, 0).unwrap();
            let det_update =
                build_countersigned_update(&det_snap, 0, 1, addr_of!(cs1).cast()).unwrap();
            assert_eq!(CryptMsgUpdate(h_det, payload.as_ptr(), payload.len() as u32, TRUE), TRUE);
            assert_eq!(
                commit_countersigned_update(h_det, 0, &det_snap, det_update),
                Err(MSG_ERROR)
            );
            assert_eq!(
                cms::CryptMsgGetAndVerifySigner(h_det, 0, null(), 0, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(CryptMsgClose(h_det), TRUE);

            // 4. Multi-threaded race: 4 writers + 2 readers on a shared decoded message handle.
            let h_race = CryptMsgOpenToDecode(ENC, 0, 0, 0, null_mut(), null_mut());
            assert_eq!(CryptMsgUpdate(h_race, signed.as_ptr(), signed.len() as u32, TRUE), TRUE);
            let h_race_raw = h_race as usize;

            let mut worker_certs = Vec::new();
            let mut worker_provs = Vec::new();
            for _ in 0..4 {
                let c = make_cert();
                let p = store::keys::for_signing(c).unwrap();
                worker_certs.push(c as usize);
                worker_provs.push(p);
            }

            let barrier = Arc::new(Barrier::new(6));
            let mut writer_handles = Vec::new();
            for i in 0..4 {
                let b = Arc::clone(&barrier);
                let cert_raw = worker_certs[i];
                let prov_h = worker_provs[i].handle;
                let prov_spec = worker_provs[i].spec;
                writer_handles.push(std::thread::spawn(move || {
                    let info_ptr =
                        (cert_raw as *const CertContext).read_unaligned().p_cert_info;
                    let req = TestSignerEncode96 {
                        cb_size: 96,
                        p_cert_info: info_ptr,
                        h_crypt_prov: prov_h,
                        dw_key_spec: prov_spec,
                        hash_algorithm: CryptAlgId {
                            psz_obj_id: SHA256_OID.as_ptr(),
                            parameters: signing::blob(&[]),
                        },
                        pv_hash_aux_info: null(),
                        c_auth_attr: 0,
                        rg_auth_attr: null(),
                        c_unauth_attr: 0,
                        rg_unauth_attr: null(),
                    };
                    b.wait();
                    let ok = CryptMsgCountersign(
                        h_race_raw as *mut c_void,
                        0,
                        1,
                        addr_of!(req).cast(),
                    );
                    let err_code = if ok == FALSE {
                        crate::teb::last_error()
                    } else {
                        0
                    };
                    (ok == TRUE, err_code)
                }));
            }
            let mut reader_handles = Vec::new();
            for _ in 0..2 {
                let b = Arc::clone(&barrier);
                reader_handles.push(std::thread::spawn(move || {
                    b.wait();
                    let mut buf = vec![0u8; 16384];
                    for _ in 0..8 {
                        let mut len = buf.len() as u32;
                        assert_eq!(
                            CryptMsgGetParam(
                                h_race_raw as *mut c_void,
                                CMSG_ENCODED_MESSAGE,
                                0,
                                buf.as_mut_ptr().cast(),
                                &mut len,
                            ),
                            TRUE
                        );
                        assert!(len > 64);

                        let mut si_len = buf.len() as u32;
                        assert_eq!(
                            CryptMsgGetParam(
                                h_race_raw as *mut c_void,
                                CMSG_ENCODED_SIGNER,
                                0,
                                buf.as_mut_ptr().cast(),
                                &mut si_len,
                            ),
                            TRUE
                        );
                        assert!(si_len > 32);

                        let mut ua_len = buf.len() as u32;
                        let ua_ok = CryptMsgGetParam(
                            h_race_raw as *mut c_void,
                            CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                            0,
                            buf.as_mut_ptr().cast(),
                            &mut ua_len,
                        );
                        if ua_ok == FALSE {
                            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
                        } else {
                            let attrs =
                                buf.as_ptr().cast::<TestCryptAttrs>().read_unaligned();
                            assert!(attrs.c_attr >= 1);
                        }
                    }
                }));
            }

            let mut succeeded = 0usize;
            for wh in writer_handles {
                let (ok, err_code) = wh.join().unwrap();
                if ok {
                    succeeded += 1;
                } else {
                    assert_eq!(err_code, MSG_ERROR);
                }
            }
            for rh in reader_handles {
                rh.join().unwrap();
            }
            assert!(succeeded >= 1);

            let final_ua = extract_unauth_countersigs(&get_param_bytes(
                h_race,
                CMSG_SIGNER_UNAUTH_ATTR_PARAM,
                0,
            ));
            assert_eq!(final_ua.len(), succeeded);
            let final_si = get_param_bytes(h_race, CMSG_ENCODED_SIGNER, 0);
            for (oid, cs_bytes) in &final_ua {
                assert_eq!(oid, "1.2.840.113549.1.9.6");
                let verified_by_some_worker = worker_certs.iter().any(|&c_raw| {
                    let info_ptr =
                        (c_raw as *const CertContext).read_unaligned().p_cert_info;
                    cms::CryptMsgVerifyCountersignatureEncoded(
                        0,
                        ENC,
                        final_si.as_ptr(),
                        final_si.len() as u32,
                        cs_bytes.as_ptr(),
                        cs_bytes.len() as u32,
                        info_ptr.cast(),
                    ) == TRUE
                });
                assert!(verified_by_some_worker);
            }
            let final_msg = get_param_bytes(h_race, CMSG_ENCODED_MESSAGE, 0);
            let vp = TestVerifyPara {
                cb_size: size_of::<TestVerifyPara>() as u32,
                encoding: ENC,
                provider: 0,
                get_signer: 0,
                get_arg: null_mut(),
            };
            assert_eq!(
                CryptVerifyMessageSignature(
                    addr_of!(vp).cast(),
                    0,
                    final_msg.as_ptr(),
                    final_msg.len() as u32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ),
                TRUE
            );

            assert_eq!(CryptMsgClose(h_race), TRUE);
            drop(worker_provs);
            for c_raw in worker_certs {
                assert_eq!(CertFreeCertificateContext(c_raw as *mut c_void), TRUE);
            }
            drop(cs1_prov);
            drop(cs2_prov);
            assert_eq!(CertFreeCertificateContext(signer), TRUE);
            assert_eq!(CertFreeCertificateContext(cs1_cert), TRUE);
            assert_eq!(CertFreeCertificateContext(cs2_cert), TRUE);
        }
    }
}
