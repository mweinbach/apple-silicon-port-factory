//! Local protocol-provider metadata. Wine 12.0-rc2 dlls/ncrypt/ncrypt.spec
//! (Wine project authors, LGPL-2.1-or-later) lists these names as stubs.
//! Signatures and NCRYPT_SSL_CIPHER_SUITE follow Windows SDK sslprovider.h.
//! These handles give access to Schannel's enabled suite catalog only. They
//! cannot be used as storage providers, key handles or live connections.

use super::{
    NCryptProviderName, ERROR_SUCCESS, NTE_BAD_FLAGS, NTE_BAD_PROVIDER, NTE_INVALID_HANDLE,
    NTE_INVALID_PARAMETER, NTE_NOT_FOUND, NTE_NOT_SUPPORTED, NTE_NO_MEMORY, NTE_NO_MORE_ITEMS,
    SECURITY_STATUS, STATE,
};
use crate::thread::defer_lock;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::LazyLock;

pub(in crate::misc) const MS_SCHANNEL_PROVIDER: &str = "Microsoft SSL Protocol Provider";

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptSslCipherSuite {
    protocol: u32,
    suite: u32,
    base_suite: u32,
    suite_name: [u16; 64],
    cipher: [u16; 64],
    cipher_len: u32,
    block_len: u32,
    hash: [u16; 64],
    hash_len: u32,
    exchange: [u16; 64],
    min_exchange_len: u32,
    max_exchange_len: u32,
    certificate: [u16; 64],
    key_type: u32,
}

const _: () = {
    assert!(std::mem::size_of::<NCryptSslCipherSuite>() == 676);
    assert!(std::mem::offset_of!(NCryptSslCipherSuite, cipher_len) == 268);
    assert!(std::mem::offset_of!(NCryptSslCipherSuite, key_type) == 672);
};

// Allocate IDs in NCrypt's existing handle namespace, but keep distinct
// ownership for SslFreeObject and SslFreeBuffer, including enumeration state.
#[derive(Default)]
pub(super) struct ProtocolState {
    providers: HashMap<usize, u32>,          // reference counts
    cursors: HashMap<usize, (usize, usize)>, // provider, next suite index
    buffers: HashSet<usize>,
}

fn field(name: &str) -> Option<[u16; 64]> {
    let mut result = [0; 64];
    for (i, unit) in name.encode_utf16().chain([0]).enumerate() {
        *result.get_mut(i)? = unit;
    }
    Some(result)
}

struct Suite {
    name: &'static str,
    prf: &'static str,
    row: NCryptSslCipherSuite,
}

static SUITES: LazyLock<Vec<Suite>> = LazyLock::new(|| {
    let provider = crate::net_tls::crypto_provider();
    provider
        .cipher_suites
        .iter()
        .filter_map(|suite| {
            let id = suite.suite();
            let version = suite.version().version;
            let (code, name, cipher, bits, block, hash, hash_bits, exchange, certificate) =
                crate::misc::secur32::cipher_suite_metadata(Some(id));
            // Do not use the SSPI fallback for an unknown or newly added suite.
            if code != u16::from(id) as u32
                || name != id.as_str()?.replacen("TLS13_", "TLS_", 1)
                || !matches!((hash, hash_bits), ("SHA256", 256) | ("SHA384", 384))
                || !name.ends_with(hash)
            {
                return None;
            }
            // Microsoft Learn's Get-TlsCipherSuite examples distinguish the
            // CNG exchange identifier from the TLS name and show an empty
            // record MAC for AEAD. Keep its PRF hash separately.
            let cipher = match cipher {
                "AES" if name.contains("_GCM_") => "AES",
                "CHACHA20" if name.contains("_CHACHA20_POLY1305_") => "CHACHA20_POLY1305",
                _ => return None,
            };
            let (exchange, certificate, min, max) = match version {
                // TLS 1.3 negotiates these independently of the cipher suite.
                rustls::ProtocolVersion::TLSv1_3 => ("", "", 0, 0),
                rustls::ProtocolVersion::TLSv1_2 if exchange == "ECDHE" => {
                    let lengths = provider
                        .kx_groups
                        .iter()
                        .filter(|group| group.usable_for_version(version))
                        .filter_map(|group| match group.name() {
                            rustls::NamedGroup::X25519 | rustls::NamedGroup::secp256r1 => Some(256),
                            rustls::NamedGroup::secp384r1 => Some(384),
                            rustls::NamedGroup::secp521r1 => Some(521),
                            _ => None,
                        });
                    ("ECDH", certificate, lengths.clone().min()?, lengths.max()?)
                }
                _ => return None,
            };
            Some(Suite {
                name,
                prf: hash,
                row: NCryptSslCipherSuite {
                    protocol: u16::from(version) as u32,
                    suite: code,
                    base_suite: code,
                    suite_name: field(name)?,
                    cipher: field(cipher)?,
                    cipher_len: bits,
                    block_len: block,
                    hash: [0; 64],
                    hash_len: 0,
                    exchange: field(exchange)?,
                    min_exchange_len: min,
                    max_exchange_len: max,
                    certificate: field(certificate)?,
                    key_type: 0, // no private-key filter
                },
            })
        })
        .collect()
});

pub(in crate::misc) fn schannel_suite_names() -> impl ExactSizeIterator<Item = &'static str> {
    SUITES.iter().map(|suite| suite.name)
}

// A pointer result and its companion count or cursor must survive the same
// call. Reject even partially overlapping output slots on unaligned guests.
fn overlapping<T, U>(a: *mut T, b: *mut U) -> bool {
    let a = a as usize;
    let b = b as usize;
    a < b.saturating_add(std::mem::size_of::<U>()) && b < a.saturating_add(std::mem::size_of::<T>())
}

pub unsafe extern "win64" fn SslEnumProtocolProviders(
    count: *mut u32,
    out: *mut *mut NCryptProviderName,
    flags: u32,
) -> SECURITY_STATUS {
    if count.is_null() || out.is_null() || overlapping(count, out) {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if SUITES.is_empty() {
        return NTE_NOT_SUPPORTED;
    }
    let name = super::wide_bytes(MS_SCHANNEL_PROVIDER);
    let comment = super::wide_bytes("Schannel cipher suite metadata");
    let header = std::mem::size_of::<NCryptProviderName>();
    let buf = crate::heap::alloc(header + name.len() + comment.len(), false).cast::<u8>();
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }
    let text = buf.add(header);
    ptr::copy_nonoverlapping(name.as_ptr(), text, name.len());
    let description = text.add(name.len());
    ptr::copy_nonoverlapping(comment.as_ptr(), description, comment.len());
    buf.cast::<NCryptProviderName>()
        .write_unaligned(NCryptProviderName {
            psz_name: text.cast(),
            psz_comment: description.cast(),
        });
    {
        let mut state = defer_lock(&STATE);
        if state.ssl.buffers.try_reserve(1).is_err() {
            drop(state);
            crate::heap::free(buf.cast());
            return NTE_NO_MEMORY;
        }
        state.ssl.buffers.insert(buf as usize);
    }
    count.write_unaligned(1);
    out.write_unaligned(buf.cast());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslOpenProvider(
    out: *mut usize,
    name: *const u16,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    out.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if !name.is_null()
        && !crate::strings::read_wide_z(name, 512).eq_ignore_ascii_case(MS_SCHANNEL_PROVIDER)
    {
        return NTE_BAD_PROVIDER;
    }
    if SUITES.is_empty() {
        return NTE_NOT_SUPPORTED;
    }
    let handle = {
        let mut state = defer_lock(&STATE);
        if state.ssl.providers.try_reserve(1).is_err() {
            return super::STATUS_NO_MEMORY;
        }
        let handle = state.alloc_handle();
        state.ssl.providers.insert(handle, 1);
        handle
    };
    out.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslFreeObject(handle: usize, flags: u32) -> SECURITY_STATUS {
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    SslDecrementProviderReferenceCount(handle)
}

pub extern "win64" fn SslIncrementProviderReferenceCount(provider: usize) -> SECURITY_STATUS {
    let mut state = defer_lock(&STATE);
    let Some(refs) = state.ssl.providers.get_mut(&provider) else {
        return NTE_INVALID_HANDLE;
    };
    let Some(next) = refs.checked_add(1) else {
        return NTE_NO_MEMORY;
    };
    *refs = next;
    ERROR_SUCCESS
}

pub extern "win64" fn SslDecrementProviderReferenceCount(provider: usize) -> SECURITY_STATUS {
    let mut state = defer_lock(&STATE);
    let Some(refs) = state.ssl.providers.get_mut(&provider) else {
        return NTE_INVALID_HANDLE;
    };
    if *refs > 1 {
        *refs -= 1;
    } else {
        state.ssl.providers.remove(&provider);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslFreeBuffer(buffer: *mut c_void) -> SECURITY_STATUS {
    if buffer.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let id = buffer as usize;
    {
        let mut state = defer_lock(&STATE);
        if state.ssl.cursors.remove(&id).is_some() {
            return ERROR_SUCCESS;
        }
        if !state.ssl.buffers.remove(&id) {
            return NTE_INVALID_PARAMETER;
        }
    }
    if crate::heap::free(buffer) {
        ERROR_SUCCESS
    } else {
        NTE_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn SslEnumCipherSuites(
    provider: usize,
    private_key: usize,
    out: *mut *mut NCryptSslCipherSuite,
    cursor: *mut *mut c_void,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() || cursor.is_null() || overlapping(out, cursor) {
        return NTE_INVALID_PARAMETER;
    }
    out.write_unaligned(ptr::null_mut());
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let mut id = cursor.read_unaligned() as usize;
    let mut state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    if private_key != 0 {
        return NTE_NOT_SUPPORTED;
    }
    let index = if id == 0 {
        0
    } else {
        match state.ssl.cursors.get(&id) {
            Some(&(owner, index)) if owner == provider => index,
            _ => return NTE_INVALID_PARAMETER,
        }
    };
    let Some(suite) = SUITES.get(index) else {
        return NTE_NO_MORE_ITEMS;
    };
    if state.ssl.buffers.try_reserve(1).is_err()
        || (id == 0 && state.ssl.cursors.try_reserve(1).is_err())
    {
        return NTE_NO_MEMORY;
    }
    let row = crate::heap::alloc(std::mem::size_of::<NCryptSslCipherSuite>(), false)
        .cast::<NCryptSslCipherSuite>();
    if row.is_null() {
        return NTE_NO_MEMORY;
    }
    if id == 0 {
        id = state.alloc_handle();
    }
    state.ssl.cursors.insert(id, (provider, index + 1));
    state.ssl.buffers.insert(row as usize);
    drop(state);
    row.write_unaligned(suite.row);
    out.write_unaligned(row);
    cursor.write_unaligned(id as *mut c_void);
    ERROR_SUCCESS
}

fn lookup_suite(
    provider: usize,
    protocol: u32,
    suite: u32,
    key_type: u32,
    flags: u32,
) -> Result<&'static Suite, SECURITY_STATUS> {
    if flags != 0 {
        return Err(NTE_BAD_FLAGS);
    }
    if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
        return Err(NTE_INVALID_HANDLE);
    }
    if key_type != 0 {
        return Err(NTE_NOT_SUPPORTED);
    }
    SUITES
        .iter()
        .find(|s| s.row.protocol == protocol && s.row.suite == suite)
        .ok_or(NTE_NOT_FOUND)
}

pub unsafe extern "win64" fn SslLookupCipherSuiteInfo(
    provider: usize,
    protocol: u32,
    suite: u32,
    key_type: u32,
    out: *mut NCryptSslCipherSuite,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    match lookup_suite(provider, protocol, suite, key_type, flags) {
        Ok(entry) => {
            out.write_unaligned(entry.row);
            ERROR_SUCCESS
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn SslGetCipherSuitePRFHashAlgorithm(
    provider: usize,
    protocol: u32,
    suite: u32,
    key_type: u32,
    out: *mut u16,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let entry = match lookup_suite(provider, protocol, suite, key_type, flags) {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    // The enabled TLS 1.2 PRF and TLS 1.3 HKDF use the suite hash. The SDK
    // declares a WCHAR[NCRYPT_SSL_MAX_NAME_SIZE] output. Stop at its NUL.
    for (index, unit) in entry.prf.encode_utf16().chain([0]).enumerate() {
        out.add(index).write_unaligned(unit);
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ncrypt::{
        NCryptFreeBuffer, NCryptFreeObject, NCryptOpenStorageProvider, MS_KEY_STORAGE_PROVIDER,
    };
    use crate::strings::{from_wide, to_wide_z as w};

    #[test]
    fn protocol_catalog_exports_keep_the_win64_abi() {
        macro_rules! check {
            ($name:ident, $($arg:ty),+) => {{
                let handler: unsafe extern "win64" fn($($arg),+) -> SECURITY_STATUS = $name;
                for dll in ["ncrypt.dll", "ncryptsslp.dll"] {
                    assert_eq!(crate::lookup(dll, stringify!($name)), Some(handler as *const ()));
                }
            }};
        }
        check!(
            SslEnumProtocolProviders,
            *mut u32,
            *mut *mut NCryptProviderName,
            u32
        );
        check!(SslOpenProvider, *mut usize, *const u16, u32);
        check!(SslFreeObject, usize, u32);
        check!(SslIncrementProviderReferenceCount, usize);
        check!(SslDecrementProviderReferenceCount, usize);
        check!(SslFreeBuffer, *mut c_void);
        check!(
            SslEnumCipherSuites,
            usize,
            usize,
            *mut *mut NCryptSslCipherSuite,
            *mut *mut c_void,
            u32
        );
        check!(
            SslLookupCipherSuiteInfo,
            usize,
            u32,
            u32,
            u32,
            *mut NCryptSslCipherSuite,
            u32
        );
        check!(
            SslGetCipherSuitePRFHashAlgorithm,
            usize,
            u32,
            u32,
            u32,
            *mut u16,
            u32
        );
    }

    #[test]
    fn protocol_provider_and_buffer_ownership_is_distinct_from_storage() {
        unsafe {
            let mut raw = [0x55u8; 16];
            let count = raw.as_mut_ptr().add(1).cast::<u32>();
            let list = raw.as_mut_ptr().add(7).cast::<*mut NCryptProviderName>();
            assert_eq!(
                SslEnumProtocolProviders(ptr::null_mut(), list, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslEnumProtocolProviders(count, raw.as_mut_ptr().add(4).cast(), 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(SslEnumProtocolProviders(count, list, 1), NTE_BAD_FLAGS);
            assert_eq!(raw, [0x55; 16]);
            assert_eq!(SslEnumProtocolProviders(count, list, 0), ERROR_SUCCESS);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!((raw[0], raw[5], raw[6], raw[15]), (0x55, 0x55, 0x55, 0x55));

            let providers = list.read_unaligned();
            let entry = providers.read_unaligned();
            assert_eq!(from_wide(entry.psz_name), MS_SCHANNEL_PROVIDER);
            assert!(from_wide(entry.psz_comment).contains("metadata"));
            let mut handle = usize::MAX;
            assert_eq!(SslFreeBuffer(ptr::null_mut()), NTE_INVALID_PARAMETER);
            assert_eq!(
                SslOpenProvider(ptr::null_mut(), ptr::null(), 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(SslOpenProvider(&mut handle, ptr::null(), 1), NTE_BAD_FLAGS);
            assert_eq!(handle, 0);
            let ksp = w(&MS_KEY_STORAGE_PROVIDER.to_ascii_uppercase());
            assert_eq!(
                NCryptOpenStorageProvider(&mut handle, ksp.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(SslFreeObject(handle, 0), NTE_INVALID_HANDLE);
            assert_eq!(NCryptFreeObject(handle), ERROR_SUCCESS);
            assert_eq!(
                SslOpenProvider(&mut handle, w(MS_KEY_STORAGE_PROVIDER).as_ptr(), 0),
                NTE_BAD_PROVIDER
            );
            assert_eq!(
                NCryptOpenStorageProvider(&mut handle, entry.psz_name, 0),
                NTE_BAD_PROVIDER
            );
            assert_eq!(handle, 0);
            assert_eq!(
                SslOpenProvider(&mut handle, entry.psz_name, 0),
                ERROR_SUCCESS
            );
            assert_ne!(handle, 0);
            assert_eq!(NCryptFreeObject(handle), NTE_INVALID_HANDLE);
            assert_eq!(NCryptFreeBuffer(providers.cast()), NTE_INVALID_PARAMETER);
            crate::misc::bcrypt::BCryptFreeBuffer(providers.cast());
            assert_eq!(from_wide(entry.psz_name), MS_SCHANNEL_PROVIDER);
            assert_eq!(SslFreeBuffer(providers.cast()), ERROR_SUCCESS);
            assert_eq!(SslFreeBuffer(providers.cast()), NTE_INVALID_PARAMETER);
            assert_eq!(SslFreeObject(handle, 1), NTE_BAD_FLAGS);
            assert_eq!(SslIncrementProviderReferenceCount(handle), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(handle, 0), ERROR_SUCCESS);
            assert_eq!(SslDecrementProviderReferenceCount(handle), ERROR_SUCCESS);
            assert_eq!(
                SslIncrementProviderReferenceCount(handle),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslDecrementProviderReferenceCount(handle),
                NTE_INVALID_HANDLE
            );
            assert_eq!(SslFreeObject(handle, 0), NTE_INVALID_HANDLE);
        }
    }

    #[test]
    fn closing_the_provider_preserves_caller_owned_rows_and_cursor_cleanup() {
        unsafe {
            let (mut provider, mut other) = (0, 0);
            let (mut row, mut cursor) = (ptr::null_mut(), ptr::null_mut());
            assert_eq!(
                SslOpenProvider(&mut provider, ptr::null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(SslIncrementProviderReferenceCount(provider), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(provider, 0), ERROR_SUCCESS);
            assert_eq!(
                SslEnumCipherSuites(provider, 0, &mut row, &mut cursor, 0),
                ERROR_SUCCESS
            );
            let first = row.read_unaligned();
            let saved = cursor;
            assert_eq!(SslDecrementProviderReferenceCount(provider), ERROR_SUCCESS);
            assert_eq!(SslOpenProvider(&mut other, ptr::null(), 0), ERROR_SUCCESS);
            assert_ne!(other, provider);
            let mut next = ptr::null_mut();
            assert_eq!(
                SslEnumCipherSuites(provider, 0, &mut next, &mut cursor, 0),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslEnumCipherSuites(other, 0, &mut next, &mut cursor, 0),
                NTE_INVALID_PARAMETER
            );
            assert!(next.is_null());
            assert_eq!(cursor, saved);
            assert_eq!(NCryptFreeBuffer(cursor), NTE_INVALID_PARAMETER);
            assert_eq!(SslFreeBuffer(cursor), ERROR_SUCCESS);
            assert_eq!(SslFreeBuffer(cursor), NTE_INVALID_PARAMETER);
            assert_eq!(row.read_unaligned(), first);
            assert_eq!(SslFreeBuffer(row.cast()), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(other, 0), ERROR_SUCCESS);
        }
    }

    #[test]
    fn protocol_enumeration_lookup_and_stale_cursor_rejection() {
        unsafe {
            let (mut provider, mut other) = (0, 0);
            assert_eq!(
                SslOpenProvider(&mut provider, ptr::null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(SslOpenProvider(&mut other, ptr::null(), 0), ERROR_SUCCESS);
            assert_ne!(provider, other);

            let mut raw = [0x5au8; 20];
            let cursor = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let out = raw.as_mut_ptr().add(11).cast::<*mut NCryptSslCipherSuite>();
            assert_eq!(
                SslEnumCipherSuites(provider, 0, raw.as_mut_ptr().add(8).cast(), cursor, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(raw, [0x5a; 20]);
            cursor.write_unaligned(ptr::null_mut());
            assert_eq!(
                SslEnumCipherSuites(provider, 0, out, cursor, 1),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                SslEnumCipherSuites(provider, usize::MAX, out, cursor, 0),
                NTE_NOT_SUPPORTED
            );
            assert!(cursor.read_unaligned().is_null() && out.read_unaligned().is_null());

            let mut buffer = [0xa5u8; 678];
            let info = buffer.as_mut_ptr().add(1).cast::<NCryptSslCipherSuite>();
            assert_eq!(
                SslLookupCipherSuiteInfo(provider, 0x0303, 0x1301, 0, info, 0),
                NTE_NOT_FOUND
            );
            assert_eq!(
                SslLookupCipherSuiteInfo(provider, 0x0304, 0x1301, 1, info, 0),
                NTE_NOT_SUPPORTED
            );
            assert_eq!(buffer, [0xa5; 678]);
            let mut prf = [0xa5u8; 130];
            let hash = prf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                SslGetCipherSuitePRFHashAlgorithm(provider, 0x304, 0x1301, 0, ptr::null_mut(), 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslGetCipherSuitePRFHashAlgorithm(provider, 0x304, 0x1301, 0, hash, 1),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                SslGetCipherSuitePRFHashAlgorithm(0, 0x304, 0x1301, 0, hash, 0),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslGetCipherSuitePRFHashAlgorithm(provider, 0x303, 0x1301, 0, hash, 0),
                NTE_NOT_FOUND
            );
            assert_eq!(prf, [0xa5; 130]);

            for suite in &crate::net_tls::crypto_provider().cipher_suites {
                assert_eq!(
                    SslEnumCipherSuites(provider, 0, out, cursor, 0),
                    ERROR_SUCCESS
                );
                let row = out.read_unaligned();
                assert!(!row.is_null() && !cursor.read_unaligned().is_null());
                let record = row.read_unaligned();
                assert_eq!(record.protocol, u16::from(suite.version().version) as u32);
                assert_eq!(record.suite, u16::from(suite.suite()) as u32);
                assert_eq!(record.base_suite, record.suite);
                assert_eq!(
                    from_wide(record.suite_name.as_ptr()),
                    suite
                        .suite()
                        .as_str()
                        .unwrap()
                        .replacen("TLS13_", "TLS_", 1)
                );
                if record.protocol == 0x0304 {
                    assert_eq!((record.exchange[0], record.certificate[0]), (0, 0));
                } else {
                    assert_eq!(from_wide(record.exchange.as_ptr()), "ECDH");
                    assert_eq!(
                        (record.min_exchange_len, record.max_exchange_len),
                        (256, 384)
                    );
                }
                match record.suite {
                    0x1303 | 0xCCA8 | 0xCCA9 => {
                        assert_eq!(from_wide(record.cipher.as_ptr()), "CHACHA20_POLY1305");
                        assert_eq!((record.cipher_len, record.block_len), (256, 1));
                    }
                    0x1301 | 0xC02F | 0xC02B => {
                        assert_eq!(from_wide(record.cipher.as_ptr()), "AES");
                        assert_eq!((record.cipher_len, record.block_len), (128, 16));
                    }
                    0x1302 | 0xC030 | 0xC02C => {
                        assert_eq!(from_wide(record.cipher.as_ptr()), "AES");
                        assert_eq!((record.cipher_len, record.block_len), (256, 16));
                    }
                    id => panic!("unexpected suite {id:#x}"),
                }
                assert_eq!(
                    SslLookupCipherSuiteInfo(provider, record.protocol, record.suite, 0, info, 0),
                    ERROR_SUCCESS
                );
                assert_eq!(info.read_unaligned(), record);
                assert_eq!(
                    SslGetCipherSuitePRFHashAlgorithm(
                        provider,
                        record.protocol,
                        record.suite,
                        0,
                        hash,
                        0
                    ),
                    ERROR_SUCCESS
                );
                let name = suite.suite().as_str().unwrap();
                assert_eq!(from_wide(hash), name.rsplit('_').next().unwrap());
                assert_eq!((record.hash[0], record.hash_len), (0, 0));
                assert_eq!((prf[0], prf[15], prf[129]), (0xa5, 0xa5, 0xa5));
                assert_eq!((buffer[0], buffer[677]), (0xa5, 0xa5));
                assert_eq!(SslFreeBuffer(row.cast()), ERROR_SUCCESS);
                let saved = cursor.read_unaligned();
                assert_eq!(
                    SslEnumCipherSuites(other, 0, out, cursor, 0),
                    NTE_INVALID_PARAMETER
                );
                assert_eq!(cursor.read_unaligned(), saved);
            }
            assert_eq!(
                SslEnumCipherSuites(provider, 0, out, cursor, 0),
                NTE_NO_MORE_ITEMS
            );
            assert!(out.read_unaligned().is_null());
            let saved = cursor.read_unaligned();
            crate::misc::bcrypt::BCryptFreeBuffer(saved);
            assert_eq!(SslFreeBuffer(saved), ERROR_SUCCESS);
            assert_eq!(
                SslEnumCipherSuites(provider, 0, out, cursor, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(SslFreeBuffer(saved), NTE_INVALID_PARAMETER);
            assert_eq!(SslFreeObject(provider, 0), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(other, 0), ERROR_SUCCESS);
            assert_eq!(
                SslEnumCipherSuites(provider, 0, out, cursor, 0),
                NTE_INVALID_HANDLE
            );
            assert_eq!((raw[0], raw[9], raw[10], raw[19]), (0x5a, 0x5a, 0x5a, 0x5a));
        }
    }
}
