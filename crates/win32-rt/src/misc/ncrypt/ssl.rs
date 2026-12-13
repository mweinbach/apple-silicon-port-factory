//! Local protocol-provider metadata. Wine 12.0-rc2 dlls/ncrypt/ncrypt.spec
//! (Wine project authors, LGPL-2.1-or-later) lists these names as stubs.
//! Signatures and NCRYPT_SSL_CIPHER_SUITE follow Windows SDK sslprovider.h.
//! These handles give access to Schannel's enabled suite catalog only. They
//! cannot be used as storage providers, key handles or live connections.

use super::{
    NCryptProviderName, ERROR_SUCCESS, NTE_BAD_FLAGS, NTE_BAD_PROVIDER, NTE_BUFFER_TOO_SMALL,
    NTE_INVALID_HANDLE, NTE_INVALID_PARAMETER, NTE_NOT_FOUND, NTE_NOT_SUPPORTED, NTE_NO_MEMORY,
    NTE_NO_MORE_ITEMS, SECURITY_STATUS, STATE,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::bcrypt::Digest;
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

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptSslCipherLengths {
    pub cb_length: u32,
    pub dw_header_len: u32,
    pub dw_fixed_trailer_len: u32,
    pub dw_max_variable_trailer_len: u32,
    pub dw_flags: u32,
}

const _: () = assert!(std::mem::size_of::<NCryptSslCipherLengths>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NCryptSslEccCurve {
    pub sz_curve_name: [u16; 255],
    pub sz_oid: [u8; 255],
    pub dw_public_key_length: u32,
    pub dw_curve_type: u32,
    pub dw_flags: u32,
}

const _: () = {
    assert!(std::mem::size_of::<NCryptSslEccCurve>() == 780);
    assert!(std::mem::offset_of!(NCryptSslEccCurve, sz_oid) == 510);
    assert!(std::mem::offset_of!(NCryptSslEccCurve, dw_public_key_length) == 768);
};

const MAX_HANDSHAKE_TRANSCRIPT: usize = 16 * 1024 * 1024;
const NCRYPT_IMPL_SOFTWARE_FLAG: u32 = 2;

pub(super) struct HandshakeHash {
    provider: usize,
    protocol: u32,
    digest: Digest,
    transcript: Vec<u8>,
}

// Allocate IDs in NCrypt's existing handle namespace, but keep distinct
// ownership for SslFreeObject and SslFreeBuffer, including enumeration state.
#[derive(Default)]
pub(super) struct ProtocolState {
    providers: HashMap<usize, u32>,          // reference counts
    cursors: HashMap<usize, (usize, usize)>, // provider, next suite index
    buffers: HashSet<usize>,
    hashes: HashMap<usize, HandshakeHash>,
}

fn wide_field<const N: usize>(name: &str) -> Option<[u16; N]> {
    let mut result = [0; N];
    for (i, unit) in name.encode_utf16().chain([0]).enumerate() {
        *result.get_mut(i)? = unit;
    }
    Some(result)
}

fn ascii_field<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = text.as_bytes();
    if bytes.len() >= N {
        return None;
    }
    let mut result = [0; N];
    result[..bytes.len()].copy_from_slice(bytes);
    Some(result)
}

fn field(name: &str) -> Option<[u16; 64]> {
    wide_field(name)
}

static CURVES: LazyLock<Vec<NCryptSslEccCurve>> = LazyLock::new(|| {
    let provider = crate::net_tls::crypto_provider();
    let mut seen = HashSet::new();
    provider
        .kx_groups
        .iter()
        .filter_map(|group| {
            let id = group.name();
            if !seen.insert(u16::from(id)) {
                return None;
            }
            let (name, oid, bits, curve_type) = match id {
                rustls::NamedGroup::secp256r1 => ("nistP256", "1.2.840.10045.3.1.7", 256, 1),
                rustls::NamedGroup::secp384r1 => ("nistP384", "1.3.132.0.34", 384, 1),
                rustls::NamedGroup::secp521r1 => ("nistP521", "1.3.132.0.35", 521, 1),
                rustls::NamedGroup::X25519 => ("curve25519", "1.3.101.110", 255, 3),
                _ => return None,
            };
            Some(NCryptSslEccCurve {
                sz_curve_name: wide_field(name)?,
                sz_oid: ascii_field(oid)?,
                dw_public_key_length: bits,
                dw_curve_type: curve_type,
                dw_flags: 0,
            })
        })
        .collect()
});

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
    overlapping_span(
        a as usize,
        std::mem::size_of::<T>(),
        b as usize,
        std::mem::size_of::<U>(),
    )
}

fn overlapping_span(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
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
    {
        let mut state = defer_lock(&STATE);
        if state.ssl.hashes.remove(&handle).is_some() {
            return ERROR_SUCCESS;
        }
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

pub unsafe extern "win64" fn SslLookupCipherLengths(
    provider: usize,
    protocol: u32,
    suite: u32,
    key_type: u32,
    out: *mut NCryptSslCipherLengths,
    out_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let entry = match lookup_suite(provider, protocol, suite, key_type, flags) {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    if (out_len as usize) < std::mem::size_of::<NCryptSslCipherLengths>() {
        return NTE_BUFFER_TOO_SMALL;
    }
    // AEAD record overhead per RFC 5288 §3 (TLS 1.2 AES-GCM: 8-byte explicit
    // nonce + 16-byte tag), RFC 7905 §2 (TLS 1.2 ChaCha20-Poly1305: 16-byte
    // tag), and RFC 8446 §5.2 (TLS 1.3: 1-byte inner content type + 16-byte tag).
    let (dw_header_len, dw_fixed_trailer_len) = match entry.row.protocol {
        0x0304 => (0, 17),
        0x0303 if entry.name.contains("_GCM_") => (8, 16),
        0x0303 if entry.name.contains("_CHACHA20_POLY1305_") => (0, 16),
        _ => return NTE_NOT_SUPPORTED,
    };
    out.write_unaligned(NCryptSslCipherLengths {
        cb_length: std::mem::size_of::<NCryptSslCipherLengths>() as u32,
        dw_header_len,
        dw_fixed_trailer_len,
        dw_max_variable_trailer_len: 0,
        dw_flags: 0,
    });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslEnumEccCurves(
    provider: usize,
    count: *mut u32,
    out: *mut *mut NCryptSslEccCurve,
    flags: u32,
) -> SECURITY_STATUS {
    if count.is_null() || out.is_null() || overlapping(count, out) {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    if CURVES.is_empty() {
        return NTE_NOT_SUPPORTED;
    }
    let Some(bytes) = CURVES
        .len()
        .checked_mul(std::mem::size_of::<NCryptSslEccCurve>())
    else {
        return NTE_NO_MEMORY;
    };
    let buf = crate::heap::alloc(bytes, false).cast::<NCryptSslEccCurve>();
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }
    for (i, curve) in CURVES.iter().enumerate() {
        buf.add(i).write_unaligned(*curve);
    }
    {
        let mut state = defer_lock(&STATE);
        if state.ssl.buffers.try_reserve(1).is_err() {
            drop(state);
            crate::heap::free(buf.cast());
            return NTE_NO_MEMORY;
        }
        state.ssl.buffers.insert(buf as usize);
    }
    count.write_unaligned(CURVES.len() as u32);
    out.write_unaligned(buf);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslGetProviderProperty(
    provider: usize,
    property: *const u16,
    output: *mut *mut u8,
    output_len: *mut u32,
    enum_state: *mut *mut c_void,
    flags: u32,
) -> SECURITY_STATUS {
    if property.is_null()
        || output.is_null()
        || output_len.is_null()
        || overlapping(output, output_len)
        || (!enum_state.is_null()
            && (overlapping(output, enum_state) || overlapping(output_len, enum_state)))
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    if !enum_state.is_null() && !enum_state.read_unaligned().is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let prop = crate::strings::read_wide_z(property, 256);
    let data: Vec<u8> = match prop.as_str() {
        "Name" => super::wide_bytes(MS_SCHANNEL_PROVIDER),
        "Impl Type" => NCRYPT_IMPL_SOFTWARE_FLAG.to_le_bytes().to_vec(),
        "Version" => 0x0001_0000u32.to_le_bytes().to_vec(),
        _ => return NTE_NOT_SUPPORTED,
    };
    let buf = crate::heap::alloc(data.len(), false).cast::<u8>();
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }
    ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
    {
        let mut state = defer_lock(&STATE);
        if state.ssl.buffers.try_reserve(1).is_err() {
            drop(state);
            crate::heap::free(buf.cast());
            return NTE_NO_MEMORY;
        }
        state.ssl.buffers.insert(buf as usize);
    }
    output.write_unaligned(buf);
    output_len.write_unaligned(data.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslCreateHandshakeHash(
    provider: usize,
    out: *mut usize,
    protocol: u32,
    suite: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    out.write_unaligned(0);
    let entry = match lookup_suite(provider, protocol, suite, 0, flags) {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    let digest = match entry.prf {
        "SHA256" => Digest::Sha256,
        "SHA384" => Digest::Sha384,
        _ => return NTE_NOT_SUPPORTED,
    };
    let handle = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        if state.ssl.hashes.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let handle = state.alloc_handle();
        state.ssl.hashes.insert(
            handle,
            HandshakeHash {
                provider,
                protocol,
                digest,
                transcript: Vec::new(),
            },
        );
        handle
    };
    out.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslHashHandshake(
    provider: usize,
    hash: usize,
    input: *const u8,
    input_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let len = input_len as usize;
    if len != 0 && (input.is_null() || inaccessible(input as usize, len, false).is_some()) {
        return NTE_INVALID_PARAMETER;
    }
    let mut state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    let Some(entry) = state.ssl.hashes.get_mut(&hash) else {
        return NTE_INVALID_HANDLE;
    };
    if entry.provider != provider {
        return NTE_INVALID_HANDLE;
    }
    if len != 0 {
        let Some(total) = entry.transcript.len().checked_add(len) else {
            return NTE_NO_MEMORY;
        };
        if total > MAX_HANDSHAKE_TRANSCRIPT || entry.transcript.try_reserve(len).is_err() {
            return NTE_NO_MEMORY;
        }
        entry
            .transcript
            .extend_from_slice(std::slice::from_raw_parts(input, len));
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslComputeSessionHash(
    provider: usize,
    hash: usize,
    protocol: u32,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    let Some(entry) = state.ssl.hashes.get(&hash) else {
        return NTE_INVALID_HANDLE;
    };
    if entry.provider != provider {
        return NTE_INVALID_HANDLE;
    }
    if protocol != entry.protocol {
        return NTE_INVALID_PARAMETER;
    }
    let need = entry.digest.len() as u32;
    if output.is_null() {
        drop(state);
        result_len.write_unaligned(need);
        return ERROR_SUCCESS;
    }
    if output_len < need {
        drop(state);
        result_len.write_unaligned(need);
        return NTE_BUFFER_TOO_SMALL;
    }
    if inaccessible(output as usize, need as usize, true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    let digest = entry.digest.hash(&entry.transcript);
    drop(state);
    ptr::copy_nonoverlapping(digest.as_ptr(), output, digest.len());
    result_len.write_unaligned(need);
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
        check!(
            SslLookupCipherLengths,
            usize,
            u32,
            u32,
            u32,
            *mut NCryptSslCipherLengths,
            u32,
            u32
        );
        check!(
            SslEnumEccCurves,
            usize,
            *mut u32,
            *mut *mut NCryptSslEccCurve,
            u32
        );
        check!(
            SslGetProviderProperty,
            usize,
            *const u16,
            *mut *mut u8,
            *mut u32,
            *mut *mut c_void,
            u32
        );
        check!(SslCreateHandshakeHash, usize, *mut usize, u32, u32, u32);
        check!(SslHashHandshake, usize, usize, *const u8, u32, u32);
        check!(
            SslComputeSessionHash,
            usize,
            usize,
            u32,
            *mut u8,
            u32,
            *mut u32,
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

    #[test]
    fn cipher_lengths_ecc_curves_provider_properties_and_handshake_hash() {
        unsafe {
            let (mut provider, mut other) = (0usize, 0usize);
            assert_eq!(
                SslOpenProvider(&mut provider, ptr::null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(SslOpenProvider(&mut other, ptr::null(), 0), ERROR_SUCCESS);

            // SslLookupCipherLengths with unaligned buffer and guard bytes.
            let mut len_buf = [0xa5u8; 22];
            let lengths = len_buf.as_mut_ptr().add(1).cast::<NCryptSslCipherLengths>();
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0xC02F, 0, ptr::null_mut(), 20, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0xC02F, 0, lengths, 19, 0),
                NTE_BUFFER_TOO_SMALL
            );
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0xC02F, 0, lengths, 20, 1),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0x1301, 0, lengths, 20, 0),
                NTE_NOT_FOUND
            );
            assert_eq!(len_buf, [0xa5; 22]);

            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0xC02F, 0, lengths, 20, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                lengths.read_unaligned(),
                NCryptSslCipherLengths {
                    cb_length: 20,
                    dw_header_len: 8,
                    dw_fixed_trailer_len: 16,
                    dw_max_variable_trailer_len: 0,
                    dw_flags: 0,
                }
            );
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0303, 0xCCA8, 0, lengths, 20, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                lengths.read_unaligned(),
                NCryptSslCipherLengths {
                    cb_length: 20,
                    dw_header_len: 0,
                    dw_fixed_trailer_len: 16,
                    dw_max_variable_trailer_len: 0,
                    dw_flags: 0,
                }
            );
            assert_eq!(
                SslLookupCipherLengths(provider, 0x0304, 0x1301, 0, lengths, 20, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                lengths.read_unaligned(),
                NCryptSslCipherLengths {
                    cb_length: 20,
                    dw_header_len: 0,
                    dw_fixed_trailer_len: 17,
                    dw_max_variable_trailer_len: 0,
                    dw_flags: 0,
                }
            );
            assert_eq!((len_buf[0], len_buf[21]), (0xa5, 0xa5));

            // SslEnumEccCurves with unaligned outputs, overlap rejection, and SslFreeBuffer ownership.
            let mut curve_raw = [0x55u8; 16];
            let ccount = curve_raw.as_mut_ptr().add(1).cast::<u32>();
            let clist = curve_raw
                .as_mut_ptr()
                .add(7)
                .cast::<*mut NCryptSslEccCurve>();
            assert_eq!(
                SslEnumEccCurves(provider, ccount, curve_raw.as_mut_ptr().add(4).cast(), 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(SslEnumEccCurves(0, ccount, clist, 0), NTE_INVALID_HANDLE);
            assert_eq!(SslEnumEccCurves(provider, ccount, clist, 1), NTE_BAD_FLAGS);
            assert_eq!(curve_raw, [0x55; 16]);
            assert_eq!(SslEnumEccCurves(provider, ccount, clist, 0), ERROR_SUCCESS);
            let n_curves = ccount.read_unaligned() as usize;
            assert!(n_curves >= 2);
            let arr = clist.read_unaligned();
            let mut names = Vec::new();
            for i in 0..n_curves {
                let item = arr.add(i).read_unaligned();
                names.push(from_wide(item.sz_curve_name.as_ptr()));
                assert_ne!(item.sz_oid[0], 0);
                assert!(matches!(item.dw_curve_type, 1 | 3));
            }
            assert!(names.iter().any(|n| n == "nistP256"));
            assert!(names.iter().any(|n| n == "nistP384"));
            assert_eq!(NCryptFreeBuffer(arr.cast()), NTE_INVALID_PARAMETER);
            assert_eq!(SslFreeBuffer(arr.cast()), ERROR_SUCCESS);
            assert_eq!(SslFreeBuffer(arr.cast()), NTE_INVALID_PARAMETER);
            assert_eq!((curve_raw[0], curve_raw[5], curve_raw[6], curve_raw[15]), (0x55, 0x55, 0x55, 0x55));

            // SslGetProviderProperty for Name, Impl Type, Version, and unknown property.
            let mut prop_raw = [0x5au8; 16];
            let p_out = prop_raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let p_len = prop_raw.as_mut_ptr().add(11).cast::<u32>();
            let mut enum_state: *mut c_void = ptr::null_mut();
            assert_eq!(
                SslGetProviderProperty(
                    provider,
                    w("Name").as_ptr(),
                    p_out,
                    p_len,
                    &mut enum_state,
                    0
                ),
                ERROR_SUCCESS
            );
            let name_ptr = p_out.read_unaligned();
            let name_len = p_len.read_unaligned() as usize;
            assert_eq!(from_wide(name_ptr.cast()), MS_SCHANNEL_PROVIDER);
            assert_eq!(name_len, (MS_SCHANNEL_PROVIDER.len() + 1) * 2);
            assert_eq!(SslFreeBuffer(name_ptr.cast()), ERROR_SUCCESS);

            assert_eq!(
                SslGetProviderProperty(
                    provider,
                    w("Impl Type").as_ptr(),
                    p_out,
                    p_len,
                    ptr::null_mut(),
                    0
                ),
                ERROR_SUCCESS
            );
            let impl_ptr = p_out.read_unaligned();
            assert_eq!(p_len.read_unaligned(), 4);
            assert_eq!(impl_ptr.cast::<u32>().read_unaligned(), NCRYPT_IMPL_SOFTWARE_FLAG);
            assert_eq!(SslFreeBuffer(impl_ptr.cast()), ERROR_SUCCESS);

            assert_eq!(
                SslGetProviderProperty(
                    provider,
                    w("Version").as_ptr(),
                    p_out,
                    p_len,
                    ptr::null_mut(),
                    0
                ),
                ERROR_SUCCESS
            );
            let ver_ptr = p_out.read_unaligned();
            assert_eq!(p_len.read_unaligned(), 4);
            assert_eq!(ver_ptr.cast::<u32>().read_unaligned(), 0x0001_0000);
            assert_eq!(SslFreeBuffer(ver_ptr.cast()), ERROR_SUCCESS);

            assert_eq!(
                SslGetProviderProperty(
                    provider,
                    w("UnsupportedProperty").as_ptr(),
                    p_out,
                    p_len,
                    ptr::null_mut(),
                    0
                ),
                NTE_NOT_SUPPORTED
            );
            assert_eq!((prop_raw[0], prop_raw[9], prop_raw[10], prop_raw[15]), (0x5a, 0x5a, 0x5a, 0x5a));

            // SslCreateHandshakeHash + SslHashHandshake + SslComputeSessionHash (SHA-256 & SHA-384).
            let mut h_sha256 = 0usize;
            assert_eq!(
                SslCreateHandshakeHash(provider, &mut h_sha256, 0x0303, 0xC02F, 0),
                ERROR_SUCCESS
            );
            assert_ne!(h_sha256, 0);
            assert_eq!(
                SslIncrementProviderReferenceCount(h_sha256),
                NTE_INVALID_HANDLE
            );
            assert_eq!(NCryptFreeObject(h_sha256), NTE_INVALID_HANDLE);
            assert_eq!(
                SslHashHandshake(other, h_sha256, b"abc".as_ptr(), 3, 0),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                SslHashHandshake(provider, h_sha256, b"a".as_ptr(), 1, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslHashHandshake(provider, h_sha256, b"bc".as_ptr(), 2, 0),
                ERROR_SUCCESS
            );

            let mut out_len = 0u32;
            assert_eq!(
                SslComputeSessionHash(provider, h_sha256, 0x0304, ptr::null_mut(), 0, &mut out_len, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslComputeSessionHash(provider, h_sha256, 0x0303, ptr::null_mut(), 0, &mut out_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(out_len, 32);

            let mut digest_buf = [0xa5u8; 34];
            assert_eq!(
                SslComputeSessionHash(
                    provider,
                    h_sha256,
                    0x0303,
                    digest_buf.as_mut_ptr().add(1),
                    31,
                    &mut out_len,
                    0
                ),
                NTE_BUFFER_TOO_SMALL
            );
            assert_eq!(out_len, 32);
            assert_eq!(digest_buf, [0xa5; 34]);

            assert_eq!(
                SslComputeSessionHash(
                    provider,
                    h_sha256,
                    0x0303,
                    digest_buf.as_mut_ptr().add(1),
                    32,
                    &mut out_len,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out_len, 32);
            assert_eq!(&digest_buf[1..33], Digest::Sha256.hash(b"abc").as_slice());
            assert_eq!((digest_buf[0], digest_buf[33]), (0xa5, 0xa5));

            // Non-destructive: hashing more bytes updates the transcript hash.
            assert_eq!(
                SslHashHandshake(provider, h_sha256, b"d".as_ptr(), 1, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslComputeSessionHash(
                    provider,
                    h_sha256,
                    0x0303,
                    digest_buf.as_mut_ptr().add(1),
                    32,
                    &mut out_len,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&digest_buf[1..33], Digest::Sha256.hash(b"abcd").as_slice());

            assert_eq!(SslFreeObject(h_sha256, 0), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(h_sha256, 0), NTE_INVALID_HANDLE);

            let mut h_sha384 = 0usize;
            assert_eq!(
                SslCreateHandshakeHash(provider, &mut h_sha384, 0x0304, 0x1302, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslHashHandshake(provider, h_sha384, b"tls13".as_ptr(), 5, 0),
                ERROR_SUCCESS
            );
            let mut d384 = [0u8; 48];
            assert_eq!(
                SslComputeSessionHash(provider, h_sha384, 0x0304, d384.as_mut_ptr(), 48, &mut out_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(out_len, 48);
            assert_eq!(d384.as_slice(), Digest::Sha384.hash(b"tls13").as_slice());
            assert_eq!(SslFreeObject(h_sha384, 0), ERROR_SUCCESS);

            assert_eq!(SslFreeObject(provider, 0), ERROR_SUCCESS);
            assert_eq!(SslFreeObject(other, 0), ERROR_SUCCESS);
        }
    }
}
