// SPDX-License-Identifier: LGPL-2.1-or-later
// Signer and encrypted-hash contract adapted from Wine 12.0-rc2
// dlls/msi/msi.c, copyright 2002-2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Run the local trust provider against one bounded, guest-file snapshot.
//! A certificate owned by provider state expires at WTD_STATEACTION_CLOSE.
//! Materialize an independently owned Crypt32 context before closing it.

use super::*;

mod content;
use crate::kernel32::memory;
use crate::misc::{crypt32, wintrust};
use std::ptr::{addr_of, null_mut};

const VERIFY: [u8; 16] = guid("00aac56b-cd44-11d0-8cc2-00c04fc295ee").to_bytes();
const FILE_ERROR: HRESULT = 0x8009_2003u32 as HRESULT;
const NO_SIGNATURE: HRESULT = 0x800b_0100u32 as HRESULT;
const BAD_DIGEST: HRESULT = 0x8009_6010u32 as HRESULT;
const UNKNOWN_PROVIDER: HRESULT = 0x800b_0001u32 as HRESULT;
const FAILED: HRESULT = 0x8007_0000u32 as HRESULT | ERROR_FUNCTION_FAILED as HRESULT;
const MORE: HRESULT = 0x8007_0000u32 as HRESULT | ERROR_MORE_DATA as HRESULT;

#[repr(C)]
struct Blob {
    size: u32,
    subject: [u8; 16],
    display: LPCWSTR,
    len: u32,
    object: *const u8,
    signature_size: u32,
    signature: *const u8,
}

#[repr(C)]
struct Trust {
    size: u32,
    policy: LPVOID,
    client: LPVOID,
    ui: u32,
    revocation: u32,
    choice: u32,
    object: *const Blob,
    action: u32,
    state: LPVOID,
    url: LPCWSTR,
    flags: u32,
    context: u32,
    settings: LPVOID,
}

const _: () = {
    assert!(std::mem::size_of::<Blob>() == 64);
    assert!(std::mem::offset_of!(Blob, object) == 40);
    assert!(std::mem::size_of::<Trust>() == 88);
    assert!(std::mem::offset_of!(Trust, state) == 56);
};

unsafe fn with_provider(
    bytes: &[u8],
    use_state: impl FnOnce(HRESULT, LPVOID) -> HRESULT,
) -> HRESULT {
    let Ok(len) = u32::try_from(bytes.len()) else {
        return E_OUTOFMEMORY;
    };
    let blob = Blob {
        size: std::mem::size_of::<Blob>() as u32,
        subject: [0; 16],
        display: std::ptr::null(),
        len,
        object: bytes.as_ptr(),
        signature_size: 0,
        signature: std::ptr::null(),
    };
    let mut data = Trust {
        size: std::mem::size_of::<Trust>() as u32,
        policy: null_mut(),
        client: null_mut(),
        ui: 2,         // WTD_UI_NONE
        revocation: 1, // WTD_REVOKE_WHOLECHAIN
        choice: 3,     // WTD_CHOICE_BLOB
        object: &blob,
        action: 1, // WTD_STATEACTION_VERIFY
        state: null_mut(),
        url: std::ptr::null(),
        flags: 0x1000, // WTD_CACHE_ONLY_URL_RETRIEVAL
        context: 1,    // WTD_UICONTEXT_INSTALL
        settings: null_mut(),
    };
    let verify = |data: &mut Trust| {
        wintrust::WinVerifyTrustEx(
            INVALID_HANDLE_VALUE,
            VERIFY.as_ptr(),
            (data as *mut Trust).cast(),
        )
    };
    let hr = verify(&mut data);
    let result = use_state(hr, data.state);
    data.action = 2; // WTD_STATEACTION_CLOSE
    verify(&mut data);
    result
}

unsafe fn extract(state: LPVOID, cert: *mut LPVOID, hash: *mut u8, size: *mut u32) -> HRESULT {
    let data = wintrust::WTHelperProvDataFromStateData(state);
    let signer = wintrust::WTHelperGetProvSignerFromChain(data, 0, FALSE, 0);
    if signer.is_null() {
        return NO_SIGNATURE;
    }
    // Win64 CRYPT_PROVIDER_SGNR.psSigner and CRYPT_PROVIDER_CERT.pCert.
    let info = signer
        .cast::<u8>()
        .add(32)
        .cast::<*const wintrust::CmsgSignerInfo>()
        .read_unaligned();
    let leaf = wintrust::WTHelperGetProvCertFromChain(signer, 0);
    if leaf.is_null() || info.is_null() {
        return UNKNOWN_PROVIDER;
    }
    let ctx = leaf
        .cast::<u8>()
        .add(8)
        .cast::<*const wintrust::CertContext>()
        .read_unaligned();
    if ctx.is_null() {
        return UNKNOWN_PROVIDER;
    }
    let count = addr_of!((*info).encrypted_hash.cb_data).read_unaligned();
    let source = addr_of!((*info).encrypted_hash.pb_data).read_unaligned();
    if !hash.is_null() {
        if count == 0 || source.is_null() {
            return NO_SIGNATURE;
        }
        if size.read_unaligned() < count {
            size.write_unaligned(count);
            return MORE;
        }
        if memory::inaccessible(hash as usize, count as usize, true).is_some() {
            return E_INVALIDARG;
        }
    }
    let owned = crypt32::CertCreateCertificateContext(
        addr_of!((*ctx).dw_cert_encoding_type).read_unaligned(),
        addr_of!((*ctx).pb_cert_encoded).read_unaligned(),
        addr_of!((*ctx).cb_cert_encoded).read_unaligned(),
    );
    if owned.is_null() {
        return FAILED;
    }
    if !hash.is_null() {
        std::ptr::copy_nonoverlapping(source, hash, count as usize);
        size.write_unaligned(count);
    }
    cert.write_unaligned(owned);
    S_OK
}

unsafe fn query<T>(
    name: *const T,
    flags: u32,
    cert: *mut LPVOID,
    hash: *mut u8,
    size: *mut u32,
) -> HRESULT {
    if flags & !1 != 0
        || !input::writable(cert)
        || !hash.is_null()
            && (!input::writable(size) || memory::inaccessible(size as usize, 4, false).is_some())
    {
        return E_INVALIDARG;
    }
    let Ok(path) = input::text(name) else {
        return E_INVALIDARG;
    };
    cert.write_unaligned(null_mut());
    let Some(location) = storage::Location::open(&path, false) else {
        return FILE_ERROR;
    };
    let bytes = match location.bytes() {
        Ok(bytes) => bytes,
        Err(ERROR_OUTOFMEMORY) => return E_OUTOFMEMORY,
        Err(_) => return FILE_ERROR,
    };
    let message = match content::message(&bytes) {
        Ok(verified) => verified,
        Err(status) => return status,
    };
    with_provider(&message, |hr, state| {
        // A non-fatal hash mismatch can only yield a certificate if the
        // provider actually supplied verified signer state. Never infer a
        // signer from unverified bytes or return a failed chain as trusted.
        if hr != S_OK && !(hr == BAD_DIGEST && hash.is_null() && flags == 0 && !state.is_null()) {
            return hr;
        }
        extract(state, cert, hash, size)
    })
}

pub unsafe extern "win64" fn MsiGetFileSignatureInformationA(
    name: LPCSTR,
    flags: u32,
    cert: *mut LPVOID,
    hash: *mut u8,
    size: *mut u32,
) -> HRESULT {
    query(name, flags, cert, hash, size)
}

pub unsafe extern "win64" fn MsiGetFileSignatureInformationW(
    name: LPCWSTR,
    flags: u32,
    cert: *mut LPVOID,
    hash: *mut u8,
    size: *mut u32,
) -> HRESULT {
    query(name, flags, cert, hash, size)
}

#[cfg(test)]
mod tests;
