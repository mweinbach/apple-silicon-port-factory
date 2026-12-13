//! Shared CryptoAPI provider lifetimes and local data operations.
//!
//! Adapted from Wine 12.0-rc2 dlls/advapi32/crypt.c (Copyright 1999 Ian
//! Schmidt, 2001 Travis Michielsen) and dlls/rsaenh/rsaenh.c (Copyright
//! 2002 TransGaming Technologies, David Hammerton, 2004 Mike McCormack for
//! CodeWeavers, 2004-2005 Michael Jung, 2007 Vijay Kiran Kamuju).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const CRYPT_LITTLE_ENDIAN: u32 = 1;

/// The reference count belongs to the provider itself. A caller may acquire
/// through one DLL, add a reference through another and release through either.
pub unsafe extern "win64" fn CryptContextAddRef(
    provider: usize,
    reserved: *const u32,
    flags: u32,
) -> BOOL {
    if !reserved.is_null() || flags != 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut table = capi_providers().lock().unwrap();
    let Some(context) = table.get_mut(&provider) else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let Some(next) = context.refs.checked_add(1) else {
        return err(NTE_FAIL, FALSE);
    };
    context.refs = next;
    TRUE
}

pub unsafe extern "win64" fn CryptReleaseContext(provider: usize, flags: u32) -> BOOL {
    let mut table = capi_providers().lock().unwrap();
    let Some(context) = table.get_mut(&provider) else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    context.refs -= 1;
    if context.refs == 0 {
        // CPReleaseContext consumes the final reference even on NTE_BAD_FLAGS.
        table.remove(&provider);
        if flags != 0 {
            return err(NTE_BAD_FLAGS, FALSE);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CryptHashSessionKey(
    hash: usize,
    key_handle: usize,
    flags: u32,
) -> BOOL {
    // This operation belongs inside the CSP. It also works for symmetric
    // session keys whose bytes may never be exported as a PLAINTEXTKEYBLOB.
    if !capi_hashes().lock().unwrap().contains_key(&hash) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut material = {
        let keys = capi_keys().lock().unwrap();
        let Some(entry) = keys.get(&key_handle) else {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        };
        let CapiKeyMaterial::Symmetric { key, .. } = &entry.material else {
            return err(NTE_BAD_KEY, FALSE);
        };
        if flags & !CRYPT_LITTLE_ENDIAN != 0 {
            return err(NTE_BAD_FLAGS, FALSE);
        }
        key.clone()
    };
    if flags & CRYPT_LITTLE_ENDIAN == 0 {
        material.reverse();
    }
    let result = CryptHashData(hash, material.as_ptr(), material.len() as u32, 0);
    zeroize_bytes(&mut material);
    result
}

// Only process-local memory protection has a random process-owned key.
// Never substitute a UID-derived value for Windows session or machine keys.
pub unsafe extern "win64" fn SystemFunction040(
    memory: *mut c_void,
    bytes: u32,
    flags: u32,
) -> NTSTATUS {
    match flags {
        0 => crate::misc::cryptbase::SystemFunction040(memory, bytes, flags),
        1 | 2 => crate::ntdll::STATUS_NOT_SUPPORTED,
        _ => crate::ntdll::STATUS_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn SystemFunction041(
    memory: *mut c_void,
    bytes: u32,
    flags: u32,
) -> NTSTATUS {
    match flags {
        0 => crate::misc::cryptbase::SystemFunction041(memory, bytes, flags),
        1 | 2 => crate::ntdll::STATUS_NOT_SUPPORTED,
        _ => crate::ntdll::STATUS_INVALID_PARAMETER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::cryptsp;
    use std::ptr::{null, null_mut};

    #[test]
    fn catalog_aliases_report_bytes_and_leave_short_buffers_untouched() {
        unsafe {
            for (name, ptr) in [
                (
                    "CryptEnumProviderTypesA",
                    CryptEnumProviderTypesA as *const (),
                ),
                (
                    "CryptEnumProviderTypesW",
                    CryptEnumProviderTypesW as *const (),
                ),
                ("CryptEnumProvidersA", CryptEnumProvidersA as *const ()),
                ("CryptEnumProvidersW", CryptEnumProvidersW as *const ()),
                (
                    "CryptGetDefaultProviderA",
                    CryptGetDefaultProviderA as *const (),
                ),
                (
                    "CryptGetDefaultProviderW",
                    CryptGetDefaultProviderW as *const (),
                ),
                ("CryptSetProviderA", CryptSetProviderA as *const ()),
                ("CryptSetProviderW", CryptSetProviderW as *const ()),
                ("CryptSetProviderExA", CryptSetProviderExA as *const ()),
                ("CryptSetProviderExW", CryptSetProviderExW as *const ()),
            ] {
                assert_eq!(crate::lookup("advapi32.dll", name), Some(ptr));
                assert_eq!(crate::lookup("cryptsp.dll", name), Some(ptr));
            }
            let mut buf = [0x77u8; 160];
            let kind = buf.as_mut_ptr().add(1).cast();
            let size = buf.as_mut_ptr().add(5).cast::<u32>();
            let text = buf.as_mut_ptr().add(9).cast::<u16>();
            assert_eq!(CryptEnumProvidersW(0, null(), 1, kind, text, size), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(
                CryptEnumProvidersW(0, null(), 0, kind, null_mut(), size),
                TRUE
            );
            assert_eq!(kind.read_unaligned(), 1);
            let expected = "Microsoft Base Cryptographic Provider v1.0";
            let needed = ((expected.len() + 1) * 2) as u32;
            assert_eq!(size.read_unaligned(), needed);
            size.write_unaligned(needed - 1);
            assert_eq!(CryptEnumProvidersW(0, null(), 0, kind, text, size), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_MORE_DATA);
            assert_eq!(size.read_unaligned(), needed);
            assert_eq!(text.read_unaligned(), 0x7777);
            assert_eq!(CryptEnumProvidersW(0, null(), 0, kind, text, size), TRUE);
            assert_eq!(crate::strings::from_wide(text), expected);
            assert_eq!(
                CryptEnumProviderTypesW(!0, null(), 0, kind, text, size),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
        }
    }

    #[test]
    fn digest_forwards_share_the_callers_context_between_dlls() {
        unsafe {
            for name in [
                "A_SHAInit",
                "A_SHAUpdate",
                "A_SHAFinal",
                "MD4Init",
                "MD4Update",
                "MD4Final",
            ] {
                let target = crate::lookup("ntdll.dll", name).unwrap();
                assert_eq!(crate::lookup("advapi32.dll", name), Some(target));
            }
            let mut bytes = [0x7du8; 118];
            let ctx = bytes.as_mut_ptr().add(1);
            let mut result = [0u8; 21];
            A_SHAInit(ctx);
            crate::ntdll::A_SHAUpdate(ctx, b"a".as_ptr(), 1);
            A_SHAUpdate(ctx, b"bc".as_ptr(), 2);
            A_SHAFinal(ctx, result.as_mut_ptr().add(1).cast());
            assert_eq!(&result[1..], BcDigest::Sha1.hash(b"abc"));
            assert_eq!((bytes[0], bytes[117]), (0x7d, 0x7d));
            MD4Init(ctx);
            MD4Update(ctx, b"abc".as_ptr(), 3);
            crate::ntdll::MD4Final(ctx);
            assert_eq!(&bytes[89..105], BcDigest::Md4.hash(b"abc"));
        }
    }

    #[test]
    fn block_transform_aliases_and_process_memory_modes_are_real() {
        unsafe {
            let input = *b"sample-data-1234";
            let key = *b"fixed-test-key";
            let mut cipher = [0u8; 16];
            let mut out = [0u8; 16];
            assert_eq!(
                SystemFunction012(input.as_ptr(), key.as_ptr(), cipher.as_mut_ptr()),
                0
            );
            assert_ne!(input, cipher);
            for name in ["SystemFunction017", "SystemFunction019"] {
                let entry = crate::lookup("advapi32.dll", name).unwrap();
                assert_eq!(entry, cryptsp::SystemFunction013 as *const ());
                let decode: unsafe extern "win64" fn(*const u8, *const u8, *mut u8) -> NTSTATUS =
                    std::mem::transmute(entry);
                assert_eq!(decode(cipher.as_ptr(), key.as_ptr(), out.as_mut_ptr()), 0);
                assert_eq!(out, input);
            }
            assert_eq!(SystemFunction030(out.as_ptr(), input.as_ptr()), TRUE);
            assert_eq!(SystemFunction031(out.as_ptr(), cipher.as_ptr()), FALSE);
            let p = out.as_mut_ptr().cast();
            assert_eq!(
                SystemFunction040(p, 16, 1),
                crate::ntdll::STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                SystemFunction041(p, 16, 3),
                crate::ntdll::STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, input);
            assert_eq!(SystemFunction040(p, 16, 0), 0);
            assert_ne!(out, input);
            assert_eq!(SystemFunction041(p, 16, 0), 0);
            assert_eq!(out, input);
        }
    }

    #[test]
    fn two_dlls_share_the_same_provider_lifetime() {
        unsafe {
            assert_eq!(
                crate::lookup("advapi32.dll", "CryptContextAddRef"),
                Some(CryptContextAddRef as *const ())
            );
            let mut prov = 0;
            assert_eq!(
                CryptAcquireContextA(&mut prov, null(), null(), 24, CRYPT_VERIFYCONTEXT),
                TRUE
            );
            assert_eq!(cryptsp::CryptContextAddRef(prov, null(), 0), TRUE);
            assert_eq!(CryptReleaseContext(prov, 0), TRUE);
            assert_eq!(CryptContextAddRef(prov, null(), 0), TRUE);
            assert_eq!(cryptsp::CryptReleaseContext(prov, 0), TRUE);
            assert_eq!(CryptReleaseContext(prov, !0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(CryptContextAddRef(prov, null(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(cryptsp::CryptReleaseContext(prov, 0), FALSE);
        }
    }

    #[test]
    fn hash_session_key_preserves_byte_order_contract_without_export() {
        unsafe {
            let mut prov = 0;
            assert_eq!(
                CryptAcquireContextW(&mut prov, null(), null(), 24, CRYPT_VERIFYCONTEXT),
                TRUE
            );
            let mut blob = vec![PLAINTEXTKEYBLOB as u8, CUR_BLOB_VERSION, 0, 0];
            blob.extend_from_slice(&CALG_AES_128.to_le_bytes());
            blob.extend_from_slice(&16u32.to_le_bytes());
            blob.extend(0u8..16);
            let mut key = 0;
            assert_eq!(
                CryptImportKey(prov, blob.as_ptr(), blob.len() as u32, 0, 0, &mut key),
                TRUE
            );
            let mut size = 0;
            assert_eq!(
                CryptExportKey(key, 0, PLAINTEXTKEYBLOB, 0, null_mut(), &mut size),
                FALSE
            );
            for flags in [0, CRYPT_LITTLE_ENDIAN] {
                let mut hash = 0;
                assert_eq!(CryptCreateHash(prov, CALG_SHA_256, 0, 0, &mut hash), TRUE);
                assert_eq!(CryptHashSessionKey(hash, key, 2), FALSE);
                assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
                assert_eq!(CryptHashSessionKey(hash, 0, 0), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(CryptHashSessionKey(hash, key, flags), TRUE);
                let mut digest = [0u8; 32];
                size = digest.len() as u32;
                assert_eq!(
                    CryptGetHashParam(hash, HP_HASHVAL, digest.as_mut_ptr(), &mut size, 0),
                    TRUE
                );
                let mut expected = blob[12..].to_vec();
                if flags == 0 {
                    expected.reverse();
                }
                assert_eq!(digest.as_slice(), BcDigest::Sha256.hash(&expected));
                assert_eq!(CryptDestroyHash(hash), TRUE);
            }
            assert_eq!(CryptDestroyKey(key), TRUE);
            assert_eq!(CryptReleaseContext(prov, 0), TRUE);
        }
    }
}
