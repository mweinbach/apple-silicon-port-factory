//! wintrust.dll: PE Authenticode verification (`WinVerifyTrust`), provider state helpers,
//! and catalog/SFC/TBS exports.
//!
//! `WinVerifyTrust` (`WINTRUST_ACTION_GENERIC_VERIFY_V2`, `WTD_CHOICE_FILE`) implements real
//! cryptographic PE Authenticode verification:
//! - computes the Microsoft PE Authenticode digest (excluding the optional header `CheckSum`,
//!   the `IMAGE_DIRECTORY_ENTRY_SECURITY` table entry, and the trailing `WIN_CERTIFICATE` blob),
//! - parses the embedded PKCS#7 `SignedData` / `SpcIndirectDataContent` ASN.1 DER structure,
//! - verifies the computed PE digest matches `SpcIndirectDataContent.messageDigest`,
//! - verifies the `SignerInfo` `messageDigest` authenticated attribute against the
//!   `SpcIndirectDataContent` value bytes,
//! - verifies the RSA PKCS#1 v1.5 signature on the SET-encoded authenticated attributes
//!   against the matching signer certificate's public key, and
//! - verifies RSA signatures along any certificate chain present in the PKCS#7 bundle.

use super::bcrypt::{Digest, RsaPublicKey};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_SUCCESS: i32 = 0;
const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003u32 as i32;
const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001u32 as i32;
const TRUST_E_ACTION_UNKNOWN: i32 = 0x800B_0002u32 as i32;
const TRUST_E_BAD_DIGEST: i32 = 0x8009_6010u32 as i32;
const CRYPT_E_FILE_ERROR: i32 = 0x8009_2003u32 as i32;
const CERT_E_CHAINING: i32 = 0x800B_010Au32 as i32;

const WINTRUST_ACTION_GENERIC_VERIFY_V2: [u8; 16] = [
    0x6B, 0xC5, 0xAA, 0x00, 0x44, 0xCD, 0xD0, 0x11, 0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE,
];
const WINTRUST_ACTION_TRUSTPROVIDER_TEST: [u8; 16] = [
    0xF8, 0x31, 0x3E, 0x57, 0xBA, 0xDD, 0xD0, 0x11, 0x8C, 0xCB, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE,
];
const WINTRUST_ACTION_GENERIC_CERT_VERIFY: [u8; 16] = [
    0x42, 0x38, 0x9A, 0x18, 0x41, 0x30, 0xD1, 0x11, 0x85, 0xE1, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE,
];
const WINTRUST_ACTION_GENERIC_CHAIN_VERIFY: [u8; 16] = [
    0x16, 0x1C, 0x45, 0xFC, 0x75, 0xAC, 0xD1, 0x11, 0xB4, 0xB8, 0x00, 0xC0, 0x4F, 0xB6, 0x6E, 0xA0,
];
const DRIVER_ACTION_VERIFY: [u8; 16] = [
    0xC3, 0xE6, 0x50, 0xF7, 0xEE, 0x38, 0xD1, 0x11, 0x85, 0xE5, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE,
];
const HTTPSPROV_ACTION: [u8; 16] = [
    0xF8, 0x31, 0x3E, 0x57, 0xBA, 0xAA, 0xD0, 0x11, 0x8C, 0xCB, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE,
];

const WTD_CHOICE_FILE: u32 = 1;
const WTD_CHOICE_CATALOG: u32 = 2;
const WTD_CHOICE_BLOB: u32 = 3;
const WTD_CHOICE_SIGNER: u32 = 4;
const WTD_CHOICE_CERT: u32 = 5;
const WTD_STATEACTION_VERIFY: u32 = 1;
const WTD_STATEACTION_CLOSE: u32 = 2;

// WINTRUST_DATA.fdwRevocationChecks (+0x1C)
const WTD_REVOKE_NONE: u32 = 0x0000_0000;
const WTD_REVOKE_WHOLECHAIN: u32 = 0x0000_0001;

// WINTRUST_DATA.dwProvFlags (+0x48, when cbStruct >= 0x4C)
const WTD_REVOCATION_CHECK_NONE: u32 = 0x0000_0010;
const WTD_REVOCATION_CHECK_END_CERT: u32 = 0x0000_0020;
const WTD_REVOCATION_CHECK_CHAIN: u32 = 0x0000_0040;
const WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x0000_0080;
const WTD_LIFETIME_SIGNING_FLAG: u32 = 0x0000_0800;
const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_1000;

// WINTRUST_SIGNATURE_SETTINGS.dwFlags (+0x08 inside pSignatureSettings @ WINTRUST_DATA+0x50)
const WSS_VERIFY_SPECIFIC: u32 = 0x0000_0001;
const WSS_GET_SECONDARY_SIG_COUNT: u32 = 0x0000_0002;

// CERT_STRONG_SIGN_PARA.dwInfoChoice
const CERT_STRONG_SIGN_OID_INFO_CHOICE: u32 = 2;

const CERT_CHAIN_POLICY_AUTHENTICODE_TS: usize = 3;

// CertGetCertificateChain dwFlags mapped from WINTRUST_DATA revocation fields
const CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_0004;
const CERT_CHAIN_REVOCATION_CHECK_END_CERT: u32 = 0x1000_0000;
const CERT_CHAIN_REVOCATION_CHECK_CHAIN: u32 = 0x2000_0000;
const CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x4000_0000;
const CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY: u32 = 0x8000_0000;

const WIN_CERT_TYPE_PKCS_SIGNED_DATA: u16 = 0x0002;
const X509_ASN_ENCODING: u32 = 1;
const MAX_CMS_CERTS: usize = 128;
const MAX_CMS_SIGNERS: usize = 32;
const MAX_CMS_AUTH_ATTRS: usize = 64;
const MAX_NESTED_SIGS: usize = 16;

// DER OID value bytes
const OID_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const OID_SPC_INDIRECT_DATA: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x04];
/// `szOID_NESTED_SIGNATURE` (`1.3.6.1.4.1.311.2.4.1`): secondary Authenticode PKCS#7 in UnauthAttrs.
const OID_NESTED_SIGNATURE: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x04, 0x01];
const OID_CTL: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x01];
const OID_CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];
const OID_SIGNING_TIME: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x05];
const OID_COUNTER_SIGN: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x06];
const OID_RFC3161_COUNTER_SIGN: &[u8] =
    &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x03, 0x03, 0x01];
const OID_TST_INFO: &[u8] =
    &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x10, 0x01, 0x04];
const OID_TIME_STAMPING: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x08];
const OID_KP_LIFETIME_SIGNING: &[u8] =
    &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x03, 0x0D];
const OID_RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];

const OID_MD5: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x02, 0x05];
const OID_SHA1: &[u8] = &[0x2B, 0x0E, 0x03, 0x02, 0x1A];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

// Signature algorithm OIDs -> digest for RSA PKCS#1 v1.5
const OID_MD5_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x04];
const OID_SHA1_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x05];
const OID_SHA256_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
const OID_SHA384_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C];
const OID_SHA512_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0D];

fn digest_from_oid(oid: &[u8]) -> Option<Digest> {
    match oid {
        OID_MD5 => Some(Digest::Md5),
        OID_SHA1 => Some(Digest::Sha1),
        OID_SHA256 => Some(Digest::Sha256),
        OID_SHA384 => Some(Digest::Sha384),
        OID_SHA512 => Some(Digest::Sha512),
        _ => None,
    }
}

fn rsa_sig_digest_from_oid(oid: &[u8]) -> Option<Digest> {
    match oid {
        OID_MD5_WITH_RSA => Some(Digest::Md5),
        OID_SHA1_WITH_RSA => Some(Digest::Sha1),
        OID_SHA256_WITH_RSA => Some(Digest::Sha256),
        OID_SHA384_WITH_RSA => Some(Digest::Sha384),
        OID_SHA512_WITH_RSA => Some(Digest::Sha512),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct DerElem<'a> {
    tag: u8,
    raw: &'a [u8],
    val: &'a [u8],
}

fn parse_der_elem(buf: &[u8]) -> Option<(DerElem<'_>, &[u8])> {
    if buf.len() < 2 {
        return None;
    }
    let tag = buf[0];
    let lb = buf[1];
    let (hdr_len, val_len) = if (lb & 0x80) == 0 {
        (2usize, lb as usize)
    } else {
        let n = (lb & 0x7F) as usize;
        if n == 0 || n > 4 || buf.len() < 2 + n {
            return None;
        }
        let mut len = 0usize;
        for &b in &buf[2..2 + n] {
            len = (len << 8) | (b as usize);
        }
        (2 + n, len)
    };
    let end = hdr_len.checked_add(val_len)?;
    if end > buf.len() {
        return None;
    }
    Some((DerElem { tag, raw: &buf[..end], val: &buf[hdr_len..end] }, &buf[end..]))
}

fn der_children_bounded(mut buf: &[u8], max_items: usize) -> Option<Vec<DerElem<'_>>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        if out.len() >= max_items {
            return None;
        }
        let (e, rest) = parse_der_elem(buf)?;
        out.push(e);
        buf = rest;
    }
    Some(out)
}

fn parse_alg_id_oid(elem: DerElem<'_>) -> Option<&'_ [u8]> {
    if elem.tag != 0x30 {
        return None;
    }
    let (oid, _) = parse_der_elem(elem.val)?;
    (oid.tag == 0x06).then_some(oid.val)
}

fn strip_der_int_sign(mut b: &[u8]) -> &[u8] {
    while b.len() > 1 && b[0] == 0 {
        b = &b[1..];
    }
    b
}

/// Decode DER `OBJECT IDENTIFIER` value bytes into dotted-decimal notation per ITU-T X.690 §8.19.
/// Reads the complete base-128 VLQ first subidentifier before splitting it into the first two arcs
/// (`< 40` -> `0.x`, `< 80` -> `1.(x-40)`, `>= 80` -> `2.(x-80)`), and rejects empty, non-minimal
/// leading-`0x80`, truncated, or overflowing encodings.
pub(crate) fn try_decode_oid_str(oid: &[u8]) -> Option<String> {
    if oid.is_empty() {
        return None;
    }
    let read_subid = |idx: &mut usize| -> Option<u128> {
        if *idx >= oid.len() {
            return None;
        }
        // X.690 §8.19.2: subidentifier encodings must be minimal (no leading 0x80 byte).
        if oid[*idx] == 0x80 {
            return None;
        }
        let mut val: u128 = 0;
        loop {
            if *idx >= oid.len() {
                return None;
            }
            let b = oid[*idx];
            *idx += 1;
            if val > (u128::MAX >> 7) {
                return None;
            }
            val = (val << 7) | ((b & 0x7F) as u128);
            if (b & 0x80) == 0 {
                return Some(val);
            }
        }
    };
    let mut i = 0usize;
    let first_subid = read_subid(&mut i)?;
    let (first, second) = if first_subid < 40 {
        (0u128, first_subid)
    } else if first_subid < 80 {
        (1u128, first_subid - 40)
    } else {
        (2u128, first_subid - 80)
    };
    let mut parts = vec![first.to_string(), second.to_string()];
    while i < oid.len() {
        parts.push(read_subid(&mut i)?.to_string());
    }
    Some(parts.join("."))
}

pub(crate) fn decode_oid_str(oid: &[u8]) -> String {
    try_decode_oid_str(oid).unwrap_or_default()
}

pub(crate) fn parse_asn1_time_filetime_raw(tag: u8, val: &[u8]) -> u64 {
    parse_asn1_time_filetime(DerElem { tag, raw: val, val })
}

fn parse_asn1_time_filetime(elem: DerElem<'_>) -> u64 {
    let s = std::str::from_utf8(elem.val).unwrap_or("");
    let (year, rest) = match elem.tag {
        0x17 if s.len() >= 12 => {
            let yy: i64 = s[0..2].parse().unwrap_or(0);
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &s[2..])
        }
        0x18 if s.len() >= 14 => (s[0..4].parse().unwrap_or(1970), &s[4..]),
        _ => return 0,
    };
    let month: i64 = rest.get(0..2).and_then(|x| x.parse().ok()).unwrap_or(1);
    let day: i64 = rest.get(2..4).and_then(|x| x.parse().ok()).unwrap_or(1);
    let hour: i64 = rest.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0);
    let min: i64 = rest.get(6..8).and_then(|x| x.parse().ok()).unwrap_or(0);
    let sec: i64 = rest.get(8..10).and_then(|x| x.parse().ok()).unwrap_or(0);
    // Howard Hinnant's civil_from_days inverse: days since 1970-01-01
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_unix = era * 146097 + doe - 719468;
    let unix_secs = days_since_unix * 86400 + hour * 3600 + min * 60 + sec;
    // FILETIME epoch is 1601-01-01 (11644473600 seconds before 1970-01-01).
    let win_secs = unix_secs + 11_644_473_600;
    if win_secs <= 0 {
        0
    } else {
        (win_secs as u64).saturating_mul(10_000_000)
    }
}

/// Strictly parse an ASN.1 UTC `UTCTime` (`0x17`) or `GeneralizedTime` (`0x18`) ending in `Z`
/// into a Windows `FILETIME`, rejecting malformed/non-digit timestamps.
fn parse_strict_asn1_utc_filetime(elem: DerElem<'_>) -> Option<u64> {
    let s = std::str::from_utf8(elem.val).ok()?;
    let body = s.strip_suffix('Z')?;
    let (year_str, rest) = match elem.tag {
        0x17 if body.len() == 12 => (&body[0..2], &body[2..]),
        0x18 if body.len() >= 14 => {
            let (base, frac) = body.split_at(14);
            if !frac.is_empty() {
                let digits = frac.strip_prefix('.')?;
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            (&base[0..4], &base[4..])
        }
        _ => return None,
    };
    if !year_str.bytes().all(|b| b.is_ascii_digit()) || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let month: u32 = rest[0..2].parse().ok()?;
    let day: u32 = rest[2..4].parse().ok()?;
    let hour: u32 = rest[4..6].parse().ok()?;
    let min: u32 = rest[6..8].parse().ok()?;
    let sec: u32 = rest[8..10].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return None;
    }
    let ft = parse_asn1_time_filetime(elem);
    (ft > 0).then_some(ft)
}

struct ParsedCert<'a> {
    version: u32,
    raw_der: &'a [u8],
    tbs_raw: &'a [u8],
    sig_alg_oid: &'a [u8],
    sig_bytes: &'a [u8],
    serial_val: &'a [u8],
    issuer_raw: &'a [u8],
    not_before: u64,
    not_after: u64,
    subject_raw: &'a [u8],
    spki_raw: &'a [u8],
    spki_alg_oid: &'a [u8],
    spki_alg_params: &'a [u8],
    spki_key_bytes: &'a [u8],
    spki_unused_bits: u32,
    rsa_pub: Option<RsaPublicKey>,
}

fn parse_x509_cert(elem: DerElem<'_>) -> Option<ParsedCert<'_>> {
    if elem.tag != 0x30 {
        return None;
    }
    let top = der_children_bounded(elem.val, 8)?;
    if top.len() < 3 || top[0].tag != 0x30 || top[2].tag != 0x03 || top[2].val.is_empty() {
        return None;
    }
    let tbs = top[0];
    let sig_alg_oid = parse_alg_id_oid(top[1])?;
    if top[2].val[0] != 0 {
        return None;
    }
    let sig_bytes = &top[2].val[1..];

    let tbs_kids = der_children_bounded(tbs.val, 16)?;
    let mut idx = 0usize;
    let mut version = 0u32;
    if tbs_kids.get(idx)?.tag == 0xA0 {
        if let Some((ver_e, _)) = parse_der_elem(tbs_kids[idx].val) {
            if ver_e.tag == 0x02 && !ver_e.val.is_empty() {
                version = ver_e.val[ver_e.val.len() - 1] as u32;
            }
        }
        idx += 1;
    }
    // serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo
    let serial = *tbs_kids.get(idx)?;
    let issuer = *tbs_kids.get(idx + 2)?;
    let validity = *tbs_kids.get(idx + 3)?;
    let subject = *tbs_kids.get(idx + 4)?;
    let spki = *tbs_kids.get(idx + 5)?;
    if serial.tag != 0x02 || issuer.tag != 0x30 || subject.tag != 0x30 || spki.tag != 0x30 {
        return None;
    }
    let (not_before, not_after) = if validity.tag == 0x30 {
        if let Some(vk) = der_children_bounded(validity.val, 4) {
            if vk.len() >= 2 {
                (parse_asn1_time_filetime(vk[0]), parse_asn1_time_filetime(vk[1]))
            } else {
                (0, u64::MAX / 2)
            }
        } else {
            (0, u64::MAX / 2)
        }
    } else {
        (0, u64::MAX / 2)
    };
    let mut rsa_pub = None;
    let mut spki_alg_oid: &[u8] = &[];
    let mut spki_alg_params: &[u8] = &[];
    let mut spki_key_bytes: &[u8] = &[];
    let mut spki_unused_bits = 0u32;
    if let Some(spki_kids) = der_children_bounded(spki.val, 4) {
        if spki_kids.len() >= 2 {
            if let Some(oid) = parse_alg_id_oid(spki_kids[0]) {
                spki_alg_oid = oid;
            }
            if spki_kids[0].tag == 0x30 {
                if let Some(alg_kids) = der_children_bounded(spki_kids[0].val, 8) {
                    if alg_kids.len() >= 2 {
                        spki_alg_params = alg_kids[1].raw;
                    }
                }
            }
            if spki_kids[1].tag == 0x03 && !spki_kids[1].val.is_empty() {
                spki_unused_bits = spki_kids[1].val[0] as u32;
                spki_key_bytes = &spki_kids[1].val[1..];
                if spki_alg_oid == OID_RSA_ENCRYPTION && spki_unused_bits == 0 {
                    if let Some((pub_seq, _)) = parse_der_elem(spki_key_bytes) {
                        if pub_seq.tag == 0x30 {
                            if let Some(pk) = der_children_bounded(pub_seq.val, 4) {
                                if pk.len() >= 2 && pk[0].tag == 0x02 && pk[1].tag == 0x02 {
                                    rsa_pub = Some(RsaPublicKey {
                                        n: strip_der_int_sign(pk[0].val).to_vec(),
                                        e: strip_der_int_sign(pk[1].val).to_vec(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Some(ParsedCert {
        version,
        raw_der: elem.raw,
        tbs_raw: tbs.raw,
        sig_alg_oid,
        sig_bytes,
        serial_val: serial.val,
        issuer_raw: issuer.raw,
        not_before,
        not_after,
        subject_raw: subject.raw,
        spki_raw: spki.raw,
        spki_alg_oid,
        spki_alg_params,
        spki_key_bytes,
        spki_unused_bits,
        rsa_pub,
    })
}

struct VerifiedCert {
    version: u32,
    raw_der: Vec<u8>,
    serial_val: Vec<u8>,
    sig_alg_oid_str: String,
    issuer_raw: Vec<u8>,
    not_before: u64,
    not_after: u64,
    subject_raw: Vec<u8>,
    spki_alg_oid_str: String,
    spki_key_bytes: Vec<u8>,
    spki_unused_bits: u32,
    self_signed: bool,
}

struct VerifiedSigner {
    hash_alg_oid_str: String,
    enc_alg_oid_str: String,
    encrypted_hash: Vec<u8>,
}

struct VerifiedTimestamp {
    /// Authenticated signing timestamp as Windows FILETIME (100ns ticks since 1601-01-01).
    signing_filetime: u64,
    /// DER bytes of the TSA leaf certificate that signed the timestamp.
    tsa_cert_der: Vec<u8>,
    /// Candidate intermediate/CA certificates embedded with the timestamp token.
    tsa_pool_der: Vec<Vec<u8>>,
}

struct VerifiedAuthenticode {
    certs: Vec<VerifiedCert>,
    all_certs_der: Vec<Vec<u8>>,
    signer: VerifiedSigner,
    /// Object digest algorithm OID from `SpcIndirectData.messageDigest` (e.g. PE Authenticode hash).
    object_digest_alg_oid: Option<String>,
    timestamp: Option<VerifiedTimestamp>,
}

/// Inspect `SignerInfo.unauthenticatedAttributes` (`[1] IMPLICIT`, tag `0xA1`) for either an
/// RFC 3161 Authenticode timestamp (`1.3.6.1.4.1.311.3.3.1`) or a legacy PKCS#9 countersignature
/// (`1.2.840.113549.1.9.6`). Verifies the cryptographic signature and digest binding to
/// `outer_enc_digest`; callers MUST still validate the returned TSA certificate chain against
/// `CERT_CHAIN_POLICY_AUTHENTICODE_TS` before trusting `signing_filetime`.
fn extract_verified_timestamp(
    unauth_attrs: Option<DerElem<'_>>,
    outer_enc_digest: &[u8],
    outer_certs: &[ParsedCert<'_>],
) -> Option<VerifiedTimestamp> {
    let unauth = unauth_attrs?;
    let attrs = der_children_bounded(unauth.val, MAX_CMS_AUTH_ATTRS)?;
    for attr in attrs {
        if attr.tag != 0x30 {
            continue;
        }
        let Some(ak) = der_children_bounded(attr.val, 8) else {
            continue;
        };
        if ak.len() < 2 || ak[0].tag != 0x06 || ak[1].tag != 0x31 {
            continue;
        }
        if ak[0].val == OID_RFC3161_COUNTER_SIGN {
            let Some(vals) = der_children_bounded(ak[1].val, 4) else {
                continue;
            };
            let Some(ts_ci) = vals.first().filter(|e| e.tag == 0x30) else {
                continue;
            };
            // Verify TSA SignedData without recursing into nested timestamps.
            let Ok(ts_p7) = verify_standalone_pkcs7_inner(ts_ci.raw, None, false) else {
                continue;
            };
            if ts_p7.encap_content_type_oid.as_slice() != OID_TST_INFO {
                continue;
            }
            let Some((tst_seq, tst_rem)) = parse_der_elem(&ts_p7.encap_content_der) else {
                continue;
            };
            if !tst_rem.is_empty() || tst_seq.tag != 0x30 {
                continue;
            }
            let Some(tst_kids) = der_children_bounded(tst_seq.val, 16) else {
                continue;
            };
            // RFC 3161 §2.4.2 TSTInfo ::= SEQUENCE { version(1), policy, messageImprint, serialNumber, genTime, ... }
            if tst_kids.len() < 5
                || tst_kids[0].tag != 0x02
                || tst_kids[0].val != [1]
                || tst_kids[1].tag != 0x06
                || tst_kids[2].tag != 0x30
                || tst_kids[3].tag != 0x02
                || tst_kids[4].tag != 0x18
            {
                continue;
            }
            let Some(mi_kids) = der_children_bounded(tst_kids[2].val, 4) else {
                continue;
            };
            if mi_kids.len() != 2 || mi_kids[0].tag != 0x30 || mi_kids[1].tag != 0x04 {
                continue;
            }
            let Some(mi_digest) = parse_alg_id_oid(mi_kids[0]).and_then(digest_from_oid) else {
                continue;
            };
            if mi_digest.hash(outer_enc_digest).as_slice() != mi_kids[1].val {
                continue;
            }
            let Some(ft) = parse_strict_asn1_utc_filetime(tst_kids[4]) else {
                continue;
            };
            let Some(tsa_leaf) = ts_p7.verified.certs.first() else {
                continue;
            };
            return Some(VerifiedTimestamp {
                signing_filetime: ft,
                tsa_cert_der: tsa_leaf.raw_der.clone(),
                tsa_pool_der: ts_p7.all_certs_der,
            });
        } else if ak[0].val == OID_COUNTER_SIGN {
            let Some(vals) = der_children_bounded(ak[1].val, 4) else {
                continue;
            };
            let Some(cs_si) = vals.first().filter(|e| e.tag == 0x30) else {
                continue;
            };
            let Some(cs_kids) = der_children_bounded(cs_si.val, 16) else {
                continue;
            };
            if cs_kids.len() < 6 || cs_kids[0].tag != 0x02 {
                continue;
            }
            let tsa_idx = if cs_kids[1].tag == 0x30 {
                let Some(ias) = der_children_bounded(cs_kids[1].val, 4) else {
                    continue;
                };
                if ias.len() < 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
                    continue;
                }
                let want_ser = strip_der_int_sign(ias[1].val);
                outer_certs.iter().position(|c| {
                    c.issuer_raw == ias[0].raw && strip_der_int_sign(c.serial_val) == want_ser
                })
            } else {
                None
            };
            let Some(tsa_idx) = tsa_idx else {
                continue;
            };
            let Some(tsa_pub) = outer_certs[tsa_idx].rsa_pub.as_ref() else {
                continue;
            };
            let Some(cs_digest) = parse_alg_id_oid(cs_kids[2]).and_then(digest_from_oid) else {
                continue;
            };
            if cs_kids[3].tag != 0xA0 || cs_kids[5].tag != 0x04 {
                continue;
            }
            let aa = cs_kids[3];
            let cs_enc_digest = cs_kids[5];
            let Some(aa_list) = der_children_bounded(aa.val, MAX_CMS_AUTH_ATTRS) else {
                continue;
            };
            let expected_md = cs_digest.hash(outer_enc_digest);
            let mut md_count = 0usize;
            let mut time_count = 0usize;
            let mut signing_ft = 0u64;
            let mut bad_attr = false;
            for cs_attr in aa_list {
                if cs_attr.tag != 0x30 {
                    continue;
                }
                let Some(cak) = der_children_bounded(cs_attr.val, 8) else {
                    bad_attr = true;
                    break;
                };
                if cak.len() >= 2 && cak[0].tag == 0x06 && cak[1].tag == 0x31 {
                    if cak[0].val == OID_MESSAGE_DIGEST {
                        let Some(cvals) = der_children_bounded(cak[1].val, 8) else {
                            bad_attr = true;
                            break;
                        };
                        if cvals.len() != 1
                            || cvals[0].tag != 0x04
                            || cvals[0].val != expected_md.as_slice()
                        {
                            bad_attr = true;
                            break;
                        }
                        md_count += 1;
                    } else if cak[0].val == OID_SIGNING_TIME {
                        let Some(cvals) = der_children_bounded(cak[1].val, 8) else {
                            bad_attr = true;
                            break;
                        };
                        let Some(ft) = cvals
                            .first()
                            .filter(|_| cvals.len() == 1)
                            .and_then(|e| parse_strict_asn1_utc_filetime(*e))
                        else {
                            bad_attr = true;
                            break;
                        };
                        signing_ft = ft;
                        time_count += 1;
                    }
                }
            }
            if bad_attr || md_count != 1 || time_count != 1 || signing_ft == 0 {
                continue;
            }
            let mut set_der = Vec::with_capacity(aa.raw.len());
            set_der.push(0x31);
            set_der.extend_from_slice(&aa.raw[1..]);
            let attr_hash = cs_digest.hash(&set_der);
            if !tsa_pub.verify_pkcs1(Some(cs_digest), &attr_hash, cs_enc_digest.val) {
                continue;
            }
            return Some(VerifiedTimestamp {
                signing_filetime: signing_ft,
                tsa_cert_der: outer_certs[tsa_idx].raw_der.to_vec(),
                tsa_pool_der: outer_certs.iter().map(|c| c.raw_der.to_vec()).collect(),
            });
        }
    }
    None
}

/// Extract PE Authenticode slices + embedded PKCS#7 blob and cryptographically verify:
/// 1. PE Authenticode digest == `SpcIndirectDataContent.messageDigest`,
/// 2. `SignerInfo` `messageDigest` attribute == hash of `SpcIndirectDataContent` inner value,
struct PeAuthenticodeLayout<'a> {
    checksum_off: usize,
    sec_dir_off: usize,
    sec_off: usize,
    sec_sz: usize,
    primary_pkcs7: &'a [u8],
}

fn extract_pe_authenticode_layout(bytes: &[u8]) -> Result<PeAuthenticodeLayout<'_>, i32> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
    }
    let pe_off = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
    if pe_off + 24 + 96 > bytes.len() || &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
    }
    let opt = pe_off + 24;
    let magic = u16::from_le_bytes(bytes[opt..opt + 2].try_into().unwrap());
    let dd_off = match magic {
        0x10B => opt + 96,
        0x20B => opt + 112,
        _ => return Err(TRUST_E_SUBJECT_FORM_UNKNOWN),
    };
    let checksum_off = opt + 64;
    let sec_dir_off = dd_off + 4 * 8;
    if sec_dir_off + 8 > bytes.len() {
        return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
    }
    let sec_off = u32::from_le_bytes(bytes[sec_dir_off..sec_dir_off + 4].try_into().unwrap()) as usize;
    let sec_sz = u32::from_le_bytes(bytes[sec_dir_off + 4..sec_dir_off + 8].try_into().unwrap()) as usize;
    if sec_off == 0 || sec_sz < 8 || sec_off < sec_dir_off + 8 || sec_off.saturating_add(sec_sz) > bytes.len() {
        return Err(TRUST_E_NOSIGNATURE);
    }

    let dw_len = u32::from_le_bytes(bytes[sec_off..sec_off + 4].try_into().unwrap()) as usize;
    let w_cert_type = u16::from_le_bytes(bytes[sec_off + 6..sec_off + 8].try_into().unwrap());
    if w_cert_type != WIN_CERT_TYPE_PKCS_SIGNED_DATA || dw_len < 8 || dw_len > sec_sz {
        return Err(TRUST_E_NOSIGNATURE);
    }
    let primary_pkcs7 = &bytes[sec_off + 8..sec_off + dw_len];
    Ok(PeAuthenticodeLayout {
        checksum_off,
        sec_dir_off,
        sec_off,
        sec_sz,
        primary_pkcs7,
    })
}

/// Extract secondary nested PKCS#7 `ContentInfo` blobs (`OID_NESTED_SIGNATURE` =
/// `1.3.6.1.4.1.311.2.4.1`) from a primary Authenticode PKCS#7 `SignedData` blob.
fn extract_pe_nested_signatures(pkcs7_raw: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let Some((ci, _)) = parse_der_elem(pkcs7_raw) else { return out };
    if ci.tag != 0x30 {
        return out;
    }
    let Some(ci_kids) = der_children_bounded(ci.val, 8) else { return out };
    if ci_kids.len() < 2 || ci_kids[0].tag != 0x06 || ci_kids[0].val != OID_SIGNED_DATA || ci_kids[1].tag != 0xA0 {
        return out;
    }
    let Some((sd_seq, _)) = parse_der_elem(ci_kids[1].val) else { return out };
    if sd_seq.tag != 0x30 {
        return out;
    }
    let Some(sd_kids) = der_children_bounded(sd_seq.val, 16) else { return out };
    for &elem in sd_kids.iter().skip(3) {
        if elem.tag != 0x31 {
            continue;
        }
        let Some(si_list) = der_children_bounded(elem.val, MAX_CMS_SIGNERS) else { continue };
        for si in si_list {
            if si.tag != 0x30 {
                continue;
            }
            let Some(kids) = der_children_bounded(si.val, 16) else { continue };
            let mut pos = 3usize;
            if kids.get(pos).is_some_and(|e| e.tag == 0xA0) {
                pos += 1;
            }
            // Skip digestEncryptionAlgorithm and encryptedDigest to reach optional [1] unauthAttrs.
            let Some(ua) = kids.get(pos + 2).copied().filter(|e| e.tag == 0xA1) else { continue };
            let Some(attrs) = der_children_bounded(ua.val, MAX_CMS_AUTH_ATTRS) else { continue };
            for attr in attrs {
                if attr.tag != 0x30 {
                    continue;
                }
                let Some(ak) = der_children_bounded(attr.val, 8) else { continue };
                if ak.len() >= 2 && ak[0].tag == 0x06 && ak[0].val == OID_NESTED_SIGNATURE && ak[1].tag == 0x31 {
                    let Some(vals) = der_children_bounded(ak[1].val, MAX_NESTED_SIGS) else { continue };
                    for v in vals {
                        if v.tag == 0x30 && out.len() < MAX_NESTED_SIGS {
                            out.push(v.raw);
                        }
                    }
                }
            }
        }
    }
    out
}

/// 3. `SignerInfo` RSA PKCS#1 v1.5 signature over SET-tagged authenticated attributes,
/// 4. RSA signatures of any certificate chain links present in `SignedData.certificates`.
fn verify_pe_authenticode(bytes: &[u8]) -> Result<VerifiedAuthenticode, i32> {
    let layout = extract_pe_authenticode_layout(bytes)?;
    verify_pe_pkcs7(bytes, &layout, layout.primary_pkcs7)
}

fn verify_pe_pkcs7(
    bytes: &[u8],
    layout: &PeAuthenticodeLayout<'_>,
    pkcs7_raw: &[u8],
) -> Result<VerifiedAuthenticode, i32> {
    let PeAuthenticodeLayout {
        checksum_off,
        sec_dir_off,
        sec_off,
        sec_sz,
        ..
    } = *layout;

    // ContentInfo SEQUENCE { contentType OID(signedData), [0] EXPLICIT SignedData }
    let (ci, _) = parse_der_elem(pkcs7_raw).ok_or(TRUST_E_BAD_DIGEST)?;
    if ci.tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let ci_kids = der_children_bounded(ci.val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
    if ci_kids.len() < 2 || ci_kids[0].tag != 0x06 || ci_kids[0].val != OID_SIGNED_DATA || ci_kids[1].tag != 0xA0 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let (sd_seq, _) = parse_der_elem(ci_kids[1].val).ok_or(TRUST_E_BAD_DIGEST)?;
    if sd_seq.tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let sd_kids = der_children_bounded(sd_seq.val, 16).ok_or(TRUST_E_BAD_DIGEST)?;
    if sd_kids.len() < 4 {
        return Err(TRUST_E_BAD_DIGEST);
    }

    // encapContentInfo: SEQUENCE { contentType OID(SPC_INDIRECT_DATA), [0] EXPLICIT SpcIndirectDataContent }
    let eci_kids = der_children_bounded(sd_kids[2].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
    if eci_kids.len() < 2 || eci_kids[0].tag != 0x06 || eci_kids[0].val != OID_SPC_INDIRECT_DATA || eci_kids[1].tag != 0xA0 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let (spc_seq, _) = parse_der_elem(eci_kids[1].val).ok_or(TRUST_E_BAD_DIGEST)?;
    if spc_seq.tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let spc_kids = der_children_bounded(spc_seq.val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
    if spc_kids.len() < 2 || spc_kids[1].tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    // DigestInfo ::= SEQUENCE { digestAlgorithm AlgorithmIdentifier, digest OCTET STRING }
    let di_kids = der_children_bounded(spc_kids[1].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
    if di_kids.len() < 2 || di_kids[1].tag != 0x04 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let spc_alg_oid = parse_alg_id_oid(di_kids[0]).ok_or(TRUST_E_BAD_DIGEST)?;
    let spc_digest_alg = digest_from_oid(spc_alg_oid).ok_or(TRUST_E_BAD_DIGEST)?;
    let expected_pe_hash = di_kids[1].val;

    // Step 1: Compute and compare the real PE Authenticode hash.
    let computed_pe_hash = spc_digest_alg.hash_slices(&[
        &bytes[..checksum_off],
        &bytes[checksum_off + 4..sec_dir_off],
        &bytes[sec_dir_off + 8..sec_off],
        &bytes[sec_off + sec_sz..],
    ]);
    if computed_pe_hash.as_slice() != expected_pe_hash {
        return Err(TRUST_E_BAD_DIGEST);
    }

    // Parse certificates ([0] IMPLICIT) and signerInfos (SET) with hard bounds.
    let mut certs: Vec<ParsedCert<'_>> = Vec::new();
    let mut raw_cert_count = 0usize;
    let mut signer_infos_elem: Option<DerElem<'_>> = None;
    for &elem in &sd_kids[3..] {
        if elem.tag == 0xA0 {
            let remaining = MAX_CMS_CERTS.saturating_sub(raw_cert_count);
            let cert_elems = der_children_bounded(elem.val, remaining).ok_or(TRUST_E_BAD_DIGEST)?;
            raw_cert_count += cert_elems.len();
            for ce in cert_elems {
                if let Some(c) = parse_x509_cert(ce) {
                    certs.push(c);
                }
            }
        } else if elem.tag == 0x31 {
            signer_infos_elem = Some(elem);
        }
    }
    let si_set = signer_infos_elem.ok_or(TRUST_E_BAD_DIGEST)?;
    let si_list = der_children_bounded(si_set.val, MAX_CMS_SIGNERS).ok_or(TRUST_E_BAD_DIGEST)?;
    if si_list.is_empty() || certs.is_empty() {
        return Err(TRUST_E_BAD_DIGEST);
    }

    // Index parsed certificates by (issuer DER, normalized serial) for O(1) signer matching.
    let mut certs_by_ias: HashMap<(&[u8], &[u8]), usize> = HashMap::with_capacity(certs.len());
    for (idx, c) in certs.iter().enumerate() {
        certs_by_ias
            .entry((c.issuer_raw, strip_der_int_sign(c.serial_val)))
            .or_insert(idx);
    }

    // Step 2 & 3: Verify at least one SignerInfo against its matching certificate.
    let mut verified_signer: Option<(usize, VerifiedSigner, Option<VerifiedTimestamp>)> = None;
    for si in si_list {
        if si.tag != 0x30 {
            continue;
        }
        let kids = der_children_bounded(si.val, 16).ok_or(TRUST_E_BAD_DIGEST)?;
        if kids.len() < 5 || kids[1].tag != 0x30 {
            continue;
        }
        // issuerAndSerialNumber
        let ias = der_children_bounded(kids[1].val, 4).ok_or(TRUST_E_BAD_DIGEST)?;
        if ias.len() < 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
            continue;
        }
        let issuer_raw = ias[0].raw;
        let serial_val = strip_der_int_sign(ias[1].val);
        let Some(&cert_idx) = certs_by_ias.get(&(issuer_raw, serial_val)) else {
            continue;
        };
        let Some(ref rsa_pub) = certs[cert_idx].rsa_pub else {
            continue;
        };
        let hash_alg_oid = parse_alg_id_oid(kids[2]).ok_or(TRUST_E_BAD_DIGEST)?;
        let si_digest = digest_from_oid(hash_alg_oid).ok_or(TRUST_E_BAD_DIGEST)?;

        let mut pos = 3usize;
        let auth_attrs = if kids.get(pos).is_some_and(|e| e.tag == 0xA0) {
            pos += 1;
            Some(kids[pos - 1])
        } else {
            None
        };
        // digestEncryptionAlgorithm, encryptedDigest
        let enc_alg = *kids.get(pos).ok_or(TRUST_E_BAD_DIGEST)?;
        let enc_alg_oid = parse_alg_id_oid(enc_alg).unwrap_or(OID_RSA_ENCRYPTION);
        let enc_digest = *kids.get(pos + 1).ok_or(TRUST_E_BAD_DIGEST)?;
        if enc_digest.tag != 0x04 {
            return Err(TRUST_E_BAD_DIGEST);
        }

        if let Some(aa) = auth_attrs {
            let mut md_count = 0usize;
            let mut ct_count = 0usize;
            for attr in der_children_bounded(aa.val, MAX_CMS_AUTH_ATTRS).ok_or(TRUST_E_BAD_DIGEST)? {
                if attr.tag != 0x30 {
                    continue;
                }
                let ak = der_children_bounded(attr.val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                if ak.len() >= 2 && ak[0].tag == 0x06 && ak[1].tag == 0x31 {
                    if ak[0].val == OID_MESSAGE_DIGEST {
                        let vals = der_children_bounded(ak[1].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                        let expected_content_md = si_digest.hash(spc_seq.val);
                        if vals.len() != 1
                            || vals[0].tag != 0x04
                            || vals[0].val != expected_content_md.as_slice()
                        {
                            return Err(TRUST_E_BAD_DIGEST);
                        }
                        md_count += 1;
                    } else if ak[0].val == OID_CONTENT_TYPE {
                        let vals = der_children_bounded(ak[1].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                        if vals.len() != 1
                            || vals[0].tag != 0x06
                            || vals[0].val != OID_SPC_INDIRECT_DATA
                        {
                            return Err(TRUST_E_BAD_DIGEST);
                        }
                        ct_count += 1;
                    }
                }
            }
            if md_count != 1 || ct_count != 1 {
                return Err(TRUST_E_BAD_DIGEST);
            }
            // Re-encode authenticatedAttributes with EXPLICIT SET tag (0x31) per RFC 2315 §9.3.
            let mut set_der = Vec::with_capacity(aa.raw.len());
            set_der.push(0x31);
            set_der.extend_from_slice(&aa.raw[1..]);
            let attr_hash = si_digest.hash(&set_der);
            if !rsa_pub.verify_pkcs1(Some(si_digest), &attr_hash, enc_digest.val) {
                return Err(TRUST_E_BAD_DIGEST);
            }
        } else {
            // Per RFC 5652 §5.3 & Authenticode spec, signedAttrs MUST be present for non-id-data
            // content types (Authenticode always uses OID_SPC_INDIRECT_DATA).
            return Err(TRUST_E_BAD_DIGEST);
        }
        let unauth_attrs = kids.get(pos + 2).copied().filter(|e| e.tag == 0xA1);
        let timestamp = extract_verified_timestamp(unauth_attrs, enc_digest.val, &certs);
        verified_signer = Some((
            cert_idx,
            VerifiedSigner {
                hash_alg_oid_str: decode_oid_str(hash_alg_oid),
                enc_alg_oid_str: decode_oid_str(enc_alg_oid),
                encrypted_hash: enc_digest.val.to_vec(),
            },
            timestamp,
        ));
        break;
    }

    let Some((mut cur_idx, signer, timestamp)) = verified_signer else {
        return Err(TRUST_E_BAD_DIGEST);
    };

    // Step 4: Verify certificate chain links present in the CMS bundle, ordering leaf first.
    let to_verified = |c: &ParsedCert<'_>| VerifiedCert {
        version: c.version,
        raw_der: c.raw_der.to_vec(),
        serial_val: c.serial_val.to_vec(),
        sig_alg_oid_str: decode_oid_str(c.sig_alg_oid),
        issuer_raw: c.issuer_raw.to_vec(),
        not_before: c.not_before,
        not_after: c.not_after,
        subject_raw: c.subject_raw.to_vec(),
        spki_alg_oid_str: decode_oid_str(c.spki_alg_oid),
        spki_key_bytes: c.spki_key_bytes.to_vec(),
        spki_unused_bits: c.spki_unused_bits,
        self_signed: c.issuer_raw == c.subject_raw,
    };
    let signer_idx = cur_idx;
    let mut chain = vec![to_verified(&certs[cur_idx])];
    let mut visited = vec![cur_idx];
    for _ in 0..16 {
        let cur = &certs[cur_idx];
        if cur.issuer_raw == cur.subject_raw {
            break; // self-signed root
        }
        // Prefer a self-signed root cert over a cross-signed cert when both share the issuer DN.
        let parent_idx = certs
            .iter()
            .enumerate()
            .position(|(i, c)| {
                !visited.contains(&i)
                    && c.subject_raw == cur.issuer_raw
                    && c.issuer_raw == c.subject_raw
                    && c.raw_der != cur.raw_der
            })
            .or_else(|| {
                certs.iter().enumerate().position(|(i, c)| {
                    !visited.contains(&i) && c.subject_raw == cur.issuer_raw && c.raw_der != cur.raw_der
                })
            });
        let Some(parent_idx) = parent_idx else {
            break; // stops at external root CA (not embedded in PKCS#7 bundle)
        };
        let parent = &certs[parent_idx];
        if let (Some(ref pub_key), Some(sig_dig)) = (&parent.rsa_pub, rsa_sig_digest_from_oid(cur.sig_alg_oid)) {
            let tbs_hash = sig_dig.hash(cur.tbs_raw);
            if !pub_key.verify_pkcs1(Some(sig_dig), &tbs_hash, cur.sig_bytes) {
                return Err(CERT_E_CHAINING);
            }
        }
        visited.push(parent_idx);
        chain.push(to_verified(parent));
        cur_idx = parent_idx;
    }

    let mut all_certs_der: Vec<Vec<u8>> = Vec::with_capacity(certs.len());
    all_certs_der.push(certs[signer_idx].raw_der.to_vec());
    for (i, c) in certs.iter().enumerate() {
        if i != signer_idx {
            all_certs_der.push(c.raw_der.to_vec());
        }
    }
    Ok(VerifiedAuthenticode {
        certs: chain,
        all_certs_der,
        signer,
        object_digest_alg_oid: Some(decode_oid_str(spc_alg_oid)),
        timestamp,
    })
}

pub(crate) struct ParsedSignerInfo {
    pub signer_info_raw: Vec<u8>,
}

pub(crate) struct ParsedPkcs7Info {
    pub certs_der: Vec<Vec<u8>>,
    pub signers: Vec<ParsedSignerInfo>,
    pub embedded_in_pe: bool,
}

fn extract_pe_pkcs7_slice(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(bytes[0x3C..0x40].try_into().ok()?) as usize;
    if pe_off + 24 + 96 > bytes.len() || &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let opt = pe_off + 24;
    let magic = u16::from_le_bytes(bytes[opt..opt + 2].try_into().ok()?);
    let dd_off = match magic {
        0x10B => opt + 96,
        0x20B => opt + 112,
        _ => return None,
    };
    let sec_dir_off = dd_off + 4 * 8;
    if sec_dir_off + 8 > bytes.len() {
        return None;
    }
    let sec_off = u32::from_le_bytes(bytes[sec_dir_off..sec_dir_off + 4].try_into().ok()?) as usize;
    let sec_sz = u32::from_le_bytes(bytes[sec_dir_off + 4..sec_dir_off + 8].try_into().ok()?) as usize;
    if sec_off == 0 || sec_sz < 8 || sec_off < sec_dir_off + 8 || sec_off.saturating_add(sec_sz) > bytes.len() {
        return None;
    }
    let dw_len = u32::from_le_bytes(bytes[sec_off..sec_off + 4].try_into().ok()?) as usize;
    let w_cert_type = u16::from_le_bytes(bytes[sec_off + 6..sec_off + 8].try_into().ok()?);
    if w_cert_type != WIN_CERT_TYPE_PKCS_SIGNED_DATA || dw_len < 8 || dw_len > sec_sz {
        return None;
    }
    Some(&bytes[sec_off + 8..sec_off + dw_len])
}

fn parse_pkcs7_signed_data(pkcs7_raw: &[u8], embedded_in_pe: bool) -> Option<ParsedPkcs7Info> {
    let (ci, _) = parse_der_elem(pkcs7_raw)?;
    if ci.tag != 0x30 {
        return None;
    }
    let ci_kids = der_children_bounded(ci.val, 8)?;
    if ci_kids.len() < 2 || ci_kids[0].tag != 0x06 || ci_kids[0].val != OID_SIGNED_DATA || ci_kids[1].tag != 0xA0 {
        return None;
    }
    let (sd_seq, _) = parse_der_elem(ci_kids[1].val)?;
    if sd_seq.tag != 0x30 {
        return None;
    }
    let sd_kids = der_children_bounded(sd_seq.val, 16)?;
    if sd_kids.len() < 4 {
        return None;
    }
    let mut certs_der = Vec::new();
    let mut raw_cert_count = 0usize;
    let mut raw_signer_count = 0usize;
    let mut signers = Vec::new();
    for &elem in &sd_kids[3..] {
        if elem.tag == 0xA0 {
            let remaining = MAX_CMS_CERTS.saturating_sub(raw_cert_count);
            let cert_elems = der_children_bounded(elem.val, remaining)?;
            raw_cert_count += cert_elems.len();
            for ce in cert_elems {
                if parse_x509_cert(ce).is_some() {
                    certs_der.push(ce.raw.to_vec());
                }
            }
        } else if elem.tag == 0x31 {
            let remaining = MAX_CMS_SIGNERS.saturating_sub(raw_signer_count);
            let si_list = der_children_bounded(elem.val, remaining)?;
            raw_signer_count += si_list.len();
            for si in si_list {
                if si.tag != 0x30 {
                    continue;
                }
                let Some(kids) = der_children_bounded(si.val, 16) else { continue };
                if kids.len() < 5 || kids[1].tag != 0x30 {
                    continue;
                }
                let Some(ias) = der_children_bounded(kids[1].val, 4) else { continue };
                if ias.len() < 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
                    continue;
                }
                signers.push(ParsedSignerInfo {
                    signer_info_raw: si.raw.to_vec(),
                });
            }
        }
    }
    Some(ParsedPkcs7Info {
        certs_der,
        signers,
        embedded_in_pe,
    })
}

/// Extract embedded PE Authenticode PKCS#7 `SignedData` or parse a standalone DER PKCS#7 `SignedData` blob.
pub(crate) fn parse_pkcs7_or_pe_authenticode(bytes: &[u8]) -> Option<ParsedPkcs7Info> {
    if let Some(pkcs7) = extract_pe_pkcs7_slice(bytes) {
        return parse_pkcs7_signed_data(pkcs7, true);
    }
    parse_pkcs7_signed_data(bytes, false)
}

/// Parse a standalone DER-encoded PKCS#7 `SignedData` blob (used by `CERT_STORE_PROV_PKCS7`).
pub(crate) fn parse_standalone_pkcs7_info(bytes: &[u8]) -> Option<ParsedPkcs7Info> {
    parse_pkcs7_signed_data(bytes, false)
}

/// Extract an X.509 attribute string (e.g. CN = `2.5.4.3`, O = `2.5.4.10`, OU = `2.5.4.11`)
/// from a DER-encoded `Name` (`SEQUENCE OF RelativeDistinguishedName`).
pub(crate) fn extract_dn_attr(dn_der: &[u8], target_oid: &[u8]) -> Option<String> {
    let (seq, _) = parse_der_elem(dn_der)?;
    if seq.tag != 0x30 {
        return None;
    }
    for rdn in der_children_bounded(seq.val, 64)? {
        if rdn.tag != 0x31 {
            continue;
        }
        for atv in der_children_bounded(rdn.val, 16)? {
            if atv.tag != 0x30 {
                continue;
            }
            let kids = der_children_bounded(atv.val, 8)?;
            if kids.len() >= 2 && kids[0].tag == 0x06 && kids[0].val == target_oid {
                return decode_asn1_string(kids[1]);
            }
        }
    }
    None
}

/// Format a DER-encoded X.509 `Name` into a comma-separated string (e.g. `CN=..., O=...`).
pub(crate) fn format_dn(dn_der: &[u8]) -> Option<String> {
    let (seq, _) = parse_der_elem(dn_der)?;
    if seq.tag != 0x30 {
        return None;
    }
    let mut parts = Vec::new();
    for rdn in der_children_bounded(seq.val, 64)? {
        if rdn.tag != 0x31 {
            continue;
        }
        for atv in der_children_bounded(rdn.val, 16)? {
            if atv.tag != 0x30 {
                continue;
            }
            let kids = der_children_bounded(atv.val, 8)?;
            if kids.len() >= 2 && kids[0].tag == 0x06 {
                if let Some(val) = decode_asn1_string(kids[1]) {
                    let key = match kids[0].val {
                        [0x55, 0x04, 0x03] => "CN",
                        [0x55, 0x04, 0x06] => "C",
                        [0x55, 0x04, 0x07] => "L",
                        [0x55, 0x04, 0x08] => "S",
                        [0x55, 0x04, 0x0A] => "O",
                        [0x55, 0x04, 0x0B] => "OU",
                        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x01] => "E",
                        _ => continue,
                    };
                    parts.push(format!("{key}={val}"));
                }
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Parse an ASCII dotted OID (e.g. `"2.5.4.3"` or `"2.999.3"`) into DER OID value bytes.
pub(crate) fn encode_oid_str(s: &str) -> Option<Vec<u8>> {
    let push_base128 = |out: &mut Vec<u8>, mut v: u128| {
        let mut buf = [0u8; 20];
        let mut k = 0usize;
        buf[k] = (v & 0x7F) as u8;
        k += 1;
        v >>= 7;
        while v > 0 {
            buf[k] = ((v & 0x7F) as u8) | 0x80;
            k += 1;
            v >>= 7;
        }
        while k > 0 {
            k -= 1;
            out.push(buf[k]);
        }
    };
    let mut nums = s.split('.').map(|p| p.parse::<u128>().ok());
    let first = nums.next()??;
    let second = nums.next()??;
    if first > 2 || (first < 2 && second >= 40) {
        return None;
    }
    let combined = first.checked_mul(40)?.checked_add(second)?;
    let mut out = Vec::new();
    push_base128(&mut out, combined);
    for n in nums {
        push_base128(&mut out, n?);
    }
    Some(out)
}

fn decode_asn1_string(elem: DerElem<'_>) -> Option<String> {
    match elem.tag {
        0x0C | 0x13 | 0x16 | 0x14 => Some(String::from_utf8_lossy(elem.val).into_owned()),
        0x1E if elem.val.len() % 2 == 0 => {
            // BMPString (UTF-16BE)
            let units: Vec<u16> = elem.val.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            Some(String::from_utf16_lossy(&units))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Windows-ABI CERT_CONTEXT / CERT_INFO / CERT_CHAIN_CONTEXT / CRYPT_PROVIDER_SGNR
// ---------------------------------------------------------------------------

#[repr(C)]
pub(crate) struct CryptDataBlob {
    pub cb_data: u32,
    pub pb_data: *const u8,
}

#[repr(C)]
pub(crate) struct CryptAlgId {
    pub psz_obj_id: *const u8,
    pub parameters: CryptDataBlob,
}

#[repr(C)]
pub(crate) struct CryptBitBlob {
    pub cb_data: u32,
    pub pb_data: *const u8,
    pub c_unused_bits: u32,
}

#[repr(C)]
pub(crate) struct CertPublicKeyInfo {
    pub algorithm: CryptAlgId,
    pub public_key: CryptBitBlob,
}

#[repr(C)]
pub(crate) struct CertInfo {
    pub dw_version: u32,
    pub serial_number: CryptDataBlob,
    pub signature_algorithm: CryptAlgId,
    pub issuer: CryptDataBlob,
    pub not_before: u64,
    pub not_after: u64,
    pub subject: CryptDataBlob,
    pub subject_public_key_info: CertPublicKeyInfo,
    pub issuer_unique_id: CryptBitBlob,
    pub subject_unique_id: CryptBitBlob,
    pub c_extension: u32,
    pub rg_extension: *mut c_void,
}

#[repr(C)]
pub(crate) struct CertContext {
    pub dw_cert_encoding_type: u32,
    pub pb_cert_encoded: *const u8,
    pub cb_cert_encoded: u32,
    pub p_cert_info: *mut CertInfo,
    pub h_cert_store: *mut c_void,
}

#[repr(C)]
pub(crate) struct CertTrustStatus {
    pub dw_error_status: u32,
    pub dw_info_status: u32,
}

#[repr(C)]
pub(crate) struct CertChainElement {
    pub cb_size: u32,
    pub p_cert_context: *const CertContext,
    pub trust_status: CertTrustStatus,
    pub p_revocation_info: *mut c_void,
    pub p_issuance_usage: *mut c_void,
    pub p_application_usage: *mut c_void,
    pub pwsz_extended_error_info: *const u16,
}

#[repr(C)]
pub(crate) struct CertSimpleChain {
    pub cb_size: u32,
    pub trust_status: CertTrustStatus,
    pub c_element: u32,
    pub rgp_element: *const *const CertChainElement,
    pub p_trust_list_info: *mut c_void,
    pub f_has_revocation_freshness_time: i32,
    pub dw_revocation_freshness_time: u32,
}

#[repr(C)]
pub(crate) struct CertChainContext {
    pub cb_size: u32,
    pub trust_status: CertTrustStatus,
    pub c_chain: u32,
    pub rgp_chain: *const *const CertSimpleChain,
    pub c_lower_quality_chain_context: u32,
    pub rgp_lower_quality_chain_context: *mut c_void,
    pub f_has_revocation_freshness_time: i32,
    pub dw_revocation_freshness_time: u32,
    pub dw_create_flags: u32,
    pub chain_id: [u8; 16],
}

/// Heap-pinned Windows `CERT_CONTEXT` + `CERT_INFO` + backing DER slices.
///
/// All inner pointers reference heap allocations (`Box<[u8]>`, `Box<CertInfo>`) so moving
/// `OwnedCertContext` never invalidates the exposed `*const CertContext` pointer.
pub(crate) struct OwnedCertContext {
    der_blob: Box<[u8]>,
    _serial_le: Box<[u8]>,
    issuer_blob: Box<[u8]>,
    subject_blob: Box<[u8]>,
    _sig_oid_cstr: Box<[u8]>,
    _spki_oid_cstr: Box<[u8]>,
    _spki_alg_params: Box<[u8]>,
    _spki_key_blob: Box<[u8]>,
    spki_raw_der: Box<[u8]>,
    cert_info: Box<CertInfo>,
    cert_context: Box<CertContext>,
}

unsafe impl Send for OwnedCertContext {}
unsafe impl Sync for OwnedCertContext {}

impl OwnedCertContext {
    pub fn as_ptr(&self) -> *const CertContext {
        &*self.cert_context as *const CertContext
    }

    pub fn as_mut_ptr(&self) -> *mut CertContext {
        &*self.cert_context as *const CertContext as *mut CertContext
    }

    pub fn spki_ptr(&self) -> usize {
        (&self.cert_info.subject_public_key_info) as *const CertPublicKeyInfo as usize
    }

    pub fn spki_raw_der(&self) -> &[u8] {
        &self.spki_raw_der
    }

    pub fn raw_der(&self) -> &[u8] {
        &self.der_blob
    }

    pub fn is_self_signed(&self) -> bool {
        !self.issuer_blob.is_empty() && self.issuer_blob == self.subject_blob
    }
}

/// Parse a DER-encoded X.509 certificate into a standalone, Win64 ABI-exact `OwnedCertContext`.
pub(crate) fn build_owned_cert_context(der: &[u8], h_cert_store: *mut c_void) -> Option<OwnedCertContext> {
    let (elem, _) = parse_der_elem(der)?;
    let parsed = parse_x509_cert(elem)?;

    let der_blob = parsed.raw_der.to_vec().into_boxed_slice();
    // Windows CERT_INFO.SerialNumber is little-endian bytes.
    let mut ser_le = parsed.serial_val.to_vec();
    ser_le.reverse();
    let serial_le = ser_le.into_boxed_slice();
    let issuer_blob = parsed.issuer_raw.to_vec().into_boxed_slice();
    let subject_blob = parsed.subject_raw.to_vec().into_boxed_slice();

    let mut sig_oid_v = decode_oid_str(parsed.sig_alg_oid).into_bytes();
    sig_oid_v.push(0);
    let sig_oid_cstr = sig_oid_v.into_boxed_slice();

    let mut spki_oid_v = decode_oid_str(parsed.spki_alg_oid).into_bytes();
    spki_oid_v.push(0);
    let spki_oid_cstr = spki_oid_v.into_boxed_slice();

    let spki_alg_params = parsed.spki_alg_params.to_vec().into_boxed_slice();
    let spki_key_blob = parsed.spki_key_bytes.to_vec().into_boxed_slice();
    let spki_raw_der = parsed.spki_raw.to_vec().into_boxed_slice();

    let params_ptr = if spki_alg_params.is_empty() {
        std::ptr::null()
    } else {
        spki_alg_params.as_ptr()
    };

    let cert_info = Box::new(CertInfo {
        dw_version: parsed.version,
        serial_number: CryptDataBlob {
            cb_data: serial_le.len() as u32,
            pb_data: serial_le.as_ptr(),
        },
        signature_algorithm: CryptAlgId {
            psz_obj_id: sig_oid_cstr.as_ptr(),
            parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
        },
        issuer: CryptDataBlob {
            cb_data: issuer_blob.len() as u32,
            pb_data: issuer_blob.as_ptr(),
        },
        not_before: parsed.not_before,
        not_after: parsed.not_after,
        subject: CryptDataBlob {
            cb_data: subject_blob.len() as u32,
            pb_data: subject_blob.as_ptr(),
        },
        subject_public_key_info: CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: spki_oid_cstr.as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: spki_alg_params.len() as u32,
                    pb_data: params_ptr,
                },
            },
            public_key: CryptBitBlob {
                cb_data: spki_key_blob.len() as u32,
                pb_data: spki_key_blob.as_ptr(),
                c_unused_bits: parsed.spki_unused_bits,
            },
        },
        issuer_unique_id: CryptBitBlob { cb_data: 0, pb_data: std::ptr::null(), c_unused_bits: 0 },
        subject_unique_id: CryptBitBlob { cb_data: 0, pb_data: std::ptr::null(), c_unused_bits: 0 },
        c_extension: 0,
        rg_extension: std::ptr::null_mut(),
    });

    let cert_context = Box::new(CertContext {
        dw_cert_encoding_type: X509_ASN_ENCODING,
        pb_cert_encoded: der_blob.as_ptr(),
        cb_cert_encoded: der_blob.len() as u32,
        p_cert_info: &*cert_info as *const CertInfo as *mut CertInfo,
        h_cert_store,
    });

    Some(OwnedCertContext {
        der_blob,
        _serial_le: serial_le,
        issuer_blob,
        subject_blob,
        _sig_oid_cstr: sig_oid_cstr,
        _spki_oid_cstr: spki_oid_cstr,
        _spki_alg_params: spki_alg_params,
        _spki_key_blob: spki_key_blob,
        spki_raw_der,
        cert_info,
        cert_context,
    })
}

#[repr(C)]
struct CryptProviderCert {
    cb_struct: u32,
    p_cert: *const CertContext,
    f_commercial: i32,
    f_trusted_root: i32,
    f_self_signed: i32,
    f_test_cert: i32,
    dw_revoked_reason: u32,
    dw_confidence: u32,
    dw_error: u32,
    p_trust_list_context: *mut c_void,
    f_trust_list_signer_cert: i32,
    p_ctl_context: *mut c_void,
    dw_ctl_error: u32,
    f_is_cyclic: i32,
    p_chain_element: *const CertChainElement,
}

#[repr(C)]
struct CryptProviderSgnr {
    cb_struct: u32,
    sft_verify_as_of: [u32; 2],
    cs_cert_chain: u32,
    pas_cert_chain: *const CryptProviderCert,
    dw_signer_type: u32,
    ps_signer: *mut c_void,
    dw_error: u32,
    cs_counter_signers: u32,
    pas_counter_signers: *mut c_void,
    p_chain_context: *const CertChainContext,
}

#[repr(C)]
pub(crate) struct CmsgSignerInfo {
    pub dw_version: u32,
    pub issuer: CryptDataBlob,
    pub serial_number: CryptDataBlob,
    pub hash_algorithm: CryptAlgId,
    pub hash_encryption_algorithm: CryptAlgId,
    pub encrypted_hash: CryptDataBlob,
    pub auth_attrs_count: u32,
    pub auth_attrs_ptr: *mut c_void,
    pub unauth_attrs_count: u32,
    pub unauth_attrs_ptr: *mut c_void,
}

#[repr(C)]
struct CryptProviderData {
    cb_struct: u32,
    p_wintrust_data: *mut c_void,
    f_opened_file: i32,
    h_wnd_parent: *mut c_void,
    pg_action_id: *const u8,
    h_prov: usize,
    dw_error: u32,
    dw_reg_security_settings: u32,
    dw_reg_policy_settings: u32,
    ps_pfns: *mut c_void,
    cdw_trust_step_errors: u32,
    padw_trust_step_errors: *mut u32,
    ch_stores: u32,
    pah_stores: *mut c_void,
    dw_encoding: u32,
    h_msg: *mut c_void,
    cs_signers: u32,
    pas_signers: *const CryptProviderSgnr,
    cs_prov_priv_data: u32,
    pas_prov_priv_data: *mut c_void,
    dw_subject_choice: u32,
    p_pdsip: *mut c_void,
    psz_usage_oid: *const u8,
    f_recall_with_state: i32,
    sft_system_time: [u32; 2],
    psz_ctl_signer_usage_oid: *const u8,
    dw_prov_flags: u32,
    dw_final_error: u32,
    p_request_usage: *mut c_void,
    dw_trust_pub_settings: u32,
    dw_ui_state_flags: u32,
}

struct ProviderState {
    _der_blobs: Vec<Box<[u8]>>,
    _serial_blobs: Vec<Box<[u8]>>,
    _issuer_blobs: Vec<Box<[u8]>>,
    _subject_blobs: Vec<Box<[u8]>>,
    _oid_cstrs: Vec<Box<[u8]>>,
    _spki_key_blobs: Vec<Box<[u8]>>,
    _enc_hash_blob: Box<[u8]>,
    _cert_infos: Vec<Box<CertInfo>>,
    _cert_contexts: Vec<Box<CertContext>>,
    _chain_elements: Vec<Box<CertChainElement>>,
    _chain_element_ptrs: Box<[*const CertChainElement]>,
    _simple_chain: Box<CertSimpleChain>,
    _simple_chain_ptrs: Box<[*const CertSimpleChain]>,
    _chain_context: Box<CertChainContext>,
    _provider_certs: Box<[CryptProviderCert]>,
    _cmsg_signer: Box<CmsgSignerInfo>,
    _signer: Box<CryptProviderSgnr>,
    provider_data: Box<CryptProviderData>,
}

unsafe impl Send for ProviderState {}

static STATE_MAP: LazyLock<Mutex<HashMap<usize, Box<ProviderState>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn alloc_provider_state(verified: VerifiedAuthenticode, wintrust_data: *mut c_void) -> *mut c_void {
    let n = verified.certs.len();
    let mut der_blobs = Vec::with_capacity(n);
    let mut serial_blobs = Vec::with_capacity(n);
    let mut issuer_blobs = Vec::with_capacity(n);
    let mut subject_blobs = Vec::with_capacity(n);
    let mut oid_cstrs = Vec::with_capacity(n * 2 + 2);
    let mut spki_key_blobs = Vec::with_capacity(n);
    let mut cert_infos = Vec::with_capacity(n);
    let mut cert_contexts = Vec::with_capacity(n);
    let mut chain_elements = Vec::with_capacity(n);
    let mut chain_element_ptrs = Vec::with_capacity(n);
    let mut provider_certs_vec = Vec::with_capacity(n);

    let mut push_oid = |s: &str| -> *const u8 {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        let b = v.into_boxed_slice();
        let p = b.as_ptr();
        oid_cstrs.push(b);
        p
    };

    for (idx, c) in verified.certs.into_iter().enumerate() {
        let boxed_der = c.raw_der.into_boxed_slice();
        // Windows CERT_INFO.SerialNumber is little-endian bytes.
        let mut ser_le = c.serial_val;
        ser_le.reverse();
        let boxed_ser = ser_le.into_boxed_slice();
        let boxed_iss = c.issuer_raw.into_boxed_slice();
        let boxed_sub = c.subject_raw.into_boxed_slice();
        let boxed_spki = c.spki_key_bytes.into_boxed_slice();
        let sig_oid_ptr = push_oid(&c.sig_alg_oid_str);
        let spki_oid_ptr = push_oid(&c.spki_alg_oid_str);

        let ci = Box::new(CertInfo {
            dw_version: c.version,
            serial_number: CryptDataBlob { cb_data: boxed_ser.len() as u32, pb_data: boxed_ser.as_ptr() },
            signature_algorithm: CryptAlgId {
                psz_obj_id: sig_oid_ptr,
                parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
            },
            issuer: CryptDataBlob { cb_data: boxed_iss.len() as u32, pb_data: boxed_iss.as_ptr() },
            not_before: c.not_before,
            not_after: c.not_after,
            subject: CryptDataBlob { cb_data: boxed_sub.len() as u32, pb_data: boxed_sub.as_ptr() },
            subject_public_key_info: CertPublicKeyInfo {
                algorithm: CryptAlgId {
                    psz_obj_id: spki_oid_ptr,
                    parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
                },
                public_key: CryptBitBlob {
                    cb_data: boxed_spki.len() as u32,
                    pb_data: boxed_spki.as_ptr(),
                    c_unused_bits: c.spki_unused_bits,
                },
            },
            issuer_unique_id: CryptBitBlob { cb_data: 0, pb_data: std::ptr::null(), c_unused_bits: 0 },
            subject_unique_id: CryptBitBlob { cb_data: 0, pb_data: std::ptr::null(), c_unused_bits: 0 },
            c_extension: 0,
            rg_extension: std::ptr::null_mut(),
        });
        let cc = Box::new(CertContext {
            dw_cert_encoding_type: X509_ASN_ENCODING,
            pb_cert_encoded: boxed_der.as_ptr(),
            cb_cert_encoded: boxed_der.len() as u32,
            p_cert_info: &*ci as *const CertInfo as *mut CertInfo,
            h_cert_store: std::ptr::null_mut(),
        });
        let info_status = if c.self_signed { 0x0000_0108 } else { 0x0000_0100 };
        let ce = Box::new(CertChainElement {
            cb_size: std::mem::size_of::<CertChainElement>() as u32,
            p_cert_context: &*cc as *const CertContext,
            trust_status: CertTrustStatus { dw_error_status: 0, dw_info_status: info_status },
            p_revocation_info: std::ptr::null_mut(),
            p_issuance_usage: std::ptr::null_mut(),
            p_application_usage: std::ptr::null_mut(),
            pwsz_extended_error_info: std::ptr::null(),
        });
        let ce_ptr = &*ce as *const CertChainElement;
        let pc = CryptProviderCert {
            cb_struct: std::mem::size_of::<CryptProviderCert>() as u32,
            p_cert: &*cc as *const CertContext,
            f_commercial: 1,
            f_trusted_root: i32::from(c.self_signed || idx + 1 == n),
            f_self_signed: i32::from(c.self_signed),
            f_test_cert: 0,
            dw_revoked_reason: 0,
            dw_confidence: 0x1111_0000,
            dw_error: 0,
            p_trust_list_context: std::ptr::null_mut(),
            f_trust_list_signer_cert: 0,
            p_ctl_context: std::ptr::null_mut(),
            dw_ctl_error: 0,
            f_is_cyclic: 0,
            p_chain_element: ce_ptr,
        };
        der_blobs.push(boxed_der);
        serial_blobs.push(boxed_ser);
        issuer_blobs.push(boxed_iss);
        subject_blobs.push(boxed_sub);
        spki_key_blobs.push(boxed_spki);
        cert_infos.push(ci);
        cert_contexts.push(cc);
        chain_elements.push(ce);
        chain_element_ptrs.push(ce_ptr);
        provider_certs_vec.push(pc);
    }

    let hash_oid_ptr = push_oid(&verified.signer.hash_alg_oid_str);
    let enc_oid_ptr = push_oid(&verified.signer.enc_alg_oid_str);
    let enc_hash_blob = verified.signer.encrypted_hash.into_boxed_slice();
    let cmsg_signer = Box::new(CmsgSignerInfo {
        dw_version: 1,
        issuer: CryptDataBlob {
            cb_data: issuer_blobs[0].len() as u32,
            pb_data: issuer_blobs[0].as_ptr(),
        },
        serial_number: CryptDataBlob {
            cb_data: serial_blobs[0].len() as u32,
            pb_data: serial_blobs[0].as_ptr(),
        },
        hash_algorithm: CryptAlgId {
            psz_obj_id: hash_oid_ptr,
            parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
        },
        hash_encryption_algorithm: CryptAlgId {
            psz_obj_id: enc_oid_ptr,
            parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
        },
        encrypted_hash: CryptDataBlob {
            cb_data: enc_hash_blob.len() as u32,
            pb_data: enc_hash_blob.as_ptr(),
        },
        auth_attrs_count: 0,
        auth_attrs_ptr: std::ptr::null_mut(),
        unauth_attrs_count: 0,
        unauth_attrs_ptr: std::ptr::null_mut(),
    });

    let chain_element_ptrs = chain_element_ptrs.into_boxed_slice();
    let simple_chain = Box::new(CertSimpleChain {
        cb_size: std::mem::size_of::<CertSimpleChain>() as u32,
        trust_status: CertTrustStatus { dw_error_status: 0, dw_info_status: 0 },
        c_element: n as u32,
        rgp_element: chain_element_ptrs.as_ptr(),
        p_trust_list_info: std::ptr::null_mut(),
        f_has_revocation_freshness_time: 0,
        dw_revocation_freshness_time: 0,
    });
    let simple_chain_ptrs = vec![&*simple_chain as *const CertSimpleChain].into_boxed_slice();
    let chain_context = Box::new(CertChainContext {
        cb_size: std::mem::size_of::<CertChainContext>() as u32,
        trust_status: CertTrustStatus { dw_error_status: 0, dw_info_status: 0 },
        c_chain: 1,
        rgp_chain: simple_chain_ptrs.as_ptr(),
        c_lower_quality_chain_context: 0,
        rgp_lower_quality_chain_context: std::ptr::null_mut(),
        f_has_revocation_freshness_time: 0,
        dw_revocation_freshness_time: 0,
        dw_create_flags: 0,
        chain_id: [0; 16],
    });
    let provider_certs = provider_certs_vec.into_boxed_slice();
    let signer = Box::new(CryptProviderSgnr {
        cb_struct: std::mem::size_of::<CryptProviderSgnr>() as u32,
        sft_verify_as_of: [0, 0],
        cs_cert_chain: n as u32,
        pas_cert_chain: provider_certs.as_ptr(),
        dw_signer_type: 0,
        ps_signer: &*cmsg_signer as *const CmsgSignerInfo as *mut c_void,
        dw_error: 0,
        cs_counter_signers: 0,
        pas_counter_signers: std::ptr::null_mut(),
        p_chain_context: &*chain_context as *const CertChainContext,
    });
    let provider_data = Box::new(CryptProviderData {
        cb_struct: std::mem::size_of::<CryptProviderData>() as u32,
        p_wintrust_data: wintrust_data,
        f_opened_file: 1,
        h_wnd_parent: std::ptr::null_mut(),
        pg_action_id: WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
        h_prov: 0,
        dw_error: 0,
        dw_reg_security_settings: 0,
        dw_reg_policy_settings: 0,
        ps_pfns: std::ptr::null_mut(),
        cdw_trust_step_errors: 0,
        padw_trust_step_errors: std::ptr::null_mut(),
        ch_stores: 0,
        pah_stores: std::ptr::null_mut(),
        dw_encoding: X509_ASN_ENCODING | 0x0001_0000,
        h_msg: std::ptr::null_mut(),
        cs_signers: 1,
        pas_signers: &*signer as *const CryptProviderSgnr,
        cs_prov_priv_data: 0,
        pas_prov_priv_data: std::ptr::null_mut(),
        dw_subject_choice: WTD_CHOICE_FILE,
        p_pdsip: std::ptr::null_mut(),
        psz_usage_oid: std::ptr::null(),
        f_recall_with_state: 0,
        sft_system_time: [0, 0],
        psz_ctl_signer_usage_oid: std::ptr::null(),
        dw_prov_flags: 0,
        dw_final_error: 0,
        p_request_usage: std::ptr::null_mut(),
        dw_trust_pub_settings: 0,
        dw_ui_state_flags: 0,
    });
    let state = Box::new(ProviderState {
        _der_blobs: der_blobs,
        _serial_blobs: serial_blobs,
        _issuer_blobs: issuer_blobs,
        _subject_blobs: subject_blobs,
        _oid_cstrs: oid_cstrs,
        _spki_key_blobs: spki_key_blobs,
        _enc_hash_blob: enc_hash_blob,
        _cert_infos: cert_infos,
        _cert_contexts: cert_contexts,
        _chain_elements: chain_elements,
        _chain_element_ptrs: chain_element_ptrs,
        _simple_chain: simple_chain,
        _simple_chain_ptrs: simple_chain_ptrs,
        _chain_context: chain_context,
        _provider_certs: provider_certs,
        _cmsg_signer: cmsg_signer,
        _signer: signer,
        provider_data,
    });
    let handle = &*state as *const ProviderState as usize;
    STATE_MAP.lock().unwrap().insert(handle, state);
    handle as *mut c_void
}

/// Result of cryptographically verifying a standalone DER PKCS#7 SignedData blob.
struct StandalonePkcs7Result {
    verified: VerifiedAuthenticode,
    encap_content_type_oid: Vec<u8>,
    encap_content_der: Vec<u8>,
    all_certs_der: Vec<Vec<u8>>,
}

/// Verify a standalone DER PKCS#7 SignedData blob (and optional detached payload) for
/// `WTD_CHOICE_BLOB` / `WTD_CHOICE_CATALOG`.
///
/// NOTE: Callers MUST also validate the signer certificate chain via
/// `verify_pkcs7_signer_chain` before reporting `ERROR_SUCCESS`.
fn verify_standalone_pkcs7(
    pkcs7_raw: &[u8],
    detached_content: Option<&[u8]>,
) -> Result<StandalonePkcs7Result, i32> {
    verify_standalone_pkcs7_inner(pkcs7_raw, detached_content, true)
}

fn verify_standalone_pkcs7_inner(
    pkcs7_raw: &[u8],
    detached_content: Option<&[u8]>,
    allow_timestamps: bool,
) -> Result<StandalonePkcs7Result, i32> {
    let (ci, _) = parse_der_elem(pkcs7_raw).ok_or(TRUST_E_NOSIGNATURE)?;
    if ci.tag != 0x30 {
        return Err(TRUST_E_NOSIGNATURE);
    }
    let ci_kids = der_children_bounded(ci.val, 8).ok_or(TRUST_E_NOSIGNATURE)?;
    if ci_kids.len() < 2
        || ci_kids[0].tag != 0x06
        || ci_kids[0].val != OID_SIGNED_DATA
        || ci_kids[1].tag != 0xA0
    {
        return Err(TRUST_E_NOSIGNATURE);
    }
    let (sd_seq, _) = parse_der_elem(ci_kids[1].val).ok_or(TRUST_E_BAD_DIGEST)?;
    if sd_seq.tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let sd_kids = der_children_bounded(sd_seq.val, 16).ok_or(TRUST_E_BAD_DIGEST)?;
    if sd_kids.len() < 4 || sd_kids[2].tag != 0x30 {
        return Err(TRUST_E_BAD_DIGEST);
    }

    let eci_kids = der_children_bounded(sd_kids[2].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
    let encap_content_type_oid = eci_kids
        .first()
        .filter(|e| e.tag == 0x06)
        .map(|e| e.val.to_vec())
        .unwrap_or_default();
    let mut encap_content_der = Vec::new();
    let content_bytes: Vec<u8> = if let Some(d) = detached_content {
        d.to_vec()
    } else if let Some(ec) = eci_kids.get(1).filter(|e| e.tag == 0xA0) {
        if let Some((inner, _)) = parse_der_elem(ec.val) {
            // In RFC 5652 CMS, eContent is wrapped in OCTET STRING (0x04) whose value octets are
            // both the hashed content and the inner DER (e.g. CertificateTrustList). In legacy
            // PKCS#7 (e.g. makecat), structured eContent is placed directly as a SEQUENCE (0x30)
            // where messageDigest hashes inner.val while the DER object is inner.raw.
            encap_content_der = if inner.tag == 0x04 {
                inner.val.to_vec()
            } else {
                inner.raw.to_vec()
            };
            inner.val.to_vec()
        } else {
            encap_content_der = ec.val.to_vec();
            ec.val.to_vec()
        }
    } else {
        Vec::new()
    };

    let mut certs: Vec<ParsedCert<'_>> = Vec::new();
    let mut raw_cert_count = 0usize;
    let mut signer_infos_elem: Option<DerElem<'_>> = None;
    for &elem in &sd_kids[3..] {
        if elem.tag == 0xA0 {
            let remaining = MAX_CMS_CERTS.saturating_sub(raw_cert_count);
            let cert_elems = der_children_bounded(elem.val, remaining).ok_or(TRUST_E_BAD_DIGEST)?;
            raw_cert_count += cert_elems.len();
            for ce in cert_elems {
                if let Some(c) = parse_x509_cert(ce) {
                    certs.push(c);
                }
            }
        } else if elem.tag == 0x31 {
            signer_infos_elem = Some(elem);
        }
    }
    let si_set = signer_infos_elem.ok_or(TRUST_E_BAD_DIGEST)?;
    let si_list = der_children_bounded(si_set.val, MAX_CMS_SIGNERS).ok_or(TRUST_E_BAD_DIGEST)?;
    if si_list.is_empty() || certs.is_empty() {
        return Err(TRUST_E_BAD_DIGEST);
    }

    // Index parsed certificates by (issuer DER, normalized serial) for O(1) signer matching.
    let mut certs_by_ias: HashMap<(&[u8], &[u8]), usize> = HashMap::with_capacity(certs.len());
    for (idx, c) in certs.iter().enumerate() {
        certs_by_ias
            .entry((c.issuer_raw, strip_der_int_sign(c.serial_val)))
            .or_insert(idx);
    }

    let mut verified_signer: Option<(usize, VerifiedSigner, Option<VerifiedTimestamp>)> = None;
    for si in si_list {
        if si.tag != 0x30 {
            continue;
        }
        let kids = der_children_bounded(si.val, 16).ok_or(TRUST_E_BAD_DIGEST)?;
        if kids.len() < 5 || kids[1].tag != 0x30 {
            continue;
        }
        let ias = der_children_bounded(kids[1].val, 4).ok_or(TRUST_E_BAD_DIGEST)?;
        if ias.len() < 2 || ias[0].tag != 0x30 || ias[1].tag != 0x02 {
            continue;
        }
        let Some(&cert_idx) = certs_by_ias.get(&(ias[0].raw, strip_der_int_sign(ias[1].val))) else {
            continue;
        };
        let Some(ref rsa_pub) = certs[cert_idx].rsa_pub else {
            continue;
        };
        let hash_alg_oid = parse_alg_id_oid(kids[2]).ok_or(TRUST_E_BAD_DIGEST)?;
        let si_digest = digest_from_oid(hash_alg_oid).ok_or(TRUST_E_BAD_DIGEST)?;
        let mut pos = 3usize;
        let auth_attrs = if kids.get(pos).is_some_and(|e| e.tag == 0xA0) {
            pos += 1;
            Some(kids[pos - 1])
        } else {
            None
        };
        let enc_alg = *kids.get(pos).ok_or(TRUST_E_BAD_DIGEST)?;
        let enc_alg_oid = parse_alg_id_oid(enc_alg).unwrap_or(OID_RSA_ENCRYPTION);
        let enc_digest = *kids.get(pos + 1).ok_or(TRUST_E_BAD_DIGEST)?;
        if enc_digest.tag != 0x04 {
            return Err(TRUST_E_BAD_DIGEST);
        }

        if let Some(aa) = auth_attrs {
            // Per RFC 5652 §5.3 & §5.6: require exactly one content-type attribute matching
            // encapContentInfo.eContentType and exactly one message-digest matching hash(content).
            let mut md_count = 0usize;
            let mut ct_count = 0usize;
            let expected_md = si_digest.hash(&content_bytes);
            for attr in der_children_bounded(aa.val, MAX_CMS_AUTH_ATTRS).ok_or(TRUST_E_BAD_DIGEST)? {
                if attr.tag != 0x30 {
                    continue;
                }
                let ak = der_children_bounded(attr.val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                if ak.len() >= 2 && ak[0].tag == 0x06 && ak[1].tag == 0x31 {
                    if ak[0].val == OID_MESSAGE_DIGEST {
                        let vals = der_children_bounded(ak[1].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                        if vals.len() != 1
                            || vals[0].tag != 0x04
                            || vals[0].val != expected_md.as_slice()
                        {
                            return Err(TRUST_E_BAD_DIGEST);
                        }
                        md_count += 1;
                    } else if ak[0].val == OID_CONTENT_TYPE {
                        let vals = der_children_bounded(ak[1].val, 8).ok_or(TRUST_E_BAD_DIGEST)?;
                        if vals.len() != 1
                            || vals[0].tag != 0x06
                            || vals[0].val != encap_content_type_oid.as_slice()
                        {
                            return Err(TRUST_E_BAD_DIGEST);
                        }
                        ct_count += 1;
                    }
                }
            }
            if md_count != 1 || ct_count != 1 {
                return Err(TRUST_E_BAD_DIGEST);
            }
            let mut set_der = Vec::with_capacity(aa.raw.len());
            set_der.push(0x31);
            set_der.extend_from_slice(&aa.raw[1..]);
            let attr_hash = si_digest.hash(&set_der);
            if !rsa_pub.verify_pkcs1(Some(si_digest), &attr_hash, enc_digest.val) {
                return Err(TRUST_E_BAD_DIGEST);
            }
        } else {
            // Per RFC 5652 §5.3, signedAttrs MUST be present whenever eContentType != id-data.
            if encap_content_type_oid.as_slice() != OID_DATA {
                return Err(TRUST_E_BAD_DIGEST);
            }
            let content_hash = si_digest.hash(&content_bytes);
            if !rsa_pub.verify_pkcs1(Some(si_digest), &content_hash, enc_digest.val) {
                return Err(TRUST_E_BAD_DIGEST);
            }
        }
        let unauth_attrs = kids.get(pos + 2).copied().filter(|e| e.tag == 0xA1);
        let timestamp = if allow_timestamps {
            extract_verified_timestamp(unauth_attrs, enc_digest.val, &certs)
        } else {
            None
        };
        verified_signer = Some((
            cert_idx,
            VerifiedSigner {
                hash_alg_oid_str: decode_oid_str(hash_alg_oid),
                enc_alg_oid_str: decode_oid_str(enc_alg_oid),
                encrypted_hash: enc_digest.val.to_vec(),
            },
            timestamp,
        ));
        break;
    }

    let Some((signer_idx, signer, timestamp)) = verified_signer else {
        return Err(TRUST_E_BAD_DIGEST);
    };

    // Preserve ONLY the signer certificate followed by cryptographically verified issuer chain
    // links present in SignedData — never pass unrelated trailing certificates into the chain.
    let mut chain_indices = vec![signer_idx];
    let mut cur = signer_idx;
    for _ in 0..8 {
        if certs[cur].issuer_raw == certs[cur].subject_raw
            && super::crypt32::verify_cert_signed_by_der(certs[cur].raw_der, certs[cur].raw_der)
        {
            break;
        }
        // Prefer a cryptographically verified self-signed root if multiple certs share the DN.
        let next_idx = certs
            .iter()
            .enumerate()
            .position(|(i, c)| {
                !chain_indices.contains(&i)
                    && c.subject_raw == certs[cur].issuer_raw
                    && c.issuer_raw == c.subject_raw
                    && super::crypt32::verify_cert_signed_by_der(certs[cur].raw_der, c.raw_der)
            })
            .or_else(|| {
                certs.iter().enumerate().position(|(i, c)| {
                    !chain_indices.contains(&i)
                        && c.subject_raw == certs[cur].issuer_raw
                        && super::crypt32::verify_cert_signed_by_der(certs[cur].raw_der, c.raw_der)
                })
            });
        if let Some(next_idx) = next_idx {
            chain_indices.push(next_idx);
            cur = next_idx;
        } else {
            break;
        }
    }
    let chain_certs: Vec<VerifiedCert> = chain_indices
        .into_iter()
        .map(|idx| {
            let c = &certs[idx];
            VerifiedCert {
                version: c.version,
                raw_der: c.raw_der.to_vec(),
                serial_val: c.serial_val.to_vec(),
                sig_alg_oid_str: decode_oid_str(c.sig_alg_oid),
                issuer_raw: c.issuer_raw.to_vec(),
                not_before: c.not_before,
                not_after: c.not_after,
                subject_raw: c.subject_raw.to_vec(),
                spki_alg_oid_str: decode_oid_str(c.spki_alg_oid),
                spki_key_bytes: c.spki_key_bytes.to_vec(),
                spki_unused_bits: c.spki_unused_bits,
                self_signed: c.issuer_raw == c.subject_raw,
            }
        })
        .collect();
    // Preserve every embedded PKCS#7 certificate (signer first, followed by all other embedded
    // certificates) in `all_certs_der` as intermediate candidates for `CertGetCertificateChain`
    // so cross-signed / alternative issuer paths remain available when a self-signed CA variant
    // is untrusted. `CertGetCertificateChain` cryptographically authenticates the issuer path
    // and excludes unrelated certificates; `verified.certs` holds the primary display chain.
    let mut all_certs_der: Vec<Vec<u8>> = Vec::with_capacity(certs.len());
    all_certs_der.push(certs[signer_idx].raw_der.to_vec());
    for (i, c) in certs.iter().enumerate() {
        if i != signer_idx {
            all_certs_der.push(c.raw_der.to_vec());
        }
    }
    Ok(StandalonePkcs7Result {
        verified: VerifiedAuthenticode {
            certs: chain_certs,
            all_certs_der: all_certs_der.clone(),
            signer,
            object_digest_alg_oid: None,
            timestamp,
        },
        encap_content_type_oid,
        encap_content_der,
        all_certs_der,
    })
}

/// Validate the signer certificate of a cryptographically verified PKCS#7 message against
/// Windows trust chain & policy rules, supplying all embedded PKCS#7 certificates as
/// intermediate candidates.
/// Map `WINTRUST_DATA.fdwRevocationChecks` (+0x1C) and `WINTRUST_DATA.dwProvFlags` (+0x48)
/// into the corresponding `CertGetCertificateChain` `dwFlags` revocation bits.
fn map_wintrust_revocation_flags(fdw_revocation_checks: u32, dw_prov_flags: u32) -> u32 {
    let mut chain_flags = 0u32;
    if (dw_prov_flags & WTD_REVOCATION_CHECK_END_CERT) != 0 {
        chain_flags |= CERT_CHAIN_REVOCATION_CHECK_END_CERT;
    }
    if (dw_prov_flags & WTD_REVOCATION_CHECK_CHAIN) != 0 {
        chain_flags |= CERT_CHAIN_REVOCATION_CHECK_CHAIN;
    }
    if (dw_prov_flags & WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT) != 0 {
        chain_flags |= CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT;
    }
    if chain_flags == 0
        && (dw_prov_flags & WTD_REVOCATION_CHECK_NONE) == 0
        && (fdw_revocation_checks == WTD_REVOKE_WHOLECHAIN
            || fdw_revocation_checks != WTD_REVOKE_NONE)
    {
        // WTD_REVOKE_WHOLECHAIN (or any non-zero fdwRevocationChecks) checks the whole chain
        // excluding the trusted root, matching Windows WinTrust semantics.
        chain_flags |= CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT;
    }
    if (dw_prov_flags & WTD_CACHE_ONLY_URL_RETRIEVAL) != 0 {
        chain_flags |=
            CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY;
    }
    chain_flags
}

#[derive(Clone, Copy)]
struct GenericChainPolicy {
    h_chain_engine: *mut c_void,
    p_chain_para: *const c_void,
    dw_flags: u32,
    pfn_policy_callback: usize,
    pv_policy_arg: *mut c_void,
    wintrust_data: *mut c_void,
    action_guid: *const u8,
    prov_flags: u32,
    subject_choice: u32,
}

#[repr(C)]
struct WtdGenericChainPolicySignerInfo {
    cb_size: u32,
    _pad0: u32,
    p_chain_context: *const c_void,
    dw_signer_type: u32,
    _pad1: u32,
    p_msg_signer_info: *const c_void,
    dw_error: u32,
    c_counter_signer: u32,
    rgp_counter_signer: *const *const WtdGenericChainPolicySignerInfo,
}

/// Validate a cryptographically verified timestamp's TSA certificate chain against
/// `CERT_CHAIN_POLICY_AUTHENTICODE_TS` at `ts.signing_filetime`, requiring explicit
/// `id-kp-timeStamping` (`1.3.6.1.5.5.7.3.8`) EKU on the TSA leaf per RFC 3161 §2.3.
unsafe fn verify_tsa_timestamp_chain(
    ts: &VerifiedTimestamp,
    outer_all_certs_der: &[Vec<u8>],
    chain_flags: u32,
    generic_chain: Option<GenericChainPolicy>,
    p_crypto_policy: *const c_void,
) -> bool {
    let has_ts_eku = super::crypt32::cert_eku_oids(&ts.tsa_cert_der)
        .is_some_and(|oids| oids.iter().any(|o| o.as_slice() == OID_TIME_STAMPING));
    if !has_ts_eku {
        return false;
    }
    let tsa_ctx = super::crypt32::CertCreateCertificateContext(
        X509_ASN_ENCODING,
        ts.tsa_cert_der.as_ptr(),
        ts.tsa_cert_der.len() as u32,
    );
    if tsa_ctx.is_null() {
        return false;
    }
    let tsa_store = super::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
    if !tsa_store.is_null() {
        for der in ts.tsa_pool_der.iter().chain(outer_all_certs_der.iter()) {
            let _ = super::crypt32::CertAddEncodedCertificateToStore(
                tsa_store,
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
                4,
                std::ptr::null_mut(),
            );
        }
    }
    let tsa_generic = generic_chain.map(|mut gc| {
        gc.pfn_policy_callback = 0;
        gc.p_chain_para = std::ptr::null();
        gc
    });
    let stores = [tsa_store];
    let ts_ft = ts.signing_filetime;
    let rc = verify_cert_via_chain_policy(
        tsa_ctx,
        if tsa_store.is_null() { 0 } else { 1 },
        if tsa_store.is_null() {
            std::ptr::null()
        } else {
            stores.as_ptr()
        },
        &ts_ft as *const u64 as *const c_void,
        CERT_CHAIN_POLICY_AUTHENTICODE_TS,
        std::ptr::null(),
        chain_flags,
        tsa_generic,
        p_crypto_policy,
    );
    if !tsa_store.is_null() {
        super::crypt32::CertCloseStore(tsa_store, 0);
    }
    super::crypt32::CertFreeCertificateContext(tsa_ctx);
    rc == ERROR_SUCCESS
}

fn is_strong_digest_oid(oid: &str) -> bool {
    matches!(
        oid,
        "2.16.840.1.101.3.4.2.1" | "2.16.840.1.101.3.4.2.2" | "2.16.840.1.101.3.4.2.3"
    )
}

unsafe fn verify_pkcs7_signer_chain_with_crypto_policy(
    verified: &VerifiedAuthenticode,
    all_certs_der: &[Vec<u8>],
    policy_oid: usize,
    policy_extra: *const c_void,
    chain_flags: u32,
    dw_prov_flags: u32,
    generic_chain: Option<GenericChainPolicy>,
    p_crypto_policy: *const c_void,
) -> i32 {
    if !p_crypto_policy.is_null() {
        if !is_strong_digest_oid(&verified.signer.hash_alg_oid_str) {
            log::warn!(
                "WinVerifyTrust: rejected weak PKCS#7 SignerInfo digest {} under strong-sign pCryptoPolicy",
                verified.signer.hash_alg_oid_str
            );
            return TRUST_E_BAD_DIGEST;
        }
        if let Some(ref obj_oid) = verified.object_digest_alg_oid {
            if !is_strong_digest_oid(obj_oid) {
                log::warn!(
                    "WinVerifyTrust: rejected weak SpcIndirectData PE digest {obj_oid} under strong-sign pCryptoPolicy"
                );
                return TRUST_E_BAD_DIGEST;
            }
        }
    }
    let Some(leaf) = verified.certs.first() else {
        return TRUST_E_NOSIGNATURE;
    };
    let leaf_ctx = super::crypt32::CertCreateCertificateContext(
        X509_ASN_ENCODING,
        leaf.raw_der.as_ptr(),
        leaf.raw_der.len() as u32,
    );
    if leaf_ctx.is_null() {
        return CERT_E_CHAINING;
    }
    let extra_store = super::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
    if !extra_store.is_null() {
        for der in all_certs_der {
            let _ = super::crypt32::CertAddEncodedCertificateToStore(
                extra_store,
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
                4,
                std::ptr::null_mut(),
            );
        }
    }
    // Per MSDN WINTRUST_DATA: preserve timestamped signatures beyond signing certificate
    // expiration by evaluating the signer chain at the authenticated TSA signing time, unless
    // WTD_LIFETIME_SIGNING_FLAG or szOID_KP_LIFETIME_SIGNING restricts validity to the
    // certificate's lifetime.
    let lifetime_signing = (dw_prov_flags & WTD_LIFETIME_SIGNING_FLAG) != 0
        || super::crypt32::cert_eku_oids(&leaf.raw_der)
            .is_some_and(|oids| oids.iter().any(|o| o.as_slice() == OID_KP_LIFETIME_SIGNING));
    let verified_ts_ft: Option<u64> = if !lifetime_signing {
        verified.timestamp.as_ref().and_then(|ts| {
            verify_tsa_timestamp_chain(ts, all_certs_der, chain_flags, generic_chain, p_crypto_policy)
                .then_some(ts.signing_filetime)
        })
    } else {
        None
    };
    let p_time = verified_ts_ft
        .as_ref()
        .map_or(std::ptr::null(), |ft| ft as *const u64 as *const c_void);
    let stores = [extra_store];
    let rc = verify_cert_via_chain_policy(
        leaf_ctx,
        if extra_store.is_null() { 0 } else { 1 },
        if extra_store.is_null() { std::ptr::null() } else { stores.as_ptr() },
        p_time,
        policy_oid,
        policy_extra,
        chain_flags,
        generic_chain,
        p_crypto_policy,
    );
    if !extra_store.is_null() {
        super::crypt32::CertCloseStore(extra_store, 0);
    }
    super::crypt32::CertFreeCertificateContext(leaf_ctx);
    rc
}

/// Compute the PE Authenticode digest of `bytes` using `alg`, or `None` if `bytes` is not a PE.
fn compute_pe_authenticode_digest(bytes: &[u8], alg: Digest) -> Option<Vec<u8>> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(bytes[0x3C..0x40].try_into().ok()?) as usize;
    if pe_off + 24 + 96 > bytes.len() || &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let opt = pe_off + 24;
    let magic = u16::from_le_bytes(bytes[opt..opt + 2].try_into().ok()?);
    let dd_off = match magic {
        0x10B => opt + 96,
        0x20B => opt + 112,
        _ => return None,
    };
    let checksum_off = opt + 64;
    let sec_dir_off = dd_off + 4 * 8;
    if sec_dir_off + 8 > bytes.len() {
        return None;
    }
    let sec_off = u32::from_le_bytes(bytes[sec_dir_off..sec_dir_off + 4].try_into().ok()?) as usize;
    let sec_sz = u32::from_le_bytes(bytes[sec_dir_off + 4..sec_dir_off + 8].try_into().ok()?) as usize;
    if sec_off != 0 && sec_sz > 0 && sec_off >= sec_dir_off + 8 && sec_off.saturating_add(sec_sz) <= bytes.len() {
        Some(alg.hash_slices(&[
            &bytes[..checksum_off],
            &bytes[checksum_off + 4..sec_dir_off],
            &bytes[sec_dir_off + 8..sec_off],
            &bytes[sec_off + sec_sz..],
        ]))
    } else {
        Some(alg.hash_slices(&[
            &bytes[..checksum_off],
            &bytes[checksum_off + 4..sec_dir_off],
            &bytes[sec_dir_off + 8..],
        ]))
    }
}

struct CtlMemberEntry<'a> {
    subject_id: &'a [u8],
    digests: Vec<(Digest, &'a [u8])>,
}

/// Parse a DER-encoded Microsoft `CertificateTrustList` (`szOID_CTL`) into its `TrustedSubject`
/// entries and any signed `SPC_INDIRECT_DATA_OBJID` member digests.
const MAX_CTL_SUBJECTS: usize = 4096;

fn parse_ctl_entries(ctl_der: &[u8]) -> Option<Vec<CtlMemberEntry<'_>>> {
    let (seq, _) = parse_der_elem(ctl_der)?;
    if seq.tag != 0x30 {
        return None;
    }
    let kids = der_children_bounded(seq.val, 16)?;
    // CertificateTrustList ::= SEQUENCE { subjectUsage, [listId], [seqNum], thisUpdate, [nextUpdate],
    //   subjectAlgorithm, [trustedSubjects SEQUENCE OF TrustedSubject], [ctlExtensions [0]] }
    // Locate `trustedSubjects`: the SEQUENCE immediately after `subjectAlgorithm` (which itself is a
    // SEQUENCE starting with an OID, appearing after `thisUpdate` UTCTime/GeneralizedTime).
    let mut after_time = false;
    let mut after_alg = false;
    let mut subjects_seq: Option<DerElem<'_>> = None;
    for &elem in &kids {
        if elem.tag == 0x17 || elem.tag == 0x18 {
            after_time = true;
            continue;
        }
        if after_time && !after_alg && elem.tag == 0x30 {
            after_alg = true;
            continue;
        }
        if after_alg && elem.tag == 0x30 {
            subjects_seq = Some(elem);
            break;
        }
    }
    let mut entries = Vec::new();
    let Some(subj_seq) = subjects_seq else {
        return Some(entries);
    };
    let mut rest = subj_seq.val;
    let mut seen = 0usize;
    while !rest.is_empty() {
        if seen >= MAX_CTL_SUBJECTS {
            return None;
        }
        let (subj, next) = parse_der_elem(rest)?;
        rest = next;
        seen += 1;
        if subj.tag != 0x30 {
            continue;
        }
        let sk = der_children_bounded(subj.val, 8)?;
        if sk.is_empty() || sk[0].tag != 0x04 {
            continue;
        }
        let subject_id = sk[0].val;
        let mut digests = Vec::new();
        if let Some(attrs) = sk.get(1).filter(|e| e.tag == 0x31) {
            if let Some(attr_list) = der_children_bounded(attrs.val, 64) {
                for attr in attr_list {
                    if attr.tag != 0x30 {
                        continue;
                    }
                    let Some(ak) = der_children_bounded(attr.val, 8) else { continue };
                    if ak.len() < 2 || ak[0].tag != 0x06 || ak[0].val != OID_SPC_INDIRECT_DATA || ak[1].tag != 0x31 {
                        continue;
                    }
                    let Some(vals) = der_children_bounded(ak[1].val, 16) else { continue };
                    for v in vals {
                        if v.tag != 0x30 {
                            continue;
                        }
                        let Some(spc_kids) = der_children_bounded(v.val, 8) else { continue };
                        if spc_kids.len() < 2 || spc_kids[1].tag != 0x30 {
                            continue;
                        }
                        let Some(di_kids) = der_children_bounded(spc_kids[1].val, 8) else { continue };
                        if di_kids.len() < 2 || di_kids[1].tag != 0x04 {
                            continue;
                        }
                        if let Some(alg_oid) = parse_alg_id_oid(di_kids[0]) {
                            if let Some(alg) = digest_from_oid(alg_oid) {
                                digests.push((alg, di_kids[1].val));
                            }
                        }
                    }
                }
            }
        }
        entries.push(CtlMemberEntry { subject_id, digests });
    }
    Some(entries)
}

fn decode_hex_tag(tag: &str) -> Option<Vec<u8>> {
    let s = tag.trim();
    if s.is_empty() || s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn ctl_subject_id_matches_tag(subject_id: &[u8], digests: &[(Digest, &[u8])], tag: &str) -> bool {
    // Windows catalogs encode subjectIdentifier as:
    // 1) UTF-16LE text tag (with or without NUL),
    // 2) ASCII/UTF-8 text tag, or
    // 3) raw binary digest bytes (e.g. 20-byte SHA-1 / 32-byte SHA-256) referenced by a hex
    //    `pcwszMemberTag` string (or matching an SPC_INDIRECT_DATA member digest).
    if let Some(hex_bytes) = decode_hex_tag(tag) {
        if subject_id == hex_bytes.as_slice()
            || digests.iter().any(|&(_, d)| d == hex_bytes.as_slice())
        {
            return true;
        }
    }
    if subject_id.len() >= 2 && subject_id.len() % 2 == 0 {
        let mut u16s: Vec<u16> = subject_id
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        while u16s.last() == Some(&0) {
            u16s.pop();
        }
        if let Ok(s) = String::from_utf16(&u16s) {
            if s.eq_ignore_ascii_case(tag) {
                return true;
            }
        }
    }
    if let Ok(s) = std::str::from_utf8(subject_id) {
        if s.trim_end_matches('\0').eq_ignore_ascii_case(tag) {
            return true;
        }
    }
    false
}

/// Verify that a catalog member (identified by `member_tag` and either `calculated_hash` or
/// `member_bytes`) matches a signed entry in `ctl_der`.
fn verify_ctl_membership(
    ctl_der: &[u8],
    member_tag: Option<&str>,
    calculated_hash: Option<&[u8]>,
    member_bytes: Option<&[u8]>,
    require_strong_digest: bool,
) -> Result<(), i32> {
    if calculated_hash.is_none() && member_bytes.is_none() {
        return Err(TRUST_E_NOSIGNATURE);
    }
    let entries = parse_ctl_entries(ctl_der).ok_or(TRUST_E_SUBJECT_FORM_UNKNOWN)?;
    let mut matched_tag = false;
    let mut matched_weak_only = false;
    for entry in &entries {
        if let Some(tag) = member_tag {
            if !ctl_subject_id_matches_tag(entry.subject_id, &entry.digests, tag) {
                continue;
            }
            matched_tag = true;
        }
        // Check SPC_INDIRECT_DATA DigestInfo entries first.
        for &(alg, expected_digest) in &entry.digests {
            let strong = matches!(alg, Digest::Sha256 | Digest::Sha384 | Digest::Sha512);
            if let Some(calc) = calculated_hash {
                if calc == expected_digest {
                    if !require_strong_digest || strong {
                        return Ok(());
                    }
                    matched_weak_only = true;
                }
            }
            if let Some(bytes) = member_bytes {
                if let Some(pe_hash) = compute_pe_authenticode_digest(bytes, alg) {
                    if pe_hash.as_slice() == expected_digest {
                        if !require_strong_digest || strong {
                            return Ok(());
                        }
                        matched_weak_only = true;
                    }
                }
                if alg.hash(bytes).as_slice() == expected_digest {
                    if !require_strong_digest || strong {
                        return Ok(());
                    }
                    matched_weak_only = true;
                }
            }
        }
        // Fallback: some catalogs store raw member digest bytes directly in subjectIdentifier.
        if entry.digests.is_empty() {
            if let Some(calc) = calculated_hash {
                if calc == entry.subject_id {
                    if !require_strong_digest || calc.len() >= 32 {
                        return Ok(());
                    }
                    matched_weak_only = true;
                }
            }
        }
    }
    if matched_tag || matched_weak_only {
        Err(TRUST_E_BAD_DIGEST)
    } else {
        Err(TRUST_E_NOSIGNATURE)
    }
}

unsafe fn verify_cert_via_chain_policy(
    cert_ctx: *const c_void,
    ch_stores: u32,
    pah_stores: *const *mut c_void,
    p_time: *const c_void,
    policy_oid: usize,
    policy_extra: *const c_void,
    chain_flags: u32,
    generic_chain: Option<GenericChainPolicy>,
    p_crypto_policy: *const c_void,
) -> i32 {
    if cert_ctx.is_null() {
        return TRUST_E_NOSIGNATURE;
    }
    let extra_store = if ch_stores > 0 && !pah_stores.is_null() {
        let mem = super::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
        if !mem.is_null() {
            for i in 0..ch_stores as usize {
                let s = std::ptr::read_unaligned(pah_stores.add(i));
                // Preserve certificate context properties (including CERT_ENHKEY_USAGE_PROP_ID)
                // when consolidating caller-supplied verification stores.
                super::crypt32::copy_store_certs_with_properties(s, mem);
            }
        }
        mem
    } else {
        std::ptr::null_mut()
    };

    let h_chain_engine = generic_chain.map_or(std::ptr::null_mut(), |g| g.h_chain_engine);
    let base_chain_para = generic_chain.map_or(std::ptr::null(), |g| g.p_chain_para);
    let effective_chain_flags = chain_flags | generic_chain.map_or(0, |g| g.dw_flags);

    // Propagate `WINTRUST_SIGNATURE_SETTINGS.pCryptoPolicy` (`CERT_STRONG_SIGN_PARA`)
    // into `CERT_CHAIN_PARA.pStrongSignPara` (+0x50) so `CertGetCertificateChain` enforces
    // strong public-key sizes and signature algorithms across the full signer chain.
    let mut merged_chain_para = [0u8; 0x60];
    let mut extra_strong_check_needed = false;
    let p_chain_para = if !p_crypto_policy.is_null() {
        if !base_chain_para.is_null() {
            let orig_cb = std::ptr::read_unaligned(base_chain_para as *const u32) as usize;
            if orig_cb < 0x20 {
                if !extra_store.is_null() {
                    super::crypt32::CertCloseStore(extra_store, 0);
                }
                return CERT_E_CHAINING;
            }
            let copy_len = orig_cb.min(merged_chain_para.len());
            std::ptr::copy_nonoverlapping(
                base_chain_para as *const u8,
                merged_chain_para.as_mut_ptr(),
                copy_len,
            );
            let existing_strong = if orig_cb >= 0x58 {
                std::ptr::read_unaligned((base_chain_para as *const u8).add(0x50) as *const *const c_void)
            } else {
                std::ptr::null()
            };
            if !existing_strong.is_null() && existing_strong != p_crypto_policy {
                // Caller supplied both `CERT_CHAIN_PARA.pStrongSignPara` and a distinct
                // `WINTRUST_SIGNATURE_SETTINGS.pCryptoPolicy`: enforce both strictly.
                extra_strong_check_needed = true;
                base_chain_para
            } else {
                std::ptr::write_unaligned(merged_chain_para.as_mut_ptr() as *mut u32, 0x60u32);
                std::ptr::write_unaligned(
                    merged_chain_para.as_mut_ptr().add(0x50) as *mut *const c_void,
                    p_crypto_policy,
                );
                std::ptr::write_unaligned(merged_chain_para.as_mut_ptr().add(0x58) as *mut u32, 0u32);
                merged_chain_para.as_ptr() as *const c_void
            }
        } else {
            std::ptr::write_unaligned(merged_chain_para.as_mut_ptr() as *mut u32, 0x60u32);
            std::ptr::write_unaligned(
                merged_chain_para.as_mut_ptr().add(0x50) as *mut *const c_void,
                p_crypto_policy,
            );
            std::ptr::write_unaligned(merged_chain_para.as_mut_ptr().add(0x58) as *mut u32, 0u32);
            merged_chain_para.as_ptr() as *const c_void
        }
    } else {
        base_chain_para
    };

    if extra_strong_check_needed {
        let mut strong_only_para = [0u8; 0x60];
        std::ptr::write_unaligned(strong_only_para.as_mut_ptr() as *mut u32, 0x60u32);
        std::ptr::write_unaligned(
            strong_only_para.as_mut_ptr().add(0x50) as *mut *const c_void,
            p_crypto_policy,
        );
        let mut strong_chain: *mut c_void = std::ptr::null_mut();
        let strong_ok = super::crypt32::CertGetCertificateChain(
            h_chain_engine,
            cert_ctx,
            p_time,
            extra_store,
            strong_only_para.as_ptr() as *const c_void,
            effective_chain_flags,
            std::ptr::null_mut(),
            &mut strong_chain,
        );
        if strong_ok == 0 || strong_chain.is_null() {
            if !extra_store.is_null() {
                super::crypt32::CertCloseStore(extra_store, 0);
            }
            return CERT_E_CHAINING;
        }
        let mut strong_pol_para = [0u8; 0x18];
        std::ptr::write_unaligned(strong_pol_para.as_mut_ptr() as *mut u32, 0x18u32);
        let mut strong_pol_status = [0u8; 0x18];
        std::ptr::write_unaligned(strong_pol_status.as_mut_ptr() as *mut u32, 0x18u32);
        let strong_pol_ok = super::crypt32::CertVerifyCertificateChainPolicy(
            policy_oid as *const u8,
            strong_chain,
            strong_pol_para.as_ptr() as *const c_void,
            strong_pol_status.as_mut_ptr() as *mut c_void,
        );
        let strong_err = std::ptr::read_unaligned(strong_pol_status.as_ptr().add(4) as *const u32);
        super::crypt32::CertFreeCertificateChain(strong_chain);
        if strong_pol_ok == 0 || strong_err != 0 {
            if !extra_store.is_null() {
                super::crypt32::CertCloseStore(extra_store, 0);
            }
            return if strong_err != 0 { strong_err as i32 } else { CERT_E_CHAINING };
        }
    }

    let mut chain_ctx: *mut c_void = std::ptr::null_mut();
    let ok = super::crypt32::CertGetCertificateChain(
        h_chain_engine,
        cert_ctx,
        p_time,
        extra_store,
        p_chain_para,
        effective_chain_flags,
        std::ptr::null_mut(),
        &mut chain_ctx,
    );
    if !extra_store.is_null() {
        super::crypt32::CertCloseStore(extra_store, 0);
    }
    if ok == 0 || chain_ctx.is_null() {
        return CERT_E_CHAINING;
    }

    // Per MSDN WINTRUST_ACTION_GENERIC_CHAIN_VERIFY / WTD_GENERIC_CHAIN_POLICY_DATA:
    // if the caller supplied a custom final-policy callback, build a valid CRYPT_PROVIDER_DATA
    // context (even when WTD_STATEACTION_VERIFY was not requested), invoke the callback with
    // `pProvData` and the built signer chain context, and return its HRESULT.
    if let Some(gc) = generic_chain {
        if gc.pfn_policy_callback != 0 {
            let mut trust_step_errors = [0u32; 8];
            let prov_cert = CryptProviderCert {
                cb_struct: std::mem::size_of::<CryptProviderCert>() as u32,
                p_cert: cert_ctx as *const CertContext,
                f_commercial: 1,
                f_trusted_root: 0,
                f_self_signed: 0,
                f_test_cert: 0,
                dw_revoked_reason: 0,
                dw_confidence: 0x1111_0000,
                dw_error: 0,
                p_trust_list_context: std::ptr::null_mut(),
                f_trust_list_signer_cert: 0,
                p_ctl_context: std::ptr::null_mut(),
                dw_ctl_error: 0,
                f_is_cyclic: 0,
                p_chain_element: std::ptr::null(),
            };
            let sft_as_of = if p_time.is_null() {
                [0u32, 0u32]
            } else {
                let ft = std::ptr::read_unaligned(p_time as *const u64);
                [ft as u32, (ft >> 32) as u32]
            };
            let prov_signer = CryptProviderSgnr {
                cb_struct: std::mem::size_of::<CryptProviderSgnr>() as u32,
                sft_verify_as_of: sft_as_of,
                cs_cert_chain: 1,
                pas_cert_chain: &prov_cert as *const CryptProviderCert,
                dw_signer_type: 0,
                ps_signer: std::ptr::null_mut(),
                dw_error: 0,
                cs_counter_signers: 0,
                pas_counter_signers: std::ptr::null_mut(),
                p_chain_context: chain_ctx as *const CertChainContext,
            };
            let mut prov_data = CryptProviderData {
                cb_struct: std::mem::size_of::<CryptProviderData>() as u32,
                p_wintrust_data: gc.wintrust_data,
                f_opened_file: 0,
                h_wnd_parent: std::ptr::null_mut(),
                pg_action_id: gc.action_guid,
                h_prov: 0,
                dw_error: 0,
                dw_reg_security_settings: 0,
                dw_reg_policy_settings: 0,
                ps_pfns: std::ptr::null_mut(),
                cdw_trust_step_errors: trust_step_errors.len() as u32,
                padw_trust_step_errors: trust_step_errors.as_mut_ptr(),
                ch_stores,
                pah_stores: pah_stores as *mut c_void,
                dw_encoding: X509_ASN_ENCODING | 0x0001_0000,
                h_msg: std::ptr::null_mut(),
                cs_signers: 1,
                pas_signers: &prov_signer as *const CryptProviderSgnr,
                cs_prov_priv_data: 0,
                pas_prov_priv_data: std::ptr::null_mut(),
                dw_subject_choice: gc.subject_choice,
                p_pdsip: std::ptr::null_mut(),
                psz_usage_oid: std::ptr::null(),
                f_recall_with_state: 0,
                sft_system_time: [0, 0],
                psz_ctl_signer_usage_oid: std::ptr::null(),
                dw_prov_flags: gc.prov_flags,
                dw_final_error: 0,
                p_request_usage: std::ptr::null_mut(),
                dw_trust_pub_settings: 0,
                dw_ui_state_flags: 0,
            };
            let signer_info = WtdGenericChainPolicySignerInfo {
                cb_size: std::mem::size_of::<WtdGenericChainPolicySignerInfo>() as u32,
                _pad0: 0,
                p_chain_context: chain_ctx as *const c_void,
                dw_signer_type: 0,
                _pad1: 0,
                p_msg_signer_info: std::ptr::null(),
                dw_error: 0,
                c_counter_signer: 0,
                rgp_counter_signer: std::ptr::null(),
            };
            let rgp_signer = [&signer_info as *const WtdGenericChainPolicySignerInfo];
            let cb_rc = crate::call_guest8(
                gc.pfn_policy_callback,
                &mut prov_data as *mut CryptProviderData as u64,
                0,
                prov_data.dw_reg_policy_settings as u64,
                1,
                rgp_signer.as_ptr() as u64,
                gc.pv_policy_arg as u64,
                0,
                0,
            ) as i32;
            super::crypt32::CertFreeCertificateChain(chain_ctx);
            return cb_rc;
        }
    }

    #[repr(C)]
    struct PolicyPara {
        cb_size: u32,
        dw_flags: u32,
        pv_extra_policy_para: *const c_void,
    }
    #[repr(C)]
    struct PolicyStatus {
        cb_size: u32,
        dw_error: u32,
        l_chain_index: i32,
        l_element_index: i32,
        pv_extra: *mut c_void,
    }
    let policy_para = PolicyPara {
        cb_size: std::mem::size_of::<PolicyPara>() as u32,
        dw_flags: 0,
        pv_extra_policy_para: policy_extra,
    };
    let p_para = if policy_extra.is_null() {
        std::ptr::null()
    } else {
        &policy_para as *const PolicyPara as *const c_void
    };
    let mut status = PolicyStatus {
        cb_size: std::mem::size_of::<PolicyStatus>() as u32,
        dw_error: 0,
        l_chain_index: -1,
        l_element_index: -1,
        pv_extra: std::ptr::null_mut(),
    };
    let pok = super::crypt32::CertVerifyCertificateChainPolicy(
        policy_oid as *const u8,
        chain_ctx,
        p_para,
        &mut status as *mut PolicyStatus as *mut c_void,
    );
    super::crypt32::CertFreeCertificateChain(chain_ctx);
    if pok == 0 {
        return CERT_E_CHAINING;
    }
    status.dw_error as i32
}

pub unsafe extern "win64" fn WinVerifyTrust(_hwnd: *mut c_void, action: *const u8, data: *mut c_void) -> i32 {
    if action.is_null() || data.is_null() {
        return TRUST_E_PROVIDER_UNKNOWN;
    }
    let mut guid = [0u8; 16];
    std::ptr::copy_nonoverlapping(action, guid.as_mut_ptr(), 16);

    let is_known_action = guid == WINTRUST_ACTION_GENERIC_VERIFY_V2
        || guid == WINTRUST_ACTION_TRUSTPROVIDER_TEST
        || guid == WINTRUST_ACTION_GENERIC_CERT_VERIFY
        || guid == WINTRUST_ACTION_GENERIC_CHAIN_VERIFY
        || guid == DRIVER_ACTION_VERIFY
        || guid == HTTPSPROV_ACTION;
    if !is_known_action {
        // Per MSDN: unknown trust action GUIDs return TRUST_E_ACTION_UNKNOWN.
        let a = super::guid_string(action);
        log::debug!("WinVerifyTrust(unknown action={a}) -> TRUST_E_ACTION_UNKNOWN");
        return TRUST_E_ACTION_UNKNOWN;
    }

    if guid == DRIVER_ACTION_VERIFY {
        // WHQL driver verification (`DRIVER_ACTION_VERIFY` / `DRIVER_VER_INFO`) enforces
        // Windows WHQL driver policy rather than ordinary Authenticode code signing; fail
        // closed honestly instead of accepting non-WHQL code-signing chains.
        log::debug!("WinVerifyTrust(DRIVER_ACTION_VERIFY) -> TRUST_E_PROVIDER_UNKNOWN");
        return TRUST_E_PROVIDER_UNKNOWN;
    }

    let base = data as *const u8;
    let cb_struct = std::ptr::read_unaligned(base as *const u32);
    if cb_struct < 0x40 {
        return TRUST_E_PROVIDER_UNKNOWN;
    }
    let fdw_revocation_checks = std::ptr::read_unaligned(base.add(0x1C) as *const u32);
    let union_choice = std::ptr::read_unaligned(base.add(0x20) as *const u32);
    let p_union = std::ptr::read_unaligned(base.add(0x28) as *const *const u8);
    let state_action = std::ptr::read_unaligned(base.add(0x30) as *const u32);
    let state_data_slot = (data as *mut u8).add(0x38) as *mut *mut c_void;
    let cur_state = std::ptr::read_unaligned(state_data_slot);
    let dw_prov_flags = if cb_struct >= 0x4C {
        std::ptr::read_unaligned(base.add(0x48) as *const u32)
    } else {
        0
    };
    let chain_flags = map_wintrust_revocation_flags(fdw_revocation_checks, dw_prov_flags);

    if state_action == WTD_STATEACTION_CLOSE {
        if !cur_state.is_null() {
            STATE_MAP.lock().unwrap().remove(&(cur_state as usize));
            std::ptr::write_unaligned(state_data_slot, std::ptr::null_mut());
        }
        return ERROR_SUCCESS;
    }

    if p_union.is_null() {
        return TRUST_E_NOSIGNATURE;
    }

    let p_policy_callback_data = std::ptr::read_unaligned(base.add(0x08) as *const *const c_void);
    let chain_policy_oid: usize = if guid == HTTPSPROV_ACTION {
        4 // CERT_CHAIN_POLICY_SSL
    } else if guid == WINTRUST_ACTION_GENERIC_CERT_VERIFY
        || guid == WINTRUST_ACTION_GENERIC_CHAIN_VERIFY
    {
        1 // CERT_CHAIN_POLICY_BASE
    } else {
        2 // CERT_CHAIN_POLICY_AUTHENTICODE
    };
    let generic_chain: Option<GenericChainPolicy> =
        if guid == WINTRUST_ACTION_GENERIC_CHAIN_VERIFY && !p_policy_callback_data.is_null() {
            // Windows SDK SoftPub.h WTD_GENERIC_CHAIN_POLICY_DATA (Win64, 0x28 bytes):
            //   cbSize                  @ +0x00 (DWORD + 4B pad)
            //   pSignerChainInfo        @ +0x08 (PWTD_GENERIC_CHAIN_POLICY_CREATE_INFO)
            //   pCounterSignerChainInfo @ +0x10 (PWTD_GENERIC_CHAIN_POLICY_CREATE_INFO)
            //   pfnPolicyCallback       @ +0x18 (PFN_WTD_GENERIC_CHAIN_POLICY_CALLBACK)
            //   pvPolicyArg             @ +0x20 (void *)
            let p = p_policy_callback_data as *const u8;
            let cb_gc = std::ptr::read_unaligned(p as *const u32);
            if cb_gc < 0x28 {
                return 0x8007_0057u32 as i32; // E_INVALIDARG
            }
            let p_signer_chain_info = std::ptr::read_unaligned(p.add(0x08) as *const *const u8);
            let (h_chain_engine, p_chain_para, dw_flags) = if !p_signer_chain_info.is_null() {
                // SoftPub.h WTD_GENERIC_CHAIN_POLICY_CREATE_INFO (Win64, 0x28 bytes):
                //   cbSize       @ +0x00 (DWORD + 4B pad)
                //   hChainEngine @ +0x08 (HCERTCHAINENGINE)
                //   pChainPara   @ +0x10 (PCERT_CHAIN_PARA)
                //   dwFlags      @ +0x18 (DWORD + 4B pad)
                //   pvReserved   @ +0x20 (void *)
                let cb_ci = std::ptr::read_unaligned(p_signer_chain_info as *const u32);
                if cb_ci < 0x28 {
                    return 0x8007_0057u32 as i32; // E_INVALIDARG
                }
                (
                    std::ptr::read_unaligned(p_signer_chain_info.add(0x08) as *const *mut c_void),
                    std::ptr::read_unaligned(p_signer_chain_info.add(0x10) as *const *const c_void),
                    std::ptr::read_unaligned(p_signer_chain_info.add(0x18) as *const u32),
                )
            } else {
                (std::ptr::null_mut(), std::ptr::null(), 0)
            };
            Some(GenericChainPolicy {
                h_chain_engine,
                p_chain_para,
                dw_flags,
                pfn_policy_callback: std::ptr::read_unaligned(p.add(0x18) as *const usize),
                pv_policy_arg: std::ptr::read_unaligned(p.add(0x20) as *const *mut c_void),
                wintrust_data: data,
                action_guid: action,
                prov_flags: dw_prov_flags,
                subject_choice: union_choice,
            })
        } else {
            None
        };
    let policy_extra: *const c_void = if guid == HTTPSPROV_ACTION && !p_policy_callback_data.is_null() {
        // Validate HTTPSPolicyCallbackData / SSL_EXTRA_CERT_CHAIN_POLICY_PARA (24B on Win64):
        // cbStruct @ +0x00, dwAuthType @ +0x04 (1=CLIENT, 2=SERVER), fdwChecks @ +0x08, pwszServerName @ +0x10
        let p = p_policy_callback_data as *const u8;
        let cb_ssl = std::ptr::read_unaligned(p as *const u32);
        if cb_ssl < 0x18 {
            return 0x8007_0057u32 as i32; // E_INVALIDARG
        }
        let dw_auth_type = std::ptr::read_unaligned(p.add(0x04) as *const u32);
        if dw_auth_type != 1 && dw_auth_type != 2 {
            return 0x8007_0057u32 as i32; // E_INVALIDARG
        }
        let fdw_checks = std::ptr::read_unaligned(p.add(0x08) as *const u32);
        let pwsz_server = std::ptr::read_unaligned(p.add(0x10) as *const *const u16);
        let ignore_cn = (fdw_checks & 0x0000_1000) != 0; // SECURITY_FLAG_IGNORE_CERT_CN_INVALID
        if dw_auth_type == 2 && !ignore_cn {
            let empty_name = pwsz_server.is_null() || crate::strings::from_wide(pwsz_server).is_empty();
            if empty_name {
                return 0x800B_010Fu32 as i32; // CERT_E_CN_NO_MATCH
            }
        }
        p_policy_callback_data
    } else {
        std::ptr::null()
    };

    // Parse `WINTRUST_DATA.pSignatureSettings` (@ +0x50 when cbStruct >= 0x58) up front so
    // `pCryptoPolicy` (`CERT_STRONG_SIGN_PARA`) is validated fail-closed and propagated into
    // `CERT_CHAIN_PARA` across every verification path (primary/nested PE, catalog, blob, cert).
    let p_sig_settings = if cb_struct >= 0x58 {
        std::ptr::read_unaligned(base.add(0x50) as *const *mut u8)
    } else {
        std::ptr::null_mut()
    };
    let (sig_index, sig_flags, p_crypto_policy) = if !p_sig_settings.is_null() {
        let cb_sig = std::ptr::read_unaligned(p_sig_settings as *const u32);
        if cb_sig < 0x18 {
            return 0x8007_0057u32 as i32; // E_INVALIDARG
        }
        let idx = std::ptr::read_unaligned(p_sig_settings.add(0x04) as *const u32);
        let flags = std::ptr::read_unaligned(p_sig_settings.add(0x08) as *const u32);
        let p_cp = if cb_sig >= 0x20 {
            std::ptr::read_unaligned(p_sig_settings.add(0x18) as *const *const c_void)
        } else {
            std::ptr::null()
        };
        if !p_cp.is_null() {
            let p_cp_bytes = p_cp as *const u8;
            let cb_cp = std::ptr::read_unaligned(p_cp_bytes as *const u32);
            if cb_cp < 0x10 {
                return 0x8007_0057u32 as i32; // E_INVALIDARG
            }
            let choice = std::ptr::read_unaligned(p_cp_bytes.add(0x04) as *const u32);
            if choice != CERT_STRONG_SIGN_OID_INFO_CHOICE {
                log::warn!(
                    "WinVerifyTrust: unsupported pCryptoPolicy dwInfoChoice={choice} -> failing closed"
                );
                return 0x8000_4001u32 as i32; // E_NOTIMPL
            }
            let psz = std::ptr::read_unaligned(p_cp_bytes.add(0x08) as *const *const u8);
            if psz.is_null() {
                return 0x8007_0057u32 as i32; // E_INVALIDARG
            }
            let oid = crate::strings::from_ansi(psz);
            if !matches!(
                oid.as_str(),
                "1.3.6.1.4.1.311.72.1.1"
                    | "1.3.6.1.4.1.311.72.1.2"
                    | "1.3.6.1.4.1.311.72.1.3"
            ) {
                log::warn!(
                    "WinVerifyTrust: unrecognized pCryptoPolicy OID {oid:?} -> failing closed"
                );
                return 0x8000_4001u32 as i32; // E_NOTIMPL
            }
        }
        (idx, flags, p_cp)
    } else {
        (0, 0, std::ptr::null())
    };

    match union_choice {
        WTD_CHOICE_FILE => {
            let pcwsz_path = std::ptr::read_unaligned(p_union.add(0x08) as *const *const u16);
            let h_file = std::ptr::read_unaligned(p_union.add(0x10) as *const crate::types::HANDLE);

            let (label, host_path) = if !pcwsz_path.is_null() {
                let win = crate::strings::from_wide(pcwsz_path);
                let abs = crate::path::absolute(&win);
                let hp = crate::path::to_host(&abs);
                (win, hp)
            } else if !h_file.is_null() && h_file != crate::types::INVALID_HANDLE_VALUE {
                match crate::kernel32::file::get_file(h_file) {
                    Some(f) => (f.win_path.clone(), f.host_path.clone()),
                    None => (String::from("<handle>"), None),
                }
            } else {
                return CRYPT_E_FILE_ERROR;
            };

            let Some(host_path) = host_path else {
                log::warn!("WinVerifyTrust({label:?}): cannot map path -> CRYPT_E_FILE_ERROR");
                return CRYPT_E_FILE_ERROR;
            };

            let bytes = match std::fs::read(&host_path) {
                Ok(b) => b,
                Err(e) => {
                    log::warn!(
                        "WinVerifyTrust({label:?}): read {}: {e} -> CRYPT_E_FILE_ERROR",
                        host_path.display()
                    );
                    return CRYPT_E_FILE_ERROR;
                }
            };

            let layout = match extract_pe_authenticode_layout(&bytes) {
                Ok(l) => l,
                Err(code) => {
                    log::warn!("WinVerifyTrust({label:?}): Authenticode layout failed ({code:#010x})");
                    return code;
                }
            };
            let nested_blobs = extract_pe_nested_signatures(layout.primary_pkcs7);
            if !p_sig_settings.is_null() && (sig_flags & WSS_GET_SECONDARY_SIG_COUNT) != 0 {
                std::ptr::write_unaligned(
                    p_sig_settings.add(0x0C) as *mut u32,
                    nested_blobs.len() as u32,
                );
            }

            let verify_one = |_idx: u32, blob: &[u8]| -> (Option<VerifiedAuthenticode>, i32) {
                match verify_pe_pkcs7(&bytes, &layout, blob) {
                    Ok(verified) => {
                        let chain_rc = verify_pkcs7_signer_chain_with_crypto_policy(
                            &verified,
                            &verified.all_certs_der,
                            chain_policy_oid,
                            policy_extra,
                            chain_flags,
                            dw_prov_flags,
                            generic_chain.clone(),
                            p_crypto_policy,
                        );
                        (Some(verified), chain_rc)
                    }
                    Err(code) => (None, code),
                }
            };

            let (chosen_idx, chosen_verified, chosen_rc) =
                if !p_sig_settings.is_null() && (sig_flags & WSS_VERIFY_SPECIFIC) != 0 {
                    let blob = if sig_index == 0 {
                        layout.primary_pkcs7
                    } else {
                        match nested_blobs.get((sig_index - 1) as usize) {
                            Some(&b) => b,
                            None => {
                                log::warn!(
                                    "WinVerifyTrust({label:?}): requested secondary sig index {sig_index} out of range (count={}) -> TRUST_E_NOSIGNATURE",
                                    nested_blobs.len()
                                );
                                return TRUST_E_NOSIGNATURE;
                            }
                        }
                    };
                    let (v, rc) = verify_one(sig_index, blob);
                    (sig_index, v, rc)
                } else {
                    let (v0, rc0) = verify_one(0, layout.primary_pkcs7);
                    if rc0 == ERROR_SUCCESS || nested_blobs.is_empty() {
                        (0, v0, rc0)
                    } else {
                        let mut best = (0, v0, rc0);
                        for (i, &nb) in nested_blobs.iter().enumerate() {
                            let idx = (i + 1) as u32;
                            let (vi, rci) = verify_one(idx, nb);
                            if rci == ERROR_SUCCESS {
                                best = (idx, vi, rci);
                                break;
                            }
                        }
                        best
                    }
                };

            if !p_sig_settings.is_null() && chosen_rc == ERROR_SUCCESS {
                std::ptr::write_unaligned(p_sig_settings.add(0x10) as *mut u32, chosen_idx);
            }
            if let Some(verified) = chosen_verified {
                let ncerts = verified.certs.len();
                if state_action == WTD_STATEACTION_VERIFY {
                    let h = alloc_provider_state(verified, data);
                    std::ptr::write_unaligned(state_data_slot, h);
                }
                if chosen_rc == ERROR_SUCCESS {
                    log::info!(
                        "WinVerifyTrust({label:?}): verified PE Authenticode sig[{chosen_idx}] digest + PKCS#7 signature + signer chain ({ncerts} cert(s), secondary={})",
                        nested_blobs.len()
                    );
                } else {
                    log::warn!(
                        "WinVerifyTrust({label:?}): PE Authenticode sig[{chosen_idx}] rejected ({chosen_rc:#010x})"
                    );
                }
                chosen_rc
            } else {
                log::warn!(
                    "WinVerifyTrust({label:?}): Authenticode sig[{chosen_idx}] verification failed ({chosen_rc:#010x})"
                );
                chosen_rc
            }
        }
        WTD_CHOICE_CATALOG => {
            // WINTRUST_CATALOG_INFO (Win64):
            //   cbStruct @ +0x00, dwCatalogVersion @ +0x04,
            //   pcwszCatalogFilePath @ +0x08, pcwszMemberTag @ +0x10,
            //   pcwszMemberFilePath @ +0x18, hMemberFile @ +0x20,
            //   pbCalculatedFileHash @ +0x28, cbCalculatedFileHash @ +0x30
            let cb_cat = std::ptr::read_unaligned(p_union as *const u32);
            if cb_cat < 0x20 {
                return TRUST_E_SUBJECT_FORM_UNKNOWN;
            }
            let cat_path_w = std::ptr::read_unaligned(p_union.add(0x08) as *const *const u16);
            if cat_path_w.is_null() {
                return TRUST_E_NOSIGNATURE;
            }
            let member_tag_w = std::ptr::read_unaligned(p_union.add(0x10) as *const *const u16);
            let member_path_w = std::ptr::read_unaligned(p_union.add(0x18) as *const *const u16);
            let member_handle = if cb_cat >= 0x28 {
                std::ptr::read_unaligned(p_union.add(0x20) as *const crate::types::HANDLE)
            } else {
                std::ptr::null_mut()
            };
            let (calc_hash_ptr, calc_hash_len) = if cb_cat >= 0x34 {
                (
                    std::ptr::read_unaligned(p_union.add(0x28) as *const *const u8),
                    std::ptr::read_unaligned(p_union.add(0x30) as *const u32) as usize,
                )
            } else {
                (std::ptr::null(), 0)
            };

            let win = crate::strings::from_wide(cat_path_w);
            let abs = crate::path::absolute(&win);
            let Some(host) = crate::path::to_host(&abs) else {
                return CRYPT_E_FILE_ERROR;
            };
            let Ok(cat_bytes) = std::fs::read(&host) else {
                return CRYPT_E_FILE_ERROR;
            };

            // Step 1: Verify catalog PKCS#7 cryptographic signature and require szOID_CTL content.
            let p7 = match verify_standalone_pkcs7(&cat_bytes, None) {
                Ok(v) => v,
                Err(code) => return code,
            };
            if p7.encap_content_type_oid.as_slice() != OID_CTL {
                return TRUST_E_SUBJECT_FORM_UNKNOWN;
            }

            // Step 2: Obtain the specified catalog member's hash or file bytes and verify
            // membership against the signed CertificateTrustList entries.
            let member_tag = (!member_tag_w.is_null()).then(|| crate::strings::from_wide(member_tag_w));
            let calc_hash = (calc_hash_len > 0 && !calc_hash_ptr.is_null())
                .then(|| std::slice::from_raw_parts(calc_hash_ptr, calc_hash_len));
            let member_bytes = if calc_hash.is_none() {
                if !member_path_w.is_null() {
                    let mw = crate::strings::from_wide(member_path_w);
                    let mabs = crate::path::absolute(&mw);
                    let Some(mhost) = crate::path::to_host(&mabs) else {
                        return CRYPT_E_FILE_ERROR;
                    };
                    let Ok(b) = std::fs::read(&mhost) else {
                        return CRYPT_E_FILE_ERROR;
                    };
                    Some(b)
                } else if !member_handle.is_null() && member_handle != crate::types::INVALID_HANDLE_VALUE {
                    let Some(mhost) = crate::kernel32::file::get_file(member_handle).and_then(|f| f.host_path.clone()) else {
                        return CRYPT_E_FILE_ERROR;
                    };
                    let Ok(b) = std::fs::read(&mhost) else {
                        return CRYPT_E_FILE_ERROR;
                    };
                    Some(b)
                } else {
                    None
                }
            } else {
                None
            };
            if let Err(code) = verify_ctl_membership(
                &p7.encap_content_der,
                member_tag.as_deref(),
                calc_hash,
                member_bytes.as_deref(),
                !p_crypto_policy.is_null(),
            ) {
                return code;
            }

            // Step 3: Validate the catalog signer's certificate chain & action policy.
            let chain_rc = verify_pkcs7_signer_chain_with_crypto_policy(
                &p7.verified,
                &p7.all_certs_der,
                chain_policy_oid,
                policy_extra,
                chain_flags,
                dw_prov_flags,
                generic_chain,
                p_crypto_policy,
            );
            if state_action == WTD_STATEACTION_VERIFY {
                let h = alloc_provider_state(p7.verified, data);
                std::ptr::write_unaligned(state_data_slot, h);
            }
            chain_rc
        }
        WTD_CHOICE_BLOB => {
            // WINTRUST_BLOB_INFO (Win64): cbMemObject @ +0x20, pbMemObject @ +0x28,
            // cbMemSignedMsg @ +0x30, pbMemSignedMsg @ +0x38
            let cb_struct_b = std::ptr::read_unaligned(p_union as *const u32);
            if cb_struct_b < 0x30 {
                return TRUST_E_SUBJECT_FORM_UNKNOWN;
            }
            let cb_obj = std::ptr::read_unaligned(p_union.add(0x20) as *const u32) as usize;
            let pb_obj = std::ptr::read_unaligned(p_union.add(0x28) as *const *const u8);
            let (cb_sig, pb_sig) = if cb_struct_b >= 0x40 {
                (
                    std::ptr::read_unaligned(p_union.add(0x30) as *const u32) as usize,
                    std::ptr::read_unaligned(p_union.add(0x38) as *const *const u8),
                )
            } else {
                (0, std::ptr::null())
            };
            if cb_sig > 0 && !pb_sig.is_null() {
                let sig_slice = std::slice::from_raw_parts(pb_sig, cb_sig);
                let obj_opt = (cb_obj > 0 && !pb_obj.is_null())
                    .then(|| std::slice::from_raw_parts(pb_obj, cb_obj));
                match verify_standalone_pkcs7(sig_slice, obj_opt) {
                    Ok(p7) => {
                        let chain_rc = verify_pkcs7_signer_chain_with_crypto_policy(
                            &p7.verified,
                            &p7.all_certs_der,
                            chain_policy_oid,
                            policy_extra,
                            chain_flags,
                            dw_prov_flags,
                            generic_chain,
                            p_crypto_policy,
                        );
                        if state_action == WTD_STATEACTION_VERIFY {
                            let h = alloc_provider_state(p7.verified, data);
                            std::ptr::write_unaligned(state_data_slot, h);
                        }
                        chain_rc
                    }
                    Err(code) => code,
                }
            } else if cb_obj > 0 && !pb_obj.is_null() {
                let obj_slice = std::slice::from_raw_parts(pb_obj, cb_obj);
                if obj_slice.len() >= 2 && &obj_slice[..2] == b"MZ" {
                    match verify_pe_authenticode(obj_slice) {
                        Ok(verified) => {
                            let chain_rc = verify_pkcs7_signer_chain_with_crypto_policy(
                                &verified,
                                &verified.all_certs_der,
                                chain_policy_oid,
                                policy_extra,
                                chain_flags,
                                dw_prov_flags,
                                generic_chain,
                                p_crypto_policy,
                            );
                            if state_action == WTD_STATEACTION_VERIFY {
                                let h = alloc_provider_state(verified, data);
                                std::ptr::write_unaligned(state_data_slot, h);
                            }
                            chain_rc
                        }
                        Err(code) => code,
                    }
                } else {
                    match verify_standalone_pkcs7(obj_slice, None) {
                        Ok(p7) => {
                            let chain_rc = verify_pkcs7_signer_chain_with_crypto_policy(
                                &p7.verified,
                                &p7.all_certs_der,
                                chain_policy_oid,
                                policy_extra,
                                chain_flags,
                                dw_prov_flags,
                                generic_chain,
                                p_crypto_policy,
                            );
                            if state_action == WTD_STATEACTION_VERIFY {
                                let h = alloc_provider_state(p7.verified, data);
                                std::ptr::write_unaligned(state_data_slot, h);
                            }
                            chain_rc
                        }
                        Err(code) => code,
                    }
                }
            } else {
                TRUST_E_NOSIGNATURE
            }
        }
        WTD_CHOICE_SIGNER => {
            // WINTRUST_SGNR_INFO (Win64): psSignerInfo @ +0x10, chStores @ +0x18, pahStores @ +0x20
            let ps_signer = std::ptr::read_unaligned(p_union.add(0x10) as *const *const CmsgSignerInfo);
            let ch_stores = std::ptr::read_unaligned(p_union.add(0x18) as *const u32);
            let pah_stores = std::ptr::read_unaligned(p_union.add(0x20) as *const *const *mut c_void);
            if ps_signer.is_null() || ch_stores == 0 || pah_stores.is_null() {
                return TRUST_E_NOSIGNATURE;
            }
            let si = std::ptr::read_unaligned(ps_signer);
            let mut query_ci: CertInfo = std::mem::zeroed();
            query_ci.issuer = CryptDataBlob {
                cb_data: si.issuer.cb_data,
                pb_data: si.issuer.pb_data,
            };
            query_ci.serial_number = CryptDataBlob {
                cb_data: si.serial_number.cb_data,
                pb_data: si.serial_number.pb_data,
            };
            let mut found_cert: *mut c_void = std::ptr::null_mut();
            for i in 0..ch_stores as usize {
                let st = std::ptr::read_unaligned(pah_stores.add(i));
                let c = super::crypt32::CertGetSubjectCertificateFromStore(
                    st,
                    X509_ASN_ENCODING,
                    &query_ci as *const CertInfo as *const c_void,
                );
                if !c.is_null() {
                    found_cert = c;
                    break;
                }
            }
            if found_cert.is_null() {
                return TRUST_E_NOSIGNATURE;
            }
            // Cryptographically verify the supplied CMSG_SIGNER_INFO signature against the
            // matched signer certificate before evaluating its chain policy (fail closed on
            // empty, forged, or unverifiable signatures).
            let cc = std::ptr::read_unaligned(found_cert as *const CertContext);
            let sig_ok = !cc.pb_cert_encoded.is_null()
                && cc.cb_cert_encoded > 0
                && super::crypt32::verify_cmsg_signer_info_signature(
                    &si,
                    std::slice::from_raw_parts(cc.pb_cert_encoded, cc.cb_cert_encoded as usize),
                );
            if !sig_ok {
                super::crypt32::CertFreeCertificateContext(found_cert);
                return TRUST_E_BAD_DIGEST;
            }
            let rc = verify_cert_via_chain_policy(
                found_cert,
                ch_stores,
                pah_stores,
                std::ptr::null(),
                chain_policy_oid,
                policy_extra,
                chain_flags,
                generic_chain,
                p_crypto_policy,
            );
            super::crypt32::CertFreeCertificateContext(found_cert);
            rc
        }
        WTD_CHOICE_CERT => {
            // WINTRUST_CERT_INFO (Win64): psCertContext @ +0x10, chStores @ +0x18, pahStores @ +0x20,
            // dwFlags @ +0x28, psftVerifyAsOf @ +0x30
            let cb_ci = std::ptr::read_unaligned(p_union as *const u32);
            if cb_ci < 0x18 {
                return TRUST_E_SUBJECT_FORM_UNKNOWN;
            }
            let cert_ctx = std::ptr::read_unaligned(p_union.add(0x10) as *const *const c_void);
            let ch_stores = if cb_ci >= 0x20 {
                std::ptr::read_unaligned(p_union.add(0x18) as *const u32)
            } else {
                0
            };
            let pah_stores = if cb_ci >= 0x28 {
                std::ptr::read_unaligned(p_union.add(0x20) as *const *const *mut c_void)
            } else {
                std::ptr::null()
            };
            let p_time = if cb_ci >= 0x38 {
                std::ptr::read_unaligned(p_union.add(0x30) as *const *const c_void)
            } else {
                std::ptr::null()
            };
            verify_cert_via_chain_policy(
                cert_ctx,
                ch_stores,
                pah_stores,
                p_time,
                chain_policy_oid,
                policy_extra,
                chain_flags,
                generic_chain,
                p_crypto_policy,
            )
        }
        other => {
            // Per MSDN: unrecognized dwUnionChoice returns TRUST_E_SUBJECT_FORM_UNKNOWN.
            log::debug!("WinVerifyTrust: invalid dwUnionChoice={other} -> TRUST_E_SUBJECT_FORM_UNKNOWN");
            TRUST_E_SUBJECT_FORM_UNKNOWN
        }
    }
}

pub unsafe extern "win64" fn WinVerifyTrustEx(hwnd: *mut c_void, action: *const u8, data: *mut c_void) -> i32 {
    WinVerifyTrust(hwnd, action, data)
}

pub unsafe extern "win64" fn WTHelperProvDataFromStateData(state_data: *mut c_void) -> *mut c_void {
    if state_data.is_null() {
        return std::ptr::null_mut();
    }
    let map = STATE_MAP.lock().unwrap();
    let Some(st) = map.get(&(state_data as usize)) else {
        return std::ptr::null_mut();
    };
    &*st.provider_data as *const CryptProviderData as *mut c_void
}

// Provider accessors adapted from Wine 12.0-rc2 dlls/wintrust/wintrust_main.c,
// Copyright 2001 Rein Klazes and 2007 Juan Lang, LGPL-2.1-or-later.
// Access only the requested fields. Provider arrays may be unaligned and
// the result is a borrowed pointer into the caller's original structure.
pub unsafe extern "win64" fn WTHelperGetProvSignerFromChain(
    prov_data: *mut c_void,
    idx_signer: u32,
    is_counter_signer: i32,
    idx_counter_signer: u32,
) -> *mut c_void {
    let pd = prov_data.cast::<CryptProviderData>();
    if pd.is_null() || idx_signer >= std::ptr::addr_of!((*pd).cs_signers).read_unaligned() {
        return std::ptr::null_mut();
    }
    let signers = std::ptr::addr_of!((*pd).pas_signers).read_unaligned();
    if signers.is_null() {
        return std::ptr::null_mut();
    }
    let signer = signers.add(idx_signer as usize);
    if is_counter_signer == 0 {
        return signer.cast_mut().cast();
    }
    if idx_counter_signer >= std::ptr::addr_of!((*signer).cs_counter_signers).read_unaligned() {
        return std::ptr::null_mut();
    }
    let counters = std::ptr::addr_of!((*signer).pas_counter_signers).read_unaligned();
    if counters.is_null() {
        return std::ptr::null_mut();
    }
    counters.cast::<CryptProviderSgnr>().add(idx_counter_signer as usize).cast()
}

pub unsafe extern "win64" fn WTHelperGetProvCertFromChain(
    signer: *mut c_void,
    idx_cert: u32,
) -> *mut c_void {
    let signer = signer.cast::<CryptProviderSgnr>();
    if signer.is_null() || idx_cert >= std::ptr::addr_of!((*signer).cs_cert_chain).read_unaligned() {
        return std::ptr::null_mut();
    }
    let certs = std::ptr::addr_of!((*signer).pas_cert_chain).read_unaligned();
    if certs.is_null() {
        return std::ptr::null_mut();
    }
    certs.add(idx_cert as usize).cast_mut().cast()
}

#[repr(C)]
struct CryptProviderPrivData {
    cb_struct: u32,
    provider_id: [u8; 16],
    cb_prov_data: u32,
    pv_prov_data: *mut c_void,
}
const _: () = assert!(size_of::<CryptProviderPrivData>() == 32);

pub unsafe extern "win64" fn WTHelperGetProvPrivateDataFromChain(
    prov_data: *const c_void, provider_id: *const u8,
) -> *mut c_void {
    let pd = prov_data.cast::<CryptProviderData>();
    if pd.is_null() || provider_id.is_null() {
        return std::ptr::null_mut();
    }
    let entries = std::ptr::addr_of!((*pd).pas_prov_priv_data).read_unaligned().cast::<CryptProviderPrivData>();
    if entries.is_null() {
        return std::ptr::null_mut();
    }
    let count = std::ptr::addr_of!((*pd).cs_prov_priv_data).read_unaligned();
    let want = provider_id.cast::<[u8; 16]>().read_unaligned();
    for i in 0..count as usize {
        let entry = entries.add(i);
        if std::ptr::addr_of!((*entry).provider_id).read_unaligned() == want {
            return entry.cast();
        }
    }
    std::ptr::null_mut()
}

unsafe fn wintrust_file_info(data: *const c_void) -> Option<*const u8> {
    let base = data.cast::<u8>();
    if base.is_null() || base.add(0x20).cast::<u32>().read_unaligned() != WTD_CHOICE_FILE {
        return None;
    }
    let file = base.add(0x28).cast::<*const u8>().read_unaligned();
    (!file.is_null()).then_some(file)
}

pub unsafe extern "win64" fn WTHelperGetFileName(data: *const c_void) -> *const u16 {
    let Some(file) = wintrust_file_info(data) else {
        return std::ptr::null();
    };
    file.add(0x08).cast::<*const u16>().read_unaligned()
}

pub unsafe extern "win64" fn WTHelperGetFileHandle(data: *const c_void) -> *mut c_void {
    let Some(file) = wintrust_file_info(data) else {
        return crate::types::INVALID_HANDLE_VALUE;
    };
    file.add(0x10).cast::<*mut c_void>().read_unaligned()
}

pub unsafe extern "win64" fn CryptCATAdminAcquireContext(
    ph_cat_admin: *mut *mut c_void,
    _pg_subsystem: *const u8,
    _flags: u32,
) -> i32 {
    if !ph_cat_admin.is_null() {
        std::ptr::write_unaligned(ph_cat_admin, std::ptr::null_mut());
    }
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn CryptCATAdminAcquireContext2(
    ph_cat_admin: *mut *mut c_void,
    _pg_subsystem: *const u8,
    _hash_alg: *const u16,
    _strong_hash_policy: *const c_void,
    _flags: u32,
) -> i32 {
    if !ph_cat_admin.is_null() {
        std::ptr::write_unaligned(ph_cat_admin, std::ptr::null_mut());
    }
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn CryptCATAdminReleaseContext(_h: *mut c_void, _flags: u32) -> i32 {
    1
}

pub unsafe extern "win64" fn CryptCATAdminCalcHashFromFileHandle(
    _h_file: *mut c_void,
    pcb_hash: *mut u32,
    _pb_hash: *mut u8,
    _flags: u32,
) -> i32 {
    if !pcb_hash.is_null() {
        std::ptr::write_unaligned(pcb_hash, 0);
    }
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn CryptCATAdminCalcHashFromFileHandle2(
    _h_cat_admin: *mut c_void,
    _h_file: *mut c_void,
    pcb_hash: *mut u32,
    _pb_hash: *mut u8,
    _flags: u32,
) -> i32 {
    if !pcb_hash.is_null() {
        std::ptr::write_unaligned(pcb_hash, 0);
    }
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    0
}

pub unsafe extern "win64" fn CryptCATAdminEnumCatalogFromHash(
    _h_cat_admin: *mut c_void,
    _pb_hash: *const u8,
    _cb_hash: u32,
    _flags: u32,
    _ph_prev: *mut *mut c_void,
) -> *mut c_void {
    crate::teb::set_last_error(crate::types::err::ERROR_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CryptCATAdminReleaseCatalogContext(
    _h_cat_admin: *mut c_void,
    _h_cat_info: *mut c_void,
    _flags: u32,
) -> i32 {
    1
}

pub unsafe extern "win64" fn CryptCATCatalogInfoFromContext(
    _h_cat_info: *mut c_void,
    _ps_cat_info: *mut c_void,
    _flags: u32,
) -> i32 {
    crate::teb::set_last_error(crate::types::err::ERROR_INVALID_HANDLE);
    0
}

pub unsafe extern "win64" fn SfcIsFileProtected(
    _rpc_handle: *mut c_void,
    _prot_file_name: *const u16,
) -> i32 {
    0 // FALSE (file is not protected by Windows Resource Protection)
}

const TBS_E_INVALID_CONTEXT: u32 = 0x8028_4004;
const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

// TPM Base Services (TBS, `tbs.h`): Apple Silicon has no TCG TPM 2.0 device or Windows
// TBS kernel driver (`tbs.sys`). Per Microsoft Learn (`Tbsi_Context_Create`,
// `Tbsip_Context_Close`, `Tbsip_Submit_Command`, `Tbsi_GetDeviceInfo`), Windows machines
// without a TPM return `TBS_E_TPM_NOT_FOUND` (0x8028400F) on context creation, device
// queries, and command submission, and `TBS_E_INVALID_CONTEXT` (0x80284004) when closing
// any handle since no valid TBS context can exist.
pub unsafe extern "win64" fn Tbsi_Context_Create(
    _context_params: *const c_void,
    ph_context: *mut *mut c_void,
) -> u32 {
    if !ph_context.is_null() {
        std::ptr::write_unaligned(ph_context, std::ptr::null_mut());
    }
    TBS_E_TPM_NOT_FOUND
}

pub unsafe extern "win64" fn Tbsip_Context_Close(h_context: *mut c_void) -> u32 {
    log::debug!("Tbsip_Context_Close({h_context:p}) -> TBS_E_INVALID_CONTEXT (no TPM on Apple Silicon)");
    TBS_E_INVALID_CONTEXT
}

pub unsafe extern "win64" fn Tbsip_Submit_Command(
    _h_context: *mut c_void,
    _locality: u32,
    _priority: u32,
    _command_buf: *const u8,
    _command_buf_len: u32,
    _result_buf: *mut u8,
    result_buf_len: *mut u32,
) -> u32 {
    if !result_buf_len.is_null() {
        std::ptr::write_unaligned(result_buf_len, 0);
    }
    log::debug!("Tbsip_Submit_Command -> TBS_E_TPM_NOT_FOUND (no TPM on Apple Silicon)");
    TBS_E_TPM_NOT_FOUND
}

pub unsafe extern "win64" fn Tbsi_GetDeviceInfo(_size: u32, _info: *mut c_void) -> u32 {
    TBS_E_TPM_NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn verify_pkcs7_signer_chain(
        verified: &VerifiedAuthenticode,
        all_certs_der: &[Vec<u8>],
        policy_oid: usize,
        policy_extra: *const c_void,
        chain_flags: u32,
        dw_prov_flags: u32,
        generic_chain: Option<GenericChainPolicy>,
    ) -> i32 {
        verify_pkcs7_signer_chain_with_crypto_policy(
            verified,
            all_certs_der,
            policy_oid,
            policy_extra,
            chain_flags,
            dw_prov_flags,
            generic_chain,
            std::ptr::null(),
        )
    }

    fn der_children(mut buf: &[u8]) -> Option<Vec<DerElem<'_>>> {
        let mut out = Vec::new();
        while !buf.is_empty() {
            let (e, rest) = parse_der_elem(buf)?;
            out.push(e);
            buf = rest;
        }
        Some(out)
    }

    #[test]
    fn tbs_reports_tpm_not_found() {
        unsafe {
            let mut ctx = 0x1234usize as *mut c_void;
            assert_eq!(Tbsi_Context_Create(std::ptr::null(), &mut ctx), TBS_E_TPM_NOT_FOUND);
            assert!(ctx.is_null());
            assert_eq!(Tbsip_Context_Close(ctx), TBS_E_INVALID_CONTEXT);
            let mut out_len = 99u32;
            assert_eq!(
                Tbsip_Submit_Command(
                    std::ptr::null_mut(),
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut out_len
                ),
                TBS_E_TPM_NOT_FOUND
            );
            assert_eq!(out_len, 0);
        }
    }

    #[test]
    fn provider_helpers_borrow_unaligned_metadata_and_check_indices() {
        use std::ptr::{addr_of_mut, null, null_mut};
        unsafe {
            let mut bytes = [0u8; 1 + size_of::<CryptProviderData>()];
            let pd = bytes.as_mut_ptr().add(1).cast::<CryptProviderData>();
            let mut sg = [0u8; 1 + size_of::<CryptProviderSgnr>() * 3];
            let main = sg.as_mut_ptr().add(1).cast::<CryptProviderSgnr>();
            let mut certs = [0u8; 1 + size_of::<CryptProviderCert>() * 2];
            let chain = certs.as_mut_ptr().add(1).cast::<CryptProviderCert>();
            addr_of_mut!((*pd).cs_signers).write_unaligned(1);
            addr_of_mut!((*pd).pas_signers).write_unaligned(main);
            addr_of_mut!((*main).cs_counter_signers).write_unaligned(2);
            addr_of_mut!((*main).pas_counter_signers).write_unaligned(main.add(1).cast());
            addr_of_mut!((*main.add(2)).cs_cert_chain).write_unaligned(2);
            addr_of_mut!((*main.add(2)).pas_cert_chain).write_unaligned(chain);
            assert_eq!(WTHelperGetProvSignerFromChain(pd.cast(), 0, 0, 1), main.cast());
            let counter = WTHelperGetProvSignerFromChain(pd.cast(), 0, 1, 1);
            assert_eq!(counter, main.add(2).cast());
            assert_eq!(WTHelperGetProvSignerFromChain(pd.cast(), 0, 1, 2), null_mut());
            assert_eq!(WTHelperGetProvSignerFromChain(pd.cast(), 1, 0, 0), null_mut());
            assert_eq!(WTHelperGetProvCertFromChain(counter, 1), chain.add(1).cast());
            assert_eq!(WTHelperGetProvCertFromChain(counter, 2), null_mut());
            let mut privs = [0u8; 65];
            let entries = privs.as_mut_ptr().add(1).cast::<CryptProviderPrivData>();
            addr_of_mut!((*pd).cs_prov_priv_data).write_unaligned(2);
            addr_of_mut!((*pd).pas_prov_priv_data).write_unaligned(entries.cast());
            let id = [0xabu8; 16];
            addr_of_mut!((*entries.add(1)).provider_id).write_unaligned(id);
            assert_eq!(WTHelperGetProvPrivateDataFromChain(pd.cast(), id.as_ptr()), entries.add(1).cast());
            assert_eq!(WTHelperGetProvPrivateDataFromChain(pd.cast(), [1; 16].as_ptr()), null_mut());
            assert_eq!(WTHelperGetProvPrivateDataFromChain(pd.cast(), null()), null_mut());

            let mut wtd = [0u8; 0x59];
            let data = wtd.as_mut_ptr().add(1);
            let mut fi = [0u8; 0x21];
            let file = fi.as_mut_ptr().add(1);
            let filename = [0x41u16, 0];
            let handle = 0x1234usize as *mut c_void;
            data.add(0x20).cast::<u32>().write_unaligned(WTD_CHOICE_FILE);
            data.add(0x28).cast::<*const u8>().write_unaligned(file);
            file.add(8).cast::<*const u16>().write_unaligned(filename.as_ptr());
            file.add(16).cast::<*mut c_void>().write_unaligned(handle);
            assert_eq!(WTHelperGetFileName(data.cast()), filename.as_ptr());
            assert_eq!(WTHelperGetFileHandle(data.cast()), handle);
            data.add(0x20).cast::<u32>().write_unaligned(WTD_CHOICE_CATALOG);
            assert_eq!(WTHelperGetFileName(data.cast()), null());
            assert_eq!(WTHelperGetFileHandle(data.cast()), crate::types::INVALID_HANDLE_VALUE);
            assert_eq!(WTHelperGetFileName(null()), null());
            assert_eq!(WTHelperGetFileHandle(null()), crate::types::INVALID_HANDLE_VALUE);
        }
    }

    #[test]
    fn wintrust_abi_offsets_match_win64() {
        assert_eq!(std::mem::offset_of!(CryptProviderSgnr, cs_cert_chain), 0x0C);
        assert_eq!(std::mem::offset_of!(CryptProviderSgnr, pas_cert_chain), 0x10);
        assert_eq!(std::mem::offset_of!(CryptProviderSgnr, ps_signer), 0x20);
        assert_eq!(std::mem::offset_of!(CryptProviderSgnr, p_chain_context), 0x38);
        assert_eq!(std::mem::offset_of!(CertChainContext, c_chain), 0x0C);
        assert_eq!(std::mem::offset_of!(CertChainContext, rgp_chain), 0x10);
        assert_eq!(std::mem::offset_of!(CertSimpleChain, c_element), 0x0C);
        assert_eq!(std::mem::offset_of!(CertSimpleChain, rgp_element), 0x10);
        assert_eq!(std::mem::offset_of!(CertChainElement, p_cert_context), 0x08);
        assert_eq!(std::mem::offset_of!(CertContext, p_cert_info), 0x18);
        assert_eq!(std::mem::offset_of!(CertInfo, issuer), 0x30);
        assert_eq!(std::mem::offset_of!(CertInfo, subject), 0x50);
    }

    #[test]
    fn oid_and_dn_parsing() {
        let cn_oid = encode_oid_str("2.5.4.3").unwrap();
        assert_eq!(cn_oid, vec![0x55, 0x04, 0x03]);
        assert_eq!(decode_oid_str(&cn_oid), "2.5.4.3");
        assert_eq!(decode_oid_str(OID_SHA256_WITH_RSA), "1.2.840.113549.1.1.11");
        // Multi-byte first subidentifier (2.999.3 -> 40*2 + 999 = 1079 -> 0x88 0x37, then 0x03)
        // and arc 2.40 (40*2 + 40 = 120 -> 0x78, must NOT decode as 3.0).
        assert_eq!(decode_oid_str(&[0x88, 0x37, 0x03]), "2.999.3");
        assert_eq!(encode_oid_str("2.999.3").as_deref(), Some(&[0x88, 0x37, 0x03][..]));
        assert_eq!(decode_oid_str(&[0x78]), "2.40");
        assert_eq!(encode_oid_str("2.40").as_deref(), Some(&[0x78][..]));
        // Reject malformed/truncated/non-minimal OID encodings.
        assert_eq!(try_decode_oid_str(&[]), None);
        assert_eq!(try_decode_oid_str(&[0x88]), None);
        assert_eq!(try_decode_oid_str(&[0x80, 0x01]), None);

        // Minimal DER Name: SEQUENCE { SET { SEQUENCE { OID 2.5.4.3, UTF8String "Test Signer" } } }
        let dn: &[u8] = &[
            0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0B,
            b'T', b'e', b's', b't', b' ', b'S', b'i', b'g', b'n', b'e', b'r',
        ];
        assert_eq!(extract_dn_attr(dn, &cn_oid).as_deref(), Some("Test Signer"));
        assert_eq!(format_dn(dn).as_deref(), Some("CN=Test Signer"));
    }

    #[test]
    fn authenticode_rejects_non_pe_and_unsigned_pe() {
        assert_eq!(verify_pe_authenticode(b"not a pe").err(), Some(TRUST_E_SUBJECT_FORM_UNKNOWN));
        // Minimal unsigned PE32+ image with zeroed security directory.
        let mut pe = vec![0u8; 0x200];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
        assert_eq!(verify_pe_authenticode(&pe).err(), Some(TRUST_E_NOSIGNATURE));
    }

    #[test]
    fn win_verify_trust_actions_and_choices_and_tbs() {
        unsafe {
            // Non-null TBS handle still returns TBS_E_INVALID_CONTEXT (no TPM on Apple Silicon)
            assert_eq!(Tbsip_Context_Close(0x1234usize as *mut c_void), TBS_E_INVALID_CONTEXT);
            assert_eq!(Tbsi_GetDeviceInfo(0, std::ptr::null_mut()), TBS_E_TPM_NOT_FOUND);

            // Unknown action GUID returns TRUST_E_ACTION_UNKNOWN
            let unknown_guid = [0xAAu8; 16];
            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, wtd.len() as u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    unknown_guid.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_ACTION_UNKNOWN
            );

            // WTD_CHOICE_BLOB with real OpenSSL PKCS#7 SignedData signed by a self-signed untrusted
            // cert: verifies PKCS#7 cryptography, enforces signer chain policy -> CERT_E_UNTRUSTEDROOT,
            // and still populates hWVTStateData when WTD_STATEACTION_VERIFY is requested.
            let pkcs7 = crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;
            let mut blob_info = [0u8; 0x40];
            std::ptr::write_unaligned(blob_info.as_mut_ptr() as *mut u32, blob_info.len() as u32);
            std::ptr::write_unaligned(blob_info.as_mut_ptr().add(0x20) as *mut u32, pkcs7.len() as u32);
            std::ptr::write_unaligned(blob_info.as_mut_ptr().add(0x28) as *mut *const u8, pkcs7.as_ptr());

            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_BLOB);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x28) as *mut *const u8, blob_info.as_ptr());
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_VERIFY);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CERT_E_UNTRUSTEDROOT as i32
            );
            let st_handle = std::ptr::read_unaligned(wtd.as_ptr().add(0x38) as *const *mut c_void);
            assert!(!st_handle.is_null());
            let prov = WTHelperProvDataFromStateData(st_handle);
            assert!(!prov.is_null());
            let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
            assert!(!sgnr.is_null());
            let cert_el = WTHelperGetProvCertFromChain(sgnr, 0);
            assert!(!cert_el.is_null());
            // Close provider state
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_CLOSE);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );

            // Tampered blob fails earlier at cryptographic check with TRUST_E_BAD_DIGEST
            let mut bad_p7 = pkcs7.to_vec();
            let last = bad_p7.len() - 1;
            bad_p7[last] ^= 0xFF;
            std::ptr::write_unaligned(blob_info.as_mut_ptr().add(0x28) as *mut *const u8, bad_p7.as_ptr());
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, 0);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_BAD_DIGEST
            );

            // DRIVER_ACTION_VERIFY (WHQL driver verification) fails closed with
            // TRUST_E_PROVIDER_UNKNOWN instead of falling back to ordinary Authenticode.
            std::ptr::write_unaligned(blob_info.as_mut_ptr().add(0x28) as *mut *const u8, pkcs7.as_ptr());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    DRIVER_ACTION_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_PROVIDER_UNKNOWN
            );

            // WTD_CHOICE_CERT with WINTRUST_ACTION_GENERIC_CERT_VERIFY, GENERIC_CHAIN_VERIFY, and HTTPSPROV_ACTION
            let pfx_blob = CryptDataBlob {
                cb_data: crate::misc::crypt32::tests::test_vectors::PFX_PBES2_AES256.len() as u32,
                pb_data: crate::misc::crypt32::tests::test_vectors::PFX_PBES2_AES256.as_ptr(),
            };
            let pw = crate::strings::to_wide_z("testpass123");
            let st = crate::misc::crypt32::PFXImportCertStore(&pfx_blob as *const _ as *const c_void, pw.as_ptr(), 0);
            let cert = crate::misc::crypt32::CertEnumCertificatesInStore(st, std::ptr::null_mut());
            let mut cert_info = [0u8; 0x38];
            std::ptr::write_unaligned(cert_info.as_mut_ptr() as *mut u32, cert_info.len() as u32);
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(0x10) as *mut *const c_void, cert);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_CERT);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x28) as *mut *const u8, cert_info.as_ptr());
            for action in [
                &WINTRUST_ACTION_GENERIC_CERT_VERIFY,
                &WINTRUST_ACTION_GENERIC_CHAIN_VERIFY,
                &HTTPSPROV_ACTION,
            ] {
                assert_eq!(
                    WinVerifyTrust(
                        std::ptr::null_mut(),
                        action.as_ptr(),
                        wtd.as_mut_ptr() as *mut c_void,
                    ),
                    crate::misc::crypt32::CERT_E_UNTRUSTEDROOT as i32
                );
            }

            // HTTPSPROV_ACTION forwards WINTRUST_DATA.pPolicyCallbackData (HTTPSPolicyCallbackData)
            // into CERT_CHAIN_POLICY_SSL so mismatched or missing server names are rejected.
            let tls_leaf_der = crate::misc::secur32::tests::TEST_LEAF_DER;
            let tls_cert = crate::misc::crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                tls_leaf_der.as_ptr(),
                tls_leaf_der.len() as u32,
            );
            assert!(!tls_cert.is_null());
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(0x10) as *mut *const c_void, tls_cert);
            let wrong_host_w = crate::strings::to_wide_z("wrong.example.com");
            let right_host_w = crate::strings::to_wide_z("test.example.com");
            let mut https_para = [0u8; 0x18];
            std::ptr::write_unaligned(https_para.as_mut_ptr() as *mut u32, 0x18u32); // cbStruct
            std::ptr::write_unaligned(https_para.as_mut_ptr().add(0x04) as *mut u32, 2u32); // AUTHTYPE_SERVER
            std::ptr::write_unaligned(https_para.as_mut_ptr().add(0x08) as *mut u32, 0x0100u32); // SECURITY_FLAG_IGNORE_UNKNOWN_CA
            std::ptr::write_unaligned(
                https_para.as_mut_ptr().add(0x10) as *mut *const u16,
                wrong_host_w.as_ptr(),
            );
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                https_para.as_ptr() as *const c_void,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x800B_010Fu32 as i32, // CERT_E_CN_NO_MATCH
            );
            // Missing server name with AUTHTYPE_SERVER (without IGNORE_CN) is also rejected
            std::ptr::write_unaligned(
                https_para.as_mut_ptr().add(0x10) as *mut *const u16,
                std::ptr::null(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x800B_010Fu32 as i32, // CERT_E_CN_NO_MATCH
            );
            // Matching SAN hostname passes when revocation check is WTD_REVOKE_NONE
            std::ptr::write_unaligned(
                https_para.as_mut_ptr().add(0x10) as *mut *const u16,
                right_host_w.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
            );

            // HTTPSPROV_ACTION with AUTHTYPE_CLIENT (1) MUST enforce clientAuth EKU:
            // TEST_LEAF_DER (serverAuth-only) is rejected with CERT_E_WRONG_USAGE even with
            // SECURITY_FLAG_IGNORE_UNKNOWN_CA, while TEST_MTLS_CLIENT_DER (clientAuth EKU) passes.
            std::ptr::write_unaligned(https_para.as_mut_ptr().add(0x04) as *mut u32, 1u32); // AUTHTYPE_CLIENT
            std::ptr::write_unaligned(
                https_para.as_mut_ptr().add(0x10) as *mut *const u16,
                std::ptr::null(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CERT_E_WRONG_USAGE as i32,
                "AUTHTYPE_CLIENT must reject serverAuth-only certificate"
            );
            let client_auth_cert = crate::misc::crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_MTLS_CLIENT_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_MTLS_CLIENT_DER.len() as u32,
            );
            assert!(!client_auth_cert.is_null());
            std::ptr::write_unaligned(
                cert_info.as_mut_ptr().add(0x10) as *mut *const c_void,
                client_auth_cert,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
                "AUTHTYPE_CLIENT should accept clientAuth certificate when unknown CA is ignored"
            );
            crate::misc::crypt32::CertFreeCertificateContext(client_auth_cert);
            // Restore AUTHTYPE_SERVER + tls_cert for subsequent checks below.
            std::ptr::write_unaligned(https_para.as_mut_ptr().add(0x04) as *mut u32, 2u32);
            std::ptr::write_unaligned(
                https_para.as_mut_ptr().add(0x10) as *mut *const u16,
                right_host_w.as_ptr(),
            );
            std::ptr::write_unaligned(
                cert_info.as_mut_ptr().add(0x10) as *mut *const c_void,
                tls_cert,
            );

            // WINTRUST_ACTION_GENERIC_CHAIN_VERIFY with WTD_GENERIC_CHAIN_POLICY_DATA MUST invoke
            // pfnPolicyCallback with the built signer chain and return its HRESULT (rather than
            // bypassing it with CERT_CHAIN_POLICY_BASE).
            struct GenericPolicyCtx {
                called: usize,
                saw_chain: bool,
                saw_prov_data: bool,
                expected_wtd: *mut c_void,
                return_hr: i32,
            }
            unsafe extern "C" fn test_generic_chain_policy_cb(
                prov_data: u64,
                _step_err: u64,
                _reg_settings: u64,
                c_signer: u64,
                rgp_signer: u64,
                pv_policy_arg: u64,
                _a7: u64,
                _a8: u64,
            ) -> u64 {
                let ctx = &mut *(pv_policy_arg as *mut GenericPolicyCtx);
                ctx.called += 1;
                if prov_data != 0 {
                    let pd = &*(prov_data as *const CryptProviderData);
                    ctx.saw_prov_data = pd.cb_struct == std::mem::size_of::<CryptProviderData>() as u32
                        && pd.p_wintrust_data == ctx.expected_wtd
                        && !pd.pg_action_id.is_null()
                        && pd.cs_signers == 1
                        && !pd.pas_signers.is_null()
                        && !(*pd.pas_signers).p_chain_context.is_null();
                }
                if c_signer == 1 && rgp_signer != 0 {
                    let sptr = *(rgp_signer as *const *const WtdGenericChainPolicySignerInfo);
                    if !sptr.is_null() {
                        let sinfo = std::ptr::read_unaligned(sptr);
                        ctx.saw_chain = sinfo.cb_size == 0x30 && !sinfo.p_chain_context.is_null();
                    }
                }
                ctx.return_hr as u32 as u64
            }
            // Undersized WTD_GENERIC_CHAIN_POLICY_DATA (< 0x28 on Win64) returns E_INVALIDARG.
            let mut bad_gc = [0u8; 0x28];
            std::ptr::write_unaligned(bad_gc.as_mut_ptr() as *mut u32, 0x10u32);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                bad_gc.as_ptr() as *const c_void,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x8007_0057u32 as i32, // E_INVALIDARG
            );
            // SDK-sized (0x28 bytes) WTD_GENERIC_CHAIN_POLICY_DATA with pSignerChainInfo
            // (WTD_GENERIC_CHAIN_POLICY_CREATE_INFO, 0x28 bytes), pfnPolicyCallback @ +0x18,
            // and pvPolicyArg @ +0x20.
            let mut signer_chain_info = [0u8; 0x28];
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(
                signer_chain_info.as_mut_ptr().add(0x18) as *mut u32,
                CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            );
            let mut cb_ctx = GenericPolicyCtx {
                called: 0,
                saw_chain: false,
                saw_prov_data: false,
                expected_wtd: wtd.as_mut_ptr() as *mut c_void,
                return_hr: 0x800B_0111u32 as i32, // TRUST_E_EXPLICIT_DISTRUST
            };
            let mut gc_para = [0u8; 0x28];
            std::ptr::write_unaligned(gc_para.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x08) as *mut *const u8,
                signer_chain_info.as_ptr(),
            );
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x18) as *mut usize,
                test_generic_chain_policy_cb as *const () as usize,
            );
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x20) as *mut *mut c_void,
                &mut cb_ctx as *mut GenericPolicyCtx as *mut c_void,
            );
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                gc_para.as_ptr() as *const c_void,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x800B_0111u32 as i32,
                "restrictive WTD_GENERIC_CHAIN_POLICY_DATA callback must be invoked and honored"
            );
            assert_eq!(cb_ctx.called, 1);
            assert!(cb_ctx.saw_chain, "callback must receive non-null PCCERT_CHAIN_CONTEXT");
            assert!(
                cb_ctx.saw_prov_data,
                "callback must receive valid non-null PCRYPT_PROVIDER_DATA even without WTD_STATEACTION_VERIFY"
            );
            // Accepting callback returns ERROR_SUCCESS.
            cb_ctx.return_hr = ERROR_SUCCESS;
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
            );
            assert_eq!(cb_ctx.called, 2);
            // Without pfnPolicyCallback, pSignerChainInfo->dwFlags (revocation) is still applied.
            std::ptr::write_unaligned(gc_para.as_mut_ptr().add(0x18) as *mut usize, 0usize);
            assert_ne!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
                "pSignerChainInfo revocation flags must fail closed when callback is NULL"
            );
            // With an exclusive-root hChainEngine trusting TEST_CA_DER (so the chain itself is
            // trusted), pSignerChainInfo->pChainPara MUST still enforce RequestedUsage,
            // RequestedIssuancePolicy, and pStrongSignPara!
            let excl_root_st = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    excl_root_st,
                    X509_ASN_ENCODING,
                    crate::misc::secur32::tests::TEST_CA_DER.as_ptr(),
                    crate::misc::secur32::tests::TEST_CA_DER.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
            std::ptr::write_unaligned(
                eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
                excl_root_st,
            );
            let mut excl_eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng_cfg.as_ptr() as *const c_void,
                    &mut excl_eng,
                ),
                1
            );
            std::ptr::write_unaligned(
                signer_chain_info.as_mut_ptr().add(0x08) as *mut *mut c_void,
                excl_eng,
            );
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr().add(0x18) as *mut u32, 0u32);
            // Baseline without pChainPara passes via exclusive-root hChainEngine.
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            // 1. RequestedUsage requiring codeSigning (1.3.6.1.5.5.7.3.3) on serverAuth-only
            //    TEST_LEAF_DER MUST fail with CERT_E_WRONG_USAGE.
            let code_sign_oid = b"1.3.6.1.5.5.7.3.3\0";
            let usage_ptrs = [code_sign_oid.as_ptr()];
            let mut chain_para = [0u8; 0x60];
            std::ptr::write_unaligned(chain_para.as_mut_ptr() as *mut u32, 0x60u32);
            std::ptr::write_unaligned(chain_para.as_mut_ptr().add(0x08) as *mut u32, 0u32); // AND
            std::ptr::write_unaligned(chain_para.as_mut_ptr().add(0x10) as *mut u32, 1u32);
            std::ptr::write_unaligned(
                chain_para.as_mut_ptr().add(0x18) as *mut *const *const u8,
                usage_ptrs.as_ptr(),
            );
            std::ptr::write_unaligned(
                signer_chain_info.as_mut_ptr().add(0x10) as *mut *const u8,
                chain_para.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CERT_E_WRONG_USAGE as i32,
                "pChainPara RequestedUsage must reject disallowed EKU"
            );
            // Matching RequestedUsage (serverAuth 1.3.6.1.5.5.7.3.1) passes.
            let srv_auth_oid = b"1.3.6.1.5.5.7.3.1\0";
            let srv_usage_ptrs = [srv_auth_oid.as_ptr()];
            std::ptr::write_unaligned(
                chain_para.as_mut_ptr().add(0x18) as *mut *const *const u8,
                srv_usage_ptrs.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            // 2. RequestedIssuancePolicy missing on leaf MUST fail with CERT_E_INVALID_POLICY.
            let req_pol_oid = b"1.2.3.4.5.6\0";
            let pol_ptrs = [req_pol_oid.as_ptr()];
            std::ptr::write_unaligned(chain_para.as_mut_ptr().add(0x20) as *mut u32, 0u32);
            std::ptr::write_unaligned(chain_para.as_mut_ptr().add(0x28) as *mut u32, 1u32);
            std::ptr::write_unaligned(
                chain_para.as_mut_ptr().add(0x30) as *mut *const *const u8,
                pol_ptrs.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CERT_E_INVALID_POLICY as i32,
                "pChainPara RequestedIssuancePolicy must reject missing policy"
            );
            // 3. pStrongSignPara: SDK CERT_STRONG_SIGN_PARA_OS_CURRENT
            //    (dwInfoChoice = CERT_STRONG_SIGN_OID_INFO_CHOICE = 2,
            //     pszOID = szOID_CERT_STRONG_SIGN_OS_CURRENT = "1.3.6.1.4.1.311.72.1.2")
            //    must succeed on our SHA-256-signed chain.
            std::ptr::write_unaligned(chain_para.as_mut_ptr().add(0x28) as *mut u32, 0u32);
            let strong_oid = b"1.3.6.1.4.1.311.72.1.2\0";
            let mut strong_ss = [0u8; 0x10];
            std::ptr::write_unaligned(strong_ss.as_mut_ptr() as *mut u32, 0x10u32);
            std::ptr::write_unaligned(strong_ss.as_mut_ptr().add(4) as *mut u32, 2u32); // CERT_STRONG_SIGN_OID_INFO_CHOICE
            std::ptr::write_unaligned(
                strong_ss.as_mut_ptr().add(8) as *mut *const u8,
                strong_oid.as_ptr(),
            );
            std::ptr::write_unaligned(
                chain_para.as_mut_ptr().add(0x50) as *mut *const u8,
                strong_ss.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
                "CERT_STRONG_SIGN_PARA_OS_CURRENT (dwInfoChoice=2) must succeed on SHA-256 chain"
            );
            // Unknown strong-sign OID under CERT_STRONG_SIGN_OID_INFO_CHOICE (2) must fail closed.
            let bad_oid = b"1.2.3.4.5.999\0";
            std::ptr::write_unaligned(
                strong_ss.as_mut_ptr().add(8) as *mut *const u8,
                bad_oid.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                CERT_E_CHAINING,
                "unrecognized strong-sign OID must fail closed"
            );
            // CERT_STRONG_SIGN_SERIALIZED_INFO_CHOICE (dwInfoChoice=1) must fail closed
            // without treating pSerializedInfo as an ANSI OID string.
            let fake_serialized_struct = [0xDEu8, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04];
            std::ptr::write_unaligned(strong_ss.as_mut_ptr().add(4) as *mut u32, 1u32); // CERT_STRONG_SIGN_SERIALIZED_INFO_CHOICE
            std::ptr::write_unaligned(
                strong_ss.as_mut_ptr().add(8) as *mut *const u8,
                fake_serialized_struct.as_ptr(),
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                CERT_E_CHAINING,
                "CERT_STRONG_SIGN_SERIALIZED_INFO_CHOICE (dwInfoChoice=1) must fail closed"
            );
            crate::misc::crypt32::CertFreeCertificateChainEngine(excl_eng);
            crate::misc::crypt32::CertCloseStore(excl_root_st, 0);
            // Undersized pSignerChainInfo (< 0x28) returns E_INVALIDARG.
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr() as *mut u32, 0x10u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x8007_0057u32 as i32,
            );
            // Restore HTTPS policy callback pointer for subsequent revocation checks below.
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                https_para.as_ptr() as *const c_void,
            );
            // Requested revocation checks (via either fdwRevocationChecks or dwProvFlags) MUST
            // fail closed when positive revocation status cannot be obtained, rather than returning
            // ERROR_SUCCESS.
            assert_eq!(map_wintrust_revocation_flags(WTD_REVOKE_NONE, 0), 0);
            assert_eq!(
                map_wintrust_revocation_flags(WTD_REVOKE_WHOLECHAIN, 0),
                CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            );
            assert_eq!(
                map_wintrust_revocation_flags(WTD_REVOKE_WHOLECHAIN, WTD_REVOCATION_CHECK_NONE),
                0
            );
            assert_eq!(
                map_wintrust_revocation_flags(
                    WTD_REVOKE_NONE,
                    WTD_REVOCATION_CHECK_END_CERT | WTD_CACHE_ONLY_URL_RETRIEVAL
                ),
                CERT_CHAIN_REVOCATION_CHECK_END_CERT
                    | CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL
                    | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY
            );
            assert_eq!(
                map_wintrust_revocation_flags(WTD_REVOKE_NONE, WTD_REVOCATION_CHECK_CHAIN),
                CERT_CHAIN_REVOCATION_CHECK_CHAIN
            );
            assert_eq!(
                map_wintrust_revocation_flags(
                    WTD_REVOKE_NONE,
                    WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
                ),
                CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            );

            // 1) fdwRevocationChecks = WTD_REVOKE_WHOLECHAIN -> fails closed
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x1C) as *mut u32,
                WTD_REVOKE_WHOLECHAIN,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CRYPT_E_REVOCATION_OFFLINE as i32,
            );
            // 2) dwProvFlags = WTD_REVOCATION_CHECK_NONE disables revocation checking
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x48) as *mut u32,
                WTD_REVOCATION_CHECK_NONE,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
            );
            // 3) Each WTD_REVOCATION_CHECK_* mode in dwProvFlags fails closed when offline/unknown
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x1C) as *mut u32, WTD_REVOKE_NONE);
            for prov_flag in [
                WTD_REVOCATION_CHECK_END_CERT,
                WTD_REVOCATION_CHECK_CHAIN,
                WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
                WTD_REVOCATION_CHECK_END_CERT | WTD_CACHE_ONLY_URL_RETRIEVAL,
            ] {
                std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x48) as *mut u32, prov_flag);
                assert_eq!(
                    WinVerifyTrust(
                        std::ptr::null_mut(),
                        HTTPSPROV_ACTION.as_ptr(),
                        wtd.as_mut_ptr() as *mut c_void,
                    ),
                    crate::misc::crypt32::CRYPT_E_REVOCATION_OFFLINE as i32,
                    "dwProvFlags={prov_flag:#x} must fail closed when revocation is unavailable"
                );
            }
            // Reset revocation fields before subsequent tests
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x1C) as *mut u32, WTD_REVOKE_NONE);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x48) as *mut u32, 0u32);
            // Truncated HTTPSPolicyCallbackData -> E_INVALIDARG
            std::ptr::write_unaligned(https_para.as_mut_ptr() as *mut u32, 8u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x8007_0057u32 as i32,
            );
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                std::ptr::null(),
            );
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(0x10) as *mut *const c_void, cert);
            crate::misc::crypt32::CertFreeCertificateContext(tls_cert);

            // WTD_CHOICE_SIGNER: an unsigned/forged CMSG_SIGNER_INFO (only issuer + serial,
            // empty EncryptedHash) MUST fail cryptographically with TRUST_E_BAD_DIGEST before
            // reaching chain-policy evaluation.
            let cctx = std::ptr::read_unaligned(cert as *const CertContext);
            let ci = std::ptr::read_unaligned(cctx.p_cert_info);
            let mut forged_si: CmsgSignerInfo = std::mem::zeroed();
            forged_si.issuer = ci.issuer;
            forged_si.serial_number = ci.serial_number;
            let stores = [st];
            let mut sgnr_info = [0u8; 0x28];
            std::ptr::write_unaligned(sgnr_info.as_mut_ptr() as *mut u32, sgnr_info.len() as u32);
            std::ptr::write_unaligned(sgnr_info.as_mut_ptr().add(0x10) as *mut *const CmsgSignerInfo, &forged_si);
            std::ptr::write_unaligned(sgnr_info.as_mut_ptr().add(0x18) as *mut u32, 1);
            std::ptr::write_unaligned(sgnr_info.as_mut_ptr().add(0x20) as *mut *const *mut c_void, stores.as_ptr());
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_SIGNER);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x28) as *mut *const u8, sgnr_info.as_ptr());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_BAD_DIGEST
            );

            // Real cryptographically signed CMSG_SIGNER_INFO extracted from PKCS7_SIGNED_DER
            // passes signature verification and reaches chain-policy check (CERT_E_UNTRUSTEDROOT),
            // while flipping a bit in its EncryptedHash fails earlier with TRUST_E_BAD_DIGEST.
            let h_si_msg = crate::misc::crypt32::CryptMsgOpenToDecode(
                X509_ASN_ENCODING | 0x0001_0000,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_si_msg.is_null());
            assert_eq!(
                crate::misc::crypt32::CryptMsgUpdate(h_si_msg, pkcs7.as_ptr(), pkcs7.len() as u32, 1),
                1
            );
            let mut si_sz = 0u32;
            assert_eq!(
                crate::misc::crypt32::CryptMsgGetParam(h_si_msg, 6, 0, std::ptr::null_mut(), &mut si_sz),
                1
            );
            let mut real_si_buf = vec![0u8; si_sz as usize];
            assert_eq!(
                crate::misc::crypt32::CryptMsgGetParam(
                    h_si_msg,
                    6,
                    0,
                    real_si_buf.as_mut_ptr() as *mut c_void,
                    &mut si_sz,
                ),
                1
            );
            std::ptr::write_unaligned(
                sgnr_info.as_mut_ptr().add(0x10) as *mut *const CmsgSignerInfo,
                real_si_buf.as_ptr() as *const CmsgSignerInfo,
            );
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                crate::misc::crypt32::CERT_E_UNTRUSTEDROOT as i32
            );
            // Flip 1 byte in real EncryptedHash -> TRUST_E_BAD_DIGEST
            let real_si_hdr = std::ptr::read_unaligned(real_si_buf.as_ptr() as *const CmsgSignerInfo);
            let hash_off = (real_si_hdr.encrypted_hash.pb_data as usize) - (real_si_buf.as_ptr() as usize);
            real_si_buf[hash_off] ^= 0x01;
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_BAD_DIGEST
            );
            crate::misc::crypt32::CryptMsgClose(h_si_msg);

            // WTD_CHOICE_CATALOG: validates CTL structure, member tag & member digest, AND signer chain
            let tmp_dir = std::env::temp_dir().join(format!("wintrust_cat_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let tmp_non_ctl = tmp_dir.join("notctl.cat");
            std::fs::write(&tmp_non_ctl, pkcs7).unwrap();
            let tmp_ctl = tmp_dir.join("real.cat");
            let ctl_signed = crate::misc::crypt32::tests::test_vectors::CATALOG_CTL_SIGNED_DER;
            let member_payload = crate::misc::crypt32::tests::test_vectors::CATALOG_MEMBER_PAYLOAD;
            std::fs::write(&tmp_ctl, ctl_signed).unwrap();
            let tmp_member = tmp_dir.join("member.bin");
            std::fs::write(&tmp_member, member_payload).unwrap();
            let tmp_bad_member = tmp_dir.join("tampered.bin");
            std::fs::write(&tmp_bad_member, b"tampered-payload").unwrap();
            crate::path::add_mount("T:\\", &tmp_dir);

            let non_ctl_w = crate::strings::to_wide_z("T:\\notctl.cat");
            let ctl_w = crate::strings::to_wide_z("T:\\real.cat");
            let tag_ok_w = crate::strings::to_wide_z("MEMBER01");
            let tag_bad_w = crate::strings::to_wide_z("OTHER99");
            let member_w = crate::strings::to_wide_z("T:\\member.bin");
            let bad_member_w = crate::strings::to_wide_z("T:\\tampered.bin");
            let good_hash = Digest::Sha256.hash(member_payload);
            let mut wrong_hash = good_hash.clone();
            wrong_hash[0] ^= 0xFF;

            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_CATALOG);
            // 1) Non-CTL PKCS#7 is rejected with TRUST_E_SUBJECT_FORM_UNKNOWN
            let mut cat_info = [0u8; 0x38];
            std::ptr::write_unaligned(cat_info.as_mut_ptr() as *mut u32, cat_info.len() as u32);
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x08) as *mut *const u16, non_ctl_w.as_ptr());
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x28) as *mut *const u8, cat_info.as_ptr());
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                TRUST_E_SUBJECT_FORM_UNKNOWN
            );

            // 2) Real CTL with NO member hash/file -> TRUST_E_NOSIGNATURE
            cat_info.fill(0);
            std::ptr::write_unaligned(cat_info.as_mut_ptr() as *mut u32, cat_info.len() as u32);
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x08) as *mut *const u16, ctl_w.as_ptr());
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                TRUST_E_NOSIGNATURE
            );

            // 3) Real CTL with matching member tag + WRONG hash -> TRUST_E_BAD_DIGEST
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x10) as *mut *const u16, tag_ok_w.as_ptr());
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x28) as *mut *const u8, wrong_hash.as_ptr());
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x30) as *mut u32, wrong_hash.len() as u32);
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                TRUST_E_BAD_DIGEST
            );

            // 4) Real CTL with unknown member tag -> TRUST_E_NOSIGNATURE
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x10) as *mut *const u16, tag_bad_w.as_ptr());
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x28) as *mut *const u8, good_hash.as_ptr());
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x30) as *mut u32, good_hash.len() as u32);
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                TRUST_E_NOSIGNATURE
            );

            // 5) Real CTL with matching member tag + GOOD hash -> passes membership check and
            // reaches signer chain trust check (CERT_E_UNTRUSTEDROOT for self-signed test cert)
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x10) as *mut *const u16, tag_ok_w.as_ptr());
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                crate::misc::crypt32::CERT_E_UNTRUSTEDROOT as i32
            );

            // 6) Real CTL with pcwszMemberFilePath: tampered member file -> TRUST_E_BAD_DIGEST,
            // genuine member file -> passes membership check (reaches CERT_E_UNTRUSTEDROOT)
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x28) as *mut *const u8, std::ptr::null());
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x30) as *mut u32, 0);
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x18) as *mut *const u16, bad_member_w.as_ptr());
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                TRUST_E_BAD_DIGEST
            );
            std::ptr::write_unaligned(cat_info.as_mut_ptr().add(0x18) as *mut *const u16, member_w.as_ptr());
            assert_eq!(
                WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(), wtd.as_mut_ptr() as *mut c_void),
                crate::misc::crypt32::CERT_E_UNTRUSTEDROOT as i32
            );
            let _ = std::fs::remove_dir_all(&tmp_dir);

            crate::misc::crypt32::CertFreeCertificateContext(cert);
            crate::misc::crypt32::CertCloseStore(st, 0);

            // Binary 20-byte SHA-1 subjectIdentifier matches uppercase/lowercase hex member tag
            let bin_sha1: [u8; 20] = [
                0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x10, 0x20,
                0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xA0, 0xB0, 0xC0,
            ];
            assert!(ctl_subject_id_matches_tag(
                &bin_sha1,
                &[],
                "0123456789ABCDEF102030405060708090A0B0C0"
            ));
            assert!(ctl_subject_id_matches_tag(
                &bin_sha1,
                &[],
                "0123456789abcdef102030405060708090a0b0c0"
            ));
            assert!(!ctl_subject_id_matches_tag(
                &bin_sha1,
                &[],
                "FF23456789ABCDEF102030405060708090A0B0C0"
            ));

            // RFC 5652 §5.6: mutating encapContentInfo.eContentType without changing the
            // content or signature MUST fail verify_standalone_pkcs7 (content-type mismatch).
            let mut tampered_ctl = ctl_signed.to_vec();
            let oid_data: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
            let pos = tampered_ctl
                .windows(OID_CTL.len())
                .position(|w| w == OID_CTL)
                .expect("CATALOG_CTL_SIGNED_DER must contain OID_CTL in encapContentInfo");
            tampered_ctl[pos..pos + OID_CTL.len()].copy_from_slice(oid_data);
            assert_eq!(
                verify_standalone_pkcs7(&tampered_ctl, None).err(),
                Some(TRUST_E_BAD_DIGEST)
            );

            // RFC 5652 §5.3: attribute-free SignedData succeeds for id-data, but MUST be
            // rejected when relabeled as a non-DATA content type (e.g. szOID_CTL).
            let noattr = crate::misc::crypt32::tests::test_vectors::PKCS7_NOATTR_DATA_DER;
            assert!(verify_standalone_pkcs7(noattr, None).is_ok());
            let mut relabeled_noattr = noattr.to_vec();
            let dpos = relabeled_noattr
                .windows(OID_DATA.len())
                .position(|w| w == OID_DATA)
                .expect("PKCS7_NOATTR_DATA_DER must contain OID_DATA");
            relabeled_noattr[dpos..dpos + OID_DATA.len()].copy_from_slice(OID_CTL);
            assert_eq!(
                verify_standalone_pkcs7(&relabeled_noattr, None).err(),
                Some(TRUST_E_BAD_DIGEST)
            );

            // Invalid union choice returns TRUST_E_SUBJECT_FORM_UNKNOWN
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, 99);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_TRUSTPROVIDER_TEST.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_SUBJECT_FORM_UNKNOWN
            );
        }
    }

    #[test]
    fn generic_chain_verify_callback_excludes_unverified_embedded_certs() {
        fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if body.len() < 0x80 {
                out.push(body.len() as u8);
            } else if body.len() < 0x100 {
                out.push(0x81);
                out.push(body.len() as u8);
            } else {
                out.push(0x82);
                out.push((body.len() >> 8) as u8);
                out.push((body.len() & 0xFF) as u8);
            }
            out.extend_from_slice(body);
            out
        }

        // Take a genuinely signed standalone PKCS#7 blob and append an unrelated CA certificate
        // (`TEST_CA_DER`) into SignedData.certificates (tag 0xA0) without touching the signature.
        let orig = crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;
        let injected_ca = crate::misc::secur32::tests::TEST_CA_DER;
        let ci = der_children(orig).unwrap()[0];
        let ci_kids = der_children(ci.val).unwrap();
        let sd = der_children(ci_kids[1].val).unwrap()[0];
        let sd_kids = der_children(sd.val).unwrap();
        let mut rebuilt_sd = Vec::new();
        let mut found_certs = false;
        for child in sd_kids {
            if child.tag == 0xA0 {
                found_certs = true;
                let mut new_certs = child.val.to_vec();
                new_certs.extend_from_slice(injected_ca);
                rebuilt_sd.extend_from_slice(&der_tlv(0xA0, &new_certs));
            } else {
                rebuilt_sd.extend_from_slice(child.raw);
            }
        }
        assert!(found_certs);
        let mut rebuilt_ci = Vec::new();
        rebuilt_ci.extend_from_slice(ci_kids[0].raw);
        rebuilt_ci.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, &rebuilt_sd)));
        let stuffed_p7 = der_tlv(0x30, &rebuilt_ci);

        // Callback inspects every element in `rgpChain[0]->rgpElement[0..cElement]`.
        struct PinCbCtx {
            called: usize,
            seen_elements: Vec<Vec<u8>>,
        }
        unsafe extern "C" fn inspect_chain_cb(
            _prov_data: u64,
            _step_err: u64,
            _reg_settings: u64,
            c_signer: u64,
            rgp_signer: u64,
            pv_policy_arg: u64,
            _a7: u64,
            _a8: u64,
        ) -> u64 {
            let ctx = &mut *(pv_policy_arg as *mut PinCbCtx);
            ctx.called += 1;
            if c_signer == 1 && rgp_signer != 0 {
                let sptr = *(rgp_signer as *const *const WtdGenericChainPolicySignerInfo);
                if !sptr.is_null() {
                    let sinfo = std::ptr::read_unaligned(sptr);
                    if !sinfo.p_chain_context.is_null() {
                        let cc = &*(sinfo.p_chain_context as *const CertChainContext);
                        if cc.c_chain > 0 && !cc.rgp_chain.is_null() {
                            let simple = &*(*cc.rgp_chain);
                            for i in 0..simple.c_element as usize {
                                let el = &*(*simple.rgp_element.add(i));
                                let cert = &*el.p_cert_context;
                                let der = std::slice::from_raw_parts(
                                    cert.pb_cert_encoded,
                                    cert.cb_cert_encoded as usize,
                                );
                                ctx.seen_elements.push(der.to_vec());
                            }
                        }
                    }
                }
            }
            ERROR_SUCCESS as u32 as u64
        }

        unsafe {
            let mut cb_ctx = PinCbCtx {
                called: 0,
                seen_elements: Vec::new(),
            };
            let mut gc_para = [0u8; 0x28];
            std::ptr::write_unaligned(gc_para.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x18) as *mut usize,
                inspect_chain_cb as *const () as usize,
            );
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x20) as *mut *mut c_void,
                &mut cb_ctx as *mut PinCbCtx as *mut c_void,
            );

            let mut blob_info = [0u8; 0x38];
            std::ptr::write_unaligned(blob_info.as_mut_ptr() as *mut u32, 0x38u32);
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x20) as *mut u32,
                stuffed_p7.len() as u32,
            );
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x28) as *mut *const u8,
                stuffed_p7.as_ptr(),
            );

            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, 0x58u32);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                gc_para.as_ptr() as *const c_void,
            );
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_BLOB);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x28) as *mut *const u8,
                blob_info.as_ptr(),
            );

            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(cb_ctx.called, 1);
            assert_eq!(
                cb_ctx.seen_elements.len(),
                1,
                "callback chain must contain only the verified signer path, not unrelated embedded certs"
            );
            assert!(
                !cb_ctx.seen_elements.iter().any(|d| d.as_slice() == injected_ca),
                "unrelated CA appended to SignedData.certificates must never appear in callback chain"
            );

            // Direct CertGetCertificateChain with an unrelated CA in hAdditionalStore must emit
            // ONLY [TEST_LEAF_DER, TEST_CA_DER] (verified issuer path), never the unrelated CA.
            let leaf_ctx = crate::misc::crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_LEAF_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_LEAF_DER.len() as u32,
            );
            let add_st = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            let unrelated_ca = crate::misc::crypt32::tests::test_vectors::RSA2048_CA_DER;
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    add_st,
                    X509_ASN_ENCODING,
                    unrelated_ca.as_ptr(),
                    unrelated_ca.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let root_st = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    root_st,
                    X509_ASN_ENCODING,
                    injected_ca.as_ptr(),
                    injected_ca.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng_cfg.as_ptr() as *const c_void,
                    &mut eng,
                ),
                1
            );
            let mut ch: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertGetCertificateChain(
                    eng,
                    leaf_ctx,
                    std::ptr::null(),
                    add_st,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut ch,
                ),
                1
            );
            let cc = &*(ch as *const CertChainContext);
            let simple = &*(*cc.rgp_chain);
            assert_eq!(simple.c_element, 2, "verified path must contain [leaf, verified root]");
            let el0 = &*((*(*simple.rgp_element.add(0))).p_cert_context);
            let el1 = &*((*(*simple.rgp_element.add(1))).p_cert_context);
            assert_eq!(
                std::slice::from_raw_parts(el0.pb_cert_encoded, el0.cb_cert_encoded as usize),
                crate::misc::secur32::tests::TEST_LEAF_DER
            );
            assert_eq!(
                std::slice::from_raw_parts(el1.pb_cert_encoded, el1.cb_cert_encoded as usize),
                injected_ca
            );
            crate::misc::crypt32::CertFreeCertificateChain(ch);
            crate::misc::crypt32::CertFreeCertificateChainEngine(eng);
            crate::misc::crypt32::CertCloseStore(root_st, 0);
            crate::misc::crypt32::CertCloseStore(add_st, 0);

            // Same-SPKI forged issuer attack: copy `TEST_CA_DER`'s exact Subject DN and
            // SubjectPublicKeyInfo into a forged certificate with an attacker-chosen serial and
            // invalid signature. Even though single-step `verify_cert_signed_by_der(leaf, fake_ca)`
            // returns true, `resolve_verified_issuer_path` MUST bind emitted elements to the
            // authenticated path and NEVER expose `fake_ca` (neither when trusted nor untrusted).
            let ca_top = der_children(der_children(injected_ca).unwrap()[0].val).unwrap();
            let ca_tbs_kids = der_children(ca_top[0].val).unwrap();
            let mut fake_tbs = Vec::new();
            let mut ca_idx = 0usize;
            if ca_tbs_kids[0].tag == 0xA0 {
                fake_tbs.extend_from_slice(ca_tbs_kids[0].raw);
                ca_idx = 1;
            }
            fake_tbs.extend_from_slice(&der_tlv(0x02, &[0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE])); // forged serial
            fake_tbs.extend_from_slice(ca_tbs_kids[ca_idx + 1].raw); // sigAlg
            fake_tbs.extend_from_slice(ca_tbs_kids[ca_idx + 2].raw); // issuer
            fake_tbs.extend_from_slice(ca_tbs_kids[ca_idx + 3].raw); // validity
            fake_tbs.extend_from_slice(ca_tbs_kids[ca_idx + 4].raw); // copied subject
            fake_tbs.extend_from_slice(ca_tbs_kids[ca_idx + 5].raw); // copied SPKI
            let mut fake_cert_body = der_tlv(0x30, &fake_tbs);
            fake_cert_body.extend_from_slice(ca_top[1].raw); // sigAlg
            fake_cert_body.extend_from_slice(&der_tlv(0x03, &[0x00; 65])); // invalid dummy signature
            let fake_ca_der = der_tlv(0x30, &fake_cert_body);
            assert_ne!(fake_ca_der.as_slice(), injected_ca);
            assert!(
                crate::misc::crypt32::verify_cert_signed_by_der(
                    crate::misc::secur32::tests::TEST_LEAF_DER,
                    &fake_ca_der,
                ),
                "precondition: same-SPKI forgery verifies child signature on a naive single-step check"
            );

            // (a) Trusted case: `fake_ca_der` in hAdditionalStore + genuine `TEST_CA_DER` in exclusive
            //     root store -> chain MUST emit [TEST_LEAF_DER, TEST_CA_DER], never `fake_ca_der`.
            let fake_add_st =
                crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    fake_add_st,
                    X509_ASN_ENCODING,
                    fake_ca_der.as_ptr(),
                    fake_ca_der.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let genuine_root_st =
                crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    genuine_root_st,
                    X509_ASN_ENCODING,
                    injected_ca.as_ptr(),
                    injected_ca.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng2_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng2_cfg.as_mut_ptr() as *mut u32, eng2_cfg.len() as u32);
            std::ptr::write_unaligned(
                eng2_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
                genuine_root_st,
            );
            let mut eng2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng2_cfg.as_ptr() as *const c_void,
                    &mut eng2,
                ),
                1
            );
            let mut ch2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertGetCertificateChain(
                    eng2,
                    leaf_ctx,
                    std::ptr::null(),
                    fake_add_st,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut ch2,
                ),
                1
            );
            let cc2 = &*(ch2 as *const CertChainContext);
            assert_eq!(cc2.trust_status.dw_error_status, 0);
            let simple2 = &*(*cc2.rgp_chain);
            assert_eq!(simple2.c_element, 2);
            let e2_1 = &*((*(*simple2.rgp_element.add(1))).p_cert_context);
            let e2_1_der =
                std::slice::from_raw_parts(e2_1.pb_cert_encoded, e2_1.cb_cert_encoded as usize);
            assert_eq!(
                e2_1_der, injected_ca,
                "same-SPKI forged issuer in hAdditionalStore must never replace the genuine trust-store root"
            );
            crate::misc::crypt32::CertFreeCertificateChain(ch2);
            crate::misc::crypt32::CertFreeCertificateChainEngine(eng2);
            crate::misc::crypt32::CertCloseStore(genuine_root_st, 0);

            // (b) Untrusted case: `fake_ca_der` in hAdditionalStore, no trusted root ->
            //     `fake_ca_der` is NOT self-signed, so chain MUST emit ONLY [TEST_LEAF_DER].
            let empty_root_st =
                crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            let mut eng3_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng3_cfg.as_mut_ptr() as *mut u32, eng3_cfg.len() as u32);
            std::ptr::write_unaligned(
                eng3_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
                empty_root_st,
            );
            let mut eng3: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng3_cfg.as_ptr() as *const c_void,
                    &mut eng3,
                ),
                1
            );
            let mut ch3: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertGetCertificateChain(
                    eng3,
                    leaf_ctx,
                    std::ptr::null(),
                    fake_add_st,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut ch3,
                ),
                1
            );
            let cc3 = &*(ch3 as *const CertChainContext);
            let simple3 = &*(*cc3.rgp_chain);
            assert_eq!(
                simple3.c_element, 1,
                "unauthenticated same-SPKI forged issuer must not be emitted on untrusted chains either"
            );
            crate::misc::crypt32::CertFreeCertificateChain(ch3);
            crate::misc::crypt32::CertFreeCertificateChainEngine(eng3);
            crate::misc::crypt32::CertCloseStore(empty_root_st, 0);
            crate::misc::crypt32::CertCloseStore(fake_add_st, 0);
            crate::misc::crypt32::CertFreeCertificateContext(leaf_ctx);
        }
    }

    #[test]
    fn standalone_cms_bounds_certs_and_signers_against_quadratic_dos() {
        fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if body.len() < 0x80 {
                out.push(body.len() as u8);
            } else if body.len() < 0x100 {
                out.push(0x81);
                out.push(body.len() as u8);
            } else if body.len() < 0x1_0000 {
                out.push(0x82);
                out.push((body.len() >> 8) as u8);
                out.push((body.len() & 0xFF) as u8);
            } else {
                out.push(0x83);
                out.push((body.len() >> 16) as u8);
                out.push(((body.len() >> 8) & 0xFF) as u8);
                out.push((body.len() & 0xFF) as u8);
            }
            out.extend_from_slice(body);
            out
        }

        // Build a standalone CMS SignedData repeating a parseable certificate `cert_count` times
        // and an unmatched syntactically valid SignerInfo `signer_count` times.
        let build_cms = |cert_count: usize, signer_count: usize| -> Vec<u8> {
            let cert_der = crate::misc::secur32::tests::TEST_LEAF_DER;
            let mut certs_body = Vec::with_capacity(cert_der.len() * cert_count);
            for _ in 0..cert_count {
                certs_body.extend_from_slice(cert_der);
            }
            // Syntactically valid SignerInfo whose issuer+serial does NOT match `cert_der`.
            let unmatched_ias = der_tlv(
                0x30,
                &[
                    der_tlv(0x30, &[]),       // empty Issuer DN
                    der_tlv(0x02, &[0x7F]),   // serial 0x7F
                ]
                .concat(),
            );
            let sha256_alg = der_tlv(0x30, &[der_tlv(0x06, OID_SHA256), der_tlv(0x05, &[])].concat());
            let rsa_alg = der_tlv(0x30, &[der_tlv(0x06, OID_RSA_ENCRYPTION), der_tlv(0x05, &[])].concat());
            let one_si = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    unmatched_ias,
                    sha256_alg.clone(),
                    rsa_alg,
                    der_tlv(0x04, &[0u8; 32]),
                ]
                .concat(),
            );
            let mut signers_body = Vec::with_capacity(one_si.len() * signer_count);
            for _ in 0..signer_count {
                signers_body.extend_from_slice(&one_si);
            }
            let eci = der_tlv(
                0x30,
                &[
                    der_tlv(0x06, OID_DATA),
                    der_tlv(0xA0, &der_tlv(0x04, b"payload")),
                ]
                .concat(),
            );
            let sd = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    der_tlv(0x31, &sha256_alg),
                    eci,
                    der_tlv(0xA0, &certs_body),
                    der_tlv(0x31, &signers_body),
                ]
                .concat(),
            );
            der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SIGNED_DATA), der_tlv(0xA0, &sd)].concat(),
            )
        };

        let check_blob_rejected = |blob: &[u8]| unsafe {
            let mut blob_info = [0u8; 0x38];
            std::ptr::write_unaligned(blob_info.as_mut_ptr() as *mut u32, 0x38u32);
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x20) as *mut u32,
                blob.len() as u32,
            );
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x28) as *mut *const u8,
                blob.as_ptr(),
            );
            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, 0x58u32);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_BLOB);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x28) as *mut *const u8,
                blob_info.as_ptr(),
            );
            let t0 = std::time::Instant::now();
            let rc = WinVerifyTrust(
                std::ptr::null_mut(),
                WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                wtd.as_mut_ptr() as *mut c_void,
            );
            assert_eq!(rc, TRUST_E_BAD_DIGEST);
            assert!(
                t0.elapsed() < std::time::Duration::from_secs(2),
                "CMS verification must reject unbounded/repeated certs & signers quickly"
            );
        };

        // 1. Over-cap certificate list is rejected immediately before parsing.
        let too_many_certs = build_cms(MAX_CMS_CERTS + 1, 1);
        check_blob_rejected(&too_many_certs);
        assert!(parse_pkcs7_signed_data(&too_many_certs, false).is_none());

        // 2. Over-cap SignerInfo list is rejected immediately.
        let too_many_signers = build_cms(1, MAX_CMS_SIGNERS + 1);
        check_blob_rejected(&too_many_signers);
        assert!(parse_pkcs7_signed_data(&too_many_signers, false).is_none());

        // 3. Worst-case within-cap (MAX_CMS_CERTS x MAX_CMS_SIGNERS) matches in O(C + S).
        let at_cap = build_cms(MAX_CMS_CERTS, MAX_CMS_SIGNERS);
        check_blob_rejected(&at_cap);

        // 4. Legitimate standalone signed blob still verifies cleanly via indexed lookup.
        assert!(verify_standalone_pkcs7(
            crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER,
            None,
        )
        .is_ok());

        // 5. Outer SignedData and ContentInfo packed with 200,000 tiny 2-byte NULL TLVs must
        //    stop immediately under tight structural bounds without allocating an ~80 MB vector.
        let mut tiny_tlvs = Vec::with_capacity(200_000 * 2);
        for _ in 0..200_000 {
            tiny_tlvs.extend_from_slice(&[0x05, 0x00]);
        }
        let bloated_sd = der_tlv(
            0x30,
            &[
                der_tlv(0x06, OID_SIGNED_DATA),
                der_tlv(0xA0, &der_tlv(0x30, &tiny_tlvs)),
            ]
            .concat(),
        );
        let t_sd = std::time::Instant::now();
        assert_eq!(verify_standalone_pkcs7(&bloated_sd, None).err(), Some(TRUST_E_BAD_DIGEST));
        assert!(parse_pkcs7_signed_data(&bloated_sd, false).is_none());
        assert!(
            t_sd.elapsed() < std::time::Duration::from_millis(200),
            "outer SignedData child cap must reject immediately before collecting 200k TLVs"
        );

        let bloated_ci = der_tlv(0x30, &tiny_tlvs);
        let t_ci = std::time::Instant::now();
        assert_eq!(verify_standalone_pkcs7(&bloated_ci, None).err(), Some(TRUST_E_NOSIGNATURE));
        assert!(parse_pkcs7_signed_data(&bloated_ci, false).is_none());
        assert!(
            t_ci.elapsed() < std::time::Duration::from_millis(200),
            "outer ContentInfo child cap must reject immediately before collecting 200k TLVs"
        );
    }

    #[test]
    fn standalone_pkcs7_preserves_cross_signed_issuer_for_chain_building() {
        use crate::misc::bcrypt::{Digest, RsaKey};

        fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if val.len() < 0x80 {
                out.push(val.len() as u8);
            } else if val.len() <= 0xFF {
                out.push(0x81);
                out.push(val.len() as u8);
            } else {
                out.push(0x82);
                out.push((val.len() >> 8) as u8);
                out.push((val.len() & 0xFF) as u8);
            }
            out.extend_from_slice(val);
            out
        }

        let root_key = RsaKey::generate(2048).expect("gen root RSA-2048");
        let ca_key = RsaKey::generate(2048).expect("gen CA RSA-2048");
        let leaf_key = RsaKey::generate(2048).expect("gen leaf RSA-2048");

        let der_uint = |bytes: &[u8]| -> Vec<u8> {
            let trimmed = match bytes.iter().position(|&b| b != 0) {
                Some(i) => &bytes[i..],
                None => &[0],
            };
            let mut v = Vec::with_capacity(trimmed.len() + 1);
            if (trimmed[0] & 0x80) != 0 {
                v.push(0);
            }
            v.extend_from_slice(trimmed);
            der_tlv(0x02, &v)
        };
        let mk_spki = |k: &RsaKey| -> Vec<u8> {
            let mut rsa_pub_body = der_uint(&k.pub_key.n);
            rsa_pub_body.extend_from_slice(&der_uint(&k.pub_key.e));
            let rsa_pub_seq = der_tlv(0x30, &rsa_pub_body);
            let mut bs = vec![0u8];
            bs.extend_from_slice(&rsa_pub_seq);
            let mut alg_body = der_tlv(0x06, OID_RSA_ENCRYPTION);
            alg_body.extend_from_slice(&der_tlv(0x05, &[]));
            let mut spki_body = der_tlv(0x30, &alg_body);
            spki_body.extend_from_slice(&der_tlv(0x03, &bs));
            der_tlv(0x30, &spki_body)
        };
        let mk_dn = |cn: &str| -> Vec<u8> {
            let mut atv = der_tlv(0x06, &[0x55, 0x04, 0x03]);
            atv.extend_from_slice(&der_tlv(0x0C, cn.as_bytes()));
            der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
        };
        let sha256_rsa_alg = {
            let mut a = der_tlv(0x06, OID_SHA256_WITH_RSA);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let sign_cert = |serial: u8,
                         subj: &str,
                         iss: &str,
                         subj_key: &RsaKey,
                         iss_key: &RsaKey,
                         is_ca: bool|
         -> Vec<u8> {
            let mut val = der_tlv(0x17, b"240101000000Z");
            val.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
            let mut exts = Vec::new();
            let mut bc_val = Vec::new();
            if is_ca {
                bc_val.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            }
            let mut bc = der_tlv(0x06, &[0x55, 0x1D, 0x13]);
            bc.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            bc.extend_from_slice(&der_tlv(0x04, &der_tlv(0x30, &bc_val)));
            exts.extend_from_slice(&der_tlv(0x30, &bc));
            if is_ca {
                let mut ku = der_tlv(0x06, &[0x55, 0x1D, 0x0F]);
                ku.extend_from_slice(&der_tlv(0x01, &[0xFF]));
                ku.extend_from_slice(&der_tlv(0x04, &der_tlv(0x03, &[0x02, 0x04]))); // keyCertSign
                exts.extend_from_slice(&der_tlv(0x30, &ku));
            } else {
                let mut eku = der_tlv(0x06, &[0x55, 0x1D, 0x25]);
                eku.extend_from_slice(&der_tlv(
                    0x04,
                    &der_tlv(0x30, &der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03])),
                ));
                exts.extend_from_slice(&der_tlv(0x30, &eku));
            }
            let mut tbs_body = der_tlv(0xA0, &der_tlv(0x02, &[0x02]));
            tbs_body.extend_from_slice(&der_tlv(0x02, &[serial]));
            tbs_body.extend_from_slice(&sha256_rsa_alg);
            tbs_body.extend_from_slice(&mk_dn(iss));
            tbs_body.extend_from_slice(&der_tlv(0x30, &val));
            tbs_body.extend_from_slice(&mk_dn(subj));
            tbs_body.extend_from_slice(&mk_spki(subj_key));
            tbs_body.extend_from_slice(&der_tlv(0xA3, &der_tlv(0x30, &exts)));
            let tbs = der_tlv(0x30, &tbs_body);
            let tbs_hash = Digest::Sha256.hash(&tbs);
            let sig = iss_key.sign_pkcs1(Some(Digest::Sha256), &tbs_hash).expect("sign cert");
            let mut sig_bits = vec![0u8];
            sig_bits.extend_from_slice(&sig);
            let mut body = tbs;
            body.extend_from_slice(&sha256_rsa_alg);
            body.extend_from_slice(&der_tlv(0x03, &sig_bits));
            der_tlv(0x30, &body)
        };

        let trusted_root = sign_cert(1, "CrossTrustedRoot", "CrossTrustedRoot", &root_key, &root_key, true);
        let self_signed_ca = sign_cert(2, "CrossSubCA", "CrossSubCA", &ca_key, &ca_key, true);
        let cross_signed_ca = sign_cert(3, "CrossSubCA", "CrossTrustedRoot", &ca_key, &root_key, true);
        let leaf_cert = sign_cert(4, "CrossLeaf", "CrossSubCA", &leaf_key, &ca_key, false);

        // Build CMS SignedData embedding [leaf_cert, self_signed_ca, cross_signed_ca]:
        // self_signed_ca is untrusted, while cross_signed_ca leads to trusted_root.
        let payload = b"cross-signed-chain-payload";
        let payload_hash = Digest::Sha256.hash(payload);
        let sig = leaf_key.sign_pkcs1(Some(Digest::Sha256), &payload_hash).expect("sign cms");
        let sha256_alg = {
            let mut a = der_tlv(0x06, OID_SHA256);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let rsa_alg = {
            let mut a = der_tlv(0x06, OID_RSA_ENCRYPTION);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let ias = der_tlv(0x30, &[mk_dn("CrossSubCA"), der_tlv(0x02, &[4])].concat());
        let signer_info = der_tlv(
            0x30,
            &[
                der_tlv(0x02, &[1]),
                ias,
                sha256_alg.clone(),
                rsa_alg,
                der_tlv(0x04, &sig),
            ]
            .concat(),
        );
        let eci = der_tlv(
            0x30,
            &[
                der_tlv(0x06, OID_DATA),
                der_tlv(0xA0, &der_tlv(0x04, payload)),
            ]
            .concat(),
        );
        let certs_bag = der_tlv(0xA0, &[leaf_cert.clone(), self_signed_ca.clone(), cross_signed_ca.clone()].concat());
        let signed_data = der_tlv(
            0x30,
            &[
                der_tlv(0x02, &[1]),
                der_tlv(0x31, &sha256_alg),
                eci,
                certs_bag,
                der_tlv(0x31, &signer_info),
            ]
            .concat(),
        );
        let p7_der = der_tlv(
            0x30,
            &[der_tlv(0x06, OID_SIGNED_DATA), der_tlv(0xA0, &signed_data)].concat(),
        );

        let parsed = verify_standalone_pkcs7(&p7_der, None).expect("standalone pkcs7 must verify");
        assert!(
            parsed.all_certs_der.iter().any(|c| c == &cross_signed_ca),
            "all_certs_der must retain cross-signed issuer candidate alongside self-signed CA"
        );

        struct CrossCbCtx {
            trust_err: u32,
            chain_ders: Vec<Vec<u8>>,
        }
        unsafe extern "C" fn cross_cb(
            _p_prov_data: u64,
            _dw_step_error: u64,
            _dw_reg_policy_settings: u64,
            c_signer: u64,
            rgp_signer: u64,
            pv_policy_arg: u64,
            _a7: u64,
            _a8: u64,
        ) -> u64 {
            let ctx = &mut *(pv_policy_arg as *mut CrossCbCtx);
            if c_signer == 1 && rgp_signer != 0 {
                let sptr = *(rgp_signer as *const *const WtdGenericChainPolicySignerInfo);
                if !sptr.is_null() {
                    let sinfo = std::ptr::read_unaligned(sptr);
                    if !sinfo.p_chain_context.is_null() {
                        let cc = &*(sinfo.p_chain_context as *const CertChainContext);
                        ctx.trust_err = cc.trust_status.dw_error_status;
                        if cc.c_chain > 0 && !cc.rgp_chain.is_null() {
                            let simple = &*(*cc.rgp_chain);
                            for i in 0..simple.c_element as usize {
                                let el = &*(*simple.rgp_element.add(i));
                                let cert = &*el.p_cert_context;
                                ctx.chain_ders.push(
                                    std::slice::from_raw_parts(
                                        cert.pb_cert_encoded,
                                        cert.cb_cert_encoded as usize,
                                    )
                                    .to_vec(),
                                );
                            }
                        }
                    }
                }
            }
            if ctx.trust_err == 0 {
                ERROR_SUCCESS as u32 as u64
            } else {
                0x800B_0109u64
            }
        }

        unsafe {
            let root_st = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    root_st,
                    X509_ASN_ENCODING,
                    trusted_root.as_ptr(),
                    trusted_root.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng_cfg.as_ptr() as *const c_void,
                    &mut eng,
                ),
                1
            );

            let mut cb_ctx = CrossCbCtx {
                trust_err: 0xFFFF,
                chain_ders: Vec::new(),
            };
            let mut signer_chain_info = [0u8; 0x28];
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(
                signer_chain_info.as_mut_ptr().add(0x08) as *mut *mut c_void,
                eng,
            );
            let mut gc_para = [0u8; 0x28];
            std::ptr::write_unaligned(gc_para.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x08) as *mut *const u8,
                signer_chain_info.as_ptr(),
            );
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x18) as *mut usize,
                cross_cb as *const () as usize,
            );
            std::ptr::write_unaligned(
                gc_para.as_mut_ptr().add(0x20) as *mut *mut c_void,
                &mut cb_ctx as *mut CrossCbCtx as *mut c_void,
            );

            let mut blob_info = [0u8; 0x38];
            std::ptr::write_unaligned(blob_info.as_mut_ptr() as *mut u32, 0x38u32);
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x20) as *mut u32,
                p7_der.len() as u32,
            );
            std::ptr::write_unaligned(
                blob_info.as_mut_ptr().add(0x28) as *mut *const u8,
                p7_der.as_ptr(),
            );

            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, 0x58u32);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                gc_para.as_ptr() as *const c_void,
            );
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_BLOB);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x28) as *mut *const u8,
                blob_info.as_ptr(),
            );

            let rc = WinVerifyTrust(
                std::ptr::null_mut(),
                WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                wtd.as_mut_ptr() as *mut c_void,
            );
            assert_eq!(
                rc, ERROR_SUCCESS,
                "WinVerifyTrust must trust leaf via embedded cross-signed CA even when untrusted self-signed CA is also embedded"
            );
            assert_eq!(cb_ctx.trust_err, 0);
            assert_eq!(cb_ctx.chain_ders, vec![leaf_cert, cross_signed_ca, trusted_root]);

            crate::misc::crypt32::CertFreeCertificateChainEngine(eng);
            crate::misc::crypt32::CertCloseStore(root_st, 0);
        }
    }

    #[test]
    fn authenticode_honors_verified_timestamps_and_lifetime_signing_flag() {
        use crate::misc::bcrypt::{Digest, RsaKey};

        fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if val.len() < 0x80 {
                out.push(val.len() as u8);
            } else if val.len() <= 0xFF {
                out.push(0x81);
                out.push(val.len() as u8);
            } else {
                out.push(0x82);
                out.push((val.len() >> 8) as u8);
                out.push((val.len() & 0xFF) as u8);
            }
            out.extend_from_slice(val);
            out
        }

        let root_key = RsaKey::generate(2048).expect("gen root");
        let signer_key = RsaKey::generate(2048).expect("gen signer");
        let tsa_key = RsaKey::generate(2048).expect("gen tsa");
        let rogue_tsa_key = RsaKey::generate(2048).expect("gen rogue tsa");

        let der_uint = |bytes: &[u8]| -> Vec<u8> {
            let trimmed = match bytes.iter().position(|&b| b != 0) {
                Some(i) => &bytes[i..],
                None => &[0],
            };
            let mut v = Vec::with_capacity(trimmed.len() + 1);
            if (trimmed[0] & 0x80) != 0 {
                v.push(0);
            }
            v.extend_from_slice(trimmed);
            der_tlv(0x02, &v)
        };
        let mk_spki = |k: &RsaKey| -> Vec<u8> {
            let mut rsa_pub_body = der_uint(&k.pub_key.n);
            rsa_pub_body.extend_from_slice(&der_uint(&k.pub_key.e));
            let rsa_pub_seq = der_tlv(0x30, &rsa_pub_body);
            let mut bs = vec![0u8];
            bs.extend_from_slice(&rsa_pub_seq);
            let mut alg_body = der_tlv(0x06, OID_RSA_ENCRYPTION);
            alg_body.extend_from_slice(&der_tlv(0x05, &[]));
            let mut spki_body = der_tlv(0x30, &alg_body);
            spki_body.extend_from_slice(&der_tlv(0x03, &bs));
            der_tlv(0x30, &spki_body)
        };
        let mk_dn = |cn: &str| -> Vec<u8> {
            let mut atv = der_tlv(0x06, &[0x55, 0x04, 0x03]);
            atv.extend_from_slice(&der_tlv(0x0C, cn.as_bytes()));
            der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
        };
        let sha256_rsa_alg = {
            let mut a = der_tlv(0x06, OID_SHA256_WITH_RSA);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let sha256_alg = {
            let mut a = der_tlv(0x06, OID_SHA256);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let rsa_alg = {
            let mut a = der_tlv(0x06, OID_RSA_ENCRYPTION);
            a.extend_from_slice(&der_tlv(0x05, &[]));
            der_tlv(0x30, &a)
        };
        let sign_cert = |serial: u8,
                         subj: &str,
                         iss: &str,
                         not_before: &[u8],
                         not_after: &[u8],
                         subj_key: &RsaKey,
                         iss_key: &RsaKey,
                         is_ca: bool,
                         ekus: &[&[u8]]|
         -> Vec<u8> {
            let mut val = der_tlv(0x17, not_before);
            val.extend_from_slice(&der_tlv(0x17, not_after));
            let mut exts = Vec::new();
            let mut bc_val = Vec::new();
            if is_ca {
                bc_val.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            }
            let mut bc = der_tlv(0x06, &[0x55, 0x1D, 0x13]);
            bc.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            bc.extend_from_slice(&der_tlv(0x04, &der_tlv(0x30, &bc_val)));
            exts.extend_from_slice(&der_tlv(0x30, &bc));
            if is_ca {
                let mut ku = der_tlv(0x06, &[0x55, 0x1D, 0x0F]);
                ku.extend_from_slice(&der_tlv(0x01, &[0xFF]));
                ku.extend_from_slice(&der_tlv(0x04, &der_tlv(0x03, &[0x02, 0x04])));
                exts.extend_from_slice(&der_tlv(0x30, &ku));
            }
            if !ekus.is_empty() {
                let mut seq = Vec::new();
                for o in ekus {
                    seq.extend_from_slice(&der_tlv(0x06, o));
                }
                let mut eku = der_tlv(0x06, &[0x55, 0x1D, 0x25]);
                eku.extend_from_slice(&der_tlv(0x04, &der_tlv(0x30, &seq)));
                exts.extend_from_slice(&der_tlv(0x30, &eku));
            }
            let mut tbs_body = der_tlv(0xA0, &der_tlv(0x02, &[0x02]));
            tbs_body.extend_from_slice(&der_tlv(0x02, &[serial]));
            tbs_body.extend_from_slice(&sha256_rsa_alg);
            tbs_body.extend_from_slice(&mk_dn(iss));
            tbs_body.extend_from_slice(&der_tlv(0x30, &val));
            tbs_body.extend_from_slice(&mk_dn(subj));
            tbs_body.extend_from_slice(&mk_spki(subj_key));
            tbs_body.extend_from_slice(&der_tlv(0xA3, &der_tlv(0x30, &exts)));
            let tbs = der_tlv(0x30, &tbs_body);
            let tbs_hash = Digest::Sha256.hash(&tbs);
            let sig = iss_key.sign_pkcs1(Some(Digest::Sha256), &tbs_hash).expect("sign cert");
            let mut sig_bits = vec![0u8];
            sig_bits.extend_from_slice(&sig);
            let mut body = tbs;
            body.extend_from_slice(&sha256_rsa_alg);
            body.extend_from_slice(&der_tlv(0x03, &sig_bits));
            der_tlv(0x30, &body)
        };

        let oid_code_signing: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
        let trusted_root = sign_cert(
            1,
            "TsTestRoot",
            "TsTestRoot",
            b"200101000000Z",
            b"350101000000Z",
            &root_key,
            &root_key,
            true,
            &[],
        );
        // Expired signer cert (valid 2020..2022, expired now).
        let expired_signer = sign_cert(
            2,
            "ExpiredCodeSigner",
            "TsTestRoot",
            b"200101000000Z",
            b"220101000000Z",
            &signer_key,
            &root_key,
            false,
            &[oid_code_signing],
        );
        // Trusted TSA cert with explicit id-kp-timeStamping EKU (valid 2020..2035).
        let trusted_tsa = sign_cert(
            3,
            "TrustedTSA",
            "TsTestRoot",
            b"200101000000Z",
            b"350101000000Z",
            &tsa_key,
            &root_key,
            false,
            &[OID_TIME_STAMPING],
        );
        // Untrusted self-signed rogue TSA.
        let rogue_tsa = sign_cert(
            4,
            "RogueTSA",
            "RogueTSA",
            b"200101000000Z",
            b"350101000000Z",
            &rogue_tsa_key,
            &rogue_tsa_key,
            false,
            &[OID_TIME_STAMPING],
        );
        // Trusted cert WITHOUT id-kp-timeStamping EKU (must not be accepted as a TSA).
        let non_tsa_cert = sign_cert(
            5,
            "NotATSA",
            "TsTestRoot",
            b"200101000000Z",
            b"350101000000Z",
            &tsa_key,
            &root_key,
            false,
            &[oid_code_signing],
        );

        // Build a minimal unsigned PE32+ buffer and compute its Authenticode SHA-256 digest.
        let mut base_pe = vec![0u8; 0x200];
        base_pe[0..2].copy_from_slice(b"MZ");
        base_pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        base_pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        base_pe[0x80 + 20..0x80 + 22].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        base_pe[0x80 + 24..0x80 + 26].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
        base_pe[0x80 + 24 + 108..0x80 + 24 + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        let pe_digest = compute_pe_authenticode_digest(&base_pe, Digest::Sha256).expect("pe digest");

        // Build SpcIndirectDataContent { data: SEQUENCE { OID, NULL }, messageDigest: DigestInfo { sha256, pe_digest } }
        let spc_data = der_tlv(0x30, &[der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x0F]), der_tlv(0x05, &[])].concat());
        let spc_digest_info = der_tlv(0x30, &[sha256_alg.clone(), der_tlv(0x04, &pe_digest)].concat());
        let spc_inner = [spc_data, spc_digest_info].concat();
        let spc_seq = der_tlv(0x30, &spc_inner);
        let spc_hash = Digest::Sha256.hash(&spc_inner);

        let attr_ct = der_tlv(
            0x30,
            &[der_tlv(0x06, OID_CONTENT_TYPE), der_tlv(0x31, &der_tlv(0x06, OID_SPC_INDIRECT_DATA))].concat(),
        );
        let attr_md = der_tlv(
            0x30,
            &[der_tlv(0x06, OID_MESSAGE_DIGEST), der_tlv(0x31, &der_tlv(0x04, &spc_hash))].concat(),
        );
        let aa_inner = [attr_ct, attr_md].concat();
        let aa_set = der_tlv(0x31, &aa_inner);
        let aa_a0 = der_tlv(0xA0, &aa_inner);
        let outer_sig = signer_key
            .sign_pkcs1(Some(Digest::Sha256), &Digest::Sha256.hash(&aa_set))
            .expect("sign outer");

        let build_rfc3161_unauth = |ts_cert: &[u8], ts_issuer_cn: &str, ts_serial: u8, ts_key: &RsaKey, imprint_input: &[u8]| -> Vec<u8> {
            let imprint_hash = Digest::Sha256.hash(imprint_input);
            let msg_imprint = der_tlv(0x30, &[sha256_alg.clone(), der_tlv(0x04, &imprint_hash)].concat());
            let tst_info = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x03, 0x01]),
                    msg_imprint,
                    der_tlv(0x02, &[0x42]),
                    der_tlv(0x18, b"20210601120000Z"),
                ]
                .concat(),
            );
            let tst_hash = Digest::Sha256.hash(&tst_info);
            let ts_ct = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_CONTENT_TYPE), der_tlv(0x31, &der_tlv(0x06, OID_TST_INFO))].concat(),
            );
            let ts_md = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_MESSAGE_DIGEST), der_tlv(0x31, &der_tlv(0x04, &tst_hash))].concat(),
            );
            let ts_aa_inner = [ts_ct, ts_md].concat();
            let ts_sig = ts_key
                .sign_pkcs1(Some(Digest::Sha256), &Digest::Sha256.hash(&der_tlv(0x31, &ts_aa_inner)))
                .expect("sign rfc3161");
            let ts_ias = der_tlv(0x30, &[mk_dn(ts_issuer_cn), der_tlv(0x02, &[ts_serial])].concat());
            let ts_si = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    ts_ias,
                    sha256_alg.clone(),
                    der_tlv(0xA0, &ts_aa_inner),
                    rsa_alg.clone(),
                    der_tlv(0x04, &ts_sig),
                ]
                .concat(),
            );
            let ts_eci = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_TST_INFO), der_tlv(0xA0, &der_tlv(0x04, &tst_info))].concat(),
            );
            let ts_sd = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[3]),
                    der_tlv(0x31, &sha256_alg),
                    ts_eci,
                    der_tlv(0xA0, ts_cert),
                    der_tlv(0x31, &ts_si),
                ]
                .concat(),
            );
            let ts_ci = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SIGNED_DATA), der_tlv(0xA0, &ts_sd)].concat(),
            );
            der_tlv(
                0xA1,
                &der_tlv(0x30, &[der_tlv(0x06, OID_RFC3161_COUNTER_SIGN), der_tlv(0x31, &ts_ci)].concat()),
            )
        };

        let build_legacy_countersign_unauth = |ts_issuer_cn: &str, ts_serial: u8, ts_key: &RsaKey| -> Vec<u8> {
            let cs_md = der_tlv(
                0x30,
                &[
                    der_tlv(0x06, OID_MESSAGE_DIGEST),
                    der_tlv(0x31, &der_tlv(0x04, &Digest::Sha256.hash(&outer_sig))),
                ]
                .concat(),
            );
            let cs_time = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SIGNING_TIME), der_tlv(0x31, &der_tlv(0x17, b"210601120000Z"))].concat(),
            );
            let cs_aa_inner = [cs_md, cs_time].concat();
            let cs_sig = ts_key
                .sign_pkcs1(Some(Digest::Sha256), &Digest::Sha256.hash(&der_tlv(0x31, &cs_aa_inner)))
                .expect("sign countersign");
            let cs_ias = der_tlv(0x30, &[mk_dn(ts_issuer_cn), der_tlv(0x02, &[ts_serial])].concat());
            let cs_si = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    cs_ias,
                    sha256_alg.clone(),
                    der_tlv(0xA0, &cs_aa_inner),
                    rsa_alg.clone(),
                    der_tlv(0x04, &cs_sig),
                ]
                .concat(),
            );
            der_tlv(
                0xA1,
                &der_tlv(0x30, &[der_tlv(0x06, OID_COUNTER_SIGN), der_tlv(0x31, &cs_si)].concat()),
            )
        };

        let build_signed_pe = |extra_certs: &[&[u8]], unauth: Option<&[u8]>| -> Vec<u8> {
            let ias = der_tlv(0x30, &[mk_dn("TsTestRoot"), der_tlv(0x02, &[2])].concat());
            let mut si_body = [
                der_tlv(0x02, &[1]),
                ias,
                sha256_alg.clone(),
                aa_a0.clone(),
                rsa_alg.clone(),
                der_tlv(0x04, &outer_sig),
            ]
            .concat();
            if let Some(u) = unauth {
                si_body.extend_from_slice(u);
            }
            let si = der_tlv(0x30, &si_body);
            let eci = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SPC_INDIRECT_DATA), der_tlv(0xA0, &spc_seq)].concat(),
            );
            let mut certs_inner = expired_signer.clone();
            for ec in extra_certs {
                certs_inner.extend_from_slice(ec);
            }
            let sd = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    der_tlv(0x31, &sha256_alg),
                    eci,
                    der_tlv(0xA0, &certs_inner),
                    der_tlv(0x31, &si),
                ]
                .concat(),
            );
            let p7 = der_tlv(0x30, &[der_tlv(0x06, OID_SIGNED_DATA), der_tlv(0xA0, &sd)].concat());
            let mut pe = base_pe.clone();
            let sec_off = pe.len() as u32;
            let cert_len = (8 + p7.len() + 7) & !7;
            // DataDirectory[4] (Security) is at optional_header + 112 + 4*8 = 0x80 + 24 + 144 = 0x128
            pe[0x128..0x12C].copy_from_slice(&sec_off.to_le_bytes());
            pe[0x12C..0x130].copy_from_slice(&(cert_len as u32).to_le_bytes());
            pe.extend_from_slice(&(cert_len as u32).to_le_bytes());
            pe.extend_from_slice(&0x0200u16.to_le_bytes()); // wRevision
            pe.extend_from_slice(&WIN_CERT_TYPE_PKCS_SIGNED_DATA.to_le_bytes());
            pe.extend_from_slice(&p7);
            while pe.len() < sec_off as usize + cert_len {
                pe.push(0);
            }
            pe
        };

        unsafe {
            let root_st = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    root_st,
                    X509_ASN_ENCODING,
                    trusted_root.as_ptr(),
                    trusted_root.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertCreateCertificateChainEngine(
                    eng_cfg.as_ptr() as *const c_void,
                    &mut eng,
                ),
                1
            );
            let gc_with_engine = Some(GenericChainPolicy {
                h_chain_engine: eng,
                p_chain_para: std::ptr::null(),
                dw_flags: 0,
                pfn_policy_callback: 0,
                pv_policy_arg: std::ptr::null_mut(),
                wintrust_data: std::ptr::null_mut(),
                action_guid: WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                prov_flags: 0,
                subject_choice: WTD_CHOICE_FILE,
            });

            // 1. Expired PE without timestamp -> CERT_E_EXPIRED (0x800B_0101).
            let pe_no_ts = build_signed_pe(&[], None);
            let v_no_ts = verify_pe_authenticode(&pe_no_ts).expect("pe crypto ok");
            assert_eq!(
                verify_pkcs7_signer_chain(&v_no_ts, &v_no_ts.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                0x800B_0101u32 as i32
            );

            // 2. Expired PE with valid trusted RFC 3161 timestamp -> ERROR_SUCCESS;
            //    with WTD_LIFETIME_SIGNING_FLAG -> CERT_E_EXPIRED.
            let rfc3161_unauth = build_rfc3161_unauth(&trusted_tsa, "TsTestRoot", 3, &tsa_key, &outer_sig);
            let pe_rfc3161 = build_signed_pe(&[], Some(&rfc3161_unauth));
            let v_rfc3161 = verify_pe_authenticode(&pe_rfc3161).expect("pe rfc3161 crypto ok");
            assert!(v_rfc3161.timestamp.is_some());
            assert_eq!(
                verify_pkcs7_signer_chain(&v_rfc3161, &v_rfc3161.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                ERROR_SUCCESS,
                "valid trusted RFC 3161 timestamp must validate expired PE signer at signing time"
            );
            assert_eq!(
                verify_pkcs7_signer_chain(
                    &v_rfc3161,
                    &v_rfc3161.all_certs_der,
                    2,
                    std::ptr::null(),
                    0,
                    WTD_LIFETIME_SIGNING_FLAG,
                    gc_with_engine,
                ),
                0x800B_0101u32 as i32,
                "WTD_LIFETIME_SIGNING_FLAG must reject expired signer even when validly timestamped"
            );

            // 3. Forged/untrusted/mismatched/non-TSA RFC 3161 timestamps must NOT rescue expired signer.
            let rogue_unauth = build_rfc3161_unauth(&rogue_tsa, "RogueTSA", 4, &rogue_tsa_key, &outer_sig);
            let pe_rogue = build_signed_pe(&[], Some(&rogue_unauth));
            let v_rogue = verify_pe_authenticode(&pe_rogue).expect("pe rogue crypto ok");
            assert_eq!(
                verify_pkcs7_signer_chain(&v_rogue, &v_rogue.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                0x800B_0101u32 as i32,
                "untrusted TSA timestamp must not rescue expired signer"
            );

            let wrong_imprint_unauth = build_rfc3161_unauth(&trusted_tsa, "TsTestRoot", 3, &tsa_key, b"other-binary-sig");
            let pe_wrong_imprint = build_signed_pe(&[], Some(&wrong_imprint_unauth));
            let v_wrong_imprint = verify_pe_authenticode(&pe_wrong_imprint).expect("pe crypto ok");
            assert!(v_wrong_imprint.timestamp.is_none());
            assert_eq!(
                verify_pkcs7_signer_chain(&v_wrong_imprint, &v_wrong_imprint.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                0x800B_0101u32 as i32,
                "timestamp for different outer signature must be ignored"
            );

            let non_tsa_unauth = build_rfc3161_unauth(&non_tsa_cert, "TsTestRoot", 5, &tsa_key, &outer_sig);
            let pe_non_tsa = build_signed_pe(&[], Some(&non_tsa_unauth));
            let v_non_tsa = verify_pe_authenticode(&pe_non_tsa).expect("pe crypto ok");
            assert_eq!(
                verify_pkcs7_signer_chain(&v_non_tsa, &v_non_tsa.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                0x800B_0101u32 as i32,
                "timestamp signed by cert without id-kp-timeStamping EKU must not rescue expired signer"
            );

            // 4. Legacy PKCS#9 counterSign timestamp -> ERROR_SUCCESS, and rejected under WTD_LIFETIME_SIGNING_FLAG.
            let legacy_unauth = build_legacy_countersign_unauth("TsTestRoot", 3, &tsa_key);
            let pe_legacy = build_signed_pe(&[trusted_tsa.as_slice()], Some(&legacy_unauth));
            let v_legacy = verify_pe_authenticode(&pe_legacy).expect("pe legacy crypto ok");
            assert!(v_legacy.timestamp.is_some());
            assert_eq!(
                verify_pkcs7_signer_chain(&v_legacy, &v_legacy.all_certs_der, 2, std::ptr::null(), 0, 0, gc_with_engine),
                ERROR_SUCCESS,
                "valid trusted PKCS#9 countersignature must validate expired PE signer at signing time"
            );
            assert_eq!(
                verify_pkcs7_signer_chain(
                    &v_legacy,
                    &v_legacy.all_certs_der,
                    2,
                    std::ptr::null(),
                    0,
                    WTD_LIFETIME_SIGNING_FLAG,
                    gc_with_engine,
                ),
                0x800B_0101u32 as i32,
                "WTD_LIFETIME_SIGNING_FLAG must reject expired signer under PKCS#9 countersignature too"
            );

            crate::misc::crypt32::CertFreeCertificateChainEngine(eng);
            crate::misc::crypt32::CertCloseStore(root_st, 0);
        }
    }

    #[test]
    fn wtd_choice_cert_preserves_store_eku_restrictions() {
        fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if val.len() < 0x80 {
                out.push(val.len() as u8);
            } else if val.len() <= 0xFF {
                out.push(0x81);
                out.push(val.len() as u8);
            } else {
                out.push(0x82);
                out.push((val.len() >> 8) as u8);
                out.push((val.len() & 0xFF) as u8);
            }
            out.extend_from_slice(val);
            out
        }

        let pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(
                crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
            ),
        );
        let signing_key = crate::net_tls::crypto_provider()
            .key_provider
            .load_private_key(pk_der)
            .expect("load Ed25519 key");
        let spki = signing_key.public_key().expect("spki").as_ref().to_vec();
        let alg = der_tlv(0x30, &der_tlv(0x06, &[0x2B, 0x65, 0x70]));
        let mk_dn = |cn: &str| {
            let mut atv = der_tlv(0x06, &[0x55, 0x04, 0x03]);
            atv.extend_from_slice(&der_tlv(0x0C, cn.as_bytes()));
            der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
        };
        let sign_cert = |serial: u8, subj: &str, iss: &str, is_ca: bool| -> Vec<u8> {
            let mut val = der_tlv(0x17, b"240101000000Z");
            val.extend_from_slice(&der_tlv(0x17, b"350101000000Z"));
            let mut exts = Vec::new();
            let mut bc_val = Vec::new();
            if is_ca {
                bc_val.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            }
            let mut bc = der_tlv(0x06, &[0x55, 0x1D, 0x13]);
            bc.extend_from_slice(&der_tlv(0x01, &[0xFF]));
            bc.extend_from_slice(&der_tlv(0x04, &der_tlv(0x30, &bc_val)));
            exts.extend_from_slice(&der_tlv(0x30, &bc));
            if is_ca {
                let mut ku = der_tlv(0x06, &[0x55, 0x1D, 0x0F]);
                ku.extend_from_slice(&der_tlv(0x01, &[0xFF]));
                ku.extend_from_slice(&der_tlv(0x04, &der_tlv(0x03, &[0x02, 0x04])));
                exts.extend_from_slice(&der_tlv(0x30, &ku));
            } else {
                let mut san = der_tlv(0x06, &[0x55, 0x1D, 0x11]);
                san.extend_from_slice(&der_tlv(0x04, &der_tlv(0x30, &der_tlv(0x82, b"wtd-eku.test"))));
                exts.extend_from_slice(&der_tlv(0x30, &san));
            }
            let mut tbs_body = der_tlv(0xA0, &der_tlv(0x02, &[0x02]));
            tbs_body.extend_from_slice(&der_tlv(0x02, &[serial]));
            tbs_body.extend_from_slice(&alg);
            tbs_body.extend_from_slice(&mk_dn(iss));
            tbs_body.extend_from_slice(&der_tlv(0x30, &val));
            tbs_body.extend_from_slice(&mk_dn(subj));
            tbs_body.extend_from_slice(&spki);
            tbs_body.extend_from_slice(&der_tlv(0xA3, &der_tlv(0x30, &exts)));
            let tbs = der_tlv(0x30, &tbs_body);
            let sig = signing_key
                .choose_scheme(&[rustls::SignatureScheme::ED25519])
                .unwrap()
                .sign(&tbs)
                .unwrap();
            let mut sb = vec![0u8];
            sb.extend_from_slice(&sig);
            let mut body = tbs;
            body.extend_from_slice(&alg);
            body.extend_from_slice(&der_tlv(0x03, &sb));
            der_tlv(0x30, &body)
        };

        let root_der = sign_cert(1, "WtdEkuRoot", "WtdEkuRoot", true);
        let inter_der = sign_cert(2, "WtdEkuInter", "WtdEkuRoot", true);
        let leaf_der = sign_cert(3, "wtd-eku.test", "WtdEkuInter", false);
        let oid_code_signing: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];

        unsafe {
            let leaf_ctx = crate::misc::crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                leaf_der.as_ptr(),
                leaf_der.len() as u32,
            );
            assert!(!leaf_ctx.is_null());

            let inter_store = crate::misc::crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            let mut inter_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    inter_store,
                    X509_ASN_ENCODING,
                    inter_der.as_ptr(),
                    inter_der.len() as u32,
                    4,
                    &mut inter_ctx,
                ),
                1
            );
            assert_eq!(
                crate::misc::crypt32::CertAddEncodedCertificateToStore(
                    inter_store,
                    X509_ASN_ENCODING,
                    root_der.as_ptr(),
                    root_der.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );

            let server_w: Vec<u16> = "wtd-eku.test\0".encode_utf16().collect();
            let mut ssl_extra = [0u8; 0x18];
            std::ptr::write_unaligned(ssl_extra.as_mut_ptr() as *mut u32, 0x18u32);
            std::ptr::write_unaligned(ssl_extra.as_mut_ptr().add(0x04) as *mut u32, 2u32); // AUTHTYPE_SERVER
            std::ptr::write_unaligned(ssl_extra.as_mut_ptr().add(0x08) as *mut u32, 0x0000_0100u32); // SECURITY_FLAG_IGNORE_UNKNOWN_CA
            std::ptr::write_unaligned(
                ssl_extra.as_mut_ptr().add(0x10) as *mut *const u16,
                server_w.as_ptr(),
            );

            let stores = [inter_store];
            let mut cert_info = [0u8; 0x38];
            std::ptr::write_unaligned(cert_info.as_mut_ptr() as *mut u32, 0x38u32);
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(0x10) as *mut *mut c_void, leaf_ctx);
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(0x18) as *mut u32, 1u32); // chStores
            std::ptr::write_unaligned(
                cert_info.as_mut_ptr().add(0x20) as *mut *const *mut c_void,
                stores.as_ptr(),
            );

            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, 0x58u32);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x08) as *mut *const c_void,
                ssl_extra.as_ptr() as *const c_void,
            );
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_CERT);
            std::ptr::write_unaligned(
                wtd.as_mut_ptr().add(0x28) as *mut *const u8,
                cert_info.as_ptr(),
            );

            // 1. Before restricting the intermediate's CERT_ENHKEY_USAGE_PROP_ID, HTTPS verification passes.
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );

            // 2. Restrict the intermediate in `pahStores` to codeSigning via CERT_ENHKEY_USAGE_PROP_ID (9).
            let cs_eku_der = der_tlv(0x30, &der_tlv(0x06, oid_code_signing));
            let cs_blob = CryptDataBlob {
                cb_data: cs_eku_der.len() as u32,
                pb_data: cs_eku_der.as_ptr(),
            };
            assert_eq!(
                crate::misc::crypt32::CertSetCertificateContextProperty(
                    inter_ctx,
                    9, // CERT_ENHKEY_USAGE_PROP_ID
                    0,
                    &cs_blob as *const CryptDataBlob as *const c_void,
                ),
                1
            );

            // HTTPS verification MUST preserve the intermediate's EKU property and reject with CERT_E_WRONG_USAGE!
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    HTTPSPROV_ACTION.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                0x800B_0110u32 as i32,
                "WinVerifyTrust(WTD_CHOICE_CERT, HTTPSPROV_ACTION) must preserve CERT_ENHKEY_USAGE_PROP_ID from pahStores"
            );

            crate::misc::crypt32::CertFreeCertificateContext(inter_ctx);
            crate::misc::crypt32::CertCloseStore(inter_store, 0);
            crate::misc::crypt32::CertFreeCertificateContext(leaf_ctx);
        }
    }

    #[test]
    fn wintrust_nested_signature_settings_and_streamline_pkcs7_flow() {
        use crate::misc::bcrypt::{Digest, RsaKey};
        use crate::misc::crypt32;

        fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if val.len() < 0x80 {
                out.push(val.len() as u8);
            } else if val.len() <= 0xFF {
                out.push(0x81);
                out.push(val.len() as u8);
            } else {
                out.push(0x82);
                out.push((val.len() >> 8) as u8);
                out.push((val.len() & 0xFF) as u8);
            }
            out.extend_from_slice(val);
            out
        }
        fn der_uint(bytes: &[u8]) -> Vec<u8> {
            let trimmed = match bytes.iter().position(|&b| b != 0) {
                Some(i) => &bytes[i..],
                None => &[0],
            };
            let mut v = Vec::with_capacity(trimmed.len() + 1);
            if (trimmed[0] & 0x80) != 0 {
                v.push(0);
            }
            v.extend_from_slice(trimmed);
            der_tlv(0x02, &v)
        }
        fn mk_spki(k: &RsaKey) -> Vec<u8> {
            let mut rsa_pub_body = der_uint(&k.pub_key.n);
            rsa_pub_body.extend_from_slice(&der_uint(&k.pub_key.e));
            let rsa_pub_seq = der_tlv(0x30, &rsa_pub_body);
            let mut bs = vec![0u8];
            bs.extend_from_slice(&rsa_pub_seq);
            let alg_body = [der_tlv(0x06, OID_RSA_ENCRYPTION), der_tlv(0x05, &[])].concat();
            der_tlv(0x30, &[der_tlv(0x30, &alg_body), der_tlv(0x03, &bs)].concat())
        }
        fn mk_dn(cn: &str) -> Vec<u8> {
            let atv = [der_tlv(0x06, &[0x55, 0x04, 0x03]), der_tlv(0x0C, cn.as_bytes())].concat();
            der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
        }
        fn mk_cert(
            serial: u8,
            issuer_cn: &str,
            subject_cn: &str,
            subj_key: &RsaKey,
            sign_key: &RsaKey,
            is_ca: bool,
        ) -> Vec<u8> {
            let sig_alg = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SHA256_WITH_RSA), der_tlv(0x05, &[])].concat(),
            );
            let validity = der_tlv(
                0x30,
                &[der_tlv(0x17, b"200101000000Z"), der_tlv(0x17, b"351231235959Z")].concat(),
            );
            let mut exts = Vec::new();
            if is_ca {
                // basicConstraints CA=TRUE
                let bc_val = der_tlv(0x30, &der_tlv(0x01, &[0xFF]));
                let ext = der_tlv(
                    0x30,
                    &[der_tlv(0x06, &[0x55, 0x1D, 0x13]), der_tlv(0x01, &[0xFF]), der_tlv(0x04, &bc_val)].concat(),
                );
                exts.extend_from_slice(&ext);
            } else {
                // EKU: codeSigning (1.3.6.1.5.5.7.3.3)
                let eku_val = der_tlv(0x30, &der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]));
                let ext = der_tlv(
                    0x30,
                    &[der_tlv(0x06, &[0x55, 0x1D, 0x25]), der_tlv(0x04, &eku_val)].concat(),
                );
                exts.extend_from_slice(&ext);
            }
            let tbs = der_tlv(
                0x30,
                &[
                    der_tlv(0xA0, &der_tlv(0x02, &[2])), // v3
                    der_tlv(0x02, &[serial]),
                    sig_alg.clone(),
                    mk_dn(issuer_cn),
                    validity,
                    mk_dn(subject_cn),
                    mk_spki(subj_key),
                    der_tlv(0xA3, &der_tlv(0x30, &exts)),
                ]
                .concat(),
            );
            let sig = sign_key.sign_pkcs1(Some(Digest::Sha256), &Digest::Sha256.hash(&tbs)).unwrap();
            let mut sig_bs = vec![0u8];
            sig_bs.extend_from_slice(&sig);
            der_tlv(0x30, &[tbs, sig_alg, der_tlv(0x03, &sig_bs)].concat())
        }

        let root_key = RsaKey::generate(2048).expect("gen root");
        let primary_key = RsaKey::generate(2048).expect("gen primary");
        let secondary_key = RsaKey::generate(2048).expect("gen secondary");

        let root_cert = mk_cert(1, "NestedRootCA", "NestedRootCA", &root_key, &root_key, true);
        let primary_cert = mk_cert(2, "NestedRootCA", "PrimarySigner", &primary_key, &root_key, false);
        let secondary_cert = mk_cert(3, "NestedRootCA", "SecondarySigner", &secondary_key, &root_key, false);

        // Minimal PE32+ image (0x200 bytes) + Authenticode SHA-256 hash.
        let mut base_pe = vec![0u8; 0x200];
        base_pe[0..2].copy_from_slice(b"MZ");
        base_pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        base_pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        base_pe[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
        let pe_hash = Digest::Sha256.hash_slices(&[
            &base_pe[..0xD8],       // before CheckSum (+0x80 + 24 + 64 = 0xD8)
            &base_pe[0xDC..0x128],  // CheckSum+4 .. SecurityDir (+0x80 + 24 + 112 + 32 = 0x128)
            &base_pe[0x130..0x200], // SecurityDir+8 .. end of image
        ]);

        let sha256_alg = der_tlv(0x30, &[der_tlv(0x06, OID_SHA256), der_tlv(0x05, &[])].concat());
        let rsa_alg = der_tlv(0x30, &[der_tlv(0x06, OID_RSA_ENCRYPTION), der_tlv(0x05, &[])].concat());
        let spc_inner = [
            der_tlv(0x30, &[der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x0F])].concat()),
            der_tlv(0x30, &[sha256_alg.clone(), der_tlv(0x04, &pe_hash)].concat()),
        ]
        .concat();
        let spc_seq = der_tlv(0x30, &spc_inner);
        let spc_md = Digest::Sha256.hash(&spc_inner);
        let aa_inner = [
            der_tlv(0x30, &[der_tlv(0x06, OID_CONTENT_TYPE), der_tlv(0x31, &der_tlv(0x06, OID_SPC_INDIRECT_DATA))].concat()),
            der_tlv(0x30, &[der_tlv(0x06, OID_MESSAGE_DIGEST), der_tlv(0x31, &der_tlv(0x04, &spc_md))].concat()),
        ]
        .concat();
        let aa_a0 = der_tlv(0xA0, &aa_inner);
        let aa_set = der_tlv(0x31, &aa_inner);
        let aa_hash = Digest::Sha256.hash(&aa_set);

        let build_p7 = |serial: u8, cert: &[u8], key: &RsaKey, unauth: Option<&[u8]>| -> Vec<u8> {
            let sig = key.sign_pkcs1(Some(Digest::Sha256), &aa_hash).unwrap();
            let ias = der_tlv(0x30, &[mk_dn("NestedRootCA"), der_tlv(0x02, &[serial])].concat());
            let mut si_body = [
                der_tlv(0x02, &[1]),
                ias,
                sha256_alg.clone(),
                aa_a0.clone(),
                rsa_alg.clone(),
                der_tlv(0x04, &sig),
            ]
            .concat();
            if let Some(u) = unauth {
                si_body.extend_from_slice(u);
            }
            let si = der_tlv(0x30, &si_body);
            let eci = der_tlv(
                0x30,
                &[der_tlv(0x06, OID_SPC_INDIRECT_DATA), der_tlv(0xA0, &spc_seq)].concat(),
            );
            let sd = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    der_tlv(0x31, &sha256_alg),
                    eci,
                    der_tlv(0xA0, cert),
                    der_tlv(0x31, &si),
                ]
                .concat(),
            );
            der_tlv(0x30, &[der_tlv(0x06, OID_SIGNED_DATA), der_tlv(0xA0, &sd)].concat())
        };

        let nested_p7 = build_p7(3, &secondary_cert, &secondary_key, None);
        let nested_unauth = der_tlv(
            0xA1,
            &der_tlv(
                0x30,
                &[der_tlv(0x06, OID_NESTED_SIGNATURE), der_tlv(0x31, &nested_p7)].concat(),
            ),
        );
        let primary_p7 = build_p7(2, &primary_cert, &primary_key, Some(&nested_unauth));

        let embed_p7 = |p7: &[u8]| -> Vec<u8> {
            let mut pe = base_pe.clone();
            let sec_off = pe.len() as u32;
            let cert_len = (8 + p7.len() + 7) & !7;
            pe[0x128..0x12C].copy_from_slice(&sec_off.to_le_bytes());
            pe[0x12C..0x130].copy_from_slice(&(cert_len as u32).to_le_bytes());
            pe.extend_from_slice(&(cert_len as u32).to_le_bytes());
            pe.extend_from_slice(&0x0200u16.to_le_bytes());
            pe.extend_from_slice(&WIN_CERT_TYPE_PKCS_SIGNED_DATA.to_le_bytes());
            pe.extend_from_slice(p7);
            while pe.len() < sec_off as usize + cert_len {
                pe.push(0);
            }
            pe
        };

        let dual_pe = embed_p7(&primary_p7);
        let temp_dir = std::env::temp_dir().join(format!("port_wintrust_nested_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        crate::path::add_mount("W:", &temp_dir);
        let host_path = temp_dir.join("dual_signed.dll");
        let win_path = r"W:\dual_signed.dll".to_string();
        std::fs::write(&host_path, &dual_pe).expect("write dual-signed PE");
        let win_path_w = crate::strings::to_wide_z(&win_path);

        unsafe {
            // Custom chain engine trusting NestedRootCA.
            let root_st = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
            assert_eq!(
                crypt32::CertAddEncodedCertificateToStore(
                    root_st,
                    X509_ASN_ENCODING,
                    root_cert.as_ptr(),
                    root_cert.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                1
            );
            let mut eng_cfg = [0u8; 0x58];
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
            std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(crypt32::CertCreateCertificateChainEngine(eng_cfg.as_ptr() as *const c_void, &mut eng), 1);

            let mut signer_chain_info = [0u8; 0x28];
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(signer_chain_info.as_mut_ptr().add(0x08) as *mut *mut c_void, eng);
            let mut gc_para = [0u8; 0x28];
            std::ptr::write_unaligned(gc_para.as_mut_ptr() as *mut u32, 0x28u32);
            std::ptr::write_unaligned(gc_para.as_mut_ptr().add(0x08) as *mut *const u8, signer_chain_info.as_ptr());

            let mut file_info = [0u8; 0x20];
            std::ptr::write_unaligned(file_info.as_mut_ptr() as *mut u32, 0x20u32);
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, win_path_w.as_ptr());

            let strong_oid = b"1.3.6.1.4.1.311.72.1.2\0";
            let mut strong_para = [0u8; 0x10];
            std::ptr::write_unaligned(strong_para.as_mut_ptr() as *mut u32, 0x10u32);
            std::ptr::write_unaligned(strong_para.as_mut_ptr().add(0x04) as *mut u32, CERT_STRONG_SIGN_OID_INFO_CHOICE);
            std::ptr::write_unaligned(strong_para.as_mut_ptr().add(0x08) as *mut *const u8, strong_oid.as_ptr());

            let mut sig_settings = [0u8; 0x20];
            std::ptr::write_unaligned(sig_settings.as_mut_ptr() as *mut u32, 0x20u32); // cbStruct
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 0u32); // dwIndex = 0
            std::ptr::write_unaligned(
                sig_settings.as_mut_ptr().add(0x08) as *mut u32,
                WSS_GET_SECONDARY_SIG_COUNT | WSS_VERIFY_SPECIFIC,
            );
            std::ptr::write_unaligned(
                sig_settings.as_mut_ptr().add(0x18) as *mut *const u8,
                strong_para.as_ptr(),
            );

            let mut wtd = [0u8; 0x58];
            std::ptr::write_unaligned(wtd.as_mut_ptr() as *mut u32, 0x58u32);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x08) as *mut *const c_void, gc_para.as_ptr() as *const c_void);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x20) as *mut u32, WTD_CHOICE_FILE);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x28) as *mut *const u8, file_info.as_ptr());
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_VERIFY);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x50) as *mut *mut u8, sig_settings.as_mut_ptr());

            // 1. Primary signature verifies & reports cSecondarySigs == 1, dwVerifiedSigIndex == 0.
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(std::ptr::read_unaligned(sig_settings.as_ptr().add(0x0C) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(sig_settings.as_ptr().add(0x10) as *const u32), 0);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_CLOSE);
            assert_eq!(WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(), wtd.as_mut_ptr() as *mut c_void), ERROR_SUCCESS);

            // 2. Secondary signature (dwIndex = 1) verifies cryptographically & reports dwVerifiedSigIndex == 1.
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 1u32);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_VERIFY);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(std::ptr::read_unaligned(sig_settings.as_ptr().add(0x10) as *const u32), 1);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, WTD_STATEACTION_CLOSE);
            assert_eq!(WinVerifyTrust(std::ptr::null_mut(), WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(), wtd.as_mut_ptr() as *mut c_void), ERROR_SUCCESS);

            // 3. Out-of-range secondary index (dwIndex = 2) fails with TRUST_E_NOSIGNATURE.
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 2u32);
            std::ptr::write_unaligned(wtd.as_mut_ptr().add(0x30) as *mut u32, 0u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_NOSIGNATURE
            );

            // 3b. Tampered secondary signature fails with TRUST_E_BAD_DIGEST when requested specifically.
            let mut bad_nested = nested_p7.clone();
            let last = bad_nested.len() - 1;
            bad_nested[last] ^= 0x01;
            let bad_unauth = der_tlv(
                0xA1,
                &der_tlv(
                    0x30,
                    &[der_tlv(0x06, OID_NESTED_SIGNATURE), der_tlv(0x31, &bad_nested)].concat(),
                ),
            );
            let bad_primary = build_p7(2, &primary_cert, &primary_key, Some(&bad_unauth));
            let bad_pe = embed_p7(&bad_primary);
            let bad_host = temp_dir.join("bad_nested.dll");
            std::fs::write(&bad_host, &bad_pe).expect("write bad nested PE");
            let bad_win_w = crate::strings::to_wide_z(r"W:\bad_nested.dll");
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, bad_win_w.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 1u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_BAD_DIGEST
            );
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, win_path_w.as_ptr());

            // 3c. Full pCryptoPolicy enforcement on primary & nested chains: a SHA-256 signature
            //     made with a weak 1024-bit RSA key must PASS without pCryptoPolicy and FAIL with
            //     TRUST_E_CERT_SIGNATURE when pCryptoPolicy specifies szOID_CERT_STRONG_SIGN_OS_*.
            const TRUST_E_CERT_SIGNATURE: i32 = 0x8009_6004u32 as i32;
            let weak_1024_key = RsaKey::generate(1024).expect("generate 1024-bit RSA key");
            let weak_1024_cert = mk_cert(4, "NestedRootCA", "Weak1024Signer", &weak_1024_key, &root_key, false);
            let weak_nested_p7 = build_p7(4, &weak_1024_cert, &weak_1024_key, None);
            let weak_nested_unauth = der_tlv(
                0xA1,
                &der_tlv(
                    0x30,
                    &[der_tlv(0x06, OID_NESTED_SIGNATURE), der_tlv(0x31, &weak_nested_p7)].concat(),
                ),
            );
            let weak_sec_pe = embed_p7(&build_p7(2, &primary_cert, &primary_key, Some(&weak_nested_unauth)));
            let weak_sec_host = temp_dir.join("weak_nested_1024.dll");
            std::fs::write(&weak_sec_host, &weak_sec_pe).expect("write weak nested PE");
            let weak_sec_w = crate::strings::to_wide_z(r"W:\weak_nested_1024.dll");
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, weak_sec_w.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 1u32);
            // With pCryptoPolicy = NULL, 1024-bit RSA + SHA-256 verifies cleanly.
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, std::ptr::null());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            // With pCryptoPolicy = strong-sign OID, 1024-bit RSA secondary signature MUST be rejected.
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, strong_para.as_ptr());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_CERT_SIGNATURE
            );

            // 3d. Primary 1024-bit RSA + SHA-256 signature is also rejected under pCryptoPolicy.
            let weak_pri_pe = embed_p7(&weak_nested_p7);
            let weak_pri_host = temp_dir.join("weak_primary_1024.dll");
            std::fs::write(&weak_pri_host, &weak_pri_pe).expect("write weak primary PE");
            let weak_pri_w = crate::strings::to_wide_z(r"W:\weak_primary_1024.dll");
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, weak_pri_w.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 0u32);
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_CERT_SIGNATURE
            );

            // 3e. Unsupported pCryptoPolicy (serialized info or unknown OID) fails closed even on a valid 2048-bit PE.
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, win_path_w.as_ptr());
            let unknown_oid = b"1.2.3.4.5\0";
            let mut bad_cp = [0u8; 0x10];
            std::ptr::write_unaligned(bad_cp.as_mut_ptr() as *mut u32, 0x10u32);
            std::ptr::write_unaligned(bad_cp.as_mut_ptr().add(0x04) as *mut u32, CERT_STRONG_SIGN_OID_INFO_CHOICE);
            std::ptr::write_unaligned(bad_cp.as_mut_ptr().add(0x08) as *mut *const u8, unknown_oid.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, bad_cp.as_ptr());
            assert_ne!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );
            std::ptr::write_unaligned(bad_cp.as_mut_ptr().add(0x04) as *mut u32, 1u32); // CERT_STRONG_SIGN_SERIALIZED_INFO_CHOICE
            assert_ne!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS
            );

            // 3f. Weak SpcIndirectData PE digest (SHA-1) wrapped inside a strong SHA-256 SignerInfo
            //     with a 2048-bit RSA key must PASS without pCryptoPolicy and FAIL with
            //     TRUST_E_BAD_DIGEST when pCryptoPolicy is set.
            let pe_hash_sha1 = Digest::Sha1.hash_slices(&[
                &base_pe[..0xD8],
                &base_pe[0xDC..0x128],
                &base_pe[0x130..0x200],
            ]);
            let sha1_alg = der_tlv(0x30, &[der_tlv(0x06, OID_SHA1), der_tlv(0x05, &[])].concat());
            let spc_sha1_inner = [
                der_tlv(0x30, &[der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x0F])].concat()),
                der_tlv(0x30, &[sha1_alg, der_tlv(0x04, &pe_hash_sha1)].concat()),
            ]
            .concat();
            let spc_sha1_seq = der_tlv(0x30, &spc_sha1_inner);
            let spc_sha1_md = Digest::Sha256.hash(&spc_sha1_inner);
            let aa_sha1_inner = [
                der_tlv(0x30, &[der_tlv(0x06, OID_CONTENT_TYPE), der_tlv(0x31, &der_tlv(0x06, OID_SPC_INDIRECT_DATA))].concat()),
                der_tlv(0x30, &[der_tlv(0x06, OID_MESSAGE_DIGEST), der_tlv(0x31, &der_tlv(0x04, &spc_sha1_md))].concat()),
            ]
            .concat();
            let aa_sha1_hash = Digest::Sha256.hash(&der_tlv(0x31, &aa_sha1_inner));
            let sig_sha1_obj = secondary_key.sign_pkcs1(Some(Digest::Sha256), &aa_sha1_hash).unwrap();
            let si_sha1_obj = der_tlv(
                0x30,
                &[
                    der_tlv(0x02, &[1]),
                    der_tlv(0x30, &[mk_dn("NestedRootCA"), der_tlv(0x02, &[3])].concat()),
                    sha256_alg.clone(),
                    der_tlv(0xA0, &aa_sha1_inner),
                    rsa_alg.clone(),
                    der_tlv(0x04, &sig_sha1_obj),
                ]
                .concat(),
            );
            let nested_sha1_obj_p7 = der_tlv(
                0x30,
                &[
                    der_tlv(0x06, OID_SIGNED_DATA),
                    der_tlv(
                        0xA0,
                        &der_tlv(
                            0x30,
                            &[
                                der_tlv(0x02, &[1]),
                                der_tlv(0x31, &sha256_alg),
                                der_tlv(0x30, &[der_tlv(0x06, OID_SPC_INDIRECT_DATA), der_tlv(0xA0, &spc_sha1_seq)].concat()),
                                der_tlv(0xA0, &secondary_cert),
                                der_tlv(0x31, &si_sha1_obj),
                            ]
                            .concat(),
                        ),
                    ),
                ]
                .concat(),
            );
            let sha1_obj_unauth = der_tlv(
                0xA1,
                &der_tlv(
                    0x30,
                    &[der_tlv(0x06, OID_NESTED_SIGNATURE), der_tlv(0x31, &nested_sha1_obj_p7)].concat(),
                ),
            );
            let weak_obj_pe = embed_p7(&build_p7(2, &primary_cert, &primary_key, Some(&sha1_obj_unauth)));
            let weak_obj_host = temp_dir.join("weak_spc_sha1.dll");
            std::fs::write(&weak_obj_host, &weak_obj_pe).expect("write weak SpcIndirectData PE");
            let weak_obj_w = crate::strings::to_wide_z(r"W:\weak_spc_sha1.dll");
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, weak_obj_w.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x04) as *mut u32, 1u32);
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, std::ptr::null());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                ERROR_SUCCESS,
                "SHA-1 PE digest with SHA-256 SignerInfo should pass when pCryptoPolicy is NULL"
            );
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, strong_para.as_ptr());
            assert_eq!(
                WinVerifyTrust(
                    std::ptr::null_mut(),
                    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                TRUST_E_BAD_DIGEST,
                "SHA-1 SpcIndirectData PE digest must be rejected under strong-sign pCryptoPolicy even when SignerInfo uses SHA-256"
            );
            std::ptr::write_unaligned(file_info.as_mut_ptr().add(0x08) as *mut *const u16, win_path_w.as_ptr());
            std::ptr::write_unaligned(sig_settings.as_mut_ptr().add(0x18) as *mut *const u8, strong_para.as_ptr());

            // 4. Streamline `isSignedByNVIDIA` CryptoAPI pipeline:
            //    CryptQueryObject -> CryptMsgGetParam(CMSG_SIGNER_INFO_PARAM) -> UnauthAttrs 1.3.6.1.4.1.311.2.4.1
            //    -> CryptMsgOpenToDecode/Update/GetParam -> CertOpenStore(CERT_STORE_PROV_PKCS7)
            //    -> CertFindCertificateInStore(CERT_FIND_SUBJECT_CERT)
            //    -> CryptDecodeObjectEx(CNG_RSA_PUBLIC_KEY_BLOB, CRYPT_DECODE_ALLOC_FLAG)
            let mut h_store: *mut c_void = std::ptr::null_mut();
            let mut h_msg: *mut c_void = std::ptr::null_mut();
            let mut enc = 0u32;
            let mut ctype = 0u32;
            let mut ftype = 0u32;
            assert_eq!(
                crypt32::CryptQueryObject(
                    1,      // CERT_QUERY_OBJECT_FILE
                    win_path_w.as_ptr() as *const c_void,
                    1 << 10, // CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED
                    1 << 1,  // CERT_QUERY_FORMAT_FLAG_BINARY
                    0,
                    &mut enc,
                    &mut ctype,
                    &mut ftype,
                    &mut h_store,
                    &mut h_msg,
                    std::ptr::null_mut(),
                ),
                1
            );
            assert!(!h_store.is_null() && !h_msg.is_null());

            let mut cb_si = 0u32;
            assert_eq!(crypt32::CryptMsgGetParam(h_msg, 6, 0, std::ptr::null_mut(), &mut cb_si), 1);
            assert!(cb_si > 0);
            let mut si_buf = vec![0u8; cb_si as usize];
            assert_eq!(crypt32::CryptMsgGetParam(h_msg, 6, 0, si_buf.as_mut_ptr() as *mut c_void, &mut cb_si), 1);

            // CMSG_SIGNER_INFO.UnauthAttrs: cAttr @ +0x78, rgAttr @ +0x80.
            let unauth_count = std::ptr::read_unaligned(si_buf.as_ptr().add(0x78) as *const u32);
            let unauth_ptr = std::ptr::read_unaligned(si_buf.as_ptr().add(0x80) as *const *const u8);
            assert_eq!(unauth_count, 1);
            assert!(!unauth_ptr.is_null());
            let attr_oid_ptr = std::ptr::read_unaligned(unauth_ptr as *const *const u8);
            assert_eq!(crate::strings::from_ansi(attr_oid_ptr), "1.3.6.1.4.1.311.2.4.1");
            let attr_val_ptr = std::ptr::read_unaligned(unauth_ptr.add(0x10) as *const *const CryptDataBlob);
            let nested_blob = std::ptr::read_unaligned(attr_val_ptr);
            assert_eq!(nested_blob.cb_data as usize, nested_p7.len());

            // Decode nested PKCS#7 message & open CERT_STORE_PROV_PKCS7 (5) store.
            let h_msg2 = crypt32::CryptMsgOpenToDecode(0x0001_0001, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(!h_msg2.is_null());
            assert_eq!(crypt32::CryptMsgUpdate(h_msg2, nested_blob.pb_data, nested_blob.cb_data, 1), 1);
            let mut cb_si2 = 0u32;
            assert_eq!(crypt32::CryptMsgGetParam(h_msg2, 6, 0, std::ptr::null_mut(), &mut cb_si2), 1);
            let mut si2_buf = vec![0u8; cb_si2 as usize];
            assert_eq!(crypt32::CryptMsgGetParam(h_msg2, 6, 0, si2_buf.as_mut_ptr() as *mut c_void, &mut cb_si2), 1);

            let h_store2 = crypt32::CertOpenStore(
                5 as *const u8, // CERT_STORE_PROV_PKCS7
                0x0001_0001,
                0,
                0,
                &nested_blob as *const CryptDataBlob as *const c_void,
            );
            assert!(!h_store2.is_null(), "CERT_STORE_PROV_PKCS7 must open store from nested PKCS#7 blob");

            // Build CERT_INFO with Issuer (+0x30) + SerialNumber (+0x08) from CMSG_SIGNER_INFO2 (+0x08, +0x18).
            let mut cert_info = [0u8; std::mem::size_of::<CertInfo>()];
            let issuer2 = std::ptr::read_unaligned(si2_buf.as_ptr().add(0x08) as *const CryptDataBlob);
            let serial2 = std::ptr::read_unaligned(si2_buf.as_ptr().add(0x18) as *const CryptDataBlob);
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(std::mem::offset_of!(CertInfo, issuer)) as *mut CryptDataBlob, issuer2);
            std::ptr::write_unaligned(cert_info.as_mut_ptr().add(std::mem::offset_of!(CertInfo, serial_number)) as *mut CryptDataBlob, serial2);

            let cert_ctx = crypt32::CertFindCertificateInStore(
                h_store2,
                0x0001_0001,
                0,
                0x000B_0000, // CERT_FIND_SUBJECT_CERT
                cert_info.as_ptr() as *const c_void,
                std::ptr::null_mut(),
            );
            assert!(!cert_ctx.is_null(), "CertFindCertificateInStore must find nested signer cert");
            let p_cert_info = (*(cert_ctx as *const CertContext)).p_cert_info;
            let spki_pk = &(*p_cert_info).subject_public_key_info.public_key;

            // Decode CNG_RSA_PUBLIC_KEY_BLOB (72) with CRYPT_DECODE_ALLOC_FLAG (0x8000).
            let mut decoded_ptr: *mut u8 = std::ptr::null_mut();
            let mut decoded_len = 0u32;
            assert_eq!(
                crypt32::CryptDecodeObjectEx(
                    0x0001_0001,
                    72 as *const u8,
                    spki_pk.pb_data,
                    spki_pk.cb_data,
                    0x8000, // CRYPT_DECODE_ALLOC_FLAG
                    std::ptr::null(),
                    &mut decoded_ptr as *mut *mut u8 as *mut c_void,
                    &mut decoded_len,
                ),
                1
            );
            assert!(!decoded_ptr.is_null());
            let decoded = std::slice::from_raw_parts(decoded_ptr, decoded_len as usize);
            assert_eq!(&decoded[0..4], b"RSA1");
            assert_eq!(u32::from_le_bytes(decoded[4..8].try_into().unwrap()), 2048);
            let cb_exp = u32::from_le_bytes(decoded[8..12].try_into().unwrap()) as usize;
            let cb_mod = u32::from_le_bytes(decoded[12..16].try_into().unwrap()) as usize;
            assert_eq!(&decoded[24 + cb_exp..24 + cb_exp + cb_mod], secondary_key.pub_key.n.as_slice());

            crate::kernel32::memory::LocalFree(decoded_ptr as *mut c_void);
            crypt32::CertFreeCertificateContext(cert_ctx);
            crypt32::CertCloseStore(h_store2, 0);
            crypt32::CryptMsgClose(h_msg2);
            crypt32::CryptMsgClose(h_msg);
            crypt32::CertCloseStore(h_store, 0);
            crypt32::CertFreeCertificateChainEngine(eng);
            crypt32::CertCloseStore(root_st, 0);
        }
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}

