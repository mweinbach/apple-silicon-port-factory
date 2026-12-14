//! CMS one-shot operations. Message and signer layouts follow wincrypt.h
//! and Wine 12.0-rc2 dlls/crypt32/{message,msg,tests/message,tests/msg}.c,
//! Juan Lang 2007–2008. SPDX-License-Identifier: LGPL-2.1-or-later
//! Signature verification establishes integrity only. Caller stores select
//! acceptable signers, without installing any public key as a trust anchor.

use super::super::{
    asn1, crypt_error, guest_readable, guest_writable, oid, signature,
    signing::{self, Algorithm},
    store,
};
use super::pfx::{id, info, num, seq};
use super::*;
use crate::misc::wintrust::{CertInfo, CryptAlgId};
use std::ptr::{addr_of, null, null_mut};

const INVALID: u32 = 0x8007_0057;
const BAD_ALG: u32 = 0x8009_1002;
const BAD_ENCODING: u32 = 0x8009_1005;
const HASH_VALUE: u32 = 0x8009_1007;
const NO_SIGNER: u32 = 0x8009_202b;
const LIMIT: usize = 16 << 20;
const MAX_COUNT: usize = 512;

unsafe fn gather(count: u32, values: *const *const u8, sizes: *const u32) -> Result<Vec<u8>, u32> {
    let count = count as usize;
    if count > 65536 || !guest_readable(values, count) || !guest_readable(sizes, count) {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    for i in 0..count {
        let chunk = signing::input(
            values.add(i).read_unaligned(),
            sizes.add(i).read_unaligned(),
        )?;
        if bytes.len() + chunk.len() > LIMIT {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        bytes.extend_from_slice(chunk);
    }
    Ok(bytes)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeyVerifyParams {
    cb_size: u32,
    encoding: u32,
    provider: usize,
}
const _: () = assert!(size_of::<KeyVerifyParams>() == 16);

pub unsafe extern "win64" fn CryptVerifyMessageSignatureWithKey(
    params: *const c_void,
    public_key_info: *const c_void,
    encoded: *const u8,
    len: u32,
    decoded: *mut u8,
    decoded_len: *mut u32,
) -> BOOL {
    if !guest_readable(params.cast::<KeyVerifyParams>(), 1)
        || public_key_info.is_null()
        || encoded.is_null()
        || len == 0
        || len as usize > LIMIT
        || !guest_readable(encoded, len as usize)
        || (!decoded.is_null() && decoded_len.is_null())
        || (!decoded_len.is_null() && !guest_writable(decoded_len, 1))
    {
        return crypt_error(INVALID);
    }
    let para = params.cast::<KeyVerifyParams>().read_unaligned();
    if para.cb_size < size_of::<KeyVerifyParams>() as u32
        || (para.encoding & PKCS_7_ASN_ENCODING) == 0
    {
        return crypt_error(INVALID);
    }
    if para.provider != 0 {
        let mut size = 0u32;
        if crate::advapi32::CryptGetProvParam(para.provider, 16, null_mut(), &mut size, 0) == FALSE
        {
            return crypt_error(crate::teb::last_error());
        }
    }
    let spki_der = match signature::issuer_key(1, public_key_info) {
        Ok(der) => der,
        Err(code) => return crypt_error(code),
    };
    let blob = std::slice::from_raw_parts(encoded, len as usize);
    let Some(msg) = parse_cms_content_info(blob) else {
        return crypt_error(CRYPT_E_ASN1_BADTAG);
    };
    if msg.msg_type != CMSG_SIGNED {
        return crypt_error(CRYPT_E_INVALID_MSG_TYPE);
    }
    let detached_header = parse_ber_item(&msg.bare_content)
        .and_then(|(sd, _)| ber_item_children(sd.val))
        .and_then(|fields| fields.get(2).and_then(|part| ber_item_children(part.val)))
        .is_some_and(|contents| contents.len() == 1);
    if detached_header {
        return crypt_error(CRYPT_E_INVALID_MSG_TYPE);
    }
    let Some(signer) = msg.signers.first() else {
        return crypt_error(CRYPT_E_SIGNER_NOT_FOUND);
    };
    if !verify_cms_signer_with_spki_der(
        signer,
        &spki_der,
        &msg.digest_content,
        &msg.inner_content_type_oid_der,
    ) {
        return crypt_error(NTE_BAD_SIGNATURE);
    }
    if !decoded_len.is_null() {
        let need = msg.content.len() as u32;
        if decoded.is_null() {
            decoded_len.write_unaligned(need);
        } else {
            let cap = decoded_len.read_unaligned();
            if cap < need {
                decoded_len.write_unaligned(need);
                return crypt_error(err::ERROR_MORE_DATA);
            }
            if !guest_writable(decoded, msg.content.len()) {
                return crypt_error(INVALID);
            }
            if !msg.content.is_empty() {
                std::ptr::copy_nonoverlapping(msg.content.as_ptr(), decoded, msg.content.len());
            }
            decoded_len.write_unaligned(need);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CryptVerifyDetachedMessageSignature(
    params: *const c_void,
    index: u32,
    encoded: *const u8,
    len: u32,
    count: u32,
    values: *const *const u8,
    sizes: *const u32,
    cert: *mut *mut c_void,
) -> BOOL {
    if !cert.is_null() {
        if !guest_writable(cert, 1) {
            return crypt_error(INVALID);
        }
        cert.write_unaligned(null_mut());
    }
    let Ok(contents) = gather(count, values, sizes) else {
        return crypt_error(INVALID);
    };
    verify_message(
        params,
        index,
        encoded,
        len,
        null_mut(),
        null_mut(),
        cert,
        Some(contents),
    )
}

fn signer_matches(signer: &CmsSigner, der: &[u8]) -> bool {
    if let Some(ref id) = signer.subject_key_id {
        cert_subject_key_id(der).as_ref() == Some(id)
    } else {
        cert_issuer_and_serial(der).is_some_and(|(issuer, serial)| {
            issuer == signer.issuer_raw
                && strip_leading_zero(serial) == strip_leading_zero(&signer.serial_be)
        })
    }
}

pub unsafe extern "win64" fn CryptMsgGetAndVerifySigner(
    message: *mut c_void,
    count: u32,
    stores: *const *mut c_void,
    flags: u32,
    output: *mut *mut c_void,
    index: *mut u32,
) -> BOOL {
    if flags & !7 != 0
        || count as usize > MAX_COUNT
        || !guest_readable(stores, count as usize)
        || (!output.is_null() && !guest_writable(output, 1))
        || (!index.is_null() && !guest_writable(index, 1))
        || (flags & 4 != 0 && !guest_readable(index, 1))
    {
        return crypt_error(INVALID);
    }
    if !output.is_null() {
        output.write_unaligned(null_mut());
    }
    let wanted = if flags & 4 != 0 {
        Some(index.read_unaligned() as usize)
    } else {
        if !index.is_null() {
            index.write_unaligned(0);
        }
        None
    };
    let Some(msg) = MESSAGES.with(message as usize, |m| match m {
        Message::Decode(m) => m.parsed.clone(),
        _ => None,
    }) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    let Some(mut msg) = msg.filter(|m| m.msg_type == CMSG_SIGNED) else {
        return crypt_error(CRYPT_E_INVALID_MSG_TYPE);
    };
    if wanted.is_some_and(|i| i >= msg.signers.len()) {
        return crypt_error(CRYPT_E_SIGNER_NOT_FOUND);
    }
    if flags & 1 != 0 {
        msg.certs_der.clear();
    }
    for i in 0..count as usize {
        let store = stores.add(i).read_unaligned();
        if store.is_null() {
            return crypt_error(err::ERROR_INVALID_HANDLE);
        }
        msg.certs_der.extend(store::store_certs_der(store));
        if msg.certs_der.len() > 4096 {
            return crypt_error(err::ERROR_MORE_DATA);
        }
    }
    for (i, signer) in msg.signers.iter().enumerate() {
        if wanted.is_some_and(|w| w != i) {
            continue;
        }
        let Some(cert) = msg.certs_der.iter().find(|der| signer_matches(signer, der)) else {
            continue;
        };
        if flags & 2 == 0
            && !verify_cms_signer_signature(
                signer,
                cert,
                &msg.digest_content,
                &msg.inner_content_type_oid_der,
            )
        {
            return crypt_error(NTE_BAD_SIGNATURE);
        }
        if !output.is_null() {
            let ctx = create_cert_context_from_der(cert);
            if ctx.is_null() {
                return crypt_error(err::ERROR_INVALID_DATA);
            }
            output.write_unaligned(ctx);
        }
        if !index.is_null() {
            index.write_unaligned(i as u32);
        }
        return TRUE;
    }
    crypt_error(if wanted.is_some() {
        CRYPT_E_NOT_FOUND
    } else {
        NO_SIGNER
    })
}

#[repr(C)]
struct Attr {
    oid: LPCSTR,
    count: u32,
    values: *const CryptDataBlob,
}
#[repr(C)]
struct SignParams {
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
    auth: *const Attr,
    unauth_count: u32,
    unauth: *const Attr,
    flags: u32,
    inner: u32,
}
const _: () = assert!(size_of::<SignParams>() == 120);

unsafe fn attr_list(count: u32, attrs: *const Attr) -> Result<Vec<Vec<u8>>, u32> {
    if count as usize > 128 || !guest_readable(attrs, count as usize) {
        return Err(INVALID);
    }
    let mut result = Vec::new();
    let mut remaining = LIMIT;
    for i in 0..count as usize {
        let item = attrs.add(i).read_unaligned();
        let oid = oid::text_bounded(item.oid, 256)?;
        let raw = std::str::from_utf8(&oid)
            .ok()
            .and_then(wintrust::encode_oid_str)
            .ok_or(INVALID)?;
        if raw == OID_CONTENT_TYPE
            || raw == OID_MESSAGE_DIGEST
            || item.count == 0
            || item.count > 128
            || !guest_readable(item.values, item.count as usize)
        {
            return Err(INVALID);
        }
        let mut values = Vec::new();
        for j in 0..item.count as usize {
            let blob = item.values.add(j).read_unaligned();
            let bytes = signing::input(blob.pb_data, blob.cb_data)?;
            remaining = remaining.checked_sub(bytes.len()).ok_or(INVALID)?;
            if !matches!(parse_der_item(bytes),Some((ref v,[])) if asn1::minimal_der_length(v)) {
                return Err(BAD_ENCODING);
            }
            values.push(bytes.to_vec());
        }
        values.sort();
        result.push(seq(&[id(&raw), encode_der_tlv(0x31, &values.concat())]));
    }
    Ok(result)
}

fn signed_attributes(mut attrs: Vec<Vec<u8>>, kind: Option<&[u8]>, digest: &[u8]) -> Vec<u8> {
    if let Some(kind) = kind {
        attrs.push(seq(&[
            id(OID_CONTENT_TYPE),
            encode_der_tlv(0x31, &id(kind)),
        ]));
    }
    attrs.push(seq(&[
        id(OID_MESSAGE_DIGEST),
        encode_der_tlv(0x31, &encode_der_tlv(4, digest)),
    ]));
    attrs.sort();
    encode_der_tlv(0x31, &attrs.concat())
}

fn sign_algorithm(hash: Digest, rsa: bool) -> Result<Algorithm, u32> {
    let oid = match (rsa, hash) {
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
    Algorithm::new(oid, if rsa { &[5, 0] } else { &[] })
}
fn rsa_algorithm() -> Vec<u8> {
    seq(&[id(OID_RSA_ENCRYPTION), vec![5, 0]])
}

unsafe fn make_signer(
    handle: usize,
    spec: u32,
    sid: Vec<u8>,
    hash: &Algorithm,
    auth: Vec<Vec<u8>>,
    mut extra: Vec<Vec<u8>>,
    kind: Option<&[u8]>,
    bytes: &[u8],
) -> Result<Vec<u8>, u32> {
    if hash.asymmetric() {
        return Err(BAD_ALG);
    }
    let alg = sign_algorithm(hash.digest, signing::public(handle, spec)?.rsa())?;
    let version = if sid.first() == Some(&0x80) { 3 } else { 1 };
    let mut fields = vec![num(version), sid, hash.der.clone()];
    let signature = if !auth.is_empty() || kind.is_some_and(|oid| oid != OID_DATA) {
        let mut attrs = signed_attributes(auth, kind, &hash.digest.hash(bytes));
        let signed = alg.sign(handle, spec, &attrs)?;
        attrs[0] = 0xa0;
        fields.push(attrs);
        signed
    } else {
        alg.sign(handle, spec, bytes)?
    };
    fields.push(if alg.rsa() { rsa_algorithm() } else { alg.der });
    fields.push(encode_der_tlv(4, &signature));
    if !extra.is_empty() {
        extra.sort();
        fields.push(encode_der_tlv(0xa1, &extra.concat()));
    }
    Ok(seq(&fields))
}

fn packet(
    kind: &[u8],
    content: Option<&[u8]>,
    mut certs: Vec<Vec<u8>>,
    mut crls: Vec<Vec<u8>>,
    mut hashes: Vec<Vec<u8>>,
    mut signers: Vec<Vec<u8>>,
    v3: bool,
    bare: bool,
) -> Vec<u8> {
    let mut encapsulated = vec![id(kind)];
    if let Some(data) = content {
        encapsulated.push(encode_der_tlv(0xa0, &encode_der_tlv(4, data)));
    }
    hashes.sort();
    hashes.dedup();
    let mut fields = vec![
        num(if v3 { 3 } else { 1 }),
        encode_der_tlv(0x31, &hashes.concat()),
        seq(&encapsulated),
    ];
    if !certs.is_empty() {
        certs.sort();
        fields.push(encode_der_tlv(0xa0, &certs.concat()));
    }
    if !crls.is_empty() {
        crls.sort();
        fields.push(encode_der_tlv(0xa1, &crls.concat()));
    }
    signers.sort();
    fields.push(encode_der_tlv(0x31, &signers.concat()));
    let signed = seq(&fields);
    if bare {
        signed
    } else {
        info(OID_SIGNED_DATA, &signed)
    }
}

unsafe fn collect_contexts(
    items: *const *const c_void,
    count: u32,
    crl: bool,
) -> Result<Vec<Vec<u8>>, u32> {
    if count as usize > MAX_COUNT || !guest_readable(items, count as usize) {
        return Err(INVALID);
    }
    let mut result = Vec::new();
    let mut budget = LIMIT;
    for i in 0..count as usize {
        let context = items.add(i).read_unaligned();
        let data = signature::subject_bytes(if crl { 3 } else { 2 }, context)?;
        budget = budget.checked_sub(data.len()).ok_or(INVALID)?;
        result.push(data.to_vec());
    }
    Ok(result)
}

unsafe fn sign(
    params: *const c_void,
    detached: bool,
    count: u32,
    values: *const *const u8,
    sizes: *const u32,
) -> Result<Vec<u8>, u32> {
    let params = params.cast::<SignParams>();
    if !guest_readable(params, 1) {
        return Err(INVALID);
    }
    let p = params.read_unaligned();
    if !matches!(p.size, 120 | 152)
        || p.encoding & 0xffff_0000 != PKCS_7_ASN_ENCODING
        || p.cert.is_null()
        || p.flags & !0x45 != 0
        || p.inner > 1
        || !p.aux.is_null()
    {
        return Err(INVALID);
    }
    if p.size == 152 {
        let extra = params.cast::<u8>().add(120);
        if !guest_readable(extra, 32)
            || extra.cast::<usize>().read_unaligned() != 0
            || extra.add(24).cast::<usize>().read_unaligned() != 0
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    if !detached && count > 1 {
        return Err(INVALID);
    }
    let bytes = gather(count, values, sizes)?;
    let hash = Algorithm::read(addr_of!(p.hash).cast())?;
    let provider = store::keys::for_signing(p.cert)?;
    let der = signature::certificate(p.cert)?;
    let sid = if p.flags & 4 != 0 {
        encode_der_tlv(0x80, &cert_subject_key_id(der).ok_or(INVALID)?)
    } else {
        let (issuer, serial) = cert_issuer_and_serial(der).ok_or(INVALID)?;
        seq(&[issuer.to_vec(), asn1::encode_der_uint_be(serial)])
    };
    let certs = collect_contexts(p.certs, p.cert_count, false)?;
    let crls = collect_contexts(p.crls, p.crl_count, true)?;
    let signer = make_signer(
        provider.handle,
        provider.spec,
        sid,
        &hash,
        attr_list(p.auth_count, p.auth)?,
        attr_list(p.unauth_count, p.unauth)?,
        Some(OID_DATA),
        &bytes,
    )?;
    Ok(packet(
        OID_DATA,
        (!detached).then_some(bytes.as_slice()),
        certs,
        crls,
        vec![hash.der],
        vec![signer],
        p.flags & 4 != 0,
        p.flags & 1 != 0,
    ))
}

pub unsafe extern "win64" fn CryptSignMessage(
    params: *const c_void,
    detached: BOOL,
    count: u32,
    values: *const *const u8,
    sizes: *const u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) {
        return crypt_error(INVALID);
    }
    match sign(params, detached != FALSE, count, values, sizes) {
        Ok(bytes) => store::write_bytes(&bytes, output, size),
        Err(e) => {
            size.write_unaligned(0);
            crypt_error(e)
        }
    }
}

struct Parsed<'a> {
    hash: Digest,
    attrs: Option<DerItem<'a>>,
    algorithm: &'a [u8],
    signature: &'a [u8],
}
fn signer_info(bytes: &[u8]) -> Result<Parsed<'_>, u32> {
    let (outer, []) = parse_der_item(bytes).ok_or(BAD_ENCODING)? else {
        return Err(BAD_ENCODING);
    };
    if outer.tag != 0x30 || !asn1::minimal_der_length(&outer) {
        return Err(BAD_ENCODING);
    }
    let fields = asn1::strict_der_children(outer.val, 7).ok_or(BAD_ENCODING)?;
    if fields.len() < 5 || fields[0].tag != 2 || !matches!(fields[1].tag, 0x30 | 0x80) {
        return Err(BAD_ENCODING);
    }
    let (hash, _) = parse_alg_id(fields[2]).ok_or(BAD_ALG)?;
    let hash = digest_from_oid(hash).ok_or(BAD_ALG)?;
    let attrs = fields.get(3).copied().filter(|v| v.tag == 0xa0);
    let pos = 3 + usize::from(attrs.is_some());
    let (alg, _) = parse_alg_id(fields[pos]).ok_or(BAD_ALG)?;
    let sig = fields
        .get(pos + 1)
        .filter(|v| v.tag == 4 && !v.val.is_empty())
        .ok_or(BAD_ENCODING)?;
    if fields.len() > pos + 3 || fields.get(pos + 2).is_some_and(|v| v.tag != 0xa1) {
        return Err(BAD_ENCODING);
    }
    Ok(Parsed {
        hash,
        attrs,
        algorithm: alg,
        signature: sig.val,
    })
}

fn counter_bytes(signer: &Parsed<'_>, data: &[u8]) -> Result<Vec<u8>, u32> {
    let Some(attrs) = signer.attrs else {
        return Ok(data.to_vec());
    };
    let mut found = false;
    for attr in asn1::strict_der_children(attrs.val, 128).ok_or(BAD_ENCODING)? {
        if attr.tag != 0x30 {
            return Err(BAD_ENCODING);
        }
        let parts = asn1::strict_der_children(attr.val, 2).ok_or(BAD_ENCODING)?;
        let [oid, set] = parts.as_slice() else {
            return Err(BAD_ENCODING);
        };
        if oid.tag != 6 || set.tag != 0x31 || oid.val == OID_CONTENT_TYPE {
            return Err(BAD_ENCODING);
        }
        if oid.val == OID_MESSAGE_DIGEST {
            let (value, []) = parse_der_item(set.val).ok_or(BAD_ENCODING)? else {
                return Err(BAD_ENCODING);
            };
            if found || value.tag != 4 || value.val != signer.hash.hash(data) {
                return Err(HASH_VALUE);
            }
            found = true;
        }
    }
    if !found {
        return Err(0x8009_1006);
    }
    Ok(encode_der_tlv(0x31, attrs.val))
}

unsafe fn countersignature(
    original: *const u8,
    n: u32,
    counter: *const u8,
    m: u32,
    kind: u32,
    issuer: *const c_void,
) -> Result<(), u32> {
    let signed = signer_info(signing::input(original, n)?)?;
    let counter = signer_info(signing::input(counter, m)?)?;
    let data = counter_bytes(&counter, signed.signature)?;
    let spki = signature::issuer_key(kind, issuer)?;
    let (key, []) = parse_der_item(&spki).ok_or(BAD_ENCODING)? else {
        return Err(BAD_ENCODING);
    };
    let rsa = counter.algorithm == OID_RSA_ENCRYPTION
        || counter.algorithm.starts_with(&OID_RSA_ENCRYPTION[..8]);
    let alg = sign_algorithm(counter.hash, rsa)?;
    let (alg, []) = parse_der_item(&alg.der).ok_or(BAD_ENCODING)? else {
        return Err(BAD_ENCODING);
    };
    let (oid, _) = parse_alg_id(alg).ok_or(BAD_ALG)?;
    if counter.algorithm != OID_RSA_ENCRYPTION && oid != counter.algorithm {
        return Err(BAD_ALG);
    }
    signature::Signed {
        tbs: &data,
        algorithm: alg.val,
        signature: counter.signature,
    }
    .verify(key.val, true)
}

pub unsafe extern "win64" fn CryptMsgVerifyCountersignatureEncoded(
    provider: usize,
    encoding: u32,
    original: *const u8,
    n: u32,
    counter: *const u8,
    m: u32,
    issuer: *const c_void,
) -> BOOL {
    let cert = issuer.cast::<CertInfo>();
    if !guest_readable(cert, 1) {
        return crypt_error(INVALID);
    }
    CryptMsgVerifyCountersignatureEncodedEx(
        provider,
        encoding,
        original,
        n,
        counter,
        m,
        1,
        addr_of!((*cert).subject_public_key_info).cast(),
        0,
        null(),
    )
}
pub unsafe extern "win64" fn CryptMsgVerifyCountersignatureEncodedEx(
    provider: usize,
    encoding: u32,
    original: *const u8,
    n: u32,
    counter: *const u8,
    m: u32,
    kind: u32,
    issuer: *const c_void,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    if provider != 0 || encoding & PKCS_7_ASN_ENCODING == 0 || !matches!(kind, 1..=3) {
        return crypt_error(INVALID);
    }
    if flags != 0 || !reserved.is_null() {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    }
    countersignature(original, n, counter, m, kind, issuer).map_or_else(crypt_error, |()| TRUE)
}

#[repr(C)]
struct EncryptParams {
    size: u32,
    encoding: u32,
    provider: usize,
    cipher: CryptAlgId,
    aux: *const c_void,
    flags: u32,
    inner: u32,
}
const _: () = assert!(size_of::<EncryptParams>() == 56);

fn cipher(oid: &[u8]) -> Result<(u32, usize, usize), u32> {
    match oid {
        OID_AES_128_CBC => Ok((K_CC_ALGORITHM_AES, 16, 16)),
        OID_AES_192_CBC => Ok((K_CC_ALGORITHM_AES, 24, 16)),
        OID_AES_256_CBC => Ok((K_CC_ALGORITHM_AES, 32, 16)),
        OID_3DES_CBC => Ok((K_CC_ALGORITHM_3DES, 24, 8)),
        _ => Err(BAD_ALG),
    }
}

unsafe fn recipients(
    count: u32,
    list: *const *const c_void,
    key: &[u8],
    ski: bool,
) -> Result<Vec<u8>, u32> {
    if count == 0 || count as usize > MAX_COUNT || !guest_readable(list, count as usize) {
        return Err(INVALID);
    }
    let mut fields = Vec::new();
    for i in 0..count as usize {
        let ctx = list.add(i).read_unaligned();
        let der = signature::certificate(ctx)?;
        let (issuer, serial) = cert_issuer_and_serial(der).ok_or(BAD_ENCODING)?;
        if issuer.len() > 65536 || serial.len() > 1024 {
            return Err(BAD_ENCODING);
        }
        let sid = if ski {
            encode_der_tlv(0x80, &cert_subject_key_id(der).ok_or(INVALID)?)
        } else {
            seq(&[issuer.to_vec(), asn1::encode_der_uint_be(serial)])
        };
        // Read the public components from the certificate's immutable DER,
        // independently of any private key or provider properties.
        let parts = parse_cert_der_parts(der).ok_or(BAD_ENCODING)?;
        let (oid, params) = parse_der_item(parts.spki_alg_inner).ok_or(BAD_ENCODING)?;
        if oid.tag != 6
            || oid.val != OID_RSA_ENCRYPTION
            || !matches!(params, [] | [5, 0])
            || parts.spki_key_bits.len() > 8192
        {
            return Err(BAD_ALG);
        }
        let public = wintrust::CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: c"1.2.840.113549.1.1.1".as_ptr().cast(),
                parameters: signing::blob(&[]),
            },
            public_key: wintrust::CryptBitBlob {
                cb_data: parts.spki_key_bits.len() as u32,
                pb_data: parts.spki_key_bits.as_ptr(),
                c_unused_bits: 0,
            },
        };
        let blob = super::super::decode::spki_to_capi_public_key_blob(addr_of!(public).cast())?;
        let (rsa, _, _) = crate::misc::bcrypt::RsaKey::from_capi_blob(&blob).ok_or(BAD_ALG)?;
        let wrapped = rsa.encrypt_pkcs1(key).map_err(|_| 0x8009_0005u32)?;
        fields.push(seq(&[
            num(if ski { 2 } else { 0 }),
            sid,
            rsa_algorithm(),
            encode_der_tlv(4, &wrapped),
        ]));
    }
    fields.sort();
    Ok(encode_der_tlv(0x31, &fields.concat()))
}

unsafe fn encrypt(
    params: *const c_void,
    count: u32,
    list: *const *const c_void,
    plain: &[u8],
) -> Result<Vec<u8>, u32> {
    let params = params.cast::<EncryptParams>();
    if !guest_readable(params, 1) {
        return Err(INVALID);
    }
    let p = params.read_unaligned();
    if p.size != 56
        || p.encoding & 0xffff_0000 != PKCS_7_ASN_ENCODING
        || p.flags & !5 != 0
        || p.inner > 1
        || !p.aux.is_null()
    {
        return Err(INVALID);
    }
    if !p.cipher.parameters.pb_data.is_null() && p.cipher.parameters.cb_data > 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let oid = oid::text_bounded(p.cipher.psz_obj_id, 256)?;
    let oid = std::str::from_utf8(&oid)
        .ok()
        .and_then(wintrust::encode_oid_str)
        .ok_or(BAD_ALG)?;
    let (cipher, key_len, iv_len) = cipher(&oid)?;
    let ski = p.flags & 4 != 0;
    let mut key = pfx::random::<32>()?;
    let iv = pfx::random::<16>()?;
    let content = pfx::encrypt_cbc(cipher, &key[..key_len], &iv[..iv_len], plain);
    let wrapped = recipients(count, list, &key[..key_len], ski);
    pfx::wipe(&mut key);
    let algorithm = seq(&[id(&oid), encode_der_tlv(4, &iv[..iv_len])]);
    let encrypted = seq(&[id(OID_DATA), algorithm, encode_der_tlv(0x80, &content?)]);
    let envelope = seq(&[num(if ski { 2 } else { 0 }), wrapped?, encrypted]);
    Ok(if p.flags & 1 != 0 {
        envelope
    } else {
        info(OID_ENVELOPED_DATA, &envelope)
    })
}

pub unsafe extern "win64" fn CryptEncryptMessage(
    params: *const c_void,
    count: u32,
    list: *const *const c_void,
    data: *const u8,
    len: u32,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) {
        return crypt_error(INVALID);
    }
    match signing::input(data, len).and_then(|plain| encrypt(params, count, list, plain)) {
        Ok(bytes) => store::write_bytes(&bytes, out, size),
        Err(e) => {
            size.write_unaligned(0);
            crypt_error(e)
        }
    }
}

#[repr(C)]
struct SignerEncode {
    size: u32,
    cert: *const CertInfo,
    provider: usize,
    spec: u32,
    hash: CryptAlgId,
    aux: *const c_void,
    auth_count: u32,
    auth: *const Attr,
    unauth_count: u32,
    unauth: *const Attr,
}
#[repr(C)]
struct SignedEncode {
    size: u32,
    count: u32,
    signers: *const SignerEncode,
    cert_count: u32,
    certs: *const CryptDataBlob,
    crl_count: u32,
    crls: *const CryptDataBlob,
}
const _: () = assert!(size_of::<SignerEncode>() == 96 && size_of::<SignedEncode>() == 48);

unsafe fn collect_blobs(ptr: *const CryptDataBlob, count: u32) -> Result<Vec<Vec<u8>>, u32> {
    if count as usize > MAX_COUNT || !guest_readable(ptr, count as usize) {
        return Err(INVALID);
    }
    let mut list = Vec::new();
    let mut remaining = LIMIT;
    for index in 0..count as usize {
        let b = ptr.add(index).read_unaligned();
        let bytes = signing::input(b.pb_data, b.cb_data)?;
        remaining = remaining.checked_sub(bytes.len()).ok_or(INVALID)?;
        if !matches!(parse_der_item(bytes),Some((v,[])) if v.tag==0x30) {
            return Err(BAD_ENCODING);
        }
        list.push(bytes.to_vec());
    }
    Ok(list)
}

unsafe fn signer_from_info(
    p: &SignerEncode,
    kind: Option<&[u8]>,
    bytes: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), u32> {
    if !p.aux.is_null() || !guest_readable(p.cert, 1) {
        return Err(INVALID);
    }
    let cert = p.cert.read_unaligned();
    let issuer = signing::input(cert.issuer.pb_data, cert.issuer.cb_data)?;
    let mut serial =
        signing::input(cert.serial_number.pb_data, cert.serial_number.cb_data)?.to_vec();
    if issuer.is_empty() || issuer.len() > 65536 || serial.is_empty() || serial.len() > 1024 {
        return Err(INVALID);
    }
    serial.reverse();
    let sid = seq(&[issuer.to_vec(), asn1::encode_der_uint_be(&serial)]);
    let hash = Algorithm::read(addr_of!(p.hash).cast())?;
    let signer = make_signer(
        p.provider,
        p.spec,
        sid,
        &hash,
        attr_list(p.auth_count, p.auth)?,
        attr_list(p.unauth_count, p.unauth)?,
        kind,
        bytes,
    )?;
    Ok((hash.der, signer))
}

unsafe fn encode_signers(
    count: u32,
    ptr: *const SignerEncode,
    kind: Option<&[u8]>,
    bytes: &[u8],
) -> Result<(Vec<Vec<u8>>, Vec<Vec<u8>>), u32> {
    let mut hashes = Vec::new();
    let mut signers = Vec::new();
    if count > 64 {
        return Err(INVALID);
    }
    if count != 0 {
        if !guest_readable(ptr, 1) {
            return Err(INVALID);
        }
        let stride = ptr.cast::<u32>().read_unaligned() as usize;
        if !matches!(stride, 96 | 168) || !guest_readable(ptr.cast::<u8>(), stride * count as usize)
        {
            return Err(INVALID);
        }
        let mut remaining = LIMIT;
        for i in 0..count as usize {
            let raw = ptr.cast::<u8>().add(i * stride);
            let signer = raw.cast::<SignerEncode>().read_unaligned();
            if signer.size as usize != stride {
                return Err(INVALID);
            }
            if stride == 168
                && (raw.add(96).cast::<u32>().read_unaligned() != 0
                    || raw.add(136).cast::<usize>().read_unaligned() != 0
                    || raw.add(160).cast::<usize>().read_unaligned() != 0)
            {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let (hash, signer) = signer_from_info(&signer, kind, bytes)?;
            remaining = remaining.checked_sub(signer.len()).ok_or(INVALID)?;
            hashes.push(hash);
            signers.push(signer);
        }
    }
    Ok((hashes, signers))
}

const CTL: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 10, 1];

unsafe fn sign_ctl(bytes: &[u8], params: *const c_void) -> Result<Vec<u8>, u32> {
    let p = params.cast::<SignedEncode>();
    if !guest_readable(p, 1) {
        return Err(INVALID);
    }
    let value = p.read_unaligned();
    if !matches!(value.size, 48 | 64) || !guest_readable(p.cast::<u8>(), value.size as usize) {
        return Err(INVALID);
    }
    if value.size == 64 && p.cast::<u8>().add(48).cast::<u32>().read_unaligned() != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let certs = collect_blobs(value.certs, value.cert_count)?;
    let crls = collect_blobs(value.crls, value.crl_count)?;
    let (hashes, signers) = encode_signers(value.count, value.signers, Some(CTL), bytes)?;
    Ok(packet(
        CTL,
        Some(bytes),
        certs,
        crls,
        hashes,
        signers,
        true,
        false,
    ))
}

pub unsafe extern "win64" fn CryptMsgSignCTL(
    encoding: u32,
    data: *const u8,
    len: u32,
    params: *const c_void,
    flags: u32,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) || flags != 0 || encoding & PKCS_7_ASN_ENCODING == 0 || len == 0 {
        return crypt_error(INVALID);
    }
    match signing::input(data, len).and_then(|bytes| sign_ctl(bytes, params)) {
        Ok(bytes) => store::write_bytes(&bytes, out, size),
        Err(e) => crypt_error(e),
    }
}

pub unsafe extern "win64" fn CryptMsgEncodeAndSignCTL(
    encoding: u32,
    ctl: *const c_void,
    params: *const c_void,
    flags: u32,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) || flags != 0 || encoding & PKCS_7_ASN_ENCODING == 0 {
        return crypt_error(INVALID);
    }
    match store::ctl::encode(ctl).and_then(|bytes| sign_ctl(&bytes, params)) {
        Ok(bytes) => store::write_bytes(&bytes, out, size),
        Err(e) => crypt_error(e),
    }
}

pub(in crate::misc::crypt32) unsafe fn encoded_attrs(
    count: u32,
    attrs: *const c_void,
) -> Result<Vec<u8>, u32> {
    let mut values = attr_list(count, attrs.cast())?;
    values.sort();
    Ok(encode_der_tlv(0x31, &values.concat()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wintrust::CertContext;

    #[test]
    fn countersignature_is_bound_to_the_original_encrypted_digest() {
        unsafe {
            let name = signing::blob(&[0x30, 0]);
            let cert = store::keys::CertCreateSelfSignCertificate(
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
            let provider = store::keys::for_signing(cert).unwrap();
            let hash = Algorithm::new("2.16.840.1.101.3.4.2.1", &[5, 0]).unwrap();
            let der = signature::certificate(cert).unwrap();
            let (issuer, serial) = cert_issuer_and_serial(der).unwrap();
            let sid = seq(&[issuer.to_vec(), asn1::encode_der_uint_be(serial)]);
            let mut signed = make_signer(
                provider.handle,
                provider.spec,
                sid.clone(),
                &hash,
                vec![],
                vec![],
                Some(OID_DATA),
                b"test",
            )
            .unwrap();
            let mut counter = make_signer(
                provider.handle,
                provider.spec,
                sid,
                &hash,
                vec![],
                vec![],
                None,
                signer_info(&signed).unwrap().signature,
            )
            .unwrap();
            let detail = cert.cast::<CertContext>().read_unaligned().p_cert_info;
            assert_eq!(
                CryptMsgVerifyCountersignatureEncoded(
                    0,
                    0x10001,
                    signed.as_ptr(),
                    signed.len() as u32,
                    counter.as_ptr(),
                    counter.len() as u32,
                    detail.cast()
                ),
                TRUE
            );
            let verify = |s: &[u8], c: &[u8]| {
                CryptMsgVerifyCountersignatureEncodedEx(
                    0,
                    0x10001,
                    s.as_ptr(),
                    s.len() as u32,
                    c.as_ptr(),
                    c.len() as u32,
                    2,
                    cert,
                    0,
                    null(),
                )
            };
            assert_eq!(verify(&signed, &counter), TRUE);
            *signed.last_mut().unwrap() ^= 0x80;
            assert_eq!(verify(&signed, &counter), FALSE);
            *signed.last_mut().unwrap() ^= 0x80;
            *counter.last_mut().unwrap() ^= 1;
            assert_eq!(verify(&signed, &counter), FALSE);
            assert_eq!(verify(&signed, &counter[1..]), FALSE);
            assert_eq!(store::cert_free_certificate_context_impl(cert), TRUE);
        }
    }

    #[test]
    fn detached_fragment_bounds_and_unaligned_sizes() {
        unsafe {
            let chunks = [b"start".as_ptr(), null(), b"end".as_ptr()];
            let mut sizes = [0xa5u8; 13];
            let ptr = sizes.as_mut_ptr().add(1).cast::<u32>();
            for (i, n) in [5u32, 0, 3].into_iter().enumerate() {
                ptr.add(i).write_unaligned(n);
            }
            assert_eq!(gather(3, chunks.as_ptr(), ptr).unwrap(), b"startend");
            ptr.add(1).write_unaligned(2);
            assert!(gather(3, chunks.as_ptr(), ptr).is_err());
            assert!(gather(u32::MAX, null(), null()).is_err());
            assert_eq!(sizes[0], 0xa5);
        }
    }

    #[test]
    fn verify_message_signature_with_key_validates_public_key_and_payload() {
        use crate::misc::wintrust::CertPublicKeyInfo;
        use crate::teb::last_error;
        unsafe {
            type VerifyKey = unsafe extern "win64" fn(
                *const c_void,
                *const c_void,
                *const u8,
                u32,
                *mut u8,
                *mut u32,
            ) -> BOOL;
            let _: VerifyKey = CryptVerifyMessageSignatureWithKey;
            assert!(crate::lookup("crypt32.dll", "CryptVerifyMessageSignatureWithKey").is_some());

            let name = signing::blob(&[0x30, 0]);
            let cert = store::keys::CertCreateSelfSignCertificate(
                0,
                addr_of!(name).cast(),
                0,
                null(),
                null(),
                null(),
                null(),
                null(),
            );
            let other = store::keys::CertCreateSelfSignCertificate(
                0,
                addr_of!(name).cast(),
                0,
                null(),
                null(),
                null(),
                null(),
                null(),
            );
            assert!(!cert.is_null() && !other.is_null());

            let hash_oid = b"2.16.840.1.101.3.4.2.1\0";
            let sign_para = SignParams {
                size: size_of::<SignParams>() as u32,
                encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                cert: cert.cast_const(),
                hash: CryptAlgId {
                    psz_obj_id: hash_oid.as_ptr(),
                    parameters: CryptDataBlob {
                        cb_data: 0,
                        pb_data: null(),
                    },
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
            let payload = b"offline-public-key-check";
            let chunks = [payload.as_ptr()];
            let chunk_sizes = [payload.len() as u32];
            let mut signed_len = 0u32;
            assert_eq!(
                CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    FALSE,
                    1,
                    chunks.as_ptr(),
                    chunk_sizes.as_ptr(),
                    null_mut(),
                    &mut signed_len,
                ),
                TRUE
            );
            let mut signed = vec![0u8; signed_len as usize];
            assert_eq!(
                CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    FALSE,
                    1,
                    chunks.as_ptr(),
                    chunk_sizes.as_ptr(),
                    signed.as_mut_ptr(),
                    &mut signed_len,
                ),
                TRUE
            );
            signed.truncate(signed_len as usize);

            let cert_info = cert.cast::<CertContext>().read_unaligned().p_cert_info;
            let other_info = other.cast::<CertContext>().read_unaligned().p_cert_info;
            let spki = addr_of!((*cert_info).subject_public_key_info).read_unaligned();
            let other_spki = addr_of!((*other_info).subject_public_key_info).read_unaligned();

            // Place CRYPT_KEY_VERIFY_MESSAGE_PARA, CERT_PUBLIC_KEY_INFO, and output size at odd offsets.
            let mut para_buf = [0x55u8; size_of::<KeyVerifyParams>() + 2];
            let para_ptr = para_buf.as_mut_ptr().add(1).cast::<KeyVerifyParams>();
            para_ptr.write_unaligned(KeyVerifyParams {
                cb_size: size_of::<KeyVerifyParams>() as u32,
                encoding: PKCS_7_ASN_ENCODING,
                provider: 0,
            });
            let mut spki_buf = [0x55u8; size_of::<CertPublicKeyInfo>() + 2];
            let spki_ptr = spki_buf.as_mut_ptr().add(1).cast::<CertPublicKeyInfo>();
            spki_ptr.write_unaligned(spki);

            let mut len_buf = [0x55u8; 6];
            let len_ptr = len_buf.as_mut_ptr().add(1).cast::<u32>();
            len_ptr.write_unaligned(0);

            // Sizing query.
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    len_ptr,
                ),
                TRUE
            );
            assert_eq!(len_ptr.read_unaligned(), payload.len() as u32);
            assert_eq!((len_buf[0], len_buf[5]), (0x55, 0x55));

            // Undersized buffer reports ERROR_MORE_DATA without modifying output buffer.
            let mut out_buf = vec![0xa5u8; payload.len() + 2];
            len_ptr.write_unaligned((payload.len() - 1) as u32);
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    out_buf.as_mut_ptr().add(1),
                    len_ptr,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_MORE_DATA);
            assert_eq!(len_ptr.read_unaligned(), payload.len() as u32);
            assert!(out_buf.iter().all(|&b| b == 0xa5));

            // Exact decode succeeds and leaves guard bytes untouched.
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    out_buf.as_mut_ptr().add(1),
                    len_ptr,
                ),
                TRUE
            );
            assert_eq!(&out_buf[1..1 + payload.len()], payload);
            assert_eq!((out_buf[0], out_buf[payload.len() + 1]), (0xa5, 0xa5));

            // Verify-only call with NULL pcbDecoded succeeds.
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                TRUE
            );

            // Wrong public key fails with NTE_BAD_SIGNATURE.
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    addr_of!(other_spki).cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), NTE_BAD_SIGNATURE);

            // Tampered message fails with NTE_BAD_SIGNATURE.
            let mut tampered = signed.clone();
            *tampered.last_mut().unwrap() ^= 1;
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    tampered.as_ptr(),
                    tampered.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), NTE_BAD_SIGNATURE);

            // Detached message is rejected.
            let mut det_len = 0u32;
            assert_eq!(
                CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    TRUE,
                    1,
                    chunks.as_ptr(),
                    chunk_sizes.as_ptr(),
                    null_mut(),
                    &mut det_len,
                ),
                TRUE
            );
            let mut detached = vec![0u8; det_len as usize];
            assert_eq!(
                CryptSignMessage(
                    addr_of!(sign_para).cast(),
                    TRUE,
                    1,
                    chunks.as_ptr(),
                    chunk_sizes.as_ptr(),
                    detached.as_mut_ptr(),
                    &mut det_len,
                ),
                TRUE
            );
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    detached.as_ptr(),
                    det_len,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), CRYPT_E_INVALID_MSG_TYPE);

            // Parameter validation.
            let bad_size = KeyVerifyParams {
                cb_size: 12,
                encoding: PKCS_7_ASN_ENCODING,
                provider: 0,
            };
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    addr_of!(bad_size).cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), INVALID);

            let bad_enc = KeyVerifyParams {
                cb_size: 16,
                encoding: X509_ASN_ENCODING,
                provider: 0,
            };
            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    addr_of!(bad_enc).cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), INVALID);

            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    null(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), INVALID);

            assert_eq!(
                CryptVerifyMessageSignatureWithKey(
                    para_ptr.cast(),
                    spki_ptr.cast(),
                    signed.as_ptr(),
                    signed.len() as u32,
                    out_buf.as_mut_ptr(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), INVALID);

            assert_eq!(store::cert_free_certificate_context_impl(cert), TRUE);
            assert_eq!(store::cert_free_certificate_context_impl(other), TRUE);
        }
    }
}
