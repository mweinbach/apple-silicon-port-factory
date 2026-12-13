//! Cases adapted from Wine 12.0-rc2 dlls/wintrust/tests/{asn,softpub}.c.
//! Copyright 2007, 2010 Juan Lang, 2010 Andrey Turkin, 2016 Mark Jansen.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::teb::{last_error, set_last_error};
use std::ptr::{null, null_mut};

type Encode = unsafe extern "win64" fn(u32, *const u8, *const c_void, *mut u8, *mut u32) -> i32;
type Decode =
    unsafe extern "win64" fn(u32, *const u8, *const u8, u32, u32, *mut c_void, *mut u32) -> i32;

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn set_word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn pointer(bytes: &[u8], at: usize) -> *const u8 {
    usize::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as *const u8
}

fn set_pointer(bytes: &mut [u8], at: usize, value: &[u8]) {
    bytes[at..at + 8].copy_from_slice(&(value.as_ptr() as usize).to_le_bytes());
}

// Size query, undersized buffer with untouched guards, then a successful
// write. Use odd guest addresses for both output and the in/out DWORD.
fn exercise(call: impl Fn(*mut u8, *mut u32) -> i32) -> Vec<u8> {
    let mut len = [0x55; 6];
    let size = len[1..].as_mut_ptr().cast();
    set_last_error(0x1234);
    assert_eq!(call(null_mut(), size), 1);
    assert_eq!(last_error(), 0x1234);
    let needed = word(&len, 1);
    let mut dest = vec![0x55; needed as usize + 2];
    let out = dest[1..].as_mut_ptr();
    set_word(&mut len, 1, needed - 1);
    assert_eq!(call(out, size), 0);
    assert_eq!(last_error(), err::ERROR_MORE_DATA);
    assert_eq!(word(&len, 1), needed);
    assert!(dest.iter().all(|&byte| byte == 0x55));
    assert_eq!(call(out, size), 1);
    assert_eq!(word(&len, 1), needed);
    assert_eq!([len[0], len[5], dest[0], dest[dest.len() - 1]], [0x55; 4]);
    dest
}

fn encoded(f: Encode, src: &[u8]) -> Vec<u8> {
    let data = exercise(|dst, size| unsafe { f(1, null(), src.as_ptr().cast(), dst, size) });
    data[1..data.len() - 1].to_vec()
}

fn decoded(f: Decode, src: &[u8], flags: u32) -> Vec<u8> {
    exercise(|dst, size| unsafe {
        f(
            1,
            null(),
            src.as_ptr(),
            src.len() as u32,
            flags,
            dst.cast(),
            size,
        )
    })
}

fn malformed(f: Decode, der: &[u8], error: u32) {
    let mut dest = [0x55; 128];
    let mut size = dest.len() as u32;
    set_last_error(0x1234);
    unsafe {
        assert_eq!(
            f(
                1,
                null(),
                der.as_ptr(),
                der.len() as u32,
                0,
                dest.as_mut_ptr().cast(),
                &mut size
            ),
            0
        );
    }
    assert_eq!(last_error(), error);
    assert_eq!(dest, [0x55; 128]);
}

#[test]
fn provider_registry_win64_signatures_size_and_null_contract() {
    // Stem, encoder, decoder, expected DER for the empty form, decoded size.
    let cases: &[(&str, Encode, Decode, &[u8], usize)] = &[
        (
            "CatMemberInfo",
            WVTAsn1CatMemberInfoEncode,
            WVTAsn1CatMemberInfoDecode,
            &[0x30, 5, 0x1e, 0, 2, 1, 0],
            24,
        ),
        (
            "CatNameValue",
            WVTAsn1CatNameValueEncode,
            WVTAsn1CatNameValueDecode,
            &[0x30, 7, 0x1e, 0, 2, 1, 0, 4, 0],
            40,
        ),
        (
            "SpcFinancialCriteriaInfo",
            WVTAsn1SpcFinancialCriteriaInfoEncode,
            WVTAsn1SpcFinancialCriteriaInfoDecode,
            &[0x30, 6, 1, 1, 0, 1, 1, 0],
            8,
        ),
        (
            "SpcIndirectDataContent",
            WVTAsn1SpcIndirectDataContentEncode,
            WVTAsn1SpcIndirectDataContentDecode,
            &[0x30, 12, 0x30, 2, 6, 0, 0x30, 6, 0x30, 2, 6, 0, 4, 0],
            80,
        ),
        (
            "SpcLink",
            WVTAsn1SpcLinkEncode,
            WVTAsn1SpcLinkDecode,
            &[0x80, 0],
            42,
        ),
        (
            "SpcMinimalCriteriaInfo",
            WVTAsn1SpcMinimalCriteriaInfoEncode,
            WVTAsn1SpcMinimalCriteriaInfoDecode,
            &[1, 1, 0],
            4,
        ),
        (
            "SpcPeImageData",
            WVTAsn1SpcPeImageDataEncode,
            WVTAsn1SpcPeImageDataDecode,
            &[0x30, 0],
            32,
        ),
        (
            "SpcSigInfo",
            WVTAsn1SpcSigInfoEncode,
            WVTAsn1SpcSigInfoDecode,
            &[
                0x30, 36, 2, 1, 0, 4, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1, 0,
                2, 1, 0, 2, 1, 0, 2, 1, 0, 2, 1, 0,
            ],
            40,
        ),
        (
            "SpcSpAgencyInfo",
            WVTAsn1SpcSpAgencyInfoEncode,
            WVTAsn1SpcSpAgencyInfoDecode,
            &[0x30, 0],
            32,
        ),
        (
            "SpcSpOpusInfo",
            WVTAsn1SpcSpOpusInfoEncode,
            WVTAsn1SpcSpOpusInfoDecode,
            &[0x30, 0],
            24,
        ),
        (
            "SpcStatementType",
            WVTAsn1SpcStatementTypeEncode,
            WVTAsn1SpcStatementTypeDecode,
            &[0x30, 0],
            16,
        ),
    ];
    // The typed table checks each definition. Exercise the registry entries
    // themselves since equivalent functions can have separate code addresses.
    for &(name, _, _, der, expected) in cases {
        let encoder = crate::lookup("wintrust.dll", &format!("WVTAsn1{name}Encode")).unwrap();
        let decoder = crate::lookup("wintrust.dll", &format!("WVTAsn1{name}Decode")).unwrap();
        let enc: Encode = unsafe { std::mem::transmute(encoder) };
        let dec: Decode = unsafe { std::mem::transmute(decoder) };
        let mut object = [0u8; 65];
        if name == "SpcLink" {
            object[1] = URL as u8;
        }
        assert_eq!(encoded(enc, &object[1..]), der);
        let bytes = decoded(dec, der, 0);
        assert_eq!(bytes.len(), expected + 2);
        if name == "SpcIndirectDataContent" {
            assert_eq!(pointer(&bytes, 1), bytes[65..].as_ptr());
            assert_eq!(pointer(&bytes, 25), bytes[73..].as_ptr());
            assert_eq!([bytes[65], bytes[73]], [0, 0]);
        } else if matches!(name, "SpcSpOpusInfo" | "SpcPeImageData") {
            assert!(bytes[1..=expected].iter().all(|&b| b == 0));
        }
        unsafe {
            let mut n = 42;
            assert_eq!(enc(1, null(), null(), null_mut(), &mut n), 0);
            assert_eq!(last_error(), ACCESS_VIOLATION);
            assert_eq!(
                enc(1, null(), object.as_ptr().cast(), null_mut(), null_mut()),
                0
            );
            assert_eq!(last_error(), ACCESS_VIOLATION);
            assert_eq!(dec(1, null(), null(), 2, 0, null_mut(), &mut n), 0);
            assert_eq!(last_error(), ACCESS_VIOLATION);
            assert_eq!(
                dec(
                    1,
                    null(),
                    der.as_ptr(),
                    der.len() as u32,
                    0,
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!(last_error(), ACCESS_VIOLATION);
        }
    }
}

#[test]
fn financial_criteria_canonical_booleans_and_structural_errors() {
    let enc = WVTAsn1SpcFinancialCriteriaInfoEncode;
    let dec = WVTAsn1SpcFinancialCriteriaInfoDecode;
    assert_eq!(encoded(enc, &[0xff; 8]), [0x30, 6, 1, 1, 0xff, 1, 1, 0xff]);
    let bytes = decoded(dec, &[0x30, 6, 1, 1, 3, 1, 1, 0], 0);
    assert_eq!((word(&bytes, 1), word(&bytes, 5)), (1, 0));
    for (der, error) in [
        (&[0x31, 0][..], CRYPT_E_ASN1_BADTAG),
        (&[0x30, 0x80], CRYPT_E_ASN1_CORRUPT),
        (&[0x30, 0x85], CRYPT_E_ASN1_LARGE),
        (&[0x30, 8, 1, 1], CRYPT_E_ASN1_EOD),
        (&[0x30, 3, 1, 1, 0], CRYPT_E_ASN1_CORRUPT),
        (&[0x30, 6, 2, 1, 0, 1, 1, 0], CRYPT_E_ASN1_BADTAG),
        (&[0x30, 5, 1, 0, 1, 1, 0], CRYPT_E_ASN1_CORRUPT),
        (&[0x30, 7, 1, 1, 0, 1, 1, 0, 1], CRYPT_E_ASN1_CORRUPT),
    ] {
        malformed(dec, der, error);
    }
}

#[test]
fn minimal_criteria_canonical_boolean_and_structural_errors() {
    let enc = WVTAsn1SpcMinimalCriteriaInfoEncode;
    let dec = WVTAsn1SpcMinimalCriteriaInfoDecode;
    assert_eq!(encoded(enc, &[0, 0, 0, 0]), [1, 1, 0]);
    assert_eq!(encoded(enc, &[1, 0, 0, 0]), [1, 1, 0xff]);
    assert_eq!(encoded(enc, &[0x2a, 0, 0, 0]), [1, 1, 0xff]);
    assert_eq!(encoded(enc, &[0xff; 4]), [1, 1, 0xff]);
    assert_eq!(word(&decoded(dec, &[1, 1, 0], 0), 1), 0);
    assert_eq!(word(&decoded(dec, &[1, 1, 1], 0), 1), 1);
    assert_eq!(word(&decoded(dec, &[1, 1, 0xff], 0), 1), 1);
    for (der, error) in [
        (&[][..], CRYPT_E_ASN1_CORRUPT),
        (&[2, 1, 0], CRYPT_E_ASN1_BADTAG),
        (&[0x30, 3, 1, 1, 0], CRYPT_E_ASN1_BADTAG),
        (&[1, 0], CRYPT_E_ASN1_CORRUPT),
        (&[1, 1], CRYPT_E_ASN1_EOD),
        (&[1, 2, 0, 0], CRYPT_E_ASN1_CORRUPT),
        (&[1, 1, 0, 0], CRYPT_E_ASN1_CORRUPT),
        (&[1, 0x80], CRYPT_E_ASN1_CORRUPT),
        (&[1, 0x85], CRYPT_E_ASN1_LARGE),
    ] {
        malformed(dec, der, error);
    }
}

#[test]
fn catalog_bmp_signed_integers_and_no_copy_blob() {
    let tag = [9, b'f', 0, b'o', 0, b'o', 0, 0, 0];
    let value = [1, 2, 3, 4];
    let mut storage = [0u8; 33];
    let info = &mut storage[1..];
    set_pointer(info, 0, &tag[1..]);
    for (version, integer) in [
        (127, &[0x7f][..]),
        (128, &[0, 0x80]),
        (-1, &[0xff]),
        (-128, &[0x80]),
        (-129, &[0xff, 0x7f]),
    ] {
        set_word(info, 8, version as u32);
        let der = encoded(WVTAsn1CatMemberInfoEncode, info);
        assert_eq!(&der[2..11], &[0x1e, 6, 0, b'f', 0, b'o', 0, b'o', 2]);
        assert_eq!(&der[12..], integer);
        let out = decoded(WVTAsn1CatMemberInfoDecode, &der, 0);
        assert_eq!(pointer(&out, 1), out[17..].as_ptr());
        assert_eq!(&out[17..25], &tag[1..]);
        assert_eq!(word(&out, 9), version as u32);
    }

    set_word(info, 8, 0xf00d_d00d);
    set_word(info, 16, 4);
    set_pointer(info, 24, &value);
    let der = encoded(WVTAsn1CatNameValueEncode, info);
    assert_eq!(
        &der[10..],
        &[2, 4, 0xf0, 0x0d, 0xd0, 0x0d, 4, 4, 1, 2, 3, 4]
    );
    for flags in [0, CRYPT_DECODE_NOCOPY_FLAG] {
        let out = decoded(WVTAsn1CatNameValueDecode, &der, flags);
        let data = &out[1..out.len() - 1];
        assert_eq!(word(data, 8), 0xf00d_d00d);
        assert_eq!(word(data, 16), 4);
        assert_eq!(&data[32..40], &tag[1..]);
        if flags == 0 {
            assert_eq!(data.len(), 48);
            assert_eq!(pointer(data, 24), data[40..].as_ptr());
            assert_eq!(&data[40..44], &value);
        } else {
            assert_eq!(data.len(), 40);
            assert_eq!(pointer(data, 24), der[18..].as_ptr());
        }
    }
    malformed(
        WVTAsn1CatMemberInfoDecode,
        &[0x30, 9, 0x1e, 0, 2, 5, 0, 0, 0, 0, 0],
        CRYPT_E_ASN1_LARGE,
    );
}

#[test]
fn catalog_long_lengths_size_probe_and_overflow() {
    let mut object = [0u8; 32];
    let enc = WVTAsn1CatNameValueEncode;
    let mut n = 0;
    set_word(&mut object, 16, 256);
    unsafe {
        assert_eq!(
            enc(
                1,
                2221 as *const u8,
                object.as_ptr().cast(),
                null_mut(),
                &mut n
            ),
            1
        );
        assert_eq!(n, 269);
        let mut dst = [0x55; 269];
        assert_eq!(
            enc(1, null(), object.as_ptr().cast(), dst.as_mut_ptr(), &mut n),
            0
        );
        assert_eq!(last_error(), ACCESS_VIOLATION);
        assert_eq!(dst, [0x55; 269]);
        set_word(&mut object, 16, u32::MAX);
        assert_eq!(
            enc(1, null(), object.as_ptr().cast(), null_mut(), &mut n),
            0
        );
        assert_eq!(last_error(), CRYPT_E_ASN1_LARGE);
    }
    let payload = [0x8a; 256];
    set_word(&mut object, 16, 256);
    set_pointer(&mut object, 24, &payload);
    let der = encoded(enc, &object);
    assert_eq!(
        &der[..13],
        &[0x30, 0x82, 1, 9, 0x1e, 0, 2, 1, 0, 4, 0x82, 1, 0]
    );
    assert_eq!(&der[13..], &payload);
    let out = decoded(WVTAsn1CatNameValueDecode, &der, 0);
    assert_eq!(&out[41..297], &payload);
}

#[test]
fn link_choices_character_errors_and_moniker_ownership() {
    let mut storage = [0u8; 41];
    let link = &mut storage[1..];
    let enc = WVTAsn1SpcLinkEncode;
    let dec = WVTAsn1SpcLinkDecode;
    let name = [9, 0x6f, 0x22, 0x5b, 0x57, 0, 0];
    let mut size = 88;
    unsafe {
        assert_eq!(
            enc(1, null(), link.as_ptr().cast(), null_mut(), &mut size),
            0
        );
        assert_eq!(last_error(), E_INVALIDARG as u32);
        set_word(link, 0, URL);
        set_pointer(link, 8, &name[1..]);
        assert_eq!(
            enc(1, null(), link.as_ptr().cast(), null_mut(), &mut size),
            0
        );
        assert_eq!(last_error(), CRYPT_E_INVALID_IA5_STRING);
        assert_eq!(size, 0);
    }
    set_word(link, 0, FILE);
    let der = encoded(enc, link);
    assert_eq!(der, [0xa2, 6, 0x80, 4, 0x22, 0x6f, 0x57, 0x5b]);
    let out = decoded(dec, &der, 0);
    assert_eq!(word(&out, 1), FILE);
    assert_eq!(pointer(&out, 9), out[41..].as_ptr());
    assert_eq!(&out[41..47], &name[1..]);

    let value = [0xba, 0xad, 0xf0, 0x0d];
    set_word(link, 0, MONIKER);
    link[8..24].fill(0xea);
    set_word(link, 24, 4);
    set_pointer(link, 32, &value);
    let mut der = encoded(enc, link);
    assert_eq!(&der[..4], &[0xa1, 24, 4, 16]);
    assert_eq!(&der[4..20], &[0xea; 16]);
    assert_eq!(&der[20..], &[4, 4, 0xba, 0xad, 0xf0, 0x0d]);
    let out = decoded(dec, &der, CRYPT_DECODE_NOCOPY_FLAG);
    assert_eq!(word(&out, 1), MONIKER);
    assert_eq!(&out[9..25], &[0xea; 16]);
    assert_eq!(word(&out, 25), 4);
    assert_eq!(pointer(&out, 33), out[41..].as_ptr());
    assert_eq!(&out[41..45], &value);
    der[3] = 17;
    malformed(dec, &der, CRYPT_E_BAD_ENCODE);
    malformed(dec, &[0xa2, 3, 0x80, 1, 0], CRYPT_E_ASN1_CORRUPT);
    malformed(dec, &[0xa2, 2, 4, 0], CRYPT_E_ASN1_BADTAG);
    malformed(dec, &[0x81, 0], CRYPT_E_ASN1_BADTAG);
}

#[test]
fn image_bit_masks_and_nested_file_preserve_input_and_alignment() {
    let flags = [0xff];
    let mut image = [0u8; 32];
    let mut link = [0u8; 40];
    set_word(&mut link, 0, FILE);
    set_word(&mut image, 0, 1);
    set_pointer(&mut image, 8, &flags);
    set_word(&mut image, 16, 3);
    set_pointer(&mut image, 24, &link);
    let enc = WVTAsn1SpcPeImageDataEncode;
    let dec = WVTAsn1SpcPeImageDataDecode;
    let mut der = encoded(enc, &image);
    assert_eq!(der, [0x30, 10, 3, 2, 3, 0xf8, 0xa0, 4, 0xa2, 2, 0x80, 0]);
    der[5] = 0xff;
    for flag in [0, CRYPT_DECODE_NOCOPY_FLAG] {
        let out = decoded(dec, &der, flag);
        let data = &out[1..out.len() - 1];
        assert_eq!(word(data, 0), 1);
        assert_eq!(word(data, 16), 3);
        let file_offset = if flag == 0 {
            assert_eq!(pointer(data, 8), data[32..].as_ptr());
            assert_eq!(data[32], 0xf8);
            40
        } else {
            assert_eq!(pointer(data, 8), der[5..].as_ptr());
            32
        };
        assert_eq!(der[5], 0xff);
        assert_eq!(data.len(), file_offset + 48);
        assert_eq!(pointer(data, 24), data[file_offset..].as_ptr());
        assert_eq!(word(data, file_offset), FILE);
        assert_eq!(
            pointer(data, file_offset + 8),
            data[file_offset + 40..].as_ptr()
        );
        assert_eq!(&data[file_offset + 40..file_offset + 42], &[0, 0]);
    }
    malformed(dec, &[0x30, 2, 3, 0], CRYPT_E_ASN1_CORRUPT);
    malformed(dec, &[0x30, 4, 3, 2, 8, 0], CRYPT_E_ASN1_CORRUPT);
    malformed(dec, &[0x30, 4, 0xa0, 2, 0x80, 4], CRYPT_E_ASN1_EOD);
}

#[test]
fn opus_program_with_both_links_and_publisher_only() {
    let mut src = [0u8; 24];
    let name = [b'A', 0, 0, 0];
    let url = [b'i', 0, b'd', 0, 0, 0];
    let mut more = [0u8; 40];
    let mut publisher = [0u8; 40];
    set_word(&mut more, 0, URL);
    set_pointer(&mut more, 8, &url);
    set_word(&mut publisher, 0, FILE);
    set_pointer(&mut publisher, 8, &name);
    set_pointer(&mut src, 0, &name);
    set_pointer(&mut src, 8, &more);
    set_pointer(&mut src, 16, &publisher);
    let enc = WVTAsn1SpcSpOpusInfoEncode;
    let dec = WVTAsn1SpcSpOpusInfoDecode;
    let der = encoded(enc, &src);
    assert_eq!(
        der,
        [
            0x30, 20, 0xa0, 4, 0x80, 2, 0, b'A', 0xa1, 4, 0x80, 2, b'i', b'd', 0xa2, 6, 0xa2, 4,
            0x80, 2, 0, b'A',
        ]
    );
    let out = decoded(dec, &der, 0);
    let data = &out[1..out.len() - 1];
    assert_eq!(data.len(), 128);
    for (field, offset) in [(0, 24), (8, 32), (16, 80), (40, 72), (88, 120)] {
        assert_eq!(pointer(data, field), data[offset..].as_ptr());
    }
    assert_eq!(&data[24..28], &name);
    assert_eq!(word(data, 32), URL);
    assert_eq!(&data[72..78], &url);
    assert_eq!(word(data, 80), FILE);
    assert_eq!(&data[120..124], &name);
    assert_eq!(encoded(enc, data), der);

    src[..16].fill(0);
    let out = decoded(dec, &encoded(enc, &src), 0);
    assert_eq!(&out[1..17], &[0; 16]);
    assert_eq!(pointer(&out, 17), out[25..].as_ptr());
}

#[test]
fn indirect_data_default_parameter_raw_values_and_aliases() {
    let data_oid = b"1.3.6.1.4.1.311.2.1.15\0";
    let alg_oid = b"1.3.14.3.2.26\0";
    let digest = [1, 2, 3, 4];
    let mut value = [0u8; 64];
    set_pointer(&mut value, 0, data_oid);
    set_word(&mut value, 8, 2);
    set_pointer(&mut value, 16, &[0x30, 0]);
    set_pointer(&mut value, 24, alg_oid);
    set_word(&mut value, 48, 4);
    set_pointer(&mut value, 56, &digest);
    let enc = WVTAsn1SpcIndirectDataContentEncode;
    let dec = WVTAsn1SpcIndirectDataContentDecode;
    let der = encoded(enc, &value);
    assert_eq!(
        der,
        [
            0x30, 35, 0x30, 14, 6, 10, 0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 15, 0x30, 0, 0x30, 17,
            0x30, 9, 6, 5, 0x2b, 14, 3, 2, 26, 5, 0, 4, 4, 1, 2, 3, 4,
        ]
    );
    for flags in [0, CRYPT_DECODE_NOCOPY_FLAG] {
        let out = decoded(dec, &der, flags);
        let data = &out[1..out.len() - 1];
        let alg_at = if flags == 0 { 96 } else { 88 };
        assert_eq!(pointer(data, 0), data[64..].as_ptr());
        assert_eq!(&data[64..64 + data_oid.len()], data_oid);
        assert_eq!(pointer(data, 24), data[alg_at..].as_ptr());
        assert_eq!(&data[alg_at..alg_at + alg_oid.len()], alg_oid);
        for (field, copied, raw, len) in [(8, 88, 16, 2), (32, 112, 29, 2), (48, 120, 33, 4)] {
            assert_eq!(word(data, field), len);
            if flags == 0 {
                assert_eq!(pointer(data, field + 8), data[copied..].as_ptr());
                assert_eq!(
                    &data[copied..copied + len as usize],
                    &der[raw..raw + len as usize]
                );
            } else {
                assert_eq!(pointer(data, field + 8), der[raw..].as_ptr());
            }
        }
        assert_eq!(encoded(enc, data), der);
    }
    // Raw algorithm parameters are copied as supplied on encode. They must
    // actually be a complete ASN.1 value for decode to succeed.
    set_word(&mut value, 32, 4);
    set_pointer(&mut value, 40, b"test");
    let malformed_params = encoded(enc, &value);
    assert_eq!(&malformed_params[29..33], b"test");
    malformed(dec, &malformed_params, CRYPT_E_ASN1_EOD);
    set_pointer(&mut value, 0, b"1.bad\0");
    let mut n = 0;
    unsafe {
        assert_eq!(enc(1, null(), value.as_ptr().cast(), null_mut(), &mut n), 0);
        assert_eq!(last_error(), CRYPT_E_ASN1_ERROR);
    }
}

#[test]
fn statement_type_packed_key_purpose_array() {
    let individual = b"1.3.6.1.4.1.311.2.1.21\0";
    let commercial = b"1.3.6.1.4.1.311.2.1.22\0";
    let mut table = [0u8; 17];
    set_pointer(&mut table, 1, individual);
    set_pointer(&mut table, 9, commercial);
    let mut object = [0u8; 16];
    set_pointer(&mut object, 8, &table[1..]);
    let enc = WVTAsn1SpcStatementTypeEncode;
    let dec = WVTAsn1SpcStatementTypeDecode;
    set_word(&mut object, 0, 1);
    // The statement value inside the SET in Wine's softpub.c fixture.
    let single = [0x30, 12, 6, 10, 0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 21];
    assert_eq!(encoded(enc, &object), single);
    set_word(&mut object, 0, 2);
    let der = encoded(enc, &object);
    assert_eq!(&der[..2], &[0x30, 24]);
    assert_eq!(&der[2..14], &single[2..]);
    assert_eq!(&der[14..25], &single[2..13]);
    assert_eq!(der[25], 22);
    let out = decoded(dec, &der, CRYPT_DECODE_NOCOPY_FLAG);
    let data = &out[1..out.len() - 1];
    assert_eq!(word(data, 0), 2);
    assert_eq!(pointer(data, 8), data[16..].as_ptr());
    assert_eq!(pointer(data, 16), data[32..].as_ptr());
    assert_eq!(pointer(data, 24), data[32 + individual.len()..].as_ptr());
    assert_eq!(&data[32..32 + individual.len()], individual);
    assert_eq!(&data[32 + individual.len()..], commercial);
    assert_eq!(encoded(enc, data), der);
    malformed(dec, &[0x30, 3, 4, 1, 1], CRYPT_E_ASN1_BADTAG);
    malformed(dec, &[0x30, 3, 6, 1, 0x81], CRYPT_E_ASN1_CORRUPT);
    set_word(&mut object, 0, u32::MAX);
    let mut n = 0;
    unsafe {
        assert_eq!(
            enc(1, null(), object.as_ptr().cast(), null_mut(), &mut n),
            0
        );
        assert_eq!(last_error(), CRYPT_E_ASN1_LARGE);
    }
}

#[test]
fn sip_metadata_keeps_inline_guid_and_five_integers() {
    let encode = WVTAsn1SpcSigInfoEncode;
    let decode = WVTAsn1SpcSigInfoDecode;
    let mut object = [0u8; 41];
    let data = &mut object[1..];
    set_word(data, 0, 1);
    for (i, byte) in data[4..20].iter_mut().enumerate() {
        *byte = (i as u8) * 17;
    }
    let mut der = vec![
        0x30, 36, 2, 1, 1, 4, 16, 0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa,
        0xbb, 0xcc, 0xdd, 0xee, 0xff, 2, 1, 0, 2, 1, 0, 2, 1, 0, 2, 1, 0, 2, 1, 0,
    ];
    assert_eq!(encoded(encode, data), der);
    assert_eq!(&decoded(decode, &der, 0)[1..41], data);
    for (i, value) in [1, 0x7f, 0x80, 0x1234, 0x123456].into_iter().enumerate() {
        set_word(data, 20 + i * 4, value);
    }
    der[1] = 40;
    der.truncate(23);
    der.extend_from_slice(&[
        2, 1, 1, 2, 1, 0x7f, 2, 2, 0, 0x80, 2, 2, 0x12, 0x34, 2, 3, 0x12, 0x34, 0x56,
    ]);
    assert_eq!(encoded(encode, data), der);
    let out = decoded(decode, &der, CRYPT_DECODE_NOCOPY_FLAG);
    assert_eq!(&out[1..out.len() - 1], data);
    malformed(decode, &der[..der.len() - 1], CRYPT_E_ASN1_EOD);
    der[6] = 15;
    malformed(decode, &der, CRYPT_E_BAD_ENCODE);
    der[5] = 6;
    malformed(decode, &der, CRYPT_E_ASN1_BADTAG);
}

#[test]
fn sip_metadata_requires_minimal_der_integers() {
    let encode = WVTAsn1SpcSigInfoEncode;
    let decode = WVTAsn1SpcSigInfoDecode;
    let mut data = [0u8; 40];
    for (value, contents) in [
        (0x80, &[0, 0x80][..]),
        (0xffff_ff7f, &[0xff, 0x7f]),
        (0x8000_0000, &[0x80, 0, 0, 0]),
    ] {
        set_word(&mut data, 0, value);
        let der = encoded(encode, &data);
        assert_eq!(&der[4..4 + contents.len()], contents);
        assert_eq!(&decoded(decode, &der, 0)[1..41], &data);
    }
    for bad in [&[][..], &[0, 0x7f], &[0xff, 0x80]] {
        let mut der = encoded(encode, &[0; 40]);
        der.truncate(36); // keep the tag of the last reserved INTEGER
        der.push(bad.len() as u8);
        der.extend_from_slice(bad);
        der[1] = (der.len() - 2) as u8;
        malformed(decode, &der, CRYPT_E_ASN1_CORRUPT);
    }
    // Preserve Wine's distinct integer reader for catalog metadata.
    let member = decoded(WVTAsn1CatMemberInfoDecode, &[0x30, 4, 0x1e, 0, 2, 0], 0);
    assert_eq!(word(&member, 9), 0);
}

#[test]
fn agency_links_display_and_implicit_logo_fields() {
    let encode = WVTAsn1SpcSpAgencyInfoEncode;
    let decode = WVTAsn1SpcSpAgencyInfoDecode;
    let terms = b"t\0e\0r\0m\0s\0\0\0";
    let note = b"N\0o\0t\0e\0\0\0";
    let icon = b"i\0c\0o\0\0\0";
    let file = b"r\0e\0f\0\0\0";
    let mut policy = [0u8; 40];
    let mut image_link = [0u8; 40];
    let mut logo_link = [0u8; 40];
    set_word(&mut policy, 0, URL);
    set_pointer(&mut policy, 8, terms);
    set_word(&mut image_link, 0, URL);
    set_pointer(&mut image_link, 8, icon);
    set_word(&mut logo_link, 0, FILE);
    set_pointer(&mut logo_link, 8, file);
    let mut image_bytes = [0u8; 73];
    let image = &mut image_bytes[1..];
    set_pointer(image, 0, &image_link);
    let blobs: [&[u8]; 4] = [
        &[0x44, 0x55],
        &[0xfa],
        &[0xf0, 0x12, 0x34],
        &[0, 1, 2, 3, 4],
    ];
    for (i, bytes) in blobs.iter().enumerate() {
        set_word(image, 8 + 16 * i, bytes.len() as u32);
        set_pointer(image, 16 + 16 * i, bytes);
    }
    let mut object = [0u8; 33];
    let input = &mut object[1..];
    set_pointer(input, 0, &policy);
    set_pointer(input, 8, note);
    set_pointer(input, 16, image);
    set_pointer(input, 24, &logo_link);
    // OpenSSL ASN1_generate_nconf with EXPLICIT link and display tags,
    // IMPLICIT [2] on the logo SEQUENCE, IMPLICIT tags on its octet strings.
    let der = [
        0x30, 61, 0xa0, 7, 0x80, 5, b't', b'e', b'r', b'm', b's', 0xa1, 10, 0x80, 8, 0, b'N', 0,
        b'o', 0, b't', 0, b'e', 0xa2, 26, 0xa0, 5, 0x80, 3, b'i', b'c', b'o', 0x81, 2, 0x44, 0x55,
        0x82, 1, 0xfa, 0x83, 3, 0xf0, 0x12, 0x34, 0x84, 5, 0, 1, 2, 3, 4, 0xa3, 10, 0xa2, 8, 0x80,
        6, 0, b'r', 0, b'e', 0, b'f',
    ];
    assert_eq!(encoded(encode, input), der);
    for flags in [0, CRYPT_DECODE_NOCOPY_FLAG] {
        let result = decoded(decode, &der, flags);
        let data = &result[1..result.len() - 1];
        let last_link = if flags == 0 { 256 } else { 224 };
        assert_eq!(data.len(), last_link + 48);
        for (field, offset) in [
            (0, 32),
            (40, 72),
            (8, 88),
            (16, 104),
            (104, 176),
            (184, 216),
            (24, last_link),
            (last_link + 8, last_link + 40),
        ] {
            assert_eq!(pointer(data, field), data[offset..].as_ptr());
        }
        assert_eq!(&data[72..84], terms);
        assert_eq!(&data[88..98], note);
        assert_eq!(&data[216..224], icon);
        assert_eq!(&data[last_link + 40..], file);
        assert_eq!(word(data, 32), URL);
        assert_eq!(word(data, 176), URL);
        assert_eq!(word(data, last_link), FILE);
        for (i, bytes) in blobs.iter().enumerate() {
            let field = 104 + 8 + 16 * i;
            assert_eq!(word(data, field) as usize, bytes.len());
            if flags == 0 {
                let start = 224 + 8 * i;
                assert_eq!(pointer(data, field + 8), data[start..].as_ptr());
                assert_eq!(&data[start..start + bytes.len()], *bytes);
            } else {
                assert_eq!(
                    pointer(data, field + 8),
                    der[[34, 38, 41, 46][i]..].as_ptr()
                );
            }
        }
        assert_eq!(encoded(encode, data), der);
    }
}

#[test]
fn agency_missing_image_data_and_overflow_leave_output_untouched() {
    let encode = WVTAsn1SpcSpAgencyInfoEncode;
    let mut image = [0u8; IMAGE_SIZE];
    let mut agency = [0u8; 32];
    set_pointer(&mut agency, 16, &image);
    let src = agency.as_ptr().cast();
    let mut output = [0x55; 8];
    let mut size = 0;
    unsafe {
        set_word(&mut image, 56, 1);
        assert_eq!(encode(1, null(), src, null_mut(), &mut size), 1);
        assert_eq!(size, 7);
        assert_eq!(encode(1, null(), src, output.as_mut_ptr(), &mut size), 0);
        assert_eq!(last_error(), ACCESS_VIOLATION);
        set_word(&mut image, 56, u32::MAX);
        assert_eq!(encode(1, null(), src, output.as_mut_ptr(), &mut size), 0);
        assert_eq!(last_error(), CRYPT_E_ASN1_LARGE);
    }
    assert_eq!(output, [0x55; 8]);
}

#[test]
fn agency_absent_fields_and_bad_explicit_wrappers() {
    let encode = WVTAsn1SpcSpAgencyInfoEncode;
    let decode = WVTAsn1SpcSpAgencyInfoDecode;
    for raw in [
        &[0x30, 0][..],
        &[0x30, 2, 0xa2, 0],
        &[0x30, 4, 0xa2, 2, 0x81, 0],
        &[0x30, 4, 0xa1, 2, 0x80, 0],
        &[0x30, 4, 0xa3, 2, 0x80, 0],
        &[0x30, 5, 0xa2, 3, 0x84, 1, 0xff],
    ] {
        let result = decoded(decode, raw, 0);
        assert_eq!(encoded(encode, &result[1..]), raw);
    }
    let ascii = decoded(decode, &[0x30, 6, 0xa1, 4, 0x81, 2, b'O', b'K'], 0);
    assert_eq!(&ascii[33..39], b"O\0K\0\0\0");
    assert_eq!(
        encoded(encode, &ascii[1..]),
        [0x30, 8, 0xa1, 6, 0x80, 4, 0, b'O', 0, b'K']
    );
    malformed(decode, &[0x30, 4, 0xa2, 2, 0x30, 0], CRYPT_E_ASN1_CORRUPT);
    malformed(decode, &[0x30, 4, 0xa2, 2, 0xa1, 0], CRYPT_E_ASN1_CORRUPT);
    malformed(decode, &[0x30, 4, 0xa2, 2, 0x84, 1], CRYPT_E_ASN1_EOD);
    malformed(
        decode,
        &[0x30, 6, 0xa2, 4, 0x81, 0, 0x81, 0],
        CRYPT_E_ASN1_CORRUPT,
    );
    malformed(decode, &[0x30, 4, 0xa1, 2, 0x1e, 0], CRYPT_E_ASN1_BADTAG);
    malformed(
        decode,
        &[0x30, 5, 0xa1, 3, 0x80, 1, 0],
        CRYPT_E_ASN1_CORRUPT,
    );
    malformed(
        decode,
        &[0x30, 5, 0xa1, 3, 0x81, 1, 0xff],
        CRYPT_E_ASN1_CORRUPT,
    );
}
