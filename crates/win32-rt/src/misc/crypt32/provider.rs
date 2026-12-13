//! Local CSP metadata and a read-only DWORD lookup. Adapted from Wine
//! 12.0-rc2 dlls/crypt32/{main,tests/main}.c, Copyright 2002 Mike McCormack
//! for CodeWeavers, 2005 Juan Lang. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{crypt_error, guest_writable};
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, TRUE};

const RSA_AES: u32 = 24;
const VERIFY_CONTEXT: u32 = 0xf000_0000;
const PROVIDER: &str = "Microsoft Enhanced RSA and AES Cryptographic Provider";
const PUBLISHER: &str = r"Software\Policies\Microsoft\SystemCertificates\TrustedPublisher\Safer";

pub(super) unsafe fn default_provider(alg: u32) -> usize {
    // ADVAPI32 implements a single local algorithm catalog. Never fall back
    // to a persisted container or a catalog-only provider name.
    if alg != 0 && !crate::advapi32::default_provider_supports(alg) {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return 0;
    }
    // Each caller owns a fresh context, without sharing mutable CSP state.
    let name = crate::strings::to_wide_z(PROVIDER);
    let mut handle = 0;
    if crate::advapi32::CryptAcquireContextW(
        &mut handle,
        std::ptr::null(),
        name.as_ptr(),
        RSA_AES,
        VERIFY_CONTEXT,
    ) == FALSE
    {
        return 0;
    }
    handle
}

unsafe fn read_dword(
    name: *const u16,
    out: *mut u32,
    lookup: impl FnOnce(bool, &str, &str) -> Result<Option<u32>, u32>,
) -> BOOL {
    if !guest_writable(out, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let name = if name.is_null() {
        Ok(String::new())
    } else {
        crate::misc::wintrust::guest_wide_string(name)
    };
    let result = name.and_then(|name| {
        if name.encode_utf16().count() > 16_383 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        lookup(true, PUBLISHER, &name)
    });
    // Wine returns FALSE with the output cleared for a missing entry.
    // Reading the guest view never creates the key or changes any policy.
    match result {
        Ok(Some(value)) => {
            out.write_unaligned(value);
            TRUE
        }
        Ok(None) => {
            out.write_unaligned(0);
            FALSE
        }
        Err(error) => {
            out.write_unaligned(0);
            crypt_error(error)
        }
    }
}

pub(super) unsafe fn publisher_dword(name: *const u16, out: *mut u32) -> BOOL {
    read_dword(name, out, crate::advapi32::registry_dword)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{
        I_CryptGetDefaultCryptProv, I_CryptReadTrustedPublisherDWORDValueFromRegistry,
    };
    use std::ptr::{null, null_mut};

    #[test]
    fn csp_metadata_matches_explicit_provider_and_can_be_released_through_advapi32() {
        type Acquire = unsafe extern "win64" fn(u32) -> usize;
        let _: Acquire = I_CryptGetDefaultCryptProv;
        let entry = crate::lookup("crypt32.dll", "I_CryptGetDefaultCryptProv").unwrap();
        let acquire: Acquire = unsafe { std::mem::transmute(entry) };
        unsafe {
            for bad in [1, 0xdeadbeef] {
                assert_eq!(acquire(bad), 0);
                assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            }
            let mut label = PROVIDER.as_bytes().to_vec();
            label.push(0);
            for alg in [0, 0x8003, 0x8004, 0x800c, 0x2400, 0xa400] {
                let handle = acquire(alg);
                assert_ne!(handle, 0, "identifier {alg:x}");
                for (field, expected) in [
                    (4, label.as_slice()),
                    (6, &[0][..]),
                    (16, &RSA_AES.to_le_bytes()[..]),
                ] {
                    let mut bytes = [0xffu8; 96];
                    let mut n = bytes.len() as u32;
                    assert_eq!(
                        crate::advapi32::CryptGetProvParam(
                            handle,
                            field,
                            bytes.as_mut_ptr(),
                            &mut n,
                            0
                        ),
                        TRUE
                    );
                    assert_eq!(&bytes[..n as usize], expected);
                    assert_eq!(bytes[n as usize], 0xff);
                }
                assert_eq!(crate::advapi32::CryptContextAddRef(handle, null(), 0), TRUE);
                assert_eq!(crate::advapi32::CryptReleaseContext(handle, 0), TRUE);
                assert_eq!(crate::advapi32::CryptReleaseContext(handle, 0), TRUE);
                assert_eq!(crate::advapi32::CryptReleaseContext(handle, 0), FALSE);
            }
        }
    }

    #[test]
    fn dword_lookup_distinguishes_zero_missing_malformed_and_access_denied() {
        type Read = unsafe extern "win64" fn(*const u16, *mut u32) -> BOOL;
        let _: Read = I_CryptReadTrustedPublisherDWORDValueFromRegistry;
        let entry = crate::lookup(
            "crypt32.dll",
            "I_CryptReadTrustedPublisherDWORDValueFromRegistry",
        )
        .unwrap();
        let read: Read = unsafe { std::mem::transmute(entry) };
        unsafe {
            assert_eq!(read(null(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let bytes: Vec<_> = [0x55]
                .into_iter()
                .chain("ProbeValue\0".encode_utf16().flat_map(u16::to_le_bytes))
                .collect();
            for (result, ok, value) in [
                (Ok(Some(0x81234567)), TRUE, 0x81234567),
                (Ok(Some(0)), TRUE, 0),
                (Ok(None), FALSE, 0),
                (Err(err::ERROR_INVALID_DATA), FALSE, 0),
                (Err(err::ERROR_ACCESS_DENIED), FALSE, 0),
            ] {
                let mut out = [0x93u8; 6];
                let ptr = out.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(
                    read_dword(bytes.as_ptr().add(1).cast(), ptr, |machine, sub, field| {
                        assert!(machine);
                        assert_eq!(sub, PUBLISHER);
                        assert_eq!(field, "ProbeValue");
                        result
                    }),
                    ok
                );
                assert_eq!(ptr.read_unaligned(), value);
                assert_eq!((out[0], out[5]), (0x93, 0x93));
                if let Err(error) = result {
                    assert_eq!(crate::teb::last_error(), error);
                }
            }
            let mut value = u32::MAX;
            assert_eq!(read(usize::MAX as *const u16, &mut value), FALSE);
            assert_eq!(value, 0);
        }
    }
}
