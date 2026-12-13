//! Certificate identity helpers. Authority key ID handling and declarations
//! based on Wine 12.0-rc2 dlls/wintrust/wintrust_main.c and include/wincrypt.h.
//! Copyright 2001 Rein Klazes and 2007 Juan Lang. LGPL-2.1-or-later.

use super::super::{der_children_bounded, parse_der_elem};
use super::*;

mod lookup;
pub use lookup::WTHelperCertFindIssuerCertificate;

const MAX_NAME: usize = 64 * 1024;

unsafe fn blob(record: Guest, offset: usize) -> Result<Vec<u8>> {
    record
        .pointer(offset + 8)?
        .bytes(record.u32(offset)? as usize, MAX_NAME)
}

fn sequence(value: &[u8]) -> Result<&[u8]> {
    let (sequence, tail) = parse_der_elem(value).ok_or(INVALID)?;
    if sequence.tag != 0x30 || !tail.is_empty() {
        return Err(INVALID);
    }
    Ok(sequence.val)
}

// CERT_INFO alone does not contain the certificate signature. This is a
// self-issuer metadata test, never a substitute for signature verification.
unsafe fn self_issuer(info: Guest) -> Result<bool> {
    let issuer = blob(info, offset_of!(CertInfo, issuer))?;
    if issuer.is_empty() || issuer != blob(info, offset_of!(CertInfo, subject))? {
        return Ok(false);
    }
    sequence(&issuer)?;
    let count = info.u32(offset_of!(CertInfo, c_extension))? as usize;
    if count > 256 {
        return Err(INVALID);
    }
    let extensions = info.pointer(offset_of!(CertInfo, rg_extension))?;
    let mut authority = None;
    let mut key = None;
    for i in 0..count {
        let extension = extensions.add(32 * i)?;
        let oid = extension.pointer(0)?.ascii(128)?;
        match oid.as_str() {
            "2.5.29.35" | "2.5.29.1" => {
                if authority.is_some() {
                    return Err(INVALID);
                }
                authority = Some((oid == "2.5.29.35", blob(extension, 16)?));
            }
            "2.5.29.14" => {
                let value = blob(extension, 16)?;
                let (id, tail) = parse_der_elem(&value).ok_or(INVALID)?;
                if id.tag != 4 || !tail.is_empty() || key.is_some() {
                    return Err(INVALID);
                }
                key = Some(id.val.to_vec());
            }
            _ => {}
        }
    }
    let Some((v2, value)) = authority else {
        return Ok(true);
    };
    let fields = der_children_bounded(sequence(&value)?, 3).ok_or(INVALID)?;
    let mut id = None;
    let mut name = None;
    let mut serial = None;
    for field in fields {
        match field.tag {
            0x80 if id.is_none() => id = Some(field.val),
            0xa1 if name.is_none() && v2 => {
                let names = der_children_bounded(field.val, 128).ok_or(INVALID)?;
                let directory = names.into_iter().find(|e| e.tag == 0xa4).ok_or(INVALID)?;
                name = Some(directory.val);
            }
            0xa1 if name.is_none() => name = Some(field.val),
            0x82 if serial.is_none() => serial = Some(field.val),
            _ => return Err(INVALID),
        }
    }
    if let (Some(subject), Some(der_serial)) = (name, serial) {
        let mut little = blob(info, offset_of!(CertInfo, serial_number))?;
        little.reverse();
        let trim = super::super::strip_der_int_sign;
        return Ok(!little.is_empty()
            && !der_serial.is_empty()
            && trim(&little) == trim(der_serial)
            && if v2 {
                issuer.as_slice() == subject
            } else {
                sequence(&issuer)? == subject
            });
    }
    if name.is_some() || serial.is_some() {
        return Err(INVALID);
    }
    let id = id.filter(|id| !id.is_empty()).ok_or(INVALID)?;
    if let Some(key) = key {
        return Ok(key == id);
    }
    let public = blob(info, offset_of!(CertInfo, subject_public_key_info) + 24)?;
    Ok(!public.is_empty() && super::super::Digest::Sha1.hash(&public) == id)
}

pub unsafe extern "win64" fn WTHelperCertIsSelfSigned(
    encoding: u32,
    cert_info: *const c_void,
) -> i32 {
    if encoding & 0xffff != 1 {
        return boolean(Err(INVALID));
    }
    match self_issuer(Guest::new(cert_info)) {
        Ok(value) => i32::from(value),
        Err(error) => boolean(Err(error)),
    }
}

pub unsafe extern "win64" fn TrustIsCertificateSelfSigned(context: *const c_void) -> i32 {
    let context = Guest::new(context);
    let result = (|| -> Result<bool> {
        let der = cert_der(context)?;
        let (cert, _) = parse_der_elem(&der).ok_or(INVALID)?;
        let parsed = super::super::parse_x509_cert(cert).ok_or(INVALID)?;
        let info = context.pointer(offset_of!(CertContext, p_cert_info))?;
        Ok(parsed.subject_raw == parsed.issuer_raw
            && self_issuer(info)?
            && blob(info, offset_of!(CertInfo, issuer))? == parsed.issuer_raw
            && crypt32::verify_cert_signed_by_der(&der, &der))
    })();
    match result {
        Ok(value) => i32::from(value),
        Err(error) => boolean(Err(error)),
    }
}

// FindCertsByIssuer exposes public certificates and provider locators. It
// does not retrieve private key bytes or activate any key container.
struct Match {
    der: Vec<u8>,
    locator: Vec<u8>,
}

unsafe fn direct_issuer(
    context: Guest,
    issuer: &[u8],
    purpose: &[u8],
    key_spec: u32,
) -> Result<Option<Match>> {
    let der = cert_der(context)?;
    let (encoded, _) = parse_der_elem(&der).ok_or(INVALID)?;
    let certificate = super::super::parse_x509_cert(encoded).ok_or(INVALID)?;
    if certificate.issuer_raw != issuer
        || crypt32::cert_eku_oids(&der).is_some_and(|oids| !oids.iter().any(|oid| oid == purpose))
    {
        return Ok(None);
    }
    let mut size = 0;
    if crypt32::CertGetCertificateContextProperty(context.ptr(), 2, null_mut(), &mut size) == 0 {
        return Ok(None);
    }
    if !(48..=131_072).contains(&size) {
        return Err(INVALID);
    }
    let mut locator = vec![0; size as usize];
    if crypt32::CertGetCertificateContextProperty(
        context.ptr(),
        2,
        locator.as_mut_ptr().cast(),
        &mut size,
    ) == 0
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let header = Guest::new(locator.as_ptr());
    if header.u32(40)? != key_spec {
        return Ok(None);
    }
    if header.u32(24)? != 0 || header.pointer(32)?.0 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(Some(Match { der, locator }))
}

fn pack(matches: &[Match], base: usize) -> Result<Vec<u8>> {
    // A directly issued leaf uses one CERT_BLOB. Place fixed CERT_CHAIN
    // records first, then each blob, DER value and provider-name strings.
    let mut bytes = vec![0; matches.len() * 64];
    for (i, item) in matches.iter().enumerate() {
        let at = i * 64;
        bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
        let blob = bytes.len();
        bytes[at + 8..at + 16]
            .copy_from_slice(&base.checked_add(blob).ok_or(INVALID)?.to_le_bytes());
        bytes.extend_from_slice(&(item.der.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&base.checked_add(blob + 16).ok_or(INVALID)?.to_le_bytes());
        bytes.extend_from_slice(&item.der);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let strings = bytes.len();
        bytes[at + 32..at + 44].copy_from_slice(&item.locator[16..28]);
        bytes[at + 56..at + 60].copy_from_slice(&item.locator[40..44]);
        for field in [0, 8] {
            let address = usize::from_le_bytes(item.locator[field..field + 8].try_into().unwrap());
            if address == 0 {
                continue;
            }
            let delta = address
                .checked_sub(item.locator.as_ptr() as usize)
                .ok_or(INVALID)?;
            if !(48..item.locator.len()).contains(&delta) {
                return Err(INVALID);
            }
            let value = base.checked_add(strings + delta - 48).ok_or(INVALID)?;
            bytes[at + 16 + field..at + 24 + field].copy_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&item.locator[48..]);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
    }
    Ok(bytes)
}

pub unsafe extern "win64" fn FindCertsByIssuer(
    chains: *mut c_void,
    byte_count: *mut u32,
    chain_count: *mut u32,
    issuer: *const u8,
    issuer_size: u32,
    purpose: *const u16,
    key_spec: u32,
) -> i32 {
    let bytes = Guest::new(byte_count);
    let count = Guest::new(chain_count);
    let result = (|| -> Result<()> {
        bytes.span(4, true)?;
        count.span(4, true)?;
        if bytes.0.abs_diff(count.0) < 4 || !matches!(key_spec, 1 | 2) {
            return Err(INVALID);
        }
        let issuer = Guest::new(issuer).bytes(issuer_size as usize, MAX_NAME)?;
        sequence(&issuer)?;
        let usage = match Guest::new(purpose).wide()?.as_str() {
            "ClientAuth" => 2,
            "CodeSigning" => 3,
            _ => return Err(INVALID),
        };
        let usage = [0x2b, 6, 1, 5, 5, 7, 3, usage];
        let name = [b'M' as u16, b'Y' as u16, 0];
        let store = crypt32::CertOpenStore(10 as *const u8, 0, 0, 0x1_8000, name.as_ptr().cast());
        if store.is_null() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut matches = Vec::new();
        let mut current = null_mut();
        let mut failure = None;
        loop {
            current = crypt32::CertEnumCertificatesInStore(store, current);
            if current.is_null() {
                break;
            }
            match direct_issuer(Guest::new(current), &issuer, &usage, key_spec) {
                Ok(Some(item)) if matches.len() < MAX_CMS_CERTS => matches.push(item),
                Ok(None) => continue,
                Ok(_) => {
                    failure = Some(err::ERROR_OUTOFMEMORY);
                    break;
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if !current.is_null() {
            crypt32::CertFreeCertificateContext(current);
        }
        crypt32::CertCloseStore(store, 0);
        if let Some(error) = failure {
            return Err(error);
        }
        if matches.is_empty() {
            return Err(0x8009_2004);
        }
        let packed = pack(&matches, chains as usize)?;
        if !chains.is_null() && (bytes.u32(0)? as usize) < packed.len() {
            bytes.put_u32(0, packed.len() as u32)?;
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if !chains.is_null() {
            Guest::new(chains).write(0, &packed)?;
        }
        bytes.put_u32(0, packed.len() as u32)?;
        count.put_u32(0, matches.len() as u32)
    })();
    match result {
        Ok(()) => S_OK,
        Err(INVALID) => E_INVALIDARG,
        Err(err::ERROR_INSUFFICIENT_BUFFER) => 0x8007_007au32 as i32,
        Err(_) => E_FAIL,
    }
}
