//! Signed CTL matching for Cryptnet's CertDllVerifyCTLUsage. Keep selection
//! and signature verification bound to a single immutable DER snapshot.
//! In particular a writable CTL_INFO, cached subject hash or trust bit is
//! never evidence that the signer authenticated the requested subject.

use super::super::guest::Guest;
use super::super::{
    is_strong_digest_oid, parse_x509_cert, verify_pkcs7_signer_chain_with_crypto_policy,
    verify_standalone_pkcs7_inner, Digest, OID_RSA_ENCRYPTION, OID_SHA256, OID_SHA256_WITH_RSA,
    OID_SHA384, OID_SHA384_WITH_RSA, OID_SHA512, OID_SHA512_WITH_RSA, WTD_LIFETIME_SIGNING_FLAG,
};
use super::*;
use crate::misc::crypt32;
use std::collections::HashSet;

pub(in crate::misc) const NO_CHECK: u32 = 0x8009_2028;
pub(in crate::misc) const OFFLINE: u32 = 0x8009_2029;
pub(in crate::misc) const NOT_IN_CTL: u32 = 0x8009_202a;
pub(in crate::misc) const NO_SIGNER: u32 = 0x8009_202b;

pub(in crate::misc) enum Subject {
    Identifier(String, Vec<u8>),
    Certificate(Vec<u8>),
}

impl Subject {
    pub(in crate::misc) fn certificate(bytes: Vec<u8>) -> Result<Self> {
        let fields = sequence(&bytes)?;
        let element = DerElem {
            tag: 0x30,
            raw: &bytes,
            val: fields.0,
        };
        parse_x509_cert(element).ok_or(NO_CHECK)?;
        // The SHA-1 value is a subject identifier, never a signature.
        // Compute it from the certificate instead of a mutable property.
        Ok(Self::Certificate(Digest::Sha1.hash(&bytes)))
    }
    fn identifier(&self, oid: &str) -> Result<&[u8]> {
        match self {
            Self::Identifier(algorithm, value) if algorithm == oid => Ok(value),
            Self::Certificate(sha1) if oid == "1.3.14.3.2.26" => Ok(sha1),
            _ => Err(NOT_IN_CTL),
        }
    }
}

pub(in crate::misc) struct Query {
    pub(in crate::misc) usages: HashSet<String>,
    pub(in crate::misc) more: bool,
    pub(in crate::misc) list: Option<Vec<u8>>,
    pub(in crate::misc) subject: Subject,
    pub(in crate::misc) now: u64,
}

pub(in crate::misc) struct Match {
    pub(in crate::misc) signer: Vec<u8>,
    pub(in crate::misc) index: u32,
}

fn match_entry(mut ctl: Fields<'_>, query: &Query) -> Result<u32> {
    if ctl.0.first() == Some(&2) && ctl.der_integer()? > 1 {
        return Err(NO_CHECK);
    }
    let mut usages = HashSet::new();
    for entry in children(ctl.tagged(0x30)?, MAX_CMS_AUTH_ATTRS)? {
        if entry.tag != 6
            || !valid_oid(entry.val)
            || !usages.insert(try_decode_oid_str(entry.val).ok_or(NO_CHECK)?)
        {
            return Err(NO_CHECK);
        }
    }
    if !query.usages.is_subset(&usages) || !query.more && query.usages.len() != usages.len() {
        return Err(NOT_IN_CTL);
    }
    let list = ctl.optional(4)?;
    if let Some(expected) = &query.list {
        if expected.is_empty() && list.is_some()
            || !expected.is_empty() && list != Some(expected.as_slice())
        {
            return Err(NOT_IN_CTL);
        }
    }
    if ctl
        .optional(2)?
        .is_some_and(|v| v.is_empty() || v[0] & 0x80 != 0)
    {
        return Err(NO_CHECK);
    }
    let issued = parse_strict_asn1_utc_filetime(ctl.take()?).ok_or(NO_CHECK)?;
    let next = if matches!(ctl.0.first(), Some(0x17 | 0x18)) {
        Some(parse_strict_asn1_utc_filetime(ctl.take()?).ok_or(NO_CHECK)?)
    } else {
        None
    };
    let mut algorithm = Fields(ctl.tagged(0x30)?);
    let oid = algorithm.tagged(6)?;
    if !valid_oid(oid)
        || algorithm
            .optional(5)?
            .is_some_and(|value| !value.is_empty())
    {
        return Err(NO_CHECK);
    }
    algorithm.finish()?;
    let expected = query
        .subject
        .identifier(&try_decode_oid_str(oid).ok_or(NO_CHECK)?)?;
    let subjects = children(ctl.optional(0x30)?.unwrap_or_default(), MAX_CTL_SUBJECTS)?;
    let mut found = None;
    for (index, entry) in subjects.iter().enumerate() {
        let mut row = sequence(entry.raw)?;
        let id = row.tagged(4)?;
        if let Some(attributes) = row.optional(0x31)? {
            children(attributes, MAX_CMS_AUTH_ATTRS)?;
        }
        row.finish()?;
        if id == expected && found.replace(index as u32).is_some() {
            return Err(NO_CHECK);
        }
    }
    let index = found.ok_or(NOT_IN_CTL)?;
    if let Some(extensions) = ctl.optional(0xa0)? {
        for extension in children(sequence(extensions)?.0, MAX_CMS_AUTH_ATTRS)? {
            let mut fields = sequence(extension.raw)?;
            if !valid_oid(fields.tagged(6)?)
                || fields.optional(1)?.is_some_and(|value| value != [0])
            {
                // No extension-specific critical policy is available here.
                return Err(NO_CHECK);
            }
            fields.tagged(4)?;
            fields.finish()?;
        }
    }
    ctl.finish()?;
    if query.now < issued || next.is_some_and(|until| query.now > until) {
        return Err(OFFLINE);
    }
    Ok(index)
}

fn algorithm(der: &[u8]) -> Result<&[u8]> {
    let mut fields = Fields(der);
    let oid = fields.tagged(6)?;
    if fields.optional(5)?.is_some_and(|v| !v.is_empty()) {
        return Err(NO_SIGNER);
    }
    fields.finish()?;
    Ok(oid)
}

fn single_rsa_signer(der: &[u8]) -> Result<()> {
    // catalog_list has already checked the wrapper and all field counts.
    // This narrower verifier returns index zero only for one RSA signer.
    let mut outer = sequence(der)?;
    outer.tagged(6)?;
    let mut signed = sequence(outer.tagged(0xa0)?)?;
    signed.der_integer()?;
    let algorithms = children(signed.tagged(0x31)?, 1)?;
    let [digest] = algorithms.as_slice() else {
        return Err(NO_SIGNER);
    };
    if digest.tag != 0x30 {
        return Err(NO_SIGNER);
    }
    let hash = algorithm(digest.val)?;
    let combined = match hash {
        OID_SHA256 => OID_SHA256_WITH_RSA,
        OID_SHA384 => OID_SHA384_WITH_RSA,
        OID_SHA512 => OID_SHA512_WITH_RSA,
        _ => return Err(NO_SIGNER),
    };
    signed.tagged(0x30)?;
    signed.optional(0xa0)?;
    signed.optional(0xa1)?;
    let signers = children(signed.tagged(0x31)?, 1)?;
    let [info] = signers.as_slice() else {
        return Err(NO_SIGNER);
    };
    let mut signer = sequence(info.raw)?;
    if signer.der_integer()? != 1 {
        return Err(NO_SIGNER);
    }
    let mut id = Fields(signer.tagged(0x30)?);
    id.tagged(0x30)?;
    let serial = id.tagged(2)?;
    id.finish()?;
    if serial.is_empty() || serial[0] & 0x80 != 0 || algorithm(signer.tagged(0x30)?)? != hash {
        return Err(NO_SIGNER);
    }
    signer.tagged(0xa0)?;
    let mechanism = algorithm(signer.tagged(0x30)?)?;
    if mechanism != OID_RSA_ENCRYPTION && mechanism != combined {
        return Err(NO_SIGNER);
    }
    signer.tagged(4)?;
    signer.optional(0xa1)?;
    signer.finish()
}

fn listed_signer(stores: &[Guest], signer: &[u8]) -> Result<bool> {
    let mut remaining = 4096usize;
    for store in stores {
        let mut cert = null_mut();
        loop {
            // Enumeration consumes the previous context. Release any
            // outstanding reference before leaving the loop early.
            cert = unsafe { crypt32::CertEnumCertificatesInStore(store.ptr(), cert) };
            if cert.is_null() {
                break;
            }
            if remaining == 0 {
                unsafe {
                    crypt32::CertFreeCertificateContext(cert);
                }
                return Err(NO_CHECK);
            }
            remaining -= 1;
            let context = Guest::new(cert);
            let matches = unsafe {
                context.u32(16).ok() == Some(signer.len() as u32)
                    && context
                        .pointer(8)
                        .and_then(|p| p.bytes(signer.len(), 4 * 1024 * 1024))
                        .is_ok_and(|der| der == signer)
            };
            if matches {
                unsafe {
                    crypt32::CertFreeCertificateContext(cert);
                }
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(in crate::misc) fn verify(
    der: &[u8],
    query: &Query,
    trusted_stores: Option<&[Guest]>,
) -> Result<Match> {
    let (ctl, unsigned) = catalog_list(der).map_err(|_| NO_CHECK)?;
    let index = match_entry(Fields(ctl.0), query).map_err(|status| match status {
        OFFLINE | NOT_IN_CTL => status,
        _ => NO_CHECK,
    })?;
    if unsigned {
        return Err(NO_SIGNER);
    }
    single_rsa_signer(der).map_err(|_| NO_SIGNER)?;
    let signed = verify_standalone_pkcs7_inner(der, None, false).map_err(|_| NO_SIGNER)?;
    if signed.encap_content_type_oid.as_slice() != OID_CTL
        || sequence(&signed.encap_content_der)
            .map_err(|_| NO_SIGNER)?
            .0
            != ctl.0
        || !is_strong_digest_oid(&signed.verified.signer.hash_alg_oid_str)
    {
        return Err(NO_SIGNER);
    }
    let signer = signed.verified.certs.first().ok_or(NO_SIGNER)?;
    // A store explicitly designated by CERT_VERIFY_TRUSTED_SIGNERS_FLAG
    // must contain the exact signing certificate. Ordinary search stores
    // provide candidates only and cannot replace chain policy.
    if let Some(stores) = trusted_stores {
        if !listed_signer(stores, &signer.raw_der)? {
            return Err(NO_SIGNER);
        }
    } else if unsafe {
        verify_pkcs7_signer_chain_with_crypto_policy(
            &signed.verified,
            &signed.all_certs_der,
            1,
            std::ptr::null(),
            4,
            WTD_LIFETIME_SIGNING_FLAG,
            None,
            std::ptr::null(),
            None,
        )
    } != 0
    {
        return Err(NO_SIGNER);
    }
    Ok(Match {
        index,
        signer: signer.raw_der.clone(),
    })
}
