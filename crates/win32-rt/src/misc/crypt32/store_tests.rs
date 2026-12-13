//! Local-only invariants and negative controls for Crypt32 list and serialization APIs.
//! See Wine 12.0-rc2 dlls/crypt32/tests/{crl,ctl,store}.c, Copyright
//! 2005-2006 and 2008 Juan Lang (LGPL-2.1-or-later).

use super::*;
use crate::misc::bcrypt::Digest;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};

const NOT_FOUND: u32 = 0x8009_2004;
const EXISTS: u32 = 0x8009_2005;
const BOTH: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;

fn name(cn: &str) -> Vec<u8> {
    let attr = [
        encode_der_tlv(6, &[0x55, 4, 3]),
        encode_der_tlv(0x0c, cn.as_bytes()),
    ]
    .concat();
    encode_der_tlv(0x30, &encode_der_tlv(0x31, &encode_der_tlv(0x30, &attr)))
}

fn list_der(issuer: &str, date: &[u8]) -> Vec<u8> {
    let alg = encode_der_tlv(0x30, &[6, 9, 42, 134, 72, 134, 247, 13, 1, 1, 11, 5, 0]);
    let entry = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(2, &[0x42]),
            encode_der_tlv(0x17, b"260101000000Z"),
        ]
        .concat(),
    );
    let tbs = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(2, &[1]),
            alg.clone(),
            name(issuer),
            encode_der_tlv(0x17, date),
            encode_der_tlv(0x30, &entry),
        ]
        .concat(),
    );
    encode_der_tlv(0x30, &[tbs, alg, encode_der_tlv(3, &[0, 1, 2])].concat())
}

fn cert_der(cn: &str) -> Vec<u8> {
    build_synthetic_cert(cn, cn, b"250101000000Z", b"270101000000Z", None, &[])
}

unsafe fn create(kind: u32, der: &[u8]) -> *mut c_void {
    let ctx = CertCreateContext(kind, BOTH, der.as_ptr(), der.len() as u32, 0, null());
    assert!(
        !ctx.is_null(),
        "kind={kind} error={:#x}",
        crate::teb::last_error()
    );
    ctx
}

unsafe fn memory_store() -> *mut c_void {
    let handle = CertOpenStore(store::CERT_STORE_PROV_MEMORY as LPCSTR, 0, 0, 0, null());
    assert!(!handle.is_null());
    handle
}

fn blob(data: &[u8]) -> CryptDataBlob {
    CryptDataBlob {
        cb_data: data.len() as u32,
        pb_data: data.as_ptr(),
    }
}

#[test]
fn list_context_hash_and_property_ownership() {
    unsafe {
        let der = list_der("issuer", b"260101000000Z");
        let ctx = create(2, &der);
        assert!(CertCreateContext(4, BOTH, der.as_ptr(), der.len() as u32, 0, null()).is_null());
        assert!(CertCreateContext(2, BOTH, der.as_ptr(), der.len() as u32, 1, null()).is_null());
        assert!(CertCreateContext(2, BOTH, null(), 1, 0, null()).is_null());
        assert_eq!(CertEnumCRLContextProperties(ctx, 0), 0);
        let mut storage = [0xabu8; 25];
        let size = storage.as_mut_ptr().add(1).cast::<u32>();
        let output = storage.as_mut_ptr().add(5).cast();
        assert_eq!(CertGetCRLContextProperty(ctx, 3, null_mut(), size), TRUE);
        assert_eq!(size.read_unaligned(), 20);
        assert_eq!(CertEnumCRLContextProperties(ctx, 0), 0);
        size.write_unaligned(19);
        assert_eq!(CertGetCRLContextProperty(ctx, 3, output, size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(size.read_unaligned(), 20);
        assert_eq!(&storage[5..], &[0xab; 20]);
        assert_eq!(CertGetCRLContextProperty(ctx, 3, output, size), TRUE);
        assert_eq!(&storage[5..], Digest::Sha1.hash(&der));
        assert_eq!(CertEnumCRLContextProperties(ctx, 0), 3);
        assert_eq!(CertSetCRLContextProperty(ctx, 3, 0, null()), TRUE);
        let mut blob_space = [0u8; 17];
        let raw = blob_space.as_mut_ptr().add(1).cast::<CryptDataBlob>();
        let mut label = [b'L', 0, 0, 0];
        raw.write_unaligned(blob(&label));
        assert_eq!(CertSetCRLContextProperty(ctx, 11, 0, raw.cast()), TRUE);
        label.fill(0);
        let date = 0x1122_3344_5566_7788u64;
        assert_eq!(
            CertSetCRLContextProperty(ctx, 27, 0, addr_of!(date).cast()),
            TRUE
        );
        assert_eq!(CertEnumCRLContextProperties(ctx, 0), 11);
        assert_eq!(CertEnumCRLContextProperties(ctx, 11), 27);
        assert_eq!(CertEnumCRLContextProperties(ctx, 27), 0);
        assert_eq!(CertEnumCRLContextProperties(ctx, 99), 0);
        assert_eq!(CertGetCRLContextProperty(ctx, 11, output, size), TRUE);
        assert_eq!(&storage[5..9], &[b'L', 0, 0, 0]);
        size.write_unaligned(8);
        assert_eq!(CertGetCRLContextProperty(ctx, 27, output, size), TRUE);
        assert_eq!(output.cast::<u64>().read_unaligned(), date);
        assert_eq!(CertGetCRLContextProperty(ctx, 14, output, size), TRUE);
        assert_eq!(
            (size.read_unaligned(), output.cast::<u32>().read_unaligned()),
            (4, 0)
        );
        assert_eq!(CertSetCRLContextProperty(ctx, 14, 0, null()), FALSE);
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(CertGetCTLContextProperty(ctx, 11, null_mut(), size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(CertFreeCRLContext(ctx), TRUE);
        assert_eq!(CertGetCRLContextProperty(ctx, 11, null_mut(), size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}

#[test]
fn list_store_copy_merge_search_and_reference_lifetime() {
    unsafe {
        let old = list_der("issuer", b"260101000000Z");
        let new = list_der("issuer", b"260201000000Z");
        let original = create(2, &old);
        let label = blob(b"abc");
        assert_eq!(
            CertSetCRLContextProperty(original, 13, 0, addr_of!(label).cast()),
            TRUE
        );
        let handle = memory_store();
        let mut pointer = [0u8; 9];
        let added_ptr = pointer.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            CertAddCRLContextToStore(handle, original, 1, added_ptr),
            TRUE
        );
        let added = added_ptr.read_unaligned();
        assert_ne!(original, added);
        assert_eq!(
            addr_of!((*added.cast::<store::CrlContext>()).h_cert_store).read_unaligned(),
            handle
        );
        assert_eq!(CertSetCRLContextProperty(original, 13, 0, null()), TRUE);
        assert_eq!(CertEnumCRLContextProperties(added, 0), 13);
        assert_eq!(
            CertAddCRLContextToStore(handle, original, 1, null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), EXISTS);
        assert_eq!(
            CertAddCRLContextToStore(handle, original, 6, null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), EXISTS);
        assert_eq!(
            CertAddEncodedCRLToStore(handle, 1, new.as_ptr(), new.len() as u32, 7, added_ptr),
            TRUE
        );
        let replacement = added_ptr.read_unaligned();
        assert_ne!(replacement, added);
        assert_eq!(CertEnumCRLContextProperties(replacement, 0), 13);
        assert_eq!(CertEnumCRLContextProperties(added, 0), 13);
        assert_eq!(CertFreeCRLContext(added), TRUE);
        let found = CertFindCRLInStore(handle, 0, 0, 2, original, null());
        assert_eq!(found, replacement);
        assert!(CertEnumCRLsInStore(handle, found).is_null());
        assert_eq!(crate::teb::last_error(), NOT_FOUND);
        let issuer = create(1, &cert_der("issuer"));
        let mut flags = 0;
        let by_issuer = CertGetCRLFromStore(handle, issuer, null(), &mut flags);
        assert_eq!(by_issuer, replacement);
        assert_eq!(CertFreeCRLContext(by_issuer), TRUE);
        flags = u32::MAX;
        assert!(CertGetCRLFromStore(handle, issuer, null(), &mut flags).is_null());
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert!(CertFindCRLInStore(handle, 0, 2, 1, issuer, null()).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let other = list_der("other", b"260101000000Z");
        assert_eq!(
            CertAddEncodedCRLToStore(handle, 1, other.as_ptr(), other.len() as u32, 1, null_mut()),
            TRUE
        );
        let first = CertEnumCRLsInStore(handle, null());
        let second = CertEnumCRLsInStore(handle, first);
        assert!(!second.is_null());
        assert!(CertEnumCRLsInStore(handle, second).is_null());
        let duplicate = CertDuplicateCRLContext(replacement);
        assert_eq!(CertDeleteCRLFromStore(replacement), TRUE);
        assert!(CertFindCRLInStore(handle, 0, 0, 2, original, null()).is_null());
        assert_eq!(CertCloseStore(handle, 0), TRUE);
        assert_eq!(CertEnumCRLContextProperties(duplicate, 0), 13);
        assert_eq!(CertFreeCRLContext(duplicate), TRUE);
        assert_eq!(CertFreeCRLContext(original), TRUE);
        assert_eq!(CertFreeCertificateContext(issuer), TRUE);
    }
}

#[test]
fn list_ctl_links_share_data_and_preserve_duplicated_message() {
    unsafe {
        let der = test_vectors::CATALOG_CTL_SIGNED_DER;
        let original = create(3, der);
        let handle = memory_store();
        let mut stored = null_mut();
        assert_eq!(
            CertAddCTLContextToStore(handle, original, 1, &mut stored),
            TRUE
        );
        assert_ne!(original, stored);
        let label = blob(b"xyz");
        assert_eq!(
            CertSetCTLContextProperty(original, 11, 0, addr_of!(label).cast()),
            TRUE
        );
        assert_eq!(CertEnumCTLContextProperties(stored, 0), 11);
        let message = addr_of!((*stored.cast::<store::CtlContext>()).h_crypt_msg).read_unaligned();
        assert_eq!(CryptMsgDuplicate(message), message);
        assert_eq!(
            CertAddEncodedCTLToStore(handle, BOTH, der.as_ptr(), der.len() as u32, 1, null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), EXISTS);
        assert_eq!(CertFreeCTLContext(original), TRUE);
        let digest = Digest::Md5.hash(der);
        let hash = blob(&digest);
        let found = CertFindCTLInStore(handle, 0, 0, 2, addr_of!(hash).cast(), null());
        assert_eq!(found, stored);
        assert!(CertEnumCTLsInStore(handle, found).is_null());
        let mut bytes = [0u8; 16];
        let mut len = bytes.len() as u32;
        assert_eq!(
            CertGetCTLContextProperty(stored, 4, bytes.as_mut_ptr().cast(), &mut len),
            TRUE
        );
        assert_eq!(bytes.as_slice(), digest.as_slice());
        assert_eq!(CertDeleteCTLFromStore(stored), TRUE);
        assert!(CertEnumCTLsInStore(handle, null()).is_null());
        assert_eq!(CertCloseStore(handle, 0), TRUE);
        let mut count = 0u32;
        let mut size = 4;
        assert_eq!(
            CryptMsgGetParam(
                message,
                CMSG_SIGNER_COUNT_PARAM,
                0,
                addr_of_mut!(count).cast(),
                &mut size
            ),
            TRUE
        );
        assert_eq!(count, 1);
        assert_eq!(CryptMsgClose(message), TRUE);
    }
}

#[test]
fn certificate_in_crl_returns_caller_owned_entry_or_null() {
    unsafe {
        let crl = create(2, &list_der("issuer", b"260101000000Z"));
        let mut raw_info = [0u8; size_of::<CertInfo>() + 1];
        let info = raw_info.as_mut_ptr().add(1).cast::<CertInfo>();
        let mut raw_cert = [0u8; size_of::<CertContext>() + 1];
        let cert = raw_cert.as_mut_ptr().add(1).cast::<CertContext>();
        addr_of_mut!((*cert).p_cert_info).write_unaligned(info);
        addr_of_mut!((*info).serial_number).write_unaligned(blob(&[0x42, 0]));
        let mut raw_output = [0xccu8; 10];
        let output = raw_output.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            CertFindCertificateInCRL(cert.cast(), crl, 0, null(), output),
            TRUE
        );
        let info_ptr = addr_of!((*crl.cast::<store::CrlContext>()).p_crl_info).read_unaligned();
        let crls = [info_ptr.cast_const()];
        assert_eq!(CertVerifyCRLRevocation(0, info.cast(), 1, crls.as_ptr()), FALSE);
        assert_eq!(CertVerifyCRLRevocation(0, null(), 0, null()), TRUE);
        let entries = info_ptr.byte_add(72).cast::<*mut c_void>().read_unaligned();
        assert!(!entries.is_null());
        assert_eq!(output.read_unaligned(), entries);
        assert_eq!((raw_output[0], raw_output[9]), (0xcc, 0xcc));
        addr_of_mut!((*info).serial_number).write_unaligned(blob(&[0x43]));
        assert_eq!(CertVerifyCRLRevocation(1, info.cast(), 1, crls.as_ptr()), TRUE);
        assert_eq!(
            CertFindCertificateInCRL(cert.cast(), crl, 0, null(), output),
            TRUE
        );
        assert!(output.read_unaligned().is_null());
        assert_eq!(
            CertFindCertificateInCRL(cert.cast(), crl, 0, null(), null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(CertFreeCRLContext(crl), TRUE);
    }
}

type Serialize = unsafe extern "win64" fn(*const c_void, u32, *mut u8, *mut u32) -> BOOL;

unsafe fn serialize_one(call: Serialize, context: *const c_void) -> Vec<u8> {
    let mut raw_size = [0u8; 5];
    let size = raw_size.as_mut_ptr().add(1).cast::<u32>();
    assert_eq!(call(context, 1, null_mut(), size), TRUE);
    let required = size.read_unaligned();
    let mut raw = vec![0xcc; required as usize + 2];
    let output = raw.as_mut_ptr().add(1);
    size.write_unaligned(required - 1);
    assert_eq!(call(context, 0, output, size), FALSE);
    assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
    assert_eq!(size.read_unaligned(), required);
    assert!(raw.iter().all(|b| *b == 0xcc));
    assert_eq!(call(context, 0, output, size), TRUE);
    assert_eq!(size.read_unaligned(), required);
    assert_eq!((raw[0], raw[required as usize + 1]), (0xcc, 0xcc));
    raw[1..raw.len() - 1].to_vec()
}

fn record(id: u32, data: &[u8]) -> Vec<u8> {
    [
        id.to_le_bytes().as_slice(),
        &1u32.to_le_bytes(),
        &(data.len() as u32).to_le_bytes(),
        data,
    ]
    .concat()
}

#[test]
fn serialized_element_rejects_bad_headers_and_drops_untrusted_hashes() {
    unsafe {
        let der = cert_der("origin");
        let context = create(1, &der);
        let label = blob(b"abc");
        assert_eq!(
            CertSetCertificateContextProperty(context, 11, 0, addr_of!(label).cast()),
            TRUE
        );
        let mut bytes = serialize_one(CertSerializeCertificateStoreElement, context);
        assert_eq!(bytes, [record(11, b"abc"), record(32, &der)].concat());
        assert_eq!(CertFreeCertificateContext(context), TRUE);
        let handle = memory_store();
        let mut bad_marker = bytes.clone();
        bad_marker[4] = 2;
        let mut bad_len = bytes.clone();
        bad_len[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        for (input, mask, error) in [
            (&[][..], 0, 1100),
            (&bytes[..8], 2, 0x8009_2003),
            (&bad_marker, 2, err::ERROR_FILE_NOT_FOUND),
            (&bad_len, 2, E_INVALIDARG as u32),
            (&bytes, 0, E_INVALIDARG as u32),
            (&bytes, 4, E_INVALIDARG as u32),
        ] {
            assert_eq!(
                CertAddSerializedElementToStore(
                    handle,
                    input.as_ptr(),
                    input.len() as u32,
                    1,
                    0,
                    mask,
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), error);
        }
        assert!(CertEnumCertificatesInStore(handle, null_mut()).is_null());
        bytes.extend(record(3, &[0x0c; 20]));
        bytes.extend([0; 32]);
        let mut raw = [0u8; 14];
        let kind = raw.as_mut_ptr().add(1).cast::<u32>();
        let output = raw.as_mut_ptr().add(5).cast::<*mut c_void>();
        assert_eq!(
            CertAddSerializedElementToStore(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                1,
                0,
                2,
                kind,
                output
            ),
            TRUE
        );
        assert_eq!(kind.read_unaligned(), 1);
        let restored = output.read_unaligned();
        assert!(!restored.is_null());
        assert_eq!(
            CertAddSerializedElementToStore(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                1,
                0,
                u32::MAX,
                null_mut(),
                null_mut()
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), EXISTS);
        let mut hash = [0u8; 20];
        let mut size = 20;
        assert_eq!(
            CertGetCertificateContextProperty(restored, 3, hash.as_mut_ptr().cast(), &mut size),
            TRUE
        );
        assert_eq!(hash.as_slice(), Digest::Sha1.hash(&der).as_slice());
        assert_eq!(
            CertGetCertificateContextProperty(restored, 11, hash.as_mut_ptr().cast(), &mut size),
            TRUE
        );
        assert_eq!(&hash[..size as usize], b"abc");
        assert_eq!(CertFreeCertificateContext(restored), TRUE);
        assert_eq!(CertCloseStore(handle, 0), TRUE);
    }
}

#[test]
fn serialized_memory_store_roundtrip_preserves_all_context_boundaries() {
    unsafe {
        let crl_der = list_der("issuer", b"260101000000Z");
        let ctl_der = test_vectors::CATALOG_CTL_SIGNED_DER;
        let cert_der = cert_der("origin");
        let crl = create(2, &crl_der);
        let ctl = create(3, ctl_der);
        let label = blob(b"list-only");
        assert_eq!(
            CertSetCRLContextProperty(crl, 11, 0, addr_of!(label).cast()),
            TRUE
        );
        let date = 123456789u64;
        assert_eq!(
            CertSetCTLContextProperty(ctl, 27, 0, addr_of!(date).cast()),
            TRUE
        );
        let crl_bytes = serialize_one(CertSerializeCRLStoreElement, crl);
        let ctl_bytes = serialize_one(CertSerializeCTLStoreElement, ctl);
        assert_eq!(
            crl_bytes,
            [record(11, b"list-only"), record(33, &crl_der)].concat()
        );
        assert_eq!(
            ctl_bytes,
            [record(27, &date.to_le_bytes()), record(34, ctl_der)].concat()
        );
        assert_eq!(CertFreeCRLContext(crl), TRUE);
        assert_eq!(CertFreeCTLContext(ctl), TRUE);
        let handle = memory_store();
        let cert_bytes = record(32, &cert_der);
        for (expected, bytes) in [(1, &cert_bytes), (2, &crl_bytes), (3, &ctl_bytes)] {
            let mut actual = 0;
            assert_eq!(
                CertAddSerializedElementToStore(
                    handle,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    1,
                    0,
                    u32::MAX,
                    &mut actual,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(actual, expected);
        }
        let expected = [
            b"\0\0\0\0CERT".to_vec(),
            cert_bytes,
            crl_bytes,
            ctl_bytes,
            vec![0; 12],
        ]
        .concat();
        let mut raw = [0u8; 17];
        let target = raw.as_mut_ptr().add(1).cast::<CryptDataBlob>();
        target.write_unaligned(CryptDataBlob {
            cb_data: 0,
            pb_data: null(),
        });
        assert_eq!(CertSaveStore(handle, 1, 1, 2, target.cast(), 0), TRUE);
        let len = addr_of!((*target).cb_data).read_unaligned();
        assert_eq!(len as usize, expected.len());
        let mut buffer = vec![0xcc; len as usize + 2];
        target.write_unaligned(CryptDataBlob {
            cb_data: len - 1,
            pb_data: buffer.as_mut_ptr().add(1),
        });
        assert_eq!(CertSaveStore(handle, 1, 1, 2, target.cast(), 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert!(buffer.iter().all(|b| *b == 0xcc));
        assert_eq!(CertSaveStore(handle, 1, 1, 2, target.cast(), 0), TRUE);
        assert_eq!(&buffer[1..buffer.len() - 1], expected);
        assert_eq!(CertCloseStore(handle, 0), TRUE);
        let restored = CertOpenStore(
            store::CERT_STORE_PROV_SERIALIZED as LPCSTR,
            1,
            0,
            0,
            target.cast(),
        );
        assert!(!restored.is_null());
        let cert = CertEnumCertificatesInStore(restored, null_mut());
        let crl = CertEnumCRLsInStore(restored, null());
        let ctl = CertEnumCTLsInStore(restored, null());
        assert!(!cert.is_null() && !crl.is_null() && !ctl.is_null());
        assert_eq!(CertEnumCertificateContextProperties(cert, 0), 0);
        assert_eq!(CertEnumCRLContextProperties(crl, 0), 11);
        assert_eq!(CertEnumCTLContextProperties(ctl, 0), 27);
        assert_eq!(CertCloseStore(restored, 0), TRUE);
        let mut got = 0u64;
        let mut size = 8;
        assert_eq!(
            CertGetCTLContextProperty(ctl, 27, addr_of_mut!(got).cast(), &mut size),
            TRUE
        );
        assert_eq!(got, date);
        assert_eq!(CertFreeCertificateContext(cert), TRUE);
        assert_eq!(CertFreeCRLContext(crl), TRUE);
        assert_eq!(CertFreeCTLContext(ctl), TRUE);
    }
}

fn ctl_with_identifiers(sha1: &[u8]) -> Vec<u8> {
    // An unsigned, synthetic SignedData container with an empty signer set.
    let entry = |id: &[u8]| {
        encode_der_tlv(
            0x30,
            &[encode_der_tlv(4, id), encode_der_tlv(0x31, &[])].concat(),
        )
    };
    let ctl = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(0x30, &[6, 2, 42, 3, 6, 2, 42, 4]),
            encode_der_tlv(4, &[3, 4]),
            encode_der_tlv(0x17, b"260101000000Z"),
            encode_der_tlv(0x30, &[6, 5, 43, 14, 3, 2, 26, 5, 0]),
            encode_der_tlv(0x30, &[entry(b"subject"), entry(sha1)].concat()),
        ]
        .concat(),
    );
    let content = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(6, &[43, 6, 1, 4, 1, 0x82, 0x37, 10, 1]),
            encode_der_tlv(0xa0, &encode_der_tlv(4, &ctl)),
        ]
        .concat(),
    );
    let signed = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(2, &[1]),
            encode_der_tlv(0x31, &[]),
            content,
            encode_der_tlv(0x31, &[]),
        ]
        .concat(),
    );
    encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(6, &[42, 0x86, 0x48, 0x86, 0xf7, 13, 1, 7, 2]),
            encode_der_tlv(0xa0, &signed),
        ]
        .concat(),
    )
}

#[test]
fn ctl_subject_returns_an_entry_in_the_original_decoded_arena() {
    unsafe {
        let der = cert_der("issuer");
        let cert = create(1, &der);
        let hash = Digest::Sha1.hash(&der);
        let ctl = create(3, &ctl_with_identifiers(&hash));
        let info = addr_of!((*ctl.cast::<store::CtlContext>()).p_ctl_info).read_unaligned();
        let entries = info.byte_add(104).cast::<*mut c_void>().read_unaligned();
        assert!(!entries.is_null());
        assert_eq!(
            CertFindSubjectInCTL(0, 2, cert, ctl, 0),
            entries.byte_add(32)
        );

        let mut raw = [0u8; 41];
        let any = raw.as_mut_ptr().add(1);
        any.cast::<LPCSTR>()
            .write_unaligned(c"1.3.14.3.2.26".as_ptr().cast());
        any.add(24)
            .cast::<CryptDataBlob>()
            .write_unaligned(blob(b"subject"));
        assert_eq!(CertFindSubjectInCTL(0, 1, any.cast(), ctl, 0), entries);
        any.cast::<LPCSTR>()
            .write_unaligned(c"1.2.840.113549.2.5".as_ptr().cast());
        assert!(CertFindSubjectInCTL(0, 1, any.cast(), ctl, 0).is_null());
        assert_eq!(crate::teb::last_error(), NOT_FOUND);
        assert!(CertFindSubjectInCTL(0, 3, any.cast(), ctl, 0).is_null());
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(CertFreeCTLContext(ctl), TRUE);
        assert_eq!(CertFreeCertificateContext(cert), TRUE);
    }
}

#[test]
fn ctl_usage_search_combines_oid_subset_list_id_and_subject() {
    unsafe {
        let der = cert_der("issuer");
        let cert = create(1, &der);
        let encoded = ctl_with_identifiers(&Digest::Sha1.hash(&der));
        let handle = memory_store();
        let mut stored = null_mut();
        assert_eq!(
            CertAddEncodedCTLToStore(
                handle,
                BOTH,
                encoded.as_ptr(),
                encoded.len() as u32,
                1,
                &mut stored
            ),
            TRUE
        );

        // CTL_FIND_USAGE_PARA with two OIDs in reverse order.
        let ids = [c"1.2.4".as_ptr(), c"1.2.3".as_ptr()];
        let mut bytes = [0u8; 49];
        let usage = bytes.as_mut_ptr().add(1);
        usage.cast::<u32>().write_unaligned(48);
        usage.add(8).cast::<u32>().write_unaligned(1);
        usage
            .add(16)
            .cast::<usize>()
            .write_unaligned(ids.as_ptr() as usize);
        usage
            .add(24)
            .cast::<CryptDataBlob>()
            .write_unaligned(blob(&[3, 4]));
        usage.add(40).cast::<usize>().write_unaligned(usize::MAX);
        assert_eq!(
            CertFindCTLInStore(handle, 0, 0, 3, usage.cast(), null()),
            stored
        );
        assert_eq!(CertFreeCTLContext(stored), TRUE);
        assert!(CertFindCTLInStore(handle, 0, 1, 3, usage.cast(), null()).is_null());
        assert_eq!(crate::teb::last_error(), NOT_FOUND);
        usage.add(8).cast::<u32>().write_unaligned(2);
        assert_eq!(
            CertFindCTLInStore(handle, 0, 1, 3, usage.cast(), null()),
            stored
        );
        assert_eq!(CertFreeCTLContext(stored), TRUE);

        // CTL_FIND_SUBJECT_PARA reuses the same usage filter.
        let mut bytes = [0u8; 33];
        let subject = bytes.as_mut_ptr().add(1);
        subject.cast::<u32>().write_unaligned(32);
        subject
            .add(8)
            .cast::<usize>()
            .write_unaligned(usage as usize);
        subject.add(16).cast::<u32>().write_unaligned(2);
        subject
            .add(24)
            .cast::<usize>()
            .write_unaligned(cert as usize);
        assert_eq!(
            CertFindCTLInStore(handle, 0, 1, 4, subject.cast(), null()),
            stored
        );
        usage.add(24).cast::<u32>().write_unaligned(u32::MAX);
        assert!(CertFindCTLInStore(handle, 0, 1, 4, subject.cast(), stored).is_null());
        assert_eq!(crate::teb::last_error(), NOT_FOUND);
        assert_eq!(CertFreeCTLContext(stored), TRUE);
        assert_eq!(CertCloseStore(handle, 0), TRUE);
        assert_eq!(CertFreeCertificateContext(cert), TRUE);
    }
}

#[test]
fn pkcs7_store_sorts_public_der_and_roundtrips_crls_without_metadata() {
    unsafe {
        // RFC 5652 no-signer form, also emitted by openssl crl2pkcs7 -nocrl.
        let empty = [
            0x30, 0x23, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 2, 0xa0, 0x16, 0x30, 0x14, 2, 1, 1,
            0x31, 0, 0x30, 11, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 1, 0x31, 0,
        ];
        let handle = memory_store();
        let mut raw = [0xcc; 18];
        let target = raw.as_mut_ptr().add(1).cast::<CryptDataBlob>();
        let save = |encoding| CertSaveStore(handle, encoding, 2, 2, target.cast(), 0);
        let open = || {
            CertOpenStore(
                store::CERT_STORE_PROV_PKCS7 as LPCSTR,
                BOTH,
                0,
                0,
                target.cast(),
            )
        };
        let mut out = [0; 37];
        target.write_unaligned(CryptDataBlob {
            cb_data: out.len() as u32,
            pb_data: out.as_mut_ptr(),
        });
        assert_eq!(save(2), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(save(PKCS_7_ASN_ENCODING), TRUE);
        assert_eq!(out, empty);
        let reopened = open();
        assert!(!reopened.is_null());
        assert!(CertEnumCRLsInStore(reopened, null()).is_null());
        assert_eq!(CertCloseStore(reopened, 0), TRUE);

        let a = cert_der("a");
        let b = cert_der("b");
        let crl = list_der("issuer", b"260101000000Z");
        let records = [
            record(32, &b),
            [record(11, b"display"), record(32, &a)].concat(),
            [record(11, b"display"), record(33, &crl)].concat(),
            record(34, test_vectors::CATALOG_CTL_SIGNED_DER),
        ];
        for bytes in records {
            assert_eq!(
                CertAddSerializedElementToStore(
                    handle,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    4,
                    0,
                    u32::MAX,
                    null_mut(),
                    null_mut(),
                ),
                TRUE
            );
        }
        let body = encode_der_tlv(
            0x30,
            &[
                empty[17..35].to_vec(),
                encode_der_tlv(0xa0, &[a.clone(), b.clone()].concat()),
                encode_der_tlv(0xa1, &crl),
                vec![0x31, 0],
            ]
            .concat(),
        );
        let expected = encode_der_tlv(
            0x30,
            &[empty[2..13].to_vec(), encode_der_tlv(0xa0, &body)].concat(),
        );
        target.write_unaligned(CryptDataBlob {
            cb_data: 0,
            pb_data: null(),
        });
        assert_eq!(save(BOTH), TRUE);
        let count = addr_of!((*target).cb_data).read_unaligned();
        assert_eq!(count as usize, expected.len());
        let mut output = vec![0xccu8; expected.len() + 2];
        target.write_unaligned(CryptDataBlob {
            cb_data: count - 1,
            pb_data: output.as_mut_ptr().add(1),
        });
        assert_eq!(save(BOTH), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert!(output.iter().all(|&v| v == 0xcc));
        assert_eq!(save(BOTH), TRUE);
        assert_eq!(&output[1..1 + expected.len()], expected);
        assert_eq!((output[0], output[expected.len() + 1]), (0xcc, 0xcc));
        assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
        assert_eq!(CertCloseStore(handle, 0), TRUE);
        let copy = open();
        assert!(!copy.is_null());
        let first = CertEnumCertificatesInStore(copy, null_mut());
        assert!(!first.is_null());
        assert_eq!(CertEnumCertificateContextProperties(first, 0), 0);
        assert_eq!(
            serialize_one(CertSerializeCertificateStoreElement, first),
            record(32, &a)
        );
        let second = CertEnumCertificatesInStore(copy, first);
        assert!(!second.is_null());
        assert_eq!(
            serialize_one(CertSerializeCertificateStoreElement, second),
            record(32, &b)
        );
        assert!(CertEnumCertificatesInStore(copy, second).is_null());
        let restored = CertEnumCRLsInStore(copy, null());
        assert!(!restored.is_null());
        assert_eq!(
            serialize_one(CertSerializeCRLStoreElement, restored),
            record(33, &crl)
        );
        assert!(CertEnumCRLsInStore(copy, restored).is_null());
        assert!(CertEnumCTLsInStore(copy, null()).is_null());
        assert_eq!(CertCloseStore(copy, 0), TRUE);
        // Corrupt only the final CRL's tag. The partially loaded store is discarded.
        output[1 + expected.len() - 2 - crl.len()] = 0x31;
        assert!(open().is_null());
        assert_eq!(crate::teb::last_error(), 0x8009_310b);
    }
}

#[test]
fn query_blob_distinguishes_raw_and_serialized_contexts_at_odd_addresses() {
    unsafe {
        let cert = cert_der("queried");
        let crl = list_der("issuer", b"260101000000Z");
        let ctl = test_vectors::CATALOG_CTL_SIGNED_DER;
        let serialize: [Serialize; 3] = [
            CertSerializeCertificateStoreElement,
            CertSerializeCRLStoreElement,
            CertSerializeCTLStoreElement,
        ];
        for (index, der, raw_kind) in [
            (0usize, cert.as_slice(), 1u32),
            (1, crl.as_slice(), 3),
            (2, ctl, 2),
        ] {
            let encoded = record(32 + index as u32, der);
            let combined = [record(11, b"preserved"), encoded.clone()].concat();
            for (kind, source, expected) in [
                (raw_kind, der, encoded.as_slice()),
                (raw_kind + 4, combined.as_slice(), combined.as_slice()),
            ] {
                let mut slots = [0xccu8; 54];
                let base = slots.as_mut_ptr().add(1);
                let input = base.cast::<CryptDataBlob>();
                input.write_unaligned(blob(source));
                let encoding = base.add(16).cast::<u32>();
                let content = base.add(20).cast::<u32>();
                let format = base.add(24).cast::<u32>();
                let store = base.add(28).cast::<*mut c_void>();
                let msg = base.add(36).cast::<*mut c_void>();
                let context = base.add(44).cast::<*mut c_void>();
                let query = |wanted| {
                    CryptQueryObject(
                        2,
                        input.cast(),
                        wanted,
                        2,
                        0,
                        encoding,
                        content,
                        format,
                        store,
                        msg,
                        context,
                    )
                };
                assert_eq!(
                    query(if kind > 4 {
                        1 << raw_kind
                    } else {
                        1 << (raw_kind + 4)
                    }),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), 0x8009_2009);
                assert!(store.read_unaligned().is_null() && context.read_unaligned().is_null());
                assert!(msg.read_unaligned().is_null());
                assert_eq!(query(u32::MAX), TRUE);
                assert_eq!(encoding.read_unaligned(), X509_ASN_ENCODING);
                assert_eq!(content.read_unaligned(), kind);
                assert_eq!(format.read_unaligned(), 1);
                assert!(msg.read_unaligned().is_null());
                let copy = store.read_unaligned();
                let ctx = context.read_unaligned();
                assert!(!copy.is_null() && !ctx.is_null());
                let entry = match index {
                    0 => CertEnumCertificatesInStore(copy, null_mut()),
                    1 => CertEnumCRLsInStore(copy, null()),
                    _ => CertEnumCTLsInStore(copy, null()),
                };
                assert_eq!(entry, ctx);
                let free = |ptr| match index {
                    0 => CertFreeCertificateContext(ptr),
                    1 => CertFreeCRLContext(ptr),
                    _ => CertFreeCTLContext(ptr),
                };
                assert_eq!(free(entry), TRUE);
                assert_eq!(CertCloseStore(copy, 0), TRUE);
                assert_eq!(serialize_one(serialize[index], ctx), expected);
                assert_eq!(free(ctx), TRUE);
                assert_eq!((slots[0], slots[53]), (0xcc, 0xcc));
            }
        }
    }
}

#[test]
fn query_object_base64_formats_and_unsigned_data_obey_content_masks() {
    unsafe {
        let base64 = |der: &[u8], flags| {
            let mut size = 0;
            assert_eq!(
                CryptBinaryToStringA(der.as_ptr(), der.len() as u32, flags, null_mut(), &mut size),
                TRUE
            );
            let mut text = vec![0; size as usize];
            assert_eq!(
                CryptBinaryToStringA(
                    der.as_ptr(),
                    der.len() as u32,
                    flags,
                    text.as_mut_ptr(),
                    &mut size
                ),
                TRUE
            );
            text
        };
        let wide = |text: &[u8]| text.iter().flat_map(|b| [*b, 0]).collect::<Vec<_>>();
        let query = |bytes: &[u8], wanted, forms, msg, format| {
            let input = blob(bytes);
            let mut content = 0;
            let status = CryptQueryObject(
                2,
                addr_of!(input).cast(),
                wanted,
                forms,
                0,
                null_mut(),
                &mut content,
                format,
                null_mut(),
                msg,
                null_mut(),
            );
            if status != FALSE {
                content
            } else {
                0
            }
        };
        let mut form = 0;
        let cert = cert_der("plain");
        for flags in [0, 1] {
            let text = base64(&cert, flags);
            assert_eq!(query(&text, 2, 2, null_mut(), &mut form), 0);
            assert_eq!(query(&text, 2, 4, null_mut(), &mut form), 1);
            assert_eq!(form, 2);
            assert_eq!(query(&wide(&text), u32::MAX, 6, null_mut(), &mut form), 0);
            assert_eq!(crate::teb::last_error(), 0x8009_2009);
        }
        let signed = base64(test_vectors::CATALOG_CTL_SIGNED_DER, 1);
        assert_eq!(query(&wide(&signed), 1 << 8, 4, null_mut(), &mut form), 8);
        assert_eq!(form, 2);
        let data = [
            0x30, 18, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 1, 0xa0, 5, 4, 3, b'a', b'b', b'c',
        ];
        let encoded = wide(&base64(&data, 1));
        for (source, format) in [(&data[..], 1), (&data[15..], 1), (&encoded[..], 2)] {
            let mut msg = null_mut();
            assert_eq!(query(source, 1 << 8, 6, &mut msg, &mut form), 0);
            assert!(msg.is_null());
            assert_eq!(query(source, 1 << 9, 6, &mut msg, &mut form), 9);
            assert_eq!(form, format);
            assert!(!msg.is_null());
            let mut payload = [0u8; 3];
            let mut length = 3;
            assert_eq!(
                CryptMsgGetParam(msg, 2, 0, payload.as_mut_ptr().cast(), &mut length),
                TRUE
            );
            assert_eq!(&payload, b"abc");
            assert_eq!(CryptMsgClose(msg), TRUE);
        }
        let mut malformed = data.to_vec();
        malformed.push(0);
        assert_eq!(query(&malformed, 1 << 9, 2, null_mut(), &mut form), 0);
        assert_eq!(query(b"abc", 1 << 9, 2, null_mut(), &mut form), 0);
    }
}

#[test]
fn update_store_copies_independent_crl_ctl_arenas_and_handles_removals() {
    unsafe {
        let target = memory_store();
        let source = memory_store();
        let crl = list_der("issuer", b"260101000000Z");
        let ctl = test_vectors::CATALOG_CTL_SIGNED_DER;
        let mut original_crl = null_mut();
        let mut original_ctl = null_mut();
        assert_eq!(
            CertAddEncodedCRLToStore(
                source,
                1,
                crl.as_ptr(),
                crl.len() as u32,
                4,
                &mut original_crl
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCTLToStore(
                source,
                BOTH,
                ctl.as_ptr(),
                ctl.len() as u32,
                4,
                &mut original_ctl
            ),
            TRUE
        );
        let tag = blob(&[1, 2, 3]);
        let ptr = std::ptr::from_ref(&tag).cast();
        assert_eq!(
            CertSetCRLContextProperty(original_crl, 0x8012, 0, ptr),
            TRUE
        );
        assert_eq!(
            CertSetCTLContextProperty(original_ctl, 0x8012, 0, ptr),
            TRUE
        );
        assert_eq!(I_CertUpdateStore(target, source, 0, 0), TRUE);
        let copy_crl = CertEnumCRLsInStore(target, null());
        let copy_ctl = CertEnumCTLsInStore(target, null());
        assert!(!copy_crl.is_null() && !copy_ctl.is_null());
        assert_ne!(original_crl, copy_crl);
        assert_ne!(original_ctl, copy_ctl);
        assert_ne!(
            std::ptr::addr_of!((*copy_crl.cast::<store::CrlContext>()).p_crl_info).read_unaligned(),
            std::ptr::addr_of!((*original_crl.cast::<store::CrlContext>()).p_crl_info)
                .read_unaligned()
        );
        assert_ne!(
            std::ptr::addr_of!((*copy_ctl.cast::<store::CtlContext>()).p_ctl_info).read_unaligned(),
            std::ptr::addr_of!((*original_ctl.cast::<store::CtlContext>()).p_ctl_info)
                .read_unaligned()
        );
        assert_eq!(
            CertSetCRLContextProperty(original_crl, 0x8012, 0, null()),
            TRUE
        );
        assert_eq!(
            CertSetCTLContextProperty(original_ctl, 0x8012, 0, null()),
            TRUE
        );
        assert_eq!(CertDeleteCRLFromStore(original_crl), TRUE);
        assert_eq!(CertDeleteCTLFromStore(original_ctl), TRUE);
        assert_eq!(I_CertUpdateStore(target, source, 0, 0), TRUE);
        assert!(CertEnumCRLsInStore(target, null()).is_null());
        assert!(CertEnumCTLsInStore(target, null()).is_null());
        for h in [source, target] {
            assert_eq!(CertCloseStore(h, 0), TRUE);
        }
        let mut buf = [0u8; 3];
        let mut n = 3;
        assert_eq!(
            CertGetCRLContextProperty(copy_crl, 0x8012, buf.as_mut_ptr().cast(), &mut n),
            TRUE
        );
        assert_eq!(buf, [1, 2, 3]);
        buf.fill(0);
        assert_eq!(
            CertGetCTLContextProperty(copy_ctl, 0x8012, buf.as_mut_ptr().cast(), &mut n),
            TRUE
        );
        assert_eq!(buf, [1, 2, 3]);
        assert_eq!(CertFreeCRLContext(copy_crl), TRUE);
        assert_eq!(CertFreeCTLContext(copy_ctl), TRUE);
    }
}

fn scoped_crl(delta: Option<u8>, authority: u8, restricted: bool) -> Vec<u8> {
    let crl = list_der("source", b"260101000000Z");
    let (root, _) = asn1::parse_der_item(&crl).unwrap();
    let (tbs, tail) = asn1::parse_der_item(root.val).unwrap();
    let mut fields = tbs.val.to_vec();
    let mut extensions = Vec::new();
    let mut push = |id, critical, data: &[u8]| {
        let mut ext = encode_der_tlv(6, &[0x55, 0x1d, id]);
        if critical {
            ext.extend_from_slice(&[1, 1, 0xff]);
        }
        ext.extend(encode_der_tlv(4, data));
        extensions.extend(encode_der_tlv(0x30, &ext));
    };
    if let Some(base) = delta {
        push(27, true, &[2, 1, base]);
    }
    if restricted {
        push(28, true, &[0x30, 3, 0x81, 1, 0xff]);
    }
    push(35, false, &[0x30, 3, 0x80, 1, authority]);
    fields.extend(encode_der_tlv(0xa0, &encode_der_tlv(0x30, &extensions)));
    encode_der_tlv(
        0x30,
        &[encode_der_tlv(0x30, &fields), tail.to_vec()].concat(),
    )
}

#[test]
fn crl_scope_and_delta_selection_keep_distinct_records_and_consume_previous() {
    unsafe {
        let handle = memory_store();
        let issuer = create(1, &cert_der("source"));
        let base = scoped_crl(None, 7, false);
        let delta = scoped_crl(Some(5), 7, false);
        let distinct = scoped_crl(None, 9, false);
        let restricted = scoped_crl(None, 7, true);
        let add = |data: &[u8]| {
            CertAddEncodedCRLToStore(handle, 1, data.as_ptr(), data.len() as u32, 1, null_mut())
        };
        for bytes in [&base, &delta, &distinct, &restricted] {
            assert_eq!(add(bytes), TRUE);
        }
        // A different base CRL number does not change a delta CRL's issuer,
        // class, authority identifier or distribution point.
        let update = scoped_crl(Some(6), 7, false);
        assert_eq!(add(&update), FALSE);
        assert_eq!(crate::teb::last_error(), EXISTS);
        let exemplar = create(2, &update);
        let same = CertFindCRLInStore(handle, 0, 0, 2, exemplar, null());
        assert_eq!(
            serialize_one(CertSerializeCRLStoreElement, same),
            record(33, &delta)
        );
        assert_eq!(CertFreeCRLContext(same), TRUE);
        assert_eq!(CertFreeCRLContext(exemplar), TRUE);
        for (selector, bytes) in [(4, &delta), (8, &base)] {
            let selected = CertFindCRLInStore(handle, 0, selector, 1, issuer, null());
            assert_eq!(
                serialize_one(CertSerializeCRLStoreElement, selected),
                record(33, bytes)
            );
            assert_eq!(CertFreeCRLContext(selected), TRUE);
        }

        let mut raw = [0xccu8; 6];
        let flags = raw.as_mut_ptr().add(1).cast::<u32>();
        flags.write_unaligned(0x300);
        let first = CertGetCRLFromStore(handle, null(), null(), flags);
        assert!(!first.is_null());
        assert_eq!(flags.read_unaligned(), 0x200);
        let second = CertGetCRLFromStore(handle, null(), first, flags);
        assert_eq!(flags.read_unaligned(), 0);
        assert!(CertDuplicateCRLContext(first).is_null());
        assert_eq!(
            serialize_one(CertSerializeCRLStoreElement, second),
            record(33, &delta)
        );
        flags.write_unaligned(0x100);
        let third = CertGetCRLFromStore(handle, issuer, second, flags);
        assert_eq!(flags.read_unaligned(), 0);
        assert_eq!(
            serialize_one(CertSerializeCRLStoreElement, third),
            record(33, &distinct)
        );
        flags.write_unaligned(0x40);
        assert!(CertGetCRLFromStore(handle, issuer, third, flags).is_null());
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert!(CertDuplicateCRLContext(third).is_null());
        assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));
        assert_eq!(CertFreeCertificateContext(issuer), TRUE);
        assert_eq!(CertCloseStore(handle, 0), TRUE);
    }
}

#[test]
fn issued_for_prefers_the_subject_issuer_before_cross_certificate_fallback() {
    unsafe {
        let handle = memory_store();
        let subject = create(
            1,
            &build_synthetic_cert(
                "leaf",
                "first",
                b"250101000000Z",
                b"270101000000Z",
                None,
                &[],
            ),
        );
        let issuer = create(
            1,
            &build_synthetic_cert(
                "first",
                "second",
                b"250101000000Z",
                b"270101000000Z",
                None,
                &[],
            ),
        );
        let first = list_der("first", b"260101000000Z");
        let second = list_der("second", b"260101000000Z");
        let pair = [subject, issuer];
        let find = || CertFindCRLInStore(handle, 0, 0, 3, pair.as_ptr().cast(), null());
        for bytes in [&second, &first] {
            assert_eq!(
                CertAddEncodedCRLToStore(
                    handle,
                    1,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    1,
                    null_mut()
                ),
                TRUE
            );
            let selected = find();
            assert_eq!(
                serialize_one(CertSerializeCRLStoreElement, selected),
                record(33, bytes)
            );
            assert_eq!(CertFreeCRLContext(selected), TRUE);
        }
        assert_eq!(CertFreeCertificateContext(subject), TRUE);
        assert_eq!(CertFreeCertificateContext(issuer), TRUE);
        assert_eq!(CertCloseStore(handle, 0), TRUE);
    }
}

// Metadata matching only. The synthetic certificate and CRL intentionally
// have different issuers, and the serial is absent from the CRL.
fn adding_distribution(der: &[u8], field: u8, id: u8, value: &[u8]) -> Vec<u8> {
    let (root, _) = asn1::parse_der_item(der).unwrap();
    let (tbs, tail) = asn1::parse_der_item(root.val).unwrap();
    let mut fields = tbs.val.to_vec();
    let mut extension = encode_der_tlv(6, &[0x55, 0x1d, id]);
    extension.extend(encode_der_tlv(4, value));
    let seq = encode_der_tlv(0x30, &encode_der_tlv(0x30, &extension));
    fields.extend(encode_der_tlv(field, &seq));
    encode_der_tlv(
        0x30,
        &[encode_der_tlv(0x30, &fields), tail.to_vec()].concat(),
    )
}

fn distribution_point(tag: u8, value: &[u8], tail: &[u8]) -> Vec<u8> {
    let mut point = encode_der_tlv(0xa0, &encode_der_tlv(0xa0, &encode_der_tlv(tag, value)));
    point.extend_from_slice(tail);
    encode_der_tlv(0x30, &point)
}

#[test]
fn distribution_selection_uses_the_list_scope_and_the_certificate_points() {
    unsafe {
        let issuer = list_der("list issuer", b"260101000000Z");
        let subject = cert_der("different issuer");
        let plain = create(2, &issuer);
        let missing = create(1, &subject);
        assert_eq!(CertIsValidCRLForCertificate(null(), plain, 0, null()), TRUE);
        assert_eq!(CertIsValidCRLForCertificate(missing, plain, 0, null()), TRUE);
        assert_eq!(CertIsValidCRLForCertificate(missing, plain, 1, null()), FALSE);
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(CertIsValidCRLForCertificate(missing, plain, 0, missing), FALSE);
        assert_eq!(CertIsValidCRLForCertificate(missing, null(), 0, null()), FALSE);
        assert_eq!(CertFreeCRLContext(plain), TRUE);

        let location = b"https://example.invalid/a.crl";
        let idp = distribution_point(0x86, location, &[0x83, 2, 0, 0x40]);
        let crl = create(2, &adding_distribution(&issuer, 0xa0, 28, &idp));
        assert_eq!(CertIsValidCRLForCertificate(missing, crl, 0, null()), FALSE);
        assert_eq!(crate::teb::last_error(), 0x8009_2009);
        assert_eq!(CertFreeCertificateContext(missing), TRUE);
        let other = distribution_point(0x86, b"https://example.invalid/b.crl", &[0x81, 2, 0, 0x40]);
        let different_reason = distribution_point(0x86, location, &[0x81, 2, 0, 0x20]);
        let padded = distribution_point(0x86, location, &[0x81, 2, 6, 0x40]);
        let matching = distribution_point(0x86, &location.to_ascii_uppercase(), &[0x81, 2, 0, 0x40]);
        for (points, expected) in [
            (other.clone(), FALSE),
            (different_reason, FALSE),
            (padded, TRUE),
            ([other, matching].concat(), TRUE),
        ] {
            let data = adding_distribution(&subject, 0xa3, 31, &encode_der_tlv(0x30, &points));
            let cert = create(1, &data);
            assert_eq!(CertIsValidCRLForCertificate(cert, crl, 0, null()), expected);
            if expected == FALSE {
                assert_eq!(crate::teb::last_error(), 0x8009_2009);
            }
            assert_eq!(CertFreeCertificateContext(cert), TRUE);
        }
        assert_eq!(CertFreeCRLContext(crl), TRUE);
    }
}

#[test]
fn distribution_selector_rejects_unsupported_and_malformed_extensions() {
    unsafe {
        let issuer = list_der("list issuer", b"260101000000Z");
        let place = name("directory");
        let matching = distribution_point(0xa4, &place, &[]);
        let points = encode_der_tlv(0x30, &matching);
        let cert = create(1, &adding_distribution(&cert_der("subject"), 0xa3, 31, &points));
        let crl = create(2, &adding_distribution(&issuer, 0xa0, 28, &matching));
        assert_eq!(CertIsValidCRLForCertificate(cert, crl, 0, null()), TRUE);

        let unsupported = distribution_point(0x82, b"example.invalid", &[]);
        let tail = encode_der_tlv(0x30, &[matching.clone(), unsupported.clone()].concat());
        let bad_cert = create(1, &adding_distribution(&cert_der("subject"), 0xa3, 31, &tail));
        assert_eq!(CertIsValidCRLForCertificate(bad_cert, crl, 0, null()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(CertFreeCertificateContext(bad_cert), TRUE);
        assert_eq!(CertFreeCRLContext(crl), TRUE);

        for bad in [
            unsupported,
            distribution_point(0xa4, &place, &[0x81, 1, 0xff]), // user certificates only
            distribution_point(0xa4, &place, &[0x82, 1, 0xff]), // CAs only
            distribution_point(0xa4, &place, &[0x84, 1, 0xff]), // indirect list
            distribution_point(0xa4, &place, &[0x85, 1, 0xff]), // attribute certificates
            distribution_point(0xa4, &place, &[0x83, 2, 0, 0x80]), // reserved reason
            distribution_point(0xa4, &place, &[0x83, 3, 0, 0, 1]), // unknown reason
            distribution_point(0xa4, &place, &[0x83, 2, 0, 0]), // no reason selected
            distribution_point(0xa4, &place, &[0x83, 2, 8, 0]), // invalid unused bits
            vec![0x30, 4, 0xa0, 2, 0xa1, 0], // relative name
            vec![0x30, 2, 0xa0], // truncated
        ] {
            let list = create(2, &adding_distribution(&issuer, 0xa0, 28, &bad));
            assert_eq!(CertIsValidCRLForCertificate(cert, list, 0, null()), FALSE);
            assert!(matches!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED | 0x8009_310b));
            assert_eq!(CertFreeCRLContext(list), TRUE);
        }
        assert_eq!(CertFreeCertificateContext(cert), TRUE);
    }
}

#[test]
fn distribution_selector_validates_unaligned_caller_provided_arrays() {
    unsafe {
        let issuing = distribution_point(0x86, b"file:local", &[]);
        let points = encode_der_tlv(0x30, &issuing);
        let mut cert_mem = [0u8; size_of::<CertInfo>() + 1];
        let cert_info = cert_mem.as_mut_ptr().add(1).cast::<CertInfo>();
        let mut crl_mem = [0u8; 97];
        let crl_info = crl_mem.as_mut_ptr().add(1);
        let mut context_bytes = [0u8; 81];
        let cert = context_bytes.as_mut_ptr().add(1).cast::<CertContext>();
        let crl = context_bytes.as_mut_ptr().add(41).cast::<store::CrlContext>();
        addr_of_mut!((*cert).dw_cert_encoding_type).write_unaligned(1);
        addr_of_mut!((*cert).p_cert_info).write_unaligned(cert_info);
        addr_of_mut!((*crl).dw_cert_encoding_type).write_unaligned(1);
        addr_of_mut!((*crl).p_crl_info).write_unaligned(crl_info.cast());
        let mut extension_bytes = [0u8; 97];
        let array = extension_bytes.as_mut_ptr().add(1);
        for (pos, oid, value) in [
            (0, c"2.5.29.31", &points),
            (32, c"2.5.29.28", &issuing),
            (64, c"2.5.29.28", &issuing),
        ] {
            array.add(pos).cast::<LPCSTR>().write_unaligned(oid.as_ptr().cast());
            array.add(pos + 16).cast::<CryptDataBlob>().write_unaligned(blob(value));
        }
        addr_of_mut!((*cert_info).c_extension).write_unaligned(1);
        addr_of_mut!((*cert_info).rg_extension).write_unaligned(array.cast());
        crl_info.add(80).cast::<u32>().write_unaligned(1);
        crl_info.add(88).cast::<*mut u8>().write_unaligned(array.add(32));
        let query = || CertIsValidCRLForCertificate(cert.cast(), crl.cast(), 0, null());
        assert_eq!(query(), TRUE);
        crl_info.add(80).cast::<u32>().write_unaligned(2);
        assert_eq!(query(), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
        crl_info.add(80).cast::<u32>().write_unaligned(u32::MAX);
        assert_eq!(query(), FALSE);
        assert_eq!(crate::teb::last_error(), 0x8009_3104);
        crl_info.add(80).cast::<u32>().write_unaligned(1);
        array.add(32).cast::<LPCSTR>().write_unaligned(null());
        assert_eq!(query(), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        crl_info.add(88).cast::<*mut u8>().write_unaligned(null_mut());
        assert_eq!(query(), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn chain_find_issuer_filters_leaves_and_consumes_previous_even_on_error() {
    unsafe {
        let store = memory_store();
        for label in ["First","Second"] {
            let bytes = cert_der(label);
            assert_eq!(CertAddEncodedCertificateToStore(store,1,bytes.as_ptr(),
                bytes.len() as u32,4,null_mut()),TRUE);
        }
        let mut raw = [0u8;73];
        let p = raw.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(72);
        let find = |flags,previous| CertFindChainInStore(store,1,flags,1,p.cast(),previous);
        assert!(find(0,null_mut()).is_null());
        assert_eq!(crate::teb::last_error(),NOT_FOUND);
        let first = find(0x4000,null_mut());
        assert!(!first.is_null());
        let second = find(0x4000,first);
        assert!(!second.is_null());
        assert!(find(0x4000,second).is_null());
        assert_eq!(crate::teb::last_error(),NOT_FOUND);
        let name = name("Second");
        let issuer = blob(&name);
        p.add(24).cast::<u32>().write_unaligned(1);
        p.add(32).cast::<*const CryptDataBlob>().write_unaligned(addr_of!(issuer));
        let mut index = u32::MAX;
        let mut element = u32::MAX;
        p.add(56).cast::<*mut u32>().write_unaligned(addr_of_mut!(index));
        p.add(64).cast::<*mut u32>().write_unaligned(addr_of_mut!(element));
        let found = find(0x4000,null_mut());
        assert!(!found.is_null());
        assert_eq!((index,element),(0,1));
        let alias = CertDuplicateCertificateChain(found);
        assert!(find(u32::MAX,found).is_null());
        assert_eq!(crate::teb::last_error(),err::ERROR_INVALID_PARAMETER);
        assert!(find(0x4000,alias).is_null());
        assert_eq!(crate::teb::last_error(),NOT_FOUND);
        assert!(find(0x4000,alias).is_null());
        assert_eq!(crate::teb::last_error(),err::ERROR_INVALID_PARAMETER);
        assert_eq!(CertCloseStore(store,0),TRUE);
    }
}
