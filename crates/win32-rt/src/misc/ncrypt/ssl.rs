//! Local CNG SSL protocol provider (`sslprovider.h`, `ncrypt.dll` / `ncryptsslp.dll`).
//! Wine 12.0-rc2 dlls/ncrypt/ncrypt.spec (Wine project authors, LGPL-2.1-or-later)
//! lists these names as stubs. Signatures, structures, and constants follow Windows SDK
//! `sslprovider.h` / `ncrypt.h` and TLS standards (RFC 5246, RFC 5288, RFC 5705,
//! RFC 5216, RFC 7627, RFC 7905, RFC 8439, RFC 8446).
//!
//! Security & scope boundaries:
//! - Guest-local only: operates exclusively on guest-created CNG/SSL keys, guest
//!   certificates, and caller-provided buffers; never performs network I/O or reads
//!   host secrets, host keychains, or host credentials.
//! - Uses process-local ephemeral CSPRNG key (`arc4random_buf`) for in-process
//!   `NCRYPT_OPAQUETRANSPORT_BLOB` integrity/encryption; no wire compatibility with
//!   Windows LSASS opaque blobs is claimed.
//! - Preserves full cryptographic signature verification and AEAD tag authentication.

use super::{
    map_ntstatus, p_hash, retain_certificate_key, KeyAlg, NCryptBuffer, NCryptBufferDesc,
    NCryptFreeObject, NCryptProviderName, NcryptObject, BCRYPT_ECDH_PUBLIC_P256_MAGIC,
    BCRYPT_ECDH_PUBLIC_P384_MAGIC, BCRYPT_ECDH_PUBLIC_P521_MAGIC, BCRYPT_ECDSA_PUBLIC_P256_MAGIC,
    BCRYPT_ECDSA_PUBLIC_P384_MAGIC, BCRYPT_ECDSA_PUBLIC_P521_MAGIC, BCRYPT_RSAPUBLIC_MAGIC,
    ERROR_SUCCESS, NTE_BAD_DATA, NTE_BAD_FLAGS, NTE_BAD_PROVIDER, NTE_BAD_SIGNATURE,
    NTE_BUFFER_TOO_SMALL, NTE_INTERNAL_ERROR, NTE_INVALID_HANDLE, NTE_INVALID_PARAMETER,
    NTE_NOT_FOUND, NTE_NOT_SUPPORTED, NTE_NO_MEMORY, NTE_NO_MORE_ITEMS, SECURITY_STATUS, STATE,
    STATUS_SUCCESS,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::bcrypt::{self, aes_gcm_crypt, Digest};
use crate::misc::crypt32::CryptAcquireCertificatePrivateKey;
use crate::thread::defer_lock;
use crate::types::{BOOL, FALSE};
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
const MAX_PACKET_INPUT: usize = 64 * 1024;
const MAX_EXPORT_KEYING_LEN: usize = 16 * 1024;
const NCRYPT_IMPL_SOFTWARE_FLAG: u32 = 2;

// Windows SDK sslprovider.h / ncrypt.h / winerror.h constants
const NTE_NO_KEY: SECURITY_STATUS = 0x8009_000Du32 as i32;
const NCRYPT_SSL_CLIENT_FLAG: u32 = 0x0000_0001;
const NCRYPT_SSL_SERVER_FLAG: u32 = 0x0000_0002;
const NCRYPT_SSL_SIGN_INCLUDE_HASHOID: u32 = 0x0000_0001;

const NCRYPTBUFFER_VERSION: u32 = 0;
const NCRYPTBUFFER_SSL_CLIENT_RANDOM: u32 = 20;
const NCRYPTBUFFER_SSL_SERVER_RANDOM: u32 = 21;
const NCRYPTBUFFER_SSL_HIGHEST_VERSION: u32 = 22;
const NCRYPTBUFFER_SSL_CLEAR_KEY: u32 = 23;
const NCRYPTBUFFER_SSL_SESSION_HASH: u32 = 25;

const CT_CHANGE_CIPHER_SPEC: u32 = 20;
const CT_ALERT: u32 = 21;
const CT_HANDSHAKE: u32 = 22;
const CT_APPLICATIONDATA: u32 = 23;

const TLS_CURVE_SECP256R1: u32 = 23;
const TLS_CURVE_SECP384R1: u32 = 24;
const TLS_CURVE_SECP521R1: u32 = 25;

const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
const CRYPT_ACQUIRE_COMPARE_KEY_FLAG: u32 = 0x0000_0004;
const CRYPT_ACQUIRE_SILENT_FLAG: u32 = 0x0000_0040;
const CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG: u32 = 0x0004_0000;
const CERT_NCRYPT_KEY_SPEC: u32 = 0xFFFF_FFFF;

const OPAQUE_MAGIC: &[u8; 4] = b"PFSL";
const OPAQUE_VERSION: u8 = 1;
const OPAQUE_KIND_MASTER: u8 = 1;
const OPAQUE_KIND_SESSION: u8 = 2;
const OPAQUE_HEADER_LEN: usize = 15; // 4 magic + 1 ver + 1 kind + 4 proto + 4 suite + 1 flag
const OPAQUE_NONCE_LEN: usize = 12;
const OPAQUE_TAG_LEN: usize = 16;

// Process-local ephemeral CSPRNG key for in-process NCRYPT_OPAQUETRANSPORT_BLOB.
static SSL_TRANSPORT_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0u8; 32];
    unsafe {
        libc::arc4random_buf(key.as_mut_ptr().cast::<c_void>(), key.len());
    }
    key
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AeadCipher {
    Aes128Gcm,
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl AeadCipher {
    fn key_len(self) -> usize {
        match self {
            Self::Aes128Gcm => 16,
            Self::Aes256Gcm | Self::ChaCha20Poly1305 => 32,
        }
    }

    fn iv_len(self) -> usize {
        match self {
            Self::Aes128Gcm | Self::Aes256Gcm => 4, // RFC 5288 §3 fixed implicit salt
            Self::ChaCha20Poly1305 => 12,           // RFC 7905 §2 96-bit IV
        }
    }

    fn alg_name(self) -> &'static str {
        match self {
            Self::Aes128Gcm | Self::Aes256Gcm => "AES",
            Self::ChaCha20Poly1305 => "CHACHA20_POLY1305",
        }
    }

    fn block_len(self) -> u32 {
        match self {
            Self::Aes128Gcm | Self::Aes256Gcm => 16,
            Self::ChaCha20Poly1305 => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SuiteCrypto {
    protocol: u32,
    suite: u32,
    cipher: AeadCipher,
    prf: Digest,
}

fn suite_crypto(protocol: u32, suite: u32) -> Option<SuiteCrypto> {
    let (cipher, prf) = match (protocol, suite) {
        (0x0303, 0xC02F | 0xC02B | 0x009C) => (AeadCipher::Aes128Gcm, Digest::Sha256),
        (0x0303, 0xC030 | 0xC02C | 0x009D) => (AeadCipher::Aes256Gcm, Digest::Sha384),
        (0x0303, 0xCCA8 | 0xCCA9) => (AeadCipher::ChaCha20Poly1305, Digest::Sha256),
        (0x0304, 0x1301) => (AeadCipher::Aes128Gcm, Digest::Sha256),
        (0x0304, 0x1302) => (AeadCipher::Aes256Gcm, Digest::Sha384),
        (0x0304, 0x1303) => (AeadCipher::ChaCha20Poly1305, Digest::Sha256),
        _ => return None,
    };
    Some(SuiteCrypto {
        protocol,
        suite,
        cipher,
        prf,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AsymmetricAlg {
    Rsa,
    EcdsaP256,
    EcdsaP384,
    EcdsaP521,
    EcdhP256,
    EcdhP384,
    EcdhP521,
}

impl AsymmetricAlg {
    fn from_key_alg(alg: KeyAlg) -> Option<Self> {
        match alg {
            KeyAlg::Rsa => Some(Self::Rsa),
            KeyAlg::EcdsaP256 => Some(Self::EcdsaP256),
            KeyAlg::EcdsaP384 => Some(Self::EcdsaP384),
            KeyAlg::EcdsaP521 => Some(Self::EcdsaP521),
            KeyAlg::EcdhP256 => Some(Self::EcdhP256),
            KeyAlg::EcdhP384 => Some(Self::EcdhP384),
            KeyAlg::EcdhP521 => Some(Self::EcdhP521),
            _ => None,
        }
    }

    fn alg_name(self) -> &'static str {
        match self {
            Self::Rsa => "RSA",
            Self::EcdsaP256 => "ECDSA_P256",
            Self::EcdsaP384 => "ECDSA_P384",
            Self::EcdsaP521 => "ECDSA_P521",
            Self::EcdhP256 => "ECDH_P256",
            Self::EcdhP384 => "ECDH_P384",
            Self::EcdhP521 => "ECDH_P521",
        }
    }

    fn alg_group(self) -> &'static str {
        match self {
            Self::Rsa => "RSA",
            Self::EcdsaP256 | Self::EcdsaP384 | Self::EcdsaP521 => "ECDSA",
            Self::EcdhP256 | Self::EcdhP384 | Self::EcdhP521 => "ECDH",
        }
    }

    fn curve_name(self) -> Option<&'static str> {
        match self {
            Self::Rsa => None,
            Self::EcdsaP256 | Self::EcdhP256 => Some("nistP256"),
            Self::EcdsaP384 | Self::EcdhP384 => Some("nistP384"),
            Self::EcdsaP521 | Self::EcdhP521 => Some("nistP521"),
        }
    }

    fn is_ecdh(self) -> bool {
        matches!(self, Self::EcdhP256 | Self::EcdhP384 | Self::EcdhP521)
    }

    fn is_ecdsa(self) -> bool {
        matches!(self, Self::EcdsaP256 | Self::EcdsaP384 | Self::EcdsaP521)
    }

    fn is_ecc(self) -> bool {
        !matches!(self, Self::Rsa)
    }
}

struct SecretBytes(Vec<u8>);

impl Drop for SecretBytes {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}

enum SslKeyKind {
    BcryptAsymmetric {
        bcrypt_key: usize,
        alg: AsymmetricAlg,
        bit_len: u32,
        has_private: bool,
    },
    CertPrivateKey {
        ncrypt_key: usize,
        bcrypt_key: usize,
        alg: AsymmetricAlg,
        bit_len: u32,
    },
    MasterKey {
        protocol: u32,
        suite: u32,
        cipher: AeadCipher,
        prf: Digest,
        is_server: bool,
        secret: SecretBytes,
    },
    SessionKey {
        protocol: u32,
        suite: u32,
        cipher: AeadCipher,
        is_write: bool,
        key: SecretBytes,
        iv: SecretBytes,
    },
}

pub(super) struct SslKey {
    provider: usize,
    kind: SslKeyKind,
}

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
    providers: HashMap<usize, u32>,                 // reference counts
    cursors: HashMap<usize, (usize, usize, usize)>, // (provider, private_key, next suite index)
    buffers: HashSet<usize>,
    hashes: HashMap<usize, HandshakeHash>,
    keys: HashMap<usize, SslKey>,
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
    let removed_key = {
        let mut state = defer_lock(&STATE);
        if state.ssl.hashes.remove(&handle).is_some() {
            return ERROR_SUCCESS;
        }
        state.ssl.keys.remove(&handle)
    };
    if let Some(key) = removed_key {
        match key.kind {
            SslKeyKind::BcryptAsymmetric { bcrypt_key, .. } => {
                if bcrypt_key != 0 {
                    let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
                }
            }
            SslKeyKind::CertPrivateKey { ncrypt_key, .. } => {
                if ncrypt_key != 0 {
                    let _ = NCryptFreeObject(ncrypt_key);
                }
            }
            SslKeyKind::MasterKey { .. } | SslKeyKind::SessionKey { .. } => {}
        }
        return ERROR_SUCCESS;
    }
    if super::notify175::free_pre_master_key(handle) {
        return ERROR_SUCCESS;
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
    let cert_filter: Option<&'static str> = if private_key == 0 {
        None
    } else {
        match state.ssl.keys.get(&private_key) {
            Some(key) if key.provider == provider => match key.kind {
                SslKeyKind::CertPrivateKey { alg, .. }
                | SslKeyKind::BcryptAsymmetric {
                    alg,
                    has_private: true,
                    ..
                } => match alg {
                    AsymmetricAlg::Rsa => Some("RSA"),
                    AsymmetricAlg::EcdsaP256
                    | AsymmetricAlg::EcdsaP384
                    | AsymmetricAlg::EcdsaP521 => Some("ECDSA"),
                    _ => return NTE_NOT_SUPPORTED,
                },
                _ => return NTE_NOT_SUPPORTED,
            },
            _ => return NTE_NOT_SUPPORTED,
        }
    };
    let mut index = if id == 0 {
        0
    } else {
        match state.ssl.cursors.get(&id) {
            Some(&(owner, saved_key, index)) if owner == provider && saved_key == private_key => {
                index
            }
            _ => return NTE_INVALID_PARAMETER,
        }
    };
    let suite = loop {
        let Some(candidate) = SUITES.get(index) else {
            return NTE_NO_MORE_ITEMS;
        };
        index += 1;
        let matches_cert = match cert_filter {
            None => true,
            Some(cert_alg) => {
                candidate.row.protocol == 0x0304
                    || candidate.row.certificate == field(cert_alg).unwrap_or([0; 64])
            }
        };
        if matches_cert {
            break candidate;
        }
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
    state.ssl.cursors.insert(id, (provider, private_key, index));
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
    if out.is_null() || inaccessible(out as usize, std::mem::size_of::<usize>(), true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    out.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(info) = suite_crypto(protocol, suite) else {
        if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        return NTE_NOT_FOUND;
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
                digest: info.prf,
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

// ---------------------------------------------------------------------------
// Internal helpers: RFC 8439 ChaCha20-Poly1305, TLS 1.3 HKDF-Expand-Label,
// NCryptBufferDesc parsing, BCrypt wrappers, OpaqueTransport, TLS 1.2 AEAD
// ---------------------------------------------------------------------------

#[inline]
fn chacha_qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut init = [0u32; 16];
    init[0] = 0x6170_7865;
    init[1] = 0x3320_646e;
    init[2] = 0x7962_2d32;
    init[3] = 0x6b20_6574;
    for i in 0..8 {
        init[4 + i] = u32::from_le_bytes([
            key[4 * i],
            key[4 * i + 1],
            key[4 * i + 2],
            key[4 * i + 3],
        ]);
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = u32::from_le_bytes([
            nonce[4 * i],
            nonce[4 * i + 1],
            nonce[4 * i + 2],
            nonce[4 * i + 3],
        ]);
    }
    let mut s = init;
    for _ in 0..10 {
        chacha_qr(&mut s, 0, 4, 8, 12);
        chacha_qr(&mut s, 1, 5, 9, 13);
        chacha_qr(&mut s, 2, 6, 10, 14);
        chacha_qr(&mut s, 3, 7, 11, 15);
        chacha_qr(&mut s, 0, 5, 10, 15);
        chacha_qr(&mut s, 1, 6, 11, 12);
        chacha_qr(&mut s, 2, 7, 8, 13);
        chacha_qr(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let w = s[i].wrapping_add(init[i]).to_le_bytes();
        out[4 * i..4 * i + 4].copy_from_slice(&w);
    }
    out
}

fn poly1305_mac(otk: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let mut r = [0u8; 16];
    r.copy_from_slice(&otk[..16]);
    r[3] &= 15;
    r[7] &= 15;
    r[11] &= 15;
    r[15] &= 15;
    r[4] &= 252;
    r[8] &= 252;
    r[12] &= 252;

    let r0 = (u32::from_le_bytes([r[0], r[1], r[2], r[3]]) & 0x03ff_ffff) as u64;
    let r1 = ((u32::from_le_bytes([r[3], r[4], r[5], r[6]]) >> 2) & 0x03ff_ffff) as u64;
    let r2 = ((u32::from_le_bytes([r[6], r[7], r[8], r[9]]) >> 4) & 0x03ff_ffff) as u64;
    let r3 = ((u32::from_le_bytes([r[9], r[10], r[11], r[12]]) >> 6) & 0x03ff_ffff) as u64;
    let r4 = ((u32::from_le_bytes([r[12], r[13], r[14], r[15]]) >> 8) & 0x03ff_ffff) as u64;

    let s1 = r1 * 5;
    let s2 = r2 * 5;
    let s3 = r3 * 5;
    let s4 = r4 * 5;

    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for chunk in msg.chunks(16) {
        let mut blk = [0u8; 17];
        blk[..chunk.len()].copy_from_slice(chunk);
        blk[chunk.len()] = 1;
        h0 += (u32::from_le_bytes([blk[0], blk[1], blk[2], blk[3]]) & 0x03ff_ffff) as u64;
        h1 += ((u32::from_le_bytes([blk[3], blk[4], blk[5], blk[6]]) >> 2) & 0x03ff_ffff) as u64;
        h2 += ((u32::from_le_bytes([blk[6], blk[7], blk[8], blk[9]]) >> 4) & 0x03ff_ffff) as u64;
        h3 += ((u32::from_le_bytes([blk[9], blk[10], blk[11], blk[12]]) >> 6) & 0x03ff_ffff) as u64;
        h4 += (u32::from_le_bytes([blk[13], blk[14], blk[15], blk[16]]) & 0x03ff_ffff) as u64;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut c = d0 >> 26;
        h0 = d0 & 0x03ff_ffff;
        d1 += c;
        c = d1 >> 26;
        h1 = d1 & 0x03ff_ffff;
        d2 += c;
        c = d2 >> 26;
        h2 = d2 & 0x03ff_ffff;
        d3 += c;
        c = d3 >> 26;
        h3 = d3 & 0x03ff_ffff;
        d4 += c;
        c = d4 >> 26;
        h4 = d4 & 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;
    }

    let mut c = h1 >> 26;
    h1 &= 0x03ff_ffff;
    h2 += c;
    c = h2 >> 26;
    h2 &= 0x03ff_ffff;
    h3 += c;
    c = h3 >> 26;
    h3 &= 0x03ff_ffff;
    h4 += c;
    c = h4 >> 26;
    h4 &= 0x03ff_ffff;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= 0x03ff_ffff;
    h1 += c;

    let mut g0 = h0 + 5;
    c = g0 >> 26;
    g0 &= 0x03ff_ffff;
    let mut g1 = h1 + c;
    c = g1 >> 26;
    g1 &= 0x03ff_ffff;
    let mut g2 = h2 + c;
    c = g2 >> 26;
    g2 &= 0x03ff_ffff;
    let mut g3 = h3 + c;
    c = g3 >> 26;
    g3 &= 0x03ff_ffff;
    let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);

    let mask = (g4 >> 63).wrapping_sub(1);
    h0 = (h0 & !mask) | (g0 & mask);
    h1 = (h1 & !mask) | (g1 & mask);
    h2 = (h2 & !mask) | (g2 & mask);
    h3 = (h3 & !mask) | (g3 & mask);
    h4 = (h4 & !mask) | (g4 & mask);

    let f = (h0 as u128)
        | ((h1 as u128) << 26)
        | ((h2 as u128) << 52)
        | ((h3 as u128) << 78)
        | ((h4 as u128) << 104);
    let s = u128::from_le_bytes(otk[16..32].try_into().unwrap());
    f.wrapping_add(s).to_le_bytes()
}

fn chacha20_poly1305_tag(otk: &[u8; 32], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let aad_pad = (16 - (aad.len() % 16)) % 16;
    let ct_pad = (16 - (ct.len() % 16)) % 16;
    let mut mac_data = Vec::with_capacity(aad.len() + aad_pad + ct.len() + ct_pad + 16);
    mac_data.extend_from_slice(aad);
    mac_data.resize(mac_data.len() + aad_pad, 0);
    mac_data.extend_from_slice(ct);
    mac_data.resize(mac_data.len() + ct_pad, 0);
    mac_data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_data.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305_mac(otk, &mac_data)
}

fn chacha20_poly1305_encrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> (Vec<u8>, [u8; 16]) {
    let block0 = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block0[..32]);

    let mut ct = Vec::with_capacity(plaintext.len());
    for (idx, chunk) in plaintext.chunks(64).enumerate() {
        let ks = chacha20_block(key, (idx as u32) + 1, nonce);
        for (&p, &k) in chunk.iter().zip(ks.iter()) {
            ct.push(p ^ k);
        }
    }
    let tag = chacha20_poly1305_tag(&otk, aad, &ct);
    (ct, tag)
}

fn chacha20_poly1305_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
    expected_tag: &[u8; 16],
) -> Option<Vec<u8>> {
    let block0 = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block0[..32]);

    let computed = chacha20_poly1305_tag(&otk, aad, ciphertext);
    let mut diff = 0u8;
    for (&a, &b) in computed.iter().zip(expected_tag.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }

    let mut pt = Vec::with_capacity(ciphertext.len());
    for (idx, chunk) in ciphertext.chunks(64).enumerate() {
        let ks = chacha20_block(key, (idx as u32) + 1, nonce);
        for (&c, &k) in chunk.iter().zip(ks.iter()) {
            pt.push(c ^ k);
        }
    }
    Some(pt)
}

fn hkdf_expand_label(
    digest: Digest,
    secret: &[u8],
    label: &[u8],
    context: &[u8],
    out_len: usize,
) -> Vec<u8> {
    let full_label_len = 6 + label.len();
    let mut info = Vec::with_capacity(2 + 1 + full_label_len + 1 + context.len());
    info.extend_from_slice(&(out_len as u16).to_be_bytes());
    info.push(full_label_len as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label);
    info.push(context.len() as u8);
    info.extend_from_slice(context);

    let mut out = Vec::with_capacity(out_len + digest.len());
    let mut t = Vec::new();
    let mut counter = 1u8;
    while out.len() < out_len {
        let mut msg = Vec::with_capacity(t.len() + info.len() + 1);
        msg.extend_from_slice(&t);
        msg.extend_from_slice(&info);
        msg.push(counter);
        t = digest.hmac(secret, &msg);
        out.extend_from_slice(&t);
        counter = counter.wrapping_add(1);
    }
    out.truncate(out_len);
    out
}

#[derive(Default)]
struct SslParams {
    client_random: Option<Vec<u8>>,
    server_random: Option<Vec<u8>>,
    highest_version: Option<u32>,
    clear_key: Option<Vec<u8>>,
    session_hash: Option<Vec<u8>>,
}

unsafe fn parse_ssl_params(desc_ptr: *const NCryptBufferDesc) -> Result<SslParams, SECURITY_STATUS> {
    if desc_ptr.is_null()
        || inaccessible(desc_ptr as usize, std::mem::size_of::<NCryptBufferDesc>(), false).is_some()
    {
        return Err(NTE_INVALID_PARAMETER);
    }
    let desc = desc_ptr.read_unaligned();
    if desc.ul_version != NCRYPTBUFFER_VERSION || desc.c_buffers > 64 {
        return Err(NTE_INVALID_PARAMETER);
    }
    let count = desc.c_buffers as usize;
    if count > 0 {
        let Some(total_bytes) = count.checked_mul(std::mem::size_of::<NCryptBuffer>()) else {
            return Err(NTE_INVALID_PARAMETER);
        };
        if desc.p_buffers.is_null()
            || inaccessible(desc.p_buffers as usize, total_bytes, false).is_some()
        {
            return Err(NTE_INVALID_PARAMETER);
        }
    }
    let mut parsed = SslParams::default();
    for i in 0..count {
        let buf = desc.p_buffers.add(i).read_unaligned();
        let len = buf.cb_buffer as usize;
        if len > 4096 {
            return Err(NTE_INVALID_PARAMETER);
        }
        let data = if len == 0 {
            Vec::new()
        } else {
            if buf.pv_buffer.is_null() || inaccessible(buf.pv_buffer as usize, len, false).is_some()
            {
                return Err(NTE_INVALID_PARAMETER);
            }
            std::slice::from_raw_parts(buf.pv_buffer.cast::<u8>(), len).to_vec()
        };
        match buf.buffer_type {
            NCRYPTBUFFER_SSL_CLIENT_RANDOM => {
                if parsed.client_random.is_some() || data.is_empty() {
                    return Err(NTE_INVALID_PARAMETER);
                }
                parsed.client_random = Some(data);
            }
            NCRYPTBUFFER_SSL_SERVER_RANDOM => {
                if parsed.server_random.is_some() || data.is_empty() {
                    return Err(NTE_INVALID_PARAMETER);
                }
                parsed.server_random = Some(data);
            }
            NCRYPTBUFFER_SSL_HIGHEST_VERSION => {
                if parsed.highest_version.is_some() {
                    return Err(NTE_INVALID_PARAMETER);
                }
                let ver = match data.len() {
                    2 => u16::from_le_bytes([data[0], data[1]]) as u32,
                    4 => u32::from_le_bytes([data[0], data[1], data[2], data[3]]),
                    _ => return Err(NTE_INVALID_PARAMETER),
                };
                parsed.highest_version = Some(ver);
            }
            NCRYPTBUFFER_SSL_CLEAR_KEY => {
                if parsed.clear_key.is_some() || data.is_empty() {
                    return Err(NTE_INVALID_PARAMETER);
                }
                parsed.clear_key = Some(data);
            }
            NCRYPTBUFFER_SSL_SESSION_HASH => {
                if parsed.session_hash.is_some() || data.is_empty() {
                    return Err(NTE_INVALID_PARAMETER);
                }
                parsed.session_hash = Some(data);
            }
            _ => {}
        }
    }
    Ok(parsed)
}

unsafe fn read_guest_wide(ptr_w: *const u16, max_chars: usize) -> Option<String> {
    if ptr_w.is_null() || inaccessible(ptr_w as usize, 2, false).is_some() {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..max_chars {
        let addr = (ptr_w as usize).checked_add(i * 2)?;
        if inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let u = ptr_w.add(i).read_unaligned();
        if u == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        units.push(u);
    }
    None
}

unsafe fn read_guest_ascii(ptr_a: *const u8, max_bytes: usize) -> Option<Vec<u8>> {
    if ptr_a.is_null() || inaccessible(ptr_a as usize, 1, false).is_some() {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_bytes {
        let addr = (ptr_a as usize).checked_add(i)?;
        if inaccessible(addr, 1, false).is_some() {
            return None;
        }
        let b = ptr_a.add(i).read_unaligned();
        if b == 0 {
            return Some(out);
        }
        out.push(b);
    }
    None
}

fn rsa_hash_alg_for_len(len: usize) -> Option<&'static str> {
    match len {
        16 => Some("MD5"),
        20 => Some("SHA1"),
        32 => Some("SHA256"),
        48 => Some("SHA384"),
        64 => Some("SHA512"),
        _ => None,
    }
}

unsafe fn bcrypt_generate_ecdh_keypair(alg_name: &str, bits: u32) -> Result<usize, SECURITY_STATUS> {
    let alg_w = crate::strings::to_wide_z(alg_name);
    let mut h_alg: *mut c_void = ptr::null_mut();
    let st = bcrypt::BCryptOpenAlgorithmProvider(&mut h_alg, alg_w.as_ptr(), ptr::null(), 0);
    if st != STATUS_SUCCESS {
        return Err(map_ntstatus(st));
    }
    let mut h_key: *mut c_void = ptr::null_mut();
    let st_gen = bcrypt::BCryptGenerateKeyPair(h_alg, &mut h_key, bits, 0);
    let _ = bcrypt::BCryptCloseAlgorithmProvider(h_alg, 0);
    if st_gen != STATUS_SUCCESS {
        return Err(map_ntstatus(st_gen));
    }
    let st_fin = bcrypt::BCryptFinalizeKeyPair(h_key, 0);
    if st_fin != STATUS_SUCCESS {
        let _ = bcrypt::BCryptDestroyKey(h_key);
        return Err(map_ntstatus(st_fin));
    }
    Ok(h_key as usize)
}

unsafe fn bcrypt_import_public_key(
    alg_name: &str,
    blob_type: &str,
    blob: &[u8],
) -> Result<usize, SECURITY_STATUS> {
    let alg_w = crate::strings::to_wide_z(alg_name);
    let blob_w = crate::strings::to_wide_z(blob_type);
    let mut h_alg: *mut c_void = ptr::null_mut();
    let st = bcrypt::BCryptOpenAlgorithmProvider(&mut h_alg, alg_w.as_ptr(), ptr::null(), 0);
    if st != STATUS_SUCCESS {
        return Err(map_ntstatus(st));
    }
    let mut copy = blob.to_vec();
    let mut h_key: *mut c_void = ptr::null_mut();
    let st_imp = bcrypt::BCryptImportKeyPair(
        h_alg,
        ptr::null_mut(),
        blob_w.as_ptr(),
        &mut h_key,
        copy.as_mut_ptr(),
        copy.len() as u32,
        0,
    );
    let _ = bcrypt::BCryptCloseAlgorithmProvider(h_alg, 0);
    if st_imp != STATUS_SUCCESS {
        return Err(map_ntstatus(st_imp));
    }
    Ok(h_key as usize)
}

unsafe fn bcrypt_export_public_key(
    bcrypt_key: usize,
    blob_type: &str,
) -> Result<Vec<u8>, SECURITY_STATUS> {
    let blob_w = crate::strings::to_wide_z(blob_type);
    let mut len = 0u32;
    let st = bcrypt::BCryptExportKey(
        bcrypt_key as *mut c_void,
        ptr::null_mut(),
        blob_w.as_ptr(),
        ptr::null_mut(),
        0,
        &mut len,
        0,
    );
    if st != STATUS_SUCCESS || len == 0 {
        return Err(if st == STATUS_SUCCESS {
            NTE_INTERNAL_ERROR
        } else {
            map_ntstatus(st)
        });
    }
    let mut out = vec![0u8; len as usize];
    let st2 = bcrypt::BCryptExportKey(
        bcrypt_key as *mut c_void,
        ptr::null_mut(),
        blob_w.as_ptr(),
        out.as_mut_ptr(),
        len,
        &mut len,
        0,
    );
    if st2 != STATUS_SUCCESS {
        return Err(map_ntstatus(st2));
    }
    out.truncate(len as usize);
    Ok(out)
}

unsafe fn bcrypt_ecdh_shared_secret(
    priv_bk: usize,
    pub_bk: usize,
) -> Result<SecretBytes, SECURITY_STATUS> {
    let mut bsec: *mut c_void = ptr::null_mut();
    let st = bcrypt::BCryptSecretAgreement(
        priv_bk as *mut c_void,
        pub_bk as *mut c_void,
        &mut bsec,
        0,
    );
    if st != STATUS_SUCCESS {
        return Err(map_ntstatus(st));
    }
    let trunc_w = crate::strings::to_wide_z("TRUNCATE");
    let mut raw_len = 0u32;
    let st_sz = bcrypt::BCryptDeriveKey(
        bsec,
        trunc_w.as_ptr(),
        ptr::null(),
        ptr::null_mut(),
        0,
        &mut raw_len,
        0,
    );
    if st_sz != STATUS_SUCCESS || raw_len == 0 {
        let _ = bcrypt::BCryptDestroySecret(bsec);
        return Err(if st_sz == STATUS_SUCCESS {
            NTE_INTERNAL_ERROR
        } else {
            map_ntstatus(st_sz)
        });
    }
    let mut le_buf = vec![0u8; raw_len as usize];
    let st_drv = bcrypt::BCryptDeriveKey(
        bsec,
        trunc_w.as_ptr(),
        ptr::null(),
        le_buf.as_mut_ptr(),
        raw_len,
        &mut raw_len,
        0,
    );
    let _ = bcrypt::BCryptDestroySecret(bsec);
    if st_drv != STATUS_SUCCESS {
        return Err(map_ntstatus(st_drv));
    }
    le_buf.truncate(raw_len as usize);
    le_buf.reverse(); // BCRYPT_KDF_RAW_SECRET returns little-endian; TLS RFC 8422 §5.10 uses big-endian X
    Ok(SecretBytes(le_buf))
}

fn seal_opaque_transport(key: &SslKey) -> Result<Vec<u8>, SECURITY_STATUS> {
    let (kind_tag, protocol, suite, flag_byte, payload) = match &key.kind {
        SslKeyKind::MasterKey {
            protocol,
            suite,
            is_server,
            secret,
            ..
        } => {
            let mut pl = Vec::with_capacity(2 + secret.0.len());
            pl.extend_from_slice(&(secret.0.len() as u16).to_le_bytes());
            pl.extend_from_slice(&secret.0);
            (
                OPAQUE_KIND_MASTER,
                *protocol,
                *suite,
                u8::from(*is_server),
                pl,
            )
        }
        SslKeyKind::SessionKey {
            protocol,
            suite,
            is_write,
            key: sk,
            iv,
            ..
        } => {
            let mut pl = Vec::with_capacity(4 + sk.0.len() + iv.0.len());
            pl.extend_from_slice(&(sk.0.len() as u16).to_le_bytes());
            pl.extend_from_slice(&sk.0);
            pl.extend_from_slice(&(iv.0.len() as u16).to_le_bytes());
            pl.extend_from_slice(&iv.0);
            (
                OPAQUE_KIND_SESSION,
                *protocol,
                *suite,
                u8::from(*is_write),
                pl,
            )
        }
        _ => return Err(NTE_NOT_SUPPORTED),
    };

    let mut header = [0u8; OPAQUE_HEADER_LEN];
    header[0..4].copy_from_slice(OPAQUE_MAGIC);
    header[4] = OPAQUE_VERSION;
    header[5] = kind_tag;
    header[6..10].copy_from_slice(&protocol.to_le_bytes());
    header[10..14].copy_from_slice(&suite.to_le_bytes());
    header[14] = flag_byte;

    let mut nonce = [0u8; OPAQUE_NONCE_LEN];
    unsafe {
        libc::arc4random_buf(nonce.as_mut_ptr().cast::<c_void>(), nonce.len());
    }
    let (ct, tag) = aes_gcm_crypt(
        true,
        &*SSL_TRANSPORT_KEY,
        &nonce,
        &header,
        &payload,
        OPAQUE_TAG_LEN,
        None,
    )
    .map_err(|_| NTE_INTERNAL_ERROR)?;

    let mut out = Vec::with_capacity(OPAQUE_HEADER_LEN + OPAQUE_NONCE_LEN + ct.len() + OPAQUE_TAG_LEN);
    out.extend_from_slice(&header);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tag);
    Ok(out)
}

fn open_opaque_transport(provider: usize, blob: &[u8]) -> Result<SslKey, SECURITY_STATUS> {
    let min_len = OPAQUE_HEADER_LEN + OPAQUE_NONCE_LEN + OPAQUE_TAG_LEN + 2;
    if blob.len() < min_len {
        return Err(NTE_BAD_DATA);
    }
    let header = &blob[..OPAQUE_HEADER_LEN];
    if &header[0..4] != OPAQUE_MAGIC || header[4] != OPAQUE_VERSION {
        return Err(NTE_BAD_DATA);
    }
    let kind_tag = header[5];
    let protocol = u32::from_le_bytes([header[6], header[7], header[8], header[9]]);
    let suite = u32::from_le_bytes([header[10], header[11], header[12], header[13]]);
    let flag_byte = header[14];
    if flag_byte > 1 {
        return Err(NTE_BAD_DATA);
    }
    let Some(info) = suite_crypto(protocol, suite) else {
        return Err(NTE_BAD_DATA);
    };
    let nonce = &blob[OPAQUE_HEADER_LEN..OPAQUE_HEADER_LEN + OPAQUE_NONCE_LEN];
    let ct_end = blob.len() - OPAQUE_TAG_LEN;
    let ct = &blob[OPAQUE_HEADER_LEN + OPAQUE_NONCE_LEN..ct_end];
    let tag = &blob[ct_end..];

    let (plain, _) = aes_gcm_crypt(
        false,
        &*SSL_TRANSPORT_KEY,
        nonce,
        header,
        ct,
        OPAQUE_TAG_LEN,
        Some(tag),
    )
    .map_err(|_| NTE_BAD_DATA)?;

    match kind_tag {
        OPAQUE_KIND_MASTER => {
            if plain.len() < 2 {
                return Err(NTE_BAD_DATA);
            }
            let slen = u16::from_le_bytes([plain[0], plain[1]]) as usize;
            if plain.len() != 2 + slen || slen == 0 {
                return Err(NTE_BAD_DATA);
            }
            Ok(SslKey {
                provider,
                kind: SslKeyKind::MasterKey {
                    protocol,
                    suite,
                    cipher: info.cipher,
                    prf: info.prf,
                    is_server: flag_byte != 0,
                    secret: SecretBytes(plain[2..].to_vec()),
                },
            })
        }
        OPAQUE_KIND_SESSION => {
            if plain.len() < 4 {
                return Err(NTE_BAD_DATA);
            }
            let klen = u16::from_le_bytes([plain[0], plain[1]]) as usize;
            if plain.len() < 4 + klen {
                return Err(NTE_BAD_DATA);
            }
            let ivlen = u16::from_le_bytes([plain[2 + klen], plain[3 + klen]]) as usize;
            if plain.len() != 4 + klen + ivlen
                || klen != info.cipher.key_len()
                || ivlen != info.cipher.iv_len()
            {
                return Err(NTE_BAD_DATA);
            }
            Ok(SslKey {
                provider,
                kind: SslKeyKind::SessionKey {
                    protocol,
                    suite,
                    cipher: info.cipher,
                    is_write: flag_byte != 0,
                    key: SecretBytes(plain[2..2 + klen].to_vec()),
                    iv: SecretBytes(plain[4 + klen..].to_vec()),
                },
            })
        }
        _ => Err(NTE_BAD_DATA),
    }
}

fn tls12_aead_aad(seq_num: u64, content_type: u8, protocol: u32, plain_len: usize) -> [u8; 13] {
    let mut aad = [0u8; 13];
    aad[0..8].copy_from_slice(&seq_num.to_be_bytes());
    aad[8] = content_type;
    aad[9..11].copy_from_slice(&(protocol as u16).to_be_bytes());
    aad[11..13].copy_from_slice(&(plain_len as u16).to_be_bytes());
    aad
}

fn tls12_chacha_nonce(iv: &[u8], seq_num: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&iv[..12]);
    let seq = seq_num.to_be_bytes();
    for i in 0..8 {
        nonce[4 + i] ^= seq[i];
    }
    nonce
}

fn tls12_decrypt_aead_attempt(
    cipher: AeadCipher,
    key: &[u8],
    iv: &[u8],
    protocol: u32,
    seq_num: u64,
    content_type: u8,
    payload: &[u8],
) -> Option<Vec<u8>> {
    match cipher {
        AeadCipher::Aes128Gcm | AeadCipher::Aes256Gcm => {
            if payload.len() < 8 + 16 {
                return None;
            }
            let explicit_nonce = &payload[..8];
            let ct_end = payload.len() - 16;
            let ct = &payload[8..ct_end];
            let tag = &payload[ct_end..];
            let mut nonce = [0u8; 12];
            nonce[..4].copy_from_slice(&iv[..4]);
            nonce[4..12].copy_from_slice(explicit_nonce);
            let aad = tls12_aead_aad(seq_num, content_type, protocol, ct.len());
            aes_gcm_crypt(false, key, &nonce, &aad, ct, 16, Some(tag))
                .ok()
                .map(|(pt, _)| pt)
        }
        AeadCipher::ChaCha20Poly1305 => {
            if payload.len() < 16 {
                return None;
            }
            let ct_end = payload.len() - 16;
            let ct = &payload[..ct_end];
            let tag: [u8; 16] = payload[ct_end..].try_into().ok()?;
            let k32: [u8; 32] = key.try_into().ok()?;
            let nonce = tls12_chacha_nonce(iv, seq_num);
            let aad = tls12_aead_aad(seq_num, content_type, protocol, ct.len());
            chacha20_poly1305_decrypt(&k32, &nonce, &aad, ct, &tag)
        }
    }
}

fn derive_master_secret(
    prf: Digest,
    pms: &[u8],
    params: &SslParams,
) -> Result<SecretBytes, SECURITY_STATUS> {
    let seed = if let Some(ref sh) = params.session_hash {
        // RFC 7627 §4 Extended Master Secret
        let mut s = Vec::with_capacity(22 + sh.len());
        s.extend_from_slice(b"extended master secret");
        s.extend_from_slice(sh);
        s
    } else if let (Some(ref cr), Some(ref sr)) = (&params.client_random, &params.server_random) {
        // RFC 5246 §8.1 Standard Master Secret
        let mut s = Vec::with_capacity(13 + cr.len() + sr.len());
        s.extend_from_slice(b"master secret");
        s.extend_from_slice(cr);
        s.extend_from_slice(sr);
        s
    } else {
        return Err(NTE_INVALID_PARAMETER);
    };
    Ok(SecretBytes(p_hash(prf, pms, &seed, 48)))
}

// ---------------------------------------------------------------------------
// Documented CNG SSL Provider Exports (Windows SDK sslprovider.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SslCreateClientAuthHash(
    provider: usize,
    out: *mut usize,
    protocol: u32,
    suite: u32,
    hash_alg_id: *const u16,
    flags: u32,
) -> SECURITY_STATUS {
    if out.is_null() || inaccessible(out as usize, std::mem::size_of::<usize>(), true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    out.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(alg_name) = read_guest_wide(hash_alg_id, 64) else {
        return NTE_INVALID_PARAMETER;
    };
    let digest = match Digest::from_name(&alg_name) {
        Some(d @ (Digest::Md5 | Digest::Sha1 | Digest::Sha256 | Digest::Sha384 | Digest::Sha512)) => {
            d
        }
        _ => return NTE_NOT_SUPPORTED,
    };
    let mut state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    if suite_crypto(protocol, suite).is_none() {
        return NTE_NOT_FOUND;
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
    drop(state);
    out.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslComputeClientAuthHash(
    provider: usize,
    master_key: usize,
    hash: usize,
    alg_id: *const u16,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(alg_name) = read_guest_wide(alg_id, 64) else {
        return NTE_INVALID_PARAMETER;
    };
    let state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    let master_protocol = match state.ssl.keys.get(&master_key) {
        Some(SslKey {
            provider: p,
            kind: SslKeyKind::MasterKey { protocol, .. },
        }) if *p == provider => *protocol,
        _ => return NTE_INVALID_HANDLE,
    };
    let Some(entry) = state.ssl.hashes.get(&hash) else {
        return NTE_INVALID_HANDLE;
    };
    if entry.provider != provider {
        return NTE_INVALID_HANDLE;
    }
    if entry.protocol != master_protocol {
        return NTE_INVALID_PARAMETER;
    }
    let digest_alg = match Digest::from_name(&alg_name) {
        Some(d @ (Digest::Md5 | Digest::Sha1 | Digest::Sha256 | Digest::Sha384 | Digest::Sha512)) => {
            d
        }
        None => match alg_name.to_ascii_uppercase().as_str() {
            "RSA" | "ECDSA" | "ECDSA_P256" | "ECDSA_P384" | "ECDSA_P521" | "DSA" => entry.digest,
            _ => return NTE_NOT_SUPPORTED,
        },
        _ => return NTE_NOT_SUPPORTED,
    };
    let need = digest_alg.len() as u32;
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
    let digest = digest_alg.hash(&entry.transcript);
    drop(state);
    ptr::copy_nonoverlapping(digest.as_ptr(), output, digest.len());
    result_len.write_unaligned(need);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslComputeFinishedHash(
    provider: usize,
    master_key: usize,
    hash: usize,
    output: *mut u8,
    output_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    let is_client = match flags {
        NCRYPT_SSL_CLIENT_FLAG => true,
        NCRYPT_SSL_SERVER_FLAG => false,
        _ => return NTE_BAD_FLAGS,
    };
    let out_len = output_len as usize;
    if output.is_null()
        || out_len == 0
        || out_len > 64
        || inaccessible(output as usize, out_len, true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let (protocol, prf, secret, transcript_digest) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        let (protocol, prf, secret) = match state.ssl.keys.get(&master_key) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::MasterKey {
                        protocol,
                        prf,
                        secret,
                        ..
                    },
            }) if *p == provider => (*protocol, *prf, secret.0.clone()),
            _ => return NTE_INVALID_HANDLE,
        };
        let Some(entry) = state.ssl.hashes.get(&hash) else {
            return NTE_INVALID_HANDLE;
        };
        if entry.provider != provider {
            return NTE_INVALID_HANDLE;
        }
        if entry.protocol != protocol {
            return NTE_INVALID_PARAMETER;
        }
        let td = prf.hash(&entry.transcript);
        (protocol, prf, SecretBytes(secret), td)
    };

    let verify_data = match protocol {
        0x0303 => {
            // RFC 5246 §7.4.9
            let label: &[u8] = if is_client {
                b"client finished"
            } else {
                b"server finished"
            };
            let mut seed = Vec::with_capacity(label.len() + transcript_digest.len());
            seed.extend_from_slice(label);
            seed.extend_from_slice(&transcript_digest);
            p_hash(prf, &secret.0, &seed, out_len)
        }
        0x0304 => {
            // RFC 8446 §4.4.4
            if out_len != prf.len() {
                return NTE_INVALID_PARAMETER;
            }
            let finished_key = SecretBytes(hkdf_expand_label(
                prf,
                &secret.0,
                b"finished",
                &[],
                prf.len(),
            ));
            prf.hmac(&finished_key.0, &transcript_digest)
        }
        _ => return NTE_NOT_SUPPORTED,
    };
    ptr::copy_nonoverlapping(verify_data.as_ptr(), output, out_len);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslComputeEapKeyBlock(
    provider: usize,
    master_key: usize,
    randoms: *const u8,
    randoms_len: u32,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if !matches!(flags, 0 | NCRYPT_SSL_CLIENT_FLAG | NCRYPT_SSL_SERVER_FLAG) {
        return NTE_BAD_FLAGS;
    }
    let rlen = randoms_len as usize;
    if randoms.is_null()
        || rlen == 0
        || rlen > 1024
        || inaccessible(randoms as usize, rlen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let (prf, secret) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&master_key) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::MasterKey {
                        protocol: 0x0303,
                        prf,
                        secret,
                        ..
                    },
            }) if *p == provider => (*prf, SecretBytes(secret.0.clone())),
            Some(SslKey {
                provider: p,
                kind: SslKeyKind::MasterKey { .. },
            }) if *p == provider => return NTE_NOT_SUPPORTED,
            _ => return NTE_INVALID_HANDLE,
        }
    };
    // RFC 5216 §2.3 / Windows SecPkgContext_EapKeyBlock: rgbKeys[128] || rgbIVs[64] = 192 bytes.
    const EAP_KEY_BLOCK_LEN: u32 = 192;
    if output.is_null() {
        result_len.write_unaligned(EAP_KEY_BLOCK_LEN);
        return ERROR_SUCCESS;
    }
    if output_len < EAP_KEY_BLOCK_LEN {
        result_len.write_unaligned(EAP_KEY_BLOCK_LEN);
        return NTE_BUFFER_TOO_SMALL;
    }
    if inaccessible(output as usize, EAP_KEY_BLOCK_LEN as usize, true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    let rand_slice = std::slice::from_raw_parts(randoms, rlen);
    let label = b"client EAP encryption";
    let mut seed = Vec::with_capacity(label.len() + rlen);
    seed.extend_from_slice(label);
    seed.extend_from_slice(rand_slice);
    let rgb_keys = p_hash(prf, &secret.0, &seed, 128);
    let rgb_ivs = p_hash(prf, &[], &seed, 64);
    ptr::copy_nonoverlapping(rgb_keys.as_ptr(), output, 128);
    ptr::copy_nonoverlapping(rgb_ivs.as_ptr(), output.add(128), 64);
    result_len.write_unaligned(EAP_KEY_BLOCK_LEN);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslExportKeyingMaterial(
    provider: usize,
    master_key: usize,
    label: *const u8,
    randoms: *const u8,
    randoms_len: u32,
    context: *const u8,
    context_len: u16,
    output: *mut u8,
    output_len: usize,
    flags: u32,
) -> SECURITY_STATUS {
    // Keep the next DWORD at the Win64 stack slot boundary on Apple ARM64.
    let output_len = output_len as u32;
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(label_bytes) = read_guest_ascii(label, 256) else {
        return NTE_INVALID_PARAMETER;
    };
    if label_bytes.is_empty() {
        return NTE_INVALID_PARAMETER;
    }
    let rlen = randoms_len as usize;
    if randoms.is_null()
        || rlen == 0
        || rlen > 1024
        || inaccessible(randoms as usize, rlen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    if context.is_null() && context_len != 0 {
        return NTE_INVALID_PARAMETER;
    }
    let clen = context_len as usize;
    if !context.is_null() && clen > 0 && inaccessible(context as usize, clen, false).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    let olen = output_len as usize;
    if output.is_null()
        || olen == 0
        || olen > MAX_EXPORT_KEYING_LEN
        || inaccessible(output as usize, olen, true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let (prf, secret) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&master_key) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::MasterKey {
                        protocol: 0x0303,
                        prf,
                        secret,
                        ..
                    },
            }) if *p == provider => (*prf, SecretBytes(secret.0.clone())),
            Some(SslKey {
                provider: p,
                kind: SslKeyKind::MasterKey { .. },
            }) if *p == provider => return NTE_NOT_SUPPORTED,
            _ => return NTE_INVALID_HANDLE,
        }
    };

    // RFC 5705 §4: PRF(master_secret, label, randoms [|| uint16_be(context_len) || context])
    let rand_slice = std::slice::from_raw_parts(randoms, rlen);
    let mut seed = Vec::with_capacity(label_bytes.len() + rlen + 2 + clen);
    seed.extend_from_slice(&label_bytes);
    seed.extend_from_slice(rand_slice);
    if !context.is_null() {
        seed.extend_from_slice(&context_len.to_be_bytes());
        if clen > 0 {
            seed.extend_from_slice(std::slice::from_raw_parts(context, clen));
        }
    }
    let derived = p_hash(prf, &secret.0, &seed, olen);
    ptr::copy_nonoverlapping(derived.as_ptr(), output, olen);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslCreateEphemeralKey(
    provider: usize,
    out_key: *mut usize,
    protocol: u32,
    suite: u32,
    key_type: u32,
    key_bit_len: u32,
    params: *const u8,
    params_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out_key.is_null()
        || inaccessible(out_key as usize, std::mem::size_of::<usize>(), true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    out_key.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if params_len != 0 {
        if params.is_null() || inaccessible(params as usize, params_len as usize, false).is_some() {
            return NTE_INVALID_PARAMETER;
        }
        return NTE_NOT_SUPPORTED;
    }
    {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
    }
    if suite_crypto(protocol, suite).is_none() {
        return NTE_NOT_FOUND;
    }
    // Static RSA suites do not generate ephemeral ECDH keys.
    if matches!(suite, 0x009C | 0x009D) {
        return NTE_NOT_SUPPORTED;
    }
    let (alg, bits) = match (key_type, key_bit_len) {
        (0, 0 | 256) | (TLS_CURVE_SECP256R1, 0 | 256) => (AsymmetricAlg::EcdhP256, 256),
        (0, 384) | (TLS_CURVE_SECP384R1, 0 | 384) => (AsymmetricAlg::EcdhP384, 384),
        (0, 521) | (TLS_CURVE_SECP521R1, 0 | 521) => (AsymmetricAlg::EcdhP521, 521),
        (TLS_CURVE_SECP256R1 | TLS_CURVE_SECP384R1 | TLS_CURVE_SECP521R1, _) => {
            return NTE_INVALID_PARAMETER;
        }
        _ => return NTE_NOT_SUPPORTED,
    };

    let bcrypt_key = match bcrypt_generate_ecdh_keypair(alg.alg_name(), bits) {
        Ok(k) => k,
        Err(st) => return st,
    };
    let handle = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            drop(state);
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
            return NTE_INVALID_HANDLE;
        }
        if state.ssl.keys.try_reserve(1).is_err() {
            drop(state);
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
            return NTE_NO_MEMORY;
        }
        let h = state.alloc_handle();
        state.ssl.keys.insert(
            h,
            SslKey {
                provider,
                kind: SslKeyKind::BcryptAsymmetric {
                    bcrypt_key,
                    alg,
                    bit_len: bits,
                    has_private: true,
                },
            },
        );
        h
    };
    out_key.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslOpenPrivateKey(
    provider: usize,
    out_key: *mut usize,
    cert_context: *const c_void,
    flags: u32,
) -> SECURITY_STATUS {
    if out_key.is_null()
        || inaccessible(out_key as usize, std::mem::size_of::<usize>(), true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    out_key.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if cert_context.is_null() || inaccessible(cert_context as usize, 40, false).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }

    let mut ncrypt_key: usize = 0;
    let mut key_spec: u32 = 0;
    let mut caller_free: BOOL = FALSE;
    let acquire_flags =
        CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG | CRYPT_ACQUIRE_SILENT_FLAG | CRYPT_ACQUIRE_COMPARE_KEY_FLAG;
    let ok = CryptAcquireCertificatePrivateKey(
        cert_context,
        acquire_flags,
        ptr::null(),
        &mut ncrypt_key,
        &mut key_spec,
        &mut caller_free,
    );
    if ok == FALSE || ncrypt_key == 0 {
        return NTE_NO_KEY;
    }
    if key_spec != CERT_NCRYPT_KEY_SPEC {
        return NTE_NOT_SUPPORTED;
    }
    if caller_free == FALSE && !retain_certificate_key(ncrypt_key) {
        return NTE_NO_KEY;
    }

    let handle = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            drop(state);
            let _ = NCryptFreeObject(ncrypt_key);
            return NTE_INVALID_HANDLE;
        }
        let Some(NcryptObject::Key(kobj)) = state.objects.get(&ncrypt_key) else {
            drop(state);
            let _ = NCryptFreeObject(ncrypt_key);
            return NTE_NO_KEY;
        };
        let Some(alg) = AsymmetricAlg::from_key_alg(kobj.alg) else {
            drop(state);
            let _ = NCryptFreeObject(ncrypt_key);
            return NTE_NOT_SUPPORTED;
        };
        if !kobj.finalized || kobj.bcrypt_key == 0 {
            drop(state);
            let _ = NCryptFreeObject(ncrypt_key);
            return NTE_NO_KEY;
        }
        let bcrypt_key = kobj.bcrypt_key;
        let bit_len = kobj.bit_len;
        if state.ssl.keys.try_reserve(1).is_err() {
            drop(state);
            let _ = NCryptFreeObject(ncrypt_key);
            return NTE_NO_MEMORY;
        }
        let h = state.alloc_handle();
        state.ssl.keys.insert(
            h,
            SslKey {
                provider,
                kind: SslKeyKind::CertPrivateKey {
                    ncrypt_key,
                    bcrypt_key,
                    alg,
                    bit_len,
                },
            },
        );
        h
    };
    out_key.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslExportKey(
    provider: usize,
    key_handle: usize,
    blob_type: *const u16,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(blob_name) = read_guest_wide(blob_type, 128) else {
        return NTE_INVALID_PARAMETER;
    };

    enum ExportPlan {
        PublicBcrypt(usize, &'static str),
        OpaqueBlob(Vec<u8>),
    }

    let plan = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        let Some(key) = state.ssl.keys.get(&key_handle) else {
            return NTE_INVALID_HANDLE;
        };
        if key.provider != provider {
            return NTE_INVALID_HANDLE;
        }
        match blob_name.as_str() {
            "ECCPUBLICBLOB" => match key.kind {
                SslKeyKind::BcryptAsymmetric {
                    bcrypt_key, alg, ..
                }
                | SslKeyKind::CertPrivateKey {
                    bcrypt_key, alg, ..
                } if alg.is_ecc() => ExportPlan::PublicBcrypt(bcrypt_key, "ECCPUBLICBLOB"),
                _ => return NTE_NOT_SUPPORTED,
            },
            "RSAPUBLICBLOB" => match key.kind {
                SslKeyKind::BcryptAsymmetric {
                    bcrypt_key,
                    alg: AsymmetricAlg::Rsa,
                    ..
                }
                | SslKeyKind::CertPrivateKey {
                    bcrypt_key,
                    alg: AsymmetricAlg::Rsa,
                    ..
                } => ExportPlan::PublicBcrypt(bcrypt_key, "RSAPUBLICBLOB"),
                _ => return NTE_NOT_SUPPORTED,
            },
            "PUBLICBLOB" => match key.kind {
                SslKeyKind::BcryptAsymmetric {
                    bcrypt_key, alg, ..
                }
                | SslKeyKind::CertPrivateKey {
                    bcrypt_key, alg, ..
                } => ExportPlan::PublicBcrypt(
                    bcrypt_key,
                    if alg.is_ecc() {
                        "ECCPUBLICBLOB"
                    } else {
                        "RSAPUBLICBLOB"
                    },
                ),
                _ => return NTE_NOT_SUPPORTED,
            },
            "OpaqueTransport" => match seal_opaque_transport(key) {
                Ok(b) => ExportPlan::OpaqueBlob(b),
                Err(st) => return st,
            },
            _ => return NTE_NOT_SUPPORTED,
        }
    };

    let bytes = match plan {
        ExportPlan::PublicBcrypt(bk, bt) => match bcrypt_export_public_key(bk, bt) {
            Ok(b) => b,
            Err(st) => return st,
        },
        ExportPlan::OpaqueBlob(b) => b,
    };

    let need = bytes.len() as u32;
    if output.is_null() {
        result_len.write_unaligned(need);
        return ERROR_SUCCESS;
    }
    if output_len < need {
        result_len.write_unaligned(need);
        return NTE_BUFFER_TOO_SMALL;
    }
    if inaccessible(output as usize, bytes.len(), true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    result_len.write_unaligned(need);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslImportKey(
    provider: usize,
    out_key: *mut usize,
    blob_type: *const u16,
    key_blob: *const u8,
    key_blob_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out_key.is_null()
        || inaccessible(out_key as usize, std::mem::size_of::<usize>(), true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    out_key.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(blob_name) = read_guest_wide(blob_type, 128) else {
        return NTE_INVALID_PARAMETER;
    };
    let len = key_blob_len as usize;
    if key_blob.is_null()
        || len == 0
        || len > 65536
        || inaccessible(key_blob as usize, len, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
        return NTE_INVALID_HANDLE;
    }
    let blob = std::slice::from_raw_parts(key_blob, len);

    let new_key = match blob_name.as_str() {
        "ECCPUBLICBLOB" => {
            if blob.len() < 8 {
                return NTE_BAD_DATA;
            }
            let magic = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
            let (alg, bits) = match magic {
                BCRYPT_ECDH_PUBLIC_P256_MAGIC => (AsymmetricAlg::EcdhP256, 256),
                BCRYPT_ECDH_PUBLIC_P384_MAGIC => (AsymmetricAlg::EcdhP384, 384),
                BCRYPT_ECDH_PUBLIC_P521_MAGIC => (AsymmetricAlg::EcdhP521, 521),
                BCRYPT_ECDSA_PUBLIC_P256_MAGIC => (AsymmetricAlg::EcdsaP256, 256),
                BCRYPT_ECDSA_PUBLIC_P384_MAGIC => (AsymmetricAlg::EcdsaP384, 384),
                BCRYPT_ECDSA_PUBLIC_P521_MAGIC => (AsymmetricAlg::EcdsaP521, 521),
                _ => return NTE_BAD_DATA,
            };
            let bk = match bcrypt_import_public_key(alg.alg_name(), "ECCPUBLICBLOB", blob) {
                Ok(k) => k,
                Err(st) => return st,
            };
            SslKey {
                provider,
                kind: SslKeyKind::BcryptAsymmetric {
                    bcrypt_key: bk,
                    alg,
                    bit_len: bits,
                    has_private: false,
                },
            }
        }
        "RSAPUBLICBLOB" => {
            if blob.len() < 24 {
                return NTE_BAD_DATA;
            }
            let magic = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
            if magic != BCRYPT_RSAPUBLIC_MAGIC {
                return NTE_BAD_DATA;
            }
            let bits = u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]);
            let bk = match bcrypt_import_public_key("RSA", "RSAPUBLICBLOB", blob) {
                Ok(k) => k,
                Err(st) => return st,
            };
            SslKey {
                provider,
                kind: SslKeyKind::BcryptAsymmetric {
                    bcrypt_key: bk,
                    alg: AsymmetricAlg::Rsa,
                    bit_len: bits,
                    has_private: false,
                },
            }
        }
        "OpaqueTransport" => match open_opaque_transport(provider, blob) {
            Ok(k) => k,
            Err(st) => return st,
        },
        _ => return NTE_NOT_SUPPORTED,
    };

    let mut state = defer_lock(&STATE);
    if !state.ssl.providers.contains_key(&provider) {
        drop(state);
        if let SslKeyKind::BcryptAsymmetric { bcrypt_key, .. } = new_key.kind {
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
        }
        return NTE_INVALID_HANDLE;
    }
    if state.ssl.keys.try_reserve(1).is_err() {
        drop(state);
        if let SslKeyKind::BcryptAsymmetric { bcrypt_key, .. } = new_key.kind {
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
        }
        return NTE_NO_MEMORY;
    }
    let handle = state.alloc_handle();
    state.ssl.keys.insert(handle, new_key);
    drop(state);
    out_key.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslGetKeyProperty(
    key_handle: usize,
    property: *const u16,
    output: *mut *mut u8,
    output_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if output.is_null()
        || output_len.is_null()
        || inaccessible(output as usize, std::mem::size_of::<*mut u8>(), true).is_some()
        || inaccessible(output_len as usize, 4, true).is_some()
        || overlapping(output, output_len)
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let Some(prop) = read_guest_wide(property, 256) else {
        return NTE_INVALID_PARAMETER;
    };

    let data: Vec<u8> = {
        let state = defer_lock(&STATE);
        let Some(key) = state.ssl.keys.get(&key_handle) else {
            return NTE_INVALID_HANDLE;
        };
        match prop.as_str() {
            "Algorithm Name" => match &key.kind {
                SslKeyKind::BcryptAsymmetric { alg, .. }
                | SslKeyKind::CertPrivateKey { alg, .. } => super::wide_bytes(alg.alg_name()),
                SslKeyKind::MasterKey { .. } => super::wide_bytes("TLS1_2_KDF"),
                SslKeyKind::SessionKey { cipher, .. } => super::wide_bytes(cipher.alg_name()),
            },
            "Algorithm Group" => match &key.kind {
                SslKeyKind::BcryptAsymmetric { alg, .. }
                | SslKeyKind::CertPrivateKey { alg, .. } => super::wide_bytes(alg.alg_group()),
                SslKeyKind::SessionKey { cipher, .. } => super::wide_bytes(cipher.alg_name()),
                SslKeyKind::MasterKey { .. } => return NTE_NOT_SUPPORTED,
            },
            "Length" => {
                let bits: u32 = match &key.kind {
                    SslKeyKind::BcryptAsymmetric { bit_len, .. }
                    | SslKeyKind::CertPrivateKey { bit_len, .. } => *bit_len,
                    SslKeyKind::MasterKey { secret, .. } => (secret.0.len() as u32) * 8,
                    SslKeyKind::SessionKey { key: sk, .. } => (sk.0.len() as u32) * 8,
                };
                bits.to_le_bytes().to_vec()
            }
            "Block Length" => {
                let block_len: u32 = match &key.kind {
                    SslKeyKind::BcryptAsymmetric {
                        alg: AsymmetricAlg::Rsa,
                        bit_len,
                        ..
                    }
                    | SslKeyKind::CertPrivateKey {
                        alg: AsymmetricAlg::Rsa,
                        bit_len,
                        ..
                    } => *bit_len / 8,
                    SslKeyKind::SessionKey { cipher, .. } => cipher.block_len(),
                    _ => return NTE_NOT_SUPPORTED,
                };
                block_len.to_le_bytes().to_vec()
            }
            "Provider Handle" => key.provider.to_le_bytes().to_vec(),
            "ECCCurveName" => match &key.kind {
                SslKeyKind::BcryptAsymmetric { alg, .. }
                | SslKeyKind::CertPrivateKey { alg, .. } => match alg.curve_name() {
                    Some(curve) => super::wide_bytes(curve),
                    None => return NTE_NOT_SUPPORTED,
                },
                _ => return NTE_NOT_SUPPORTED,
            },
            "Key Type" => 0u32.to_le_bytes().to_vec(),
            _ => return NTE_NOT_SUPPORTED,
        }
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

pub unsafe extern "win64" fn SslSignHash(
    provider: usize,
    priv_key: usize,
    hash_value: *const u8,
    hash_len: u32,
    signature: *mut u8,
    sig_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!signature.is_null()
            && sig_len != 0
            && overlapping_span(signature as usize, sig_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if (flags & !NCRYPT_SSL_SIGN_INCLUDE_HASHOID) != 0 {
        return NTE_BAD_FLAGS;
    }
    let hlen = hash_len as usize;
    if hash_value.is_null()
        || hlen == 0
        || hlen > 128
        || inaccessible(hash_value as usize, hlen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let (bcrypt_key, alg) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        let Some(key) = state.ssl.keys.get(&priv_key) else {
            return NTE_INVALID_HANDLE;
        };
        if key.provider != provider {
            return NTE_INVALID_HANDLE;
        }
        match key.kind {
            SslKeyKind::CertPrivateKey {
                bcrypt_key, alg, ..
            } => (bcrypt_key, alg),
            SslKeyKind::BcryptAsymmetric {
                bcrypt_key,
                alg,
                has_private: true,
                ..
            } => (bcrypt_key, alg),
            SslKeyKind::BcryptAsymmetric {
                has_private: false, ..
            } => return NTE_INVALID_HANDLE,
            _ => return NTE_NOT_SUPPORTED,
        }
    };

    if !signature.is_null() && sig_len > 0 && inaccessible(signature as usize, sig_len as usize, true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    let hash_copy = std::slice::from_raw_parts(hash_value, hlen).to_vec();
    let mut out_cb = 0u32;

    let st = match alg {
        AsymmetricAlg::Rsa => {
            let alg_w: Option<Vec<u16>> = if flags == 0 && hlen == 36 {
                None
            } else {
                let Some(name) = rsa_hash_alg_for_len(hlen) else {
                    return NTE_INVALID_PARAMETER;
                };
                Some(crate::strings::to_wide_z(name))
            };
            let mut pad_info: *const u16 = alg_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
            bcrypt::BCryptSignHash(
                bcrypt_key as *mut c_void,
                (&mut pad_info as *mut *const u16).cast::<c_void>(),
                hash_copy.as_ptr(),
                hash_len,
                signature,
                sig_len,
                &mut out_cb,
                BCRYPT_PAD_PKCS1,
            )
        }
        a if a.is_ecdsa() => {
            if flags != 0 {
                return NTE_BAD_FLAGS;
            }
            bcrypt::BCryptSignHash(
                bcrypt_key as *mut c_void,
                ptr::null_mut(),
                hash_copy.as_ptr(),
                hash_len,
                signature,
                sig_len,
                &mut out_cb,
                0,
            )
        }
        _ => return NTE_NOT_SUPPORTED,
    };

    let mapped = map_ntstatus(st);
    if mapped == ERROR_SUCCESS || mapped == NTE_BUFFER_TOO_SMALL {
        result_len.write_unaligned(out_cb);
    }
    mapped
}

pub unsafe extern "win64" fn SslVerifySignature(
    provider: usize,
    pub_key: usize,
    hash_value: *const u8,
    hash_len: u32,
    signature: *const u8,
    sig_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if (flags & !NCRYPT_SSL_SIGN_INCLUDE_HASHOID) != 0 {
        return NTE_BAD_FLAGS;
    }
    let hlen = hash_len as usize;
    let slen = sig_len as usize;
    if hash_value.is_null()
        || signature.is_null()
        || hlen == 0
        || hlen > 128
        || slen == 0
        || slen > 4096
        || inaccessible(hash_value as usize, hlen, false).is_some()
        || inaccessible(signature as usize, slen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let (bcrypt_key, alg) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        let Some(key) = state.ssl.keys.get(&pub_key) else {
            return NTE_INVALID_HANDLE;
        };
        if key.provider != provider {
            return NTE_INVALID_HANDLE;
        }
        match key.kind {
            SslKeyKind::CertPrivateKey {
                bcrypt_key, alg, ..
            }
            | SslKeyKind::BcryptAsymmetric {
                bcrypt_key, alg, ..
            } => (bcrypt_key, alg),
            _ => return NTE_NOT_SUPPORTED,
        }
    };

    let mut hash_copy = std::slice::from_raw_parts(hash_value, hlen).to_vec();
    let mut sig_copy = std::slice::from_raw_parts(signature, slen).to_vec();

    let st = match alg {
        AsymmetricAlg::Rsa => {
            let alg_w: Option<Vec<u16>> = if flags == 0 && hlen == 36 {
                None
            } else {
                let Some(name) = rsa_hash_alg_for_len(hlen) else {
                    return NTE_INVALID_PARAMETER;
                };
                Some(crate::strings::to_wide_z(name))
            };
            let mut pad_info: *const u16 = alg_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
            bcrypt::BCryptVerifySignature(
                bcrypt_key as *mut c_void,
                (&mut pad_info as *mut *const u16).cast::<c_void>(),
                hash_copy.as_mut_ptr(),
                hash_len,
                sig_copy.as_mut_ptr(),
                sig_len,
                BCRYPT_PAD_PKCS1,
            )
        }
        a if a.is_ecdsa() => {
            if flags != 0 {
                return NTE_BAD_FLAGS;
            }
            bcrypt::BCryptVerifySignature(
                bcrypt_key as *mut c_void,
                ptr::null_mut(),
                hash_copy.as_mut_ptr(),
                hash_len,
                sig_copy.as_mut_ptr(),
                sig_len,
                0,
            )
        }
        _ => return NTE_NOT_SUPPORTED,
    };

    match map_ntstatus(st) {
        ERROR_SUCCESS => ERROR_SUCCESS,
        NTE_BAD_SIGNATURE | NTE_INVALID_PARAMETER => NTE_BAD_SIGNATURE,
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SslGenerateMasterKey(
    provider: usize,
    priv_key: usize,
    pub_key: usize,
    out_master: *mut usize,
    protocol: u32,
    suite: u32,
    params: *const NCryptBufferDesc,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out_master.is_null()
        || inaccessible(out_master as usize, std::mem::size_of::<usize>(), true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    if !result_len.is_null()
        && (inaccessible(result_len as usize, 4, true).is_some()
            || overlapping(out_master, result_len)
            || (!output.is_null()
                && output_len != 0
                && (overlapping_span(output as usize, output_len as usize, result_len as usize, 4)
                    || overlapping_span(
                        output as usize,
                        output_len as usize,
                        out_master as usize,
                        std::mem::size_of::<usize>(),
                    ))))
    {
        return NTE_INVALID_PARAMETER;
    }
    out_master.write_unaligned(0);
    let is_server = match flags {
        NCRYPT_SSL_CLIENT_FLAG => false,
        NCRYPT_SSL_SERVER_FLAG => true,
        _ => return NTE_BAD_FLAGS,
    };
    let parsed = match parse_ssl_params(params) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if parsed.session_hash.is_none()
        && (parsed.client_random.is_none() || parsed.server_random.is_none())
    {
        return NTE_INVALID_PARAMETER;
    }
    let Some(info) = suite_crypto(protocol, suite) else {
        if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        return NTE_NOT_FOUND;
    };
    if info.protocol != 0x0303 {
        return NTE_NOT_SUPPORTED;
    }

    let (pms, encrypted_pms): (SecretBytes, Option<Vec<u8>>) = if let Some(secret) =
        super::notify175::lookup_pre_master_secret(provider, priv_key, protocol, info.suite, is_server)
    {
        let secret = match secret {
            Ok(bytes) => SecretBytes(bytes),
            Err(st) => return st,
        };
        if pub_key != 0 {
            return NTE_INVALID_PARAMETER;
        }
        (secret, None)
    } else if priv_key != 0 && pub_key != 0 {
        // ECDHE key exchange
        let (priv_bk, pub_bk) = {
            let state = defer_lock(&STATE);
            if !state.ssl.providers.contains_key(&provider) {
                return NTE_INVALID_HANDLE;
            }
            let (priv_bk, priv_alg) = match state.ssl.keys.get(&priv_key) {
                Some(SslKey {
                    provider: p,
                    kind:
                        SslKeyKind::BcryptAsymmetric {
                            bcrypt_key,
                            alg,
                            has_private: true,
                            ..
                        },
                }) if *p == provider && alg.is_ecdh() => (*bcrypt_key, *alg),
                Some(SslKey {
                    provider: p,
                    kind: SslKeyKind::CertPrivateKey {
                        bcrypt_key, alg, ..
                    },
                }) if *p == provider && alg.is_ecdh() => (*bcrypt_key, *alg),
                _ => return NTE_INVALID_HANDLE,
            };
            let (pub_bk, pub_alg) = match state.ssl.keys.get(&pub_key) {
                Some(SslKey {
                    provider: p,
                    kind: SslKeyKind::BcryptAsymmetric {
                        bcrypt_key, alg, ..
                    },
                }) if *p == provider && alg.is_ecdh() => (*bcrypt_key, *alg),
                Some(SslKey {
                    provider: p,
                    kind: SslKeyKind::CertPrivateKey {
                        bcrypt_key, alg, ..
                    },
                }) if *p == provider && alg.is_ecdh() => (*bcrypt_key, *alg),
                _ => return NTE_INVALID_HANDLE,
            };
            if priv_alg != pub_alg {
                return NTE_INVALID_PARAMETER;
            }
            (priv_bk, pub_bk)
        };
        let shared = match bcrypt_ecdh_shared_secret(priv_bk, pub_bk) {
            Ok(s) => s,
            Err(st) => return st,
        };
        (shared, None)
    } else if priv_key == 0 && pub_key != 0 {
        // RSA client key exchange: generate 48-byte PMS and encrypt with server's RSA public key
        if is_server {
            return NTE_BAD_FLAGS;
        }
        if result_len.is_null() {
            return NTE_INVALID_PARAMETER;
        }
        let pub_bk = {
            let state = defer_lock(&STATE);
            if !state.ssl.providers.contains_key(&provider) {
                return NTE_INVALID_HANDLE;
            }
            match state.ssl.keys.get(&pub_key) {
                Some(SslKey {
                    provider: p,
                    kind:
                        SslKeyKind::BcryptAsymmetric {
                            bcrypt_key,
                            alg: AsymmetricAlg::Rsa,
                            ..
                        },
                }) if *p == provider => *bcrypt_key,
                Some(SslKey {
                    provider: p,
                    kind:
                        SslKeyKind::CertPrivateKey {
                            bcrypt_key,
                            alg: AsymmetricAlg::Rsa,
                            ..
                        },
                }) if *p == provider => *bcrypt_key,
                _ => return NTE_INVALID_HANDLE,
            }
        };
        let mut need = 0u32;
        let dummy = [0u8; 48];
        let st_sz = bcrypt::BCryptEncrypt(
            pub_bk as *mut c_void,
            dummy.as_ptr(),
            48,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut need,
            BCRYPT_PAD_PKCS1,
        );
        if st_sz != STATUS_SUCCESS || need == 0 {
            return map_ntstatus(st_sz);
        }
        if output.is_null() {
            result_len.write_unaligned(need);
            return ERROR_SUCCESS;
        }
        if output_len < need {
            result_len.write_unaligned(need);
            return NTE_BUFFER_TOO_SMALL;
        }
        if inaccessible(output as usize, need as usize, true).is_some() {
            return NTE_INVALID_PARAMETER;
        }
        let mut pms_buf = if let Some(ref clear) = parsed.clear_key {
            if clear.len() != 48 {
                return NTE_INVALID_PARAMETER;
            }
            clear.clone()
        } else {
            let ver = parsed.highest_version.unwrap_or(protocol) as u16;
            let mut buf = vec![0u8; 48];
            libc::arc4random_buf(buf.as_mut_ptr().add(2).cast::<c_void>(), 46);
            buf[0..2].copy_from_slice(&ver.to_be_bytes());
            buf
        };
        let mut ct = vec![0u8; need as usize];
        let mut written = 0u32;
        let st_enc = bcrypt::BCryptEncrypt(
            pub_bk as *mut c_void,
            pms_buf.as_ptr(),
            48,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            ct.as_mut_ptr(),
            need,
            &mut written,
            BCRYPT_PAD_PKCS1,
        );
        if st_enc != STATUS_SUCCESS {
            for b in &mut pms_buf {
                ptr::write_volatile(b, 0);
            }
            return map_ntstatus(st_enc);
        }
        ct.truncate(written as usize);
        (SecretBytes(pms_buf), Some(ct))
    } else if priv_key == 0 && pub_key == 0 {
        // Explicit clear pre-master secret (NCRYPTBUFFER_SSL_CLEAR_KEY)
        if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        let Some(ref clear) = parsed.clear_key else {
            return NTE_INVALID_PARAMETER;
        };
        if clear.len() > 512 {
            return NTE_INVALID_PARAMETER;
        }
        (SecretBytes(clear.clone()), None)
    } else {
        return NTE_INVALID_HANDLE;
    };

    let master_secret = match derive_master_secret(info.prf, &pms.0, &parsed) {
        Ok(m) => m,
        Err(st) => return st,
    };

    let handle = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        if state.ssl.keys.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let h = state.alloc_handle();
        state.ssl.keys.insert(
            h,
            SslKey {
                provider,
                kind: SslKeyKind::MasterKey {
                    protocol: info.protocol,
                    suite: info.suite,
                    cipher: info.cipher,
                    prf: info.prf,
                    is_server,
                    secret: master_secret,
                },
            },
        );
        h
    };
    if let Some(ct) = encrypted_pms {
        ptr::copy_nonoverlapping(ct.as_ptr(), output, ct.len());
        result_len.write_unaligned(ct.len() as u32);
    } else if !result_len.is_null() {
        result_len.write_unaligned(0);
    }
    out_master.write_unaligned(handle);
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SslImportMasterKey(
    provider: usize,
    priv_key: usize,
    out_master: *mut usize,
    protocol: u32,
    suite: u32,
    params: *const NCryptBufferDesc,
    encrypted_key: *const u8,
    encrypted_key_len: u32,
    flags: u32,
) -> SECURITY_STATUS {
    if out_master.is_null()
        || inaccessible(out_master as usize, std::mem::size_of::<usize>(), true).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    out_master.write_unaligned(0);
    if flags != NCRYPT_SSL_SERVER_FLAG {
        return NTE_BAD_FLAGS;
    }
    let elen = encrypted_key_len as usize;
    if encrypted_key.is_null()
        || elen == 0
        || elen > 4096
        || inaccessible(encrypted_key as usize, elen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }
    let parsed = match parse_ssl_params(params) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if parsed.session_hash.is_none()
        && (parsed.client_random.is_none() || parsed.server_random.is_none())
    {
        return NTE_INVALID_PARAMETER;
    }
    let Some(info) = suite_crypto(protocol, suite) else {
        if !defer_lock(&STATE).ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        return NTE_NOT_FOUND;
    };
    if info.protocol != 0x0303 {
        return NTE_NOT_SUPPORTED;
    }

    let priv_bk = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&priv_key) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::CertPrivateKey {
                        bcrypt_key,
                        alg: AsymmetricAlg::Rsa,
                        ..
                    },
            }) if *p == provider => *bcrypt_key,
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::BcryptAsymmetric {
                        bcrypt_key,
                        alg: AsymmetricAlg::Rsa,
                        has_private: true,
                        ..
                    },
            }) if *p == provider => *bcrypt_key,
            _ => return NTE_INVALID_HANDLE,
        }
    };

    let ct_copy = std::slice::from_raw_parts(encrypted_key, elen).to_vec();
    let mut pms_buf = vec![0u8; elen];
    let mut dec_len = 0u32;
    let st_dec = bcrypt::BCryptDecrypt(
        priv_bk as *mut c_void,
        ct_copy.as_ptr(),
        encrypted_key_len,
        ptr::null_mut(),
        ptr::null_mut(),
        0,
        pms_buf.as_mut_ptr(),
        pms_buf.len() as u32,
        &mut dec_len,
        BCRYPT_PAD_PKCS1,
    );
    if st_dec != STATUS_SUCCESS || dec_len != 48 {
        for b in &mut pms_buf {
            ptr::write_volatile(b, 0);
        }
        return NTE_BAD_DATA;
    }
    pms_buf.truncate(48);
    let pms = SecretBytes(pms_buf);
    if let Some(expected_ver) = parsed.highest_version {
        let got_ver = u16::from_be_bytes([pms.0[0], pms.0[1]]) as u32;
        if got_ver != expected_ver {
            return NTE_BAD_DATA;
        }
    }

    let master_secret = match derive_master_secret(info.prf, &pms.0, &parsed) {
        Ok(m) => m,
        Err(st) => return st,
    };

    let handle = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        if state.ssl.keys.try_reserve(1).is_err() {
            return NTE_NO_MEMORY;
        }
        let h = state.alloc_handle();
        state.ssl.keys.insert(
            h,
            SslKey {
                provider,
                kind: SslKeyKind::MasterKey {
                    protocol: info.protocol,
                    suite: info.suite,
                    cipher: info.cipher,
                    prf: info.prf,
                    is_server: true,
                    secret: master_secret,
                },
            },
        );
        h
    };
    out_master.write_unaligned(handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SslGenerateSessionKeys(
    provider: usize,
    master_key: usize,
    out_read_key: *mut usize,
    out_write_key: *mut usize,
    params: *const NCryptBufferDesc,
    flags: u32,
) -> SECURITY_STATUS {
    if out_read_key.is_null()
        || out_write_key.is_null()
        || inaccessible(out_read_key as usize, std::mem::size_of::<usize>(), true).is_some()
        || inaccessible(out_write_key as usize, std::mem::size_of::<usize>(), true).is_some()
        || overlapping(out_read_key, out_write_key)
    {
        return NTE_INVALID_PARAMETER;
    }
    out_read_key.write_unaligned(0);
    out_write_key.write_unaligned(0);
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    let parsed = match parse_ssl_params(params) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let (Some(client_random), Some(server_random)) =
        (parsed.client_random.as_ref(), parsed.server_random.as_ref())
    else {
        return NTE_INVALID_PARAMETER;
    };

    let (protocol, suite, cipher, prf, is_server, secret) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&master_key) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::MasterKey {
                        protocol: 0x0303,
                        suite,
                        cipher,
                        prf,
                        is_server,
                        secret,
                    },
            }) if *p == provider => (
                0x0303u32,
                *suite,
                *cipher,
                *prf,
                *is_server,
                SecretBytes(secret.0.clone()),
            ),
            Some(SslKey {
                provider: p,
                kind: SslKeyKind::MasterKey { .. },
            }) if *p == provider => return NTE_NOT_SUPPORTED,
            _ => return NTE_INVALID_HANDLE,
        }
    };

    // RFC 5246 §6.3: key_block = PRF(master_secret, "key expansion", server_random || client_random)
    let klen = cipher.key_len();
    let ivlen = cipher.iv_len();
    let total = 2 * (klen + ivlen);
    let mut seed = Vec::with_capacity(13 + server_random.len() + client_random.len());
    seed.extend_from_slice(b"key expansion");
    seed.extend_from_slice(server_random);
    seed.extend_from_slice(client_random);
    let kb = SecretBytes(p_hash(prf, &secret.0, &seed, total));

    let client_key = kb.0[0..klen].to_vec();
    let server_key = kb.0[klen..2 * klen].to_vec();
    let client_iv = kb.0[2 * klen..2 * klen + ivlen].to_vec();
    let server_iv = kb.0[2 * klen + ivlen..total].to_vec();

    let ((r_key, r_iv), (w_key, w_iv)) = if is_server {
        ((client_key, client_iv), (server_key, server_iv))
    } else {
        ((server_key, server_iv), (client_key, client_iv))
    };

    let (h_read, h_write) = {
        let mut state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        if state.ssl.keys.try_reserve(2).is_err() {
            return NTE_NO_MEMORY;
        }
        let hr = state.alloc_handle();
        let hw = state.alloc_handle();
        state.ssl.keys.insert(
            hr,
            SslKey {
                provider,
                kind: SslKeyKind::SessionKey {
                    protocol,
                    suite,
                    cipher,
                    is_write: false,
                    key: SecretBytes(r_key),
                    iv: SecretBytes(r_iv),
                },
            },
        );
        state.ssl.keys.insert(
            hw,
            SslKey {
                provider,
                kind: SslKeyKind::SessionKey {
                    protocol,
                    suite,
                    cipher,
                    is_write: true,
                    key: SecretBytes(w_key),
                    iv: SecretBytes(w_iv),
                },
            },
        );
        (hr, hw)
    };
    out_read_key.write_unaligned(h_read);
    out_write_key.write_unaligned(h_write);
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SslEncryptPacket(
    provider: usize,
    key_handle: usize,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    sequence_number: u64,
    content_type: usize,
    flags: u32,
) -> SECURITY_STATUS {
    let content_type = content_type as u32;
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    if flags != 0 {
        return NTE_BAD_FLAGS;
    }
    if !matches!(
        content_type,
        CT_CHANGE_CIPHER_SPEC | CT_ALERT | CT_HANDSHAKE | CT_APPLICATIONDATA
    ) {
        return NTE_INVALID_PARAMETER;
    }
    let ilen = input_len as usize;
    if ilen > MAX_PACKET_INPUT
        || (ilen != 0 && (input.is_null() || inaccessible(input as usize, ilen, false).is_some()))
    {
        return NTE_INVALID_PARAMETER;
    }

    let (protocol, cipher, key_bytes, iv_bytes) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&key_handle) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::SessionKey {
                        protocol: 0x0303,
                        cipher,
                        is_write: true,
                        key,
                        iv,
                        ..
                    },
            }) if *p == provider => (
                0x0303u32,
                *cipher,
                SecretBytes(key.0.clone()),
                SecretBytes(iv.0.clone()),
            ),
            Some(SslKey {
                provider: p,
                kind: SslKeyKind::SessionKey { .. },
            }) if *p == provider => return NTE_INVALID_HANDLE,
            _ => return NTE_INVALID_HANDLE,
        }
    };

    let header_len: usize = match cipher {
        AeadCipher::Aes128Gcm | AeadCipher::Aes256Gcm => 8,
        AeadCipher::ChaCha20Poly1305 => 0,
    };
    let need = (header_len + ilen + 16) as u32;
    if output.is_null() {
        result_len.write_unaligned(need);
        return ERROR_SUCCESS;
    }
    if output_len < need {
        result_len.write_unaligned(need);
        return NTE_BUFFER_TOO_SMALL;
    }
    if inaccessible(output as usize, need as usize, true).is_some() {
        return NTE_INVALID_PARAMETER;
    }

    let plain = if ilen == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(input, ilen)
    };
    let aad = tls12_aead_aad(sequence_number, content_type as u8, protocol, ilen);

    let wire = match cipher {
        AeadCipher::Aes128Gcm | AeadCipher::Aes256Gcm => {
            let explicit_nonce = sequence_number.to_be_bytes();
            let mut nonce = [0u8; 12];
            nonce[..4].copy_from_slice(&iv_bytes.0[..4]);
            nonce[4..12].copy_from_slice(&explicit_nonce);
            let Ok((ct, tag)) =
                aes_gcm_crypt(true, &key_bytes.0, &nonce, &aad, plain, 16, None)
            else {
                return NTE_INTERNAL_ERROR;
            };
            let mut out = Vec::with_capacity(8 + ct.len() + 16);
            out.extend_from_slice(&explicit_nonce);
            out.extend_from_slice(&ct);
            out.extend_from_slice(&tag);
            out
        }
        AeadCipher::ChaCha20Poly1305 => {
            let Ok(k32): Result<[u8; 32], _> = key_bytes.0.as_slice().try_into() else {
                return NTE_INTERNAL_ERROR;
            };
            let nonce = tls12_chacha_nonce(&iv_bytes.0, sequence_number);
            let (ct, tag) = chacha20_poly1305_encrypt(&k32, &nonce, &aad, plain);
            let mut out = Vec::with_capacity(ct.len() + 16);
            out.extend_from_slice(&ct);
            out.extend_from_slice(&tag);
            out
        }
    };

    ptr::copy_nonoverlapping(wire.as_ptr(), output, wire.len());
    result_len.write_unaligned(wire.len() as u32);
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SslDecryptPacket(
    provider: usize,
    key_handle: usize,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
    result_len: *mut u32,
    sequence_number: u64,
    flags: u32,
) -> SECURITY_STATUS {
    if result_len.is_null()
        || inaccessible(result_len as usize, 4, true).is_some()
        || (!output.is_null()
            && output_len != 0
            && overlapping_span(output as usize, output_len as usize, result_len as usize, 4))
    {
        return NTE_INVALID_PARAMETER;
    }
    let explicit_ct = match flags {
        0 => None,
        CT_CHANGE_CIPHER_SPEC | CT_ALERT | CT_HANDSHAKE | CT_APPLICATIONDATA => Some(flags as u8),
        _ => return NTE_BAD_FLAGS,
    };
    let ilen = input_len as usize;
    if input.is_null()
        || ilen == 0
        || ilen > MAX_PACKET_INPUT + 64
        || inaccessible(input as usize, ilen, false).is_some()
    {
        return NTE_INVALID_PARAMETER;
    }

    let (protocol, cipher, key_bytes, iv_bytes) = {
        let state = defer_lock(&STATE);
        if !state.ssl.providers.contains_key(&provider) {
            return NTE_INVALID_HANDLE;
        }
        match state.ssl.keys.get(&key_handle) {
            Some(SslKey {
                provider: p,
                kind:
                    SslKeyKind::SessionKey {
                        protocol: 0x0303,
                        cipher,
                        is_write: false,
                        key,
                        iv,
                        ..
                    },
            }) if *p == provider => (
                0x0303u32,
                *cipher,
                SecretBytes(key.0.clone()),
                SecretBytes(iv.0.clone()),
            ),
            Some(SslKey {
                provider: p,
                kind: SslKeyKind::SessionKey { .. },
            }) if *p == provider => return NTE_INVALID_HANDLE,
            _ => return NTE_INVALID_HANDLE,
        }
    };

    let overhead: usize = match cipher {
        AeadCipher::Aes128Gcm | AeadCipher::Aes256Gcm => 8 + 16,
        AeadCipher::ChaCha20Poly1305 => 16,
    };
    let raw = std::slice::from_raw_parts(input, ilen);
    let decrypted = if let Some(ct) = explicit_ct {
        if raw.len() < overhead {
            return NTE_BAD_DATA;
        }
        tls12_decrypt_aead_attempt(
            cipher,
            &key_bytes.0,
            &iv_bytes.0,
            protocol,
            sequence_number,
            ct,
            raw,
        )
    } else {
        let mut res = None;
        if raw.len() >= 5 + overhead
            && matches!(raw[0], 20..=23)
            && raw[1] == 0x03
            && raw[2] == 0x03
            && u16::from_be_bytes([raw[3], raw[4]]) as usize + 5 == raw.len()
        {
            res = tls12_decrypt_aead_attempt(
                cipher,
                &key_bytes.0,
                &iv_bytes.0,
                protocol,
                sequence_number,
                raw[0],
                &raw[5..],
            );
        }
        if res.is_none() && raw.len() >= overhead {
            for ct in [23u8, 22, 21, 20] {
                if let Some(pt) = tls12_decrypt_aead_attempt(
                    cipher,
                    &key_bytes.0,
                    &iv_bytes.0,
                    protocol,
                    sequence_number,
                    ct,
                    raw,
                ) {
                    res = Some(pt);
                    break;
                }
            }
        }
        res
    };

    let Some(plain) = decrypted else {
        return NTE_BAD_DATA;
    };
    let need = plain.len() as u32;
    if output.is_null() {
        result_len.write_unaligned(need);
        return ERROR_SUCCESS;
    }
    if output_len < need {
        result_len.write_unaligned(need);
        return NTE_BUFFER_TOO_SMALL;
    }
    if !plain.is_empty() && inaccessible(output as usize, plain.len(), true).is_some() {
        return NTE_INVALID_PARAMETER;
    }
    if !plain.is_empty() {
        ptr::copy_nonoverlapping(plain.as_ptr(), output, plain.len());
    }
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
        check!(
            SslCreateClientAuthHash,
            usize,
            *mut usize,
            u32,
            u32,
            *const u16,
            u32
        );
        check!(
            SslComputeClientAuthHash,
            usize,
            usize,
            usize,
            *const u16,
            *mut u8,
            u32,
            *mut u32,
            u32
        );
        check!(
            SslComputeFinishedHash,
            usize,
            usize,
            usize,
            *mut u8,
            u32,
            u32
        );
        check!(
            SslComputeEapKeyBlock,
            usize,
            usize,
            *const u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            u32
        );
        check!(
            SslExportKeyingMaterial,
            usize,
            usize,
            *const u8,
            *const u8,
            u32,
            *const u8,
            u16,
            *mut u8,
            usize,
            u32
        );
        check!(
            SslCreateEphemeralKey,
            usize,
            *mut usize,
            u32,
            u32,
            u32,
            u32,
            *const u8,
            u32,
            u32
        );
        check!(SslOpenPrivateKey, usize, *mut usize, *const c_void, u32);
        check!(
            SslExportKey,
            usize,
            usize,
            *const u16,
            *mut u8,
            u32,
            *mut u32,
            u32
        );
        check!(
            SslImportKey,
            usize,
            *mut usize,
            *const u16,
            *const u8,
            u32,
            u32
        );
        check!(
            SslGetKeyProperty,
            usize,
            *const u16,
            *mut *mut u8,
            *mut u32,
            u32
        );
        check!(
            SslSignHash,
            usize,
            usize,
            *const u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            u32
        );
        check!(
            SslVerifySignature,
            usize,
            usize,
            *const u8,
            u32,
            *const u8,
            u32,
            u32
        );
        check!(
            SslGenerateMasterKey,
            usize,
            usize,
            usize,
            *mut usize,
            u32,
            u32,
            *const NCryptBufferDesc,
            *mut u8,
            u32,
            *mut u32,
            u32
        );
        check!(
            SslImportMasterKey,
            usize,
            usize,
            *mut usize,
            u32,
            u32,
            *const NCryptBufferDesc,
            *const u8,
            u32,
            u32
        );
        check!(
            SslGenerateSessionKeys,
            usize,
            usize,
            *mut usize,
            *mut usize,
            *const NCryptBufferDesc,
            u32
        );
        check!(
            SslEncryptPacket,
            usize,
            usize,
            *const u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            u64,
            usize,
            u32
        );
        check!(
            SslDecryptPacket,
            usize,
            usize,
            *const u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            u64,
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

    fn hex_decode(s: &str) -> Vec<u8> {
        let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        assert_eq!(bytes.len() % 2, 0);
        bytes
            .chunks_exact(2)
            .map(|pair| {
                let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
                let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
                (hi << 4) | lo
            })
            .collect()
    }

    #[test]
    fn rfc8439_chacha20_poly1305_known_answer_vector() {
        let key: [u8; 32] = hex_decode(
            "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f",
        )
        .try_into()
        .unwrap();
        let nonce: [u8; 12] = hex_decode("070000004041424344454647").try_into().unwrap();
        let aad = hex_decode("50515253c0c1c2c3c4c5c6c7");
        let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let expected_ct = hex_decode(
            "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
             3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
             92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
             3ff4def08e4b7a9de576d26586cec64b6116",
        );
        let expected_tag: [u8; 16] = hex_decode("1ae10b594f09e26a7e902ecbd0600691")
            .try_into()
            .unwrap();

        let (ct, tag) = chacha20_poly1305_encrypt(&key, &nonce, &aad, plaintext);
        assert_eq!(ct, expected_ct);
        assert_eq!(tag, expected_tag);

        let pt = chacha20_poly1305_decrypt(&key, &nonce, &aad, &ct, &tag).unwrap();
        assert_eq!(pt.as_slice(), plaintext.as_slice());

        let mut bad_tag = tag;
        bad_tag[15] ^= 0x01;
        assert!(chacha20_poly1305_decrypt(&key, &nonce, &aad, &ct, &bad_tag).is_none());

        let mut bad_ct = ct.clone();
        bad_ct[0] ^= 0x80;
        assert!(chacha20_poly1305_decrypt(&key, &nonce, &aad, &bad_ct, &tag).is_none());
    }

    #[test]
    fn tls12_rfc_vectors_master_finished_eap_exporter_and_aead_packets() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(SslOpenProvider(&mut prov, ptr::null(), 0), ERROR_SUCCESS);

            // Deterministic RFC 5246 / 7627 / 5705 / 5216 inputs.
            let mut pms = [0u8; 48];
            pms[0] = 0x03;
            pms[1] = 0x03;
            for i in 2..48 {
                pms[i] = (i - 1) as u8;
            }
            let mut cr = [0u8; 32];
            let mut sr = [0u8; 32];
            for i in 0..32 {
                cr[i] = (0x10 + i) as u8;
                sr[i] = (0x30 + i) as u8;
            }
            let mut randoms = [0u8; 64];
            randoms[..32].copy_from_slice(&cr);
            randoms[32..].copy_from_slice(&sr);

            let mut bufs = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_CLIENT_RANDOM,
                    pv_buffer: cr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_SERVER_RANDOM,
                    pv_buffer: sr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 48,
                    buffer_type: NCRYPTBUFFER_SSL_CLEAR_KEY,
                    pv_buffer: pms.as_mut_ptr().cast(),
                },
            ];
            let desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 3,
                p_buffers: bufs.as_mut_ptr(),
            };

            let (mut master_c, mut master_s) = (0usize, 0usize);
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut master_c,
                    0x0303,
                    0xC02F,
                    &desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0
                ),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut master_c,
                    0x0303,
                    0xC02F,
                    &desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut master_s,
                    0x0303,
                    0xC02F,
                    &desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_SERVER_FLAG
                ),
                ERROR_SUCCESS
            );

            // Handshake hash + RFC 5246 §7.4.9 Finished vectors.
            let mut h = 0usize;
            assert_eq!(
                SslCreateHandshakeHash(prov, &mut h, 0x0303, 0xC02F, 0),
                ERROR_SUCCESS
            );
            let transcript = b"ClientHelloServerHello";
            assert_eq!(
                SslHashHandshake(prov, h, transcript.as_ptr(), transcript.len() as u32, 0),
                ERROR_SUCCESS
            );

            let mut fin_c = [0xa5u8; 14];
            let mut fin_s = [0xa5u8; 14];
            assert_eq!(
                SslComputeFinishedHash(prov, master_c, h, fin_c.as_mut_ptr().add(1), 12, 0),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    master_c,
                    h,
                    fin_c.as_mut_ptr().add(1),
                    12,
                    NCRYPT_SSL_CLIENT_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    master_s,
                    h,
                    fin_s.as_mut_ptr().add(1),
                    12,
                    NCRYPT_SSL_SERVER_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&fin_c[1..13], hex_decode("37dd1de6b51d0c3b12933915").as_slice());
            assert_eq!(&fin_s[1..13], hex_decode("bd195eb45d6e0cf366d21d00").as_slice());
            assert_eq!((fin_c[0], fin_c[13], fin_s[0], fin_s[13]), (0xa5, 0xa5, 0xa5, 0xa5));

            // RFC 7627 Extended Master Secret vector via NCRYPTBUFFER_SSL_SESSION_HASH.
            let mut sh = [0u8; 32];
            let mut sh_len = 0u32;
            assert_eq!(
                SslComputeSessionHash(prov, h, 0x0303, sh.as_mut_ptr(), 32, &mut sh_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                sh.as_slice(),
                hex_decode("1314fc0610c6d9b5ef3668f71239998a8a65a21ad377490bc391888ac80c56a7")
                    .as_slice()
            );
            let mut ems_bufs = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_SESSION_HASH,
                    pv_buffer: sh.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 48,
                    buffer_type: NCRYPTBUFFER_SSL_CLEAR_KEY,
                    pv_buffer: pms.as_mut_ptr().cast(),
                },
            ];
            let ems_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 2,
                p_buffers: ems_bufs.as_mut_ptr(),
            };
            let mut master_ems = 0usize;
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut master_ems,
                    0x0303,
                    0xC02F,
                    &ems_desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG
                ),
                ERROR_SUCCESS
            );
            let mut fin_ems = [0u8; 12];
            assert_eq!(
                SslComputeFinishedHash(
                    prov,
                    master_ems,
                    h,
                    fin_ems.as_mut_ptr(),
                    12,
                    NCRYPT_SSL_CLIENT_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                fin_ems.as_slice(),
                hex_decode("205bb2e5b1964c476b10ec1c").as_slice()
            );

            // RFC 5705 SslExportKeyingMaterial: no context, empty context, and "abc" context.
            let label = b"EXPORTER-test\0";
            let mut ekm0 = [0u8; 32];
            let mut ekm_emp = [0u8; 32];
            let mut ekm_abc = [0u8; 32];
            assert_eq!(
                SslExportKeyingMaterial(
                    prov,
                    master_c,
                    label.as_ptr(),
                    randoms.as_ptr(),
                    64,
                    ptr::null(),
                    1,
                    ekm0.as_mut_ptr(),
                    32,
                    0
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                SslExportKeyingMaterial(
                    prov,
                    master_c,
                    label.as_ptr(),
                    randoms.as_ptr(),
                    64,
                    ptr::null(),
                    0,
                    ekm0.as_mut_ptr(),
                    32,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                ekm0.as_slice(),
                hex_decode("bd47d865917a88241fe565d61bcd2ea67956699e56cbb8392285f715897cb3f1")
                    .as_slice()
            );
            let empty_ctx = [0u8; 1];
            assert_eq!(
                SslExportKeyingMaterial(
                    prov,
                    master_c,
                    label.as_ptr(),
                    randoms.as_ptr(),
                    64,
                    empty_ctx.as_ptr(),
                    0,
                    ekm_emp.as_mut_ptr(),
                    32,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                ekm_emp.as_slice(),
                hex_decode("2fb4c2aa20c48e64025f04a29edaf88e89a40179d55ad4b3354841bbe5875ffc")
                    .as_slice()
            );
            assert_eq!(
                SslExportKeyingMaterial(
                    prov,
                    master_c,
                    label.as_ptr(),
                    randoms.as_ptr(),
                    64,
                    b"abc".as_ptr(),
                    3,
                    ekm_abc.as_mut_ptr(),
                    32,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                ekm_abc.as_slice(),
                hex_decode("7ce17aaa5183a06ced5d6a2aaebb63f9a00ccb278fb1b44e8b12eb81bc772a25")
                    .as_slice()
            );

            // RFC 5216 SslComputeEapKeyBlock (192B: rgbKeys[128] + rgbIVs[64]).
            let mut eap_len = 0u32;
            assert_eq!(
                SslComputeEapKeyBlock(
                    prov,
                    master_c,
                    randoms.as_ptr(),
                    64,
                    ptr::null_mut(),
                    0,
                    &mut eap_len,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(eap_len, 192);
            let mut eap_buf = [0xa5u8; 194];
            assert_eq!(
                SslComputeEapKeyBlock(
                    prov,
                    master_c,
                    randoms.as_ptr(),
                    64,
                    eap_buf.as_mut_ptr().add(1),
                    191,
                    &mut eap_len,
                    0
                ),
                NTE_BUFFER_TOO_SMALL
            );
            assert_eq!(
                SslComputeEapKeyBlock(
                    prov,
                    master_c,
                    randoms.as_ptr(),
                    64,
                    eap_buf.as_mut_ptr().add(1),
                    192,
                    &mut eap_len,
                    NCRYPT_SSL_SERVER_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&eap_buf[1..17], hex_decode("94424675e77f6a5694bfaef3a402258b").as_slice());
            assert_eq!(&eap_buf[113..129], hex_decode("054d220212c3465be93f1baa266ef530").as_slice());
            assert_eq!(&eap_buf[129..145], hex_decode("55ff1224616b7c750fd84ec1f3cebf86").as_slice());
            assert_eq!(&eap_buf[177..193], hex_decode("65f9e581e3cbde428df68c4b71fe48c5").as_slice());
            assert_eq!((eap_buf[0], eap_buf[193]), (0xa5, 0xa5));

            // Session keys + AES-128-GCM packet encrypt/decrypt + tamper/seqnum/CT rejections.
            let mut sess_bufs = [bufs[0], bufs[1]];
            let sess_desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 2,
                p_buffers: sess_bufs.as_mut_ptr(),
            };
            let (mut c_read, mut c_write, mut s_read, mut s_write) = (0, 0, 0, 0);
            assert_eq!(
                SslGenerateSessionKeys(prov, master_c, &mut c_read, &mut c_write, &sess_desc, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateSessionKeys(prov, master_s, &mut s_read, &mut s_write, &sess_desc, 0),
                ERROR_SUCCESS
            );
            let msg = b"TLS 1.2 AES-128-GCM payload!";
            let mut ct_len = 0u32;
            assert_eq!(
                SslEncryptPacket(
                    prov,
                    c_write,
                    msg.as_ptr(),
                    msg.len() as u32,
                    ptr::null_mut(),
                    0,
                    &mut ct_len,
                    42,
                    CT_APPLICATIONDATA as usize,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ct_len as usize, msg.len() + 24);
            let mut wire = vec![0u8; ct_len as usize];
            assert_eq!(
                SslEncryptPacket(
                    prov,
                    c_write,
                    msg.as_ptr(),
                    msg.len() as u32,
                    wire.as_mut_ptr(),
                    wire.len() as u32,
                    &mut ct_len,
                    42,
                    CT_APPLICATIONDATA as usize,
                    0
                ),
                ERROR_SUCCESS
            );
            // Wrong direction (encrypt with read key, decrypt with write key) rejected.
            assert_eq!(
                SslEncryptPacket(
                    prov,
                    c_read,
                    msg.as_ptr(),
                    msg.len() as u32,
                    wire.as_mut_ptr(),
                    wire.len() as u32,
                    &mut ct_len,
                    42,
                    CT_APPLICATIONDATA as usize,
                    0
                ),
                NTE_INVALID_HANDLE
            );
            let mut pt = vec![0u8; 64];
            let mut pt_len = 0u32;
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_write,
                    wire.as_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    42,
                    0
                ),
                NTE_INVALID_HANDLE
            );
            // Decrypt with server read key succeeds.
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_read,
                    wire.as_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    42,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&pt[..pt_len as usize], msg.as_slice());
            // Explicit mismatched content type rejected.
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_read,
                    wire.as_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    42,
                    CT_HANDSHAKE
                ),
                NTE_BAD_DATA
            );
            // Wrong sequence number rejected.
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_read,
                    wire.as_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    43,
                    0
                ),
                NTE_BAD_DATA
            );
            // Tampered GCM tag rejected.
            let mut tampered = wire.clone();
            *tampered.last_mut().unwrap() ^= 0x01;
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    s_read,
                    tampered.as_ptr(),
                    ct_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    42,
                    0
                ),
                NTE_BAD_DATA
            );

            // ChaCha20-Poly1305 suite (0xCCA8) packet roundtrip.
            let (mut ch_mc, mut ch_ms) = (0usize, 0usize);
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut ch_mc,
                    0x0303,
                    0xCCA8,
                    &desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_CLIENT_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateMasterKey(
                    prov,
                    0,
                    0,
                    &mut ch_ms,
                    0x0303,
                    0xCCA8,
                    &desc,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    NCRYPT_SSL_SERVER_FLAG
                ),
                ERROR_SUCCESS
            );
            let (mut ch_cr, mut ch_cw, mut ch_sr, mut ch_sw) = (0, 0, 0, 0);
            assert_eq!(
                SslGenerateSessionKeys(prov, ch_mc, &mut ch_cr, &mut ch_cw, &sess_desc, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateSessionKeys(prov, ch_ms, &mut ch_sr, &mut ch_sw, &sess_desc, 0),
                ERROR_SUCCESS
            );
            let mut ch_wire = vec![0u8; msg.len() + 16];
            let mut ch_len = 0u32;
            assert_eq!(
                SslEncryptPacket(
                    prov,
                    ch_sw,
                    msg.as_ptr(),
                    msg.len() as u32,
                    ch_wire.as_mut_ptr(),
                    ch_wire.len() as u32,
                    &mut ch_len,
                    7,
                    CT_HANDSHAKE as usize,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ch_len as usize, msg.len() + 16);
            assert_eq!(
                SslDecryptPacket(
                    prov,
                    ch_cr,
                    ch_wire.as_ptr(),
                    ch_len,
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    7,
                    CT_HANDSHAKE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&pt[..pt_len as usize], msg.as_slice());

            for handle in [
                h, master_c, master_s, master_ems, c_read, c_write, s_read, s_write, ch_mc, ch_ms,
                ch_cr, ch_cw, ch_sr, ch_sw, prov,
            ] {
                assert_eq!(SslFreeObject(handle, 0), ERROR_SUCCESS);
            }
        }
    }

    #[test]
    fn ecdhe_handshake_key_properties_and_opaque_transport_roundtrip() {
        unsafe {
            let (mut prov, mut other) = (0usize, 0usize);
            assert_eq!(SslOpenProvider(&mut prov, ptr::null(), 0), ERROR_SUCCESS);
            assert_eq!(SslOpenProvider(&mut other, ptr::null(), 0), ERROR_SUCCESS);

            // Ephemeral ECDH P-256 keypairs for client and server.
            let (mut c_eph, mut s_eph) = (0usize, 0usize);
            assert_eq!(
                SslCreateEphemeralKey(prov, &mut c_eph, 0x0303, 0xC02F, TLS_CURVE_SECP256R1, 256, ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslCreateEphemeralKey(prov, &mut s_eph, 0x0303, 0xC02F, 0, 256, ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFreeObject(c_eph), NTE_INVALID_HANDLE);

            // SslGetKeyProperty checks (Algorithm Name, Length, ECCCurveName, Provider Handle).
            let mut p_buf: *mut u8 = ptr::null_mut();
            let mut p_len = 0u32;
            assert_eq!(
                SslGetKeyProperty(c_eph, w("Algorithm Name").as_ptr(), &mut p_buf, &mut p_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(p_buf.cast()), "ECDH_P256");
            assert_eq!(NCryptFreeBuffer(p_buf.cast()), NTE_INVALID_PARAMETER);
            assert_eq!(SslFreeBuffer(p_buf.cast()), ERROR_SUCCESS);

            assert_eq!(
                SslGetKeyProperty(c_eph, w("ECCCurveName").as_ptr(), &mut p_buf, &mut p_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(p_buf.cast()), "nistP256");
            assert_eq!(SslFreeBuffer(p_buf.cast()), ERROR_SUCCESS);

            assert_eq!(
                SslGetKeyProperty(c_eph, w("Length").as_ptr(), &mut p_buf, &mut p_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(p_len, 4);
            assert_eq!(p_buf.cast::<u32>().read_unaligned(), 256);
            assert_eq!(SslFreeBuffer(p_buf.cast()), ERROR_SUCCESS);

            // Export & re-import public keys across peers.
            let ecc_pub_w = w("ECCPUBLICBLOB");
            let mut c_pub_len = 0u32;
            assert_eq!(
                SslExportKey(prov, c_eph, ecc_pub_w.as_ptr(), ptr::null_mut(), 0, &mut c_pub_len, 0),
                ERROR_SUCCESS
            );
            let mut c_pub_blob = vec![0u8; c_pub_len as usize];
            assert_eq!(
                SslExportKey(prov, c_eph, ecc_pub_w.as_ptr(), c_pub_blob.as_mut_ptr(), c_pub_len, &mut c_pub_len, 0),
                ERROR_SUCCESS
            );
            let mut s_pub_len = 0u32;
            assert_eq!(
                SslExportKey(prov, s_eph, ecc_pub_w.as_ptr(), ptr::null_mut(), 0, &mut s_pub_len, 0),
                ERROR_SUCCESS
            );
            let mut s_pub_blob = vec![0u8; s_pub_len as usize];
            assert_eq!(
                SslExportKey(prov, s_eph, ecc_pub_w.as_ptr(), s_pub_blob.as_mut_ptr(), s_pub_len, &mut s_pub_len, 0),
                ERROR_SUCCESS
            );

            let (mut c_peer_pub, mut s_peer_pub) = (0usize, 0usize);
            assert_eq!(
                SslImportKey(prov, &mut c_peer_pub, ecc_pub_w.as_ptr(), s_pub_blob.as_ptr(), s_pub_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslImportKey(prov, &mut s_peer_pub, ecc_pub_w.as_ptr(), c_pub_blob.as_ptr(), c_pub_len, 0),
                ERROR_SUCCESS
            );

            // ECDHE master key agreement on both sides.
            let mut cr = [0x11u8; 32];
            let mut sr = [0x22u8; 32];
            let mut bufs = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_CLIENT_RANDOM,
                    pv_buffer: cr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_SERVER_RANDOM,
                    pv_buffer: sr.as_mut_ptr().cast(),
                },
            ];
            let desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 2,
                p_buffers: bufs.as_mut_ptr(),
            };
            let (mut m_c, mut m_s) = (0usize, 0usize);
            assert_eq!(
                SslGenerateMasterKey(prov, c_eph, c_peer_pub, &mut m_c, 0x0303, 0xC02F, &desc, ptr::null_mut(), 0, ptr::null_mut(), NCRYPT_SSL_CLIENT_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslGenerateMasterKey(prov, s_eph, s_peer_pub, &mut m_s, 0x0303, 0xC02F, &desc, ptr::null_mut(), 0, ptr::null_mut(), NCRYPT_SSL_SERVER_FLAG),
                ERROR_SUCCESS
            );
            // Cross-provider handle rejected.
            let mut bad_m = 0usize;
            assert_eq!(
                SslGenerateMasterKey(other, c_eph, c_peer_pub, &mut bad_m, 0x0303, 0xC02F, &desc, ptr::null_mut(), 0, ptr::null_mut(), NCRYPT_SSL_CLIENT_FLAG),
                NTE_INVALID_HANDLE
            );

            // Both sides compute identical Finished verify_data.
            let mut h = 0usize;
            assert_eq!(SslCreateHandshakeHash(prov, &mut h, 0x0303, 0xC02F, 0), ERROR_SUCCESS);
            assert_eq!(SslHashHandshake(prov, h, b"ecdhe-transcript".as_ptr(), 16, 0), ERROR_SUCCESS);
            let (mut f1, mut f2) = ([0u8; 12], [0u8; 12]);
            assert_eq!(SslComputeFinishedHash(prov, m_c, h, f1.as_mut_ptr(), 12, NCRYPT_SSL_CLIENT_FLAG), ERROR_SUCCESS);
            assert_eq!(SslComputeFinishedHash(prov, m_s, h, f2.as_mut_ptr(), 12, NCRYPT_SSL_CLIENT_FLAG), ERROR_SUCCESS);
            assert_eq!(f1, f2);

            // Export and re-import master key via OpaqueTransport; reject tampered blob.
            let opq_w = w("OpaqueTransport");
            let mut opq_len = 0u32;
            assert_eq!(
                SslExportKey(prov, m_c, opq_w.as_ptr(), ptr::null_mut(), 0, &mut opq_len, 0),
                ERROR_SUCCESS
            );
            let mut opq_blob = vec![0u8; opq_len as usize];
            assert_eq!(
                SslExportKey(prov, m_c, opq_w.as_ptr(), opq_blob.as_mut_ptr(), opq_len, &mut opq_len, 0),
                ERROR_SUCCESS
            );
            let mut m_reimported = 0usize;
            assert_eq!(
                SslImportKey(prov, &mut m_reimported, opq_w.as_ptr(), opq_blob.as_ptr(), opq_len, 0),
                ERROR_SUCCESS
            );
            let mut f3 = [0u8; 12];
            assert_eq!(SslComputeFinishedHash(prov, m_reimported, h, f3.as_mut_ptr(), 12, NCRYPT_SSL_CLIENT_FLAG), ERROR_SUCCESS);
            assert_eq!(f3, f1);

            let mut bad_opq = opq_blob.clone();
            *bad_opq.last_mut().unwrap() ^= 0x55;
            let mut bad_h = 0usize;
            assert_eq!(
                SslImportKey(prov, &mut bad_h, opq_w.as_ptr(), bad_opq.as_ptr(), opq_len, 0),
                NTE_BAD_DATA
            );

            for handle in [
                c_eph, s_eph, c_peer_pub, s_peer_pub, m_c, m_s, m_reimported, h, prov, other,
            ] {
                assert_eq!(SslFreeObject(handle, 0), ERROR_SUCCESS);
            }
        }
    }

    #[test]
    fn rsa_and_ecdsa_cert_private_key_sign_verify_client_auth_and_rsa_kex() {
        use crate::misc::crypt32::{
            CertCreateCertificateContext, CertCreateSelfSignCertificate, CertFreeCertificateContext,
        };
        use crate::misc::ncrypt::{NCryptCreatePersistedKey, NCryptFinalizeKey};
        use crate::misc::wintrust::{CryptAlgId, CryptDataBlob};

        unsafe {
            let mut prov = 0usize;
            assert_eq!(SslOpenProvider(&mut prov, ptr::null(), 0), ERROR_SUCCESS);
            let mut ksp = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut ksp, ptr::null(), 0), ERROR_SUCCESS);

            // 1. Guest self-signed RSA cert -> SslOpenPrivateKey -> Sign/Verify + RSA Key Exchange.
            let mut rsa_nk = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(ksp, &mut rsa_nk, w("RSA").as_ptr(), ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(rsa_nk, 0), ERROR_SUCCESS);
            let empty_seq = [0x30u8, 0x00];
            let name_blob = CryptDataBlob {
                cb_data: 2,
                pb_data: empty_seq.as_ptr(),
            };
            let null_param = [0x05u8, 0x00];
            let rsa_alg = CryptAlgId {
                psz_obj_id: b"1.2.840.113549.1.1.11\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: 2,
                    pb_data: null_param.as_ptr(),
                },
            };
            let rsa_cert = CertCreateSelfSignCertificate(
                rsa_nk,
                (&name_blob as *const CryptDataBlob).cast(),
                0,
                ptr::null(),
                (&rsa_alg as *const CryptAlgId).cast(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            );
            assert!(!rsa_cert.is_null());
            assert_eq!(NCryptFreeObject(rsa_nk), ERROR_SUCCESS);

            let mut ssl_rsa_priv = 0usize;
            assert_eq!(
                SslOpenPrivateKey(prov, &mut ssl_rsa_priv, rsa_cert, 0),
                ERROR_SUCCESS
            );
            assert_ne!(ssl_rsa_priv, 0);

            // Cert context with NO private key must fail SslOpenPrivateKey with NTE_NO_KEY.
            let der_ptr = rsa_cert.cast::<u8>().add(8).cast::<*const u8>().read_unaligned();
            let der_len = rsa_cert.cast::<u8>().add(16).cast::<u32>().read_unaligned();
            let pub_only_cert = CertCreateCertificateContext(1, der_ptr, der_len);
            assert!(!pub_only_cert.is_null());
            let mut missing_priv = 0usize;
            assert_eq!(
                SslOpenPrivateKey(prov, &mut missing_priv, pub_only_cert, 0),
                NTE_NO_KEY
            );
            assert_eq!(CertFreeCertificateContext(pub_only_cert), crate::types::TRUE);
            assert_eq!(CertFreeCertificateContext(rsa_cert), crate::types::TRUE);

            // SslEnumCipherSuites filtered by RSA private key returns RSA + TLS 1.3 suites.
            let (mut row, mut cursor) = (ptr::null_mut(), ptr::null_mut());
            let mut saw_rsa = false;
            while SslEnumCipherSuites(prov, ssl_rsa_priv, &mut row, &mut cursor, 0) == ERROR_SUCCESS {
                let rec = row.read_unaligned();
                if rec.protocol == 0x0303 {
                    assert_eq!(from_wide(rec.certificate.as_ptr()), "RSA");
                    saw_rsa = true;
                }
                assert_eq!(SslFreeBuffer(row.cast()), ERROR_SUCCESS);
            }
            assert!(saw_rsa);
            assert_eq!(SslFreeBuffer(cursor), ERROR_SUCCESS);

            // Export RSA public key and import it via SslImportKey.
            let rsa_pub_w = w("RSAPUBLICBLOB");
            let mut rpub_len = 0u32;
            assert_eq!(
                SslExportKey(prov, ssl_rsa_priv, rsa_pub_w.as_ptr(), ptr::null_mut(), 0, &mut rpub_len, 0),
                ERROR_SUCCESS
            );
            let mut rpub_blob = vec![0u8; rpub_len as usize];
            assert_eq!(
                SslExportKey(prov, ssl_rsa_priv, rsa_pub_w.as_ptr(), rpub_blob.as_mut_ptr(), rpub_len, &mut rpub_len, 0),
                ERROR_SUCCESS
            );
            let mut ssl_rsa_pub = 0usize;
            assert_eq!(
                SslImportKey(prov, &mut ssl_rsa_pub, rsa_pub_w.as_ptr(), rpub_blob.as_ptr(), rpub_len, 0),
                ERROR_SUCCESS
            );

            // SslSignHash + SslVerifySignature (SHA-256 with OID & raw 36B MD5+SHA1).
            let digest32 = Digest::Sha256.hash(b"tls-rsa-verify-data");
            let mut sig_len = 0u32;
            assert_eq!(
                SslSignHash(prov, ssl_rsa_priv, digest32.as_ptr(), 32, ptr::null_mut(), 0, &mut sig_len, NCRYPT_SSL_SIGN_INCLUDE_HASHOID),
                ERROR_SUCCESS
            );
            let mut sig = vec![0u8; sig_len as usize];
            assert_eq!(
                SslSignHash(prov, ssl_rsa_priv, digest32.as_ptr(), 32, sig.as_mut_ptr(), sig_len, &mut sig_len, NCRYPT_SSL_SIGN_INCLUDE_HASHOID),
                ERROR_SUCCESS
            );
            assert_eq!(
                SslVerifySignature(prov, ssl_rsa_pub, digest32.as_ptr(), 32, sig.as_ptr(), sig_len, NCRYPT_SSL_SIGN_INCLUDE_HASHOID),
                ERROR_SUCCESS
            );
            // Public-only key cannot sign.
            assert_eq!(
                SslSignHash(prov, ssl_rsa_pub, digest32.as_ptr(), 32, sig.as_mut_ptr(), sig_len, &mut sig_len, 0),
                NTE_INVALID_HANDLE
            );
            // Tampered signature must fail with NTE_BAD_SIGNATURE.
            sig[0] ^= 0x01;
            assert_eq!(
                SslVerifySignature(prov, ssl_rsa_pub, digest32.as_ptr(), 32, sig.as_ptr(), sig_len, NCRYPT_SSL_SIGN_INCLUDE_HASHOID),
                NTE_BAD_SIGNATURE
            );

            // RSA key exchange: SslGenerateMasterKey (client) -> SslImportMasterKey (server).
            let mut cr = [0x33u8; 32];
            let mut sr = [0x44u8; 32];
            let mut ver = 0x0303u32.to_le_bytes();
            let mut bufs = [
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_CLIENT_RANDOM,
                    pv_buffer: cr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 32,
                    buffer_type: NCRYPTBUFFER_SSL_SERVER_RANDOM,
                    pv_buffer: sr.as_mut_ptr().cast(),
                },
                NCryptBuffer {
                    cb_buffer: 4,
                    buffer_type: NCRYPTBUFFER_SSL_HIGHEST_VERSION,
                    pv_buffer: ver.as_mut_ptr().cast(),
                },
            ];
            let desc = NCryptBufferDesc {
                ul_version: NCRYPTBUFFER_VERSION,
                c_buffers: 3,
                p_buffers: bufs.as_mut_ptr(),
            };
            let mut enc_len = 0u32;
            let mut m_client = 0usize;
            assert_eq!(
                SslGenerateMasterKey(prov, 0, ssl_rsa_pub, &mut m_client, 0x0303, 0x009C, &desc, ptr::null_mut(), 0, &mut enc_len, NCRYPT_SSL_CLIENT_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(m_client, 0);
            let mut enc_pms = vec![0u8; enc_len as usize];
            assert_eq!(
                SslGenerateMasterKey(prov, 0, ssl_rsa_pub, &mut m_client, 0x0303, 0x009C, &desc, enc_pms.as_mut_ptr(), enc_len, &mut enc_len, NCRYPT_SSL_CLIENT_FLAG),
                ERROR_SUCCESS
            );
            let mut m_server = 0usize;
            assert_eq!(
                SslImportMasterKey(prov, ssl_rsa_priv, &mut m_server, 0x0303, 0x009C, &desc, enc_pms.as_ptr(), enc_len, NCRYPT_SSL_SERVER_FLAG),
                ERROR_SUCCESS
            );
            // Tampered encrypted PMS rejected with NTE_BAD_DATA.
            let mut bad_pms = enc_pms.clone();
            bad_pms[0] ^= 0xFF;
            let mut m_bad = 0usize;
            assert_eq!(
                SslImportMasterKey(prov, ssl_rsa_priv, &mut m_bad, 0x0303, 0x009C, &desc, bad_pms.as_ptr(), enc_len, NCRYPT_SSL_SERVER_FLAG),
                NTE_BAD_DATA
            );

            // Verify RSA client and server derived the exact same master secret via Finished.
            let mut h_rsa = 0usize;
            assert_eq!(SslCreateHandshakeHash(prov, &mut h_rsa, 0x0303, 0x009C, 0), ERROR_SUCCESS);
            assert_eq!(SslHashHandshake(prov, h_rsa, b"rsa-kex-msg".as_ptr(), 11, 0), ERROR_SUCCESS);
            let (mut fc, mut fs) = ([0u8; 12], [0u8; 12]);
            assert_eq!(SslComputeFinishedHash(prov, m_client, h_rsa, fc.as_mut_ptr(), 12, NCRYPT_SSL_CLIENT_FLAG), ERROR_SUCCESS);
            assert_eq!(SslComputeFinishedHash(prov, m_server, h_rsa, fs.as_mut_ptr(), 12, NCRYPT_SSL_CLIENT_FLAG), ERROR_SUCCESS);
            assert_eq!(fc, fs);

            // 2. ECDSA P-256 cert -> SslCreateClientAuthHash + SslComputeClientAuthHash + SslSignHash/Verify.
            let mut ec_nk = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(ksp, &mut ec_nk, w("ECDSA_P256").as_ptr(), ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(ec_nk, 0), ERROR_SUCCESS);
            let ec_alg = CryptAlgId {
                psz_obj_id: b"1.2.840.10045.4.3.2\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: 0,
                    pb_data: ptr::null(),
                },
            };
            let ec_cert = CertCreateSelfSignCertificate(
                ec_nk,
                (&name_blob as *const CryptDataBlob).cast(),
                0,
                ptr::null(),
                (&ec_alg as *const CryptAlgId).cast(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            );
            assert!(!ec_cert.is_null());
            assert_eq!(NCryptFreeObject(ec_nk), ERROR_SUCCESS);

            let mut ssl_ec_priv = 0usize;
            assert_eq!(SslOpenPrivateKey(prov, &mut ssl_ec_priv, ec_cert, 0), ERROR_SUCCESS);
            assert_eq!(CertFreeCertificateContext(ec_cert), crate::types::TRUE);

            let mut h_ca = 0usize;
            assert_eq!(
                SslCreateClientAuthHash(prov, &mut h_ca, 0x0303, 0x009C, w("SHA256").as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(SslHashHandshake(prov, h_ca, b"ClientHelloServerHello".as_ptr(), 22, 0), ERROR_SUCCESS);
            let mut ca_hash = [0u8; 32];
            let mut ca_len = 0u32;
            assert_eq!(
                SslComputeClientAuthHash(prov, m_client, h_ca, w("ECDSA").as_ptr(), ca_hash.as_mut_ptr(), 32, &mut ca_len, 0),
                ERROR_SUCCESS
            );
            assert_eq!(ca_len, 32);
            assert_eq!(
                ca_hash.as_slice(),
                hex_decode("1314fc0610c6d9b5ef3668f71239998a8a65a21ad377490bc391888ac80c56a7")
                    .as_slice()
            );

            let mut ec_sig_len = 0u32;
            assert_eq!(
                SslSignHash(prov, ssl_ec_priv, ca_hash.as_ptr(), 32, ptr::null_mut(), 0, &mut ec_sig_len, 0),
                ERROR_SUCCESS
            );
            let mut ec_sig = vec![0u8; ec_sig_len as usize];
            assert_eq!(
                SslSignHash(prov, ssl_ec_priv, ca_hash.as_ptr(), 32, ec_sig.as_mut_ptr(), ec_sig_len, &mut ec_sig_len, 0),
                ERROR_SUCCESS
            );
            let ecc_pub_w = w("ECCPUBLICBLOB");
            let mut epub_len = 0u32;
            assert_eq!(SslExportKey(prov, ssl_ec_priv, ecc_pub_w.as_ptr(), ptr::null_mut(), 0, &mut epub_len, 0), ERROR_SUCCESS);
            let mut epub_blob = vec![0u8; epub_len as usize];
            assert_eq!(SslExportKey(prov, ssl_ec_priv, ecc_pub_w.as_ptr(), epub_blob.as_mut_ptr(), epub_len, &mut epub_len, 0), ERROR_SUCCESS);
            let mut ssl_ec_pub = 0usize;
            assert_eq!(SslImportKey(prov, &mut ssl_ec_pub, ecc_pub_w.as_ptr(), epub_blob.as_ptr(), epub_len, 0), ERROR_SUCCESS);
            assert_eq!(SslVerifySignature(prov, ssl_ec_pub, ca_hash.as_ptr(), 32, ec_sig.as_ptr(), ec_sig_len, 0), ERROR_SUCCESS);
            ec_sig[0] ^= 0x80;
            assert_eq!(SslVerifySignature(prov, ssl_ec_pub, ca_hash.as_ptr(), 32, ec_sig.as_ptr(), ec_sig_len, 0), NTE_BAD_SIGNATURE);

            for handle in [
                ssl_rsa_priv, ssl_rsa_pub, m_client, m_server, h_rsa, ssl_ec_priv, ssl_ec_pub, h_ca, prov,
            ] {
                assert_eq!(SslFreeObject(handle, 0), ERROR_SUCCESS);
            }
            assert_eq!(NCryptFreeObject(ksp), ERROR_SUCCESS);
        }
    }
}
