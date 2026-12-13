// Adapted from Wine 12.0-rc2 dlls/crypt32/{cert.c,tests/cert.c} and
// include/wincrypt.h. Copyright 2004-2006 Juan Lang.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! CertIsRDNAttrsInCertificateName matches all the requested attributes,
//! in any order and across RDN sets. Use the same X.509 name decoder as
//! CryptDecodeObjectEx so string tags and decoded byte counts agree.

use super::asn1::{CertNameInfo, CertRdn, X509_ASN_ENCODING, X509_NAME, X509_UNICODE_NAME};
use super::{crypt_error, decode, guest_readable, oid};
use crate::misc::wintrust::CryptDataBlob;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::ffi::{c_void, CStr};
use std::ptr::{null, null_mut};

const CERT_UNICODE_IS_RDN_ATTRS_FLAG: u32 = 1;
const CERT_CASE_INSENSITIVE_IS_RDN_ATTRS_FLAG: u32 = 2;
const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x8000;
const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
const CRYPT_E_ASN1_CORRUPT: u32 = 0x8009_3103;

fn equal_value(a: &[u8], b: &[u8], kind: u32, flags: u32) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Encoded and octet blobs are binary. BMPString and UTF8String decode
    // to UTF-16LE even in X509_NAME. Other strings are wide only on request.
    if flags & CERT_CASE_INSENSITIVE_IS_RDN_ATTRS_FLAG == 0 || kind < 3 {
        return a == b;
    }
    if flags & CERT_UNICODE_IS_RDN_ATTRS_FLAG == 0 && !matches!(kind, 12 | 13) {
        return a.eq_ignore_ascii_case(b);
    }
    let fold = |pair: &[u8]| crate::strings::wlower(u16::from_le_bytes([pair[0], pair[1]]));
    a.len() % 2 == 0 && a.chunks_exact(2).map(fold).eq(b.chunks_exact(2).map(fold))
}

// 'decoded' and all its pointers are owned by our decoder. The caller's
// CERT_RDN and each attribute may be unaligned and in different mappings.
unsafe fn match_all(
    decoded: *const CertNameInfo,
    requested: CertRdn,
    flags: u32,
) -> Result<(), u32> {
    let name = decoded.read_unaligned();
    let mut attributes = Vec::new();
    for i in 0..name.c_rdn as usize {
        let rdn = name.rg_rdn.add(i).read_unaligned();
        for j in 0..rdn.c_rdn_attr as usize {
            let attr = rdn.rg_rdn_attr.add(j).read_unaligned();
            let id = CStr::from_ptr(attr.psz_obj_id.cast()).to_bytes();
            if id.is_empty() {
                return Err(CRYPT_E_ASN1_CORRUPT);
            }
            let data = if attr.value.cb_data == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(attr.value.pb_data, attr.value.cb_data as usize)
            };
            attributes.push((id, attr.dw_value_type, data));
        }
    }
    // Microsoft documents three independent wildcards for an omitted OID,
    // CERT_RDN_ANY_TYPE, and a null value pointer. A supplied zero-length
    // value is still an exact empty string, distinct from a null pointer.
    for i in 0..requested.c_rdn_attr as usize {
        // An unmatched OID needs no type or value. Some callers initialize
        // only the identifier when probing for an absent attribute.
        let want = requested.rg_rdn_attr.add(i);
        let oid_ptr = std::ptr::addr_of!((*want).psz_obj_id).read_unaligned();
        let id = if oid_ptr.is_null() {
            None
        } else {
            Some(oid::text(oid_ptr)?)
        };
        let mut matched = false;
        for &(actual_id, kind, actual) in &attributes {
            if id.as_deref().is_some_and(|wanted| wanted != actual_id) {
                continue;
            }
            let desired = std::ptr::addr_of!((*want).dw_value_type).read_unaligned();
            if desired != 0 && desired != kind {
                continue;
            }
            let ptr = std::ptr::addr_of!((*want).value.pb_data).read_unaligned();
            if !ptr.is_null() {
                let len = std::ptr::addr_of!((*want).value.cb_data).read_unaligned() as usize;
                if len != actual.len() {
                    continue;
                }
                if !guest_readable(ptr, len) {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                let data = std::slice::from_raw_parts(ptr, len);
                if !equal_value(actual, data, kind, flags) {
                    continue;
                }
            }
            matched = true;
            break;
        }
        if !matched {
            return Err(CRYPT_E_NO_MATCH);
        }
    }
    Ok(())
}

pub(super) unsafe fn contains(
    encoding: u32,
    flags: u32,
    name: *const c_void,
    rdn: *const c_void,
) -> BOOL {
    if encoding & 0xffff != X509_ASN_ENCODING {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    let name = name.cast::<CryptDataBlob>();
    let rdn = rdn.cast::<CertRdn>();
    if flags & !(CERT_UNICODE_IS_RDN_ATTRS_FLAG | CERT_CASE_INSENSITIVE_IS_RDN_ATTRS_FLAG) != 0
        || !guest_readable(name, 1)
        || !guest_readable(rdn, 1)
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let blob = name.read_unaligned();
    let requested = rdn.read_unaligned();
    if !guest_readable(blob.pb_data, blob.cb_data as usize)
        || !guest_readable(requested.rg_rdn_attr, requested.c_rdn_attr as usize)
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if blob.cb_data == 0 {
        return crypt_error(CRYPT_E_ASN1_EOD);
    }
    let kind = if flags & CERT_UNICODE_IS_RDN_ATTRS_FLAG != 0 {
        X509_UNICODE_NAME
    } else {
        X509_NAME
    };
    let mut decoded: *mut CertNameInfo = null_mut();
    let mut size = 0;
    if decode::crypt_decode_object_ex_impl(
        encoding,
        kind as *const u8,
        blob.pb_data,
        blob.cb_data,
        CRYPT_DECODE_ALLOC_FLAG,
        null(),
        std::ptr::addr_of_mut!(decoded).cast(),
        &mut size,
    ) == FALSE
    {
        return FALSE;
    }
    let result = match_all(decoded, requested, flags);
    crate::kernel32::memory::LocalFree(decoded.cast());
    match result {
        Ok(()) => TRUE,
        Err(error) => crypt_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{
        asn1::{encode_der_tlv as der, CertRdnAttr},
        CertIsRDNAttrsInCertificateName,
    };
    use crate::teb::last_error;

    const CN: *const u8 = c"2.5.4.3".as_ptr().cast();
    const ORG: *const u8 = c"2.5.4.10".as_ptr().cast();

    fn member(oid: u8, tag: u8, text: &[u8]) -> Vec<u8> {
        der(0x30, &[der(6, &[0x55, 4, oid]), der(tag, text)].concat())
    }

    fn attr(id: *const u8, kind: u32, data: Option<&[u8]>) -> CertRdnAttr {
        CertRdnAttr {
            psz_obj_id: id,
            dw_value_type: kind,
            value: CryptDataBlob {
                cb_data: data.map_or(0, |s| s.len() as u32),
                pb_data: data.map_or(null(), |s| s.as_ptr()),
            },
        }
    }

    unsafe fn check(bytes: &[u8], attrs: &[CertRdnAttr], flags: u32, error: Option<u32>) {
        type Handler = unsafe extern "win64" fn(u32, u32, *const c_void, *const c_void) -> BOOL;
        let _: Handler = CertIsRDNAttrsInCertificateName;
        let address = crate::lookup("crypt32.dll", "CertIsRDNAttrsInCertificateName").unwrap();
        let invoke: Handler = std::mem::transmute(address);
        // All three Win64 structures can start at an odd address.
        let mut storage = vec![0x5au8; 34 + std::mem::size_of_val(attrs)];
        let base = storage.as_mut_ptr().add(1);
        let name = base.cast::<CryptDataBlob>();
        let rdn = base.add(16).cast::<CertRdn>();
        let entries = base.add(32).cast::<CertRdnAttr>();
        name.write_unaligned(CryptDataBlob {
            cb_data: bytes.len() as u32,
            pb_data: bytes.as_ptr(),
        });
        rdn.write_unaligned(CertRdn {
            c_rdn_attr: attrs.len() as u32,
            rg_rdn_attr: entries,
        });
        std::ptr::copy_nonoverlapping(
            attrs.as_ptr().cast::<u8>(),
            entries.cast(),
            std::mem::size_of_val(attrs),
        );
        let result = invoke(0x10001, flags, name.cast(), rdn.cast());
        if let Some(code) = error {
            assert_eq!((result, last_error()), (FALSE, code));
        } else {
            assert_eq!(result, TRUE, "error {:#x}", last_error());
        }
        assert_eq!((storage[0], *storage.last().unwrap()), (0x5a, 0x5a));
    }

    #[test]
    fn rdn_order_types_wildcards_and_exact_values() {
        let a = member(3, 0x13, b"First Name");
        let b = member(10, 0x13, b"Example");
        let multi = der(0x30, &[der(0x31, &b), der(0x31, &a)].concat());
        let single = der(0x30, &der(0x31, &[a, b].concat()));
        for name in [single, multi] {
            unsafe {
                check(&name, &[], 0, None);
                check(
                    &name,
                    &[
                        attr(CN, 4, Some(b"First Name")),
                        attr(ORG, 4, Some(b"Example")),
                    ],
                    0,
                    None,
                );
                check(
                    &name,
                    &[attr(null(), 0, Some(b"Example")), attr(CN, 4, None)],
                    0,
                    None,
                );
                check(&name, &[attr(CN, 0, Some(b"first name"))], 2, None);
                for value in [
                    b" first Name".as_slice(),
                    b"First  Name",
                    b"First Name ",
                    b"first name",
                    b"",
                ] {
                    check(
                        &name,
                        &[attr(CN, 4, Some(value))],
                        0,
                        Some(CRYPT_E_NO_MATCH),
                    );
                }
                check(
                    &name,
                    &[attr(CN, 7, Some(b"First Name"))],
                    0,
                    Some(CRYPT_E_NO_MATCH),
                );
                check(
                    &name,
                    &[attr(CN, 4, None), attr(c"1.2.3".as_ptr().cast(), 0, None)],
                    0,
                    Some(CRYPT_E_NO_MATCH),
                );
            }
        }
    }

    #[test]
    fn wide_matching_preserves_the_encoded_attribute_type() {
        let wide = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        unsafe {
            let printable = der(0x30, &der(0x31, &member(3, 0x13, b"Ab")));
            let mut unaligned = vec![0x5a];
            unaligned.extend(wide("ab"));
            check(&printable, &[attr(CN, 4, Some(&unaligned[1..]))], 3, None);
            check(
                &printable,
                &[attr(CN, 12, Some(&wide("Ab")))],
                1,
                Some(CRYPT_E_NO_MATCH),
            );
            let utf = der(0x30, &der(0x31, &member(3, 0x0c, "Été".as_bytes())));
            check(&utf, &[attr(CN, 13, Some(&wide("été")))], 3, None);
            check(
                &utf,
                &[attr(CN, 13, Some(&wide("été")))],
                1,
                Some(CRYPT_E_NO_MATCH),
            );
            let binary = der(0x30, &der(0x31, &member(3, 4, b"AB")));
            check(
                &binary,
                &[attr(CN, 2, Some(b"ab"))],
                2,
                Some(CRYPT_E_NO_MATCH),
            );
        }
    }

    #[test]
    fn invalid_guest_input_and_malformed_der_fail_before_matching() {
        unsafe {
            assert_eq!(contains(0, 0, null(), null()), FALSE);
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(contains(1, 0, usize::MAX as *const c_void, null()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            check(&[], &[], 0, Some(CRYPT_E_ASN1_EOD));
            check(&[0x31, 0], &[], 0, Some(0x8009_310b));
            let name = der(0x30, &der(0x31, &member(3, 0x13, b"abc")));
            let mut bad = attr(CN, 4, Some(b"abc"));
            bad.value.pb_data = usize::MAX as *const u8;
            check(&name, &[bad], 0, Some(err::ERROR_INVALID_PARAMETER));
            check(
                &name,
                &[attr(usize::MAX as *const u8, 4, None)],
                0,
                Some(err::ERROR_INVALID_PARAMETER),
            );
            check(&name, &[], 4, Some(err::ERROR_INVALID_PARAMETER));
        }
    }
}
