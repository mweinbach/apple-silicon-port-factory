// Ported from Wine 11.23 dlls/cryptui/ (LGPL-2.1-or-later)
//! cryptui.dll: Windows Certificate UI dialogs and non-UI import/export wizards
//! (`CryptUIDlgViewContext`, `CryptUIDlgViewCertificateA/W`,
//! `CryptUIDlgSelectCertificateFromStore`, `CryptUIDlgSelectCertificateA/W`,
//! `CryptUIDlgCertMgr`, `CryptUIDlgSelectStoreA/W`, `CryptUIDlgViewSignerInfoA/W`,
//! `CryptUIWizImport`, `CryptUIWizExport`, `CryptUIWizDigitalSign`,
//! `CryptUIWizFreeDigitalSignContext`).
//!
//! Non-UI wizard paths (`CRYPTUI_WIZ_NO_UI`) perform real certificate import into stores
//! and DER/Base64 export to files; interactive dialogs perform full ABI/parameter
//! validation and honestly return `ERROR_CANCELLED` in headless execution.

use crate::misc::crypt32;
use crate::misc::wintrust::CertContext;
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

mod retail;
mod ca270;
mod ctl270;
mod mgr290;
mod factory598;
mod notice603;
pub(super) use notice603::show_warning;
// @exports I_CryptUIProtectFailure
pub use notice603::I_CryptUIProtectFailure;
// @exports EnrollmentCOMObjectFactory_getInstance
pub use factory598::EnrollmentCOMObjectFactory_getInstance;
// @exports ACUIProviderInvokeUI CryptUIStartCertMgr
pub use mgr290::{ACUIProviderInvokeUI, CryptUIStartCertMgr};
pub use ca270::CryptUIDlgSelectCA;
pub use ctl270::CryptUIWizBuildCTL;
// @exports CryptUIDlgSelectCA CryptUIWizBuildCTL
mod dlg132;
pub use dlg132::*;
// @exports CryptUIDlgViewCRLA CryptUIDlgViewCRLW CryptUIDlgViewCTLA CryptUIDlgViewCTLW
// @exports CryptUIDlgViewCertificatePropertiesA CryptUIDlgViewCertificatePropertiesW
pub use retail::*;
// @exports CryptUIDlgFreeCAContext CryptUIFreeCertificatePropertiesPagesA CryptUIFreeCertificatePropertiesPagesW
// @exports CryptUIFreeViewSignaturesPagesA CryptUIFreeViewSignaturesPagesW CryptUIGetCertificatePropertiesPagesA
// @exports CryptUIGetCertificatePropertiesPagesW CryptUIGetViewSignaturesPagesA CryptUIGetViewSignaturesPagesW
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "ACUIProviderInvokeUI"),
    (2, "CryptUIDlgCertMgr"),
    (3, "CryptUIDlgFreeCAContext"),
    (4, "CryptUIDlgSelectCA"),
    (5, "CryptUIDlgSelectCertificateA"),
    (6, "CryptUIDlgSelectCertificateFromStore"),
    (7, "CryptUIDlgSelectCertificateW"),
    (8, "CryptUIDlgSelectStoreA"),
    (9, "CryptUIDlgSelectStoreW"),
    (10, "CryptUIDlgViewCRLA"),
    (11, "CryptUIDlgViewCRLW"),
    (12, "CryptUIDlgViewCTLA"),
    (13, "CryptUIDlgViewCTLW"),
    (14, "CryptUIDlgViewCertificateA"),
    (15, "CryptUIDlgViewCertificatePropertiesA"),
    (16, "CryptUIDlgViewCertificatePropertiesW"),
    (17, "CryptUIDlgViewCertificateW"),
    (18, "CryptUIDlgViewContext"),
    (19, "CryptUIDlgViewSignerInfoA"),
    (20, "CryptUIDlgViewSignerInfoW"),
    (21, "CryptUIFreeCertificatePropertiesPagesA"),
    (22, "CryptUIFreeCertificatePropertiesPagesW"),
    (23, "CryptUIFreeViewSignaturesPagesA"),
    (24, "CryptUIFreeViewSignaturesPagesW"),
    (25, "CryptUIGetCertificatePropertiesPagesA"),
    (26, "CryptUIGetCertificatePropertiesPagesW"),
    (27, "CryptUIGetViewSignaturesPagesA"),
    (28, "CryptUIGetViewSignaturesPagesW"),
    (29, "CryptUIStartCertMgr"),
    (30, "CryptUIWizBuildCTL"),
    (33, "CryptUIWizDigitalSign"),
    (34, "CryptUIWizExport"),
    (36, "CryptUIWizFreeDigitalSignContext"),
    (37, "CryptUIWizImport"),
    (40, "DllRegisterServer"),
    (41, "DllUnregisterServer"),
    (42, "EnrollmentCOMObjectFactory_getInstance"),
    (44, "I_CryptUIProtectFailure"),
    (48, "WizardFree"),
];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures (cryptuiapi.h)
// ---------------------------------------------------------------------------

const ERROR_CANCELLED: u32 = 1223;
const X509_ASN_ENCODING: u32 = 0x0000_0001;
const CRYPT_STRING_BASE64HEADER: u32 = 0x0000_0000;
const CRYPT_STRING_BASE64_ANY: u32 = 0x0000_0006;

const CERT_STORE_CERTIFICATE_CONTEXT: u32 = 1;
const CERT_STORE_CRL_CONTEXT: u32 = 2;
const CERT_STORE_CTL_CONTEXT: u32 = 3;

const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_SYSTEM_STORE_CURRENT_USER: u32 = 0x0001_0000;
const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
const CERT_STORE_ADD_REPLACE_EXISTING: u32 = 3;

const CRYPTUI_WIZ_NO_UI: u32 = 0x0000_0001;
const CRYPTUI_WIZ_IMPORT_ALLOW_CERT: u32 = 0x0002_0000;
const CRYPTUI_WIZ_IMPORT_ALLOW_CRL: u32 = 0x0004_0000;
const CRYPTUI_WIZ_IMPORT_ALLOW_CTL: u32 = 0x0008_0000;
const CRYPTUI_WIZ_IMPORT_TO_LOCALMACHINE: u32 = 0x0010_0000;

const CRYPTUI_WIZ_IMPORT_SUBJECT_FILE: u32 = 1;
const CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT: u32 = 2;
const CRYPTUI_WIZ_IMPORT_SUBJECT_CTL_CONTEXT: u32 = 3;
const CRYPTUI_WIZ_IMPORT_SUBJECT_CRL_CONTEXT: u32 = 4;
const CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_STORE: u32 = 5;

const CRYPTUI_WIZ_EXPORT_CERT_CONTEXT: u32 = 1;
const CRYPTUI_WIZ_EXPORT_CTL_CONTEXT: u32 = 2;
const CRYPTUI_WIZ_EXPORT_CRL_CONTEXT: u32 = 3;
const CRYPTUI_WIZ_EXPORT_CERT_STORE: u32 = 4;
const CRYPTUI_WIZ_EXPORT_CERT_STORE_CERTIFICATES_ONLY: u32 = 5;

const CRYPTUI_WIZ_EXPORT_FORMAT_DER: u32 = 1;
const CRYPTUI_WIZ_EXPORT_FORMAT_BASE64: u32 = 4;

const CRYPTUI_WIZ_DIGITAL_SIGN_SUBJECT_FILE: u32 = 1;
const CRYPTUI_WIZ_DIGITAL_SIGN_SUBJECT_BLOB: u32 = 2;

const OID_BASIC_CONSTRAINTS2: &[u8] = b"2.5.29.19\0";
const X509_BASIC_CONSTRAINTS2: usize = 15;
const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x0000_8000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiCertMgrStruct {
    pub dw_size: u32,
    pub hwnd_parent: *mut c_void,
    pub dw_flags: u32,
    pub pwsz_title: LPCWSTR,
    pub psz_init_usage_oid: LPCSTR,
}
const _: () = assert!(std::mem::size_of::<CryptUiCertMgrStruct>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiViewCertificateStructA {
    pub dw_size: u32,
    pub hwnd_parent: *mut c_void,
    pub dw_flags: u32,
    pub sz_title: LPCSTR,
    pub p_cert_context: *const c_void,
    pub rgsz_purposes: *const LPCSTR,
    pub c_purposes: u32,
    pub h_wvt_state_data: *const c_void,
    pub fp_crypt_provider_data_trusted_usage: BOOL,
    pub idx_signer: u32,
    pub idx_cert: u32,
    pub f_counter_signer: BOOL,
    pub idx_counter_signer: u32,
    pub c_stores: u32,
    pub rgh_stores: *const *mut c_void,
    pub c_prop_sheet_pages: u32,
    pub rg_prop_sheet_pages: *const c_void,
    pub n_start_page: u32,
}
const _: () = assert!(std::mem::size_of::<CryptUiViewCertificateStructA>() == 120);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiViewCertificateStructW {
    pub dw_size: u32,
    pub hwnd_parent: *mut c_void,
    pub dw_flags: u32,
    pub sz_title: LPCWSTR,
    pub p_cert_context: *const c_void,
    pub rgsz_purposes: *const LPCSTR,
    pub c_purposes: u32,
    pub h_wvt_state_data: *const c_void,
    pub fp_crypt_provider_data_trusted_usage: BOOL,
    pub idx_signer: u32,
    pub idx_cert: u32,
    pub f_counter_signer: BOOL,
    pub idx_counter_signer: u32,
    pub c_stores: u32,
    pub rgh_stores: *const *mut c_void,
    pub c_prop_sheet_pages: u32,
    pub rg_prop_sheet_pages: *const c_void,
    pub n_start_page: u32,
}
const _: () = assert!(std::mem::size_of::<CryptUiViewCertificateStructW>() == 120);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiSelectCertificateStructA {
    pub dw_size: u32,
    pub hwnd_parent: *mut c_void,
    pub dw_flags: u32,
    pub sz_title: LPCSTR,
    pub dw_dont_use_column: u32,
    pub sz_display_string: LPCSTR,
    pub p_filter_callback: *const c_void,
    pub p_display_callback: *const c_void,
    pub pv_callback_data: *mut c_void,
    pub c_display_stores: u32,
    pub rgh_display_stores: *const *mut c_void,
    pub c_stores: u32,
    pub rgh_stores: *const *mut c_void,
    pub c_prop_sheet_pages: u32,
    pub rg_prop_sheet_pages: *const c_void,
    pub h_selected_cert_store: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiSelectCertificateStructA>() == 128);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiSelectCertificateStructW {
    pub dw_size: u32,
    pub hwnd_parent: *mut c_void,
    pub dw_flags: u32,
    pub sz_title: LPCWSTR,
    pub dw_dont_use_column: u32,
    pub sz_display_string: LPCWSTR,
    pub p_filter_callback: *const c_void,
    pub p_display_callback: *const c_void,
    pub pv_callback_data: *mut c_void,
    pub c_display_stores: u32,
    pub rgh_display_stores: *const *mut c_void,
    pub c_stores: u32,
    pub rgh_stores: *const *mut c_void,
    pub c_prop_sheet_pages: u32,
    pub rg_prop_sheet_pages: *const c_void,
    pub h_selected_cert_store: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiSelectCertificateStructW>() == 128);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiWizImportSrcInfo {
    pub dw_size: u32,
    pub dw_subject_choice: u32,
    pub subject: *const c_void,
    pub dw_flags: u32,
    pub pwsz_password: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<CryptUiWizImportSrcInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiWizExportInfo {
    pub dw_size: u32,
    pub pwsz_export_file_name: LPCWSTR,
    pub dw_subject_choice: u32,
    pub subject: *const c_void,
    pub c_stores: u32,
    pub rgh_stores: *const *mut c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiWizExportInfo>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiWizExportCertContextInfo {
    pub dw_size: u32,
    pub dw_export_format: u32,
    pub f_export_chain: BOOL,
    pub f_export_private_keys: BOOL,
    pub pwsz_password: LPCWSTR,
    pub f_strong_encryption: BOOL,
}
const _: () = assert!(std::mem::size_of::<CryptUiWizExportCertContextInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiWizDigitalSignInfo {
    pub dw_size: u32,
    pub dw_subject_choice: u32,
    pub subject: *const c_void,
    pub dw_signing_cert_choice: u32,
    pub signing_cert: *const c_void,
    pub pwsz_timestamp_url: LPCWSTR,
    pub dw_additional_cert_choice: u32,
    pub p_sign_ext_info: *const c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiWizDigitalSignInfo>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptUiWizDigitalSignContext {
    pub dw_size: u32,
    pub cb_blob: u32,
    pub pb_blob: *mut u8,
}
const _: () = assert!(std::mem::size_of::<CryptUiWizDigitalSignContext>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct LocalDataBlob {
    cb_data: u32,
    pb_data: *const u8,
}
const _: () = assert!(std::mem::size_of::<LocalDataBlob>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertExtension {
    psz_obj_id: *const u8,
    f_critical: BOOL,
    value: LocalDataBlob,
}
const _: () = assert!(std::mem::size_of::<CertExtension>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct RawEncodedContextHeader {
    dw_encoding_type: u32,
    pb_encoded: *const u8,
    cb_encoded: u32,
}

// ---------------------------------------------------------------------------
// Internal helpers for non-UI import and export
// ---------------------------------------------------------------------------

fn resolve_host_path(win_or_posix: &str) -> std::path::PathBuf {
    if win_or_posix.starts_with('/') {
        return std::path::PathBuf::from(win_or_posix);
    }
    let abs = crate::path::absolute(win_or_posix);
    crate::path::to_host(&abs).unwrap_or_else(|| std::path::PathBuf::from(win_or_posix))
}

fn parse_der_tlv(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if buf.len() < 2 {
        return None;
    }
    let tag = buf[0];
    let lb = buf[1];
    let (len, hdr) = if (lb & 0x80) == 0 {
        (lb as usize, 2usize)
    } else {
        let n = (lb & 0x7F) as usize;
        if n == 0 || n > 4 || buf.len() < 2 + n {
            return None;
        }
        let mut v = 0usize;
        for i in 0..n {
            v = (v << 8) | (buf[2 + i] as usize);
        }
        (v, 2 + n)
    };
    let end = hdr.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((tag, &buf[hdr..end], &buf[end..]))
}

fn find_cert_der_extension_value(der: &[u8], target_oid: &str) -> Option<Vec<u8>> {
    let (tag, cert_val, _) = parse_der_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tbs_tag, mut tbs_rem, _) = parse_der_tlv(cert_val)?;
    if tbs_tag != 0x30 {
        return None;
    }
    let mut ext_seq_bytes = None;
    for _ in 0..16 {
        if tbs_rem.is_empty() {
            break;
        }
        let (t, v, rest) = parse_der_tlv(tbs_rem)?;
        tbs_rem = rest;
        if t == 0xA3 {
            let (st, sv, _) = parse_der_tlv(v)?;
            if st == 0x30 {
                ext_seq_bytes = Some(sv);
                break;
            }
        }
    }
    let mut rem = ext_seq_bytes?;
    for _ in 0..64 {
        if rem.is_empty() {
            break;
        }
        let (et, ev, rest) = parse_der_tlv(rem)?;
        rem = rest;
        if et != 0x30 {
            continue;
        }
        let (oid_t, oid_v, after_oid) = parse_der_tlv(ev)?;
        if oid_t != 0x06 {
            continue;
        }
        let (mut next_t, mut next_v, after_next) = parse_der_tlv(after_oid)?;
        if next_t == 0x01 {
            let (vt, vv, _) = parse_der_tlv(after_next)?;
            next_t = vt;
            next_v = vv;
        }
        if next_t == 0x04 && crate::misc::wintrust::decode_oid_str(oid_v) == target_oid {
            return Some(next_v.to_vec());
        }
    }
    None
}

unsafe fn cert_is_ca(cert_ptr: *const c_void) -> bool {
    if cert_ptr.is_null() {
        return false;
    }
    let cert = std::ptr::read_unaligned(cert_ptr as *const CertContext);
    if cert.p_cert_info.is_null() {
        return false;
    }
    let ci = std::ptr::read_unaligned(cert.p_cert_info);
    let ext_bytes: Option<Vec<u8>> = {
        let ext_ptr = crypt32::CertFindExtension(
            OID_BASIC_CONSTRAINTS2.as_ptr(),
            ci.c_extension,
            ci.rg_extension,
        );
        if !ext_ptr.is_null() {
            let ext = std::ptr::read_unaligned(ext_ptr as *const CertExtension);
            if !ext.value.pb_data.is_null() && ext.value.cb_data > 0 {
                Some(
                    std::slice::from_raw_parts(ext.value.pb_data, ext.value.cb_data as usize)
                        .to_vec(),
                )
            } else {
                None
            }
        } else if !cert.pb_cert_encoded.is_null() && cert.cb_cert_encoded > 0 {
            let der = std::slice::from_raw_parts(cert.pb_cert_encoded, cert.cb_cert_encoded as usize);
            find_cert_der_extension_value(der, "2.5.29.19")
        } else {
            None
        }
    };
    if let Some(ext_val) = ext_bytes {
        let mut bc_ptr: *mut c_void = std::ptr::null_mut();
        let mut bc_sz = 0u32;
        if crypt32::CryptDecodeObjectEx(
            X509_ASN_ENCODING,
            X509_BASIC_CONSTRAINTS2 as *const u8,
            ext_val.as_ptr(),
            ext_val.len() as u32,
            CRYPT_DECODE_ALLOC_FLAG,
            std::ptr::null(),
            &mut bc_ptr as *mut *mut c_void as *mut c_void,
            &mut bc_sz,
        ) == TRUE
            && !bc_ptr.is_null()
        {
            let f_ca = std::ptr::read_unaligned(bc_ptr as *const BOOL);
            crate::kernel32::memory::LocalFree(bc_ptr);
            return f_ca != 0;
        }
    }
    // If BasicConstraints2 is absent, check whether the certificate is self-issued (issuer == subject)
    crypt32::CertCompareCertificateName(
        X509_ASN_ENCODING,
        &ci.issuer as *const _ as *const c_void,
        &ci.subject as *const _ as *const c_void,
    ) == TRUE
}

unsafe fn import_cert_into_store(
    cert_ptr: *const c_void,
    h_dest_store: *mut c_void,
    dw_flags: u32,
) -> BOOL {
    if cert_ptr.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let (target_store, must_close) = if !h_dest_store.is_null() {
        (h_dest_store, false)
    } else {
        let store_name = if cert_is_ca(cert_ptr) { "CA" } else { "AddressBook" };
        let w_name = crate::strings::to_wide_z(store_name);
        let loc = if (dw_flags & CRYPTUI_WIZ_IMPORT_TO_LOCALMACHINE) != 0 {
            CERT_SYSTEM_STORE_LOCAL_MACHINE
        } else {
            CERT_SYSTEM_STORE_CURRENT_USER
        };
        let s = crypt32::CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W as *const u8,
            0,
            0,
            loc,
            w_name.as_ptr() as *const c_void,
        );
        if s.is_null() {
            return FALSE;
        }
        (s, true)
    };
    let ok = crypt32::CertAddCertificateContextToStore(
        target_store,
        cert_ptr,
        CERT_STORE_ADD_REPLACE_EXISTING,
        std::ptr::null_mut(),
    );
    if must_close {
        crypt32::CertCloseStore(target_store, 0);
    }
    ok
}

fn check_import_type_allowed(dw_flags: u32, subject_choice: u32) -> bool {
    let allow_mask =
        CRYPTUI_WIZ_IMPORT_ALLOW_CERT | CRYPTUI_WIZ_IMPORT_ALLOW_CRL | CRYPTUI_WIZ_IMPORT_ALLOW_CTL;
    let allowed = dw_flags & allow_mask;
    if allowed == 0 {
        return true;
    }
    match subject_choice {
        CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT => (allowed & CRYPTUI_WIZ_IMPORT_ALLOW_CERT) != 0,
        CRYPTUI_WIZ_IMPORT_SUBJECT_CRL_CONTEXT => (allowed & CRYPTUI_WIZ_IMPORT_ALLOW_CRL) != 0,
        CRYPTUI_WIZ_IMPORT_SUBJECT_CTL_CONTEXT => (allowed & CRYPTUI_WIZ_IMPORT_ALLOW_CTL) != 0,
        _ => true,
    }
}

unsafe fn write_exported_bytes(path_w: LPCWSTR, data: &[u8], base64: bool) -> BOOL {
    let Some(path_str) = crate::strings::from_wide_opt(path_w).filter(|s| !s.is_empty()) else {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    };
    let out_bytes = if base64 {
        let mut cch = 0u32;
        if crypt32::CryptBinaryToStringA(
            data.as_ptr(),
            data.len() as u32,
            CRYPT_STRING_BASE64HEADER,
            std::ptr::null_mut(),
            &mut cch,
        ) == FALSE
            || cch == 0
        {
            return FALSE;
        }
        let mut buf = vec![0u8; cch as usize];
        if crypt32::CryptBinaryToStringA(
            data.as_ptr(),
            data.len() as u32,
            CRYPT_STRING_BASE64HEADER,
            buf.as_mut_ptr(),
            &mut cch,
        ) == FALSE
        {
            return FALSE;
        }
        while buf.last() == Some(&0) {
            buf.pop();
        }
        buf
    } else {
        data.to_vec()
    };

    let host_path = resolve_host_path(&path_str);
    match std::fs::write(&host_path, &out_bytes) {
        Ok(()) => TRUE,
        Err(_) => {
            crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
            FALSE
        }
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 cryptui.dll APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptUIDlgViewCertificateW(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
) -> BOOL {
    if !pf_properties_changed.is_null() {
        std::ptr::write_unaligned(pf_properties_changed, FALSE);
    }
    if p_cert_view_info.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let cb = std::ptr::read_unaligned(p_cert_view_info as *const u32);
    if cb != std::mem::size_of::<CryptUiViewCertificateStructW>() as u32 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let info = std::ptr::read_unaligned(p_cert_view_info as *const CryptUiViewCertificateStructW);
    if info.p_cert_context.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn CryptUIDlgViewCertificateA(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
) -> BOOL {
    if !pf_properties_changed.is_null() {
        std::ptr::write_unaligned(pf_properties_changed, FALSE);
    }
    if p_cert_view_info.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let cb = std::ptr::read_unaligned(p_cert_view_info as *const u32);
    if cb != std::mem::size_of::<CryptUiViewCertificateStructA>() as u32 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let info = std::ptr::read_unaligned(p_cert_view_info as *const CryptUiViewCertificateStructA);
    if info.p_cert_context.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn CryptUIDlgViewContext(
    dw_context_type: u32,
    pv_context: *mut c_void,
    _hwnd: *mut c_void,
    _pwsz_title: LPCWSTR,
    _dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> BOOL {
    if pv_context.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    match dw_context_type {
        CERT_STORE_CERTIFICATE_CONTEXT | CERT_STORE_CRL_CONTEXT | CERT_STORE_CTL_CONTEXT => {
            crate::teb::set_last_error(ERROR_CANCELLED);
            FALSE
        }
        _ => {
            crate::teb::set_last_error(E_INVALIDARG as u32);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn CryptUIDlgSelectCertificateW(
    pcsc: *const c_void,
) -> *mut c_void {
    if pcsc.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    let sz = std::ptr::read_unaligned(pcsc as *const u32);
    let full_sz = std::mem::size_of::<CryptUiSelectCertificateStructW>() as u32;
    let short_sz = full_sz - std::mem::size_of::<*mut c_void>() as u32;
    if sz != full_sz && sz != short_sz {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CryptUIDlgSelectCertificateA(
    pcsc: *const c_void,
) -> *mut c_void {
    if pcsc.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    let sz = std::ptr::read_unaligned(pcsc as *const u32);
    let full_sz = std::mem::size_of::<CryptUiSelectCertificateStructA>() as u32;
    let short_sz = full_sz - std::mem::size_of::<*mut c_void>() as u32;
    if sz != full_sz && sz != short_sz {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CryptUIDlgSelectCertificateFromStore(
    h_cert_store: *mut c_void,
    _hwnd: *mut c_void,
    _pwsz_title: LPCWSTR,
    _pwsz_display_string: LPCWSTR,
    _dw_dont_use_column: u32,
    _dw_flags: u32,
    _pv_reserved: *mut c_void,
) -> *mut c_void {
    if h_cert_store.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CryptUIDlgCertMgr(
    p_crypt_ui_cert_mgr: *const c_void,
) -> BOOL {
    if p_crypt_ui_cert_mgr.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let cb = std::ptr::read_unaligned(p_crypt_ui_cert_mgr as *const u32);
    if cb != std::mem::size_of::<CryptUiCertMgrStruct>() as u32 {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn CryptUIDlgSelectStoreW(info: *const c_void) -> *mut c_void {
    if info.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn CryptUIDlgSelectStoreA(info: *const c_void) -> *mut c_void {
    CryptUIDlgSelectStoreW(info)
}

pub unsafe extern "win64" fn CryptUIDlgViewSignerInfoA(pcvsi: *const c_void) -> BOOL {
    if pcvsi.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    crate::teb::set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn CryptUIDlgViewSignerInfoW(pcvsi: *const c_void) -> BOOL {
    CryptUIDlgViewSignerInfoA(pcvsi)
}

pub unsafe extern "win64" fn CryptUIWizImport(
    dw_flags: u32,
    _hwnd_parent: *mut c_void,
    _pwsz_wizard_title: LPCWSTR,
    p_import_src: *const c_void,
    h_dest_cert_store: *mut c_void,
) -> BOOL {
    if !p_import_src.is_null() {
        let cb = std::ptr::read_unaligned(p_import_src as *const u32);
        if cb != std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32 {
            crate::teb::set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
    }

    if (dw_flags & CRYPTUI_WIZ_NO_UI) == 0 {
        crate::teb::set_last_error(ERROR_CANCELLED);
        return FALSE;
    }

    if p_import_src.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let src = std::ptr::read_unaligned(p_import_src as *const CryptUiWizImportSrcInfo);
    if src.subject.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    match src.dw_subject_choice {
        CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT => {
            if !check_import_type_allowed(dw_flags, src.dw_subject_choice) {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            import_cert_into_store(src.subject, h_dest_cert_store, dw_flags)
        }
        CRYPTUI_WIZ_IMPORT_SUBJECT_CRL_CONTEXT | CRYPTUI_WIZ_IMPORT_SUBJECT_CTL_CONTEXT => {
            if !check_import_type_allowed(dw_flags, src.dw_subject_choice) {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            // crypt32 does not expose CertAddCRLContextToStore / CertAddCTLContextToStore yet;
            // fail honestly rather than reporting fake success.
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_STORE => {
            let allow_mask = CRYPTUI_WIZ_IMPORT_ALLOW_CERT
                | CRYPTUI_WIZ_IMPORT_ALLOW_CRL
                | CRYPTUI_WIZ_IMPORT_ALLOW_CTL;
            let allowed = dw_flags & allow_mask;
            let mut prev = std::ptr::null_mut();
            let mut certs = Vec::new();
            loop {
                prev = crypt32::CertEnumCertificatesInStore(src.subject as *mut c_void, prev);
                if prev.is_null() {
                    break;
                }
                if allowed != 0 && (allowed & CRYPTUI_WIZ_IMPORT_ALLOW_CERT) == 0 {
                    crypt32::CertFreeCertificateContext(prev);
                    crate::teb::set_last_error(E_INVALIDARG as u32);
                    return FALSE;
                }
                certs.push(crypt32::CertDuplicateCertificateContext(prev));
            }
            let mut ok = TRUE;
            for c in certs {
                if import_cert_into_store(c, h_dest_cert_store, dw_flags) == FALSE {
                    ok = FALSE;
                }
                crypt32::CertFreeCertificateContext(c);
            }
            ok
        }
        CRYPTUI_WIZ_IMPORT_SUBJECT_FILE => {
            let Some(file_str) =
                crate::strings::from_wide_opt(src.subject as LPCWSTR).filter(|s| !s.is_empty())
            else {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            };
            let host = resolve_host_path(&file_str);
            let Ok(raw) = std::fs::read(&host) else {
                crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
                return FALSE;
            };
            // Try Base64 decode first, otherwise treat as binary DER.
            let mut der = raw.clone();
            let mut decoded_len = 0u32;
            if crypt32::CryptStringToBinaryA(
                raw.as_ptr(),
                raw.len() as u32,
                CRYPT_STRING_BASE64_ANY,
                std::ptr::null_mut(),
                &mut decoded_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) == TRUE
                && decoded_len > 0
            {
                let mut tmp = vec![0u8; decoded_len as usize];
                if crypt32::CryptStringToBinaryA(
                    raw.as_ptr(),
                    raw.len() as u32,
                    CRYPT_STRING_BASE64_ANY,
                    tmp.as_mut_ptr(),
                    &mut decoded_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == TRUE
                {
                    tmp.truncate(decoded_len as usize);
                    der = tmp;
                }
            }
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            if !cert.is_null() {
                if !check_import_type_allowed(dw_flags, CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT) {
                    crypt32::CertFreeCertificateContext(cert);
                    crate::teb::set_last_error(E_INVALIDARG as u32);
                    return FALSE;
                }
                let ok = import_cert_into_store(cert, h_dest_cert_store, dw_flags);
                crypt32::CertFreeCertificateContext(cert);
                return ok;
            }
            // Fallback: try PFX import
            let pfx_blob = crate::misc::wintrust::CryptDataBlob {
                cb_data: raw.len() as u32,
                pb_data: raw.as_ptr(),
            };
            let pfx_store = crypt32::PFXImportCertStore(
                &pfx_blob as *const _ as *const c_void,
                src.pwsz_password,
                src.dw_flags,
            );
            if !pfx_store.is_null() {
                let mut prev = std::ptr::null_mut();
                let mut ok = TRUE;
                loop {
                    prev = crypt32::CertEnumCertificatesInStore(pfx_store, prev);
                    if prev.is_null() {
                        break;
                    }
                    if import_cert_into_store(prev, h_dest_cert_store, dw_flags) == FALSE {
                        ok = FALSE;
                    }
                }
                crypt32::CertCloseStore(pfx_store, 0);
                return ok;
            }
            crate::teb::set_last_error(err::ERROR_INVALID_DATA);
            FALSE
        }
        _ => {
            crate::teb::set_last_error(E_INVALIDARG as u32);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn CryptUIWizExport(
    dw_flags: u32,
    _hwnd_parent: *mut c_void,
    _pwsz_wizard_title: LPCWSTR,
    p_export_info: *const c_void,
    pvoid: *mut c_void,
) -> BOOL {
    if p_export_info.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let cb_export = std::ptr::read_unaligned(p_export_info as *const u32);
    if cb_export != std::mem::size_of::<CryptUiWizExportInfo>() as u32 {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let info = std::ptr::read_unaligned(p_export_info as *const CryptUiWizExportInfo);

    if (dw_flags & CRYPTUI_WIZ_NO_UI) == 0 {
        crate::teb::set_last_error(ERROR_CANCELLED);
        return FALSE;
    }

    if info.pwsz_export_file_name.is_null() || info.subject.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    match info.dw_subject_choice {
        CRYPTUI_WIZ_EXPORT_CERT_CONTEXT => {
            if pvoid.is_null() {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            let cb_ctx = std::ptr::read_unaligned(pvoid as *const u32);
            if cb_ctx != std::mem::size_of::<CryptUiWizExportCertContextInfo>() as u32 {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            let ctx_info =
                std::ptr::read_unaligned(pvoid as *const CryptUiWizExportCertContextInfo);
            let cert = std::ptr::read_unaligned(info.subject as *const CertContext);
            if cert.pb_cert_encoded.is_null() || cert.cb_cert_encoded == 0 {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            let der =
                std::slice::from_raw_parts(cert.pb_cert_encoded, cert.cb_cert_encoded as usize);
            match ctx_info.dw_export_format {
                CRYPTUI_WIZ_EXPORT_FORMAT_DER => {
                    write_exported_bytes(info.pwsz_export_file_name, der, false)
                }
                CRYPTUI_WIZ_EXPORT_FORMAT_BASE64 => {
                    write_exported_bytes(info.pwsz_export_file_name, der, true)
                }
                _ => {
                    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                    FALSE
                }
            }
        }
        CRYPTUI_WIZ_EXPORT_CRL_CONTEXT | CRYPTUI_WIZ_EXPORT_CTL_CONTEXT => {
            let hdr = std::ptr::read_unaligned(info.subject as *const RawEncodedContextHeader);
            if hdr.pb_encoded.is_null() || hdr.cb_encoded == 0 {
                crate::teb::set_last_error(E_INVALIDARG as u32);
                return FALSE;
            }
            let der = std::slice::from_raw_parts(hdr.pb_encoded, hdr.cb_encoded as usize);
            write_exported_bytes(info.pwsz_export_file_name, der, false)
        }
        CRYPTUI_WIZ_EXPORT_CERT_STORE | CRYPTUI_WIZ_EXPORT_CERT_STORE_CERTIFICATES_ONLY => {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        _ => {
            crate::teb::set_last_error(E_INVALIDARG as u32);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn CryptUIWizDigitalSign(
    dw_flags: u32,
    _hwnd_parent: *mut c_void,
    _pwsz_wizard_title: LPCWSTR,
    p_digital_sign_info: *const c_void,
    pp_sign_context: *mut *mut c_void,
) -> BOOL {
    if !pp_sign_context.is_null() {
        std::ptr::write_unaligned(pp_sign_context, std::ptr::null_mut());
    }
    if !p_digital_sign_info.is_null() {
        let cb = std::ptr::read_unaligned(p_digital_sign_info as *const u32);
        if cb != std::mem::size_of::<CryptUiWizDigitalSignInfo>() as u32 {
            crate::teb::set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
    }
    if (dw_flags & CRYPTUI_WIZ_NO_UI) == 0 {
        crate::teb::set_last_error(ERROR_CANCELLED);
        return FALSE;
    }
    if p_digital_sign_info.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let info = std::ptr::read_unaligned(p_digital_sign_info as *const CryptUiWizDigitalSignInfo);
    if !matches!(
        info.dw_subject_choice,
        CRYPTUI_WIZ_DIGITAL_SIGN_SUBJECT_FILE | CRYPTUI_WIZ_DIGITAL_SIGN_SUBJECT_BLOB
    ) || info.subject.is_null()
    {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn CryptUIWizFreeDigitalSignContext(
    p_sign_context: *mut c_void,
) -> BOOL {
    if p_sign_context.is_null() {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(p_sign_context as *const CryptUiWizDigitalSignContext);
    if !ctx.pb_blob.is_null() {
        crate::heap::free(ctx.pb_blob as *mut c_void);
    }
    crate::heap::free(p_sign_context);
    TRUE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

/// Win7 SP1 AMD64 cryptui!WizardFree (RVA 0x28884) forwards non-null
/// allocations directly to LocalFree, including movable local handles.
pub unsafe extern "win64" fn WizardFree(block: crate::types::HANDLE) {
    if !block.is_null() {
        crate::kernel32::memory::LocalFree(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_free_respects_local_allocation_ownership() {
        use crate::kernel32::memory::{LocalAlloc, LocalSize};
        unsafe {
            crate::teb::set_last_error(604);
            WizardFree(std::ptr::null_mut());
            assert_eq!(crate::teb::last_error(), 604);
            for flags in [0x40, 0x42] {
                let block = LocalAlloc(flags, 67);
                assert!(!block.is_null());
                assert!(LocalSize(block) >= 67);
                WizardFree(block);
                assert_eq!(LocalSize(block), 0);
            }
        }
    }

    const TEST_CERT: &[u8] = &[
        0x30, 0x81, 0xcf, 0x02, 0x01, 0x01, 0x30, 0x02, 0x06, 0x00, 0x30, 0x15, 0x31, 0x13, 0x30,
        0x11, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61,
        0x6e, 0x67, 0x00, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x15, 0x31, 0x13, 0x30, 0x11,
        0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e,
        0x67, 0x00, 0x30, 0x5c, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01,
        0x01, 0x01, 0x05, 0x00, 0x03, 0x4b, 0x00, 0x30, 0x48, 0x02, 0x41, 0x00, 0xe2, 0x54, 0x3a,
        0xa7, 0x83, 0xb1, 0x27, 0x14, 0x3e, 0x59, 0xbb, 0xb4, 0x53, 0xe6, 0x1f, 0xe7, 0x5d, 0xf1,
        0x21, 0x68, 0xad, 0x85, 0x53, 0xdb, 0x6b, 0x1e, 0xeb, 0x65, 0x97, 0x03, 0x86, 0x60, 0xde,
        0xf3, 0x6c, 0x38, 0x75, 0xe0, 0x4c, 0x61, 0xbb, 0xbc, 0x62, 0x17, 0xa9, 0xcd, 0x79, 0x3f,
        0x21, 0x4e, 0x96, 0xcb, 0x0e, 0xdc, 0x61, 0x94, 0x30, 0x18, 0x10, 0x6b, 0xd0, 0x1c, 0x10,
        0x79, 0x02, 0x03, 0x01, 0x00, 0x01, 0xa3, 0x16, 0x30, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55,
        0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x08, 0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x01,
    ];

    fn wrap_tbs_as_x509_cert(tbs: &[u8]) -> Vec<u8> {
        // sigAlg = SEQUENCE { OID sha1WithRSAEncryption (1.2.840.113549.1.1.5), NULL }
        let sig_alg: &[u8] = &[
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05,
            0x00,
        ];
        // sigVal = BIT STRING { unused=0, 0x01, 0x02, 0x03, 0x04 }
        let sig_val: &[u8] = &[0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04];
        let body_len = tbs.len() + sig_alg.len() + sig_val.len();
        let mut out = Vec::with_capacity(body_len + 4);
        out.push(0x30);
        if body_len < 0x80 {
            out.push(body_len as u8);
        } else if body_len <= 0xFF {
            out.push(0x81);
            out.push(body_len as u8);
        } else {
            out.push(0x82);
            out.push((body_len >> 8) as u8);
            out.push((body_len & 0xFF) as u8);
        }
        out.extend_from_slice(tbs);
        out.extend_from_slice(sig_alg);
        out.extend_from_slice(sig_val);
        out
    }

    #[test]
    fn dialogs_validate_params_and_cancel_honestly() {
        unsafe {
            let cert_der = wrap_tbs_as_x509_cert(TEST_CERT);
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());

            // CryptUIDlgViewContext invalid type vs valid cert context
            assert_eq!(
                CryptUIDlgViewContext(99, cert, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            assert_eq!(
                CryptUIDlgViewContext(
                    CERT_STORE_CERTIFICATE_CONTEXT,
                    cert,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANCELLED);

            // CryptUIDlgViewCertificateW/A validation & ERROR_CANCELLED
            let mut changed = TRUE;
            let mut view_w: CryptUiViewCertificateStructW = std::mem::zeroed();
            view_w.dw_size = 4;
            assert_eq!(
                CryptUIDlgViewCertificateW(&view_w as *const _ as *const c_void, &mut changed),
                FALSE
            );
            assert_eq!(changed, FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            view_w.dw_size = std::mem::size_of::<CryptUiViewCertificateStructW>() as u32;
            view_w.p_cert_context = cert;
            assert_eq!(
                CryptUIDlgViewCertificateW(&view_w as *const _ as *const c_void, &mut changed),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANCELLED);

            // CryptUIDlgSelectCertificateFromStore
            let store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0x2000, std::ptr::null());
            assert!(!store.is_null());
            assert!(CryptUIDlgSelectCertificateFromStore(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null_mut(),
            )
            .is_null());
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);

            assert!(CryptUIDlgSelectCertificateFromStore(
                store,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null_mut(),
            )
            .is_null());
            assert_eq!(crate::teb::last_error(), ERROR_CANCELLED);

            // CryptUIWizDigitalSign
            let mut sign_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptUIWizDigitalSign(0, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), &mut sign_ctx),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CANCELLED);

            crypt32::CertCloseStore(store, 0);
            crypt32::CertFreeCertificateContext(cert);
        }
    }

    #[test]
    fn wiz_import_and_export_no_ui_roundtrip() {
        unsafe {
            let cert_der = wrap_tbs_as_x509_cert(TEST_CERT);
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());

            // 1. Validate ALLOW mismatch -> E_INVALIDARG
            let src_bad = CryptUiWizImportSrcInfo {
                dw_size: std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32,
                dw_subject_choice: CRYPTUI_WIZ_IMPORT_SUBJECT_CERT_CONTEXT,
                subject: cert,
                dw_flags: 0,
                pwsz_password: std::ptr::null(),
            };
            assert_eq!(
                CryptUIWizImport(
                    CRYPTUI_WIZ_NO_UI | CRYPTUI_WIZ_IMPORT_ALLOW_CRL,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &src_bad as *const _ as *const c_void,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);

            // 2. Import cert context into memory store
            let mem_store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0x2000, std::ptr::null());
            assert!(!mem_store.is_null());
            assert_eq!(
                CryptUIWizImport(
                    CRYPTUI_WIZ_NO_UI | CRYPTUI_WIZ_IMPORT_ALLOW_CERT,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &src_bad as *const _ as *const c_void,
                    mem_store,
                ),
                TRUE
            );
            let found = crypt32::CertEnumCertificatesInStore(mem_store, std::ptr::null_mut());
            assert!(!found.is_null());
            crypt32::CertFreeCertificateContext(found);

            // 3. Export cert as Base64 PEM to temp file, then re-import from file!
            let tmp_path = std::env::temp_dir()
                .join(format!("port_factory_cryptui_test_{}.pem", std::process::id()));
            let w_path = crate::strings::to_wide_z(&tmp_path.to_string_lossy());
            let exp_info = CryptUiWizExportInfo {
                dw_size: std::mem::size_of::<CryptUiWizExportInfo>() as u32,
                pwsz_export_file_name: w_path.as_ptr(),
                dw_subject_choice: CRYPTUI_WIZ_EXPORT_CERT_CONTEXT,
                subject: cert,
                c_stores: 0,
                rgh_stores: std::ptr::null(),
            };
            let mut exp_ctx = CryptUiWizExportCertContextInfo {
                dw_size: std::mem::size_of::<CryptUiWizExportCertContextInfo>() as u32,
                dw_export_format: CRYPTUI_WIZ_EXPORT_FORMAT_BASE64,
                f_export_chain: FALSE,
                f_export_private_keys: FALSE,
                pwsz_password: std::ptr::null(),
                f_strong_encryption: FALSE,
            };
            assert_eq!(
                CryptUIWizExport(
                    CRYPTUI_WIZ_NO_UI,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &exp_info as *const _ as *const c_void,
                    &mut exp_ctx as *mut _ as *mut c_void,
                ),
                TRUE
            );
            let pem_text = std::fs::read_to_string(&tmp_path).unwrap();
            assert!(pem_text.contains("BEGIN CERTIFICATE"));

            let mem_store2 = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0x2000, std::ptr::null());
            let file_src = CryptUiWizImportSrcInfo {
                dw_size: std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32,
                dw_subject_choice: CRYPTUI_WIZ_IMPORT_SUBJECT_FILE,
                subject: w_path.as_ptr() as *const c_void,
                dw_flags: 0,
                pwsz_password: std::ptr::null(),
            };
            assert_eq!(
                CryptUIWizImport(
                    CRYPTUI_WIZ_NO_UI,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &file_src as *const _ as *const c_void,
                    mem_store2,
                ),
                TRUE
            );
            let imported = crypt32::CertEnumCertificatesInStore(mem_store2, std::ptr::null_mut());
            assert!(!imported.is_null());
            crypt32::CertFreeCertificateContext(imported);

            crypt32::CertCloseStore(mem_store2, 0);
            crypt32::CertCloseStore(mem_store, 0);
            crypt32::CertFreeCertificateContext(cert);
            let _ = std::fs::remove_file(&tmp_path);
        }
    }

    #[test]
    fn short_dw_size_validation_and_honest_crl_import_error() {
        unsafe {
            // 1. Pass only a 4-byte buffer with invalid dwSize to every size-validated API
            // (must reject on offset-0 u32 read without over-reading the full struct).
            let short_sz = 4u32;
            let short_ptr = &short_sz as *const u32 as *const c_void;
            assert_eq!(CryptUIDlgViewCertificateW(short_ptr, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CryptUIDlgViewCertificateA(short_ptr, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CryptUIDlgCertMgr(short_ptr), FALSE);
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            assert_eq!(
                CryptUIWizExport(
                    CRYPTUI_WIZ_NO_UI,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    short_ptr,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);

            let cert_der = wrap_tbs_as_x509_cert(TEST_CERT);
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());
            let w_dummy = crate::strings::to_wide_z("dummy.cer");
            let exp_info = CryptUiWizExportInfo {
                dw_size: std::mem::size_of::<CryptUiWizExportInfo>() as u32,
                pwsz_export_file_name: w_dummy.as_ptr(),
                dw_subject_choice: CRYPTUI_WIZ_EXPORT_CERT_CONTEXT,
                subject: cert,
                c_stores: 0,
                rgh_stores: std::ptr::null(),
            };
            let mut short_ctx_sz = 4u32;
            assert_eq!(
                CryptUIWizExport(
                    CRYPTUI_WIZ_NO_UI,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &exp_info as *const _ as *const c_void,
                    &mut short_ctx_sz as *mut u32 as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);

            // 2. CryptUIWizImport for CRL/CTL contexts must fail honestly with ERROR_NOT_SUPPORTED (no fake TRUE)
            let crl_src = CryptUiWizImportSrcInfo {
                dw_size: std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32,
                dw_subject_choice: CRYPTUI_WIZ_IMPORT_SUBJECT_CRL_CONTEXT,
                subject: cert,
                dw_flags: 0,
                pwsz_password: std::ptr::null(),
            };
            assert_eq!(
                CryptUIWizImport(
                    CRYPTUI_WIZ_NO_UI | CRYPTUI_WIZ_IMPORT_ALLOW_CRL,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &crl_src as *const _ as *const c_void,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            let ctl_src = CryptUiWizImportSrcInfo {
                dw_size: std::mem::size_of::<CryptUiWizImportSrcInfo>() as u32,
                dw_subject_choice: CRYPTUI_WIZ_IMPORT_SUBJECT_CTL_CONTEXT,
                subject: cert,
                dw_flags: 0,
                pwsz_password: std::ptr::null(),
            };
            assert_eq!(
                CryptUIWizImport(
                    CRYPTUI_WIZ_NO_UI | CRYPTUI_WIZ_IMPORT_ALLOW_CTL,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &ctl_src as *const _ as *const c_void,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            crypt32::CertFreeCertificateContext(cert);
        }
    }
}
