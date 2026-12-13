//! Shared CryptQueryObject dispatch. Adapted from Wine 12.0-rc2
//! dlls/crypt32/object.c and tests/object.c, Copyright 2007-2008 Juan Lang,
//! LGPL-2.1-or-later, and the output contracts in include/wincrypt.h.
//! Recognition does not verify signatures, create trust or load providers.

mod file;
mod objects;

use super::super::{asn1, crypt_error, pkcs};
use super::*;
use std::ptr::null_mut;

const CTL: u32 = 2;
const CRL: u32 = 3;
const SERIALIZED_STORE: u32 = 4;
const SERIALIZED_CERT: u32 = 5;
const SERIALIZED_CTL: u32 = 6;
const SERIALIZED_CRL: u32 = 7;
const UNSIGNED: u32 = 9;
const BASE64: u32 = 2;
const BOTH: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;

struct MemoryStore(*mut c_void);

impl MemoryStore {
    unsafe fn new() -> Option<Self> {
        let handle = cert_open_store_impl(CERT_STORE_PROV_MEMORY as *const u8, std::ptr::null());
        (!handle.is_null()).then_some(Self(handle))
    }

    unsafe fn deliver(mut self, out: *mut *mut c_void) {
        if !out.is_null() {
            out.write_unaligned(self.0);
            self.0 = null_mut();
        }
    }
}

impl Drop for MemoryStore {
    fn drop(&mut self) {
        if !self.0.is_null() {
            cert_close_store_impl(self.0);
        }
    }
}

// All optional output slots are checked and the handles cleared by the
// common CryptQueryObject entry before any parsing or ownership transfers.
pub(super) struct Query {
    pub(super) wanted: u32,
    pub(super) encoding: *mut u32,
    pub(super) content: *mut u32,
    pub(super) format: *mut u32,
    pub(super) store: *mut *mut c_void,
    pub(super) message: *mut *mut c_void,
    pub(super) context: *mut *mut c_void,
}

impl Query {
    fn wants(&self, content: u32) -> bool {
        self.wanted & (1 << content) != 0
    }

    unsafe fn report(&self, encoding: u32, content: u32, format: u32) {
        for (out, value) in [
            (self.encoding, encoding),
            (self.content, content),
            (self.format, format),
        ] {
            if !out.is_null() {
                out.write_unaligned(value);
            }
        }
    }

    unsafe fn context(&self, bytes: &[u8], dest: *mut c_void) -> Option<u32> {
        if self.wants(CERT_QUERY_CONTENT_CERT)
            && add_der_to_store(dest, bytes, CERT_STORE_ADD_ALWAYS, self.context) != FALSE
        {
            return Some(CERT_QUERY_CONTENT_CERT);
        }
        for (kind, content) in [(lists::Kind::Crl, CRL), (lists::Kind::Ctl, CTL)] {
            if self.wants(content)
                && lists::add_encoded(
                    kind,
                    dest,
                    X509_ASN_ENCODING,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    CERT_STORE_ADD_ALWAYS,
                    self.context,
                ) != FALSE
            {
                return Some(content);
            }
        }
        None
    }

    unsafe fn serialized(&self, bytes: &[u8], dest: *mut c_void) -> Option<u32> {
        if let Some(stream) = bytes.strip_prefix(serialize::HEADER) {
            return (self.wants(SERIALIZED_STORE) && serialize::load_store(dest, stream).is_ok())
                .then_some(SERIALIZED_STORE);
        }
        // CERT_STORE_CONTEXT and CERT_QUERY_CONTENT number CRLs and CTLs
        // in opposite order. Apply the requested mask before inserting.
        let mut mask = 0;
        for (kind, content) in [
            (serialize::Kind::Certificate, SERIALIZED_CERT),
            (serialize::Kind::Crl, SERIALIZED_CRL),
            (serialize::Kind::Ctl, SERIALIZED_CTL),
        ] {
            if self.wants(content) {
                mask |= 1 << kind as u32;
            }
        }
        if mask == 0 {
            return None;
        }
        let mut kind = 0;
        if serialize::add_element(
            dest,
            bytes.as_ptr(),
            bytes.len() as u32,
            CERT_STORE_ADD_ALWAYS,
            0,
            mask,
            &mut kind,
            self.context,
        ) == FALSE
        {
            return None;
        }
        match kind {
            1 => Some(SERIALIZED_CERT),
            2 => Some(SERIALIZED_CRL),
            3 => Some(SERIALIZED_CTL),
            _ => None,
        }
    }

    unsafe fn contexts(&self, bytes: &[u8], format: u32) -> Option<()> {
        let raw = bytes.first() == Some(&0x30)
            && self.wanted & ((1 << CERT_QUERY_CONTENT_CERT) | (1 << CRL) | (1 << CTL)) != 0;
        let serialized = format == CERT_QUERY_FORMAT_BINARY
            && self.wanted & 0xf0 != 0
            && (bytes.starts_with(serialize::HEADER)
                || bytes.get(4..8) == Some(1u32.to_le_bytes().as_slice()));
        if !raw && !serialized {
            return None;
        }
        let store = MemoryStore::new()?;
        let found = if raw && matches!(asn1::parse_der_item(bytes), Some((_, []))) {
            self.context(bytes, store.0)
        } else {
            None
        };
        let content = match found {
            Some(content) => content,
            None if serialized => self.serialized(bytes, store.0)?,
            None => return None,
        };
        store.deliver(self.store);
        self.report(X509_ASN_ENCODING, content, format);
        Some(())
    }

    unsafe fn signed(&self, bytes: &[u8], format: u32) -> Option<()> {
        if !self.wants(CERT_QUERY_CONTENT_PKCS7_SIGNED)
            && !self.wants(CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED)
        {
            return None;
        }
        let parsed = wintrust::parse_pkcs7_or_pe_authenticode(bytes)?;
        self.deliver_signed(bytes, format, parsed)
    }

    unsafe fn deliver_signed(
        &self,
        bytes: &[u8],
        format: u32,
        parsed: ParsedPkcs7Info,
    ) -> Option<()> {
        let content = if parsed.embedded_in_pe {
            if format != CERT_QUERY_FORMAT_BINARY {
                return None;
            }
            CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED
        } else {
            CERT_QUERY_CONTENT_PKCS7_SIGNED
        };
        if !self.wants(content) {
            return None;
        }
        if !self.store.is_null() {
            let store = MemoryStore::new()?;
            if !parsed.embedded_in_pe && parsed.signers.is_empty() {
                // Public bundles can contain CRLs as well as certificates.
                if bundle::load(store.0, bytes) != Some(true) {
                    return None;
                }
            } else {
                for der in &parsed.certs_der {
                    if add_der_to_store(store.0, der, CERT_STORE_ADD_ALWAYS, null_mut()) == FALSE {
                        return None;
                    }
                }
            }
            store.deliver(self.store);
        }
        if !self.message.is_null() {
            self.message
                .write_unaligned(MSGS.insert(parsed) as *mut c_void);
        }
        self.report(BOTH, content, format);
        Some(())
    }

    unsafe fn unsigned(&self, bytes: &[u8], format: u32) -> Option<()> {
        if !self.wants(UNSIGNED) {
            return None;
        }
        // The explicit Data decoder accepts already-decoded byte strings.
        // Recognition requires a complete OCTET STRING or Data ContentInfo.
        let previous = match bytes.first()? {
            4 | 0x24 => pkcs::CMSG_DATA,
            0x30 => 0,
            _ => return None,
        };
        pkcs::data::decode_content(bytes, 1 << pkcs::CMSG_DATA, previous).ok()?;
        if !self.message.is_null() {
            let handle = pkcs::crypt_msg_open_to_decode_impl(
                BOTH,
                0,
                pkcs::CMSG_DATA,
                0,
                null_mut(),
                null_mut(),
            );
            if handle.is_null() {
                return None;
            }
            if pkcs::crypt_msg_update_impl(handle, bytes.as_ptr(), bytes.len() as u32, TRUE)
                == FALSE
            {
                crypt_msg_close_impl(handle);
                return None;
            }
            self.message.write_unaligned(handle);
        }
        self.report(BOTH, UNSIGNED, format);
        Some(())
    }

    unsafe fn recognize(&self, bytes: &[u8], format: u32, wide: bool) -> bool {
        if let Some(content) = objects::classify(bytes, self.wanted) {
            self.report(X509_ASN_ENCODING, content, format);
            return true;
        }
        // Wine tries standalone certificates and lists before classifying
        // a CTL as its surrounding SignedData message. Wide Base64 is only
        // recognized by the message decoder (tests/object.c).
        (!wide && self.contexts(bytes, format).is_some())
            || self.signed(bytes, format).is_some()
            || self.unsigned(bytes, format).is_some()
    }

    pub(super) unsafe fn blob(&self, input: *const c_void, formats: u32) -> BOOL {
        let Some(bytes) = asn1::read_blob_slice(input) else {
            return crypt_error(E_INVALIDARG as u32);
        };
        if let Some(result) = self.envelope(bytes.len(), formats, |offset, target| {
            target.copy_from_slice(&bytes[offset..offset + target.len()]);
            Ok(())
        }) {
            return result;
        }
        self.bytes(bytes, formats)
    }

    unsafe fn bytes(&self, bytes: &[u8], formats: u32) -> BOOL {
        if formats & CERT_QUERY_FORMAT_FLAG_BINARY != 0
            && self.recognize(bytes, CERT_QUERY_FORMAT_BINARY, false)
        {
            return TRUE;
        }
        if formats & (1 << BASE64) != 0 {
            if let Some((decoded, wide)) = base64(bytes) {
                if self.recognize(&decoded, BASE64, wide) {
                    return TRUE;
                }
            }
        }
        crypt_error(CRYPT_E_NO_MATCH)
    }
}

fn base64(bytes: &[u8]) -> Option<(Vec<u8>, bool)> {
    let wide = bytes.get(1) == Some(&0);
    let narrow;
    let data = if wide {
        if bytes.len() % 2 != 0 || bytes.chunks_exact(2).any(|pair| pair[1] != 0) {
            return None;
        }
        narrow = bytes.iter().step_by(2).copied().collect::<Vec<_>>();
        &narrow[..]
    } else {
        bytes
    };
    let text = std::str::from_utf8(data)
        .ok()?
        .trim_end_matches('\0')
        .trim_ascii();
    let data = if text.starts_with("-----BEGIN ") {
        let (_, label, body) = asn1::extract_pem_body_with_label(text)?;
        match label {
            "CERTIFICATE"
            | "CERTIFICATE REQUEST"
            | "NEW CERTIFICATE REQUEST"
            | "X509 CERTIFICATE"
            | "X509 CRL"
            | "CTL"
            | "PKCS7"
            | "PKCS #7 SIGNED DATA"
            | "CMS" => body,
            _ => return None,
        }
    } else {
        text
    };
    let decoded = asn1::decode_b64_bytes_ext(data, false, false)?;
    (!decoded.is_empty()).then_some((decoded, wide))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{tests::test_vectors::CATALOG_CTL_SIGNED_DER, CryptQueryObject};

    fn inventory() -> (usize, usize, usize, usize, usize) {
        let (stores, certs, lists) = {
            let state = STORE_STATE.lock().unwrap();
            (state.stores.len(), state.certs.len(), state.lists.len())
        };
        (stores, certs, lists, MSGS.len(), pkcs::live_message_count())
    }

    #[test]
    fn probing_a_blob_keeps_no_implicit_store_or_message_references() {
        unsafe {
            let mut serialized = serialize::HEADER.to_vec();
            for _ in 0..2 {
                serialized.extend_from_slice(&34u32.to_le_bytes());
                serialized.extend_from_slice(&1u32.to_le_bytes());
                serialized.extend_from_slice(&(CATALOG_CTL_SIGNED_DER.len() as u32).to_le_bytes());
                serialized.extend_from_slice(CATALOG_CTL_SIGNED_DER);
            }
            serialized.extend_from_slice(&[0; 12]);
            let query = |bytes: &[u8], wanted| {
                let input = CryptDataBlob {
                    cb_data: bytes.len() as u32,
                    pb_data: bytes.as_ptr(),
                };
                CryptQueryObject(
                    CERT_QUERY_OBJECT_BLOB,
                    std::ptr::addr_of!(input).cast(),
                    wanted,
                    CERT_QUERY_FORMAT_FLAG_BINARY,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            let original = inventory();
            for _ in 0..3 {
                assert_eq!(query(CATALOG_CTL_SIGNED_DER, 1 << CTL), TRUE);
                assert_eq!(query(&serialized, 1 << SERIALIZED_STORE), TRUE);
                assert_eq!(query(&serialized, 1 << SERIALIZED_CTL), FALSE);
                assert_eq!(inventory(), original);
            }
            // The first valid CTL was already inserted before the second failed.
            let second = serialize::HEADER.len() + 24 + CATALOG_CTL_SIGNED_DER.len();
            serialized[second] = 0x31;
            assert_eq!(query(&serialized, 1 << SERIALIZED_STORE), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_NO_MATCH);
            assert_eq!(inventory(), original);
        }
    }
}
