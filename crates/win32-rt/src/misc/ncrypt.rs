// Ported from Wine 11.23 dlls/ncrypt/ (LGPL-2.1-or-later)
//! ncrypt.dll: Windows CNG Key Storage Provider (KSP) backed by `crate::misc::bcrypt`.
//!
//! Implements provider lifecycle, ephemeral and named persisted keys, RSA/ECDSA/ECDH/symmetric
//! key generation/import/export/sign/verify/encrypt/decrypt, ECDH secret agreement, key
//! derivation (`NCryptDeriveKey` & `NCryptKeyDerivation`), property management, algorithm/key/
//! provider enumeration, and `BCrypt*` forwarding exports.

use crate::misc::bcrypt::{self, Digest};
use crate::types::{BOOL, FALSE, TRUE};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

mod retail50;
// @exports NCryptNotifyChangeKey NCryptTranslateHandle
pub use retail50::{NCryptNotifyChangeKey, NCryptTranslateHandle};

mod ssl;
mod notify175;
mod protect215;
// @exports NCryptOpenKeyProtector NCryptCloseKeyProtector NCryptDuplicateKeyProtectorHandle
// @exports NCryptProtectKey NCryptUnprotectKey
pub use protect215::{
    NCryptCloseKeyProtector, NCryptDuplicateKeyProtectorHandle, NCryptOpenKeyProtector,
    NCryptProtectKey, NCryptUnprotectKey,
};
pub use notify175::SslGeneratePreMasterKey;
// @exports SslGeneratePreMasterKey
// @exports SslEnumProtocolProviders SslOpenProvider SslFreeObject SslFreeBuffer
// @exports SslEnumCipherSuites SslLookupCipherSuiteInfo SslGetCipherSuitePRFHashAlgorithm
// @exports SslIncrementProviderReferenceCount SslDecrementProviderReferenceCount
// @exports SslLookupCipherLengths SslEnumEccCurves SslGetProviderProperty
// @exports SslCreateHandshakeHash SslHashHandshake SslComputeSessionHash
// @exports SslCreateClientAuthHash SslComputeClientAuthHash SslComputeFinishedHash
// @exports SslComputeEapKeyBlock SslExportKeyingMaterial SslCreateEphemeralKey SslOpenPrivateKey
// @exports SslExportKey SslImportKey SslGetKeyProperty SslSignHash SslVerifySignature
// @exports SslGenerateMasterKey SslImportMasterKey SslGenerateSessionKeys SslEncryptPacket SslDecryptPacket
pub use ssl::{
    SslCreateClientAuthHash, SslComputeClientAuthHash, SslComputeFinishedHash,
    SslComputeEapKeyBlock, SslExportKeyingMaterial, SslCreateEphemeralKey, SslOpenPrivateKey,
    SslExportKey, SslImportKey, SslGetKeyProperty, SslSignHash, SslVerifySignature,
    SslGenerateMasterKey, SslImportMasterKey, SslGenerateSessionKeys, SslEncryptPacket, SslDecryptPacket,
    NCryptSslCipherLengths, NCryptSslCipherSuite, NCryptSslEccCurve, SslComputeSessionHash,
    SslCreateHandshakeHash, SslDecrementProviderReferenceCount, SslEnumCipherSuites,
    SslEnumEccCurves, SslEnumProtocolProviders, SslFreeBuffer, SslFreeObject,
    SslGetCipherSuitePRFHashAlgorithm, SslGetProviderProperty, SslHashHandshake,
    SslIncrementProviderReferenceCount, SslLookupCipherLengths, SslLookupCipherSuiteInfo,
    SslOpenProvider,
};
pub(super) use ssl::{schannel_suite_names, MS_SCHANNEL_PROVIDER};

mod protect;
// @exports NCryptCreateProtectionDescriptor NCryptCloseProtectionDescriptor
// @exports NCryptGetProtectionDescriptorInfo NCryptRegisterProtectionDescriptorName
// @exports NCryptQueryProtectionDescriptorName NCryptProtectSecret NCryptUnprotectSecret
// @exports NCryptStreamOpenToProtect NCryptStreamOpenToUnprotect
// @exports NCryptStreamOpenToUnprotectEx NCryptStreamUpdate NCryptStreamClose
pub use protect::{
    NCryptAllocPara, NCryptCloseProtectionDescriptor, NCryptCreateProtectionDescriptor,
    NCryptGetProtectionDescriptorInfo, NCryptProtectSecret, NCryptProtectStreamInfo,
    NCryptProtectStreamInfoEx, NCryptQueryProtectionDescriptorName,
    NCryptRegisterProtectionDescriptorName, NCryptStreamClose, NCryptStreamOpenToProtect,
    NCryptStreamOpenToUnprotect, NCryptStreamOpenToUnprotectEx, NCryptStreamUpdate,
    NCryptUnprotectSecret,
};

// Wine 12.0-rc2 dlls/ncrypt/ncrypt.spec and dlls/bcrypt/bcrypt.spec,
// Wine project authors (LGPL-2.1-or-later). Both DLLs export these CNG
// functions. They share one guest-local catalog and BCryptFreeBuffer ownership.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "BCryptAddContextFunction", ptr: crate::Ptr(bcrypt::BCryptAddContextFunction as *const ()) },
    crate::Export { name: "BCryptAddContextFunctionProvider", ptr: crate::Ptr(bcrypt::BCryptAddContextFunctionProvider as *const ()) },
    crate::Export { name: "BCryptCloseAlgorithmProvider", ptr: crate::Ptr(bcrypt::BCryptCloseAlgorithmProvider as *const ()) },
    crate::Export { name: "BCryptConfigureContext", ptr: crate::Ptr(bcrypt::BCryptConfigureContext as *const ()) },
    crate::Export { name: "BCryptConfigureContextFunction", ptr: crate::Ptr(bcrypt::BCryptConfigureContextFunction as *const ()) },
    crate::Export { name: "BCryptCreateContext", ptr: crate::Ptr(bcrypt::BCryptCreateContext as *const ()) },
    crate::Export { name: "BCryptCreateHash", ptr: crate::Ptr(bcrypt::BCryptCreateHash as *const ()) },
    crate::Export { name: "BCryptDecrypt", ptr: crate::Ptr(bcrypt::BCryptDecrypt as *const ()) },
    crate::Export { name: "BCryptDeleteContext", ptr: crate::Ptr(bcrypt::BCryptDeleteContext as *const ()) },
    crate::Export { name: "BCryptDeriveKey", ptr: crate::Ptr(bcrypt::BCryptDeriveKey as *const ()) },
    crate::Export { name: "BCryptDeriveKeyCapi", ptr: crate::Ptr(bcrypt::BCryptDeriveKeyCapi as *const ()) },
    crate::Export { name: "BCryptDeriveKeyPBKDF2", ptr: crate::Ptr(bcrypt::BCryptDeriveKeyPBKDF2 as *const ()) },
    crate::Export { name: "BCryptDestroyHash", ptr: crate::Ptr(bcrypt::BCryptDestroyHash as *const ()) },
    crate::Export { name: "BCryptDestroyKey", ptr: crate::Ptr(bcrypt::BCryptDestroyKey as *const ()) },
    crate::Export { name: "BCryptDestroySecret", ptr: crate::Ptr(bcrypt::BCryptDestroySecret as *const ()) },
    crate::Export { name: "BCryptDuplicateHash", ptr: crate::Ptr(bcrypt::BCryptDuplicateHash as *const ()) },
    crate::Export { name: "BCryptDuplicateKey", ptr: crate::Ptr(bcrypt::BCryptDuplicateKey as *const ()) },
    crate::Export { name: "BCryptEncrypt", ptr: crate::Ptr(bcrypt::BCryptEncrypt as *const ()) },
    crate::Export { name: "BCryptEnumAlgorithms", ptr: crate::Ptr(bcrypt::BCryptEnumAlgorithms as *const ()) },
    crate::Export { name: "BCryptEnumContextFunctionProviders", ptr: crate::Ptr(bcrypt::BCryptEnumContextFunctionProviders as *const ()) },
    crate::Export { name: "BCryptEnumContextFunctions", ptr: crate::Ptr(bcrypt::BCryptEnumContextFunctions as *const ()) },
    crate::Export { name: "BCryptEnumContexts", ptr: crate::Ptr(bcrypt::BCryptEnumContexts as *const ()) },
    crate::Export { name: "BCryptEnumProviders", ptr: crate::Ptr(bcrypt::BCryptEnumProviders as *const ()) },
    crate::Export { name: "BCryptEnumRegisteredProviders", ptr: crate::Ptr(bcrypt::BCryptEnumRegisteredProviders as *const ()) },
    crate::Export { name: "BCryptExportKey", ptr: crate::Ptr(bcrypt::BCryptExportKey as *const ()) },
    crate::Export { name: "BCryptFinalizeKeyPair", ptr: crate::Ptr(bcrypt::BCryptFinalizeKeyPair as *const ()) },
    crate::Export { name: "BCryptFinishHash", ptr: crate::Ptr(bcrypt::BCryptFinishHash as *const ()) },
    crate::Export { name: "BCryptFreeBuffer", ptr: crate::Ptr(bcrypt::BCryptFreeBuffer as *const ()) },
    crate::Export { name: "BCryptGenRandom", ptr: crate::Ptr(bcrypt::BCryptGenRandom as *const ()) },
    crate::Export { name: "BCryptGenerateKeyPair", ptr: crate::Ptr(bcrypt::BCryptGenerateKeyPair as *const ()) },
    crate::Export { name: "BCryptGenerateSymmetricKey", ptr: crate::Ptr(bcrypt::BCryptGenerateSymmetricKey as *const ()) },
    crate::Export { name: "BCryptGetFipsAlgorithmMode", ptr: crate::Ptr(bcrypt::BCryptGetFipsAlgorithmMode as *const ()) },
    crate::Export { name: "BCryptGetProperty", ptr: crate::Ptr(bcrypt::BCryptGetProperty as *const ()) },
    crate::Export { name: "BCryptHash", ptr: crate::Ptr(bcrypt::BCryptHash as *const ()) },
    crate::Export { name: "BCryptHashData", ptr: crate::Ptr(bcrypt::BCryptHashData as *const ()) },
    crate::Export { name: "BCryptImportKey", ptr: crate::Ptr(bcrypt::BCryptImportKey as *const ()) },
    crate::Export { name: "BCryptImportKeyPair", ptr: crate::Ptr(bcrypt::BCryptImportKeyPair as *const ()) },
    crate::Export { name: "BCryptKeyDerivation", ptr: crate::Ptr(bcrypt::BCryptKeyDerivation as *const ()) },
    crate::Export { name: "BCryptOpenAlgorithmProvider", ptr: crate::Ptr(bcrypt::BCryptOpenAlgorithmProvider as *const ()) },
    crate::Export { name: "BCryptQueryContextConfiguration", ptr: crate::Ptr(bcrypt::BCryptQueryContextConfiguration as *const ()) },
    crate::Export { name: "BCryptQueryContextFunctionConfiguration", ptr: crate::Ptr(bcrypt::BCryptQueryContextFunctionConfiguration as *const ()) },
    crate::Export { name: "BCryptQueryContextFunctionProperty", ptr: crate::Ptr(bcrypt::BCryptQueryContextFunctionProperty as *const ()) },
    crate::Export { name: "BCryptQueryProviderRegistration", ptr: crate::Ptr(bcrypt::BCryptQueryProviderRegistration as *const ()) },
    crate::Export { name: "BCryptRegisterConfigChangeNotify", ptr: crate::Ptr(bcrypt::BCryptRegisterConfigChangeNotify as *const ()) },
    crate::Export { name: "BCryptRegisterProvider", ptr: crate::Ptr(bcrypt::BCryptRegisterProvider as *const ()) },
    crate::Export { name: "BCryptRemoveContextFunction", ptr: crate::Ptr(bcrypt::BCryptRemoveContextFunction as *const ()) },
    crate::Export { name: "BCryptRemoveContextFunctionProvider", ptr: crate::Ptr(bcrypt::BCryptRemoveContextFunctionProvider as *const ()) },
    crate::Export { name: "BCryptResolveProviders", ptr: crate::Ptr(bcrypt::BCryptResolveProviders as *const ()) },
    crate::Export { name: "BCryptSecretAgreement", ptr: crate::Ptr(bcrypt::BCryptSecretAgreement as *const ()) },
    crate::Export { name: "BCryptSetContextFunctionProperty", ptr: crate::Ptr(bcrypt::BCryptSetContextFunctionProperty as *const ()) },
    crate::Export { name: "BCryptSetProperty", ptr: crate::Ptr(bcrypt::BCryptSetProperty as *const ()) },
    crate::Export { name: "BCryptSignHash", ptr: crate::Ptr(bcrypt::BCryptSignHash as *const ()) },
    crate::Export { name: "BCryptUnregisterConfigChangeNotify", ptr: crate::Ptr(bcrypt::BCryptUnregisterConfigChangeNotify as *const ()) },
    crate::Export { name: "BCryptUnregisterProvider", ptr: crate::Ptr(bcrypt::BCryptUnregisterProvider as *const ()) },
    crate::Export { name: "BCryptVerifySignature", ptr: crate::Ptr(bcrypt::BCryptVerifySignature as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// SECURITY_STATUS / NTSTATUS constants
// ---------------------------------------------------------------------------

pub type SECURITY_STATUS = i32;

const ERROR_SUCCESS: SECURITY_STATUS = 0;
const NTE_BAD_DATA: SECURITY_STATUS = 0x8009_0005u32 as i32;
const NTE_BAD_SIGNATURE: SECURITY_STATUS = 0x8009_0006u32 as i32;
const NTE_BAD_FLAGS: SECURITY_STATUS = 0x8009_0009u32 as i32;
const NTE_BAD_KEY_STATE: SECURITY_STATUS = 0x8009_000Bu32 as i32;
const NTE_NO_MEMORY: SECURITY_STATUS = 0x8009_000Eu32 as i32;
const NTE_EXISTS: SECURITY_STATUS = 0x8009_000Fu32 as i32;
const NTE_PERM: SECURITY_STATUS = 0x8009_0010u32 as i32;
const NTE_NOT_FOUND: SECURITY_STATUS = 0x8009_0011u32 as i32;
const NTE_BAD_PROVIDER: SECURITY_STATUS = 0x8009_0013u32 as i32;
const NTE_BAD_KEYSET: SECURITY_STATUS = 0x8009_0016u32 as i32;
const NTE_INVALID_HANDLE: SECURITY_STATUS = 0x8009_0026u32 as i32;
const NTE_INVALID_PARAMETER: SECURITY_STATUS = 0x8009_0027u32 as i32;
const NTE_BUFFER_TOO_SMALL: SECURITY_STATUS = 0x8009_0028u32 as i32;
const NTE_NOT_SUPPORTED: SECURITY_STATUS = 0x8009_0029u32 as i32;
const NTE_NO_MORE_ITEMS: SECURITY_STATUS = 0x8009_002Au32 as i32;
const NTE_INTERNAL_ERROR: SECURITY_STATUS = 0x8009_002Du32 as i32;
const HRESULT_RPC_X_NULL_REF_POINTER: SECURITY_STATUS = 0x8007_06F4u32 as i32;

const STATUS_SUCCESS: i32 = 0;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
const STATUS_DATA_ERROR: i32 = 0xC000_003Eu32 as i32;
const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;
const STATUS_INVALID_BUFFER_SIZE: i32 = 0xC000_0206u32 as i32;
const STATUS_NOT_FOUND: i32 = 0xC000_0225u32 as i32;
const STATUS_INVALID_SIGNATURE: i32 = 0xC000_A000u32 as i32;
const STATUS_AUTH_TAG_MISMATCH: i32 = 0xC000_A002u32 as i32;

// NCrypt flags
const NCRYPT_NO_PADDING_FLAG: u32 = 0x0000_0001;
const NCRYPT_PAD_PKCS1_FLAG: u32 = 0x0000_0002;
const NCRYPT_PAD_OAEP_FLAG: u32 = 0x0000_0004;
const NCRYPT_PAD_PSS_FLAG: u32 = 0x0000_0008;
const NCRYPT_PAD_CIPHER_FLAG: u32 = 0x0000_0010;
const NCRYPT_CIPHER_NO_PADDING_FLAG: u32 = 0x0000_0000;
const NCRYPT_CIPHER_BLOCK_PADDING_FLAG: u32 = 0x0000_0001;
const BCRYPT_BLOCK_PADDING: u32 = 0x0000_0001;
const BCRYPT_AUTH_CIPHER_MODE_INFO_SIZE: u32 = 88;
const NCRYPT_NO_KEY_VALIDATION: u32 = 0x0000_0008;
const NCRYPT_MACHINE_KEY_FLAG: u32 = 0x0000_0020;
const NCRYPT_SILENT_FLAG: u32 = 0x0000_0040;
const NCRYPT_OVERWRITE_KEY_FLAG: u32 = 0x0000_0080;
const NCRYPT_WRITE_KEY_TO_LEGACY_STORE_FLAG: u32 = 0x0000_0200;
const NCRYPT_DO_NOT_FINALIZE_FLAG: u32 = 0x0000_0400;
const NCRYPT_PERSIST_ONLY_FLAG: u32 = 0x4000_0000;
const NCRYPT_PERSIST_FLAG: u32 = 0x8000_0000;

const NCRYPT_ALLOW_ALL_USAGES: u32 = 0x00FF_FFFF;
const NCRYPT_ALLOW_EXPORT_FLAG: u32 = 0x0000_0001;
const NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG: u32 = 0x0000_0002;
const NCRYPT_IMPL_SOFTWARE_FLAG: u32 = 0x0000_0002;

// Operations / Interface classes (matching bcrypt.h / ncrypt.h)
const BCRYPT_CIPHER_OPERATION: u32 = 0x0000_0001;
const BCRYPT_ASYMMETRIC_ENCRYPTION_OPERATION: u32 = 0x0000_0004;
const BCRYPT_SECRET_AGREEMENT_OPERATION: u32 = 0x0000_0008;
const BCRYPT_SIGNATURE_OPERATION: u32 = 0x0000_0010;
const BCRYPT_KEY_DERIVATION_OPERATION: u32 = 0x0000_0040;

const BCRYPT_CIPHER_INTERFACE: u32 = 1;
const BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE: u32 = 3;
const BCRYPT_SECRET_AGREEMENT_INTERFACE: u32 = 4;
const BCRYPT_SIGNATURE_INTERFACE: u32 = 5;
const BCRYPT_KEY_DERIVATION_INTERFACE: u32 = 7;

// Blob magics
const BCRYPT_RSAPUBLIC_MAGIC: u32 = 0x3141_5352; // "RSA1"
const BCRYPT_RSAPRIVATE_MAGIC: u32 = 0x3241_5352; // "RSA2"
const BCRYPT_RSAFULLPRIVATE_MAGIC: u32 = 0x3341_5352; // "RSA3"
const BCRYPT_ECDSA_PUBLIC_P256_MAGIC: u32 = 0x3153_4345; // "ECS1"
const BCRYPT_ECDSA_PRIVATE_P256_MAGIC: u32 = 0x3253_4345; // "ECS2"
const BCRYPT_ECDSA_PUBLIC_P384_MAGIC: u32 = 0x3353_4345; // "ECS3"
const BCRYPT_ECDSA_PRIVATE_P384_MAGIC: u32 = 0x3453_4345; // "ECS4"
const BCRYPT_ECDSA_PUBLIC_P521_MAGIC: u32 = 0x3553_4345; // "ECS5"
const BCRYPT_ECDSA_PRIVATE_P521_MAGIC: u32 = 0x3653_4345; // "ECS6"
const BCRYPT_ECDSA_PUBLIC_GENERIC_MAGIC: u32 = 0x5044_4345; // "ECDP"
const BCRYPT_ECDSA_PRIVATE_GENERIC_MAGIC: u32 = 0x5644_4345; // "ECDV"
const BCRYPT_ECDH_PUBLIC_P256_MAGIC: u32 = 0x314B_4345; // "ECK1"
const BCRYPT_ECDH_PRIVATE_P256_MAGIC: u32 = 0x324B_4345; // "ECK2"
const BCRYPT_ECDH_PUBLIC_P384_MAGIC: u32 = 0x334B_4345; // "ECK3"
const BCRYPT_ECDH_PRIVATE_P384_MAGIC: u32 = 0x344B_4345; // "ECK4"
const BCRYPT_ECDH_PUBLIC_P521_MAGIC: u32 = 0x354B_4345; // "ECK5"
const BCRYPT_ECDH_PRIVATE_P521_MAGIC: u32 = 0x364B_4345; // "ECK6"
const BCRYPT_ECDH_PUBLIC_GENERIC_MAGIC: u32 = 0x504B_4345; // "ECKP"
const BCRYPT_ECDH_PRIVATE_GENERIC_MAGIC: u32 = 0x564B_4345; // "ECKV"
const BCRYPT_KEY_DATA_BLOB_MAGIC: u32 = 0x4D42_444B; // "KDBM"
const BCRYPT_OPAQUE_KEY_MAGIC: u32 = 0x5150_4F42; // "BOPQ"

// NCryptBuffer types / KDF parameter IDs
const NCRYPTBUFFER_PKCS_KEY_NAME: u32 = 45;
const KDF_HASH_ALGORITHM: u32 = 0x00;
const KDF_SECRET_PREPEND: u32 = 0x01;
const KDF_SECRET_APPEND: u32 = 0x02;
const KDF_TLS_PRF_LABEL: u32 = 0x04;
const KDF_TLS_PRF_SEED: u32 = 0x05;
const KDF_TLS_PRF_PROTOCOL: u32 = 0x07;
const KDF_ALGORITHMID: u32 = 0x08;
const KDF_PARTYUINFO: u32 = 0x09;
const KDF_PARTYVINFO: u32 = 0x0A;
const KDF_SUPPPUBINFO: u32 = 0x0B;
const KDF_SUPPPRIVINFO: u32 = 0x0C;
const KDF_LABEL: u32 = 0x0D;
const KDF_CONTEXT: u32 = 0x0E;
const KDF_SALT: u32 = 0x0F;
const KDF_ITERATION_COUNT: u32 = 0x10;
const KDF_GENERIC_PARAMETER: u32 = 0x11;
const KDF_HKDF_SALT: u32 = 0x13;
const KDF_HKDF_INFO: u32 = 0x14;

pub(super) const MS_KEY_STORAGE_PROVIDER: &str = "Microsoft Software Key Storage Provider";

// ---------------------------------------------------------------------------
// Win64 ABI structs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptCipherPaddingInfo {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub pb_iv: *mut u8,
    pub cb_iv: u32,
    pub pb_other_info: *mut u8,
    pub cb_other_info: u32,
}
const _: () = assert!(std::mem::size_of::<NCryptCipherPaddingInfo>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptBuffer {
    pub cb_buffer: u32,
    pub buffer_type: u32,
    pub pv_buffer: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<NCryptBuffer>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptBufferDesc {
    pub ul_version: u32,
    pub c_buffers: u32,
    pub p_buffers: *mut NCryptBuffer,
}
const _: () = assert!(std::mem::size_of::<NCryptBufferDesc>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptAlgorithmName {
    pub psz_name: *mut u16,
    pub dw_class: u32,
    pub dw_alg_operations: u32,
    pub dw_flags: u32,
}
const _: () = assert!(std::mem::size_of::<NCryptAlgorithmName>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptKeyName {
    pub psz_name: *mut u16,
    pub psz_algid: *mut u16,
    pub dw_legacy_key_spec: u32,
    pub dw_flags: u32,
}
const _: () = assert!(std::mem::size_of::<NCryptKeyName>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCryptProviderName {
    pub psz_name: *mut u16,
    pub psz_comment: *mut u16,
}
const _: () = assert!(std::mem::size_of::<NCryptProviderName>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct NCryptSupportedLengths {
    dw_min_length: u32,
    dw_max_length: u32,
    dw_increment: u32,
    dw_default_length: u32,
}
const _: () = assert!(std::mem::size_of::<NCryptSupportedLengths>() == 16);

// ---------------------------------------------------------------------------
// Algorithm catalog & internal state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyAlg {
    Rsa,
    EcdsaP256,
    EcdsaP384,
    EcdsaP521,
    EcdsaGeneric,
    EcdhP256,
    EcdhP384,
    EcdhP521,
    EcdhGeneric,
    Aes,
    Des3,
    Des3_112,
    Des,
    Rc2,
    Rc4,
    KdfSp800108,
    KdfSp80056A,
    KdfPbkdf2,
    KdfHkdf,
    KdfCapi,
    KdfTls11,
    KdfTls12,
    GenericPrivateKey,
}

impl KeyAlg {
    fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_uppercase().as_str() {
            "RSA" => Some(Self::Rsa),
            "ECDSA_P256" => Some(Self::EcdsaP256),
            "ECDSA_P384" => Some(Self::EcdsaP384),
            "ECDSA_P521" => Some(Self::EcdsaP521),
            "ECDSA" => Some(Self::EcdsaGeneric),
            "ECDH_P256" => Some(Self::EcdhP256),
            "ECDH_P384" => Some(Self::EcdhP384),
            "ECDH_P521" => Some(Self::EcdhP521),
            "ECDH" => Some(Self::EcdhGeneric),
            "AES" => Some(Self::Aes),
            "3DES" => Some(Self::Des3),
            "3DES_112" => Some(Self::Des3_112),
            "DES" => Some(Self::Des),
            "RC2" => Some(Self::Rc2),
            "RC4" => Some(Self::Rc4),
            "SP800_108_CTR_HMAC" => Some(Self::KdfSp800108),
            "SP800_56A_CONCAT" => Some(Self::KdfSp80056A),
            "PBKDF2" => Some(Self::KdfPbkdf2),
            "HKDF" => Some(Self::KdfHkdf),
            "CAPI_KDF" => Some(Self::KdfCapi),
            "TLS1_1_KDF" => Some(Self::KdfTls11),
            "TLS1_2_KDF" => Some(Self::KdfTls12),
            "GENERIC_PRIVATE_KEY" => Some(Self::GenericPrivateKey),
            _ => None,
        }
    }

    fn alg_name(self) -> &'static str {
        match self {
            Self::Rsa => "RSA",
            Self::EcdsaP256 => "ECDSA_P256",
            Self::EcdsaP384 => "ECDSA_P384",
            Self::EcdsaP521 => "ECDSA_P521",
            Self::EcdsaGeneric => "ECDSA",
            Self::EcdhP256 => "ECDH_P256",
            Self::EcdhP384 => "ECDH_P384",
            Self::EcdhP521 => "ECDH_P521",
            Self::EcdhGeneric => "ECDH",
            Self::Aes => "AES",
            Self::Des3 => "3DES",
            Self::Des3_112 => "3DES_112",
            Self::Des => "DES",
            Self::Rc2 => "RC2",
            Self::Rc4 => "RC4",
            Self::KdfSp800108 => "SP800_108_CTR_HMAC",
            Self::KdfSp80056A => "SP800_56A_CONCAT",
            Self::KdfPbkdf2 => "PBKDF2",
            Self::KdfHkdf => "HKDF",
            Self::KdfCapi => "CAPI_KDF",
            Self::KdfTls11 => "TLS1_1_KDF",
            Self::KdfTls12 => "TLS1_2_KDF",
            Self::GenericPrivateKey => "GENERIC_PRIVATE_KEY",
        }
    }

    fn alg_group(self) -> &'static str {
        match self {
            Self::Rsa => "RSA",
            Self::EcdsaP256 | Self::EcdsaP384 | Self::EcdsaP521 | Self::EcdsaGeneric => "ECDSA",
            Self::EcdhP256 | Self::EcdhP384 | Self::EcdhP521 | Self::EcdhGeneric => "ECDH",
            Self::Aes => "AES",
            Self::Des3 => "3DES",
            Self::Des3_112 => "3DES_112",
            Self::Des => "DES",
            Self::Rc2 => "RC2",
            Self::Rc4 => "RC4",
            Self::KdfSp800108
            | Self::KdfSp80056A
            | Self::KdfPbkdf2
            | Self::KdfHkdf
            | Self::KdfCapi
            | Self::KdfTls11
            | Self::KdfTls12
            | Self::GenericPrivateKey => "KDF",
        }
    }

    fn default_bits(self) -> u32 {
        match self {
            Self::Rsa => 1024,
            Self::EcdsaP256 | Self::EcdhP256 | Self::EcdsaGeneric | Self::EcdhGeneric => 256,
            Self::EcdsaP384 | Self::EcdhP384 => 384,
            Self::EcdsaP521 | Self::EcdhP521 => 521,
            Self::Aes => 256,
            Self::Des3 => 168,
            Self::Des3_112 => 112,
            Self::Des => 56,
            Self::Rc2 | Self::Rc4 => 128,
            Self::KdfSp800108
            | Self::KdfSp80056A
            | Self::KdfPbkdf2
            | Self::KdfHkdf
            | Self::KdfCapi
            | Self::KdfTls11
            | Self::KdfTls12
            | Self::GenericPrivateKey => 256,
        }
    }

    fn is_symmetric(self) -> bool {
        matches!(self, Self::Aes | Self::Des3 | Self::Des3_112 | Self::Des | Self::Rc2 | Self::Rc4)
    }

    fn is_kdf(self) -> bool {
        matches!(
            self,
            Self::KdfSp800108
                | Self::KdfSp80056A
                | Self::KdfPbkdf2
                | Self::KdfHkdf
                | Self::KdfCapi
                | Self::KdfTls11
                | Self::KdfTls12
                | Self::GenericPrivateKey
        )
    }

    fn is_asymmetric(self) -> bool {
        !self.is_symmetric() && !self.is_kdf()
    }

    fn supported_lengths(self) -> Option<NCryptSupportedLengths> {
        match self {
            Self::Rsa => Some(NCryptSupportedLengths {
                dw_min_length: 512,
                dw_max_length: 16384,
                dw_increment: 8,
                dw_default_length: 1024,
            }),
            Self::Aes => Some(NCryptSupportedLengths {
                dw_min_length: 128,
                dw_max_length: 256,
                dw_increment: 64,
                dw_default_length: 256,
            }),
            Self::Des3 => Some(NCryptSupportedLengths {
                dw_min_length: 168,
                dw_max_length: 168,
                dw_increment: 0,
                dw_default_length: 168,
            }),
            Self::Des3_112 => Some(NCryptSupportedLengths {
                dw_min_length: 112,
                dw_max_length: 112,
                dw_increment: 0,
                dw_default_length: 112,
            }),
            Self::Des => Some(NCryptSupportedLengths {
                dw_min_length: 56,
                dw_max_length: 56,
                dw_increment: 0,
                dw_default_length: 56,
            }),
            Self::Rc2 => Some(NCryptSupportedLengths {
                dw_min_length: 40,
                dw_max_length: 128,
                dw_increment: 8,
                dw_default_length: 128,
            }),
            Self::Rc4 => Some(NCryptSupportedLengths {
                dw_min_length: 8,
                dw_max_length: 512,
                dw_increment: 8,
                dw_default_length: 128,
            }),
            _ => None,
        }
    }

    fn key_byte_len(self, bits: u32) -> Option<usize> {
        match self {
            Self::Aes => matches!(bits, 128 | 192 | 256).then_some((bits / 8) as usize),
            Self::Des3 => matches!(bits, 168 | 192).then_some(24),
            Self::Des3_112 => matches!(bits, 112 | 128).then_some(16),
            Self::Des => matches!(bits, 56 | 64).then_some(8),
            Self::Rc2 => (40..=128).contains(&bits).then_some((bits as usize).div_ceil(8)),
            Self::Rc4 => (8..=512).contains(&bits).then_some((bits as usize).div_ceil(8)),
            _ => None,
        }
    }
}

struct AlgCatalogEntry {
    name: &'static str,
    class: u32,
    ops: u32,
}

const SUPPORTED_ALGORITHMS: &[AlgCatalogEntry] = &[
    AlgCatalogEntry {
        name: "RSA",
        class: BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE,
        ops: BCRYPT_ASYMMETRIC_ENCRYPTION_OPERATION | BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "DSA",
        class: BCRYPT_SIGNATURE_INTERFACE,
        ops: BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDSA_P256",
        class: BCRYPT_SIGNATURE_INTERFACE,
        ops: BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDSA_P384",
        class: BCRYPT_SIGNATURE_INTERFACE,
        ops: BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDSA_P521",
        class: BCRYPT_SIGNATURE_INTERFACE,
        ops: BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDSA",
        class: BCRYPT_SIGNATURE_INTERFACE,
        ops: BCRYPT_SIGNATURE_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDH_P256",
        class: BCRYPT_SECRET_AGREEMENT_INTERFACE,
        ops: BCRYPT_SECRET_AGREEMENT_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDH_P384",
        class: BCRYPT_SECRET_AGREEMENT_INTERFACE,
        ops: BCRYPT_SECRET_AGREEMENT_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDH_P521",
        class: BCRYPT_SECRET_AGREEMENT_INTERFACE,
        ops: BCRYPT_SECRET_AGREEMENT_OPERATION,
    },
    AlgCatalogEntry {
        name: "ECDH",
        class: BCRYPT_SECRET_AGREEMENT_INTERFACE,
        ops: BCRYPT_SECRET_AGREEMENT_OPERATION,
    },
    AlgCatalogEntry {
        name: "AES",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "3DES",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "3DES_112",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "DES",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "RC2",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "RC4",
        class: BCRYPT_CIPHER_INTERFACE,
        ops: BCRYPT_CIPHER_OPERATION,
    },
    AlgCatalogEntry {
        name: "SP800_108_CTR_HMAC",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "SP800_56A_CONCAT",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "PBKDF2",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "HKDF",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "CAPI_KDF",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "TLS1_1_KDF",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
    AlgCatalogEntry {
        name: "TLS1_2_KDF",
        class: BCRYPT_KEY_DERIVATION_INTERFACE,
        ops: BCRYPT_KEY_DERIVATION_OPERATION,
    },
];

struct ProviderObject {
    refs: usize,
    props: HashMap<String, Vec<u8>>,
}

struct KeyObject {
    refs: usize,
    provider_handle: usize,
    alg: KeyAlg,
    key_name: Option<String>,
    machine_key: bool,
    legacy_key_spec: u32,
    bit_len: u32,
    finalized: bool,
    /// True once `bcrypt_key` is already finalized (e.g. from `BCryptImportKey*` or `NCryptFinalizeKey`).
    bcrypt_finalized: bool,
    /// Owned `BCRYPT_KEY_HANDLE` (0 if KDF/raw-secret key or pending symmetric key).
    bcrypt_key: usize,
    /// Raw secret bytes for symmetric or KDF keys (used by `NCryptKeyDerivation` and persistence).
    raw_secret: Option<Vec<u8>>,
    props: HashMap<String, Vec<u8>>,
}

struct SecretObject {
    /// Owned `BCRYPT_SECRET_HANDLE`.
    bcrypt_secret: usize,
    /// Raw shared secret bytes (big-endian X coordinate) for HKDF support.
    raw_secret: Vec<u8>,
}

enum NcryptObject {
    Provider(ProviderObject),
    Key(KeyObject),
    Secret(SecretObject),
}

#[derive(Clone)]
struct PersistedKeyRecord {
    name: String,
    alg: KeyAlg,
    legacy_key_spec: u32,
    machine_key: bool,
    bit_len: u32,
    /// Exported BCrypt blob (`RSAFULLPRIVATEBLOB` / `RSAPUBLICBLOB` / `ECCPRIVATEBLOB` / `ECCPUBLICBLOB` / `KeyDataBlob`)
    blob_type: String,
    blob: Vec<u8>,
    raw_secret: Option<Vec<u8>>,
    props: HashMap<String, Vec<u8>>,
}

struct KeyEnumState {
    entries: Vec<(String, String, u32, u32)>,
    index: usize,
}

struct NcryptState {
    next_handle: usize,
    objects: HashMap<usize, NcryptObject>,
    /// Keyed by `(machine_key, name.to_ascii_lowercase())`.
    persisted: HashMap<(bool, String), PersistedKeyRecord>,
    /// Heap buffers returned by `NCryptEnum*` to be freed by `NCryptFreeBuffer`.
    buffers: HashSet<usize>,
    /// Active key enumeration states (also freed via `NCryptFreeBuffer`).
    enums: HashMap<usize, KeyEnumState>,
    ssl: ssl::ProtocolState,
    protect: protect::ProtectState,
}

impl NcryptState {
    fn new() -> Self {
        Self {
            next_handle: 0x6100_0001,
            objects: HashMap::new(),
            persisted: HashMap::new(),
            buffers: HashSet::new(),
            enums: HashMap::new(),
            ssl: ssl::ProtocolState::default(),
            protect: protect::ProtectState::default(),
        }
    }

    fn alloc_handle(&mut self) -> usize {
        let h = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(4);
        if self.next_handle < 0x6100_0001 {
            self.next_handle = 0x6100_0001;
        }
        h
    }

    fn provider_addref(&mut self, prov_h: usize) {
        if let Some(NcryptObject::Provider(p)) = self.objects.get_mut(&prov_h) {
            p.refs += 1;
        }
    }

    fn provider_release(&mut self, prov_h: usize) {
        let remove = if let Some(NcryptObject::Provider(p)) = self.objects.get_mut(&prov_h) {
            if p.refs > 1 {
                p.refs -= 1;
                false
            } else {
                true
            }
        } else {
            false
        };
        if remove {
            self.objects.remove(&prov_h);
        }
    }
}

static STATE: LazyLock<Mutex<NcryptState>> = LazyLock::new(|| Mutex::new(NcryptState::new()));

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn wide_bytes(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    out.extend_from_slice(&[0, 0]);
    out
}

fn map_ntstatus(status: i32) -> SECURITY_STATUS {
    match status {
        STATUS_SUCCESS => ERROR_SUCCESS,
        STATUS_INVALID_HANDLE => NTE_INVALID_HANDLE,
        STATUS_INVALID_PARAMETER => NTE_INVALID_PARAMETER,
        STATUS_INVALID_BUFFER_SIZE => NTE_INVALID_PARAMETER,
        STATUS_NO_MEMORY => NTE_NO_MEMORY,
        STATUS_ACCESS_DENIED => NTE_PERM,
        STATUS_BUFFER_TOO_SMALL => NTE_BUFFER_TOO_SMALL,
        STATUS_DATA_ERROR | STATUS_AUTH_TAG_MISMATCH => NTE_BAD_DATA,
        STATUS_NOT_SUPPORTED => NTE_NOT_SUPPORTED,
        STATUS_NOT_FOUND => NTE_NOT_FOUND,
        STATUS_INVALID_SIGNATURE => NTE_BAD_SIGNATURE,
        other if other == NTE_BAD_DATA => NTE_BAD_DATA,
        _ => NTE_INTERNAL_ERROR,
    }
}

unsafe fn open_bcrypt_alg(name: &str) -> Result<*mut c_void, SECURITY_STATUS> {
    let w = crate::strings::to_wide_z(name);
    let mut h: *mut c_void = std::ptr::null_mut();
    let st = bcrypt::BCryptOpenAlgorithmProvider(&mut h, w.as_ptr(), std::ptr::null(), 0);
    if st != STATUS_SUCCESS {
        return Err(map_ntstatus(st));
    }
    Ok(h)
}

unsafe fn export_bcrypt_key_bytes(h_key: *mut c_void, blob_type: &str) -> Result<Vec<u8>, SECURITY_STATUS> {
    let w = crate::strings::to_wide_z(blob_type);
    let mut sz = 0u32;
    let st = bcrypt::BCryptExportKey(
        h_key,
        std::ptr::null_mut(),
        w.as_ptr(),
        std::ptr::null_mut(),
        0,
        &mut sz,
        0,
    );
    if st != STATUS_SUCCESS {
        return Err(map_ntstatus(st));
    }
    let mut buf = vec![0u8; sz as usize];
    let st2 = bcrypt::BCryptExportKey(
        h_key,
        std::ptr::null_mut(),
        w.as_ptr(),
        buf.as_mut_ptr(),
        sz,
        &mut sz,
        0,
    );
    if st2 != STATUS_SUCCESS {
        return Err(map_ntstatus(st2));
    }
    buf.truncate(sz as usize);
    Ok(buf)
}

unsafe fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn init_key_properties(
    alg: KeyAlg,
    provider_handle: usize,
    key_name: Option<&str>,
    machine_key: bool,
    bit_len: u32,
) -> HashMap<String, Vec<u8>> {
    let mut props = HashMap::new();
    props.insert("Algorithm Name".to_string(), wide_bytes(alg.alg_name()));
    props.insert("Algorithm Group".to_string(), wide_bytes(alg.alg_group()));
    props.insert("Length".to_string(), bit_len.to_le_bytes().to_vec());
    props.insert("PublicKeyLength".to_string(), bit_len.to_le_bytes().to_vec());

    if let Some(lens) = alg.supported_lengths() {
        let mut v = Vec::with_capacity(16);
        v.extend_from_slice(&lens.dw_min_length.to_le_bytes());
        v.extend_from_slice(&lens.dw_max_length.to_le_bytes());
        v.extend_from_slice(&lens.dw_increment.to_le_bytes());
        v.extend_from_slice(&lens.dw_default_length.to_le_bytes());
        props.insert("Lengths".to_string(), v);
    }

    update_length_dependent_props(&mut props, alg, bit_len);

    props.insert("Export Policy".to_string(), 0u32.to_le_bytes().to_vec());
    props.insert("Key Usage".to_string(), NCRYPT_ALLOW_ALL_USAGES.to_le_bytes().to_vec());
    let key_type = if machine_key { NCRYPT_MACHINE_KEY_FLAG } else { 0 };
    props.insert("Key Type".to_string(), key_type.to_le_bytes().to_vec());
    props.insert("Provider Handle".to_string(), (provider_handle as u64).to_le_bytes().to_vec());

    if let Some(name) = key_name {
        props.insert("Name".to_string(), wide_bytes(name));
        props.insert("Unique Name".to_string(), wide_bytes(name));
    }

    props
}

fn update_length_dependent_props(props: &mut HashMap<String, Vec<u8>>, alg: KeyAlg, bit_len: u32) {
    props.insert("Length".to_string(), bit_len.to_le_bytes().to_vec());
    props.insert("PublicKeyLength".to_string(), bit_len.to_le_bytes().to_vec());
    match alg {
        KeyAlg::Rsa => {
            let block = bit_len.div_ceil(8);
            props.insert("Block Length".to_string(), block.to_le_bytes().to_vec());
            props.insert("SignatureLength".to_string(), block.to_le_bytes().to_vec());
        }
        KeyAlg::EcdsaP256 | KeyAlg::EcdsaP384 | KeyAlg::EcdsaP521 | KeyAlg::EcdsaGeneric => {
            let coord = match bit_len {
                384 => 48u32,
                521 => 66u32,
                _ => 32u32,
            };
            props.insert("Block Length".to_string(), coord.to_le_bytes().to_vec());
            props.insert("SignatureLength".to_string(), (coord * 2).to_le_bytes().to_vec());
        }
        KeyAlg::EcdhP256 | KeyAlg::EcdhP384 | KeyAlg::EcdhP521 | KeyAlg::EcdhGeneric => {
            let coord = match bit_len {
                384 => 48u32,
                521 => 66u32,
                _ => 32u32,
            };
            props.insert("Block Length".to_string(), coord.to_le_bytes().to_vec());
        }
        KeyAlg::Aes => {
            props.insert("Block Length".to_string(), 16u32.to_le_bytes().to_vec());
        }
        KeyAlg::Des3 | KeyAlg::Des3_112 | KeyAlg::Des | KeyAlg::Rc2 => {
            props.insert("Block Length".to_string(), 8u32.to_le_bytes().to_vec());
        }
        KeyAlg::Rc4 => {
            props.insert("Block Length".to_string(), 1u32.to_le_bytes().to_vec());
        }
        _ => {}
    }
}

unsafe fn extract_key_name_from_params(params: *const NCryptBufferDesc) -> Option<String> {
    if params.is_null() {
        return None;
    }
    let desc = std::ptr::read_unaligned(params);
    if desc.c_buffers == 0 || desc.p_buffers.is_null() {
        return None;
    }
    for i in 0..desc.c_buffers as usize {
        let buf = std::ptr::read_unaligned(desc.p_buffers.add(i));
        if buf.buffer_type == NCRYPTBUFFER_PKCS_KEY_NAME && !buf.pv_buffer.is_null() && buf.cb_buffer >= 2 {
            let units_len = (buf.cb_buffer as usize) / 2;
            let mut units = Vec::with_capacity(units_len);
            let p = buf.pv_buffer as *const u16;
            for j in 0..units_len {
                let ch = std::ptr::read_unaligned(p.add(j));
                if ch == 0 {
                    break;
                }
                units.push(ch);
            }
            return Some(String::from_utf16_lossy(&units));
        }
    }
    None
}

fn validate_rsa_blob_layout(data: &[u8]) -> Result<u32, SECURITY_STATUS> {
    if data.len() < 24 {
        return Err(NTE_BAD_DATA);
    }
    let magic = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let bit_len = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let cb_pub_exp = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let cb_modulus = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    let cb_p1 = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
    let cb_p2 = u32::from_le_bytes(data[20..24].try_into().unwrap()) as usize;

    if cb_pub_exp == 0 || cb_pub_exp > 8 || cb_modulus == 0 {
        return Err(NTE_BAD_DATA);
    }

    let expected = match magic {
        BCRYPT_RSAPUBLIC_MAGIC => 24usize
            .checked_add(cb_pub_exp)
            .and_then(|v| v.checked_add(cb_modulus)),
        BCRYPT_RSAPRIVATE_MAGIC => 24usize
            .checked_add(cb_pub_exp)
            .and_then(|v| v.checked_add(cb_modulus))
            .and_then(|v| v.checked_add(cb_p1))
            .and_then(|v| v.checked_add(cb_p2)),
        BCRYPT_RSAFULLPRIVATE_MAGIC => 24usize
            .checked_add(cb_pub_exp)
            .and_then(|v| v.checked_add(cb_modulus))
            .and_then(|v| v.checked_add(cb_p1))
            .and_then(|v| v.checked_add(cb_p2))
            .and_then(|v| v.checked_add(cb_p1))
            .and_then(|v| v.checked_add(cb_p2))
            .and_then(|v| v.checked_add(cb_p1))
            .and_then(|v| v.checked_add(cb_modulus)),
        _ => return Err(NTE_INVALID_PARAMETER),
    };
    let Some(expected) = expected else {
        return Err(NTE_BAD_DATA);
    };
    if data.len() != expected {
        return Err(NTE_BAD_DATA);
    }
    let _ = bit_len;
    Ok((cb_modulus * 8) as u32)
}

fn decode_utf16_le_bytes(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

fn curve_name_to_bit_len(name: &str) -> Option<u32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "nistp256" | "ecdsa_p256" | "ecdh_p256" | "secp256r1" => Some(256),
        "nistp384" | "ecdsa_p384" | "ecdh_p384" | "secp384r1" => Some(384),
        "nistp521" | "ecdsa_p521" | "ecdh_p521" | "secp521r1" => Some(521),
        _ => None,
    }
}

unsafe fn key_is_aead_mode(bcrypt_key: usize, props: &HashMap<String, Vec<u8>>) -> bool {
    if let Some(cm) = props.get("ChainingMode") {
        let s = decode_utf16_le_bytes(cm);
        return s.eq_ignore_ascii_case("ChainingModeGCM")
            || s.eq_ignore_ascii_case("ChainingModeCCM");
    }
    if bcrypt_key != 0 {
        let prop_w = crate::strings::to_wide_z("ChainingMode");
        let mut buf = [0u8; 64];
        let mut res = 0u32;
        if bcrypt::BCryptGetProperty(
            bcrypt_key as *mut c_void,
            prop_w.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut res,
            0,
        ) == STATUS_SUCCESS
            && res > 0
        {
            let s = decode_utf16_le_bytes(&buf[..(res as usize).min(buf.len())]);
            return s.eq_ignore_ascii_case("ChainingModeGCM")
                || s.eq_ignore_ascii_case("ChainingModeCCM");
        }
    }
    false
}

fn hkdf_extract_expand(
    digest: Digest,
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    out_len: usize,
) -> Result<Vec<u8>, SECURITY_STATUS> {
    let hlen = digest.len();
    if hlen == 0 || out_len > 255usize.saturating_mul(hlen) {
        return Err(NTE_INVALID_PARAMETER);
    }
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let prk = if salt.is_empty() {
        let zeros = vec![0u8; hlen];
        digest.hmac(&zeros, ikm)
    } else {
        digest.hmac(salt, ikm)
    };
    let n = out_len.div_ceil(hlen);
    let mut out = Vec::with_capacity(n * hlen);
    let mut t_prev: Vec<u8> = Vec::new();
    for ctr in 1..=(n as u8) {
        let mut msg = Vec::with_capacity(t_prev.len() + info.len() + 1);
        msg.extend_from_slice(&t_prev);
        msg.extend_from_slice(info);
        msg.push(ctr);
        t_prev = digest.hmac(&prk, &msg);
        out.extend_from_slice(&t_prev);
    }
    out.truncate(out_len);
    Ok(out)
}

fn p_hash(d: Digest, secret: &[u8], seed: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len + d.len());
    let mut a = d.hmac(secret, seed);
    while out.len() < out_len {
        let mut msg = Vec::with_capacity(a.len() + seed.len());
        msg.extend_from_slice(&a);
        msg.extend_from_slice(seed);
        out.extend_from_slice(&d.hmac(secret, &msg));
        a = d.hmac(secret, &a);
    }
    out.truncate(out_len);
    out
}

pub(super) fn pbkdf2_hmac(digest: Digest, pass: &[u8], salt: &[u8], iters: u64, dk_len: usize) -> Vec<u8> {
    let hlen = digest.len();
    let blocks = dk_len.div_ceil(hlen);
    let mut out = Vec::with_capacity(blocks * hlen);
    for blk in 1..=(blocks as u32) {
        let mut init = Vec::with_capacity(salt.len() + 4);
        init.extend_from_slice(salt);
        init.extend_from_slice(&blk.to_be_bytes());
        let mut u = digest.hmac(pass, &init);
        let mut t = u.clone();
        for _ in 1..iters {
            u = digest.hmac(pass, &u);
            for (ti, &ui) in t.iter_mut().zip(u.iter()) {
                *ti ^= ui;
            }
        }
        out.extend_from_slice(&t);
    }
    out.truncate(dk_len);
    out
}

unsafe fn persist_key_record(st: &mut NcryptState, key: &KeyObject) -> Result<(), SECURITY_STATUS> {
    let Some(ref name) = key.key_name else {
        return Ok(());
    };
    let (blob_type, blob) = if key.bcrypt_key != 0 {
        let candidates: &[&str] = match key.alg {
            KeyAlg::Rsa => &["RSAFULLPRIVATEBLOB", "RSAPRIVATEBLOB", "RSAPUBLICBLOB"],
            KeyAlg::EcdsaP256
            | KeyAlg::EcdsaP384
            | KeyAlg::EcdsaP521
            | KeyAlg::EcdsaGeneric
            | KeyAlg::EcdhP256
            | KeyAlg::EcdhP384
            | KeyAlg::EcdhP521
            | KeyAlg::EcdhGeneric => &["ECCPRIVATEBLOB", "ECCPUBLICBLOB"],
            _ => &["KeyDataBlob"],
        };
        let mut exported = None;
        for &bt in candidates {
            if let Ok(b) = export_bcrypt_key_bytes(key.bcrypt_key as *mut c_void, bt) {
                exported = Some((bt.to_string(), b));
                break;
            }
        }
        exported.ok_or(NTE_INTERNAL_ERROR)?
    } else {
        ("KDFSECRET".to_string(), key.raw_secret.clone().unwrap_or_default())
    };

    let rec = PersistedKeyRecord {
        name: name.clone(),
        alg: key.alg,
        legacy_key_spec: key.legacy_key_spec,
        machine_key: key.machine_key,
        bit_len: key.bit_len,
        blob_type,
        blob,
        raw_secret: key.raw_secret.clone(),
        props: key.props.clone(),
    };
    st.persisted.insert((key.machine_key, name.to_ascii_lowercase()), rec);
    retail50::notify_key_change(key.machine_key);
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 NCrypt APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NCryptOpenStorageProvider(
    ph_provider: *mut usize,
    psz_provider_name: *const u16,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if ph_provider.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_provider, 0);
    if dw_flags != 0 {
        return NTE_BAD_FLAGS;
    }
    // The only registered storage provider is the software KSP. In
    // particular the separately enumerable Schannel catalog is not a KSP.
    if let Some(name) = crate::strings::read_wide_z_opt(psz_provider_name, 512) {
        if !name.is_empty() && !name.eq_ignore_ascii_case(MS_KEY_STORAGE_PROVIDER) {
            return NTE_BAD_PROVIDER;
        }
    }

    let mut props = HashMap::new();
    props.insert("Name".to_string(), wide_bytes(MS_KEY_STORAGE_PROVIDER));
    props.insert("Impl Type".to_string(), NCRYPT_IMPL_SOFTWARE_FLAG.to_le_bytes().to_vec());
    props.insert("Version".to_string(), 0x0001_0000u32.to_le_bytes().to_vec());
    props.insert("Max Name Length".to_string(), 260u32.to_le_bytes().to_vec());
    props.insert("Security Descr Support".to_string(), 0u32.to_le_bytes().to_vec());

    let mut st = STATE.lock().unwrap();
    let h = st.alloc_handle();
    st.objects.insert(
        h,
        NcryptObject::Provider(ProviderObject {
            refs: 1,
            props,
        }),
    );
    std::ptr::write_unaligned(ph_provider, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptFreeObject(h_object: usize) -> SECURITY_STATUS {
    if h_object == 0 {
        return NTE_INVALID_HANDLE;
    }
    let mut st = STATE.lock().unwrap();
    let kind = match st.objects.get_mut(&h_object) {
        None => return NTE_INVALID_HANDLE,
        Some(NcryptObject::Provider(p)) => {
            if p.refs > 1 {
                p.refs -= 1;
                return ERROR_SUCCESS;
            }
            0u8
        }
        Some(NcryptObject::Key(key)) => {
            if key.refs > 1 {
                key.refs -= 1;
                return ERROR_SUCCESS;
            }
            1u8
        }
        Some(NcryptObject::Secret(_)) => 2u8,
    };

    let Some(obj) = st.objects.remove(&h_object) else {
        return NTE_INVALID_HANDLE;
    };
    match (kind, obj) {
        (0, NcryptObject::Provider(_)) => ERROR_SUCCESS,
        (1, NcryptObject::Key(k)) => {
            let prov_h = k.provider_handle;
            st.provider_release(prov_h);
            drop(st);
            if k.bcrypt_key != 0 {
                let _ = bcrypt::BCryptDestroyKey(k.bcrypt_key as *mut c_void);
            }
            ERROR_SUCCESS
        }
        (2, NcryptObject::Secret(s)) => {
            drop(st);
            if s.bcrypt_secret != 0 {
                let _ = bcrypt::BCryptDestroySecret(s.bcrypt_secret as *mut c_void);
            }
            ERROR_SUCCESS
        }
        _ => NTE_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn NCryptFreeBuffer(pv_input: *mut c_void) -> SECURITY_STATUS {
    if pv_input.is_null() {
        return ERROR_SUCCESS;
    }
    let key = pv_input as usize;
    let mut st = STATE.lock().unwrap();
    if st.enums.remove(&key).is_some() {
        return ERROR_SUCCESS;
    }
    if st.buffers.remove(&key) {
        drop(st);
        crate::heap::free(pv_input);
        return ERROR_SUCCESS;
    }
    NTE_INVALID_PARAMETER
}

// A certificate may outlive its caller's handle. Retain a finalized key
// without exporting it, changing its export policy or opening a key file.
pub(super) fn retain_certificate_key(handle: usize) -> bool {
    let mut state = STATE.lock().unwrap();
    let Some(NcryptObject::Key(key)) = state.objects.get_mut(&handle) else {
        return false;
    };
    if !key.finalized || key.refs == usize::MAX {
        return false;
    }
    key.refs += 1;
    true
}

pub(super) fn certificate_key_name(handle: usize) -> Option<(Option<String>, bool)> {
    let state = STATE.lock().unwrap();
    let NcryptObject::Key(key) = state.objects.get(&handle)? else { return None };
    Some((key.key_name.clone(), key.machine_key))
}

pub unsafe extern "win64" fn NCryptIsKeyHandle(h_key: usize) -> BOOL {
    if h_key == 0 {
        return FALSE;
    }
    let st = STATE.lock().unwrap();
    if matches!(st.objects.get(&h_key), Some(NcryptObject::Key(_))) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn NCryptIsAlgSupported(
    h_provider: usize,
    psz_alg_id: *const u16,
    dw_flags: u32,
) -> SECURITY_STATUS {
    {
        let st = STATE.lock().unwrap();
        if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
            return NTE_INVALID_HANDLE;
        }
    }
    if psz_alg_id.is_null() {
        return HRESULT_RPC_X_NULL_REF_POINTER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    let alg = crate::strings::from_wide(psz_alg_id);
    if alg.eq_ignore_ascii_case("RSA_SIGN") {
        return NTE_NOT_SUPPORTED;
    }
    if SUPPORTED_ALGORITHMS
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case(&alg))
    {
        ERROR_SUCCESS
    } else {
        NTE_NOT_SUPPORTED
    }
}

pub unsafe extern "win64" fn NCryptCreatePersistedKey(
    h_provider: usize,
    ph_key: *mut usize,
    psz_alg_id: *const u16,
    psz_key_name: *const u16,
    dw_legacy_key_spec: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if !ph_key.is_null() {
        std::ptr::write_unaligned(ph_key, 0);
    }
    {
        let st = STATE.lock().unwrap();
        if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
            return NTE_INVALID_HANDLE;
        }
    }
    if ph_key.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if psz_alg_id.is_null() {
        return HRESULT_RPC_X_NULL_REF_POINTER;
    }
    let allowed_flags = NCRYPT_MACHINE_KEY_FLAG | NCRYPT_OVERWRITE_KEY_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed_flags) != 0 {
        return NTE_BAD_FLAGS;
    }

    let alg_name = crate::strings::from_wide(psz_alg_id);
    let Some(alg) = KeyAlg::from_name(&alg_name) else {
        return NTE_NOT_SUPPORTED;
    };
    let key_name = crate::strings::from_wide_opt(psz_key_name).filter(|s| !s.is_empty());
    let machine_key = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;
    let overwrite = (dw_flags & NCRYPT_OVERWRITE_KEY_FLAG) != 0;

    if let Some(ref name) = key_name {
        let st = STATE.lock().unwrap();
        if !overwrite && st.persisted.contains_key(&(machine_key, name.to_ascii_lowercase())) {
            return NTE_EXISTS;
        }
    }

    let bit_len = alg.default_bits();
    let bcrypt_key = if alg.is_asymmetric() {
        let alg_h = match open_bcrypt_alg(alg.alg_name()) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let mut kh: *mut c_void = std::ptr::null_mut();
        let st_gen = bcrypt::BCryptGenerateKeyPair(alg_h, &mut kh, bit_len, 0);
        let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
        if st_gen != STATUS_SUCCESS {
            return map_ntstatus(st_gen);
        }
        kh as usize
    } else {
        0usize
    };

    let props = init_key_properties(alg, h_provider, key_name.as_deref(), machine_key, bit_len);

    let mut st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
        drop(st);
        if bcrypt_key != 0 {
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
        }
        return NTE_INVALID_HANDLE;
    }
    st.provider_addref(h_provider);
    let h = st.alloc_handle();
    st.objects.insert(
        h,
        NcryptObject::Key(KeyObject {
            refs: 1,
            provider_handle: h_provider,
            alg,
            key_name,
            machine_key,
            legacy_key_spec: dw_legacy_key_spec,
            bit_len,
            finalized: false,
            bcrypt_finalized: false,
            bcrypt_key,
            raw_secret: None,
            props,
        }),
    );
    std::ptr::write_unaligned(ph_key, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptFinalizeKey(h_key: usize, dw_flags: u32) -> SECURITY_STATUS {
    let allowed =
        NCRYPT_NO_KEY_VALIDATION | NCRYPT_WRITE_KEY_TO_LEGACY_STORE_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }

    // Extract parameters needed for key finalization without holding lock during crypto gen.
    let (alg, bit_len, bcrypt_key, bcrypt_already_finalized, existing_secret, curve_prop, chain_mode_prop) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if k.finalized {
            return NTE_INVALID_HANDLE;
        }
        (
            k.alg,
            k.bit_len,
            k.bcrypt_key,
            k.bcrypt_finalized,
            k.raw_secret.clone(),
            k.props.get("ECCCurveName").cloned(),
            k.props.get("ChainingMode").cloned(),
        )
    };

    let mut new_bcrypt_key = bcrypt_key;
    let mut new_raw_secret = existing_secret;
    let mut final_bit_len = bit_len;

    if bcrypt_already_finalized {
        // Key was imported via NCryptImportKey with NCRYPT_DO_NOT_FINALIZE_FLAG and already holds
        // a finalized BCrypt handle. Apply any deferred chaining mode without regenerating or
        // leaking the existing handle.
        if alg.is_symmetric() && new_bcrypt_key != 0 {
            if let Some(ref cm) = chain_mode_prop {
                let cm_w = crate::strings::to_wide_z("ChainingMode");
                let _ = bcrypt::BCryptSetProperty(
                    new_bcrypt_key as *mut c_void,
                    cm_w.as_ptr(),
                    cm.as_ptr(),
                    cm.len() as u32,
                    0,
                );
            }
        }
    } else if alg.is_asymmetric() {
        if new_bcrypt_key == 0 {
            return NTE_INVALID_HANDLE;
        }
        if let Some(ref cbytes) = curve_prop {
            let prop_w = crate::strings::to_wide_z("ECCCurveName");
            let st_p = bcrypt::BCryptSetProperty(
                new_bcrypt_key as *mut c_void,
                prop_w.as_ptr(),
                cbytes.as_ptr(),
                cbytes.len() as u32,
                0,
            );
            if st_p != STATUS_SUCCESS {
                return map_ntstatus(st_p);
            }
            if let Some(cbits) = curve_name_to_bit_len(&decode_utf16_le_bytes(cbytes)) {
                final_bit_len = cbits;
            }
        } else {
            let prop_w = crate::strings::to_wide_z("KeyLength");
            let len_bytes = bit_len.to_le_bytes();
            let st_len = bcrypt::BCryptSetProperty(
                new_bcrypt_key as *mut c_void,
                prop_w.as_ptr(),
                len_bytes.as_ptr(),
                4,
                0,
            );
            if st_len != STATUS_SUCCESS
                && !matches!(
                    alg,
                    KeyAlg::EcdsaP256
                        | KeyAlg::EcdsaP384
                        | KeyAlg::EcdsaP521
                        | KeyAlg::EcdhP256
                        | KeyAlg::EcdhP384
                        | KeyAlg::EcdhP521
                )
            {
                return map_ntstatus(st_len);
            }
        }
        let st_fin = bcrypt::BCryptFinalizeKeyPair(new_bcrypt_key as *mut c_void, 0);
        if st_fin != STATUS_SUCCESS {
            return map_ntstatus(st_fin);
        }
    } else if alg.is_symmetric() {
        let Some(key_bytes_len) = alg.key_byte_len(bit_len) else {
            return NTE_INVALID_PARAMETER;
        };
        let secret = match new_raw_secret {
            Some(ref s) if s.len() == key_bytes_len => s.clone(),
            _ => {
                let mut buf = vec![0u8; key_bytes_len];
                let st_rng = bcrypt::BCryptGenRandom(
                    std::ptr::null_mut(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    2, // BCRYPT_USE_SYSTEM_PREFERRED_RNG
                );
                if st_rng != STATUS_SUCCESS {
                    return map_ntstatus(st_rng);
                }
                buf
            }
        };
        let alg_h = match open_bcrypt_alg(alg.alg_name()) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let mut kh: *mut c_void = std::ptr::null_mut();
        let st_gen = bcrypt::BCryptGenerateSymmetricKey(
            alg_h,
            &mut kh,
            std::ptr::null_mut(),
            0,
            secret.as_ptr(),
            secret.len() as u32,
            0,
        );
        let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
        if st_gen != STATUS_SUCCESS {
            return map_ntstatus(st_gen);
        }
        if let Some(ref cm) = chain_mode_prop {
            let cm_w = crate::strings::to_wide_z("ChainingMode");
            let _ = bcrypt::BCryptSetProperty(kh, cm_w.as_ptr(), cm.as_ptr(), cm.len() as u32, 0);
        }
        new_bcrypt_key = kh as usize;
        new_raw_secret = Some(secret);
    } else if alg.is_kdf() {
        let secret_len = (bit_len as usize).div_ceil(8).max(16);
        if new_raw_secret.is_none() {
            let mut buf = vec![0u8; secret_len];
            let st_rng = bcrypt::BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                2,
            );
            if st_rng != STATUS_SUCCESS {
                return map_ntstatus(st_rng);
            }
            new_raw_secret = Some(buf);
        }
    }

    let mut st = STATE.lock().unwrap();
    let persist_key = {
        let Some(NcryptObject::Key(k)) = st.objects.get_mut(&h_key) else {
            if new_bcrypt_key != 0 && new_bcrypt_key != bcrypt_key {
                drop(st);
                let _ = bcrypt::BCryptDestroyKey(new_bcrypt_key as *mut c_void);
            }
            return NTE_INVALID_HANDLE;
        };
        k.bcrypt_key = new_bcrypt_key;
        k.raw_secret = new_raw_secret;
        k.bit_len = final_bit_len;
        k.finalized = true;
        k.bcrypt_finalized = true;
        update_length_dependent_props(&mut k.props, k.alg, k.bit_len);
        k.key_name.is_some()
    };

    if persist_key {
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        let key_copy = KeyObject {
            refs: 1,
            provider_handle: k.provider_handle,
            alg: k.alg,
            key_name: k.key_name.clone(),
            machine_key: k.machine_key,
            legacy_key_spec: k.legacy_key_spec,
            bit_len: k.bit_len,
            finalized: k.finalized,
            bcrypt_finalized: k.bcrypt_finalized,
            bcrypt_key: k.bcrypt_key,
            raw_secret: k.raw_secret.clone(),
            props: k.props.clone(),
        };
        if let Err(e) = persist_key_record(&mut st, &key_copy) {
            return e;
        }
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptOpenKey(
    h_provider: usize,
    ph_key: *mut usize,
    psz_key_name: *const u16,
    dw_legacy_key_spec: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if !ph_key.is_null() {
        std::ptr::write_unaligned(ph_key, 0);
    }
    {
        let st = STATE.lock().unwrap();
        if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
            return NTE_INVALID_HANDLE;
        }
    }
    if ph_key.is_null() || psz_key_name.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let allowed = NCRYPT_MACHINE_KEY_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }

    let name = crate::strings::from_wide(psz_key_name);
    let machine_key = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;

    let rec = {
        let st = STATE.lock().unwrap();
        match st.persisted.get(&(machine_key, name.to_ascii_lowercase())) {
            Some(r) => r.clone(),
            None => return NTE_BAD_KEYSET,
        }
    };

    let bcrypt_key = if rec.alg.is_asymmetric() {
        let alg_h = match open_bcrypt_alg(rec.alg.alg_name()) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let bt_w = crate::strings::to_wide_z(&rec.blob_type);
        let mut kh: *mut c_void = std::ptr::null_mut();
        let mut blob_mut = rec.blob.clone();
        let st_imp = bcrypt::BCryptImportKeyPair(
            alg_h,
            std::ptr::null_mut(),
            bt_w.as_ptr(),
            &mut kh,
            blob_mut.as_mut_ptr(),
            blob_mut.len() as u32,
            0,
        );
        let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
        if st_imp != STATUS_SUCCESS {
            return map_ntstatus(st_imp);
        }
        kh as usize
    } else if rec.alg.is_symmetric() {
        let alg_h = match open_bcrypt_alg(rec.alg.alg_name()) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let bt_w = crate::strings::to_wide_z(&rec.blob_type);
        let mut kh: *mut c_void = std::ptr::null_mut();
        let st_imp = bcrypt::BCryptImportKey(
            alg_h,
            std::ptr::null_mut(),
            bt_w.as_ptr(),
            &mut kh,
            std::ptr::null_mut(),
            0,
            rec.blob.as_ptr(),
            rec.blob.len() as u32,
            0,
        );
        let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
        if st_imp != STATUS_SUCCESS {
            return map_ntstatus(st_imp);
        }
        kh as usize
    } else {
        0usize
    };

    let mut props = rec.props;
    props.insert("Provider Handle".to_string(), (h_provider as u64).to_le_bytes().to_vec());

    let mut st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
        drop(st);
        if bcrypt_key != 0 {
            let _ = bcrypt::BCryptDestroyKey(bcrypt_key as *mut c_void);
        }
        return NTE_INVALID_HANDLE;
    }
    st.provider_addref(h_provider);
    let h = st.alloc_handle();
    st.objects.insert(
        h,
        NcryptObject::Key(KeyObject {
            refs: 1,
            provider_handle: h_provider,
            alg: rec.alg,
            key_name: Some(rec.name),
            machine_key: rec.machine_key,
            legacy_key_spec: if dw_legacy_key_spec != 0 {
                dw_legacy_key_spec
            } else {
                rec.legacy_key_spec
            },
            bit_len: rec.bit_len,
            finalized: true,
            bcrypt_finalized: true,
            bcrypt_key,
            raw_secret: rec.raw_secret,
            props,
        }),
    );
    std::ptr::write_unaligned(ph_key, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptDeleteKey(h_key: usize, dw_flags: u32) -> SECURITY_STATUS {
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    if h_key == 0 {
        return NTE_INVALID_HANDLE;
    }
    let mut st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_key), Some(NcryptObject::Key(_))) {
        return NTE_INVALID_HANDLE;
    }
    let Some(NcryptObject::Key(k)) = st.objects.remove(&h_key) else {
        return NTE_INVALID_HANDLE;
    };
    if let Some(ref name) = k.key_name {
        if st.persisted.remove(&(k.machine_key, name.to_ascii_lowercase())).is_some() {
            retail50::notify_key_change(k.machine_key);
        }
    }
    st.provider_release(k.provider_handle);
    drop(st);
    if k.bcrypt_key != 0 {
        let _ = bcrypt::BCryptDestroyKey(k.bcrypt_key as *mut c_void);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptImportKey(
    h_provider: usize,
    h_import_key: usize,
    psz_blob_type: *const u16,
    p_parameter_list: *const NCryptBufferDesc,
    ph_key: *mut usize,
    pb_data: *const u8,
    cb_data: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if !ph_key.is_null() {
        std::ptr::write_unaligned(ph_key, 0);
    }
    {
        let st = STATE.lock().unwrap();
        if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
            return NTE_INVALID_HANDLE;
        }
    }
    let allowed = NCRYPT_SILENT_FLAG
        | NCRYPT_MACHINE_KEY_FLAG
        | NCRYPT_OVERWRITE_KEY_FLAG
        | NCRYPT_DO_NOT_FINALIZE_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    if ph_key.is_null() || psz_blob_type.is_null() || pb_data.is_null() || cb_data < 4 {
        return NTE_INVALID_PARAMETER;
    }

    let blob_type = crate::strings::from_wide(psz_blob_type);
    let data = std::slice::from_raw_parts(pb_data, cb_data as usize);
    let key_name = extract_key_name_from_params(p_parameter_list);
    let machine_key = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;
    let overwrite = (dw_flags & NCRYPT_OVERWRITE_KEY_FLAG) != 0;
    let do_not_finalize = (dw_flags & NCRYPT_DO_NOT_FINALIZE_FLAG) != 0;

    if let Some(ref name) = key_name {
        let st = STATE.lock().unwrap();
        if !overwrite && st.persisted.contains_key(&(machine_key, name.to_ascii_lowercase())) {
            return NTE_EXISTS;
        }
    }

    // Handle wrapped symmetric keys (Rfc3565KeyWrapBlob) when h_import_key != 0
    if h_import_key != 0 {
        if blob_type != "Rfc3565KeyWrapBlob" {
            return NTE_NOT_SUPPORTED;
        }
        let wrap_bcrypt = {
            let st = STATE.lock().unwrap();
            match st.objects.get(&h_import_key) {
                Some(NcryptObject::Key(k)) if k.finalized && k.bcrypt_key != 0 => k.bcrypt_key,
                Some(NcryptObject::Key(_)) => return NTE_BAD_KEY_STATE,
                _ => return NTE_INVALID_HANDLE,
            }
        };
        let alg_h = match open_bcrypt_alg("AES") {
            Ok(h) => h,
            Err(e) => return e,
        };
        let mut kh: *mut c_void = std::ptr::null_mut();
        let st_imp = bcrypt::BCryptImportKey(
            alg_h,
            wrap_bcrypt as *mut c_void,
            psz_blob_type,
            &mut kh,
            std::ptr::null_mut(),
            0,
            pb_data,
            cb_data,
            0,
        );
        let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
        if st_imp != STATUS_SUCCESS {
            return map_ntstatus(st_imp);
        }
        let mut bit_len = 256u32;
        let mut res_len = 0u32;
        let kl_w = crate::strings::to_wide_z("KeyLength");
        let _ = bcrypt::BCryptGetProperty(
            kh,
            kl_w.as_ptr(),
            &mut bit_len as *mut u32 as *mut u8,
            4,
            &mut res_len,
            0,
        );
        let raw_secret = export_bcrypt_key_bytes(kh, "KeyDataBlob")
            .ok()
            .and_then(|b| (b.len() >= 12).then(|| b[12..].to_vec()));
        let props = init_key_properties(KeyAlg::Aes, h_provider, key_name.as_deref(), machine_key, bit_len);
        let mut st = STATE.lock().unwrap();
        st.provider_addref(h_provider);
        let h = st.alloc_handle();
        let key_obj = KeyObject {
            refs: 1,
            provider_handle: h_provider,
            alg: KeyAlg::Aes,
            key_name,
            machine_key,
            legacy_key_spec: 0,
            bit_len,
            finalized: !do_not_finalize,
            bcrypt_finalized: true,
            bcrypt_key: kh as usize,
            raw_secret,
            props,
        };
        if key_obj.finalized && key_obj.key_name.is_some() {
            let _ = persist_key_record(&mut st, &key_obj);
        }
        st.objects.insert(h, NcryptObject::Key(key_obj));
        std::ptr::write_unaligned(ph_key, h);
        return ERROR_SUCCESS;
    }

    let Some(magic) = read_u32_le(data, 0) else {
        return NTE_INVALID_PARAMETER;
    };

    // Determine algorithm and validate blob header.
    let (alg, bit_len, is_symmetric, raw_secret_opt) = match magic {
        BCRYPT_RSAPUBLIC_MAGIC | BCRYPT_RSAPRIVATE_MAGIC | BCRYPT_RSAFULLPRIVATE_MAGIC => {
            let bits = match validate_rsa_blob_layout(data) {
                Ok(b) => b,
                Err(e) => return e,
            };
            (KeyAlg::Rsa, bits, false, None)
        }
        BCRYPT_ECDSA_PUBLIC_P256_MAGIC | BCRYPT_ECDSA_PRIVATE_P256_MAGIC => {
            (KeyAlg::EcdsaP256, 256, false, None)
        }
        BCRYPT_ECDSA_PUBLIC_P384_MAGIC | BCRYPT_ECDSA_PRIVATE_P384_MAGIC => {
            (KeyAlg::EcdsaP384, 384, false, None)
        }
        BCRYPT_ECDSA_PUBLIC_P521_MAGIC | BCRYPT_ECDSA_PRIVATE_P521_MAGIC => {
            (KeyAlg::EcdsaP521, 521, false, None)
        }
        BCRYPT_ECDSA_PUBLIC_GENERIC_MAGIC | BCRYPT_ECDSA_PRIVATE_GENERIC_MAGIC => {
            let cb_key = read_u32_le(data, 4).unwrap_or(32);
            let bits = match cb_key {
                32 => 256,
                48 => 384,
                66 => 521,
                _ => return NTE_BAD_DATA,
            };
            (KeyAlg::EcdsaGeneric, bits, false, None)
        }
        BCRYPT_ECDH_PUBLIC_P256_MAGIC | BCRYPT_ECDH_PRIVATE_P256_MAGIC => {
            (KeyAlg::EcdhP256, 256, false, None)
        }
        BCRYPT_ECDH_PUBLIC_P384_MAGIC | BCRYPT_ECDH_PRIVATE_P384_MAGIC => {
            (KeyAlg::EcdhP384, 384, false, None)
        }
        BCRYPT_ECDH_PUBLIC_P521_MAGIC | BCRYPT_ECDH_PRIVATE_P521_MAGIC => {
            (KeyAlg::EcdhP521, 521, false, None)
        }
        BCRYPT_ECDH_PUBLIC_GENERIC_MAGIC | BCRYPT_ECDH_PRIVATE_GENERIC_MAGIC => {
            let cb_key = read_u32_le(data, 4).unwrap_or(32);
            let bits = match cb_key {
                32 => 256,
                48 => 384,
                66 => 521,
                _ => return NTE_BAD_DATA,
            };
            (KeyAlg::EcdhGeneric, bits, false, None)
        }
        BCRYPT_KEY_DATA_BLOB_MAGIC => {
            if data.len() < 12 {
                return NTE_BAD_DATA;
            }
            let cb_key = read_u32_le(data, 8).unwrap_or(0) as usize;
            if data.len() < 12 + cb_key {
                return NTE_BAD_DATA;
            }
            let raw = data[12..12 + cb_key].to_vec();
            (KeyAlg::Aes, (cb_key * 8) as u32, true, Some(raw))
        }
        BCRYPT_OPAQUE_KEY_MAGIC => (KeyAlg::Aes, 256, true, None),
        _ if blob_type == "CAPIPUBLICBLOB" || blob_type == "CAPIPRIVATEBLOB" => {
            if data.len() < 20 {
                return NTE_BAD_DATA;
            }
            let bits = read_u32_le(data, 12).unwrap_or(1024);
            (KeyAlg::Rsa, bits, false, None)
        }
        _ => return NTE_INVALID_PARAMETER,
    };

    let alg_h = match open_bcrypt_alg(alg.alg_name()) {
        Ok(h) => h,
        Err(e) => return e,
    };

    let mut kh: *mut c_void = std::ptr::null_mut();
    let st_imp = if is_symmetric {
        bcrypt::BCryptImportKey(
            alg_h,
            std::ptr::null_mut(),
            psz_blob_type,
            &mut kh,
            std::ptr::null_mut(),
            0,
            pb_data,
            cb_data,
            0,
        )
    } else {
        // Normalize RSA header bit_len if caller supplied a valid modulus with mismatched BitLength field
        // (Windows accepts rsa_key_blob_with_invalid_bit_length where BitLength=768 but cbModulus=128).
        let mut import_buf = data.to_vec();
        if matches!(
            magic,
            BCRYPT_RSAPUBLIC_MAGIC | BCRYPT_RSAPRIVATE_MAGIC | BCRYPT_RSAFULLPRIVATE_MAGIC
        ) {
            import_buf[4..8].copy_from_slice(&bit_len.to_le_bytes());
        }
        bcrypt::BCryptImportKeyPair(
            alg_h,
            std::ptr::null_mut(),
            psz_blob_type,
            &mut kh,
            import_buf.as_mut_ptr(),
            import_buf.len() as u32,
            0,
        )
    };
    let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
    if st_imp != STATUS_SUCCESS {
        return map_ntstatus(st_imp);
    }

    let props = init_key_properties(alg, h_provider, key_name.as_deref(), machine_key, bit_len);

    let mut st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
        drop(st);
        let _ = bcrypt::BCryptDestroyKey(kh);
        return NTE_INVALID_HANDLE;
    }
    st.provider_addref(h_provider);
    let h = st.alloc_handle();
    let key_obj = KeyObject {
        refs: 1,
        provider_handle: h_provider,
        alg,
        key_name,
        machine_key,
        legacy_key_spec: 0,
        bit_len,
        finalized: !do_not_finalize,
        bcrypt_finalized: true,
        bcrypt_key: kh as usize,
        raw_secret: raw_secret_opt,
        props,
    };
    if key_obj.finalized && key_obj.key_name.is_some() {
        let _ = persist_key_record(&mut st, &key_obj);
    }
    st.objects.insert(h, NcryptObject::Key(key_obj));
    std::ptr::write_unaligned(ph_key, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptExportKey(
    h_key: usize,
    h_export_key: usize,
    psz_blob_type: *const u16,
    p_parameter_list: *const NCryptBufferDesc,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pcb_result.is_null() || psz_blob_type.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    if !p_parameter_list.is_null() {
        let desc = std::ptr::read_unaligned(p_parameter_list);
        if desc.c_buffers > 0 && desc.p_buffers.is_null() {
            return NTE_INVALID_PARAMETER;
        }
    }

    let blob_type = crate::strings::from_wide(psz_blob_type);
    let is_public = matches!(
        blob_type.as_str(),
        "RSAPUBLICBLOB" | "ECCPUBLICBLOB" | "PUBLICBLOB" | "CAPIPUBLICBLOB"
    );

    let (bcrypt_key, export_bcrypt_key) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !k.finalized {
            return NTE_BAD_KEY_STATE;
        }
        if !is_public {
            let policy = k
                .props
                .get("Export Policy")
                .and_then(|v| (v.len() >= 4).then(|| u32::from_le_bytes(v[0..4].try_into().unwrap())))
                .unwrap_or(0);
            if h_export_key == 0 {
                if (policy & NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG) == 0 {
                    return NTE_PERM;
                }
            } else if (policy & (NCRYPT_ALLOW_EXPORT_FLAG | NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG)) == 0 {
                return NTE_PERM;
            }
        }
        if k.bcrypt_key == 0 {
            return NTE_NOT_SUPPORTED;
        }
        let exp_k = if h_export_key != 0 {
            match st.objects.get(&h_export_key) {
                Some(NcryptObject::Key(ek)) if ek.finalized && ek.bcrypt_key != 0 => ek.bcrypt_key,
                Some(NcryptObject::Key(_)) => return NTE_BAD_KEY_STATE,
                _ => return NTE_INVALID_HANDLE,
            }
        } else {
            0usize
        };
        (k.bcrypt_key, exp_k)
    };

    let st = bcrypt::BCryptExportKey(
        bcrypt_key as *mut c_void,
        export_bcrypt_key as *mut c_void,
        psz_blob_type,
        pb_output,
        cb_output,
        pcb_result,
        0,
    );
    map_ntstatus(st)
}

pub unsafe extern "win64" fn NCryptGetProperty(
    h_object: usize,
    psz_property: *const u16,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if h_object == 0 {
        return NTE_INVALID_HANDLE;
    }
    if psz_property.is_null() || pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let allowed = NCRYPT_SILENT_FLAG | NCRYPT_PERSIST_ONLY_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }

    let prop_name = crate::strings::from_wide(psz_property);
    let mut st = STATE.lock().unwrap();
    let (val, prov_to_addref) = match st.objects.get(&h_object) {
        None => return NTE_INVALID_HANDLE,
        Some(NcryptObject::Provider(p)) => match p.props.get(&prop_name) {
            Some(v) => (v.clone(), None),
            None => return NTE_NOT_SUPPORTED,
        },
        Some(NcryptObject::Key(k)) => {
            if let Some(v) = k.props.get(&prop_name) {
                let addref = if prop_name == "Provider Handle" && !pb_output.is_null() {
                    Some(k.provider_handle)
                } else {
                    None
                };
                (v.clone(), addref)
            } else {
                // Distinguish optional unset properties (NTE_NOT_FOUND) from unsupported properties (NTE_NOT_SUPPORTED).
                return match prop_name.as_str() {
                    "UI Policy" | "HWND Handle" | "Use Context" | "Modified"
                    | "SmartCardKeyCertificate" => NTE_NOT_FOUND,
                    "Security Descr" => NTE_BAD_FLAGS,
                    _ => NTE_NOT_SUPPORTED,
                };
            }
        }
        Some(NcryptObject::Secret(_)) => return NTE_NOT_SUPPORTED,
    };

    std::ptr::write_unaligned(pcb_result, val.len() as u32);
    if pb_output.is_null() {
        return ERROR_SUCCESS;
    }
    if (cb_output as usize) < val.len() {
        return NTE_BUFFER_TOO_SMALL;
    }
    std::ptr::copy_nonoverlapping(val.as_ptr(), pb_output, val.len());
    if let Some(prov_h) = prov_to_addref {
        st.provider_addref(prov_h);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptSetProperty(
    h_object: usize,
    psz_property: *const u16,
    pb_input: *const u8,
    cb_input: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if h_object == 0 {
        return NTE_INVALID_HANDLE;
    }
    if psz_property.is_null() || (cb_input > 0 && pb_input.is_null()) {
        return NTE_INVALID_PARAMETER;
    }
    let allowed = NCRYPT_SILENT_FLAG | NCRYPT_PERSIST_FLAG | NCRYPT_PERSIST_ONLY_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }

    let prop_name = crate::strings::from_wide(psz_property);
    let input = if cb_input == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(pb_input, cb_input as usize)
    };

    // Read-only system properties
    if matches!(
        prop_name.as_str(),
        "Provider Handle"
            | "Algorithm Name"
            | "Algorithm Group"
            | "Lengths"
            | "Name"
            | "Unique Name"
            | "Version"
            | "Impl Type"
            | "Max Name Length"
    ) {
        return NTE_NOT_SUPPORTED;
    }

    let mut st = STATE.lock().unwrap();
    match st.objects.get_mut(&h_object) {
        None => NTE_INVALID_HANDLE,
        Some(NcryptObject::Provider(p)) => {
            p.props.insert(prop_name, input.to_vec());
            ERROR_SUCCESS
        }
        Some(NcryptObject::Key(k)) => {
            match prop_name.as_str() {
                "Length" => {
                    if input.len() < 4 {
                        return NTE_INVALID_PARAMETER;
                    }
                    let bits = u32::from_le_bytes(input[0..4].try_into().unwrap());
                    k.bit_len = bits;
                    update_length_dependent_props(&mut k.props, k.alg, bits);
                    ERROR_SUCCESS
                }
                "Export Policy" | "Key Usage" | "Key Type" => {
                    if input.len() < 4 {
                        return NTE_INVALID_PARAMETER;
                    }
                    k.props.insert(prop_name, input[0..4].to_vec());
                    ERROR_SUCCESS
                }
                "UI Policy" | "HWND Handle" | "Use Context" | "SmartCardKeyCertificate"
                | "ECCCurveName" | "ChainingMode" | "IV" | "EffectiveKeyLength"
                | "Block Length" => {
                    let bkey = k.bcrypt_key;
                    let is_forwarded = matches!(
                        prop_name.as_str(),
                        "ChainingMode" | "IV" | "EffectiveKeyLength" | "ECCCurveName"
                    );
                    if is_forwarded && bkey != 0 {
                        let st_set = bcrypt::BCryptSetProperty(
                            bkey as *mut c_void,
                            psz_property,
                            pb_input,
                            cb_input,
                            0,
                        );
                        if st_set != STATUS_SUCCESS {
                            return map_ntstatus(st_set);
                        }
                    }
                    if prop_name == "ECCCurveName" {
                        if let Some(cbits) = curve_name_to_bit_len(&decode_utf16_le_bytes(input)) {
                            k.bit_len = cbits;
                            update_length_dependent_props(&mut k.props, k.alg, cbits);
                        }
                    }
                    k.props.insert(prop_name, input.to_vec());
                    ERROR_SUCCESS
                }
                "KeyData" => {
                    // Allow supplying raw secret bytes for KDF / symmetric keys prior to finalize.
                    k.raw_secret = Some(input.to_vec());
                    k.bit_len = (input.len() * 8) as u32;
                    k.props.insert("Length".to_string(), k.bit_len.to_le_bytes().to_vec());
                    ERROR_SUCCESS
                }
                _ => {
                    if (dw_flags & NCRYPT_PERSIST_FLAG) != 0 {
                        k.props.insert(prop_name, input.to_vec());
                        ERROR_SUCCESS
                    } else {
                        NTE_NOT_SUPPORTED
                    }
                }
            }
        }
        Some(NcryptObject::Secret(_)) => NTE_NOT_SUPPORTED,
    }
}

unsafe fn ncrypt_cipher_op(
    encrypt: bool,
    h_key: usize,
    pb_input: *const u8,
    cb_input: u32,
    p_padding_info: *mut c_void,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    let allowed = NCRYPT_NO_PADDING_FLAG
        | NCRYPT_PAD_PKCS1_FLAG
        | NCRYPT_PAD_OAEP_FLAG
        | NCRYPT_PAD_CIPHER_FLAG
        | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    if pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let (alg, bcrypt_key, is_aead) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !k.finalized {
            return NTE_BAD_KEY_STATE;
        }
        if k.bcrypt_key == 0 {
            return NTE_NOT_SUPPORTED;
        }
        let aead = k.alg.is_symmetric() && key_is_aead_mode(k.bcrypt_key, &k.props);
        (k.alg, k.bcrypt_key, aead)
    };

    let flags = dw_flags & !NCRYPT_SILENT_FLAG;
    let (bcrypt_pad_info, iv_ptr, cb_iv, bcrypt_flags) = if alg.is_symmetric() {
        // Symmetric keys reject asymmetric padding flags and conflicting no-padding + cipher-padding flags.
        if (flags & (NCRYPT_PAD_PKCS1_FLAG | NCRYPT_PAD_OAEP_FLAG)) != 0 {
            return NTE_BAD_FLAGS;
        }
        if (flags & NCRYPT_NO_PADDING_FLAG) != 0 && (flags & NCRYPT_PAD_CIPHER_FLAG) != 0 {
            return NTE_BAD_FLAGS;
        }
        if is_aead {
            // In AEAD (GCM/CCM) mode, BCrypt expects an 88-byte BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO.
            // Never forward a 40-byte NCRYPT_CIPHER_PADDING_INFO (NCRYPT_PAD_CIPHER_FLAG) to BCrypt.
            if (flags & NCRYPT_PAD_CIPHER_FLAG) != 0 {
                return NTE_NOT_SUPPORTED;
            }
            if p_padding_info.is_null() {
                return NTE_INVALID_PARAMETER;
            }
            let cb_size = std::ptr::read_unaligned(p_padding_info as *const u32);
            if cb_size < BCRYPT_AUTH_CIPHER_MODE_INFO_SIZE {
                return NTE_INVALID_PARAMETER;
            }
            (p_padding_info, std::ptr::null_mut(), 0u32, 0u32)
        } else if (flags & NCRYPT_PAD_CIPHER_FLAG) != 0 {
            // Unpack 40-byte NCRYPT_CIPHER_PADDING_INFO safely (validating cbSize first).
            if p_padding_info.is_null() {
                return NTE_INVALID_PARAMETER;
            }
            let cb_size = std::ptr::read_unaligned(p_padding_info as *const u32);
            if cb_size < std::mem::size_of::<NCryptCipherPaddingInfo>() as u32 {
                return NTE_INVALID_PARAMETER;
            }
            let info = std::ptr::read_unaligned(p_padding_info as *const NCryptCipherPaddingInfo);
            if info.cb_iv > 0 && info.pb_iv.is_null() {
                return NTE_INVALID_PARAMETER;
            }
            let bf = match info.dw_flags {
                NCRYPT_CIPHER_NO_PADDING_FLAG => 0u32,
                NCRYPT_CIPHER_BLOCK_PADDING_FLAG => BCRYPT_BLOCK_PADDING,
                _ => return NTE_BAD_FLAGS,
            };
            (std::ptr::null_mut(), info.pb_iv, info.cb_iv, bf)
        } else {
            // Symmetric NCrypt with 0 or NCRYPT_NO_PADDING_FLAG: explicitly pass 0 (NOT BCRYPT_BLOCK_PADDING!).
            (std::ptr::null_mut(), std::ptr::null_mut(), 0u32, 0u32)
        }
    } else {
        // Asymmetric keys (RSA): NCRYPT_PAD_CIPHER_FLAG is invalid; NCRYPT_NO_PADDING_FLAG / PKCS1 / OAEP match BCrypt.
        if (flags & NCRYPT_PAD_CIPHER_FLAG) != 0 {
            return NTE_BAD_FLAGS;
        }
        (p_padding_info, std::ptr::null_mut(), 0u32, flags)
    };

    let st = if encrypt {
        bcrypt::BCryptEncrypt(
            bcrypt_key as *mut c_void,
            pb_input,
            cb_input,
            bcrypt_pad_info,
            iv_ptr,
            cb_iv,
            pb_output,
            cb_output,
            pcb_result,
            bcrypt_flags,
        )
    } else {
        bcrypt::BCryptDecrypt(
            bcrypt_key as *mut c_void,
            pb_input,
            cb_input,
            bcrypt_pad_info,
            iv_ptr,
            cb_iv,
            pb_output,
            cb_output,
            pcb_result,
            bcrypt_flags,
        )
    };
    map_ntstatus(st)
}

pub unsafe extern "win64" fn NCryptEncrypt(
    h_key: usize,
    pb_input: *const u8,
    cb_input: u32,
    p_padding_info: *mut c_void,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    ncrypt_cipher_op(
        true,
        h_key,
        pb_input,
        cb_input,
        p_padding_info,
        pb_output,
        cb_output,
        pcb_result,
        dw_flags,
    )
}

pub unsafe extern "win64" fn NCryptDecrypt(
    h_key: usize,
    pb_input: *const u8,
    cb_input: u32,
    p_padding_info: *mut c_void,
    pb_output: *mut u8,
    cb_output: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    ncrypt_cipher_op(
        false,
        h_key,
        pb_input,
        cb_input,
        p_padding_info,
        pb_output,
        cb_output,
        pcb_result,
        dw_flags,
    )
}

pub unsafe extern "win64" fn NCryptSignHash(
    h_key: usize,
    p_padding_info: *mut c_void,
    pb_hash_value: *const u8,
    cb_hash_value: u32,
    pb_signature: *mut u8,
    cb_signature: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    let allowed = NCRYPT_PAD_PKCS1_FLAG | NCRYPT_PAD_PSS_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    if pb_hash_value.is_null() {
        return HRESULT_RPC_X_NULL_REF_POINTER;
    }
    if cb_hash_value == 0 || pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let bcrypt_key = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !k.finalized {
            return NTE_BAD_KEY_STATE;
        }
        if !k.alg.is_asymmetric() || k.bcrypt_key == 0 {
            return NTE_NOT_SUPPORTED;
        }
        k.bcrypt_key
    };

    let st = bcrypt::BCryptSignHash(
        bcrypt_key as *mut c_void,
        p_padding_info,
        pb_hash_value,
        cb_hash_value,
        pb_signature,
        cb_signature,
        pcb_result,
        dw_flags & !NCRYPT_SILENT_FLAG,
    );
    map_ntstatus(st)
}

pub unsafe extern "win64" fn NCryptVerifySignature(
    h_key: usize,
    p_padding_info: *mut c_void,
    pb_hash_value: *const u8,
    cb_hash_value: u32,
    pb_signature: *const u8,
    cb_signature: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    let allowed = NCRYPT_PAD_PKCS1_FLAG | NCRYPT_PAD_PSS_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    if cb_hash_value == 0 || cb_signature == 0 {
        return NTE_INVALID_PARAMETER;
    }
    if pb_hash_value.is_null() || pb_signature.is_null() {
        return HRESULT_RPC_X_NULL_REF_POINTER;
    }
    let bcrypt_key = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !k.finalized {
            return NTE_BAD_KEY_STATE;
        }
        if !k.alg.is_asymmetric() || k.bcrypt_key == 0 {
            return NTE_NOT_SUPPORTED;
        }
        k.bcrypt_key
    };

    let st = bcrypt::BCryptVerifySignature(
        bcrypt_key as *mut c_void,
        p_padding_info,
        pb_hash_value as *mut u8,
        cb_hash_value,
        pb_signature as *mut u8,
        cb_signature,
        dw_flags & !NCRYPT_SILENT_FLAG,
    );
    map_ntstatus(st)
}

pub unsafe extern "win64" fn NCryptSecretAgreement(
    h_priv_key: usize,
    h_pub_key: usize,
    ph_agreed_secret: *mut usize,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if !ph_agreed_secret.is_null() {
        std::ptr::write_unaligned(ph_agreed_secret, 0);
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    if ph_agreed_secret.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let (priv_bk, pub_bk) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(kp)) = st.objects.get(&h_priv_key) else {
            return NTE_INVALID_HANDLE;
        };
        let Some(NcryptObject::Key(kq)) = st.objects.get(&h_pub_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !kp.finalized || !kq.finalized {
            return NTE_BAD_KEY_STATE;
        }
        if kp.bcrypt_key == 0 || kq.bcrypt_key == 0 {
            return NTE_NOT_SUPPORTED;
        }
        (kp.bcrypt_key, kq.bcrypt_key)
    };

    let mut bsec: *mut c_void = std::ptr::null_mut();
    let st_agree = bcrypt::BCryptSecretAgreement(
        priv_bk as *mut c_void,
        pub_bk as *mut c_void,
        &mut bsec,
        0,
    );
    if st_agree != STATUS_SUCCESS {
        return map_ntstatus(st_agree);
    }

    // Extract big-endian shared secret for HKDF support via BCRYPT_KDF_RAW_SECRET ("TRUNCATE"),
    // which returns the raw secret in little-endian byte order.
    let trunc_w = crate::strings::to_wide_z("TRUNCATE");
    let mut raw_len = 0u32;
    let mut raw_secret = Vec::new();
    if bcrypt::BCryptDeriveKey(
        bsec,
        trunc_w.as_ptr(),
        std::ptr::null(),
        std::ptr::null_mut(),
        0,
        &mut raw_len,
        0,
    ) == STATUS_SUCCESS
        && raw_len > 0
    {
        let mut le_buf = vec![0u8; raw_len as usize];
        if bcrypt::BCryptDeriveKey(
            bsec,
            trunc_w.as_ptr(),
            std::ptr::null(),
            le_buf.as_mut_ptr(),
            raw_len,
            &mut raw_len,
            0,
        ) == STATUS_SUCCESS
        {
            le_buf.truncate(raw_len as usize);
            le_buf.reverse();
            raw_secret = le_buf;
        }
    }

    let mut st = STATE.lock().unwrap();
    let h = st.alloc_handle();
    st.objects.insert(
        h,
        NcryptObject::Secret(SecretObject {
            bcrypt_secret: bsec as usize,
            raw_secret,
        }),
    );
    std::ptr::write_unaligned(ph_agreed_secret, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptDeriveKey(
    h_shared_secret: usize,
    pwsz_kdf: *const u16,
    p_parameter_list: *const NCryptBufferDesc,
    pb_derived_key: *mut u8,
    cb_derived_key: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pwsz_kdf.is_null() || pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    let (bsec, raw_secret) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Secret(s)) = st.objects.get(&h_shared_secret) else {
            return NTE_INVALID_HANDLE;
        };
        (s.bcrypt_secret, s.raw_secret.clone())
    };

    let kdf = crate::strings::from_wide(pwsz_kdf);
    if kdf.eq_ignore_ascii_case("HKDF") {
        let mut digest = Digest::Sha256;
        let mut salt: Vec<u8> = Vec::new();
        let mut info: Vec<u8> = Vec::new();
        if !p_parameter_list.is_null() {
            let desc = std::ptr::read_unaligned(p_parameter_list);
            if desc.c_buffers > 0 && desc.p_buffers.is_null() {
                return NTE_INVALID_PARAMETER;
            }
            for i in 0..desc.c_buffers as usize {
                let b = std::ptr::read_unaligned(desc.p_buffers.add(i));
                let slice = if b.pv_buffer.is_null() || b.cb_buffer == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize)
                };
                match b.buffer_type {
                    KDF_HASH_ALGORITHM => {
                        if slice.len() >= 2 && slice.len() % 2 == 0 {
                            let units: Vec<u16> = slice
                                .chunks_exact(2)
                                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                                .collect();
                            let name = String::from_utf16_lossy(&units);
                            let clean = name.trim_end_matches('\0');
                            let Some(d) = Digest::from_name(clean) else {
                                return NTE_NOT_SUPPORTED;
                            };
                            digest = d;
                        }
                    }
                    KDF_HKDF_SALT | KDF_SALT => salt = slice.to_vec(),
                    KDF_HKDF_INFO | KDF_GENERIC_PARAMETER => info = slice.to_vec(),
                    _ => {}
                }
            }
        }
        let want = if pb_derived_key.is_null() {
            digest.len()
        } else {
            cb_derived_key as usize
        };
        let derived = match hkdf_extract_expand(digest, &raw_secret, &salt, &info, want) {
            Ok(d) => d,
            Err(e) => return e,
        };
        std::ptr::write_unaligned(pcb_result, derived.len() as u32);
        if !pb_derived_key.is_null() && !derived.is_empty() {
            std::ptr::copy_nonoverlapping(derived.as_ptr(), pb_derived_key, derived.len());
        }
        return ERROR_SUCCESS;
    }

    let st = bcrypt::BCryptDeriveKey(
        bsec as *mut c_void,
        pwsz_kdf,
        p_parameter_list as *const c_void,
        pb_derived_key,
        cb_derived_key,
        pcb_result,
        dw_flags & !NCRYPT_SILENT_FLAG,
    );
    map_ntstatus(st)
}

pub unsafe extern "win64" fn NCryptKeyDerivation(
    h_key: usize,
    p_parameter_list: *const NCryptBufferDesc,
    pb_derived_key: *mut u8,
    cb_derived_key: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }

    let (alg, secret) = {
        let st = STATE.lock().unwrap();
        let Some(NcryptObject::Key(k)) = st.objects.get(&h_key) else {
            return NTE_INVALID_HANDLE;
        };
        if !k.finalized {
            return NTE_BAD_KEY_STATE;
        }
        let Some(ref sec) = k.raw_secret else {
            return NTE_NOT_SUPPORTED;
        };
        (k.alg, sec.clone())
    };

    let mut digest = Digest::Sha256;
    let mut label = Vec::new();
    let mut context = Vec::new();
    let mut salt = Vec::new();
    let mut info = Vec::new();
    let mut iters = 10_000u64;
    let mut prepend = Vec::new();
    let mut append = Vec::new();
    let mut alg_id = Vec::new();
    let mut party_u = Vec::new();
    let mut party_v = Vec::new();
    let mut supp_pub = Vec::new();
    let mut supp_priv = Vec::new();
    let mut tls_label = Vec::new();
    let mut tls_seed = Vec::new();
    let mut tls_proto: Option<u32> = None;

    if !p_parameter_list.is_null() {
        let desc = std::ptr::read_unaligned(p_parameter_list);
        if desc.c_buffers > 0 && desc.p_buffers.is_null() {
            return NTE_INVALID_PARAMETER;
        }
        for i in 0..desc.c_buffers as usize {
            let b = std::ptr::read_unaligned(desc.p_buffers.add(i));
            let slice = if b.pv_buffer.is_null() || b.cb_buffer == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize)
            };
            match b.buffer_type {
                KDF_HASH_ALGORITHM => {
                    if slice.len() >= 2 && slice.len() % 2 == 0 {
                        let units: Vec<u16> = slice
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        let name = String::from_utf16_lossy(&units);
                        let clean = name.trim_end_matches('\0');
                        let Some(d) = Digest::from_name(clean) else {
                            return NTE_NOT_SUPPORTED;
                        };
                        digest = d;
                    }
                }
                KDF_LABEL => label = slice.to_vec(),
                KDF_CONTEXT => context = slice.to_vec(),
                KDF_SALT | KDF_HKDF_SALT => salt = slice.to_vec(),
                KDF_HKDF_INFO | KDF_GENERIC_PARAMETER => info = slice.to_vec(),
                KDF_ITERATION_COUNT => {
                    if slice.len() >= 8 {
                        iters = u64::from_le_bytes(slice[0..8].try_into().unwrap());
                    } else if slice.len() >= 4 {
                        iters = u32::from_le_bytes(slice[0..4].try_into().unwrap()) as u64;
                    }
                }
                KDF_SECRET_PREPEND => prepend.extend_from_slice(slice),
                KDF_SECRET_APPEND => append.extend_from_slice(slice),
                KDF_ALGORITHMID => alg_id = slice.to_vec(),
                KDF_PARTYUINFO => party_u = slice.to_vec(),
                KDF_PARTYVINFO => party_v = slice.to_vec(),
                KDF_SUPPPUBINFO => supp_pub = slice.to_vec(),
                KDF_SUPPPRIVINFO => supp_priv = slice.to_vec(),
                KDF_TLS_PRF_LABEL => tls_label = slice.to_vec(),
                KDF_TLS_PRF_SEED => tls_seed = slice.to_vec(),
                KDF_TLS_PRF_PROTOCOL => {
                    if slice.len() >= 4 {
                        tls_proto = Some(u32::from_le_bytes(slice[0..4].try_into().unwrap()));
                    }
                }
                _ => {}
            }
        }
    }

    let want = if pb_derived_key.is_null() {
        digest.len()
    } else {
        if cb_derived_key == 0 {
            return NTE_INVALID_PARAMETER;
        }
        cb_derived_key as usize
    };

    let derived = match alg {
        KeyAlg::KdfSp800108 | KeyAlg::Aes | KeyAlg::GenericPrivateKey => {
            // NIST SP 800-108 Counter Mode with HMAC PRF:
            // K(i) = HMAC(KI, [i]_32 || Label || 0x00 || Context || [L]_32)
            let l_bits = ((want * 8) as u32).to_be_bytes();
            let reps = want.div_ceil(digest.len());
            let mut out = Vec::with_capacity(reps * digest.len());
            for ctr in 1..=(reps as u32) {
                let mut msg = Vec::with_capacity(4 + label.len() + 1 + context.len() + 4);
                msg.extend_from_slice(&ctr.to_be_bytes());
                msg.extend_from_slice(&label);
                msg.push(0x00);
                msg.extend_from_slice(&context);
                msg.extend_from_slice(&l_bits);
                out.extend_from_slice(&digest.hmac(&secret, &msg));
            }
            out.truncate(want);
            out
        }
        KeyAlg::KdfSp80056A => {
            let reps = want.div_ceil(digest.len());
            let mut out = Vec::with_capacity(reps * digest.len());
            for ctr in 1..=(reps as u32) {
                let cbe = ctr.to_be_bytes();
                let blk = digest.hash_slices(&[
                    &cbe,
                    &secret,
                    &alg_id,
                    &party_u,
                    &party_v,
                    &supp_pub,
                    &supp_priv,
                ]);
                out.extend_from_slice(&blk);
            }
            out.truncate(want);
            out
        }
        KeyAlg::KdfPbkdf2 => {
            if iters == 0 {
                return NTE_INVALID_PARAMETER;
            }
            pbkdf2_hmac(digest, &secret, &salt, iters, want)
        }
        KeyAlg::KdfHkdf => match hkdf_extract_expand(digest, &secret, &salt, &info, want) {
            Ok(d) => d,
            Err(e) => return e,
        },
        KeyAlg::KdfCapi => {
            let mut h = digest.hash_slices(&[&prepend, &secret, &append]);
            while h.len() < want {
                let next = digest.hash(&h);
                h.extend_from_slice(&next);
            }
            h.truncate(want);
            h
        }
        KeyAlg::KdfTls11 | KeyAlg::KdfTls12 => {
            let mut seed = Vec::with_capacity(tls_label.len() + tls_seed.len());
            seed.extend_from_slice(&tls_label);
            seed.extend_from_slice(&tls_seed);
            if matches!(alg, KeyAlg::KdfTls11) && tls_proto != Some(0x0303) {
                let half = secret.len().div_ceil(2);
                let s1 = &secret[..half];
                let s2 = &secret[secret.len() - half..];
                let p1 = p_hash(Digest::Md5, s1, &seed, want);
                let p2 = p_hash(Digest::Sha1, s2, &seed, want);
                p1.iter().zip(&p2).map(|(a, b)| a ^ b).collect()
            } else {
                p_hash(digest, &secret, &seed, want)
            }
        }
        _ => return NTE_NOT_SUPPORTED,
    };

    std::ptr::write_unaligned(pcb_result, derived.len() as u32);
    if !pb_derived_key.is_null() && !derived.is_empty() {
        std::ptr::copy_nonoverlapping(derived.as_ptr(), pb_derived_key, derived.len());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptEnumAlgorithms(
    h_provider: usize,
    dw_alg_operations: u32,
    pdw_alg_count: *mut u32,
    pp_alg_list: *mut *mut NCryptAlgorithmName,
    dw_flags: u32,
) -> SECURITY_STATUS {
    {
        let st = STATE.lock().unwrap();
        if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
            return NTE_INVALID_HANDLE;
        }
    }
    if pdw_alg_count.is_null() || pp_alg_list.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }

    let matched: Vec<&AlgCatalogEntry> = SUPPORTED_ALGORITHMS
        .iter()
        .filter(|e| dw_alg_operations == 0 || (e.ops & dw_alg_operations) != 0)
        .collect();

    if matched.is_empty() {
        std::ptr::write_unaligned(pdw_alg_count, 0);
        std::ptr::write_unaligned(pp_alg_list, std::ptr::null_mut());
        return ERROR_SUCCESS;
    }

    let array_sz = matched.len() * std::mem::size_of::<NCryptAlgorithmName>();
    let names: Vec<Vec<u16>> = matched.iter().map(|e| crate::strings::to_wide_z(e.name)).collect();
    let str_sz: usize = names.iter().map(|n| n.len() * 2).sum();
    let total = array_sz + str_sz;

    let buf = crate::heap::alloc(total, true) as *mut u8;
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }

    let arr = buf as *mut NCryptAlgorithmName;
    let mut str_off = array_sz;
    for (i, (entry, wname)) in matched.iter().zip(names.iter()).enumerate() {
        let dst = buf.add(str_off) as *mut u16;
        for (j, &u) in wname.iter().enumerate() {
            std::ptr::write_unaligned(dst.add(j), u);
        }
        std::ptr::write_unaligned(
            arr.add(i),
            NCryptAlgorithmName {
                psz_name: dst,
                dw_class: entry.class,
                dw_alg_operations: entry.ops,
                dw_flags: 0,
            },
        );
        str_off += wname.len() * 2;
    }

    STATE.lock().unwrap().buffers.insert(buf as usize);
    std::ptr::write_unaligned(pdw_alg_count, matched.len() as u32);
    std::ptr::write_unaligned(pp_alg_list, arr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptEnumKeys(
    h_provider: usize,
    _psz_scope: *const u16,
    pp_key_name: *mut *mut NCryptKeyName,
    ppv_enum_state: *mut *mut c_void,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pp_key_name.is_null() || ppv_enum_state.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pp_key_name, std::ptr::null_mut());
    let allowed = NCRYPT_MACHINE_KEY_FLAG | NCRYPT_SILENT_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    let machine_key = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;

    let mut st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
        return NTE_INVALID_HANDLE;
    }

    let mut state_ptr = std::ptr::read_unaligned(ppv_enum_state) as usize;
    if state_ptr == 0 {
        let mut entries: Vec<(String, String, u32, u32)> = st
            .persisted
            .values()
            .filter(|r| r.machine_key == machine_key)
            .map(|r| {
                (
                    r.name.clone(),
                    r.alg.alg_name().to_string(),
                    r.legacy_key_spec,
                    if r.machine_key { NCRYPT_MACHINE_KEY_FLAG } else { 0 },
                )
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        state_ptr = st.alloc_handle();
        st.enums.insert(state_ptr, KeyEnumState { entries, index: 0 });
        std::ptr::write_unaligned(ppv_enum_state, state_ptr as *mut c_void);
    }

    let Some(en) = st.enums.get_mut(&state_ptr) else {
        return NTE_INVALID_PARAMETER;
    };
    if en.index >= en.entries.len() {
        return NTE_NO_MORE_ITEMS;
    }
    let (kname, kalg, legacy_spec, kflags) = en.entries[en.index].clone();
    en.index += 1;

    let w_name = crate::strings::to_wide_z(&kname);
    let w_alg = crate::strings::to_wide_z(&kalg);
    let hdr_sz = std::mem::size_of::<NCryptKeyName>();
    let total = hdr_sz + (w_name.len() + w_alg.len()) * 2;
    let buf = crate::heap::alloc(total, true) as *mut u8;
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }

    let name_dst = buf.add(hdr_sz) as *mut u16;
    for (i, &u) in w_name.iter().enumerate() {
        std::ptr::write_unaligned(name_dst.add(i), u);
    }
    let alg_dst = buf.add(hdr_sz + w_name.len() * 2) as *mut u16;
    for (i, &u) in w_alg.iter().enumerate() {
        std::ptr::write_unaligned(alg_dst.add(i), u);
    }
    std::ptr::write_unaligned(
        buf as *mut NCryptKeyName,
        NCryptKeyName {
            psz_name: name_dst,
            psz_algid: alg_dst,
            dw_legacy_key_spec: legacy_spec,
            dw_flags: kflags,
        },
    );

    st.buffers.insert(buf as usize);
    std::ptr::write_unaligned(pp_key_name, buf as *mut NCryptKeyName);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptEnumStorageProviders(
    pdw_provider_count: *mut u32,
    pp_provider_list: *mut *mut NCryptProviderName,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pdw_provider_count.is_null() || pp_provider_list.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }

    let w_name = crate::strings::to_wide_z(MS_KEY_STORAGE_PROVIDER);
    let w_comment = crate::strings::to_wide_z("Microsoft Software Key Storage Provider");
    let hdr_sz = std::mem::size_of::<NCryptProviderName>();
    let total = hdr_sz + (w_name.len() + w_comment.len()) * 2;
    let buf = crate::heap::alloc(total, true) as *mut u8;
    if buf.is_null() {
        return NTE_NO_MEMORY;
    }

    let name_dst = buf.add(hdr_sz) as *mut u16;
    for (i, &u) in w_name.iter().enumerate() {
        std::ptr::write_unaligned(name_dst.add(i), u);
    }
    let comment_dst = buf.add(hdr_sz + w_name.len() * 2) as *mut u16;
    for (i, &u) in w_comment.iter().enumerate() {
        std::ptr::write_unaligned(comment_dst.add(i), u);
    }
    std::ptr::write_unaligned(
        buf as *mut NCryptProviderName,
        NCryptProviderName {
            psz_name: name_dst,
            psz_comment: comment_dst,
        },
    );

    STATE.lock().unwrap().buffers.insert(buf as usize);
    std::ptr::write_unaligned(pdw_provider_count, 1);
    std::ptr::write_unaligned(pp_provider_list, buf as *mut NCryptProviderName);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NCryptCreateClaim(
    h_subject_key: usize,
    _h_authority_key: usize,
    _dw_claim_type: u32,
    _p_parameter_list: *const NCryptBufferDesc,
    _pb_claim_blob: *mut u8,
    _cb_claim_blob: u32,
    pcb_result: *mut u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if pcb_result.is_null() {
        return NTE_INVALID_PARAMETER;
    }
    if (dw_flags & !NCRYPT_SILENT_FLAG) != 0 {
        return NTE_BAD_FLAGS;
    }
    let st = STATE.lock().unwrap();
    if !matches!(st.objects.get(&h_subject_key), Some(NcryptObject::Key(_))) {
        return NTE_INVALID_HANDLE;
    }
    // Software Key Storage Providers do not support TPM/VBS hardware key attestation claims.
    NTE_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct BcryptPkcs1PaddingInfo {
        psz_alg_id: *const u16,
    }

    #[test]
    fn primitive_provider_forwards_are_registered() {
        for name in [
            "BCryptEnumAlgorithms",
            "BCryptEnumProviders",
            "BCryptEnumRegisteredProviders",
            "BCryptFreeBuffer",
            "BCryptGetFipsAlgorithmMode",
            "BCryptHash",
        ] {
            assert!(crate::lookup("ncrypt.dll", name).is_some(), "missing {name}");
            assert!(crate::lookup("bcrypt.dll", name).is_some(), "missing {name}");
        }
    }

    #[test]
    fn configuration_queries_share_typed_bcrypt_handlers() {
        type Name = *const u16;
        type Size = *mut u32;
        type Out = *mut *mut u8;
        macro_rules! shared {
            ($name:ident, $($arg:ty),+) => {{
                let handler: unsafe extern "win64" fn($($arg),+) -> i32 = bcrypt::$name;
                for dll in ["bcrypt.dll", "ncrypt.dll"] {
                    assert_eq!(crate::lookup(dll, stringify!($name)), Some(handler as *const ()));
                }
            }};
        }
        type Config = *const u8;
        shared!(BCryptRegisterConfigChangeNotify, *mut crate::types::HANDLE);
        shared!(BCryptUnregisterConfigChangeNotify, crate::types::HANDLE);
        shared!(BCryptCreateContext, u32, Name, Config);
        shared!(BCryptDeleteContext, u32, Name);
        shared!(BCryptConfigureContext, u32, Name, Config);
        shared!(BCryptAddContextFunction, u32, Name, u32, Name, u32);
        shared!(BCryptRemoveContextFunction, u32, Name, u32, Name);
        shared!(BCryptConfigureContextFunction, u32, Name, u32, Name, Config);
        shared!(BCryptAddContextFunctionProvider, u32, Name, u32, Name, Name, u32);
        shared!(BCryptRemoveContextFunctionProvider, u32, Name, u32, Name, Name);
        shared!(BCryptSetContextFunctionProperty, u32, Name, u32, Name, Name, u32, *const u8);
        shared!(BCryptQueryContextFunctionProperty, u32, Name, u32, Name, Name, Size, Out);
        shared!(BCryptEnumContexts, u32, Size, Out);
        shared!(BCryptEnumContextFunctions, u32, Name, u32, Size, Out);
        shared!(BCryptEnumContextFunctionProviders, u32, Name, u32, Name, Size, Out);
        shared!(BCryptQueryContextConfiguration, u32, Name, Size, Out);
        shared!(BCryptQueryContextFunctionConfiguration, u32, Name, u32, Name, Size, Out);
        shared!(BCryptQueryProviderRegistration, Name, u32, u32, Size, Out);
        shared!(BCryptResolveProviders, Name, u32, Name, Name, u32, u32, Size, Out);
    }

    #[test]
    fn provider_enum_and_is_alg_supported() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut prov, std::ptr::null(), 0), ERROR_SUCCESS);
            assert_ne!(prov, 0);
            assert_eq!(NCryptIsKeyHandle(prov), FALSE);
            assert_eq!(NCryptIsKeyHandle(0), FALSE);

            // Enum storage providers
            let mut pcount = 0u32;
            let mut plist: *mut NCryptProviderName = std::ptr::null_mut();
            assert_eq!(NCryptEnumStorageProviders(&mut pcount, &mut plist, 0), ERROR_SUCCESS);
            assert_eq!(pcount, 1);
            assert!(!plist.is_null());
            let first = std::ptr::read_unaligned(plist);
            assert_eq!(crate::strings::from_wide(first.psz_name), MS_KEY_STORAGE_PROVIDER);
            assert_eq!(NCryptFreeBuffer(plist as *mut c_void), ERROR_SUCCESS);

            // NCryptIsAlgSupported
            let w_rsa = crate::strings::to_wide_z("RSA");
            let w_ecdsa = crate::strings::to_wide_z("ECDSA_P256");
            let w_ecdh = crate::strings::to_wide_z("ECDH_P256");
            let w_sha256 = crate::strings::to_wide_z("SHA256");
            let w_rsasign = crate::strings::to_wide_z("RSA_SIGN");
            assert_eq!(NCryptIsAlgSupported(0, w_rsa.as_ptr(), 0), NTE_INVALID_HANDLE);
            assert_eq!(NCryptIsAlgSupported(prov, std::ptr::null(), 0), HRESULT_RPC_X_NULL_REF_POINTER);
            assert_eq!(NCryptIsAlgSupported(prov, w_rsa.as_ptr(), 0x20), NTE_BAD_FLAGS);
            assert_eq!(NCryptIsAlgSupported(prov, w_rsa.as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(NCryptIsAlgSupported(prov, w_ecdsa.as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(NCryptIsAlgSupported(prov, w_ecdh.as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(NCryptIsAlgSupported(prov, w_sha256.as_ptr(), 0), NTE_NOT_SUPPORTED);
            assert_eq!(NCryptIsAlgSupported(prov, w_rsasign.as_ptr(), 0), NTE_NOT_SUPPORTED);

            // Enum algorithms
            let mut acount = 0u32;
            let mut alist: *mut NCryptAlgorithmName = std::ptr::null_mut();
            assert_eq!(
                NCryptEnumAlgorithms(prov, BCRYPT_SIGNATURE_OPERATION, &mut acount, &mut alist, 0),
                ERROR_SUCCESS
            );
            assert!(acount >= 4);
            let mut found_ecdsa = false;
            for i in 0..acount as usize {
                let item = std::ptr::read_unaligned(alist.add(i));
                if crate::strings::from_wide(item.psz_name) == "ECDSA_P256" {
                    found_ecdsa = true;
                }
            }
            assert!(found_ecdsa);
            assert_eq!(NCryptFreeBuffer(alist as *mut c_void), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(prov), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(prov), NTE_INVALID_HANDLE);
        }
    }

    #[test]
    fn rsa_keygen_encrypt_decrypt_sign_verify_export_import_roundtrip() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut prov, std::ptr::null(), 0), ERROR_SUCCESS);

            let w_rsa = crate::strings::to_wide_z("RSA");
            let mut key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut key, w_rsa.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptIsKeyHandle(key), TRUE);

            // Non-finalized encrypt must return NTE_BAD_KEY_STATE
            let msg = b"Hello CNG RSA world!";
            let mut out_len = 0u32;
            assert_eq!(
                NCryptEncrypt(
                    key,
                    msg.as_ptr(),
                    msg.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    &mut out_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                NTE_BAD_KEY_STATE
            );

            // Allow plaintext export before finalize
            let w_exp_pol = crate::strings::to_wide_z("Export Policy");
            let policy = NCRYPT_ALLOW_EXPORT_FLAG | NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG;
            assert_eq!(
                NCryptSetProperty(key, w_exp_pol.as_ptr(), policy.to_le_bytes().as_ptr(), 4, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(key, 0), ERROR_SUCCESS);
            // Second finalize must fail with NTE_INVALID_HANDLE
            assert_eq!(NCryptFinalizeKey(key, 0), NTE_INVALID_HANDLE);

            // Encrypt & decrypt round-trip (PKCS#1 v1.5)
            assert_eq!(
                NCryptEncrypt(
                    key,
                    msg.as_ptr(),
                    msg.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    &mut out_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(out_len, 128);
            let mut ct = vec![0u8; out_len as usize];
            assert_eq!(
                NCryptEncrypt(
                    key,
                    msg.as_ptr(),
                    msg.len() as u32,
                    std::ptr::null_mut(),
                    ct.as_mut_ptr(),
                    ct.len() as u32,
                    &mut out_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            let mut pt = vec![0u8; 128];
            let mut pt_len = 0u32;
            assert_eq!(
                NCryptDecrypt(
                    key,
                    ct.as_ptr(),
                    out_len,
                    std::ptr::null_mut(),
                    pt.as_mut_ptr(),
                    pt.len() as u32,
                    &mut pt_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&pt[..pt_len as usize], msg);

            // Sign & verify round-trip (SHA-256 PKCS#1 v1.5)
            let hash = Digest::Sha256.hash(msg);
            let w_sha256 = crate::strings::to_wide_z("SHA256");
            let mut pad = BcryptPkcs1PaddingInfo { psz_alg_id: w_sha256.as_ptr() };
            let mut sig_len = 0u32;
            assert_eq!(
                NCryptSignHash(
                    key,
                    &mut pad as *mut _ as *mut c_void,
                    hash.as_ptr(),
                    hash.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    &mut sig_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            let mut sig = vec![0u8; sig_len as usize];
            assert_eq!(
                NCryptSignHash(
                    key,
                    &mut pad as *mut _ as *mut c_void,
                    hash.as_ptr(),
                    hash.len() as u32,
                    sig.as_mut_ptr(),
                    sig.len() as u32,
                    &mut sig_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );

            // Export public key, import into a new handle, and verify signature!
            let w_pub_blob = crate::strings::to_wide_z("RSAPUBLICBLOB");
            let mut pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(
                    key,
                    0,
                    w_pub_blob.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    &mut pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(
                NCryptExportKey(
                    key,
                    0,
                    w_pub_blob.as_ptr(),
                    std::ptr::null(),
                    pub_blob.as_mut_ptr(),
                    pub_blob.len() as u32,
                    &mut pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );

            let mut pub_key = 0usize;
            assert_eq!(
                NCryptImportKey(
                    prov,
                    0,
                    w_pub_blob.as_ptr(),
                    std::ptr::null(),
                    &mut pub_key,
                    pub_blob.as_ptr(),
                    pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptVerifySignature(
                    pub_key,
                    &mut pad as *mut _ as *mut c_void,
                    hash.as_ptr(),
                    hash.len() as u32,
                    sig.as_ptr(),
                    sig_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                ERROR_SUCCESS
            );
            sig[0] ^= 0xFF;
            assert_eq!(
                NCryptVerifySignature(
                    pub_key,
                    &mut pad as *mut _ as *mut c_void,
                    hash.as_ptr(),
                    hash.len() as u32,
                    sig.as_ptr(),
                    sig_len,
                    NCRYPT_PAD_PKCS1_FLAG,
                ),
                NTE_BAD_SIGNATURE
            );

            // Export private blob must succeed because Export Policy permitted it
            let w_priv_blob = crate::strings::to_wide_z("RSAPRIVATEBLOB");
            let mut priv_len = 0u32;
            assert_eq!(
                NCryptExportKey(
                    key,
                    0,
                    w_priv_blob.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    &mut priv_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert!(priv_len > pub_len);

            // NCryptCreateClaim on software KSP returns NTE_NOT_SUPPORTED
            let mut claim_len = 0u32;
            assert_eq!(
                NCryptCreateClaim(
                    key,
                    0,
                    1,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    &mut claim_len,
                    0,
                ),
                NTE_NOT_SUPPORTED
            );

            assert_eq!(NCryptFreeObject(pub_key), ERROR_SUCCESS);
            assert_eq!(NCryptDeleteKey(key, 0), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(prov), ERROR_SUCCESS);
        }
    }

    #[test]
    fn ecdsa_persisted_open_enum_delete_and_ecdh_derive() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut prov, std::ptr::null(), 0), ERROR_SUCCESS);

            // 1. Named persisted ECDSA_P256 key
            let w_ecdsa = crate::strings::to_wide_z("ECDSA_P256");
            let w_kname = crate::strings::to_wide_z("TestPersistedEcdsaKey");
            let mut key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(
                    prov,
                    &mut key,
                    w_ecdsa.as_ptr(),
                    w_kname.as_ptr(),
                    0,
                    NCRYPT_OVERWRITE_KEY_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(key, 0), ERROR_SUCCESS);

            let digest = Digest::Sha256.hash(b"ecdsa payload");
            let mut sig = [0u8; 64];
            let mut sig_len = 0u32;
            assert_eq!(
                NCryptSignHash(
                    key,
                    std::ptr::null_mut(),
                    digest.as_ptr(),
                    digest.len() as u32,
                    sig.as_mut_ptr(),
                    sig.len() as u32,
                    &mut sig_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(sig_len, 64);
            assert_eq!(NCryptFreeObject(key), ERROR_SUCCESS);

            // Enum keys finds our persisted key
            let mut enum_state: *mut c_void = std::ptr::null_mut();
            let mut found = false;
            loop {
                let mut kn: *mut NCryptKeyName = std::ptr::null_mut();
                let r = NCryptEnumKeys(prov, std::ptr::null(), &mut kn, &mut enum_state, 0);
                if r == NTE_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(r, ERROR_SUCCESS);
                let rec = std::ptr::read_unaligned(kn);
                if crate::strings::from_wide(rec.psz_name) == "TestPersistedEcdsaKey" {
                    assert_eq!(crate::strings::from_wide(rec.psz_algid), "ECDSA_P256");
                    found = true;
                }
                assert_eq!(NCryptFreeBuffer(kn as *mut c_void), ERROR_SUCCESS);
            }
            assert!(found);
            assert_eq!(NCryptFreeBuffer(enum_state), ERROR_SUCCESS);

            // Re-open persisted key and verify signature created before close
            let mut reopened = 0usize;
            assert_eq!(
                NCryptOpenKey(prov, &mut reopened, w_kname.as_ptr(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptVerifySignature(
                    reopened,
                    std::ptr::null_mut(),
                    digest.as_ptr(),
                    digest.len() as u32,
                    sig.as_ptr(),
                    sig_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptDeleteKey(reopened, 0), ERROR_SUCCESS);
            // Opening after delete fails with NTE_BAD_KEYSET
            let mut missing = 0usize;
            assert_eq!(
                NCryptOpenKey(prov, &mut missing, w_kname.as_ptr(), 0, 0),
                NTE_BAD_KEYSET
            );

            // 2. ECDH P-256 secret agreement + NCryptDeriveKey (HASH & HKDF)
            let w_ecdh = crate::strings::to_wide_z("ECDH_P256");
            let mut alice = 0usize;
            let mut bob = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut alice, w_ecdh.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(alice, 0), ERROR_SUCCESS);
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut bob, w_ecdh.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(bob, 0), ERROR_SUCCESS);

            let w_eccpub = crate::strings::to_wide_z("ECCPUBLICBLOB");
            let mut bob_pub_blob = [0u8; 128];
            let mut bob_pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(
                    bob,
                    0,
                    w_eccpub.as_ptr(),
                    std::ptr::null(),
                    bob_pub_blob.as_mut_ptr(),
                    bob_pub_blob.len() as u32,
                    &mut bob_pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            let mut alice_pub_blob = [0u8; 128];
            let mut alice_pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(
                    alice,
                    0,
                    w_eccpub.as_ptr(),
                    std::ptr::null(),
                    alice_pub_blob.as_mut_ptr(),
                    alice_pub_blob.len() as u32,
                    &mut alice_pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );

            let mut bob_pub = 0usize;
            let mut alice_pub = 0usize;
            assert_eq!(
                NCryptImportKey(
                    prov,
                    0,
                    w_eccpub.as_ptr(),
                    std::ptr::null(),
                    &mut bob_pub,
                    bob_pub_blob.as_ptr(),
                    bob_pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                NCryptImportKey(
                    prov,
                    0,
                    w_eccpub.as_ptr(),
                    std::ptr::null(),
                    &mut alice_pub,
                    alice_pub_blob.as_ptr(),
                    alice_pub_len,
                    0,
                ),
                ERROR_SUCCESS
            );

            let mut sec_ab = 0usize;
            let mut sec_ba = 0usize;
            assert_eq!(NCryptSecretAgreement(alice, bob_pub, &mut sec_ab, 0), ERROR_SUCCESS);
            assert_eq!(NCryptSecretAgreement(bob, alice_pub, &mut sec_ba, 0), ERROR_SUCCESS);

            let w_hkdf = crate::strings::to_wide_z("HKDF");
            let mut dk_ab = [0u8; 32];
            let mut dk_ba = [0u8; 32];
            let mut dk_len = 0u32;
            assert_eq!(
                NCryptDeriveKey(
                    sec_ab,
                    w_hkdf.as_ptr(),
                    std::ptr::null(),
                    dk_ab.as_mut_ptr(),
                    32,
                    &mut dk_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dk_len, 32);
            assert_eq!(
                NCryptDeriveKey(
                    sec_ba,
                    w_hkdf.as_ptr(),
                    std::ptr::null(),
                    dk_ba.as_mut_ptr(),
                    32,
                    &mut dk_len,
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dk_ab, dk_ba);

            // 3. NCryptKeyDerivation (SP800_108_CTR_HMAC)
            let w_kdf_alg = crate::strings::to_wide_z("SP800_108_CTR_HMAC");
            let mut kdf_key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut kdf_key, w_kdf_alg.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            let w_kd = crate::strings::to_wide_z("KeyData");
            let master = b"0123456789abcdef0123456789abcdef";
            assert_eq!(
                NCryptSetProperty(kdf_key, w_kd.as_ptr(), master.as_ptr(), master.len() as u32, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(kdf_key, 0), ERROR_SUCCESS);
            let mut label = *b"test-label";
            let mut ctx = *b"test-ctx";
            let mut bufs = [
                NCryptBuffer {
                    cb_buffer: label.len() as u32,
                    buffer_type: KDF_LABEL,
                    pv_buffer: label.as_mut_ptr() as *mut c_void,
                },
                NCryptBuffer {
                    cb_buffer: ctx.len() as u32,
                    buffer_type: KDF_CONTEXT,
                    pv_buffer: ctx.as_mut_ptr() as *mut c_void,
                },
            ];
            let desc = NCryptBufferDesc {
                ul_version: 0,
                c_buffers: 2,
                p_buffers: bufs.as_mut_ptr(),
            };
            let mut out1 = [0u8; 32];
            let mut out2 = [0u8; 32];
            let mut res = 0u32;
            assert_eq!(
                NCryptKeyDerivation(kdf_key, &desc, out1.as_mut_ptr(), 32, &mut res, 0),
                ERROR_SUCCESS
            );
            assert_eq!(res, 32);
            assert_eq!(
                NCryptKeyDerivation(kdf_key, &desc, out2.as_mut_ptr(), 32, &mut res, 0),
                ERROR_SUCCESS
            );
            assert_eq!(out1, out2);
            assert_ne!(out1, [0u8; 32]);

            assert_eq!(NCryptFreeObject(kdf_key), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(sec_ab), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(sec_ba), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(bob_pub), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(alice_pub), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(alice), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(bob), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(prov), ERROR_SUCCESS);
        }
    }

    #[test]
    fn symmetric_cipher_padding_do_not_finalize_generic_ecc_and_hkdf_bounds() {
        unsafe {
            let mut prov = 0usize;
            assert_eq!(NCryptOpenStorageProvider(&mut prov, std::ptr::null(), 0), ERROR_SUCCESS);

            // 1. Symmetric AES-256-CBC: NCRYPT_NO_PADDING_FLAG must NOT enable BCRYPT_BLOCK_PADDING (0x1 collision)
            let w_aes = crate::strings::to_wide_z("AES");
            let mut aes_key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut aes_key, w_aes.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            let w_len = crate::strings::to_wide_z("Length");
            let bits_256 = 256u32.to_le_bytes();
            assert_eq!(NCryptSetProperty(aes_key, w_len.as_ptr(), bits_256.as_ptr(), 4, 0), ERROR_SUCCESS);
            assert_eq!(NCryptFinalizeKey(aes_key, 0), ERROR_SUCCESS);

            let pt16 = *b"0123456789abcdef";
            let mut ct = [0u8; 64];
            let mut ct_len = 0u32;
            assert_eq!(
                NCryptEncrypt(
                    aes_key,
                    pt16.as_ptr(),
                    16,
                    std::ptr::null_mut(),
                    ct.as_mut_ptr(),
                    ct.len() as u32,
                    &mut ct_len,
                    NCRYPT_NO_PADDING_FLAG,
                ),
                ERROR_SUCCESS
            );
            // Must be exactly 16 bytes (NOT 32 bytes PKCS#7 padded!)
            assert_eq!(ct_len, 16);

            // Reset chained CBC IV back to all-zeros before decrypting on the same key handle
            let w_iv = crate::strings::to_wide_z("IV");
            let zero_iv = [0u8; 16];
            assert_eq!(NCryptSetProperty(aes_key, w_iv.as_ptr(), zero_iv.as_ptr(), 16, 0), ERROR_SUCCESS);

            let mut dec = [0u8; 64];
            let mut dec_len = 0u32;
            assert_eq!(
                NCryptDecrypt(
                    aes_key,
                    ct.as_ptr(),
                    ct_len,
                    std::ptr::null_mut(),
                    dec.as_mut_ptr(),
                    dec.len() as u32,
                    &mut dec_len,
                    NCRYPT_NO_PADDING_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dec_len, 16);
            assert_eq!(&dec[..16], &pt16);

            // 2. NCRYPT_PAD_CIPHER_FLAG with 40-byte NCryptCipherPaddingInfo (custom IV + PKCS#7 block padding)
            let mut iv_a = [0x11u8; 16];
            let mut iv_b = [0x22u8; 16];
            let mut pad_a = NCryptCipherPaddingInfo {
                cb_size: std::mem::size_of::<NCryptCipherPaddingInfo>() as u32,
                dw_flags: NCRYPT_CIPHER_BLOCK_PADDING_FLAG,
                pb_iv: iv_a.as_mut_ptr(),
                cb_iv: 16,
                pb_other_info: std::ptr::null_mut(),
                cb_other_info: 0,
            };
            let mut pad_b = NCryptCipherPaddingInfo {
                cb_size: std::mem::size_of::<NCryptCipherPaddingInfo>() as u32,
                dw_flags: NCRYPT_CIPHER_BLOCK_PADDING_FLAG,
                pb_iv: iv_b.as_mut_ptr(),
                cb_iv: 16,
                pb_other_info: std::ptr::null_mut(),
                cb_other_info: 0,
            };
            let short_pt = b"hello";
            let mut ct_a = [0u8; 32];
            let mut ct_b = [0u8; 32];
            let mut len_a = 0u32;
            let mut len_b = 0u32;
            assert_eq!(
                NCryptEncrypt(
                    aes_key,
                    short_pt.as_ptr(),
                    short_pt.len() as u32,
                    &mut pad_a as *mut _ as *mut c_void,
                    ct_a.as_mut_ptr(),
                    ct_a.len() as u32,
                    &mut len_a,
                    NCRYPT_PAD_CIPHER_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(len_a, 16);
            assert_eq!(
                NCryptEncrypt(
                    aes_key,
                    short_pt.as_ptr(),
                    short_pt.len() as u32,
                    &mut pad_b as *mut _ as *mut c_void,
                    ct_b.as_mut_ptr(),
                    ct_b.len() as u32,
                    &mut len_b,
                    NCRYPT_PAD_CIPHER_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(len_b, 16);
            // Distinct IVs must yield distinct ciphertexts
            assert_ne!(&ct_a[..16], &ct_b[..16]);

            // Decrypt back with matching IV
            let mut iv_dec = [0x11u8; 16];
            let mut pad_dec = NCryptCipherPaddingInfo {
                cb_size: std::mem::size_of::<NCryptCipherPaddingInfo>() as u32,
                dw_flags: NCRYPT_CIPHER_BLOCK_PADDING_FLAG,
                pb_iv: iv_dec.as_mut_ptr(),
                cb_iv: 16,
                pb_other_info: std::ptr::null_mut(),
                cb_other_info: 0,
            };
            let mut pt_out = [0u8; 32];
            let mut pt_out_len = 0u32;
            assert_eq!(
                NCryptDecrypt(
                    aes_key,
                    ct_a.as_ptr(),
                    len_a,
                    &mut pad_dec as *mut _ as *mut c_void,
                    pt_out.as_mut_ptr(),
                    pt_out.len() as u32,
                    &mut pt_out_len,
                    NCRYPT_PAD_CIPHER_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(&pt_out[..pt_out_len as usize], short_pt);

            // 3. AES-GCM must reject 40-byte NCryptCipherPaddingInfo (NCRYPT_PAD_CIPHER_FLAG) safely without over-reading 88 bytes
            let w_cm = crate::strings::to_wide_z("ChainingMode");
            let w_gcm = wide_bytes("ChainingModeGCM");
            assert_eq!(
                NCryptSetProperty(aes_key, w_cm.as_ptr(), w_gcm.as_ptr(), w_gcm.len() as u32, 0),
                ERROR_SUCCESS
            );
            let mut gcm_out = [0u8; 32];
            let mut gcm_len = 0u32;
            assert_eq!(
                NCryptEncrypt(
                    aes_key,
                    short_pt.as_ptr(),
                    short_pt.len() as u32,
                    &mut pad_a as *mut _ as *mut c_void,
                    gcm_out.as_mut_ptr(),
                    gcm_out.len() as u32,
                    &mut gcm_len,
                    NCRYPT_PAD_CIPHER_FLAG,
                ),
                NTE_NOT_SUPPORTED
            );

            // 4. NCryptImportKey with NCRYPT_DO_NOT_FINALIZE_FLAG + NCryptFinalizeKey (both symmetric & asymmetric)
            let mut key_blob = Vec::new();
            key_blob.extend_from_slice(&BCRYPT_KEY_DATA_BLOB_MAGIC.to_le_bytes());
            key_blob.extend_from_slice(&1u32.to_le_bytes()); // dwVersion
            key_blob.extend_from_slice(&16u32.to_le_bytes()); // cbKeyData = 16 (AES-128)
            key_blob.extend_from_slice(&[0x5Au8; 16]);
            let w_kdb = crate::strings::to_wide_z("KeyDataBlob");
            let mut imp_sym = 0usize;
            assert_eq!(
                NCryptImportKey(
                    prov,
                    0,
                    w_kdb.as_ptr(),
                    std::ptr::null(),
                    &mut imp_sym,
                    key_blob.as_ptr(),
                    key_blob.len() as u32,
                    NCRYPT_DO_NOT_FINALIZE_FLAG,
                ),
                ERROR_SUCCESS
            );
            // Must fail encrypt before finalize, then succeed after NCryptFinalizeKey without regenerating/leaking handle
            assert_eq!(
                NCryptEncrypt(
                    imp_sym,
                    pt16.as_ptr(),
                    16,
                    std::ptr::null_mut(),
                    ct.as_mut_ptr(),
                    ct.len() as u32,
                    &mut ct_len,
                    NCRYPT_NO_PADDING_FLAG,
                ),
                NTE_BAD_KEY_STATE
            );
            assert_eq!(NCryptFinalizeKey(imp_sym, 0), ERROR_SUCCESS);
            assert_eq!(
                NCryptEncrypt(
                    imp_sym,
                    pt16.as_ptr(),
                    16,
                    std::ptr::null_mut(),
                    ct.as_mut_ptr(),
                    ct.len() as u32,
                    &mut ct_len,
                    NCRYPT_NO_PADDING_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ct_len, 16);

            // Asymmetric ECDSA P-256 import with NCRYPT_DO_NOT_FINALIZE_FLAG -> NCryptFinalizeKey succeeds
            let w_ecdsa256 = crate::strings::to_wide_z("ECDSA_P256");
            let mut src_ec = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut src_ec, w_ecdsa256.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(src_ec, 0), ERROR_SUCCESS);
            let w_eccpub = crate::strings::to_wide_z("ECCPUBLICBLOB");
            let mut pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(src_ec, 0, w_eccpub.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0, &mut pub_len, 0),
                ERROR_SUCCESS
            );
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(
                NCryptExportKey(src_ec, 0, w_eccpub.as_ptr(), std::ptr::null(), pub_blob.as_mut_ptr(), pub_len, &mut pub_len, 0),
                ERROR_SUCCESS
            );
            let mut imp_ec = 0usize;
            assert_eq!(
                NCryptImportKey(
                    prov,
                    0,
                    w_eccpub.as_ptr(),
                    std::ptr::null(),
                    &mut imp_ec,
                    pub_blob.as_ptr(),
                    pub_len,
                    NCRYPT_DO_NOT_FINALIZE_FLAG,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(imp_ec, 0), ERROR_SUCCESS);

            // 5. Generic ECDSA + ECCCurveName = nistP384 must NOT be overwritten back to 256 bits on NCryptFinalizeKey
            let w_ecdsa_gen = crate::strings::to_wide_z("ECDSA");
            let mut gen_ec = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut gen_ec, w_ecdsa_gen.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            let w_curve_prop = crate::strings::to_wide_z("ECCCurveName");
            let w_p384 = wide_bytes("nistP384");
            assert_eq!(
                NCryptSetProperty(gen_ec, w_curve_prop.as_ptr(), w_p384.as_ptr(), w_p384.len() as u32, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(gen_ec, 0), ERROR_SUCCESS);
            let mut len_val = 0u32;
            let mut got_cb = 0u32;
            assert_eq!(
                NCryptGetProperty(gen_ec, w_len.as_ptr(), &mut len_val as *mut u32 as *mut u8, 4, &mut got_cb, 0),
                ERROR_SUCCESS
            );
            assert_eq!(len_val, 384);
            let mut p384_pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(gen_ec, 0, w_eccpub.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0, &mut p384_pub_len, 0),
                ERROR_SUCCESS
            );
            let mut p384_pub = vec![0u8; p384_pub_len as usize];
            assert_eq!(
                NCryptExportKey(gen_ec, 0, w_eccpub.as_ptr(), std::ptr::null(), p384_pub.as_mut_ptr(), p384_pub_len, &mut p384_pub_len, 0),
                ERROR_SUCCESS
            );
            // P-384 public key has cbKey == 48 (8-byte header + 48 X + 48 Y = 104 bytes)
            assert_eq!(read_u32_le(&p384_pub, 4), Some(48));

            // 6. HKDF RFC 5869 length bound: out_len > 255 * 32 = 8160 must return NTE_INVALID_PARAMETER
            let w_hkdf = crate::strings::to_wide_z("HKDF");
            let mut hkdf_key = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(prov, &mut hkdf_key, w_hkdf.as_ptr(), std::ptr::null(), 0, 0),
                ERROR_SUCCESS
            );
            let w_kd = crate::strings::to_wide_z("KeyData");
            let ikm = [0x0Bu8; 22];
            assert_eq!(NCryptSetProperty(hkdf_key, w_kd.as_ptr(), ikm.as_ptr(), ikm.len() as u32, 0), ERROR_SUCCESS);
            assert_eq!(NCryptFinalizeKey(hkdf_key, 0), ERROR_SUCCESS);
            let mut too_big = vec![0u8; 256 * 32];
            let mut out_cb = 0u32;
            assert_eq!(
                NCryptKeyDerivation(hkdf_key, std::ptr::null(), too_big.as_mut_ptr(), too_big.len() as u32, &mut out_cb, 0),
                NTE_INVALID_PARAMETER
            );
            let mut max_ok = vec![0u8; 255 * 32];
            assert_eq!(
                NCryptKeyDerivation(hkdf_key, std::ptr::null(), max_ok.as_mut_ptr(), max_ok.len() as u32, &mut out_cb, 0),
                ERROR_SUCCESS
            );
            assert_eq!(out_cb as usize, 255 * 32);

            assert_eq!(NCryptFreeObject(hkdf_key), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(gen_ec), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(imp_ec), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(src_ec), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(imp_sym), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(aes_key), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(prov), ERROR_SUCCESS);
        }
    }
}
