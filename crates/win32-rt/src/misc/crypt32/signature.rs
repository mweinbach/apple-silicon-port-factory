//! Verify signed X.509 data without making chain or trust decisions.
//! Dispatch and error precedence modeled on Wine 12.0-rc2
//! dlls/crypt32/{cert,tests/cert}.c, Copyright 2004-2006 Juan Lang,
//! LGPL-2.1-or-later. Algorithms use the existing TLS and CNG providers.

use super::{asn1, crypt_error, guest_readable, oid, store};
use crate::misc::bcrypt::{Digest, RsaPublicKey};
use crate::misc::wintrust::{
    CertChainContext, CertContext, CertInfo, CertPublicKeyInfo, CryptDataBlob,
};
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, TRUE};
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};

const BAD_SIGNATURE: u32 = 0x8009_0006;
const BAD_ALGORITHM: u32 = 0x8009_0008;
const EOD: u32 = 0x8009_3102;
const CORRUPT: u32 = 0x8009_3103;
const BAD_TAG: u32 = 0x8009_310b;
const ACCESS_VIOLATION: u32 = 0xc000_0005;
const INVALID: u32 = E_INVALIDARG as u32;
const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct Signed<'a> {
    pub(super) tbs: &'a [u8],
    pub(super) algorithm: &'a [u8],
    pub(super) signature: &'a [u8],
}

fn one_sequence(der: &[u8]) -> Result<&[u8], u32> {
    let (seq, rest) = asn1::parse_der_item(der).ok_or(EOD)?;
    if seq.tag != 0x30 {
        return Err(BAD_TAG);
    }
    if !rest.is_empty() || !asn1::minimal_der_length(&seq) {
        return Err(CORRUPT);
    }
    Ok(seq.val)
}

fn algorithm(der: &[u8]) -> Result<(&[u8], &[u8]), u32> {
    let fields = asn1::strict_der_children(der, 2).ok_or(CORRUPT)?;
    let first = fields
        .first()
        .filter(|o| asn1::valid_der_oid(o))
        .ok_or(CORRUPT)?;
    Ok((first.val, fields.get(1).map_or(&[][..], |p| p.raw)))
}

impl<'a> Signed<'a> {
    pub(super) fn parse(der: &'a [u8]) -> Result<Self, u32> {
        let fields = asn1::strict_der_children(one_sequence(der)?, 3).ok_or(CORRUPT)?;
        let [tbs, alg, sig] = fields.as_slice() else {
            return Err(CORRUPT);
        };
        if alg.tag != 0x30 || sig.tag != 0x03 {
            return Err(BAD_TAG);
        }
        if sig.val.len() < 2 || sig.val[0] != 0 {
            return Err(CORRUPT);
        }
        algorithm(alg.val)?;
        Ok(Self {
            tbs: tbs.raw,
            algorithm: alg.val,
            signature: &sig.val[1..],
        })
    }

    // The issuer's SubjectPublicKeyInfo is the content of its DER SEQUENCE.
    // Revocation evidence must verify with the TLS provider. Only the
    // standalone CryptoAPI signature operation uses the legacy RSA fallback.
    pub(super) fn verify(&self, spki: &[u8], legacy: bool) -> Result<(), u32> {
        let parts = asn1::strict_der_children(spki, 2).ok_or(CORRUPT)?;
        let [alg, bits] = parts.as_slice() else {
            return Err(CORRUPT);
        };
        if alg.tag != 0x30 || bits.tag != 3 || bits.val.len() < 2 || bits.val[0] != 0 {
            return Err(CORRUPT);
        }
        let key = &bits.val[1..];
        let (oid, params) = algorithm(alg.val)?;
        let (signature_oid, signature_params) = algorithm(self.algorithm)?;
        let mut supported = false;
        let provider = crate::net_tls::crypto_provider();
        for verifier in provider.signature_verification_algorithms.all {
            if verifier.public_key_alg_id().as_ref() == alg.val
                && verifier.signature_alg_id().as_ref() == self.algorithm
            {
                supported = true;
                if verifier
                    .verify_signature(key, self.tbs, self.signature)
                    .is_ok()
                {
                    return Ok(());
                }
            }
        }
        // RSA PKCS#1 v1.5 often omits AlgorithmIdentifier's NULL parameter.
        // CryptoAPI callers also request the matching RSA signature OID on
        // CryptExportPublicKeyInfoEx. Never reinterpret PSS or other keys.
        if legacy
            && (oid == RSA || oid == signature_oid)
            && matches!(params, [] | [5, 0])
            && matches!(signature_params, [] | [5, 0])
            && signature_oid.len() == RSA.len()
            && signature_oid[..8] == RSA[..8]
        {
            let digest = match signature_oid[8] {
                4 => Digest::Md5,
                5 => Digest::Sha1,
                11 => Digest::Sha256,
                12 => Digest::Sha384,
                13 => Digest::Sha512,
                _ => return Err(BAD_ALGORITHM),
            };
            let numbers = asn1::strict_der_children(one_sequence(key)?, 2).ok_or(CORRUPT)?;
            let [n, e] = numbers.as_slice() else {
                return Err(CORRUPT);
            };
            if n.tag != 2 || e.tag != 2 || n.val.len() > 2049 || e.val.len() > 9 {
                return Err(CORRUPT);
            }
            let public = RsaPublicKey::from_asn1_integers(n.val, e.val).ok_or(CORRUPT)?;
            if public.verify_pkcs1(Some(digest), &digest.hash(self.tbs), self.signature) {
                return Ok(());
            }
            supported = true;
        }
        Err(if supported {
            BAD_SIGNATURE
        } else {
            BAD_ALGORITHM
        })
    }

    fn hash_only(&self) -> Result<(), u32> {
        let (oid, params) = algorithm(self.algorithm)?;
        if !matches!(params, [] | [5, 0]) {
            return Err(INVALID);
        }
        let digest = match oid {
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1] => Digest::Sha256,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2] => Digest::Sha384,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3] => Digest::Sha512,
            _ => return Err(INVALID),
        };
        if digest.hash(self.tbs) == self.signature {
            Ok(())
        } else {
            Err(BAD_SIGNATURE)
        }
    }
}

unsafe fn encoded<'a>(ptr: *const u8, len: u32) -> Result<&'a [u8], u32> {
    if len == 0 {
        return Err(EOD);
    }
    if len as usize > LIMIT {
        return Err(0x8009_3104);
    }
    if !guest_readable(ptr, len as usize) {
        return Err(ACCESS_VIOLATION);
    }
    Ok(std::slice::from_raw_parts(ptr, len as usize))
}

pub(super) unsafe fn certificate<'a>(context: *const c_void) -> Result<&'a [u8], u32> {
    let cert = context.cast::<CertContext>();
    if !guest_readable(cert, 1) {
        return Err(INVALID);
    }
    let cert = cert.read_unaligned();
    encoded(cert.pb_cert_encoded, cert.cb_cert_encoded)
}

pub(super) unsafe fn subject_bytes<'a>(kind: u32, subject: *const c_void) -> Result<&'a [u8], u32> {
    match kind {
        1 if guest_readable(subject.cast::<CryptDataBlob>(), 1) => {
            let blob = subject.cast::<CryptDataBlob>().read_unaligned();
            encoded(blob.pb_data, blob.cb_data)
        }
        2 => certificate(subject),
        3 if guest_readable(subject.cast::<store::CrlContext>(), 1) => {
            let crl = subject.cast::<store::CrlContext>().read_unaligned();
            encoded(crl.pb_crl_encoded, crl.cb_crl_encoded)
        }
        4 => Err(err::ERROR_NOT_SUPPORTED), // OCSP_BASIC_SIGNED_RESPONSE_INFO
        _ => Err(INVALID),
    }
}

pub(super) unsafe fn chain_cert(
    chain: *const CertChainContext,
    path: usize,
    index: usize,
) -> Result<*const CertContext, u32> {
    if !guest_readable(chain, 1) {
        return Err(INVALID);
    }
    let chain = chain.read_unaligned();
    if path >= chain.c_chain as usize
        || chain.c_chain > 128
        || !guest_readable(chain.rgp_chain, chain.c_chain as usize)
    {
        return Err(INVALID);
    }
    let simple = chain.rgp_chain.add(path).read_unaligned();
    if !guest_readable(simple, 1) {
        return Err(INVALID);
    }
    let simple = simple.read_unaligned();
    if index >= simple.c_element as usize
        || simple.c_element > 1024
        || !guest_readable(simple.rgp_element, simple.c_element as usize)
    {
        return Err(INVALID);
    }
    let element = simple.rgp_element.add(index).read_unaligned();
    if !guest_readable(element, 1) {
        return Err(INVALID);
    }
    Ok(addr_of!((*element).p_cert_context).read_unaligned())
}

pub(super) unsafe fn issuer_key(kind: u32, issuer: *const c_void) -> Result<Vec<u8>, u32> {
    let key = match kind {
        1 => issuer.cast::<CertPublicKeyInfo>(),
        2 | 3 => {
            let cert = if kind == 2 {
                issuer.cast::<CertContext>()
            } else {
                chain_cert(issuer.cast(), 0, 0)?
            };
            if !guest_readable(cert, 1) {
                return Err(INVALID);
            }
            let info: *const CertInfo = addr_of!((*cert).p_cert_info).read_unaligned();
            if !guest_readable(info, 1) {
                return Err(INVALID);
            }
            addr_of!((*info).subject_public_key_info)
        }
        _ => return Err(INVALID),
    };
    if !guest_readable(key, 1) {
        return Err(INVALID);
    }
    let k = key.read_unaligned();
    if k.algorithm.parameters.cb_data > 65536
        || k.public_key.cb_data > 65536
        || k.public_key.c_unused_bits != 0
        || oid::text_bounded(k.algorithm.psz_obj_id, 256).is_err()
    {
        return Err(INVALID);
    }
    asn1::encode_spki_for_hash(key.cast()).ok_or(INVALID)
}

pub unsafe extern "win64" fn CryptVerifyCertificateSignatureEx(
    provider: usize,
    encoding: u32,
    subject_kind: u32,
    subject: *const c_void,
    issuer_kind: u32,
    issuer: *const c_void,
    flags: u32,
    extra: *mut c_void,
) -> BOOL {
    let result = (|| {
        if !matches!(subject_kind, 1..=4) {
            return Err(INVALID);
        }
        if encoding & asn1::X509_ASN_ENCODING == 0 {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        if flags & !1 != 0 || !extra.is_null() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let signed = Signed::parse(subject_bytes(subject_kind, subject)?)?;
        if issuer_kind == 4 && issuer.is_null() && subject_kind == 1 {
            // Explicit hash-only BLOB verification is not a certificate
            // signature and must never be used by revocation or trust paths.
            return signed.hash_only();
        }
        let spki = issuer_key(issuer_kind, issuer)?;
        if provider != 0 {
            let mut size = 0;
            if crate::advapi32::CryptGetProvParam(provider, 16, null_mut(), &mut size, 0) == FALSE {
                return Err(crate::teb::last_error());
            }
        }
        signed.verify(one_sequence(&spki)?, true)
    })();
    result.map_or_else(crypt_error, |()| TRUE)
}

pub unsafe extern "win64" fn CryptVerifyCertificateSignature(
    provider: usize,
    encoding: u32,
    data: *const u8,
    len: u32,
    key: *const c_void,
) -> BOOL {
    let blob = CryptDataBlob {
        cb_data: len,
        pb_data: data,
    };
    CryptVerifyCertificateSignatureEx(
        provider,
        encoding,
        1,
        (&blob as *const CryptDataBlob).cast(),
        1,
        key,
        0,
        null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{CertCreateCertificateContext, CertFreeCertificateContext};
    use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER};
    use std::ptr::null;

    #[test]
    fn verifies_der_and_context_and_rejects_wrong_key_changed_signature_or_trailing_bytes() {
        unsafe {
            let ca =
                CertCreateCertificateContext(1, TEST_CA_DER.as_ptr(), TEST_CA_DER.len() as u32);
            let leaf =
                CertCreateCertificateContext(1, TEST_LEAF_DER.as_ptr(), TEST_LEAF_DER.len() as u32);
            assert!(!ca.is_null() && !leaf.is_null());
            let info = ca.cast::<CertContext>().read_unaligned().p_cert_info;
            let key = addr_of!((*info).subject_public_key_info).cast();
            let check = |der: &[u8]| {
                CryptVerifyCertificateSignature(0, 1, der.as_ptr(), der.len() as u32, key)
            };
            assert_eq!(check(TEST_LEAF_DER), TRUE);
            assert_eq!(
                CryptVerifyCertificateSignatureEx(0, 1, 2, leaf, 2, ca, 0, null_mut()),
                TRUE
            );
            assert_eq!(
                CryptVerifyCertificateSignatureEx(0, 1, 2, leaf, 2, leaf, 0, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), BAD_SIGNATURE);
            let mut der = TEST_LEAF_DER.to_vec();
            *der.last_mut().unwrap() ^= 1;
            assert_eq!(check(&der), FALSE);
            assert_eq!(crate::teb::last_error(), BAD_SIGNATURE);
            *der.last_mut().unwrap() ^= 1;
            der.push(0);
            assert_eq!(check(&der), FALSE);
            assert_eq!(crate::teb::last_error(), CORRUPT);
            assert_eq!(
                CryptVerifyCertificateSignatureEx(0, 0, 0, null(), 0, null(), 0, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(check(&[]), FALSE);
            assert_eq!(crate::teb::last_error(), EOD);
            assert_eq!(CertFreeCertificateContext(leaf), TRUE);
            assert_eq!(CertFreeCertificateContext(ca), TRUE);
        }
    }
}
