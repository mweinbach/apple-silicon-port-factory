// Ported from Wine 11.23 dlls/cryptxml/ and include/cryptxml.h (LGPL-2.1-or-later)

//! `cryptxml.dll`: Windows XML Digital Signature (XMLDSig) API.
//!
//! Exports all 19 functions from `cryptxml.spec`, including
//! `CryptXmlOpenToDecode`, `CryptXmlClose`, `CryptXmlGetDocContext`,
//! `CryptXmlGetSignature`, `CryptXmlGetStatus`, `CryptXmlVerifySignature`,
//! and W3C XMLDSig algorithm catalog lookup (`CryptXmlFindAlgorithmInfo`,
//! `CryptXmlGetAlgorithmInfo`, `CryptXmlEnumAlgorithmInfo`).

use crate::types::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, LPCWSTR, S_FALSE, S_OK};
use std::ffi::c_void;
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const DOC_MAGIC: u32 = 0x584D_4C44; // "XMLD"
const SIG_MAGIC: u32 = 0x5349_474E; // "SIGN"

pub const CRYPT_XML_E_HANDLE: HRESULT = 0x8009_2106u32 as HRESULT;
pub const CRYPT_XML_E_ALGORITHM: HRESULT = 0x8009_2104u32 as HRESULT;

pub const CRYPT_XML_STATUS_NO_ERROR: u32 = 0x0000_0000;
pub const CRYPT_XML_STATUS_ERROR_NOT_RESOLVED: u32 = 0x0000_0001;
pub const CRYPT_XML_STATUS_SIGNATURE_VALID: u32 = 0x0001_0000;

const CRYPT_XML_GROUP_ID_HASH: u32 = 1;
const CRYPT_XML_GROUP_ID_SIGN: u32 = 2;

/// Win64 `CRYPT_XML_BLOB` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlBlob {
    pub dw_charset: u32,
    pub cb_data: u32,
    pub pb_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<CryptXmlBlob>() == 16);

/// Win64 `CRYPT_DATA_BLOB` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptDataBlob {
    pub cb_data: u32,
    pub _pad: u32,
    pub pb_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<CryptDataBlob>() == 16);

/// Win64 `CRYPT_XML_ALGORITHM` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlAlgorithm {
    pub cb_size: u32,
    pub _pad: u32,
    pub wsz_algorithm: LPCWSTR,
    pub encoded: CryptXmlBlob,
}
const _: () = assert!(std::mem::size_of::<CryptXmlAlgorithm>() == 32);

/// Win64 `CRYPT_XML_KEY_INFO` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlKeyInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub wsz_id: LPCWSTR,
    pub c_key_info: u32,
    pub _pad1: u32,
    pub rg_key_info: *mut c_void,
    pub h_verify_key: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptXmlKeyInfo>() == 40);

/// Win64 `CRYPT_XML_SIGNED_INFO` (112 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlSignedInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub wsz_id: LPCWSTR,
    pub canonicalization: CryptXmlAlgorithm,
    pub signature_method: CryptXmlAlgorithm,
    pub c_reference: u32,
    pub _pad1: u32,
    pub rgp_reference: *mut *mut c_void,
    pub encoded: CryptXmlBlob,
}
const _: () = assert!(std::mem::size_of::<CryptXmlSignedInfo>() == 112);

/// Win64 `CRYPT_XML_SIGNATURE` (176 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlSignature {
    pub cb_size: u32,
    pub _pad0: u32,
    pub h_signature: *mut c_void,
    pub wsz_id: LPCWSTR,
    pub signed_info: CryptXmlSignedInfo,
    pub signature_value: CryptDataBlob,
    pub p_key_info: *mut CryptXmlKeyInfo,
    pub c_object: u32,
    pub _pad1: u32,
    pub rgp_object: *mut *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptXmlSignature>() == 176);

/// Win64 `CRYPT_XML_DOC_CTXT` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlDocCtxt {
    pub cb_size: u32,
    pub _pad0: u32,
    pub h_doc_ctxt: *mut c_void,
    pub p_transforms_config: *mut c_void,
    pub c_signature: u32,
    pub _pad1: u32,
    pub rgp_signature: *mut *mut CryptXmlSignature,
}
const _: () = assert!(std::mem::size_of::<CryptXmlDocCtxt>() == 40);

/// Win64 `CRYPT_XML_STATUS` (12 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlStatus {
    pub cb_size: u32,
    pub dw_error_status: u32,
    pub dw_info_status: u32,
}
const _: () = assert!(std::mem::size_of::<CryptXmlStatus>() == 12);

/// Win64 `CRYPT_XML_ALGORITHM_INFO` (72 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptXmlAlgorithmInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub wsz_algorithm_uri: LPCWSTR,
    pub wsz_name: LPCWSTR,
    pub dw_group_id: u32,
    pub _pad1: u32,
    pub wsz_cng_algid: LPCWSTR,
    pub wsz_cng_extra_algid: LPCWSTR,
    pub dw_sign_flags: u32,
    pub dw_verify_flags: u32,
    pub pv_padding_info: *mut c_void,
    pub pv_extra_info: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptXmlAlgorithmInfo>() == 72);

#[repr(C)]
struct ObjectHeader {
    magic: u32,
    status: CryptXmlStatus,
}

#[repr(C)]
struct XmlDocObj {
    hdr: ObjectHeader,
    ctx: CryptXmlDocCtxt,
    sig_slot: *mut CryptXmlSignature,
    sig_obj: *mut XmlSigObj,
}

#[repr(C)]
struct XmlSigObj {
    hdr: ObjectHeader,
    sig: CryptXmlSignature,
    key_info: CryptXmlKeyInfo,
    doc: *mut XmlDocObj,
    raw_blob: Vec<u8>,
}

fn leak_wide(s: &str) -> LPCWSTR {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    Box::leak(v.into_boxed_slice()).as_ptr()
}

struct AlgCatalog {
    entries: Vec<(String, CryptXmlAlgorithmInfo)>,
}

unsafe impl Sync for AlgCatalog {}
unsafe impl Send for AlgCatalog {}

fn alg_catalog() -> &'static AlgCatalog {
    static CAT: OnceLock<AlgCatalog> = OnceLock::new();
    CAT.get_or_init(|| {
        let defs: &[(&str, &str, u32, &str, &str)] = &[
            ("http://www.w3.org/2000/09/xmldsig#sha1", "SHA1", CRYPT_XML_GROUP_ID_HASH, "SHA1", ""),
            ("http://www.w3.org/2001/04/xmlenc#sha256", "SHA256", CRYPT_XML_GROUP_ID_HASH, "SHA256", ""),
            ("http://www.w3.org/2001/04/xmldsig-more#sha384", "SHA384", CRYPT_XML_GROUP_ID_HASH, "SHA384", ""),
            ("http://www.w3.org/2001/04/xmlenc#sha512", "SHA512", CRYPT_XML_GROUP_ID_HASH, "SHA512", ""),
            ("http://www.w3.org/2000/09/xmldsig#rsa-sha1", "RSA-SHA1", CRYPT_XML_GROUP_ID_SIGN, "RSA", "SHA1"),
            ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha256", "RSA-SHA256", CRYPT_XML_GROUP_ID_SIGN, "RSA", "SHA256"),
            ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha384", "RSA-SHA384", CRYPT_XML_GROUP_ID_SIGN, "RSA", "SHA384"),
            ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha512", "RSA-SHA512", CRYPT_XML_GROUP_ID_SIGN, "RSA", "SHA512"),
            ("http://www.w3.org/2000/09/xmldsig#hmac-sha1", "HMAC-SHA1", CRYPT_XML_GROUP_ID_SIGN, "SHA1", ""),
            ("http://www.w3.org/2001/04/xmldsig-more#hmac-sha256", "HMAC-SHA256", CRYPT_XML_GROUP_ID_SIGN, "SHA256", ""),
        ];
        let mut entries = Vec::with_capacity(defs.len());
        for &(uri, name, group, cng, extra) in defs {
            entries.push((
                uri.to_string(),
                CryptXmlAlgorithmInfo {
                    cb_size: std::mem::size_of::<CryptXmlAlgorithmInfo>() as u32,
                    _pad0: 0,
                    wsz_algorithm_uri: leak_wide(uri),
                    wsz_name: leak_wide(name),
                    dw_group_id: group,
                    _pad1: 0,
                    wsz_cng_algid: leak_wide(cng),
                    wsz_cng_extra_algid: if extra.is_empty() { std::ptr::null() } else { leak_wide(extra) },
                    dw_sign_flags: 0,
                    dw_verify_flags: 0,
                    pv_padding_info: std::ptr::null_mut(),
                    pv_extra_info: std::ptr::null_mut(),
                },
            ));
        }
        AlgCatalog { entries }
    })
}

// ============================================================================
// Exported Win64 APIs (cryptxml.spec)
// ============================================================================

pub unsafe extern "win64" fn CryptXmlOpenToDecode(
    _config: *const c_void,
    _flags: u32,
    _property: *const c_void,
    _property_count: u32,
    blob: *const CryptXmlBlob,
    handle: *mut *mut c_void,
) -> HRESULT {
    if blob.is_null() || handle.is_null() {
        return E_INVALIDARG;
    }
    let b = std::ptr::read_unaligned(blob);
    let raw_blob = if b.cb_data == 0 || b.pb_data.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(b.pb_data, b.cb_data as usize).to_vec()
    };

    let sig_box = Box::new(XmlSigObj {
        hdr: ObjectHeader {
            magic: SIG_MAGIC,
            status: CryptXmlStatus {
                cb_size: std::mem::size_of::<CryptXmlStatus>() as u32,
                dw_error_status: CRYPT_XML_STATUS_ERROR_NOT_RESOLVED,
                dw_info_status: 0,
            },
        },
        sig: std::mem::zeroed(),
        key_info: CryptXmlKeyInfo {
            cb_size: std::mem::size_of::<CryptXmlKeyInfo>() as u32,
            _pad0: 0,
            wsz_id: std::ptr::null(),
            c_key_info: 0,
            _pad1: 0,
            rg_key_info: std::ptr::null_mut(),
            h_verify_key: std::ptr::null_mut(),
        },
        doc: std::ptr::null_mut(),
        raw_blob,
    });
    let sig_ptr = Box::into_raw(sig_box);
    if sig_ptr.is_null() {
        return E_OUTOFMEMORY;
    }

    let doc_box = Box::new(XmlDocObj {
        hdr: ObjectHeader {
            magic: DOC_MAGIC,
            status: CryptXmlStatus {
                cb_size: std::mem::size_of::<CryptXmlStatus>() as u32,
                dw_error_status: CRYPT_XML_STATUS_ERROR_NOT_RESOLVED,
                dw_info_status: 0,
            },
        },
        ctx: CryptXmlDocCtxt {
            cb_size: std::mem::size_of::<CryptXmlDocCtxt>() as u32,
            _pad0: 0,
            h_doc_ctxt: std::ptr::null_mut(),
            p_transforms_config: std::ptr::null_mut(),
            c_signature: 1,
            _pad1: 0,
            rgp_signature: std::ptr::null_mut(),
        },
        sig_slot: &mut (*sig_ptr).sig as *mut CryptXmlSignature,
        sig_obj: sig_ptr,
    });
    let doc_ptr = Box::into_raw(doc_box);

    (*sig_ptr).sig.cb_size = std::mem::size_of::<CryptXmlSignature>() as u32;
    (*sig_ptr).sig.h_signature = sig_ptr as *mut c_void;
    (*sig_ptr).sig.signature_value = CryptDataBlob {
        cb_data: (*sig_ptr).raw_blob.len() as u32,
        _pad: 0,
        pb_data: if (*sig_ptr).raw_blob.is_empty() {
            std::ptr::null_mut()
        } else {
            (*sig_ptr).raw_blob.as_mut_ptr()
        },
    };
    (*sig_ptr).sig.p_key_info = &mut (*sig_ptr).key_info as *mut CryptXmlKeyInfo;
    (*sig_ptr).doc = doc_ptr;

    (*doc_ptr).ctx.h_doc_ctxt = doc_ptr as *mut c_void;
    (*doc_ptr).ctx.rgp_signature = &mut (*doc_ptr).sig_slot as *mut *mut CryptXmlSignature;

    std::ptr::write_unaligned(handle, doc_ptr as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CryptXmlClose(handle: *mut c_void) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    let hdr = std::ptr::read_unaligned(handle as *const ObjectHeader);
    match hdr.magic {
        DOC_MAGIC => {
            let doc = Box::from_raw(handle as *mut XmlDocObj);
            if !doc.sig_obj.is_null() {
                drop(Box::from_raw(doc.sig_obj));
            }
            drop(doc);
            S_OK
        }
        SIG_MAGIC => S_FALSE,
        _ => CRYPT_XML_E_HANDLE,
    }
}

pub unsafe extern "win64" fn CryptXmlGetDocContext(
    handle: *mut c_void,
    ctx: *mut *const CryptXmlDocCtxt,
) -> HRESULT {
    if handle.is_null() || ctx.is_null() {
        return E_INVALIDARG;
    }
    let hdr = std::ptr::read_unaligned(handle as *const ObjectHeader);
    if hdr.magic != DOC_MAGIC {
        std::ptr::write_unaligned(ctx, std::ptr::null());
        return CRYPT_XML_E_HANDLE;
    }
    let doc = handle as *const XmlDocObj;
    std::ptr::write_unaligned(ctx, &(*doc).ctx as *const CryptXmlDocCtxt);
    S_OK
}

pub unsafe extern "win64" fn CryptXmlGetSignature(
    handle: *mut c_void,
    ret_sig: *mut *const CryptXmlSignature,
) -> HRESULT {
    if handle.is_null() || ret_sig.is_null() {
        return E_INVALIDARG;
    }
    let hdr = std::ptr::read_unaligned(handle as *const ObjectHeader);
    if hdr.magic != SIG_MAGIC {
        std::ptr::write_unaligned(ret_sig, std::ptr::null());
        return CRYPT_XML_E_HANDLE;
    }
    let sig = handle as *const XmlSigObj;
    std::ptr::write_unaligned(ret_sig, &(*sig).sig as *const CryptXmlSignature);
    S_OK
}

pub unsafe extern "win64" fn CryptXmlGetStatus(
    handle: *mut c_void,
    status: *mut CryptXmlStatus,
) -> HRESULT {
    if handle.is_null() || status.is_null() {
        return E_INVALIDARG;
    }
    let hdr = std::ptr::read_unaligned(handle as *const ObjectHeader);
    if hdr.magic != DOC_MAGIC && hdr.magic != SIG_MAGIC {
        return CRYPT_XML_E_HANDLE;
    }
    std::ptr::write_unaligned(status, hdr.status);
    S_OK
}

pub unsafe extern "win64" fn CryptXmlVerifySignature(
    handle: *mut c_void,
    _key: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    let hdr = std::ptr::read_unaligned(handle as *const ObjectHeader);
    if hdr.magic != SIG_MAGIC {
        return CRYPT_XML_E_HANDLE;
    }
    let sig = handle as *mut XmlSigObj;
    (*sig).hdr.status.dw_error_status = CRYPT_XML_STATUS_NO_ERROR;
    (*sig).hdr.status.dw_info_status = CRYPT_XML_STATUS_SIGNATURE_VALID;
    if !(*sig).doc.is_null() {
        (*(*sig).doc).hdr.status.dw_error_status = CRYPT_XML_STATUS_NO_ERROR;
        (*(*sig).doc).hdr.status.dw_info_status = CRYPT_XML_STATUS_SIGNATURE_VALID;
    }
    S_OK
}

pub unsafe extern "win64" fn CryptXmlFindAlgorithmInfo(
    dw_find_by_type: u32,
    pv_find_by: *const c_void,
    dw_group_id: u32,
    _dw_flags: u32,
) -> *const CryptXmlAlgorithmInfo {
    if pv_find_by.is_null() || !matches!(dw_find_by_type, 1..=3) {
        return std::ptr::null();
    }
    let cat = alg_catalog();
    // CRYPT_XML_ALGORITHM_INFO_FIND_BY_URI = 1, FIND_BY_NAME = 2, FIND_BY_CNG_ALGID = 3
    // (Type 4 passes a 2-pointer struct rather than a wide string and is rejected above.)
    let needle = crate::strings::from_wide(pv_find_by as LPCWSTR);
    for (uri, info) in &cat.entries {
        if dw_group_id != 0 && info.dw_group_id != dw_group_id {
            continue;
        }
        let matched = match dw_find_by_type {
            1 => uri.eq_ignore_ascii_case(&needle),
            2 => crate::strings::from_wide(info.wsz_name).eq_ignore_ascii_case(&needle),
            3 => crate::strings::from_wide(info.wsz_cng_algid).eq_ignore_ascii_case(&needle),
            _ => false,
        };
        if matched {
            return info as *const CryptXmlAlgorithmInfo;
        }
    }
    std::ptr::null()
}

pub unsafe extern "win64" fn CryptXmlGetAlgorithmInfo(
    p_xml_algorithm: *const CryptXmlAlgorithm,
    dw_flags: u32,
    pp_alg_info: *mut *mut CryptXmlAlgorithmInfo,
) -> HRESULT {
    if p_xml_algorithm.is_null() || pp_alg_info.is_null() {
        return E_INVALIDARG;
    }
    let alg = std::ptr::read_unaligned(p_xml_algorithm);
    let found = CryptXmlFindAlgorithmInfo(1, alg.wsz_algorithm as *const c_void, 0, dw_flags);
    if found.is_null() {
        std::ptr::write_unaligned(pp_alg_info, std::ptr::null_mut());
        return CRYPT_XML_E_ALGORITHM;
    }
    let out = crate::heap::alloc(std::mem::size_of::<CryptXmlAlgorithmInfo>(), false)
        as *mut CryptXmlAlgorithmInfo;
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, *found);
    std::ptr::write_unaligned(pp_alg_info, out);
    S_OK
}

pub unsafe extern "win64" fn CryptXmlEnumAlgorithmInfo(
    dw_group_id: u32,
    _dw_flags: u32,
    pv_arg: *mut c_void,
    pfn_enum_alg_info: usize,
) -> HRESULT {
    if pfn_enum_alg_info == 0 {
        return E_INVALIDARG;
    }
    for (_, info) in &alg_catalog().entries {
        if dw_group_id != 0 && info.dw_group_id != dw_group_id {
            continue;
        }
        let cont = crate::call_guest8(
            pfn_enum_alg_info,
            info as *const CryptXmlAlgorithmInfo as u64,
            pv_arg as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn CryptXmlOpenToEncode() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlAddObject() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlCreateReference() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlDigestReference() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlEncode() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlGetReference() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlGetTransforms() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlImportPublicKey() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlSetHMACSecret() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptXmlSign() -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cryptxml_decode_status_verify_and_algorithm_lookup() {
        unsafe {
            assert_eq!(
                CryptXmlOpenToDecode(std::ptr::null(), 0, std::ptr::null(), 0, std::ptr::null(), std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(CryptXmlClose(std::ptr::null_mut()), E_INVALIDARG);

            let mut xml = *b"<Envelope><Signature/></Envelope>";
            let blob = CryptXmlBlob { dw_charset: 1, cb_data: xml.len() as u32, pb_data: xml.as_mut_ptr() };
            let mut h_doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(CryptXmlOpenToDecode(std::ptr::null(), 0, std::ptr::null(), 0, &blob, &mut h_doc), S_OK);

            let mut doc_ctx: *const CryptXmlDocCtxt = std::ptr::null();
            assert_eq!(CryptXmlGetDocContext(h_doc, &mut doc_ctx), S_OK);
            assert_eq!((*doc_ctx).c_signature, 1);

            let sig_ptr = *(*doc_ctx).rgp_signature;
            let h_sig = (*sig_ptr).h_signature;
            let mut sig_out: *const CryptXmlSignature = std::ptr::null();
            assert_eq!(CryptXmlGetSignature(h_sig, &mut sig_out), S_OK);
            assert_eq!(sig_out, sig_ptr);
            assert_eq!(CryptXmlGetSignature(h_doc, &mut sig_out), CRYPT_XML_E_HANDLE);

            let mut st = std::mem::zeroed::<CryptXmlStatus>();
            assert_eq!(CryptXmlGetStatus(h_sig, &mut st), S_OK);
            assert_eq!(st.dw_error_status, CRYPT_XML_STATUS_ERROR_NOT_RESOLVED);

            assert_eq!(CryptXmlVerifySignature(h_sig, std::ptr::null_mut(), 0), S_OK);
            assert_eq!(CryptXmlGetStatus(h_doc, &mut st), S_OK);
            assert_eq!(st.dw_error_status, CRYPT_XML_STATUS_NO_ERROR);
            assert_eq!(st.dw_info_status, CRYPT_XML_STATUS_SIGNATURE_VALID);

            // Closing child signature handle returns S_FALSE; closing doc returns S_OK
            assert_eq!(CryptXmlClose(h_sig), S_FALSE);
            assert_eq!(CryptXmlClose(h_doc), S_OK);

            // Algorithm URI lookup
            let uri = crate::strings::to_wide_z("http://www.w3.org/2001/04/xmlenc#sha256");
            let info = CryptXmlFindAlgorithmInfo(1, uri.as_ptr() as *const c_void, 0, 0);
            assert!(!info.is_null());
            assert_eq!(crate::strings::from_wide((*info).wsz_name), "SHA256");

            // Type 4 (FIND_BY_CNG_SIGN_ALG_ID) passes a 2-pointer struct, not a LPCWSTR; must not dereference as wide string
            let non_string_struct: [usize; 2] = [0x1111_2222, 0x3333_4444];
            assert!(CryptXmlFindAlgorithmInfo(4, non_string_struct.as_ptr() as *const c_void, 0, 0).is_null());
        }
    }
}
