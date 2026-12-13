//! MakeCat fixture and cases adapted from Wine 12.0-rc2 dlls/wintrust/tests/crypt.c.
//! Copyright 2007 Paul Vriens and 2008 Hans Leidekker for CodeWeavers.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use std::ptr::{null, read_unaligned};

const TEST_CATALOG: &[u8] = &[
    0x30, 0x82, 0x01, 0xbc, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02, 0xa0,
    0x82, 0x01, 0xad, 0x30, 0x82, 0x01, 0xa9, 0x02, 0x01, 0x01, 0x31, 0x00, 0x30, 0x82, 0x01, 0x9e,
    0x06, 0x09, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0a, 0x01, 0xa0, 0x82, 0x01, 0x8f, 0x30,
    0x82, 0x01, 0x8b, 0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0c, 0x01,
    0x01, 0x04, 0x10, 0xfa, 0x55, 0x2c, 0xc2, 0xf6, 0xcc, 0xdd, 0x11, 0x2a, 0x9c, 0x00, 0x14, 0x22,
    0xec, 0x8f, 0x3b, 0x17, 0x0d, 0x30, 0x38, 0x31, 0x32, 0x31, 0x38, 0x31, 0x31, 0x32, 0x36, 0x34,
    0x38, 0x5a, 0x30, 0x0e, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0c, 0x01, 0x02,
    0x05, 0x00, 0x30, 0x81, 0xdd, 0x30, 0x81, 0xda, 0x04, 0x0e, 0x68, 0x00, 0x61, 0x00, 0x73, 0x00,
    0x68, 0x00, 0x6d, 0x00, 0x65, 0x00, 0x00, 0x00, 0x31, 0x81, 0xc7, 0x30, 0x61, 0x06, 0x0a, 0x2b,
    0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x04, 0x31, 0x53, 0x30, 0x51, 0x30, 0x2c, 0x06,
    0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x19, 0xa2, 0x1e, 0x80, 0x1c, 0x00,
    0x3c, 0x00, 0x3c, 0x00, 0x3c, 0x00, 0x4f, 0x00, 0x62, 0x00, 0x73, 0x00, 0x6f, 0x00, 0x6c, 0x00,
    0x65, 0x00, 0x74, 0x00, 0x65, 0x00, 0x3e, 0x00, 0x3e, 0x00, 0x3e, 0x30, 0x21, 0x30, 0x09, 0x06,
    0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14, 0xed, 0xd6, 0x9c, 0x9c, 0xb2, 0xfc,
    0xaa, 0x03, 0xe8, 0xd3, 0x20, 0xf6, 0xab, 0x28, 0xc3, 0xff, 0xbd, 0x07, 0x36, 0xf5, 0x30, 0x62,
    0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0c, 0x02, 0x02, 0x31, 0x54, 0x30, 0x52,
    0x1e, 0x4c, 0x00, 0x7b, 0x00, 0x44, 0x00, 0x45, 0x00, 0x33, 0x00, 0x35, 0x00, 0x31, 0x00, 0x41,
    0x00, 0x34, 0x00, 0x32, 0x00, 0x2d, 0x00, 0x38, 0x00, 0x45, 0x00, 0x35, 0x00, 0x39, 0x00, 0x2d,
    0x00, 0x31, 0x00, 0x31, 0x00, 0x44, 0x00, 0x30, 0x00, 0x2d, 0x00, 0x38, 0x00, 0x43, 0x00, 0x34,
    0x00, 0x37, 0x00, 0x2d, 0x00, 0x30, 0x00, 0x30, 0x00, 0x43, 0x00, 0x30, 0x00, 0x34, 0x00, 0x46,
    0x00, 0x43, 0x00, 0x32, 0x00, 0x39, 0x00, 0x35, 0x00, 0x45, 0x00, 0x45, 0x00, 0x7d, 0x02, 0x02,
    0x02, 0x00, 0xa0, 0x6a, 0x30, 0x68, 0x30, 0x32, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82,
    0x37, 0x0c, 0x02, 0x01, 0x04, 0x24, 0x30, 0x22, 0x1e, 0x0a, 0x00, 0x61, 0x00, 0x74, 0x00, 0x74,
    0x00, 0x72, 0x00, 0x32, 0x02, 0x04, 0x10, 0x01, 0x00, 0x01, 0x04, 0x0e, 0x76, 0x00, 0x61, 0x00,
    0x6c, 0x00, 0x75, 0x00, 0x65, 0x00, 0x32, 0x00, 0x00, 0x00, 0x30, 0x32, 0x06, 0x0a, 0x2b, 0x06,
    0x01, 0x04, 0x01, 0x82, 0x37, 0x0c, 0x02, 0x01, 0x04, 0x24, 0x30, 0x22, 0x1e, 0x0a, 0x00, 0x61,
    0x00, 0x74, 0x00, 0x74, 0x00, 0x72, 0x00, 0x31, 0x02, 0x04, 0x10, 0x01, 0x00, 0x01, 0x04, 0x0e,
    0x76, 0x00, 0x61, 0x00, 0x6c, 0x00, 0x75, 0x00, 0x65, 0x00, 0x31, 0x00, 0x00, 0x00, 0x31, 0x00,
];

fn registered(bytes: &[u8]) -> HANDLE {
    CATALOGS.insert(Catalog::parse(bytes).unwrap()) as HANDLE
}

// Put the first WCHAR at an odd guest address.
fn unaligned(text: &str) -> Vec<u8> {
    let mut bytes = vec![0x55];
    for ch in text.encode_utf16().chain([0]) {
        bytes.extend_from_slice(&ch.to_le_bytes());
    }
    bytes
}

unsafe fn field<T: Copy>(p: *mut c_void, offset: usize) -> T {
    read_unaligned(p.cast::<u8>().add(offset).cast::<T>())
}

unsafe fn check_blob(p: *mut c_void, offset: usize, expected: &[u8]) {
    assert_eq!(field::<u32>(p, offset) as usize, expected.len());
    let ptr = field::<*const u8>(p, offset + 8);
    assert_eq!(std::slice::from_raw_parts(ptr, expected.len()), expected);
}

#[test]
fn registered_abi_and_unsupported_open_boundaries() {
    type Open = unsafe extern "win64" fn(*const u16, u32, usize, u32, u32) -> HANDLE;
    type Close = unsafe extern "win64" fn(HANDLE) -> i32;
    type Next = unsafe extern "win64" fn(HANDLE, *mut c_void) -> *mut c_void;
    type Get = unsafe extern "win64" fn(HANDLE, *const u16) -> *mut c_void;
    type NextAttr = unsafe extern "win64" fn(HANDLE, *mut c_void, *mut c_void) -> *mut c_void;
    type GetAttr = unsafe extern "win64" fn(HANDLE, *mut c_void, *const u16) -> *mut c_void;
    type Identify = unsafe extern "win64" fn(HANDLE, *const u16) -> i32;
    for dll in ["wintrust.dll", "mscat32.dll"] {
        macro_rules! load {
            ($name:ident, $ty:ty) => {{
                let _: $ty = $name;
                let entry = crate::lookup(dll, stringify!($name)).unwrap();
                unsafe { std::mem::transmute::<*const (), $ty>(entry) }
            }};
        }
        let identify = load!(IsCatalogFile, Identify);
        let open = load!(CryptCATOpen, Open);
        let close = load!(CryptCATClose, Close);
        let next = load!(CryptCATEnumerateMember, Next);
        let get = load!(CryptCATGetMemberInfo, Get);
        let next_cat_attr = load!(CryptCATEnumerateCatAttr, Next);
        let get_cat_attr = load!(CryptCATGetCatAttrInfo, Get);
        let next_attr = load!(CryptCATEnumerateAttr, NextAttr);
        let get_attr = load!(CryptCATGetAttrInfo, GetAttr);
        let h = registered(TEST_CATALOG);
        let member = unaligned("hashme");
        let name = unaligned("attr2");
        unsafe {
            assert_eq!(identify(null_mut(), null()), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(open(null(), 4, 0, 0, 0), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let m = next(h, null_mut());
            assert!(!m.is_null());
            assert_eq!(get(h, member.as_ptr().add(1).cast()), m);
            let a = next_cat_attr(h, null_mut());
            assert!(!a.is_null());
            assert_eq!(get_cat_attr(h, name.as_ptr().add(1).cast()), a);
            assert!(next_attr(h, m, null_mut()).is_null());
            assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
            assert!(get_attr(h, m, name.as_ptr().add(1).cast()).is_null());
            assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
            assert_eq!(close(h), 1);
            assert_eq!(close(h), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
    unsafe {
        let local = unaligned(r"C:\catalog.cat");
        let path = local.as_ptr().add(1).cast();
        for flags in [3, 5, 6, 0x10004, 0x10000004, 0x40000000] {
            assert_eq!(CryptCATOpen(path, flags, 0, 0, 0), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        }
        for (provider, version, encoding) in [(1, 0, 0), (0, 0x300, 0), (0, 0, 3)] {
            assert_eq!(
                CryptCATOpen(path, 4, provider, version, encoding),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        }
        for rejected in [
            "",
            r"\\server\share\item.cat",
            "//server/share/catalog.cat",
            r"\\.\NUL",
            r"\\?\C:\file.cat",
            "/dir/file.cat",
            r"Z:\file.cat",
            r"..\a.cat",
            r"C:\sub\..\a.cat",
            r"C:\a.cat:stream",
            r"C:\NUL.cat",
            r"C:\AUX",
            r"C:\prn .cat",
            r"C:\LPT9.cat",
            r"C:\com1.test.cat",
            r"C:\sub\.. \file.cat",
            r"C:\bad|name.cat",
            r"%TEMP%\a.cat",
        ] {
            let name = unaligned(rejected);
            assert_eq!(
                CryptCATOpen(name.as_ptr().add(1).cast(), 4, 0, 0, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_NAME, "{rejected}");
        }
    }
}

#[test]
fn makecat_search_uses_the_complete_indirect_digest() {
    let catalog = Catalog::parse(TEST_CATALOG).unwrap();
    let hash = &TEST_CATALOG[218..238];
    assert!(catalog.has_digest(hash));
    assert!(!catalog.has_digest(&TEST_CATALOG[122..136])); // reference tag
    assert!(!catalog.has_digest(&hash[..19]));
    let mut changed = hash.to_vec();
    changed[19] ^= 1;
    assert!(!catalog.has_digest(&changed));
}

#[test]
fn makecat_member_and_catalog_attribute_bytes() {
    let h = registered(TEST_CATALOG);
    unsafe {
        let m = CryptCATEnumerateMember(h, null_mut());
        assert!(!m.is_null());
        assert_eq!(field::<u32>(m, 0), 104);
        for offset in [4, 44, 76, 92] {
            assert_eq!(field::<u32>(m, offset), 0);
        }
        assert_eq!(guest_wide_string(field(m, 8)).unwrap(), "hashme");
        assert_eq!(field::<usize>(m, 16), 0);
        assert_eq!(
            field::<[u8; 16]>(m, 24),
            [
                0x42, 0x1a, 0x35, 0xde, 0x59, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2,
                0x95, 0xee
            ]
        );
        assert_eq!(field::<u32>(m, 40), 0);
        assert_eq!(field::<u32>(m, 56), 0x200);
        assert_eq!(field::<u32>(m, 60), 0);
        assert_eq!(field::<usize>(m, 64), 0);
        check_blob(m, 72, &TEST_CATALOG[155..238]);
        check_blob(m, 88, &TEST_CATALOG[254..338]);
        let indirect = field::<*mut c_void>(m, 48);
        assert!(!indirect.is_null());
        assert_eq!(
            std::ffi::CStr::from_ptr(field(indirect, 0)).to_bytes(),
            b"1.3.6.1.4.1.311.2.1.25"
        );
        assert_eq!(
            std::ffi::CStr::from_ptr(field(indirect, 24)).to_bytes(),
            b"1.3.14.3.2.26"
        );
        check_blob(indirect, 32, &[5, 0]);
        check_blob(indirect, 48, &TEST_CATALOG[218..238]);
        let tag = unaligned("HASHME");
        assert_eq!(CryptCATGetMemberInfo(h, tag.as_ptr().add(1).cast()), m);
        assert!(CryptCATEnumerateAttr(h, m, null_mut()).is_null());
        assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
        assert!(CryptCATEnumerateMember(h, m).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

        let mut previous = null_mut();
        for suffix in ["2", "1"] {
            let attr = CryptCATEnumerateCatAttr(h, previous);
            assert!(!attr.is_null());
            assert_eq!(field::<u32>(attr, 0), 40);
            assert_eq!(field::<u32>(attr, 4), 0);
            assert_eq!(field::<u32>(attr, 36), 0);
            let name = format!("attr{suffix}");
            assert_eq!(guest_wide_string(field(attr, 8)).unwrap(), name);
            assert_eq!(field::<u32>(attr, 16), 0x1001_0001);
            assert_eq!(field::<u32>(attr, 20), 14);
            assert_eq!(
                guest_wide_string(field(attr, 24)).unwrap(),
                format!("value{suffix}")
            );
            let key = unaligned(&name);
            assert_eq!(CryptCATGetCatAttrInfo(h, key.as_ptr().add(1).cast()), attr);
            assert!(CryptCATGetAttrInfo(h, m, key.as_ptr().add(1).cast()).is_null());
            previous = attr;
        }
        assert!(CryptCATEnumerateCatAttr(h, previous).is_null());
        assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
        assert_eq!(CryptCATClose(h), 1);
    }
}

#[test]
fn cursors_are_owned_by_their_catalog_and_do_not_follow_guest_fields() {
    let h = registered(TEST_CATALOG);
    let other = registered(TEST_CATALOG);
    unsafe {
        let m = CryptCATEnumerateMember(h, null_mut());
        let a = CryptCATEnumerateCatAttr(h, null_mut());
        assert!(!m.is_null() && !a.is_null());
        assert!(CryptCATEnumerateMember(other, m).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(CryptCATEnumerateCatAttr(other, a).is_null());
        assert!(CryptCATEnumerateAttr(other, m, null_mut()).is_null());
        assert!(CryptCATEnumerateAttr(h, null_mut(), null_mut()).is_null());
        assert!(CryptCATEnumerateMember(h, a).is_null());
        assert!(CryptCATEnumerateMember(h, 1usize as *mut c_void).is_null());
        assert!(CryptCATGetMemberInfo(h, null()).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        let missing = unaligned("missing");
        assert!(CryptCATGetMemberInfo(h, missing.as_ptr().add(1).cast()).is_null());
        assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
        // Cursors and ownership must survive a guest scribbling on its view.
        m.cast::<u8>()
            .add(60)
            .cast::<u32>()
            .write_unaligned(u32::MAX);
        m.cast::<u8>().add(8).cast::<usize>().write_unaligned(1);
        a.cast::<u8>().add(24).cast::<usize>().write_unaligned(1);
        let name = unaligned("hashme");
        assert_eq!(CryptCATGetMemberInfo(h, name.as_ptr().add(1).cast()), m);
        assert!(!CryptCATEnumerateCatAttr(h, a).is_null());
        assert_eq!(CryptCATClose(h), 1);
        assert_eq!(CryptCATClose(h), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(CryptCATEnumerateMember(h, null_mut()).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(CryptCATClose(other), 1);
        for invalid in [null_mut(), INVALID_HANDLE_VALUE] {
            assert_eq!(CryptCATClose(invalid), 0);
            assert!(CryptCATEnumerateCatAttr(invalid, null_mut()).is_null());
            assert!(CryptCATGetCatAttrInfo(invalid, null()).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}

fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let data = parts.concat();
    let mut result = match data.len() {
        0..128 => vec![tag, data.len() as u8],
        128..256 => vec![tag, 0x81, data.len() as u8],
        _ => vec![tag, 0x82, (data.len() >> 8) as u8, data.len() as u8],
    };
    result.extend(data);
    result
}

#[test]
fn multiple_members_reverse_order_binary_tag_and_owned_attribute() {
    // Reuse the real fixture's encoded member and attribute in a second
    // entry with its digest as subjectIdentifier and a member-local attribute.
    let extra = tlv(
        0x30,
        &[
            &tlv(6, &[OID_NAME_VALUE]),
            &tlv(0x31, &[&TEST_CATALOG[358..394]]),
        ],
    );
    let row = tlv(
        0x30,
        &[
            &TEST_CATALOG[216..238],
            &tlv(0x31, &[&TEST_CATALOG[139..338], &extra]),
        ],
    );
    let rows = tlv(0x30, &[&TEST_CATALOG[117..338], &row]);
    let ctl = tlv(0x30, &[&TEST_CATALOG[51..114], &rows]);
    let content = tlv(0x30, &[&tlv(6, &[OID_CTL]), &tlv(0xa0, &[&ctl])]);
    let signed = tlv(0x30, &[&[2, 1, 1, 0x31, 0], &content, &[0x31, 0]]);
    let der = tlv(0x30, &[&tlv(6, &[OID_SIGNED_DATA]), &tlv(0xa0, &[&signed])]);
    let h = registered(&der);
    drop(der);
    unsafe {
        let first = CryptCATEnumerateMember(h, null_mut());
        let second = CryptCATEnumerateMember(h, first);
        assert!(!first.is_null() && !second.is_null() && first != second);
        assert_eq!(
            guest_wide_string(field(first, 8)).unwrap(),
            "EDD69C9CB2FCAA03E8D320F6AB28C3FFBD0736F5"
        );
        assert_eq!(field::<u32>(first, 60), 0);
        assert_eq!(guest_wide_string(field(second, 8)).unwrap(), "hashme");
        assert_eq!(field::<u32>(second, 60), 1);
        assert!(CryptCATEnumerateMember(h, second).is_null());
        let a = CryptCATEnumerateAttr(h, first, null_mut());
        assert!(!a.is_null());
        assert_eq!(guest_wide_string(field(a, 8)).unwrap(), "attr2");
        let name = unaligned("attr2");
        let key = name.as_ptr().add(1).cast();
        assert_eq!(CryptCATGetAttrInfo(h, first, key), a);
        assert!(CryptCATGetAttrInfo(h, second, key).is_null());
        assert!(CryptCATGetCatAttrInfo(h, key).is_null());
        assert!(CryptCATEnumerateAttr(h, second, a).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(CryptCATEnumerateAttr(h, first, a).is_null());
        assert_eq!(last_error(), CRYPT_E_NOT_FOUND);
        assert_eq!(CryptCATClose(h), 1);
    }
}

#[test]
fn malformed_ctls_and_missing_mandatory_fields() {
    use crate::misc::crypt32::tests::test_vectors::CATALOG_CTL_SIGNED_DER;
    for len in 0..TEST_CATALOG.len() {
        assert!(
            Catalog::parse(&TEST_CATALOG[..len]).is_err(),
            "prefix {len}"
        );
    }
    for (index, value) in [
        (0, 0x31),
        (14, 1),
        (42, 2),
        (64, 2),
        (85, 0xff),
        (111, 0x80),
        (118, 0xff),
        (154, 0xff),
        (217, 0xff),
        (259, b'x'),
        (359, 0xff),
        (447, 1),
    ] {
        let mut bad = TEST_CATALOG.to_vec();
        bad[index] = value;
        assert!(Catalog::parse(&bad).is_err(), "index {index}");
    }
    let mut trailing = TEST_CATALOG.to_vec();
    trailing.push(0);
    assert!(Catalog::parse(&trailing).is_err());
    // Keep every enclosing length valid while varying a version INTEGER.
    for (envelope, list, valid) in [
        (&[1][..], &[0][..], true),
        (&[0, 1], &[0], false),
        (&[1], &[], false),
        (&[1], &[0, 0], false),
    ] {
        let ctl = tlv(0x30, &[&tlv(2, &[list]), &TEST_CATALOG[51..446]]);
        let content = tlv(0x30, &[&tlv(6, &[OID_CTL]), &tlv(0xa0, &[&ctl])]);
        let signed = tlv(
            0x30,
            &[&tlv(2, &[envelope]), &[0x31, 0], &content, &[0x31, 0]],
        );
        let der = tlv(0x30, &[&tlv(6, &[OID_SIGNED_DATA]), &tlv(0xa0, &[&signed])]);
        assert_eq!(Catalog::parse(&der).is_ok(), valid);
    }
    // This independent CMS OCTET STRING fixture has an indirect-data
    // attribute but no CAT_MEMBERINFO. Enumeration must not invent a GUID.
    let h = registered(CATALOG_CTL_SIGNED_DER);
    unsafe {
        assert!(CryptCATEnumerateMember(h, null_mut()).is_null());
        assert_eq!(last_error(), CRYPT_E_ATTRIBUTES_MISSING);
        assert_eq!(CryptCATClose(h), 1);
    }
}

#[test]
fn catalog_detection_distinguishes_ctl_and_other_asn1() {
    use crate::misc::crypt32::tests::test_vectors::CATALOG_CTL_SIGNED_DER;
    assert_eq!(catalog_format(TEST_CATALOG), Ok(true));
    assert_eq!(catalog_format(CATALOG_CTL_SIGNED_DER), Ok(true));
    assert_eq!(catalog_format(b"MZ00"), Ok(false));
    assert_eq!(catalog_format(b"MSCF"), Ok(false));
    assert_eq!(
        catalog_format(&[0x30, 2, 5, 0]),
        Err(super::super::TRUST_E_SUBJECT_FORM_UNKNOWN as u32)
    );
    assert_eq!(
        catalog_format(&TEST_CATALOG[..128]),
        Err(super::super::TRUST_E_SUBJECT_FORM_UNKNOWN as u32)
    );
    assert_eq!(
        catalog_format(&[0x30, 0]),
        Err(err::ERROR_INVALID_PARAMETER)
    );
    unsafe {
        assert_eq!(IsCatalogFile(null_mut(), null()), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(IsCatalogFile(INVALID_HANDLE_VALUE, null()), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        let name = unaligned(r"\\server\share\x.cat");
        assert_eq!(IsCatalogFile(null_mut(), name.as_ptr().add(1).cast()), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_NAME);
    }
}

#[test]
fn unsigned_edited_store_has_stable_ownership_and_round_trips() {
    let flags = 0x1001_0001;
    let template = registered(TEST_CATALOG);
    let catalog = Catalog::empty(0x100).bind(r"C:\test.cat".into(), 1, 0);
    let handle = CATALOGS.insert(catalog) as HANDLE;
    let name = unaligned("hashme");
    let label = unaligned("purpose");
    let filename = unaligned("data.tmp");
    unsafe {
        let store = CryptCATStoreFromHandle(handle);
        assert!(!store.is_null());
        assert_eq!(field::<u32>(store, 0), 64);
        assert_eq!(field::<u32>(store, 4), 0x100);
        assert_eq!(field::<u32>(store, 24), 0x10001);
        assert_eq!(guest_wide_string(field(store, 8)).unwrap(), r"C:\test.cat");
        assert_eq!(CryptCATHandleFromStore(store), handle);
        assert_eq!(
            CryptCATHandleFromStore(store.cast::<u8>().add(1).cast()),
            INVALID_HANDLE_VALUE
        );
        let source = CryptCATEnumerateMember(template, null_mut());
        let subject = field::<[u8; 16]>(source, 24);
        let tag = name.as_ptr().add(1).cast();
        let filename = filename.as_ptr().add(1).cast();
        let label = label.as_ptr().add(1).cast();
        let input = field::<*const u8>(source, 48);
        let member =
            CryptCATPutMemberInfo(handle, filename, tag, subject.as_ptr(), 0x200, 64, input);
        assert!(!member.is_null(), "error {:#x}", last_error());
        assert_eq!(guest_wide_string(field(member, 16)).unwrap(), "data.tmp");
        assert_eq!(field::<u32>(member, 56), 0x200);
        assert_eq!(CryptCATGetMemberInfo(handle, tag), member);
        assert!(
            CryptCATPutMemberInfo(handle, filename, tag, subject.as_ptr(), 0x100, 64, input)
                .is_null()
        );
        assert_eq!(last_error(), 0x8009_2005);
        assert!(CryptCATPutAttrInfo(handle, source, label, flags, 3, b"one".as_ptr()).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        let old = CryptCATPutAttrInfo(handle, member, label, flags, 3, b"one".as_ptr());
        assert!(!old.is_null());
        assert!(CryptCATPutAttrInfo(handle, member, label, flags, 3, b"two".as_ptr()).is_null());
        assert_eq!(last_error(), 0x8009_2005);
        let new = CryptCATPutAttrInfo(handle, member, label, flags | 0x40000, 3, b"two".as_ptr());
        assert!(!new.is_null() && new != old);
        assert_eq!(CryptCATEnumerateAttr(handle, member, null_mut()), new);
        assert!(CryptCATEnumerateAttr(handle, member, old).is_null());
        let root = CryptCATPutCatAttrInfo(handle, label, flags, 4, b"root".as_ptr());
        assert!(!root.is_null());
        assert_eq!(CryptCATGetCatAttrInfo(handle, label), root);
        // Poison public fields. An opaque guest pointer cannot affect either
        // serialization or the ownership used when closing the catalog.
        member
            .cast::<u8>()
            .add(80)
            .cast::<usize>()
            .write_unaligned(1);
        root.cast::<u8>().add(24).cast::<usize>().write_unaligned(2);
        let wire = CATALOGS
            .with(handle as usize, encode::unsigned)
            .unwrap()
            .unwrap();
        assert!(catalog_format(&wire).unwrap());
        let reopened = registered(&wire);
        let member = CryptCATGetMemberInfo(reopened, tag);
        assert!(!member.is_null());
        assert_eq!(field::<usize>(member, 16), 0);
        let attr = CryptCATGetAttrInfo(reopened, member, label);
        let root = CryptCATGetCatAttrInfo(reopened, label);
        assert!(!attr.is_null() && !root.is_null());
        assert_eq!(field::<u32>(attr, 16), flags);
        assert_eq!(
            std::slice::from_raw_parts(field::<*const u8>(attr, 24), 3),
            b"two"
        );
        assert_eq!(
            std::slice::from_raw_parts(field::<*const u8>(root, 24), 4),
            b"root"
        );
        assert_eq!(CryptCATClose(template), 1);
        assert_eq!(CryptCATClose(reopened), 1);
        assert_eq!(CryptCATClose(handle), 1);
        assert_eq!(CryptCATHandleFromStore(store), INVALID_HANDLE_VALUE);
        assert_eq!(CryptCATPersistStore(handle), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn signed_or_incomplete_catalog_is_not_rewritten_by_unsigned_encoder() {
    let mut parsed = Catalog::parse(TEST_CATALOG).unwrap();
    assert!(parsed.unsigned);
    let wire = encode::unsigned(&parsed).unwrap();
    let reloaded = Catalog::parse(&wire).unwrap();
    assert!(reloaded.has_digest(&TEST_CATALOG[218..238]));
    assert_eq!(reloaded.attributes.len(), 2);
    parsed.unsigned = false;
    assert_eq!(encode::unsigned(&parsed), Err(err::ERROR_NOT_SUPPORTED));
    parsed.unsigned = true;
    parsed.members[0] = None;
    assert_eq!(encode::unsigned(&parsed), Err(CRYPT_E_ATTRIBUTES_MISSING));
    assert!(encode::member("test", &[0; 16], 0x200, &[0x30, 0]).is_err());
}
