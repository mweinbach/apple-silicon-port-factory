//! Offline CRL revocation checks. CertVerifyCRLRevocation is the low-level
//! serial lookup. CertVerifyRevocation additionally requires authenticated,
//! current, complete evidence from the caller's CRL store.
//! Wine 12.0-rc2 dlls/crypt32/{cert,crl,tests/cert,tests/crl}.c,
//! Copyright 2004-2006 Juan Lang, LGPL-2.1-or-later.

use super::asn1::{self, parse_der_item, strict_der_children, CertDerParts, DerItem};
use super::chain::{
    CRYPT_E_NO_REVOCATION_CHECK as NO_CHECK, CRYPT_E_REVOCATION_OFFLINE as OFFLINE,
};
use super::signature::{certificate, Signed};
use super::{crypt_error, guest_readable, guest_writable, lists, store};
use crate::misc::wintrust;
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, TRUE};
use std::ffi::c_void;
use std::ptr::null;

const REVOKED: u32 = 0x80092010;
const NO_DLL: u32 = 0x80092011;
const INVALID: u32 = E_INVALIDARG as u32;
const CHAIN: u32 = 1;

pub unsafe extern "win64" fn CertVerifyCRLRevocation(
    _encoding: u32,
    info: *const c_void,
    count: u32,
    crls: *const *const c_void,
) -> BOOL {
    if count > 65536 || !guest_readable(crls, count as usize) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    for i in 0..count as usize {
        match lists::certificate_entry(info.cast(), crls.add(i).read_unaligned()) {
            Ok(entry) if !entry.is_null() => return FALSE,
            Err(error) => return crypt_error(error),
            _ => {}
        }
    }
    TRUE
}

fn time(item: DerItem<'_>) -> Option<u64> {
    // Round-trip the timestamp to reject out-of-range days and noncanonical
    // calendar forms. A trailing Z and seconds are mandatory for these CRLs.
    if !matches!((item.tag, item.val.len()), (0x17, 13) | (0x18, 15))
        || item.val.last() != Some(&b'Z')
        || !item.val[..item.val.len() - 1]
            .iter()
            .all(u8::is_ascii_digit)
    {
        return None;
    }
    let value = wintrust::parse_asn1_time_filetime_raw(item.tag, item.val);
    (asn1::encode_der_filetime(value)? == item.raw).then_some(value)
}

fn positive_serial(item: DerItem<'_>) -> Option<&[u8]> {
    if item.tag != 2 || item.val.is_empty() || item.val.len() > 21 || item.val[0] & 0x80 != 0 {
        return None;
    }
    if item.val[0] == 0 && (item.val.len() == 1 || item.val[1] & 0x80 == 0) {
        return None;
    }
    Some(item.val)
}

fn extensions<'a>(
    seq: DerItem<'a>,
    mut visit: impl FnMut(&'a [u8], &'a [u8]) -> Option<()>,
) -> Option<()> {
    if seq.tag != 0x30 || seq.val.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    for ext in strict_der_children(seq.val, 128)? {
        if ext.tag != 0x30 {
            return None;
        }
        let fields = strict_der_children(ext.val, 3)?;
        // No critical extension is supported by this local full-CRL path.
        let [oid, value] = fields.as_slice() else {
            return None;
        };
        if !asn1::valid_der_oid(oid) || value.tag != 4 || !seen.insert(oid.val) {
            return None;
        }
        visit(oid.val, value.val)?;
    }
    Some(())
}

fn authorized(issuer: &CertDerParts<'_>) -> bool {
    for (oid, _, value) in &issuer.extensions {
        if *oid == [0x55, 0x1d, 15] {
            let Some((bits, [])) = parse_der_item(value) else {
                return false;
            };
            if bits.tag != 3 || bits.val.len() < 2 || bits.val[0] > 7 || bits.val[1] & 0x02 == 0 {
                return false;
            }
        }
    }
    true
}

fn valid_extensions(wrapper: DerItem<'_>, issuer: &CertDerParts<'_>) -> Option<()> {
    if wrapper.tag != 0xa0 {
        return None;
    }
    let (seq, []) = parse_der_item(wrapper.val)? else {
        return None;
    };
    extensions(seq, |oid, value| {
        match oid {
            // Delta, indirect, restricted and partitioned lists cannot give
            // complete coverage without additional evidence.
            [0x55, 0x1d, 27 | 28 | 46] => None,
            [0x55, 0x1d, 35] => {
                let (id, []) = parse_der_item(value)? else {
                    return None;
                };
                let items = strict_der_children(id.val, 1)?;
                let [key] = items.as_slice() else {
                    return None;
                };
                if id.tag != 0x30 || key.tag != 0x80 || key.val.is_empty() {
                    return None;
                }
                let ski = issuer
                    .extensions
                    .iter()
                    .find(|(id, _, _)| *id == [0x55, 0x1d, 14])?
                    .2;
                let (ski, []) = parse_der_item(ski)? else {
                    return None;
                };
                (ski.tag == 4 && ski.val == key.val).then_some(())
            }
            _ => Some(()),
        }
    })
}

// None means no usable proof. Some(None) means the supplied serial was
// absent from a verified full CRL. A matched serial carries a reason code.
fn check_list(
    der: &[u8],
    issuer: &CertDerParts<'_>,
    serial: &[u8],
    when: u64,
) -> Option<Option<u32>> {
    let signed = Signed::parse(der).ok()?;
    signed.verify(issuer.spki_inner, false).ok()?;
    let (tbs, []) = parse_der_item(signed.tbs)? else {
        return None;
    };
    if tbs.tag != 0x30 {
        return None;
    }
    let fields = strict_der_children(tbs.val, 7)?;
    let mut it = fields.into_iter().peekable();
    let versioned = it.peek()?.tag == 2;
    if versioned && it.next()?.val != [1] {
        return None;
    }
    let algorithm = it.next()?;
    let name = it.next()?;
    if algorithm.tag != 0x30
        || algorithm.val != signed.algorithm
        || name.tag != 0x30
        || name.val != issuer.subject_inner
    {
        return None;
    }
    let updated = time(it.next()?)?;
    let expires = time(it.next()?)?;
    if when < updated || when >= expires || expires <= updated {
        return None;
    }
    let mut matched = None;
    if it.peek().is_some_and(|item| item.tag == 0x30) {
        let entries = it.next()?;
        for entry in strict_der_children(entries.val, 65536)? {
            if entry.tag != 0x30 {
                return None;
            }
            let fields = strict_der_children(entry.val, 3)?;
            let number = positive_serial(*fields.first()?)?;
            let date = time(*fields.get(1)?)?;
            let mut reason = 0;
            if let Some(ext) = fields.get(2) {
                if !versioned {
                    return None;
                }
                extensions(*ext, |oid, value| {
                    if oid == [0x55, 0x1d, 29] {
                        return None;
                    } // indirect issuer
                    if oid == [0x55, 0x1d, 21] {
                        let [0x0a, 1, code] = value else {
                            return None;
                        };
                        if !matches!(code, 0..=6 | 9 | 10) {
                            return None;
                        }
                        reason = u32::from(*code);
                    }
                    Some(())
                })?;
            }
            if number == serial && date <= when {
                matched = Some(reason);
            }
        }
    }
    if let Some(wrapper) = it.next() {
        if !versioned {
            return None;
        }
        valid_extensions(wrapper, issuer)?;
    }
    if it.next().is_some() {
        return None;
    }
    Some(matched)
}

struct Parameters {
    issuer: *const c_void,
    additional: Vec<Vec<u8>>,
    crls: Vec<Vec<u8>>,
    when: u64,
}

impl Parameters {
    unsafe fn read(ptr: *const u8) -> Result<Self, u32> {
        let mut result = Parameters {
            issuer: null(),
            additional: Vec::new(),
            crls: Vec::new(),
            when: crate::types::now_filetime(),
        };
        if ptr.is_null() {
            return Ok(result);
        }
        if !guest_readable(ptr, 48) {
            return Err(INVALID);
        }
        let size = ptr.cast::<u32>().read_unaligned() as usize;
        if !(48..=96).contains(&size) || !guest_readable(ptr, size) {
            return Err(INVALID);
        }
        result.issuer = ptr.add(8).cast::<*const c_void>().read_unaligned();
        let count = ptr.add(16).cast::<u32>().read_unaligned() as usize;
        let stores = ptr.add(24).cast::<*const *mut c_void>().read_unaligned();
        let crl_store = ptr.add(32).cast::<usize>().read_unaligned();
        let time = ptr.add(40).cast::<*const u64>().read_unaligned();
        if !time.is_null() {
            if !guest_readable(time, 1) {
                return Err(INVALID);
            }
            result.when = time.read_unaligned();
        }
        if size >= 56 && ptr.add(52).cast::<u32>().read_unaligned() != 0
            || size >= 80 && ptr.add(72).cast::<usize>().read_unaligned() != 0
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if count > 64 || !guest_readable(stores, count) {
            return Err(INVALID);
        }
        if crl_store != 0 {
            result.crls = lists::crl_bytes(crl_store)?;
            let mut total = 0usize;
            for i in 0..count {
                let store = stores.add(i).read_unaligned();
                for der in store::store_certs_der(store) {
                    total = total.saturating_add(der.len());
                    if total > 32 * 1024 * 1024 || result.additional.len() >= 4096 {
                        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                    }
                    result.additional.push(der);
                }
            }
        }
        Ok(result)
    }

    unsafe fn verify(
        &self,
        target: *const c_void,
        chain_parent: *const c_void,
    ) -> Result<(), (u32, u32)> {
        let der = certificate(target).map_err(|e| (e, 0))?;
        let subject = asn1::parse_cert_der_parts(der).ok_or((INVALID, 0))?;
        let (tbs, []) = parse_der_item(subject.tbs_raw).ok_or((INVALID, 0))? else {
            return Err((INVALID, 0));
        };
        let fields = strict_der_children(tbs.val, 16).ok_or((INVALID, 0))?;
        let offset = usize::from(fields.first().is_some_and(|x| x.tag == 0xa0));
        let serial = fields
            .get(offset)
            .copied()
            .and_then(positive_serial)
            .ok_or((INVALID, 0))?;
        if self.crls.is_empty() {
            let offline = subject
                .extensions
                .iter()
                .any(|(oid, _, _)| *oid == [0x55, 0x1d, 31]);
            return Err((if offline { OFFLINE } else { NO_CHECK }, 0));
        }
        let parent = if !chain_parent.is_null() {
            chain_parent
        } else {
            self.issuer
        };
        let explicit = if parent.is_null() {
            None
        } else {
            Some(certificate(parent).map_err(|e| (e, 0))?)
        };
        let signed = Signed::parse(der).map_err(|e| (e, 0))?;
        let mut verified = false;
        for issuer_der in explicit
            .into_iter()
            .chain(self.additional.iter().map(Vec::as_slice))
        {
            let Some(issuer) = asn1::parse_cert_der_parts(issuer_der) else {
                continue;
            };
            if subject.issuer_inner != issuer.subject_inner
                || !authorized(&issuer)
                || signed.verify(issuer.spki_inner, false).is_err()
            {
                continue;
            }
            for crl in &self.crls {
                match check_list(crl, &issuer, serial, self.when) {
                    Some(Some(reason)) => return Err((REVOKED, reason)),
                    Some(None) => verified = true,
                    None => {}
                }
            }
        }
        if verified {
            Ok(())
        } else {
            Err((OFFLINE, 0))
        }
    }
}

pub unsafe extern "win64" fn CertVerifyRevocation(
    encoding: u32,
    kind: u32,
    count: u32,
    contexts: *const *const c_void,
    flags: u32,
    parameters: *const u8,
    status: *mut u32,
) -> BOOL {
    if !guest_readable(status, 1) {
        return crypt_error(INVALID);
    }
    let size = status.read_unaligned();
    if !matches!(size, 16 | 24) || !guest_writable(status, (size / 4) as usize) {
        return crypt_error(INVALID);
    }
    if count == 0 {
        return TRUE;
    }
    if encoding & asn1::X509_ASN_ENCODING == 0 || kind != 1 {
        return crypt_error(NO_DLL);
    }
    if count > 1024 || !guest_readable(contexts, count as usize) {
        return crypt_error(INVALID);
    }
    let report = |index: u32, error: u32, reason: u32| {
        status.add(1).write_unaligned(index);
        status.add(2).write_unaligned(error);
        status.add(3).write_unaligned(reason);
        if size == 24 {
            status.add(4).write_unaligned(0);
            status.add(5).write_unaligned(0);
        }
        if error == 0 {
            TRUE
        } else {
            crypt_error(error)
        }
    };
    if flags & !7 != 0 {
        return report(0, NO_CHECK, 0);
    }
    let params = match Parameters::read(parameters) {
        Ok(params) => params,
        Err(error) => return report(0, error, 0),
    };
    for i in 0..count as usize {
        let subject = contexts.add(i).read_unaligned();
        let issuer = if flags & CHAIN != 0 && i + 1 < count as usize {
            contexts.add(i + 1).read_unaligned()
        } else {
            null()
        };
        if let Err((error, reason)) = params.verify(subject, issuer) {
            return report(i as u32, error, reason);
        }
    }
    report(0, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::super::{
        CertAddEncodedCRLToStore, CertCloseStore, CertCreateCertificateContext,
        CertFreeCertificateContext, CertOpenStore,
    };
    use super::*;
    use crate::misc::secur32::tests::{TEST_LEAF_DER, TEST_LEAF_KEY_PKCS8_DER};
    use asn1::encode_der_tlv as tlv;
    use std::ptr::null_mut;

    fn name(label: &[u8]) -> Vec<u8> {
        let attr = [tlv(6, &[0x55, 4, 3]), tlv(12, label)].concat();
        tlv(0x30, &tlv(0x31, &tlv(0x30, &attr)))
    }

    // Build fresh signed objects using the existing offline Schannel test
    // key. No certificate store is consulted to determine test outcomes.
    fn algorithm() -> Vec<u8> {
        tlv(0x30, &[6, 3, 0x2b, 0x65, 0x70])
    }

    fn sign(fields: &[u8]) -> Vec<u8> {
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(TEST_LEAF_KEY_PKCS8_DER.to_vec().into());
        let key = crate::net_tls::crypto_provider()
            .key_provider
            .load_private_key(key)
            .unwrap();
        let signer = key
            .choose_scheme(&[rustls::SignatureScheme::ED25519])
            .unwrap();
        let tbs = tlv(0x30, fields);
        let mut signature = vec![0];
        signature.extend(signer.sign(&tbs).unwrap());
        tlv(0x30, &[tbs, algorithm(), tlv(3, &signature)].concat())
    }

    fn cert(serial: u8, subject: &[u8]) -> Vec<u8> {
        let public = asn1::parse_cert_der_parts(TEST_LEAF_DER)
            .unwrap()
            .spki_inner;
        sign(
            &[
                tlv(2, &[serial]),
                algorithm(),
                name(b"Issuer"),
                tlv(
                    0x30,
                    &[tlv(0x17, b"200101000000Z"), tlv(0x17, b"400101000000Z")].concat(),
                ),
                name(subject),
                tlv(0x30, public),
            ]
            .concat(),
        )
    }

    fn crl(serial: u8) -> Vec<u8> {
        let reason = tlv(
            0x30,
            &[tlv(6, &[0x55, 0x1d, 21]), tlv(4, &[0x0a, 1, 1])].concat(),
        );
        let entry = tlv(
            0x30,
            &[
                tlv(2, &[serial]),
                tlv(0x17, b"220101000000Z"),
                tlv(0x30, &reason),
            ]
            .concat(),
        );
        sign(
            &[
                tlv(2, &[1]),
                algorithm(),
                name(b"Issuer"),
                tlv(0x17, b"230101000000Z"),
                tlv(0x17, b"350101000000Z"),
                tlv(0x30, &entry),
            ]
            .concat(),
        )
    }

    #[test]
    fn local_revocation_requires_a_current_signed_complete_crl() {
        unsafe {
            let issuer_der = cert(1, b"Issuer");
            let issuer =
                CertCreateCertificateContext(1, issuer_der.as_ptr(), issuer_der.len() as u32);
            let leaf_der = cert(2, b"Subject");
            let leaf = CertCreateCertificateContext(1, leaf_der.as_ptr(), leaf_der.len() as u32);
            assert!(!issuer.is_null() && !leaf.is_null());
            let contexts = [leaf.cast_const()];
            let mut params = [0u8; 49];
            let p = params.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(48);
            p.add(8).cast::<*mut c_void>().write_unaligned(issuer);
            let when = wintrust::parse_asn1_time_filetime_raw(0x17, b"260101000000Z");
            p.add(40).cast::<*const u64>().write_unaligned(&when);
            let mut raw = [0x51u8; 26];
            let status = raw.as_mut_ptr().add(1).cast::<u32>();
            status.write_unaligned(12);
            assert_eq!(
                CertVerifyRevocation(0, 0, 0, null(), 0, null(), status),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            status.write_unaligned(24);
            assert_eq!(
                CertVerifyRevocation(0, 0, 0, null(), 0, null(), status),
                TRUE
            );
            assert_eq!(
                CertVerifyRevocation(1, 1, 1, contexts.as_ptr(), 2, p, status),
                FALSE
            );
            assert_eq!(status.add(2).read_unaligned(), NO_CHECK);
            let mut forged = crl(3);
            *forged.last_mut().unwrap() ^= 1;
            for (blob, error, reason) in
                [(crl(3), 0, 0), (crl(2), REVOKED, 1), (forged, OFFLINE, 0)]
            {
                let store = CertOpenStore(2usize as *const u8, 0, 0, 0, null());
                assert_ne!(store, null_mut());
                assert_eq!(
                    CertAddEncodedCRLToStore(
                        store,
                        1,
                        blob.as_ptr(),
                        blob.len() as u32,
                        1,
                        null_mut()
                    ),
                    TRUE
                );
                p.add(32).cast::<*mut c_void>().write_unaligned(store);
                assert_eq!(
                    CertVerifyRevocation(1, 1, 1, contexts.as_ptr(), 2, p, status),
                    BOOL::from(error == 0)
                );
                assert_eq!(status.add(2).read_unaligned(), error);
                assert_eq!(status.add(3).read_unaligned(), reason);
                let late = wintrust::parse_asn1_time_filetime_raw(0x17, b"360101000000Z");
                p.add(40).cast::<*const u64>().write_unaligned(&late);
                assert_eq!(
                    CertVerifyRevocation(1, 1, 1, contexts.as_ptr(), 2, p, status),
                    FALSE
                );
                assert_eq!(status.add(2).read_unaligned(), OFFLINE);
                p.add(40).cast::<*const u64>().write_unaligned(&when);
                assert_eq!(CertCloseStore(store, 0), TRUE);
            }
            assert_eq!((raw[0], raw[25]), (0x51, 0x51));
            assert_eq!(CertFreeCertificateContext(leaf), TRUE);
            assert_eq!(CertFreeCertificateContext(issuer), TRUE);
        }
    }
}
