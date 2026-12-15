//! crypt32.dll: certificate contexts, memory stores, chain verification,
//! SPKI DER encoding, DPAPI, and ASN.1 string/name helpers.
//!
//! Peer certificates returned by Schannel (`secur32.dll`) and certs created via
//! `CertCreateCertificateContext` / `CertOpenStore(CERT_STORE_PROV_MEMORY)` are
//! backed by Win64 ABI-exact `CERT_CONTEXT` / `CERT_INFO` / `CERT_CHAIN_CONTEXT`
//! structures and verified against `crate::net_tls` (`webpki-roots` or caller-supplied
//! exclusive root stores from `CertCreateCertificateChainEngine`).

mod signing;
// @exports CryptExportPublicKeyInfo CryptExportPublicKeyInfoEx CryptSignAndEncodeCertificate
// @exports CryptSignCertificate
pub use signing::{
    CryptExportPublicKeyInfo, CryptExportPublicKeyInfoEx, CryptSignAndEncodeCertificate,
    CryptSignCertificate,
};
mod revocation;
// @exports CertVerifyCRLRevocation CertVerifyRevocation
pub use revocation::{
    CertVerifyCRLRevocation, CertVerifyRevocation,
};
mod signature;
// @exports CryptVerifyCertificateSignature CryptVerifyCertificateSignatureEx
pub use signature::{
    CryptVerifyCertificateSignature, CryptVerifyCertificateSignatureEx,
};
mod retail50;
mod capi102;
pub use capi102::*;
// @exports CryptEnumProvidersU CryptSetProviderU CryptSignHashU CryptVerifySignatureU
// @exports RegCreateHKCUKeyExU RegCreateKeyExU RegDeleteValueU RegEnumValueU
// @exports RegOpenHKCUKeyExU RegOpenKeyExU RegQueryInfoKeyU RegQueryValueExU RegSetValueExU
pub use retail50::*;
// @exports CryptLoadSip I_CryptGetDefaultCryptProvForEncrypt I_CryptInsertLruEntry I_CryptReleaseLruEntry
mod runtime;
// @exports CryptCloseAsyncHandle CryptCreateAsyncHandle CryptGetAsyncParam
// @exports CryptSetAsyncParam I_CryptCreateLruCache I_CryptCreateLruEntry
// @exports I_CryptFindLruEntry I_CryptFindLruEntryData I_CryptFlushLruCache
// @exports I_CryptFreeLruCache I_CryptGetAsn1Decoder I_CryptGetAsn1Encoder
// @exports I_CryptGetOssGlobal I_CryptInstallAsn1Module I_CryptInstallOssGlobal
// @exports I_CryptUninstallAsn1Module
pub use runtime::{
    CryptCloseAsyncHandle, CryptCreateAsyncHandle, CryptGetAsyncParam, CryptSetAsyncParam,
    I_CryptGetAsn1Decoder, I_CryptGetAsn1Encoder,
    I_CryptGetOssGlobal, I_CryptInstallAsn1Module, I_CryptInstallOssGlobal,
    I_CryptUninstallAsn1Module,
};
mod asn1;
mod chain;
// @exports CertFindChainInStore
pub use chain::find::CertFindChainInStore;
mod decode;
mod distribution;
mod format;
mod headers;
mod oid;
// @exports CryptRegisterOIDInfo CryptUnregisterOIDInfo CryptSetOIDFunctionValue
// @exports CryptRegisterOIDFunction CryptUnregisterOIDFunction
// @exports CryptRegisterDefaultOIDFunction CryptUnregisterDefaultOIDFunction
pub use oid::registry::{
    CryptRegisterDefaultOIDFunction, CryptRegisterOIDFunction, CryptRegisterOIDInfo,
    CryptSetOIDFunctionValue, CryptUnregisterDefaultOIDFunction, CryptUnregisterOIDFunction,
    CryptUnregisterOIDInfo,
};
mod extra_more;
// @exports CryptDecryptAndVerifyMessageSignature CryptDecryptMessage CryptExportPKCS8
// @exports CryptImportPKCS8 CryptMsgCountersignEncoded CryptSignAndEncryptMessage
// @exports CryptSignMessageWithKey
pub use extra_more::{
    CryptDecryptAndVerifyMessageSignature, CryptDecryptMessage, CryptExportPKCS8,
    CryptImportPKCS8, CryptMsgCountersignEncoded, CryptSignAndEncryptMessage, CryptSignMessageWithKey,
};
mod pkcs;
// @exports CryptMsgCountersign
pub use pkcs::countersign::CryptMsgCountersign;
// @exports CryptEncryptMessage CryptMsgEncodeAndSignCTL CryptMsgSignCTL
// @exports CryptSignMessage CryptVerifyDetachedMessageSignature CryptVerifyMessageSignatureWithKey
// @exports CryptMsgGetAndVerifySigner CryptMsgVerifyCountersignatureEncoded
// @exports CryptMsgVerifyCountersignatureEncodedEx
pub use pkcs::cms::{
    CryptEncryptMessage, CryptMsgEncodeAndSignCTL, CryptMsgGetAndVerifySigner, CryptMsgSignCTL,
    CryptMsgVerifyCountersignatureEncoded, CryptMsgVerifyCountersignatureEncodedEx,
    CryptSignMessage, CryptVerifyDetachedMessageSignature, CryptVerifyMessageSignatureWithKey,
};
// @exports PFXExportCertStore PFXExportCertStoreEx PFXVerifyPassword
pub use pkcs::pfx::{PFXExportCertStore, PFXExportCertStoreEx, PFXVerifyPassword};
mod provider;
mod rdn;
mod sip;
mod store;
// @exports CertVerifyCTLUsage
pub use store::ctl::CertVerifyCTLUsage;
pub(super) use store::{is_transient_memory_store, registered_subject_cn};
// @exports CertCreateSelfSignCertificate CryptAcquireCertificatePrivateKey
// @exports CryptFindCertificateKeyProvInfo CryptSetKeyIdentifierProperty
pub use store::keys::{
    CertCreateSelfSignCertificate, CryptAcquireCertificatePrivateKey,
    CryptFindCertificateKeyProvInfo, CryptSetKeyIdentifierProperty,
};
// @exports CertAddEncodedCertificateToSystemStoreA CertAddEncodedCertificateToSystemStoreW
// @exports CertRegisterSystemStore CertRegisterPhysicalStore CertUnregisterSystemStore CertUnregisterPhysicalStore
pub use store::named::{
    CertAddEncodedCertificateToSystemStoreA, CertAddEncodedCertificateToSystemStoreW,
    CertRegisterPhysicalStore, CertRegisterSystemStore, CertUnregisterPhysicalStore,
    CertUnregisterSystemStore,
};

use crate::types::*;
use store::lists::{self, Kind as ListKind};
use store::serialize::{self, Kind as ElementKind};
use std::ffi::c_void;
use std::sync::Arc;

pub(super) use sip::message::sip_with_image;
// The built-in PE SIP provider is shared with WinTrust.
// @exports CryptSIPCreateIndirectData CryptSIPPutSignedDataMsg CryptSIPRemoveSignedDataMsg
// @exports CryptSIPVerifyIndirectData CryptSIPLoad CryptSIPAddProvider CryptSIPRemoveProvider
pub use super::wintrust::{
    CryptSIPCreateIndirectData, CryptSIPPutSignedDataMsg, CryptSIPRemoveSignedDataMsg,
    CryptSIPVerifyIndirectData,
};
pub use oid::registry::sip::{CryptSIPAddProvider, CryptSIPLoad, CryptSIPRemoveProvider};
pub(crate) use asn1::{cert_eku_oids, dpapi_protect_bytes, dpapi_unprotect_bytes};
pub(crate) use chain::{
    check_chain_revocation_error, verify_cert_signed_by_der, verify_peer_chain_error,
};
pub(crate) use pkcs::verify_cmsg_signer_info_signature;
#[allow(unused_imports)]
pub(crate) use chain::{
    map_rustls_cert_error, CERT_E_CHAINING, CERT_E_CN_NO_MATCH, CERT_E_EXPIRED,
    CERT_E_INVALID_POLICY, CERT_E_REVOKED, CERT_E_UNTRUSTEDROOT, CERT_E_WRONG_USAGE,
    CRYPT_E_NO_REVOCATION_CHECK, CRYPT_E_REVOCATION_OFFLINE,
};
#[allow(unused_imports)]
pub(crate) use store::{
    attach_cert_private_key_pkcs8, copy_store_certs_with_properties,
    duplicate_or_create_cert_context_der, lookup_cert_private_key_and_chain,
    register_peer_cert_chain, store_certs_der, PeerCertVerifyResult,
};

// Wine 12.0-rc2 dlls/crypt32/crypt32.spec explicitly forwards both U
// names to Unicode functions. include/winbase.h types the seventh CreateFileW
// argument as HANDLE (pointer-sized on Win64), as in the Crypt32 declaration.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "CreateFileU",
        ptr: crate::Ptr(crate::kernel32::file::CreateFileW as *const ()),
    },
    crate::Export {
        name: "CryptAcquireContextU",
        ptr: crate::Ptr(crate::advapi32::CryptAcquireContextW as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

#[allow(dead_code)]
pub(crate) fn rustls_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    crate::net_tls::crypto_provider()
}

#[allow(dead_code)]
pub(crate) fn default_root_store() -> Arc<rustls::RootCertStore> {
    crate::net_tls::root_cert_store()
}

pub unsafe extern "win64" fn CryptImportPublicKeyInfo(
    h_crypt_prov: usize,
    dw_cert_encoding_type: u32,
    p_info: *const c_void,
    ph_key: *mut usize,
) -> BOOL {
    decode::crypt_import_public_key_info_ex_impl(
        h_crypt_prov,
        dw_cert_encoding_type,
        p_info,
        0,
        0,
        std::ptr::null_mut(),
        ph_key,
    )
}

pub unsafe extern "win64" fn CryptImportPublicKeyInfoEx(
    h_crypt_prov: usize,
    dw_cert_encoding_type: u32,
    p_info: *const c_void,
    ai_key_alg: u32,
    dw_flags: u32,
    pv_aux_info: *mut c_void,
    ph_key: *mut usize,
) -> BOOL {
    decode::crypt_import_public_key_info_ex_impl(
        h_crypt_prov,
        dw_cert_encoding_type,
        p_info,
        ai_key_alg,
        dw_flags,
        pv_aux_info,
        ph_key,
    )
}

pub unsafe extern "win64" fn CryptImportPublicKeyInfoEx2(
    dw_cert_encoding_type: u32,
    p_info: *const c_void,
    dw_flags: u32,
    pv_aux_info: *mut c_void,
    ph_key: *mut *mut c_void,
) -> BOOL {
    decode::crypt_import_public_key_info_ex2_impl(
        dw_cert_encoding_type,
        p_info,
        dw_flags,
        pv_aux_info,
        ph_key,
    )
}

// ---------------------------------------------------------------------------
// Certificate Contexts & Stores
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/crypt32/cert.c, Copyright 2004-2006 Juan Lang,
// LGPL-2.1-or-later. Only the default copy-and-decode creation mode is supported.
pub unsafe extern "win64" fn CertCreateContext(
    kind: u32,
    encoding: u32,
    encoded: *const u8,
    len: u32,
    flags: u32,
    parameters: *const c_void,
) -> *mut c_void {
    if flags != 0 || !parameters.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return std::ptr::null_mut();
    }
    if !guest_readable(encoded, len as usize) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    match kind {
        1 => CertCreateCertificateContext(encoding, encoded, len),
        2 => CertCreateCRLContext(encoding, encoded, len),
        3 => CertCreateCTLContext(encoding, encoded, len),
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn CertCreateCertificateContext(
    dw_cert_encoding_type: u32,
    pb_cert_encoded: *const u8,
    cb_cert_encoded: u32,
) -> *mut c_void {
    store::cert_create_certificate_context_impl(
        dw_cert_encoding_type,
        pb_cert_encoded,
        cb_cert_encoded,
    )
}

pub unsafe extern "win64" fn CertDuplicateCertificateContext(ctx: *mut c_void) -> *mut c_void {
    store::cert_duplicate_certificate_context_impl(ctx)
}

pub unsafe extern "win64" fn CertFreeCertificateContext(ctx: *mut c_void) -> BOOL {
    store::cert_free_certificate_context_impl(ctx)
}

pub unsafe extern "win64" fn CertOpenStore(
    lpsz_store_provider: *const u8,
    _dw_encoding_type: u32,
    _h_crypt_prov: usize,
    dw_flags: u32,
    pv_para: *const c_void,
) -> *mut c_void {
    store::cert_open_store_with_flags_impl(lpsz_store_provider, dw_flags, pv_para)
}

pub unsafe extern "win64" fn CertEnumSystemStore(
    flags: u32,
    location: *mut c_void,
    argument: *mut c_void,
    callback: usize,
) -> BOOL {
    headers::stores(flags, location, argument, callback)
}

pub unsafe extern "win64" fn CertEnumPhysicalStore(
    name: *const c_void,
    flags: u32,
    argument: *mut c_void,
    callback: usize,
) -> BOOL {
    headers::physical(name, flags, argument, callback)
}

pub unsafe extern "win64" fn CertOpenSystemStoreA(
    _h_prov: usize,
    sz_subsystem_protocol: LPCSTR,
) -> *mut c_void {
    store::cert_open_system_store_a_impl(sz_subsystem_protocol)
}

pub unsafe extern "win64" fn CertOpenSystemStoreW(
    _h_prov: usize,
    sz_subsystem_protocol: LPCWSTR,
) -> *mut c_void {
    store::cert_open_system_store_w_impl(sz_subsystem_protocol)
}

pub unsafe extern "win64" fn CertDeleteCertificateFromStore(p_cert_context: *mut c_void) -> BOOL {
    store::cert_delete_certificate_from_store_impl(p_cert_context)
}

pub unsafe extern "win64" fn CertDuplicateStore(store_h: *mut c_void) -> *mut c_void {
    store::cert_duplicate_store_impl(store_h)
}

pub unsafe extern "win64" fn I_CertUpdateStore(
    target: *mut c_void,
    source: *mut c_void,
    _unknown0: u32,
    _unknown1: u32,
) -> BOOL {
    store::control::update(target, source)
}

pub unsafe extern "win64" fn CertControlStore(
    store: *mut c_void,
    flags: u32,
    control: u32,
    arg: *const c_void,
) -> BOOL {
    store::control::control(store, flags, control, arg)
}

pub unsafe extern "win64" fn CertCloseStore(store_h: *mut c_void, _flags: u32) -> BOOL {
    store::cert_close_store_impl(store_h)
}

pub unsafe extern "win64" fn CertAddStoreToCollection(
    h_collection_store: *mut c_void,
    h_sibling_store: *mut c_void,
    dw_update_flags: u32,
    dw_priority: u32,
) -> BOOL {
    store::cert_add_store_to_collection_impl(
        h_collection_store,
        h_sibling_store,
        dw_update_flags,
        dw_priority,
    )
}

pub unsafe extern "win64" fn CertGetEnhancedKeyUsage(
    p_cert_context: *const c_void,
    dw_flags: u32,
    p_usage: *mut c_void,
    pcb_usage: *mut u32,
) -> BOOL {
    store::cert_get_enhanced_key_usage_impl(p_cert_context, dw_flags, p_usage, pcb_usage)
}

pub unsafe extern "win64" fn CertAddCertificateContextToStore(
    h_cert_store: *mut c_void,
    p_cert_context: *const c_void,
    dw_add_disposition: u32,
    pp_store_context: *mut *mut c_void,
) -> BOOL {
    store::cert_add_certificate_context_to_store_impl(
        h_cert_store,
        p_cert_context,
        dw_add_disposition,
        pp_store_context,
    )
}

pub unsafe extern "win64" fn CertAddCertificateLinkToStore(
    h_cert_store: *mut c_void,
    p_cert_context: *const c_void,
    dw_add_disposition: u32,
    pp_store_context: *mut *mut c_void,
) -> BOOL {
    store::links::add_link(h_cert_store, p_cert_context, dw_add_disposition, pp_store_context)
}

pub unsafe extern "win64" fn CertAddEncodedCertificateToStore(
    h_cert_store: *mut c_void,
    dw_cert_encoding_type: u32,
    pb_cert_encoded: *const u8,
    cb_cert_encoded: u32,
    dw_add_disposition: u32,
    pp_cert_context: *mut *mut c_void,
) -> BOOL {
    store::cert_add_encoded_certificate_to_store_impl(
        h_cert_store,
        dw_cert_encoding_type,
        pb_cert_encoded,
        cb_cert_encoded,
        dw_add_disposition,
        pp_cert_context,
    )
}

pub unsafe extern "win64" fn CertSerializeCertificateStoreElement(
    context: *const c_void,
    _flags: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    serialize::element(ElementKind::Certificate, context, output, size)
}

pub unsafe extern "win64" fn CertSerializeCRLStoreElement(
    context: *const c_void,
    _flags: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    serialize::element(ElementKind::Crl, context, output, size)
}

pub unsafe extern "win64" fn CertSerializeCTLStoreElement(
    context: *const c_void,
    _flags: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    serialize::element(ElementKind::Ctl, context, output, size)
}

pub unsafe extern "win64" fn CertAddSerializedElementToStore(
    store: *mut c_void,
    bytes: *const u8,
    len: u32,
    disposition: u32,
    flags: u32,
    context_types: u32,
    content_type: *mut u32,
    context: *mut *mut c_void,
) -> BOOL {
    serialize::add_element(
        store, bytes, len, disposition, flags, context_types, content_type, context,
    )
}

pub unsafe extern "win64" fn CertSaveStore(
    store: *mut c_void,
    encoding: u32,
    format: u32,
    destination: u32,
    target: *mut c_void,
    flags: u32,
) -> BOOL {
    serialize::save(store, encoding, format, destination, target, flags)
}

pub unsafe extern "win64" fn CertEnumCertificatesInStore(
    h_cert_store: *mut c_void,
    p_prev_cert_context: *mut c_void,
) -> *mut c_void {
    store::cert_enum_certificates_in_store_impl(h_cert_store, p_prev_cert_context)
}

// ---------------------------------------------------------------------------
// Certificate Chain Engine & Policy Verification
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CertCreateCertificateChainEngine(
    p_config: *const c_void,
    ph_chain_engine: *mut *mut c_void,
) -> BOOL {
    chain::cert_create_certificate_chain_engine_impl(p_config, ph_chain_engine)
}

pub unsafe extern "win64" fn CertFreeCertificateChainEngine(engine: *mut c_void) {
    chain::cert_free_certificate_chain_engine_impl(engine);
}

pub unsafe extern "win64" fn CertGetCertificateChain(
    h_chain_engine: *mut c_void,
    p_cert_context: *const c_void,
    p_time: *const c_void,
    h_additional_store: *mut c_void,
    p_chain_para: *const c_void,
    dw_flags: u32,
    _pv_reserved: *mut c_void,
    pp_chain_context: *mut *mut c_void,
) -> BOOL {
    chain::cert_get_certificate_chain_impl(
        h_chain_engine,
        p_cert_context,
        p_time,
        h_additional_store,
        p_chain_para,
        dw_flags,
        pp_chain_context,
    )
}

pub unsafe extern "win64" fn CertDuplicateCertificateChain(chain_h: *const c_void) -> *mut c_void {
    chain::cert_duplicate_certificate_chain_impl(chain_h)
}

pub unsafe extern "win64" fn CertFreeCertificateChain(chain_h: *mut c_void) {
    chain::cert_free_certificate_chain_impl(chain_h);
}

pub unsafe extern "win64" fn CertVerifyCertificateChainPolicy(
    psz_policy_oid: *const u8,
    p_chain_context: *const c_void,
    p_policy_para: *const c_void,
    p_policy_status: *mut c_void,
) -> BOOL {
    chain::cert_verify_certificate_chain_policy_impl(
        psz_policy_oid,
        p_chain_context,
        p_policy_para,
        p_policy_status,
    )
}

// ---------------------------------------------------------------------------
// ASN.1 DER Encoding, Name Formatting, Messages & String<->Binary Conversions
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/crypt32/{cert.c,encode.c,str.c,oid.c}, LGPL-2.1-or-later.
// Copyright 2002 Mike McCormack for CodeWeavers, 2004-2008 Juan Lang,
// 2006 Juan Lang for CodeWeavers, 2018 Dmitry Timoshkov.
pub unsafe extern "win64" fn CryptEncodeObject(
    encoding: u32,
    object_type: LPCSTR,
    info: *const c_void,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if let Some(result) = oid::encode(
        false, encoding, object_type, info, 0, std::ptr::null(), output.cast(), size,
    ) {
        return result;
    }
    asn1::crypt_encode_object_ex_impl(encoding, object_type, info, 0, output.cast(), size)
}

pub unsafe extern "win64" fn CertAlgIdToOID(id: u32) -> LPCSTR {
    let info = CryptFindOIDInfo(
        decode::CRYPT_OID_INFO_ALGID_KEY,
        std::ptr::addr_of!(id).cast(),
        0,
    )
    .cast::<decode::CryptOidInfo>();
    if info.is_null() {
        std::ptr::null()
    } else {
        std::ptr::addr_of!((*info).psz_oid).read_unaligned()
    }
}

pub unsafe extern "win64" fn CertOIDToAlgId(oid: LPCSTR) -> u32 {
    let info = CryptFindOIDInfo(decode::CRYPT_OID_INFO_OID_KEY, oid.cast(), 0)
        .cast::<decode::CryptOidInfo>();
    if info.is_null() {
        0
    } else {
        std::ptr::addr_of!((*info).dw_value).read_unaligned()
    }
}

/// WinTrust's usage list borrows the same process-lifetime descriptors as
/// CryptEnumOIDInfo(CRYPT_ENHKEY_USAGE_OID_GROUP_ID).
pub(super) fn known_usage_oids() -> impl Iterator<Item = *const c_void> {
    decode::oid_info_group(7).map(|info| info.cast())
}

pub unsafe extern "win64" fn CryptEnumOIDInfo(
    group: u32,
    flags: u32,
    arg: *mut c_void,
    callback: usize,
) -> BOOL {
    if callback == 0 || flags != 0 {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    for info in decode::oid_info_group(group) {
        if crate::call_guest8(callback, info as u64, arg as u64, 0, 0, 0, 0, 0, 0) as BOOL == FALSE
        {
            return FALSE;
        }
    }
    TRUE
}

fn crypt_error(error: u32) -> BOOL {
    crate::teb::set_last_error(error);
    FALSE
}

pub unsafe extern "win64" fn CertRDNValueToStrW(
    value_type: u32,
    value: *const c_void,
    output: LPWSTR,
    capacity: u32,
) -> u32 {
    let units = asn1::rdn_value_units(value_type, value);
    if output.is_null() || capacity == 0 {
        return units.len() as u32 + 1;
    }
    if units.len() >= capacity as usize {
        output.write_unaligned(0);
        return 1;
    }
    for (i, unit) in units.iter().chain([&0]).enumerate() {
        output.add(i).write_unaligned(*unit);
    }
    units.len() as u32 + 1
}

pub unsafe extern "win64" fn CertRDNValueToStrA(
    value_type: u32,
    value: *const c_void,
    output: LPSTR,
    capacity: u32,
) -> u32 {
    let units = asn1::rdn_value_units(value_type, value);
    let bytes = crate::strings::encode_cp(crate::strings::ACP, &String::from_utf16_lossy(&units));
    if output.is_null() || capacity == 0 {
        return bytes.len() as u32 + 1;
    }
    if bytes.len() >= capacity as usize {
        output.write(0);
        return 1;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    output.add(bytes.len()).write(0);
    bytes.len() as u32 + 1
}

pub unsafe extern "win64" fn CertGetIntendedKeyUsage(
    encoding: u32,
    info: *const c_void,
    usage: *mut u8,
    capacity: u32,
) -> BOOL {
    asn1::intended_key_usage(encoding, info, usage, capacity)
}

// Guest lengths can span several VM regions. Validate the complete span
// before constructing a Rust slice or passing the bytes to a native digest.
fn guest_readable<T>(pointer: *const T, count: usize) -> bool {
    count == 0 || (!pointer.is_null()
        && count.checked_mul(size_of::<T>()).is_some_and(|bytes| {
            bytes <= isize::MAX as usize
                && crate::kernel32::memory::inaccessible(pointer as usize, bytes, false).is_none()
        }))
}

fn guest_writable<T>(pointer: *mut T, count: usize) -> bool {
    count == 0 || (!pointer.is_null()
        && count.checked_mul(size_of::<T>()).is_some_and(|bytes| {
            bytes <= isize::MAX as usize
                && crate::kernel32::memory::inaccessible(pointer as usize, bytes, true).is_none()
        }))
}

pub unsafe extern "win64" fn CryptHashCertificate(
    provider: usize,
    algorithm: u32,
    flags: u32,
    input: *const u8,
    len: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    use crate::advapi32::{
        CryptAcquireContextW, CryptCreateHash, CryptDestroyHash, CryptGetHashParam, CryptHashData,
        CryptReleaseContext,
    };
    if flags != 0 || !guest_writable(size, 1) || !guest_readable(input, len as usize) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    // CRYPT_VERIFYCONTEXT creates a transient provider with no persisted
    // container. An explicit provider must be honored, including failure.
    let mut context = provider;
    if context == 0
        && CryptAcquireContextW(
            &mut context,
            std::ptr::null(),
            std::ptr::null(),
            24,
            0xf000_0000,
        ) == FALSE
    {
        return FALSE;
    }
    let alg = if algorithm == 0 { 0x8004 } else { algorithm }; // CALG_SHA1
    let mut hash = 0;
    let ok = CryptCreateHash(context, alg, 0, 0, &mut hash) != FALSE
        && CryptHashData(hash, input, len, 0) != FALSE
        && CryptGetHashParam(hash, 2, output, size, 0) != FALSE; // HP_HASHVAL
    let error = crate::teb::last_error();
    if hash != 0 {
        CryptDestroyHash(hash);
    }
    if provider == 0 {
        CryptReleaseContext(context, 0);
    }
    crate::teb::set_last_error(error);
    BOOL::from(ok)
}

pub unsafe extern "win64" fn CryptHashCertificate2(
    algorithm: LPCWSTR,
    flags: u32,
    reserved: *mut c_void,
    input: *const u8,
    len: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if algorithm.is_null()
        || flags != 0
        || !reserved.is_null()
        || !guest_writable(size, 1)
        || (len != 0 && input.is_null())
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(digest) = super::bcrypt::Digest::from_name(&crate::strings::from_wide(algorithm))
    else {
        return crypt_error(0xc000_0225); // STATUS_NOT_FOUND (returned directly by CNG)
    };
    let required = digest.len() as u32;
    if !output.is_null() {
        if size.read_unaligned() < required {
            return crypt_error(err::ERROR_MORE_DATA);
        }
        if !guest_readable(input, len as usize) || !guest_writable(output, required as usize) {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        let data = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(input, len as usize)
        };
        let hash = digest.hash(data);
        std::ptr::copy_nonoverlapping(hash.as_ptr(), output, hash.len());
    }
    size.write_unaligned(required);
    TRUE
}

pub unsafe extern "win64" fn CryptHashPublicKeyInfo(
    provider: usize,
    algorithm: u32,
    flags: u32,
    encoding: u32,
    info: *const c_void,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if encoding & 0xffff != asn1::X509_ASN_ENCODING {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    if info.is_null() || size.is_null() {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(spki) = asn1::encode_spki_for_hash(info) else {
        return crypt_error(err::ERROR_INVALID_DATA);
    };
    let alg = if algorithm == 0 { 0x8003 } else { algorithm }; // CALG_MD5
    CryptHashCertificate(
        provider,
        alg,
        flags,
        spki.as_ptr(),
        spki.len() as u32,
        output,
        size,
    )
}

pub unsafe extern "win64" fn CryptHashToBeSigned(
    provider: usize,
    encoding: u32,
    input: *const u8,
    len: u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    use super::bcrypt::Digest;
    if encoding & 0xffff != asn1::X509_ASN_ENCODING {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    if len == 0 {
        return crypt_error(0x8009_3102); // CRYPT_E_ASN1_EOD
    }
    if !guest_readable(input, len as usize) || !guest_writable(size, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let der = std::slice::from_raw_parts(input, len as usize);
    let Some((outer, [])) = asn1::parse_der_item(der) else {
        return crypt_error(0x8009_3103); // CRYPT_E_ASN1_CORRUPT
    };
    if outer.tag != 0x30 {
        return crypt_error(0x8009_310b); // CRYPT_E_ASN1_BADTAG
    }
    let Some(parts) = asn1::der_item_children_bounded(outer.val, 3) else {
        return crypt_error(0x8009_3103);
    };
    if parts.len() != 3
        || parts[1].tag != 0x30
        || parts[2].tag != 3
        || parts[2].val.first().is_none_or(|b| *b > 7)
    {
        return crypt_error(0x8009_3103);
    }
    let alg = match store::cert_signature_hash_digest(parts[1].val) {
        Some(Digest::Md2) => 0x8001,
        Some(Digest::Md4) => 0x8002,
        Some(Digest::Md5) => 0x8003,
        Some(Digest::Sha1) => 0x8004,
        Some(Digest::Sha256) => 0x800c,
        Some(Digest::Sha384) => 0x800d,
        Some(Digest::Sha512) => 0x800e,
        None => return crypt_error(0x8009_0008), // NTE_BAD_ALGID
    };
    // Hash the original signed TLV, including its tag and length. This
    // computes a digest only and does not confer certificate trust.
    let tbs = parts[0].raw;
    CryptHashCertificate(
        provider,
        alg,
        0,
        tbs.as_ptr(),
        tbs.len() as u32,
        output,
        size,
    )
}

pub unsafe extern "win64" fn CryptFormatObject(
    encoding: u32,
    format_type: u32,
    format_flags: u32,
    format: *mut c_void,
    object_type: LPCSTR,
    encoded: *const u8,
    length: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    format::object(
        encoding, format_type, format_flags, format, object_type, encoded, length, output, size,
    )
}

pub unsafe extern "win64" fn CryptEncodeObjectEx(
    dw_cert_encoding_type: u32,
    lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    if let Some(result) = oid::encode(
        true, dw_cert_encoding_type, lpsz_struct_type, pv_struct_info, dw_flags,
        p_encode_para, pv_encoded, pcb_encoded,
    ) {
        return result;
    }
    asn1::crypt_encode_object_ex_impl(
        dw_cert_encoding_type,
        lpsz_struct_type,
        pv_struct_info,
        dw_flags,
        pv_encoded,
        pcb_encoded,
    )
}

pub unsafe extern "win64" fn CryptDecodeObject(
    dw_cert_encoding_type: u32,
    lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    decode::crypt_decode_object_impl(
        dw_cert_encoding_type,
        lpsz_struct_type,
        pb_encoded,
        cb_encoded,
        dw_flags,
        pv_struct_info,
        pcb_struct_info,
    )
}

pub unsafe extern "win64" fn CryptDecodeObjectEx(
    dw_cert_encoding_type: u32,
    lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    decode::crypt_decode_object_ex_impl(
        dw_cert_encoding_type,
        lpsz_struct_type,
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
    )
}

// Wine 12.0-rc2 dlls/crypt32/{oid.c,crypt32.rc}, Copyright 2002 Mike
// McCormack for CodeWeavers, 2005-2006 Juan Lang and 2018 Dmitry Timoshkov,
// LGPL-2.1-or-later. The English resources have process lifetime.
pub unsafe extern "win64" fn CryptFindLocalizedName(name: LPCWSTR) -> LPCWSTR {
    const NAMES: [(&str, &str); 6] = [
        ("ROOT", "Trusted Root Certification Authorities"),
        ("MY", "Personal"),
        ("CA", "Intermediate Certification Authorities"),
        ("ADDRESSBOOK", "Other People"),
        ("TrustedPublisher", "Trusted Publishers"),
        ("Disallowed", "Untrusted Certificates"),
    ];
    static LABELS: std::sync::LazyLock<[Vec<u16>; NAMES.len()]> =
        std::sync::LazyLock::new(|| NAMES.map(|(_, text)| crate::strings::to_wide_z(text)));
    for (i, (key, _)) in NAMES.iter().enumerate() {
        if oid::wide_matches(name, key.as_bytes()) {
            return LABELS[i].as_ptr();
        }
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn CryptInitOIDFunctionSet(name: LPCSTR, _flags: u32) -> *mut c_void {
    oid::init(name)
}

pub unsafe extern "win64" fn CryptEnumOIDFunction(
    encoding: u32,
    name: LPCSTR,
    key: LPCSTR,
    flags: u32,
    argument: *mut c_void,
    callback: usize,
) -> BOOL {
    oid::enumerate(encoding, name, key, flags, argument, callback)
}

pub unsafe extern "win64" fn CryptInstallOIDFunctionAddress(
    _module: *mut c_void,
    encoding: u32,
    name: LPCSTR,
    count: u32,
    entries: *const c_void,
    flags: u32,
) -> BOOL {
    oid::install(encoding, name, count, entries, flags)
}

pub unsafe extern "win64" fn CryptGetDefaultOIDDllList(
    set: *mut c_void,
    encoding: u32,
    output: LPWSTR,
    size: *mut u32,
) -> BOOL {
    oid::defaults::list(set, encoding, output, size)
}

pub unsafe extern "win64" fn CryptGetDefaultOIDFunctionAddress(
    set: *mut c_void,
    encoding: u32,
    dll: LPCWSTR,
    flags: u32,
    function: *mut *mut c_void,
    reference: *mut *mut c_void,
) -> BOOL {
    oid::defaults::address(set, encoding, dll, flags, function, reference)
}

pub unsafe extern "win64" fn CryptGetOIDFunctionAddress(
    set: *mut c_void,
    encoding: u32,
    key: LPCSTR,
    flags: u32,
    function: *mut *mut c_void,
    reference: *mut *mut c_void,
) -> BOOL {
    oid::address(set, encoding, key, flags, function, reference)
}

pub unsafe extern "win64" fn CryptFreeOIDFunctionAddress(
    reference: *mut c_void,
    flags: u32,
) -> BOOL {
    oid::release(reference, flags)
}

pub unsafe extern "win64" fn CryptGetOIDFunctionValue(
    encoding: u32,
    name: LPCSTR,
    key: LPCSTR,
    field: LPCWSTR,
    value_type: *mut u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    oid::value(encoding, name, key, field, value_type, output, size)
}

pub unsafe extern "win64" fn CryptFindOIDInfo(
    dw_key_type: u32,
    pv_key: *const c_void,
    dw_group_id: u32,
) -> *mut c_void {
    decode::crypt_find_oid_info_impl(dw_key_type, pv_key, dw_group_id)
}

pub unsafe extern "win64" fn CertStrToNameA(
    dw_cert_encoding_type: u32,
    psz_x500: LPCSTR,
    dw_str_type: u32,
    pv_reserved: *mut c_void,
    pb_encoded: *mut u8,
    pcb_encoded: *mut u32,
    ppsz_error: *mut LPCSTR,
) -> BOOL {
    decode::cert_str_to_name_a_impl(
        dw_cert_encoding_type,
        psz_x500,
        dw_str_type,
        pv_reserved,
        pb_encoded,
        pcb_encoded,
        ppsz_error,
    )
}

pub unsafe extern "win64" fn CertStrToNameW(
    dw_cert_encoding_type: u32,
    psz_x500: LPCWSTR,
    dw_str_type: u32,
    pv_reserved: *mut c_void,
    pb_encoded: *mut u8,
    pcb_encoded: *mut u32,
    ppsz_error: *mut LPCWSTR,
) -> BOOL {
    decode::cert_str_to_name_w_impl(
        dw_cert_encoding_type,
        psz_x500,
        dw_str_type,
        pv_reserved,
        pb_encoded,
        pcb_encoded,
        ppsz_error,
    )
}

pub unsafe extern "win64" fn CertNameToStrW(
    _enc: u32,
    name: *const c_void,
    _ty: u32,
    buf: *mut u16,
    cch: u32,
) -> u32 {
    store::cert_name_to_str_w_impl(name, buf, cch)
}

pub unsafe extern "win64" fn CertNameToStrA(
    _enc: u32,
    name: *const c_void,
    _ty: u32,
    buf: *mut u8,
    cch: u32,
) -> u32 {
    store::cert_name_to_str_a_impl(name, buf, cch)
}

// Wine 12.0-rc2 dlls/crypt32/{message,msg,cert,store,collectionstore}.c,
// Copyright 2002 Mike McCormack for CodeWeavers and 2004-2007 Juan Lang,
// LGPL-2.1-or-later. No verification is implied by decoding a message.
pub unsafe extern "win64" fn CryptGetMessageCertificates(
    encoding: u32,
    provider: usize,
    flags: u32,
    input: *const u8,
    len: u32,
) -> *mut c_void {
    if !guest_readable(input, len as usize) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let blob = super::wintrust::CryptDataBlob {
        cb_data: len,
        pb_data: input,
    };
    CertOpenStore(
        store::CERT_STORE_PROV_PKCS7 as *const u8,
        encoding,
        provider,
        flags,
        std::ptr::addr_of!(blob).cast(),
    )
}

pub unsafe extern "win64" fn CryptGetMessageSignerCount(
    encoding: u32,
    input: *const u8,
    len: u32,
) -> i32 {
    if !guest_readable(input, len as usize) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    let message = CryptMsgOpenToDecode(
        encoding,
        0,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if message.is_null() {
        return -1;
    }
    let mut count = -1i32;
    let mut size = 4;
    if CryptMsgUpdate(message, input, len, TRUE) != FALSE {
        CryptMsgGetParam(
            message,
            store::CMSG_SIGNER_COUNT_PARAM,
            0,
            std::ptr::addr_of_mut!(count).cast(),
            &mut size,
        );
    }
    let error = crate::teb::last_error();
    CryptMsgClose(message);
    crate::teb::set_last_error(error);
    count
}

pub unsafe extern "win64" fn CryptMsgDuplicate(message: *mut c_void) -> *mut c_void {
    store::duplicate_message(message)
}

pub unsafe extern "win64" fn CertRemoveStoreFromCollection(
    collection: *mut c_void,
    sibling: *mut c_void,
) {
    store::remove_store_from_collection(collection, sibling);
}

pub unsafe extern "win64" fn CertGetStoreProperty(
    handle: *mut c_void,
    id: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    store::store_property(handle, id, output, size)
}

pub unsafe extern "win64" fn CertSetStoreProperty(
    handle: *mut c_void,
    id: u32,
    _flags: u32,
    data: *const c_void,
) -> BOOL {
    store::set_store_property(handle, id, data)
}

pub unsafe extern "win64" fn CertEnumCertificateContextProperties(
    context: *const c_void,
    previous: u32,
) -> u32 {
    store::next_certificate_property(context, previous)
}

pub unsafe extern "win64" fn CertSetEnhancedKeyUsage(
    context: *const c_void,
    usage: *const c_void,
) -> BOOL {
    store::set_enhanced_usage(context, usage)
}

pub unsafe extern "win64" fn CertAddEnhancedKeyUsageIdentifier(
    context: *const c_void,
    oid: LPCSTR,
) -> BOOL {
    store::change_enhanced_usage(context, oid, true)
}

pub unsafe extern "win64" fn CertRemoveEnhancedKeyUsageIdentifier(
    context: *const c_void,
    oid: LPCSTR,
) -> BOOL {
    store::change_enhanced_usage(context, oid, false)
}

pub unsafe extern "win64" fn CertGetValidUsages(
    count: u32,
    contexts: *const *const c_void,
    num_oids: *mut i32,
    output: *mut LPSTR,
    size: *mut u32,
) -> BOOL {
    store::valid_usages(count, contexts, num_oids, output, size)
}

pub unsafe extern "win64" fn CryptMsgClose(h_msg: *mut c_void) -> BOOL {
    store::crypt_msg_close_impl(h_msg)
}

pub unsafe extern "win64" fn CertGetIssuerCertificateFromStore(
    h_cert_store: *mut c_void,
    p_subject_context: *const c_void,
    p_prev_issuer_context: *mut c_void,
    pdw_flags: *mut u32,
) -> *mut c_void {
    store::cert_get_issuer_certificate_from_store_impl(
        h_cert_store,
        p_subject_context,
        p_prev_issuer_context,
        pdw_flags,
    )
}

pub unsafe extern "win64" fn CertFindCertificateInStore(
    h_cert_store: *mut c_void,
    _dw_cert_encoding_type: u32,
    _dw_find_flags: u32,
    dw_find_type: u32,
    pv_find_para: *const c_void,
    p_prev_cert_context: *mut c_void,
) -> *mut c_void {
    store::cert_find_certificate_in_store_impl(
        h_cert_store,
        dw_find_type,
        pv_find_para,
        p_prev_cert_context,
    )
}

pub unsafe extern "win64" fn CertGetSubjectCertificateFromStore(
    h_cert_store: *mut c_void,
    _dw_cert_encoding_type: u32,
    p_cert_id: *const c_void,
) -> *mut c_void {
    store::cert_get_subject_certificate_from_store_impl(h_cert_store, p_cert_id)
}

pub unsafe extern "win64" fn CryptQueryObject(
    dw_object_type: u32,
    pv_object: *const c_void,
    dw_expected_content_type_flags: u32,
    dw_expected_format_type_flags: u32,
    dw_flags: u32,
    pdw_msg_and_cert_encoding_type: *mut u32,
    pdw_content_type: *mut u32,
    pdw_format_type: *mut u32,
    ph_cert_store: *mut *mut c_void,
    ph_msg: *mut *mut c_void,
    ppv_context: *mut *mut c_void,
) -> BOOL {
    if dw_flags != 0 {
        return crypt_error(E_INVALIDARG as u32);
    }
    store::crypt_query_object_impl(
        dw_object_type,
        pv_object,
        dw_expected_content_type_flags,
        dw_expected_format_type_flags,
        pdw_msg_and_cert_encoding_type,
        pdw_content_type,
        pdw_format_type,
        ph_cert_store,
        ph_msg,
        ppv_context,
    )
}

pub unsafe extern "win64" fn CryptMsgGetParam(
    h_crypt_msg: *mut c_void,
    dw_param_type: u32,
    dw_index: u32,
    pv_data: *mut c_void,
    pcb_data: *mut u32,
) -> BOOL {
    store::crypt_msg_get_param_impl(h_crypt_msg, dw_param_type, dw_index, pv_data, pcb_data)
}

// Adapted from Wine 12.0-rc2 dlls/crypt32/main.c, Copyright 2002 Mike
// McCormack for CodeWeavers, 2005 Juan Lang (LGPL-2.1-or-later). Crypt32's
// private TLS helpers deliberately share the guest kernel32 slot namespace.
pub unsafe extern "win64" fn I_CryptAllocTls() -> u32 {
    crate::kernel32::threads::TlsAlloc()
}

pub unsafe extern "win64" fn I_CryptGetTls(index: u32) -> *mut c_void {
    crate::kernel32::threads::TlsGetValue(index)
}

pub unsafe extern "win64" fn I_CryptSetTls(index: u32, value: *mut c_void) -> BOOL {
    crate::kernel32::threads::TlsSetValue(index, value)
}

pub unsafe extern "win64" fn I_CryptDetachTls(index: u32) -> *mut c_void {
    let value = I_CryptGetTls(index);
    I_CryptSetTls(index, std::ptr::null_mut());
    value
}

pub unsafe extern "win64" fn I_CryptFreeTls(index: u32, _reserved: u32) -> BOOL {
    if crate::kernel32::threads::TlsFree(index) == FALSE {
        return crypt_error(E_INVALIDARG as u32);
    }
    TRUE
}

pub unsafe extern "win64" fn I_CryptGetDefaultCryptProv(alg: u32) -> usize {
    provider::default_provider(alg)
}

pub unsafe extern "win64" fn I_CryptReadTrustedPublisherDWORDValueFromRegistry(
    name: LPCWSTR,
    value: *mut u32,
) -> BOOL {
    provider::publisher_dword(name, value)
}

pub unsafe extern "win64" fn CryptMemAlloc(cb: u32) -> *mut c_void {
    crate::heap::alloc(cb as usize, false)
}

pub unsafe extern "win64" fn CryptMemRealloc(p: *mut c_void, cb: u32) -> *mut c_void {
    if p.is_null() {
        crate::heap::alloc(cb as usize, false)
    } else {
        crate::heap::realloc(p, cb as usize, false, false)
    }
}

pub unsafe extern "win64" fn CryptMemFree(p: *mut c_void) {
    if !p.is_null() {
        crate::heap::free(p);
    }
}

pub unsafe extern "win64" fn CertVerifyTimeValidity(
    p_time_to_verify: *const c_void,
    p_cert_info: *const c_void,
) -> i32 {
    chain::cert_verify_time_validity_impl(p_time_to_verify, p_cert_info)
}

pub unsafe extern "win64" fn CertVerifySubjectCertificateContext(
    p_subject: *const c_void,
    p_issuer: *const c_void,
    pdw_flags: *mut u32,
) -> BOOL {
    chain::cert_verify_subject_certificate_context_impl(p_subject, p_issuer, pdw_flags)
}

pub unsafe extern "win64" fn CertGetCertificateContextProperty(
    p_cert_context: *const c_void,
    dw_prop_id: u32,
    pv_data: *mut c_void,
    pcb_data: *mut u32,
) -> BOOL {
    store::cert_get_certificate_context_property_impl(p_cert_context, dw_prop_id, pv_data, pcb_data)
}

pub unsafe extern "win64" fn CertSetCertificateContextProperty(
    p_cert_context: *const c_void,
    dw_prop_id: u32,
    dw_flags: u32,
    pv_data: *const c_void,
) -> BOOL {
    store::cert_set_certificate_context_property_impl(p_cert_context, dw_prop_id, dw_flags, pv_data)
}

// CRL and CTL metadata and store membership are implemented together in store/lists.rs.
pub unsafe extern "win64" fn CertEnumCRLContextProperties(
    context: *const c_void,
    previous: u32,
) -> u32 {
    lists::next_property(ListKind::Crl, context, previous)
}

pub unsafe extern "win64" fn CertGetCRLContextProperty(
    context: *const c_void,
    id: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    lists::get_property(ListKind::Crl, context, id, output, size)
}

pub unsafe extern "win64" fn CertSetCRLContextProperty(
    context: *const c_void,
    id: u32,
    flags: u32,
    data: *const c_void,
) -> BOOL {
    lists::set_property(ListKind::Crl, context, id, flags, data)
}

pub unsafe extern "win64" fn CertEnumCTLContextProperties(
    context: *const c_void,
    previous: u32,
) -> u32 {
    lists::next_property(ListKind::Ctl, context, previous)
}

pub unsafe extern "win64" fn CertGetCTLContextProperty(
    context: *const c_void,
    id: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    lists::get_property(ListKind::Ctl, context, id, output, size)
}

pub unsafe extern "win64" fn CertSetCTLContextProperty(
    context: *const c_void,
    id: u32,
    flags: u32,
    data: *const c_void,
) -> BOOL {
    lists::set_property(ListKind::Ctl, context, id, flags, data)
}

pub unsafe extern "win64" fn CertAddCRLContextToStore(
    store: *mut c_void,
    context: *const c_void,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    lists::add_context(ListKind::Crl, store, context, disposition, output)
}

pub unsafe extern "win64" fn CertAddCTLContextToStore(
    store: *mut c_void,
    context: *const c_void,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    lists::add_context(ListKind::Ctl, store, context, disposition, output)
}

pub unsafe extern "win64" fn CertAddEncodedCRLToStore(
    store: *mut c_void,
    encoding: u32,
    encoded: *const u8,
    len: u32,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    lists::add_encoded(ListKind::Crl, store, encoding, encoded, len, disposition, output)
}

pub unsafe extern "win64" fn CertAddEncodedCTLToStore(
    store: *mut c_void,
    encoding: u32,
    encoded: *const u8,
    len: u32,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    lists::add_encoded(ListKind::Ctl, store, encoding, encoded, len, disposition, output)
}

pub unsafe extern "win64" fn CertDeleteCRLFromStore(context: *const c_void) -> BOOL {
    lists::delete(ListKind::Crl, context)
}

pub unsafe extern "win64" fn CertDeleteCTLFromStore(context: *const c_void) -> BOOL {
    lists::delete(ListKind::Ctl, context)
}

pub unsafe extern "win64" fn CertEnumCRLsInStore(
    store: *mut c_void,
    previous: *const c_void,
) -> *mut c_void {
    lists::find(ListKind::Crl, store, 0, 0, std::ptr::null(), previous)
}

pub unsafe extern "win64" fn CertEnumCTLsInStore(
    store: *mut c_void,
    previous: *const c_void,
) -> *mut c_void {
    lists::find(ListKind::Ctl, store, 0, 0, std::ptr::null(), previous)
}

pub unsafe extern "win64" fn CertFindCRLInStore(
    store: *mut c_void,
    _encoding: u32,
    flags: u32,
    find_type: u32,
    param: *const c_void,
    previous: *const c_void,
) -> *mut c_void {
    lists::find(ListKind::Crl, store, flags, find_type, param, previous)
}

pub unsafe extern "win64" fn CertFindCTLInStore(
    store: *mut c_void,
    _encoding: u32,
    flags: u32,
    find_type: u32,
    param: *const c_void,
    previous: *const c_void,
) -> *mut c_void {
    lists::find(ListKind::Ctl, store, flags, find_type, param, previous)
}

pub unsafe extern "win64" fn CertFindSubjectInCTL(
    _encoding: u32,
    subject_type: u32,
    subject: *const c_void,
    ctl: *const c_void,
    flags: u32,
) -> *mut c_void {
    store::ctl::find_subject(subject_type, subject, ctl, flags)
}

pub unsafe extern "win64" fn CertFindCertificateInCRL(
    cert: *const c_void,
    crl: *const c_void,
    flags: u32,
    reserved: *const c_void,
    output: *mut *mut c_void,
) -> BOOL {
    lists::find_certificate(cert, crl, flags, reserved, output)
}

pub unsafe extern "win64" fn CertIsValidCRLForCertificate(
    cert: *const c_void,
    crl: *const c_void,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    lists::crl::compatible(cert, crl, flags, reserved)
}

pub unsafe extern "win64" fn CertGetCRLFromStore(
    store: *mut c_void,
    issuer: *const c_void,
    previous: *const c_void,
    flags: *mut u32,
) -> *mut c_void {
    lists::crl::get(store, issuer, previous, flags)
}

pub unsafe extern "win64" fn CertCreateCRLContext(
    dw_cert_encoding_type: u32,
    pb_crl_encoded: *const u8,
    cb_crl_encoded: u32,
) -> *mut c_void {
    store::cert_create_crl_context_impl(dw_cert_encoding_type, pb_crl_encoded, cb_crl_encoded)
}

pub unsafe extern "win64" fn CertDuplicateCRLContext(ctx: *const c_void) -> *mut c_void {
    store::cert_duplicate_crl_context_impl(ctx)
}

pub unsafe extern "win64" fn CertFreeCRLContext(ctx: *mut c_void) -> BOOL {
    store::cert_free_crl_context_impl(ctx)
}

pub unsafe extern "win64" fn CertCreateCTLContext(
    dw_msg_and_cert_encoding_type: u32,
    pb_ctl_encoded: *const u8,
    cb_ctl_encoded: u32,
) -> *mut c_void {
    store::cert_create_ctl_context_impl(dw_msg_and_cert_encoding_type, pb_ctl_encoded, cb_ctl_encoded)
}

pub unsafe extern "win64" fn CertDuplicateCTLContext(ctx: *const c_void) -> *mut c_void {
    store::cert_duplicate_ctl_context_impl(ctx)
}

pub unsafe extern "win64" fn CertFreeCTLContext(ctx: *mut c_void) -> BOOL {
    store::cert_free_ctl_context_impl(ctx)
}

// Local Data and DigestedData messages use PKCS#7's fixed data OID.
// Like Wine 12.0-rc2 dlls/crypt32/msg.c, these two message types ignore
// the caller's inner object ID. No signing or key provider is selected.
pub unsafe extern "win64" fn CryptMsgOpenToEncode(
    encoding: u32,
    flags: u32,
    message_type: u32,
    info: *const c_void,
    _inner_oid: LPCSTR,
    stream: *const c_void,
) -> *mut c_void {
    pkcs::data::open(encoding, flags, message_type, info, stream)
}

pub unsafe extern "win64" fn CryptMsgCalculateEncodedLength(
    encoding: u32,
    flags: u32,
    message_type: u32,
    info: *const c_void,
    inner_oid: LPCSTR,
    data_length: u32,
) -> u32 {
    pkcs::data::length(encoding, flags, message_type, info, inner_oid, data_length)
}

pub unsafe extern "win64" fn CryptMsgControl(
    message: *mut c_void,
    _flags: u32,
    control_type: u32,
    _parameters: *const c_void,
) -> BOOL {
    pkcs::data::control(message, control_type)
}

// Only Data and DigestedData are recognized here. They consume neither
// the decryption settings nor the signature-verification settings.
pub unsafe extern "win64" fn CryptDecodeMessage(
    allowed: u32,
    _decryption: *const c_void,
    _verification: *const c_void,
    index: u32,
    encoded: *const u8,
    encoded_len: u32,
    previous: u32,
    message_type: *mut u32,
    inner_type: *mut u32,
    content: *mut u8,
    content_len: *mut u32,
    exchange: *mut *const c_void,
    signer: *mut *const c_void,
) -> BOOL {
    pkcs::data::decode_message(
        allowed, index, encoded, encoded_len, previous, message_type, inner_type,
        content, content_len, exchange, signer,
    )
}

pub unsafe extern "win64" fn CryptHashMessage(
    parameters: *const c_void,
    detached: BOOL,
    count: u32,
    slices: *const *const u8,
    lengths: *const u32,
    encoded: *mut u8,
    encoded_len: *mut u32,
    digest: *mut u8,
    digest_len: *mut u32,
) -> BOOL {
    pkcs::data::hash(
        parameters, detached, count, slices, lengths, encoded, encoded_len, digest, digest_len,
    )
}

pub unsafe extern "win64" fn CryptVerifyMessageHash(
    parameters: *const c_void,
    encoded: *const u8,
    encoded_len: u32,
    content: *mut u8,
    content_len: *mut u32,
    digest: *mut u8,
    digest_len: *mut u32,
) -> BOOL {
    pkcs::data::verify(
        parameters, encoded, encoded_len, None, content, content_len, digest, digest_len,
    )
}

pub unsafe extern "win64" fn CryptVerifyDetachedMessageHash(
    parameters: *const c_void,
    encoded: *const u8,
    encoded_len: u32,
    count: u32,
    slices: *const *const u8,
    lengths: *const u32,
    digest: *mut u8,
    digest_len: *mut u32,
) -> BOOL {
    pkcs::data::verify(
        parameters, encoded, encoded_len, Some((count, slices, lengths)),
        std::ptr::null_mut(), std::ptr::null_mut(), digest, digest_len,
    )
}

pub unsafe extern "win64" fn CryptMsgOpenToDecode(
    dw_msg_encoding_type: u32,
    dw_flags: u32,
    dw_msg_type: u32,
    h_crypt_prov: usize,
    p_recipient_info: *mut c_void,
    p_stream_info: *mut c_void,
) -> *mut c_void {
    pkcs::crypt_msg_open_to_decode_impl(
        dw_msg_encoding_type,
        dw_flags,
        dw_msg_type,
        h_crypt_prov,
        p_recipient_info,
        p_stream_info,
    )
}

pub unsafe extern "win64" fn CryptMsgUpdate(
    h_crypt_msg: *mut c_void,
    pb_data: *const u8,
    cb_data: u32,
    f_final: BOOL,
) -> BOOL {
    pkcs::crypt_msg_update_impl(h_crypt_msg, pb_data, cb_data, f_final)
}

pub unsafe extern "win64" fn CryptVerifyMessageSignature(
    p_verify_para: *const c_void,
    dw_signer_index: u32,
    pb_signed_blob: *const u8,
    cb_signed_blob: u32,
    pb_decoded: *mut u8,
    pcb_decoded: *mut u32,
    pp_signer_cert: *mut *mut c_void,
) -> BOOL {
    pkcs::crypt_verify_message_signature_impl(
        p_verify_para,
        dw_signer_index,
        pb_signed_blob,
        cb_signed_blob,
        pb_decoded,
        pcb_decoded,
        pp_signer_cert,
    )
}

pub(super) fn sip_readable_file(
    handle: HANDLE,
) -> Result<Arc<crate::kernel32::file::FileObj>, u32> {
    sip::readable_file(handle)
}

pub(super) unsafe fn sip_is_catalog(handle: HANDLE, name: LPCWSTR) -> Result<bool, u32> {
    sip::identify(handle, name).map(|subject| subject == sip::Subject::Catalog)
}

// The Crypt32 dispatcher and WinTrust's public provider share the three
// local, built-in SIP subject types. No provider DLL is activated.
pub unsafe extern "win64" fn CryptSIPGetSignedDataMsg(
    subject: *const c_void,
    encoding: *mut u32,
    index: u32,
    size: *mut u32,
    data: *mut u8,
) -> BOOL {
    sip::message::get(subject, encoding, index, size, data)
}

pub unsafe extern "win64" fn CryptSIPRetrieveSubjectGuid(
    name: LPCWSTR,
    handle: HANDLE,
    output: *mut GUID,
) -> BOOL {
    sip::retrieve(name, handle, output, false)
}

pub unsafe extern "win64" fn CryptSIPRetrieveSubjectGuidForCatalogFile(
    name: LPCWSTR,
    handle: HANDLE,
    output: *mut GUID,
) -> BOOL {
    sip::retrieve(name, handle, output, true)
}

pub unsafe extern "win64" fn PFXIsPFXBlob(blob: *const c_void) -> BOOL {
    headers::pfx(blob)
}

pub unsafe extern "win64" fn PFXImportCertStore(
    p_pfx: *const c_void,
    sz_password: LPCWSTR,
    dw_flags: u32,
) -> *mut c_void {
    pkcs::pfx_import_cert_store_impl(p_pfx, sz_password, dw_flags)
}

pub unsafe extern "win64" fn CertGetNameStringW(
    ctx: *mut c_void,
    ty: u32,
    flags: u32,
    para: *mut c_void,
    buf: *mut u16,
    cch: u32,
) -> u32 {
    store::cert_get_name_string_w_impl(ctx, ty, flags, para, buf, cch)
}

pub unsafe extern "win64" fn CertGetNameStringA(
    ctx: *mut c_void,
    ty: u32,
    flags: u32,
    para: *mut c_void,
    buf: *mut u8,
    cch: u32,
) -> u32 {
    store::cert_get_name_string_a_impl(ctx, ty, flags, para, buf, cch)
}

pub unsafe extern "win64" fn CryptStringToBinaryA(
    psz_string: LPCSTR,
    cch_string: u32,
    dw_flags: u32,
    pb_binary: *mut u8,
    pcb_binary: *mut u32,
    pdw_skip: *mut u32,
    pdw_flags: *mut u32,
) -> BOOL {
    asn1::crypt_string_to_binary_a_impl(
        psz_string,
        cch_string,
        dw_flags,
        pb_binary,
        pcb_binary,
        pdw_skip,
        pdw_flags,
    )
}

pub unsafe extern "win64" fn CryptStringToBinaryW(
    psz_string: LPCWSTR,
    cch_string: u32,
    dw_flags: u32,
    pb_binary: *mut u8,
    pcb_binary: *mut u32,
    pdw_skip: *mut u32,
    pdw_flags: *mut u32,
) -> BOOL {
    asn1::crypt_string_to_binary_w_impl(
        psz_string,
        cch_string,
        dw_flags,
        pb_binary,
        pcb_binary,
        pdw_skip,
        pdw_flags,
    )
}

pub unsafe extern "win64" fn CryptBinaryToStringA(
    pb_binary: *const u8,
    cb_binary: u32,
    dw_flags: u32,
    psz_string: LPSTR,
    pcch_string: *mut u32,
) -> BOOL {
    asn1::crypt_binary_to_string_a_impl(pb_binary, cb_binary, dw_flags, psz_string, pcch_string)
}

pub unsafe extern "win64" fn CryptBinaryToStringW(
    pb_binary: *const u8,
    cb_binary: u32,
    dw_flags: u32,
    psz_string: LPWSTR,
    pcch_string: *mut u32,
) -> BOOL {
    asn1::crypt_binary_to_string_w_impl(pb_binary, cb_binary, dw_flags, psz_string, pcch_string)
}

pub unsafe extern "win64" fn CertCompareIntegerBlob(
    p_int1: *const c_void,
    p_int2: *const c_void,
) -> BOOL {
    asn1::cert_compare_integer_blob_impl(p_int1, p_int2)
}

pub unsafe extern "win64" fn CertCompareCertificateName(
    dw_cert_encoding_type: u32,
    p_cert_name1: *const c_void,
    p_cert_name2: *const c_void,
) -> BOOL {
    asn1::cert_compare_certificate_name_impl(dw_cert_encoding_type, p_cert_name1, p_cert_name2)
}

// Certificate identity, validity and attribute lookups adapted from Wine
// 12.0-rc2 dlls/crypt32/{cert,crl}.c, Copyright 2004-2006 Juan Lang,
// LGPL-2.1-or-later. The returned pointers always refer to the caller's data.
pub unsafe extern "win64" fn CertCompareCertificate(
    encoding: u32, first: *const c_void, second: *const c_void,
) -> BOOL {
    use super::wintrust::CertInfo;
    if first.is_null() || second.is_null() {
        return FALSE;
    }
    let a = first.cast::<CertInfo>();
    let b = second.cast::<CertInfo>();
    if CertCompareCertificateName(
        encoding,
        std::ptr::addr_of!((*a).issuer).cast(),
        std::ptr::addr_of!((*b).issuer).cast(),
    ) == FALSE {
        return FALSE;
    }
    CertCompareIntegerBlob(
        std::ptr::addr_of!((*a).serial_number).cast(),
        std::ptr::addr_of!((*b).serial_number).cast(),
    )
}

pub unsafe extern "win64" fn CertVerifyValidityNesting(
    subject: *const c_void, issuer: *const c_void,
) -> BOOL {
    if subject.is_null() || issuer.is_null() {
        return FALSE;
    }
    let subject = subject.cast::<super::wintrust::CertInfo>();
    let start = std::ptr::addr_of!((*subject).not_before).cast();
    let end = std::ptr::addr_of!((*subject).not_after).cast();
    BOOL::from(CertVerifyTimeValidity(start, issuer) == 0 && CertVerifyTimeValidity(end, issuer) == 0)
}

pub unsafe extern "win64" fn CertVerifyCRLTimeValidity(
    time: *const c_void, crl: *const c_void,
) -> i32 {
    if crl.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    // Win64 CRL_INFO begins with dwVersion, SignatureAlgorithm and Issuer.
    // FILETIME ThisUpdate and NextUpdate are consecutive at offsets 48 and 56.
    chain::validity_at(time, crl.byte_add(48).cast())
}

pub unsafe extern "win64" fn CertFindAttribute(
    oid: LPCSTR, count: u32, attributes: *mut c_void,
) -> *mut c_void {
    // CRYPT_ATTRIBUTE has a pointer, DWORD, padding and a value-array pointer.
    asn1::find_oid_entry(oid, count, attributes, 24)
}

pub unsafe extern "win64" fn CertIsRDNAttrsInCertificateName(
    encoding: u32,
    flags: u32,
    name: *const c_void,
    rdn: *const c_void,
) -> BOOL {
    rdn::contains(encoding, flags, name, rdn)
}

pub unsafe extern "win64" fn CertFindRDNAttr(
    oid: LPCSTR, name: *const c_void,
) -> *mut c_void {
    if oid.is_null() || !guest_readable(name.cast::<asn1::CertNameInfo>(), 1) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let name = name.cast::<asn1::CertNameInfo>().read_unaligned();
    if !guest_readable(name.rg_rdn, name.c_rdn as usize) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if !name.rg_rdn.is_null() {
        for i in 0..name.c_rdn as usize {
            let rdn = name.rg_rdn.add(i).read_unaligned();
            let entry = asn1::find_oid_entry(
                oid, rdn.c_rdn_attr, rdn.rg_rdn_attr.cast_mut().cast(),
                size_of::<asn1::CertRdnAttr>(),
            );
            if !entry.is_null() {
                return entry;
            }
        }
    }
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CertComparePublicKeyInfo(
    encoding: u32, first: *const c_void, second: *const c_void,
) -> BOOL {
    decode::compare_public_key_info(encoding, first, second)
}

pub unsafe extern "win64" fn CertGetPublicKeyLength(
    encoding: u32, public_key: *const c_void,
) -> u32 {
    match decode::public_key_length(encoding, public_key) {
        Ok(bits) => bits,
        Err(code) => {
            crate::teb::set_last_error(code);
            0
        }
    }
}

pub unsafe extern "win64" fn CertFindExtension(
    psz_obj_id: LPCSTR,
    c_extensions: u32,
    rg_extensions: *mut c_void,
) -> *mut c_void {
    asn1::cert_find_extension_impl(psz_obj_id, c_extensions, rg_extensions)
}

// Only a same-process key is available here. Do not map requests for a
// machine or logon key to process scope, or derive one from public IDs.
fn valid_protected_memory(data: *mut c_void, len: u32, flags: u32) -> bool {
    if data.is_null()
        || len == 0
        || len % 16 != 0
        || flags > 2
        || crate::kernel32::memory::inaccessible(data as usize, len as usize, false).is_some()
        || crate::kernel32::memory::inaccessible(data as usize, len as usize, true).is_some()
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    if flags != 0 {
        log::warn!("Crypt32: scope {flags} requires an unavailable shared guest key");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return false;
    }
    true
}

pub unsafe extern "win64" fn CryptProtectMemory(data: *mut c_void, len: u32, flags: u32) -> BOOL {
    if !valid_protected_memory(data, len, flags) {
        return FALSE;
    }
    super::dpapi::CryptProtectMemory(data, len, flags)
}

pub unsafe extern "win64" fn CryptUnprotectMemory(data: *mut c_void, len: u32, flags: u32) -> BOOL {
    if !valid_protected_memory(data, len, flags) {
        return FALSE;
    }
    super::dpapi::CryptUnprotectMemory(data, len, flags)
}

pub unsafe extern "win64" fn CryptProtectData(
    p_data_in: *const c_void,
    sz_data_descr: LPCWSTR,
    p_optional_entropy: *const c_void,
    pv_reserved: *mut c_void,
    p_prompt_struct: *const c_void,
    dw_flags: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    asn1::crypt_protect_data_impl(
        p_data_in,
        sz_data_descr,
        p_optional_entropy,
        pv_reserved,
        p_prompt_struct,
        dw_flags,
        p_data_out,
    )
}

pub unsafe extern "win64" fn CryptUnprotectData(
    p_data_in: *const c_void,
    ppsz_data_descr: *mut LPWSTR,
    p_optional_entropy: *const c_void,
    pv_reserved: *mut c_void,
    p_prompt_struct: *const c_void,
    dw_flags: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    asn1::crypt_unprotect_data_impl(
        p_data_in,
        ppsz_data_descr,
        p_optional_entropy,
        pv_reserved,
        p_prompt_struct,
        dw_flags,
        p_data_out,
    )
}

#[cfg(test)]
pub(crate) mod tests;
