//! Cases and plain-file hash vectors adapted from Wine 12.0-rc2
//! dlls/wintrust/tests/crypt.c. Copyright 2007 Paul Vriens,
//! 2008 Hans Leidekker for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use std::ptr::{null, read_unaligned};

fn odd_string(value: &str) -> Vec<u8> {
    let mut bytes = vec![0xcc];
    bytes.extend(value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    bytes
}

#[test]
fn admin_abi_context_algorithms_and_lifetimes() {
    type Acquire = unsafe extern "win64" fn(*mut HANDLE, *const u8, u32) -> i32;
    type Acquire2 =
        unsafe extern "win64" fn(*mut HANDLE, *const u8, *const u16, *const c_void, u32) -> i32;
    type Hash = unsafe extern "win64" fn(HANDLE, *mut u32, *mut u8, u32) -> i32;
    type Hash2 = unsafe extern "win64" fn(HANDLE, HANDLE, *mut u32, *mut u8, u32) -> i32;
    type Next = unsafe extern "win64" fn(HANDLE, *const u8, u32, u32, *mut HANDLE) -> HANDLE;
    type Release = unsafe extern "win64" fn(HANDLE, u32) -> i32;
    type Resolve = unsafe extern "win64" fn(HANDLE, *const u16, *mut c_void, u32) -> i32;
    type Info = unsafe extern "win64" fn(HANDLE, *mut c_void, u32) -> i32;
    macro_rules! api {
        ($name:ident, $signature:ty) => {{
            let _: $signature = $name;
            let entry = crate::lookup("wintrust.dll", stringify!($name)).unwrap();
            unsafe { std::mem::transmute::<*const (), $signature>(entry) }
        }};
    }
    let acquire = api!(CryptCATAdminAcquireContext, Acquire);
    let acquire2 = api!(CryptCATAdminAcquireContext2, Acquire2);
    let release = api!(CryptCATAdminReleaseContext, Release);
    let calc = api!(CryptCATAdminCalcHashFromFileHandle, Hash);
    let calc2 = api!(CryptCATAdminCalcHashFromFileHandle2, Hash2);
    let resolve = api!(CryptCATAdminResolveCatalogPath, Resolve);
    let info = api!(CryptCATCatalogInfoFromContext, Info);
    let release_info = api!(CryptCATAdminReleaseCatalogContext, Info);
    let next = api!(CryptCATAdminEnumCatalogFromHash, Next);
    let mut storage = [0x55u8; 10];
    unsafe {
        let slot = storage.as_mut_ptr().add(1).cast();
        assert_eq!(calc(null_mut(), null_mut(), null_mut(), 0), 0);
        assert_eq!(resolve(null_mut(), null(), null_mut(), 0), 0);
        assert_eq!(info(null_mut(), null_mut(), 0), 0);
        assert_eq!(release_info(null_mut(), null_mut(), 0), 0);
        assert!(next(null_mut(), null(), 0, 0, null_mut()).is_null());
        assert_eq!(acquire(null_mut(), null(), 0), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(acquire(slot, null(), 1), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(
            acquire2(slot, null(), null(), storage.as_ptr().cast(), 0),
            0
        );
        assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        let invalid = odd_string("Unsupported");
        assert_eq!(
            acquire2(slot, null(), invalid.as_ptr().add(1).cast(), null(), 0),
            0
        );
        assert_eq!(last_error(), NTE_BAD_ALGID);
        assert_eq!(storage, [0x55; 10]);

        for (name, expected) in [("SHA1", Digest::Sha1), ("SHA256", Digest::Sha256)] {
            let algorithm = odd_string(name);
            let name = algorithm.as_ptr().add(1).cast();
            assert_eq!(acquire2(slot, null(), name, null(), 0), 1);
            let owner = read_unaligned(slot);
            assert_eq!(ADMINS.with(owner as usize, |c| c.algorithm), Some(expected));
            assert_eq!((storage[0], storage[9]), (0x55, 0x55));
            assert_eq!(calc2(owner, null_mut(), null_mut(), null_mut(), 0), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(release(owner, 1), 0);
            assert_eq!(release(owner, 0), 1);
            assert_eq!(release(owner, 0), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}

#[test]
fn resolve_subsystem_path_and_exact_info_capacity() {
    let mut context = null_mut();
    let mut buf = [0x55; INFO_SIZE as usize + 2];
    let mut key = [0u8; 17];
    key[1..].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    let mut name = odd_string("example.cat");
    unsafe {
        let out = buf.as_mut_ptr().add(1).cast();
        let raw = name.as_mut_ptr().add(1).cast();
        assert_eq!(
            CryptCATAdminAcquireContext(&mut context, key.as_ptr().add(1), 0),
            1
        );
        assert_eq!(CryptCATAdminResolveCatalogPath(context, raw, out, 0), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(buf.iter().all(|&b| b == 0x55));
        buf[1..5].copy_from_slice(&INFO_SIZE.to_le_bytes());
        let expected =
            r"C:\Windows\system32\catroot\{04030201-0605-0807-090a-0b0c0d0e0f10}\example.cat";
        assert_eq!(CryptCATAdminResolveCatalogPath(context, raw, out, 0), 1);
        assert_eq!(
            guest_wide_string(buf.as_ptr().add(5).cast()).unwrap(),
            expected
        );
        assert_eq!(buf[0], 0x55);
        assert!(buf[5 + (expected.len() + 1) * 2..]
            .iter()
            .all(|&b| b == 0x55));
        for bad in [
            "",
            ".",
            "..",
            r"..\f.cat",
            "C:drive.cat",
            "NUL.cat",
            "a*.cat",
            "%TMP%",
        ] {
            let name = odd_string(bad);
            assert_eq!(
                CryptCATAdminResolveCatalogPath(context, name.as_ptr().add(1).cast(), out, 0),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
        }
        let name = odd_string(&"x".repeat(260));
        assert_eq!(
            CryptCATAdminResolveCatalogPath(context, name.as_ptr().add(1).cast(), out, 0),
            0
        );
        assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(
            guest_wide_string(buf.as_ptr().add(5).cast()).unwrap(),
            expected
        );
        assert_eq!(CryptCATAdminReleaseContext(context, 0), 1);
    }
}

#[test]
fn catalog_search_checks_owner_hash_and_releases_results() {
    let mut first = null_mut();
    let mut other = null_mut();
    let mut out = [0x55u8; INFO_SIZE as usize + 2];
    out[1..5].copy_from_slice(&INFO_SIZE.to_le_bytes());
    let hash = [0x72; 20];
    let mismatch = [0; 20];
    unsafe {
        assert_eq!(CryptCATAdminAcquireContext(&mut first, null(), 0), 1);
        assert_eq!(CryptCATAdminAcquireContext(&mut other, null(), 0), 1);
        let dir = ADMINS.get_cloned(first as usize).unwrap().directory;
        assert_eq!(
            dir,
            r"C:\Windows\system32\catroot\{127d0a1d-4ef2-11d1-8608-00c04fc295ee}"
        );
        let file = format!(r"{dir}\item.cat");
        let make = || {
            INFOS.insert(CatalogInfo {
                owner: first as usize,
                hash: hash.to_vec(),
                paths: vec![file.clone()].into(),
                index: 0,
            }) as HANDLE
        };
        let mut info = make();
        let ptr = out.as_mut_ptr().add(1).cast();
        assert_eq!(CryptCATCatalogInfoFromContext(first, ptr, 0), 0);
        assert_eq!(CryptCATCatalogInfoFromContext(info, ptr, 1), 0);
        assert_eq!(CryptCATCatalogInfoFromContext(info, ptr, 0), 1);
        assert_eq!(guest_wide_string(out.as_ptr().add(5).cast()).unwrap(), file);
        assert_eq!(CryptCATAdminReleaseCatalogContext(other, info, 0), 0);
        for (owner, buffer, len, flags) in [
            (first, null(), 20, 0),
            (first, hash.as_ptr(), 19, 0),
            (first, hash.as_ptr(), 20, 1),
            (other, hash.as_ptr(), 20, 0),
            (first, mismatch.as_ptr(), 20, 0),
        ] {
            assert!(
                CryptCATAdminEnumCatalogFromHash(owner, buffer, len, flags, &mut info).is_null()
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
        assert!(CryptCATAdminEnumCatalogFromHash(first, hash.as_ptr(), 20, 0, &mut info).is_null());
        assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
        assert_eq!(CryptCATAdminReleaseCatalogContext(first, info, 0), 1);
        assert_eq!(CryptCATAdminReleaseCatalogContext(first, info, 0), 0);
        let remaining = make();
        assert_eq!(CryptCATAdminReleaseContext(first, 0), 1);
        assert_eq!(CryptCATCatalogInfoFromContext(remaining, ptr, 0), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(CryptCATAdminReleaseContext(other, 0), 1);
    }
}

fn digest(algorithm: Digest, bytes: &[u8], cursor: &mut usize) -> Result<String> {
    hash::digest(
        algorithm,
        bytes.len() as u64,
        |offset, out| {
            let start = offset as usize;
            let data = bytes
                .get(start..start + out.len())
                .ok_or(err::ERROR_HANDLE_EOF)?;
            out.copy_from_slice(data);
            Ok(())
        },
        |out| {
            let n = out.len().min(bytes.len().saturating_sub(*cursor));
            out[..n].copy_from_slice(&bytes[*cursor..*cursor + n]);
            *cursor += n;
            Ok(n)
        },
    )
    .map(|hash| hash.iter().map(|b| format!("{b:02x}")).collect())
}

#[test]
fn wine_plain_file_hashes_current_offset_and_eof() {
    let text = b"Text in this file is needed to create a know hash";
    let mut cursor = 0;
    assert_eq!(
        digest(Digest::Sha1, text, &mut cursor).unwrap(),
        "3aa11908eca60d2e7ecc7acaf5b82e626adaf019"
    );
    assert_eq!(cursor, text.len());
    assert_eq!(
        digest(Digest::Sha1, text, &mut cursor).unwrap(),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        digest(Digest::Sha256, text, &mut 0).unwrap(),
        "8afd8cecdde30baa2f1c3f61afdf2484998be3cfdaff0c5ea868e8ea941e90e2"
    );
    cursor = 11;
    assert_eq!(
        digest(Digest::Sha256, text, &mut cursor).unwrap(),
        "86fa94341b2c48a7a9e20012afa55aa9f6b4443c02f58e089d135beeed059ebb"
    );
    assert_eq!(cursor, text.len());
    assert_eq!(
        hash::digest(Digest::Sha1, 0, |_, _| unreachable!(), |_| Err(111)),
        Err(111)
    );
}

#[test]
fn plain_file_digest_spans_multiple_reads_and_handles_short_final_chunk() {
    let bytes: Vec<_> = (0..251_123).map(|i| (i * 17 + 41) as u8).collect();
    let mut cursor = 0;
    assert_eq!(
        digest(Digest::Sha256, &bytes, &mut cursor).unwrap(),
        "a28d583f78f55b0515ec858d3b9eeb7609084d88c8500e0e5b6db13875dcd351"
    );
    assert_eq!(cursor, bytes.len());
    assert_eq!(
        hash::digest(
            Digest::Sha256,
            0,
            |_, _| unreachable!(),
            |out| Ok(out.len() + 1)
        ),
        Err(err::ERROR_INVALID_DATA)
    );
}

fn put32(dst: &mut [u8], offset: usize, value: u32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put16(dst: &mut [u8], offset: usize, value: u16) {
    dst[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

// A small PE32 or PE32+ image with one section and five overlay bytes.
// Signing adds three alignment bytes, then two aligned WIN_CERTIFICATEs.
fn pe(x64: bool, signed: bool) -> Vec<u8> {
    let mut data = vec![0u8; if signed { 0x428 } else { 0x405 }];
    data[..2].copy_from_slice(b"MZ");
    put32(&mut data, 60, 0x80);
    data[0x80..0x84].copy_from_slice(b"PE\0\0");
    put16(&mut data, 0x84, if x64 { 0x8664 } else { 0x14c });
    put16(&mut data, 0x86, 1);
    let size = if x64 { 0xf0 } else { 0xe0 };
    put16(&mut data, 0x94, size);
    put16(&mut data, 0x96, 2);
    let opt = 0x98;
    put16(&mut data, opt, if x64 { 0x20b } else { 0x10b });
    put32(&mut data, opt + 32, 0x1000);
    put32(&mut data, opt + 36, 0x200);
    put32(&mut data, opt + 56, 0x2000);
    put32(&mut data, opt + 60, 0x200);
    put32(&mut data, opt + 64, 0x11773355);
    let directories = opt + if x64 { 112 } else { 96 };
    put32(&mut data, directories - 4, 16);
    let section = opt + size as usize;
    data[section..section + 5].copy_from_slice(b".text");
    put32(&mut data, section + 8, 0x200);
    put32(&mut data, section + 12, 0x1000);
    put32(&mut data, section + 16, 0x200);
    put32(&mut data, section + 20, 0x200);
    for (i, b) in data[0x200..0x405].iter_mut().enumerate() {
        *b = (i * 17 + 41) as u8;
    }
    if signed {
        put32(&mut data, directories + 32, 0x408);
        put32(&mut data, directories + 36, 32);
        for (at, bytes) in [(0x408, &b"abcde"[..]), (0x418, b"01234567")] {
            put32(&mut data, at, 8 + bytes.len() as u32);
            put16(&mut data, at + 4, 0x200);
            put16(&mut data, at + 6, 2);
            data[at + 8..at + 8 + bytes.len()].copy_from_slice(bytes);
        }
    }
    data
}

#[test]
fn pe32_and_pe32_plus_exclude_checksum_directory_and_certificates() {
    for (x64, sha1, sha256) in [
        (
            false,
            "b741f434e12527b1da3f349dcfb885b96c797f0a",
            "f6a557437bdff9d4190be59e5285044ee31b477d30d67930254fc299a52bfed7",
        ),
        (
            true,
            "c579a169ce0a4fd224010ae8e4b07b939d85135c",
            "7ebcc4e21c9ace932b9ce1b11256463936cd81d0cc59e3d85d95c252df46f811",
        ),
    ] {
        let mut cursor = 11;
        for signed in [false, true] {
            let mut data = pe(x64, signed);
            assert_eq!(digest(Digest::Sha1, &data, &mut cursor).unwrap(), sha1);
            assert_eq!(digest(Digest::Sha256, &data, &mut cursor).unwrap(), sha256);
            data[0x98 + 64] ^= 0x80;
            if signed {
                data[0x410] ^= 0x55;
                data[0x426] ^= 0xff;
            }
            assert_eq!(digest(Digest::Sha256, &data, &mut cursor).unwrap(), sha256);
            data[0x202] ^= 1;
            assert_ne!(digest(Digest::Sha256, &data, &mut cursor).unwrap(), sha256);
            assert_eq!(cursor, 11);
        }
    }
}

#[test]
fn malformed_images_never_fall_back_to_flat_file_hashes() {
    let original = pe(true, true);
    let mut cursor = 7;
    for &n in &[2, 63, 0x80, 0x98, 0x17f, 0x400, 0x427] {
        assert_eq!(
            digest(Digest::Sha1, &original[..n], &mut cursor),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );
    }
    let directory = 0x98 + 112;
    for (offset, value) in [
        (60, u32::MAX),
        (0x80, 0),
        (0x94, 20),
        (0x98, 0x107),
        (0x98 + 32, 0),
        (0x98 + 36, 0),
        (0x98 + 36, 513),
        (0x98 + 56, 123),
        (0x98 + 60, 0x100),
        (directory - 4, 4),
        (directory + 32, 0),
        (directory + 32, 0x200),
        (directory + 36, 0),
        (directory + 36, 24),
        (0x188 + 20, 0x210),
        (0x408, 0),
        (0x408, 0x21),
        (0x415, 0xff),
        (0x418, 0x18),
        (0x41c, 0),
    ] {
        let mut data = original.clone();
        put32(&mut data, offset, value);
        assert_eq!(
            digest(Digest::Sha1, &data, &mut cursor),
            Err(err::ERROR_BAD_EXE_FORMAT),
            "field {offset:#x}"
        );
    }
    let mut unknown = original.clone();
    put16(&mut unknown, 0x40e, 0xffff);
    assert_eq!(
        digest(Digest::Sha1, &unknown, &mut cursor),
        Err(err::ERROR_NOT_SUPPORTED)
    );
    assert_eq!(cursor, 7);
}

#[test]
fn installation_rejects_invalid_handles_and_escaping_targets_before_file_io() {
    let mut admin = null_mut();
    let source = odd_string(r"C:\example.cat");
    unsafe {
        let source = source.as_ptr().add(1).cast();
        assert!(CryptCATAdminAddCatalog(null_mut(), source, null(), 0).is_null());
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(CryptCATAdminAcquireContext(&mut admin, null(), 0), 1);
        for invalid in [
            "",
            ".",
            "..",
            "name.",
            "name ",
            r"..\outside.cat",
            "cat:other",
            r"Z:\escape.cat",
        ] {
            let name = odd_string(invalid);
            assert!(
                CryptCATAdminAddCatalog(admin, source, name.as_ptr().add(1).cast(), 0).is_null()
            );
            assert_eq!(last_error(), err::ERROR_INVALID_NAME, "{invalid}");
        }
        assert_eq!(CryptCATAdminRemoveCatalog(admin, source, 0), 1);
        assert_eq!(CryptCATAdminRemoveCatalog(admin, null(), 1), 0);
        assert_eq!(CryptCATAdminReleaseContext(admin, 0), 1);
        assert_eq!(CryptCATAdminRemoveCatalog(admin, source, 0), 0);
        assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
    }
}
