//! WTHelperCertFindIssuerCertificate, documented at
//! https://learn.microsoft.com/windows/win32/seccrypto/wthelpercertfindissuercertificate
//! Matching an issuer in a caller-supplied store does not validate its chain.
//! Inspect the signed DER, not pointers or confidence flags in a CERT_INFO.

use super::*;
use crate::misc::wintrust::{
    parse_strict_asn1_utc_filetime, parse_x509_cert, strip_der_int_sign, ParsedCert,
};

const NO_MATCH: u32 = 0x8009_2004; // CRYPT_E_NOT_FOUND
const EXPIRED: u32 = 0x800b_0101; // CERT_E_EXPIRED
const NOT_NESTED: u32 = 0x800b_0102; // CERT_E_VALIDITYPERIODNESTING
const BAD_SIGNATURE: u32 = 0x8009_6004; // TRUST_E_CERT_SIGNATURE
const HIGHEST: u32 = 0x1111_1000; // CERT_CONFIDENCE_HIGHEST

struct Identity<'a> {
    certificate: ParsedCert<'a>,
    authority: Option<Authority<'a>>,
    subject_key: Option<&'a [u8]>,
}

struct Authority<'a> {
    key: Option<&'a [u8]>,
    issuer: &'a [u8],
    serial: &'a [u8],
}

fn authority(bytes: &[u8], v2: bool) -> Result<Option<Authority<'_>>> {
    let mut fields = crate::misc::wintrust::asn1::Fields(sequence(bytes)?);
    let key = fields.optional(0x80)?;
    let name = fields.optional(0xa1)?;
    let serial = fields.optional(0x82)?;
    fields.finish()?;
    if key.is_some_and(<[u8]>::is_empty) {
        return Err(INVALID);
    }
    let (issuer, serial) = match (name, serial) {
        (Some(name), Some(serial)) if !serial.is_empty() && serial[0] & 0x80 == 0 => (name, serial),
        // A key-only AKI can be valid in a chain, but is insufficient for
        // this particular helper, which requires issuer and serial.
        (None, None) if key.is_some() => return Ok(None),
        _ => return Err(INVALID),
    };
    let issuer = if v2 {
        let entries = der_children_bounded(issuer, 128).ok_or(INVALID)?;
        let mut directories = entries.iter().filter(|v| v.tag == 0xa4);
        let first = directories.next().ok_or(INVALID)?.val;
        if directories.next().is_some() {
            return Err(INVALID);
        }
        first
    } else {
        issuer
    };
    sequence(issuer)?;
    Ok(Some(Authority {
        key,
        issuer,
        serial,
    }))
}

fn identity(der: &[u8]) -> Result<Identity<'_>> {
    let (outer, rest) = parse_der_elem(der).ok_or(INVALID)?;
    if !rest.is_empty() {
        return Err(INVALID);
    }
    let certificate = parse_x509_cert(outer).ok_or(INVALID)?;
    let fields = der_children_bounded(outer.val, 3).ok_or(INVALID)?;
    let tbs = der_children_bounded(sequence(certificate.tbs_raw)?, 16).ok_or(INVALID)?;
    let start = usize::from(tbs.first().is_some_and(|e| e.tag == 0xa0));
    if tbs.get(start + 1).ok_or(INVALID)?.raw != fields[1].raw
        || certificate.serial_val.is_empty()
        || certificate.serial_val[0] & 0x80 != 0
    {
        return Err(INVALID);
    }
    let times = der_children_bounded(sequence(tbs.get(start + 3).ok_or(INVALID)?.raw)?, 2)
        .ok_or(INVALID)?;
    if times.len() != 2
        || parse_strict_asn1_utc_filetime(times[0]) != Some(certificate.not_before)
        || parse_strict_asn1_utc_filetime(times[1]) != Some(certificate.not_after)
        || certificate.not_before > certificate.not_after
    {
        return Err(INVALID);
    }
    let mut result = Identity {
        certificate,
        authority: None,
        subject_key: None,
    };
    let mut extensions = tbs.iter().skip(start + 6).filter(|e| e.tag == 0xa3);
    let Some(explicit) = extensions.next() else {
        return Ok(result);
    };
    if extensions.next().is_some() {
        return Err(INVALID);
    }
    let mut seen_authority = false;
    for extension in der_children_bounded(sequence(explicit.val)?, 256).ok_or(INVALID)? {
        let mut fields = crate::misc::wintrust::asn1::Fields(sequence(extension.raw)?);
        let oid = fields.tagged(6)?;
        fields.optional(1)?;
        let value = fields.tagged(4)?;
        fields.finish()?;
        match oid {
            [0x55, 0x1d, 1 | 35] => {
                if seen_authority {
                    return Err(INVALID);
                }
                seen_authority = true;
                result.authority = authority(value, oid[2] == 35)?;
            }
            [0x55, 0x1d, 14] => {
                let (value, tail) = parse_der_elem(value).ok_or(INVALID)?;
                if value.tag != 4
                    || value.val.is_empty()
                    || !tail.is_empty()
                    || result.subject_key.is_some()
                {
                    return Err(INVALID);
                }
                result.subject_key = Some(value.val);
            }
            _ => (),
        }
    }
    Ok(result)
}

fn matches(child: &Identity<'_>, id: &Authority<'_>, candidate: &[u8]) -> Result<()> {
    let parent = identity(candidate).map_err(|_| NO_MATCH)?;
    let issuer = &parent.certificate;
    let subject = &child.certificate;
    if issuer.subject_raw != subject.issuer_raw
        || issuer.issuer_raw != id.issuer
        || strip_der_int_sign(issuer.serial_val) != strip_der_int_sign(id.serial)
    {
        return Err(NO_MATCH);
    }
    if let Some(key) = id.key {
        let good = if let Some(ski) = parent.subject_key {
            ski == key
        } else {
            !issuer.spki_key_bytes.is_empty()
                && crate::misc::wintrust::Digest::Sha1.hash(issuer.spki_key_bytes) == key
        };
        if !good {
            return Err(NO_MATCH);
        }
    }
    if issuer.not_before > subject.not_before || issuer.not_after < subject.not_after {
        return Err(NOT_NESTED);
    }
    if !crypt32::verify_cert_signed_by_der(subject.raw_der, candidate) {
        return Err(BAD_SIGNATURE);
    }
    Ok(())
}

unsafe fn search(subject: Guest, stores: Guest, count: usize, time: u64) -> Result<*mut c_void> {
    let der = cert_der(subject)?;
    let child = identity(&der)?;
    if !(child.certificate.not_before..=child.certificate.not_after).contains(&time) {
        return Err(EXPIRED);
    }
    let id = child.authority.as_ref().ok_or(NO_MATCH)?;
    let mut error = NO_MATCH;
    let mut remaining = 4096usize;
    for i in 0..count {
        let store = stores.pointer(8 * i)?;
        let mut candidate = null_mut();
        loop {
            // CertEnumCertificatesInStore consumes the previous reference.
            // A successful match transfers its live reference to the caller.
            candidate = crypt32::CertEnumCertificatesInStore(store.ptr(), candidate);
            if candidate.is_null() {
                break;
            }
            if remaining == 0 {
                crypt32::CertFreeCertificateContext(candidate);
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            remaining -= 1;
            let Ok(value) = cert_der(Guest::new(candidate)) else {
                continue;
            };
            match matches(&child, id, &value) {
                Ok(()) => return Ok(candidate),
                Err(NO_MATCH) => (),
                Err(status) => error = status,
            }
        }
    }
    Err(error)
}

pub unsafe extern "win64" fn WTHelperCertFindIssuerCertificate(
    context: *const c_void,
    count: u32,
    stores: *const *mut c_void,
    time: *const c_void,
    encoding: u32,
    confidence: *mut u32,
    error: *mut u32,
) -> *mut c_void {
    let status = Guest::new(error);
    let stores = Guest::new(stores);
    let flags = Guest::new(confidence);
    let time = Guest::new(time).read::<8>(0);
    if !(1..=64).contains(&count)
        || !matches!(encoding, 1 | 0x10001)
        || context.is_null()
        || stores.span(count as usize * 8, false).is_err()
        || status.span(4, true).is_err()
        || (!confidence.is_null() && flags.span(4, true).is_err())
        || time.is_err()
    {
        set_last_error(INVALID);
        return null_mut();
    }
    let found = search(
        Guest::new(context),
        stores,
        count as usize,
        u64::from_le_bytes(time.unwrap()),
    );
    let code = found.as_ref().err().copied().unwrap_or(0);
    if status.put_u32(0, code).is_err()
        || (!confidence.is_null()
            && flags
                .put_u32(0, if found.is_ok() { HIGHEST } else { 0 })
                .is_err())
    {
        if let Ok(ctx) = found {
            crypt32::CertFreeCertificateContext(ctx);
        }
        set_last_error(INVALID);
        return null_mut();
    }
    set_last_error(code);
    found.unwrap_or(null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::secur32::tests::TEST_LEAF_DER;

    // Synthetic public P-256 certificate with an issuer+serial AKI. Generated
    // once with OpenSSL req -x509 and authorityKeyIdentifier=keyid:always,issuer:always.
    // The fixture never enters a trust store. Tests select a time inside its
    // encoded validity period and require no private key or local certificates.
    const PUBLIC: &[u8] = &[
        0x30, 0x82, 0x01, 0xa5, 0x30, 0x82, 0x01, 0x4b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x04,
        0x01, 0x00, 0x20, 0x03, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03,
        0x02, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
        0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
        0x72, 0x30, 0x1e, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x31, 0x33, 0x31, 0x36, 0x30, 0x39,
        0x30, 0x39, 0x5a, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x32, 0x31, 0x31, 0x36, 0x30, 0x39,
        0x30, 0x39, 0x5a, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c,
        0x11, 0x4c, 0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73,
        0x75, 0x65, 0x72, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
        0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
        0x7b, 0x2e, 0x22, 0xb4, 0x5d, 0x88, 0x31, 0xf4, 0x27, 0x9f, 0xb0, 0x39, 0x57, 0x0b, 0x17,
        0xcf, 0xa7, 0x0e, 0x7c, 0xb4, 0x7c, 0x3c, 0x1d, 0xf1, 0x78, 0xc5, 0x2b, 0xe5, 0x9a, 0x61,
        0xaa, 0xa2, 0x8e, 0x47, 0x77, 0xe9, 0xdd, 0x6f, 0xb1, 0xd1, 0xea, 0x78, 0x2e, 0x46, 0x46,
        0xb4, 0xcc, 0x4e, 0x1d, 0xfe, 0x98, 0x77, 0x42, 0x48, 0x73, 0x3c, 0xe4, 0xc2, 0xa6, 0x53,
        0x53, 0xe2, 0xb6, 0xa3, 0xa3, 0x7b, 0x30, 0x79, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e,
        0x04, 0x16, 0x04, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc, 0xc3, 0xc3, 0xc8,
        0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0x30, 0x47, 0x06, 0x03, 0x55, 0x1d,
        0x23, 0x04, 0x40, 0x30, 0x3e, 0x80, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc,
        0xc3, 0xc3, 0xc8, 0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0xa1, 0x20, 0xa4,
        0x1e, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
        0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
        0x72, 0x82, 0x04, 0x01, 0x00, 0x20, 0x03, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01,
        0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x5f, 0xe8,
        0x58, 0x42, 0xb0, 0x7a, 0x33, 0x06, 0x48, 0xad, 0x78, 0x27, 0xb7, 0xd7, 0xbc, 0x3e, 0xee,
        0x1b, 0xb3, 0x1a, 0x47, 0x66, 0xae, 0x78, 0x25, 0x62, 0x44, 0x73, 0xac, 0x72, 0x56, 0x91,
        0x02, 0x21, 0x00, 0xf4, 0xa5, 0xef, 0x03, 0x8b, 0xfd, 0x8a, 0x9e, 0xa9, 0xc5, 0xd3, 0xbf,
        0x1f, 0x14, 0xf3, 0x57, 0x5e, 0x01, 0xd2, 0x3b, 0x79, 0x3c, 0x08, 0xac, 0xb3, 0xb6, 0xbc,
        0x1f, 0x5f, 0x6d, 0x04, 0x3d,
    ];

    #[test]
    fn search_transfers_one_reference_and_checks_issuer_signature_time_and_aki() {
        unsafe {
            let store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());
            let mut context = null_mut();
            assert_eq!(
                crypt32::CertAddEncodedCertificateToStore(
                    store,
                    1,
                    PUBLIC.as_ptr(),
                    PUBLIC.len() as u32,
                    4,
                    &mut context
                ),
                1
            );
            assert!(!context.is_null());
            let parsed = identity(PUBLIC).unwrap();
            let mut unaligned = [0xcdu8; 10];
            let time = parsed.certificate.not_before + 1;
            unaligned[1..9].copy_from_slice(&time.to_le_bytes());
            let mut confidence = [0x45u8; 6];
            let flags = confidence.as_mut_ptr().add(1).cast();
            let mut error = u32::MAX;
            let found = WTHelperCertFindIssuerCertificate(
                context,
                1,
                &store,
                unaligned.as_ptr().add(1).cast(),
                0x10001,
                flags,
                &mut error,
            );
            assert!(!found.is_null(), "status = {error:#x}");
            assert_eq!(error, 0);
            assert_eq!(cert_der(Guest::new(found)).unwrap(), PUBLIC);
            assert_eq!(flags.read_unaligned(), HIGHEST);
            assert_eq!((confidence[0], confidence[5]), (0x45, 0x45));
            assert_eq!(crypt32::CertFreeCertificateContext(found), 1);
            let earlier = time - 2;
            assert!(WTHelperCertFindIssuerCertificate(
                context,
                1,
                &store,
                (&earlier as *const u64).cast(),
                1,
                flags,
                &mut error
            )
            .is_null());
            assert_eq!(error, EXPIRED);
            assert_eq!(flags.read_unaligned(), 0);
            let mut damaged = PUBLIC.to_vec();
            *damaged.last_mut().unwrap() ^= 1;
            let bad =
                crypt32::CertCreateCertificateContext(1, damaged.as_ptr(), damaged.len() as u32);
            assert!(!bad.is_null());
            assert!(WTHelperCertFindIssuerCertificate(
                bad,
                1,
                &store,
                (&time as *const u64).cast(),
                1,
                null_mut(),
                &mut error
            )
            .is_null());
            assert_eq!(error, BAD_SIGNATURE);
            assert_eq!(crypt32::CertFreeCertificateContext(bad), 1);
            assert!(identity(TEST_LEAF_DER).unwrap().authority.is_none());
            error = u32::MAX;
            assert!(WTHelperCertFindIssuerCertificate(
                context,
                65,
                &store,
                (&time as *const u64).cast(),
                1,
                null_mut(),
                &mut error
            )
            .is_null());
            assert_eq!(error, u32::MAX);
            assert_eq!(crypt32::CertFreeCertificateContext(context), 1);
            assert_eq!(crypt32::CertCloseStore(store, 0), 1);
        }
    }

    #[test]
    fn malformed_dates_do_not_normalize_into_valid_issuer_windows() {
        for raw in [
            b"230229123456Z".as_slice(),
            b"241131123456Z",
            "1é0101000000Z".as_bytes(),
        ] {
            let item = crate::misc::wintrust::DerElem {
                tag: 0x17,
                raw,
                val: raw,
            };
            assert!(parse_strict_asn1_utc_filetime(item).is_none());
        }
    }
}
