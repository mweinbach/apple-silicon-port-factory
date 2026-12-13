//! In-memory PKCS #7 certificate bundles. The source selection follows Wine
//! 12.0-rc2 dlls/crypt32/serialize.c (CRYPT_SavePKCSToMem), Copyright
//! 2004-2007 Juan Lang, LGPL-2.1-or-later. Encode a full ContentInfo using
//! the no-signer form of SignedData from RFC 5652 sections 5.1 and 5.2.
//! Only X.509 certificates and CRLs are carried. There is no message payload,
//! CTL, context property, signature creation, or identity verification.

use super::super::asn1::{der_item_children, parse_der_item};
use super::super::pkcs::data::header;
use super::*;

const SIGNED_DATA: &[u8] = &[6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 2];
const PREFIX: &[u8] = &[
    2, 1, 1, // SignedData version 1
    0x31, 0, // digestAlgorithms
    0x30, 11, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 1, // id-data, absent eContent
];
const SIGNERS: &[u8] = &[0x31, 0];
const LARGE: u32 = 0x8009_3104; // CRYPT_E_ASN1_LARGE

// SET OF elements must be in lexicographic order of their DER encodings.
fn set(tag: u8, elements: &mut [&[u8]]) -> Result<(Vec<u8>, usize), u32> {
    if elements.is_empty() {
        return Ok((Vec::new(), 0));
    }
    // Match the limit in asn1::der_item_children used on re-open.
    if elements.len() > 4096 {
        return Err(LARGE);
    }
    let mut len = 0usize;
    for der in elements.iter() {
        let Some((item, [])) = parse_der_item(der) else {
            return Err(err::ERROR_INVALID_DATA);
        };
        if item.tag != 0x30 {
            return Err(err::ERROR_INVALID_DATA);
        }
        len = len.checked_add(der.len()).ok_or(LARGE)?;
    }
    let head = header(tag, len)?;
    let total = len + head.len();
    elements.sort_unstable();
    Ok((head, total))
}

fn build(mut certificates: Vec<&[u8]>, mut crls: Vec<&[u8]>) -> Result<Vec<u8>, u32> {
    let (cert_header, cert_len) = set(0xa0, &mut certificates)?;
    let (crl_header, crl_len) = set(0xa1, &mut crls)?;
    let body_len = PREFIX.len() + cert_len + crl_len + SIGNERS.len();
    let body = header(0x30, body_len)?;
    let wrapper = header(0xa0, body.len() + body_len)?;
    let content_len = SIGNED_DATA.len() + wrapper.len() + body.len() + body_len;
    let mut out = header(0x30, content_len)?;
    if content_len + out.len() > u32::MAX as usize {
        return Err(LARGE);
    }
    out.try_reserve_exact(content_len)
        .map_err(|_| err::ERROR_OUTOFMEMORY)?;
    out.extend_from_slice(SIGNED_DATA);
    out.extend_from_slice(&wrapper);
    out.extend_from_slice(&body);
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(&cert_header);
    for der in certificates {
        out.extend_from_slice(der);
    }
    out.extend_from_slice(&crl_header);
    for der in crls {
        out.extend_from_slice(der);
    }
    out.extend_from_slice(SIGNERS);
    Ok(out)
}

pub(super) fn encode(handle: usize) -> Result<Vec<u8>, u32> {
    let state = STORE_STATE.lock().unwrap();
    let (keys, archived) =
        store_all_cert_handles_locked(&state, handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let mut certificates = Vec::new();
    for key in keys {
        let cert = state.certs.get(&key).ok_or(err::ERROR_INVALID_HANDLE)?;
        if archived || !cert.properties.contains_key(&CERT_ARCHIVED_PROP_ID) {
            certificates.push(cert.owned.raw_der());
        }
    }
    let mut crls = Vec::new();
    for key in lists::store_handles(&state, handle)? {
        let entry = state.lists.get(&key).ok_or(err::ERROR_INVALID_HANDLE)?;
        if entry.data.kind() == lists::Kind::Crl {
            crls.push(entry.data.der.as_ref());
        }
    }
    build(certificates, crls)
}

// All callers own an empty memory store and close it on failure, including
// when an invalid later record follows a valid certificate.
unsafe fn insert_sets(store: *mut c_void, mut fields: &[u8]) -> bool {
    for tag in [0xa0, 0xa1] {
        if fields.first() != Some(&tag) {
            continue;
        }
        let Some((set, rest)) = parse_der_item(fields) else {
            return false;
        };
        fields = rest;
        let Some(records) = der_item_children(set.val) else {
            return false;
        };
        for record in records {
            if record.tag != 0x30 {
                return false;
            }
            let added = if tag == 0xa0 {
                add_der_to_store(
                    store,
                    record.raw,
                    CERT_STORE_ADD_ALWAYS,
                    std::ptr::null_mut(),
                )
            } else {
                lists::add_encoded(
                    lists::Kind::Crl,
                    store,
                    X509_ASN_ENCODING,
                    record.raw.as_ptr(),
                    record.raw.len() as u32,
                    CERT_STORE_ADD_ALWAYS,
                    std::ptr::null_mut(),
                )
            };
            if added == FALSE {
                return false;
            }
        }
    }
    fields.is_empty()
}

/// A non-PKCS #7 input falls through to the other store providers. Use the
/// existing signed-message parser for messages outside the no-signer form.
pub(super) unsafe fn load(store: *mut c_void, bytes: &[u8]) -> Option<bool> {
    let (outer, trailing) = parse_der_item(bytes)?;
    if outer.tag != 0x30 {
        return None;
    }
    let content = outer.val.strip_prefix(SIGNED_DATA)?;
    let (wrapper, more) = parse_der_item(content)?;
    let (body, extra) = parse_der_item(wrapper.val)?;
    if wrapper.tag != 0xa0
        || body.tag != 0x30
        || !trailing.is_empty()
        || !more.is_empty()
        || !extra.is_empty()
    {
        return Some(false);
    }
    if let Some(fields) = body
        .val
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(SIGNERS))
    {
        return Some(insert_sets(store, fields));
    }
    let parsed = wintrust::parse_standalone_pkcs7_info(bytes)?;
    Some(parsed.certs_der.iter().all(|der| {
        add_der_to_store(store, der, CERT_STORE_ADD_ALWAYS, std::ptr::null_mut()) != FALSE
    }))
}
