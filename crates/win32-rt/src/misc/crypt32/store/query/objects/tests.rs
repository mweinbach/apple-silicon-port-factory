use super::*;
use crate::misc::crypt32::{
    asn1::encode_der_tlv as der, tests::test_vectors::RSA2048_CA_DER, CryptQueryObject,
};
use crate::misc::wintrust::CryptDataBlob;
use std::ffi::c_void;
use std::ptr::null_mut;

fn query(bytes: &[u8], expected: u32, format: u32) {
    let blob = CryptDataBlob {
        cb_data: bytes.len() as u32,
        pb_data: bytes.as_ptr(),
    };
    let mut encoding = 0;
    let mut content = 0;
    let mut actual_format = 0;
    let mut store = 0x55usize as *mut c_void;
    let mut message = store;
    let mut context = store;
    unsafe {
        assert_eq!(
            CryptQueryObject(
                2,
                std::ptr::from_ref(&blob).cast(),
                0x3ffe,
                6,
                0,
                &mut encoding,
                &mut content,
                &mut actual_format,
                &mut store,
                &mut message,
                &mut context
            ),
            1
        );
        assert_eq!((encoding, content, actual_format), (1, expected, format));
        assert!(store.is_null() && message.is_null() && context.is_null());
        assert_eq!(
            CryptQueryObject(
                2,
                std::ptr::from_ref(&blob).cast(),
                1 << (if expected == PAIR { REQUEST } else { PAIR }),
                6,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut()
            ),
            0
        );
    }
}

fn rejects(bytes: &[u8]) {
    unsafe {
        let blob = CryptDataBlob {
            cb_data: bytes.len() as u32,
            pb_data: bytes.as_ptr(),
        };
        assert_eq!(
            CryptQueryObject(
                2,
                std::ptr::from_ref(&blob).cast(),
                (1 << REQUEST) | (1 << PAIR),
                2,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut()
            ),
            0
        );
        assert_eq!(crate::teb::last_error(), 0x8009_2009);
    }
}

#[test]
fn certificate_pair_tags_are_explicit_ordered_and_nonempty() {
    let forward = der(0xa0, RSA2048_CA_DER);
    let reverse = der(0xa1, RSA2048_CA_DER);
    for contents in [
        forward.clone(),
        reverse.clone(),
        [forward.as_slice(), reverse.as_slice()].concat(),
    ] {
        let pair = der(0x30, &contents);
        query(&pair, PAIR, 1);
        for n in 1..pair.len() {
            assert!(classify(&pair[..n], 1 << PAIR).is_none());
        }
    }
    for bad in [
        Vec::new(),
        der(0xa0, &[0x30, 0]),
        der(0xa1, &RSA2048_CA_DER[4..]),
        der(0xa2, RSA2048_CA_DER),
        [forward.as_slice(), forward.as_slice()].concat(),
        [reverse.as_slice(), forward.as_slice()].concat(),
        der(0xa0, &[RSA2048_CA_DER, &[0]].concat()),
    ] {
        rejects(&der(0x30, &bad))
    }
    rejects(RSA2048_CA_DER);
}

// A structural test object with OID 1.2.3.4 and opaque one-byte bit
// strings. Classification must not depend on a real signature.
fn fixture(version: u8, attributes: &[u8]) -> Vec<u8> {
    let alg = [0x30, 5, 6, 3, 42, 3, 4];
    let key = der(0x30, &[alg.as_slice(), &[3, 2, 0, 0xaa]].concat());
    let info = der(
        0x30,
        &[&[2, 1, version, 0x30, 0][..], &key, attributes].concat(),
    );
    der(0x30, &[info.as_slice(), &alg, &[3, 2, 0, 0xbb]].concat())
}

#[test]
fn request_attributes_are_bounded_and_required_even_for_an_empty_set() {
    let empty = fixture(0, &[0xa0, 0]);
    query(&empty, REQUEST, 1);
    let attr = der(0x30, &[6, 3, 42, 3, 4, 0x31, 3, 2, 1, 0]);
    query(&fixture(0, &der(0xa0, &attr)), REQUEST, 1);
    rejects(&fixture(1, &[0xa0, 0]));
    rejects(&fixture(0, &[]));
    rejects(&fixture(0, &[0x31, 0]));
    rejects(&fixture(
        0,
        &der(0xa0, &der(0x30, &[6, 3, 42, 3, 4, 0x31, 0])),
    ));
    rejects(&fixture(0, &der(0xa0, &attr.repeat(1025))));
    rejects(&[empty.as_slice(), &[0]].concat());
    for n in 1..empty.len() {
        rejects(&empty[..n]);
    }
    for (at, byte) in [(15, 0x80), (17, 0x80), (20, 8), (empty.len() - 2, 1)] {
        let mut bad = empty.clone();
        bad[at] = byte;
        rejects(&bad);
    }
}

#[test]
fn request_pem_labels_in_ascii_and_utf16() {
    for label in ["CERTIFICATE REQUEST", "NEW CERTIFICATE REQUEST"] {
        let pem = format!("-----BEGIN {label}-----\nMCEwFAIBADAAMAswBQYDKgMEAwIAqqAAMAUGAyoDBAMCALs=\n-----END {label}-----\n");
        query(pem.as_bytes(), REQUEST, 2);
        let wide = pem
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        query(&wide, REQUEST, 2);
    }
}
