// Ported from Wine 11.23 dlls/cryptdlg/ and include/cryptdlg.h (LGPL-2.1-or-later)

//! `cryptdlg.dll`: Windows Certificate Dialogs, Friendly Names & Trust Policy.
//!
//! Exports all 21 ordinals (1..21) from `cryptdlg.spec`, including
//! `GetFriendlyNameOfCertA/W`, `CertViewPropertiesA/W`, `CertTrustInit`,
//! `CertTrustFinalPolicy`, `CertTrustCertPolicy`, `CertTrustCleanup`,
//! `FormatVerisignExtension`, `DllRegisterServer`, and `DllUnregisterServer`.

use crate::misc::{crypt32, cryptui};
use crate::types::{err, BOOL, E_INVALIDARG, E_NOTIMPL, FALSE, HRESULT, HWND, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_FALSE, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "CertConfigureTrustA"),
    (2, "CertConfigureTrustW"),
    (3, "CertTrustCertPolicy"),
    (4, "CertTrustCleanup"),
    (5, "CertTrustFinalPolicy"),
    (6, "CertTrustInit"),
    (7, "DecodeAttrSequence"),
    (8, "DecodeRecipientID"),
    (9, "EncodeAttrSequence"),
    (10, "EncodeRecipientID"),
    (11, "FormatPKIXEmailProtection"),
    (12, "FormatVerisignExtension"),
    (13, "CertModifyCertificatesToTrust"),
    (14, "CertSelectCertificateA"),
    (15, "CertSelectCertificateW"),
    (16, "CertViewPropertiesA"),
    (17, "CertViewPropertiesW"),
    (18, "DllRegisterServer"),
    (19, "DllUnregisterServer"),
    (20, "GetFriendlyNameOfCertA"),
    (21, "GetFriendlyNameOfCertW"),
];

const CERT_NAME_FRIENDLY_DISPLAY_TYPE: u32 = 5;
const CRYPT_FORMAT_STR_MULTI_LINE: u32 = 0x0001;

/// Win64 `CERT_VIEWPROPERTIES_STRUCT_A` / `_W` prefix fields.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CertViewPropertiesW {
    pub dw_size: u32,
    pub _pad0: u32,
    pub hwnd_parent: HWND,
    pub h_instance: *mut c_void,
    pub dw_flags: u32,
    pub _pad1: u32,
    pub sz_title: LPCWSTR,
    pub p_cert_context: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CertViewPropertiesA {
    pub dw_size: u32,
    pub _pad0: u32,
    pub hwnd_parent: HWND,
    pub h_instance: *mut c_void,
    pub dw_flags: u32,
    pub _pad1: u32,
    pub sz_title: LPCSTR,
    pub p_cert_context: *const c_void,
}

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

/// Minimal DER TLV reader for `FormatVerisignExtension` (`X509_CERT_POLICIES`).
fn parse_der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if input.len() < 2 {
        return None;
    }
    let tag = input[0];
    let b1 = input[1];
    let (len, hdr_len) = if (b1 & 0x80) == 0 {
        (b1 as usize, 2usize)
    } else {
        let n = (b1 & 0x7F) as usize;
        if n == 0 || n > 4 || 2 + n > input.len() {
            return None;
        }
        let mut v = 0usize;
        for &b in &input[2..2 + n] {
            v = (v << 8) | (b as usize);
        }
        (v, 2 + n)
    };
    let end = hdr_len.checked_add(len)?;
    if end > input.len() {
        return None;
    }
    Some((tag, &input[hdr_len..end], &input[end..]))
}

fn decode_der_oid(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let mut arcs = Vec::new();
    let mut i = 0usize;
    let mut first = true;
    while i < bytes.len() {
        let mut val = 0u32;
        for _ in 0..5 {
            if i >= bytes.len() {
                return None;
            }
            let b = bytes[i];
            i += 1;
            val = (val << 7) | ((b & 0x7F) as u32);
            if (b & 0x80) == 0 {
                break;
            }
        }
        if first {
            first = false;
            if val < 40 {
                arcs.push(0);
                arcs.push(val);
            } else if val < 80 {
                arcs.push(1);
                arcs.push(val - 40);
            } else {
                arcs.push(2);
                arcs.push(val - 80);
            }
        } else {
            arcs.push(val);
        }
    }
    Some(arcs.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("."))
}

fn format_cert_policies(der: &[u8], multi_line: bool) -> Option<String> {
    let (tag, mut rest, _) = parse_der_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let hsep = if multi_line { ":\r\n" } else { ": " };
    let sep = if multi_line { "\r\n" } else { ", " };
    let ind = if multi_line { "     " } else { "" };
    let mut out = String::new();
    let mut idx = 1usize;
    while !rest.is_empty() {
        let (ptag, pbody, next) = parse_der_tlv(rest)?;
        rest = next;
        if ptag != 0x30 {
            return None;
        }
        let (otag, obody, mut qrest) = parse_der_tlv(pbody)?;
        if otag != 0x06 {
            return None;
        }
        let oid = decode_der_oid(obody)?;
        out.push_str(&format!("[{idx}]Certificate Policy{hsep}{ind}Policy Identifier={oid}{sep}"));
        if let Some((0x30, mut qseq, _)) = parse_der_tlv(qrest) {
            let mut qidx = 1usize;
            while !qseq.is_empty() {
                if let Some((0x30, qbody, qnext)) = parse_der_tlv(qseq) {
                    qseq = qnext;
                    if let Some((0x06, qoid_b, qval)) = parse_der_tlv(qbody) {
                        let qoid = decode_der_oid(qoid_b).unwrap_or_default();
                        let label = match qoid.as_str() {
                            "1.3.6.1.5.5.7.2.1" => "CPS",
                            "1.3.6.1.5.5.7.2.2" => "User Notice",
                            other => other,
                        };
                        let hex = qval.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
                        out.push_str(&format!(
                            "{ind}[{idx},{qidx}]Policy Qualifier Info{hsep}{ind}{ind}Policy Qualifier Id={label}{sep}{ind}{ind}Qualifier{hsep}{hex}{sep}"
                        ));
                    }
                    qidx += 1;
                } else {
                    break;
                }
            }
            qrest = &[];
        }
        let _ = qrest;
        idx += 1;
    }
    Some(out)
}

// ============================================================================
// Exported Win64 APIs (cryptdlg.spec, ordinals 1..21)
// ============================================================================

pub unsafe extern "win64" fn GetFriendlyNameOfCertA(
    pccert: *const c_void,
    pch_buffer: LPSTR,
    cch_buffer: u32,
) -> u32 {
    crypt32::CertGetNameStringA(
        pccert as *mut c_void,
        CERT_NAME_FRIENDLY_DISPLAY_TYPE,
        0,
        std::ptr::null_mut(),
        pch_buffer,
        cch_buffer,
    )
}

pub unsafe extern "win64" fn GetFriendlyNameOfCertW(
    pccert: *const c_void,
    pch_buffer: LPWSTR,
    cch_buffer: u32,
) -> u32 {
    crypt32::CertGetNameStringW(
        pccert as *mut c_void,
        CERT_NAME_FRIENDLY_DISPLAY_TYPE,
        0,
        std::ptr::null_mut(),
        pch_buffer,
        cch_buffer,
    )
}

pub unsafe extern "win64" fn CertTrustInit(p_prov_data: *const u8) -> HRESULT {
    if p_prov_data.is_null() {
        return S_FALSE;
    }
    // Win64 CRYPT_PROVIDER_DATA: cdwTrustStepErrors (u32) at offset 72,
    // 4 bytes padding, padwTrustStepErrors (*mut u32) at offset 80.
    let cdw_step_errs = std::ptr::read_unaligned(p_prov_data.add(72) as *const u32);
    if cdw_step_errs == 0 {
        return S_FALSE;
    }
    let p_step_errs = std::ptr::read_unaligned(p_prov_data.add(80) as *const *const u32);
    if !p_step_errs.is_null() && std::ptr::read_unaligned(p_step_errs) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn CertTrustCertPolicy(
    _p_prov_data: *mut c_void,
    _idx_signer: u32,
    _f_counter_signer_chain: BOOL,
    _idx_counter_signer: u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn CertTrustCleanup(_p_prov_data: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CertTrustFinalPolicy(p_prov_data: *mut c_void) -> HRESULT {
    if p_prov_data.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn CertViewPropertiesW(info: *const CertViewPropertiesW) -> BOOL {
    if info.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let v = std::ptr::read_unaligned(info);
    if v.p_cert_context.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let ui = cryptui::CryptUiViewCertificateStructW {
        dw_size: std::mem::size_of::<cryptui::CryptUiViewCertificateStructW>() as u32,
        hwnd_parent: v.hwnd_parent,
        dw_flags: 0x0000_0008, // CRYPTUI_DISABLE_ADDTOSTORE
        sz_title: v.sz_title,
        p_cert_context: v.p_cert_context,
        rgsz_purposes: std::ptr::null(),
        c_purposes: 0,
        h_wvt_state_data: std::ptr::null(),
        fp_crypt_provider_data_trusted_usage: TRUE,
        idx_signer: 0,
        idx_cert: 0,
        f_counter_signer: FALSE,
        idx_counter_signer: 0,
        c_stores: 0,
        rgh_stores: std::ptr::null(),
        c_prop_sheet_pages: 0,
        rg_prop_sheet_pages: std::ptr::null(),
        n_start_page: 0,
    };
    let mut changed = FALSE;
    cryptui::CryptUIDlgViewCertificateW(&ui as *const _ as *const c_void, &mut changed)
}

pub unsafe extern "win64" fn CertViewPropertiesA(info: *const CertViewPropertiesA) -> BOOL {
    if info.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let a = std::ptr::read_unaligned(info);
    let title_w = crate::strings::from_ansi_opt(a.sz_title).map(|s| crate::strings::to_wide_z(&s));
    let w = CertViewPropertiesW {
        dw_size: std::mem::size_of::<CertViewPropertiesW>() as u32,
        _pad0: 0,
        hwnd_parent: a.hwnd_parent,
        h_instance: a.h_instance,
        dw_flags: a.dw_flags,
        _pad1: 0,
        sz_title: title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        p_cert_context: a.p_cert_context,
    };
    CertViewPropertiesW(&w)
}

pub unsafe extern "win64" fn FormatVerisignExtension(
    _dw_cert_encoding_type: u32,
    _dw_format_type: u32,
    dw_format_str_type: u32,
    _p_format_struct: *mut c_void,
    _lpsz_struct_type: LPCSTR,
    pb_encoded: *const u8,
    cb_encoded: u32,
    pb_format: *mut c_void,
    pcb_format: *mut u32,
) -> BOOL {
    if cb_encoded == 0 || pb_encoded.is_null() || pcb_format.is_null() {
        return set_err(E_INVALIDARG as u32);
    }
    let der = std::slice::from_raw_parts(pb_encoded, cb_encoded as usize);
    let Some(text) = format_cert_policies(der, (dw_format_str_type & CRYPT_FORMAT_STR_MULTI_LINE) != 0) else {
        return set_err(err::ERROR_INVALID_DATA);
    };
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let need = (wide.len() * 2) as u32;
    if pb_format.is_null() {
        std::ptr::write_unaligned(pcb_format, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb_format);
    std::ptr::write_unaligned(pcb_format, need);
    if cap < need {
        return set_err(err::ERROR_MORE_DATA);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, pb_format as *mut u8, wide.len() * 2);
    TRUE
}

pub unsafe extern "win64" fn CertConfigureTrustA(_hwnd: HWND, _flags: u32) -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn CertConfigureTrustW(_hwnd: HWND, _flags: u32) -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn CertModifyCertificatesToTrust(_c: i32, _rg: *mut c_void, _purpose: LPCSTR, _hwnd: HWND, _store: *mut c_void) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CertSelectCertificateA(_info: *mut c_void) -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn CertSelectCertificateW(_info: *mut c_void) -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn DecodeAttrSequence() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn DecodeRecipientID() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn EncodeAttrSequence() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn EncodeRecipientID() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }
pub unsafe extern "win64" fn FormatPKIXEmailProtection() -> BOOL { set_err(err::ERROR_CALL_NOT_IMPLEMENTED) }

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_verisign_extension_and_cert_trust_init() {
        unsafe {
            // DER CertificatePolicies: SEQUENCE { SEQUENCE { OID 1.2.3.4 } }
            let der: [u8; 9] = [0x30, 0x07, 0x30, 0x05, 0x06, 0x03, 0x2A, 0x03, 0x04];
            let mut cb = 0u32;
            assert_eq!(
                FormatVerisignExtension(1, 0, 0, std::ptr::null_mut(), std::ptr::null(), der.as_ptr(), der.len() as u32, std::ptr::null_mut(), &mut cb),
                TRUE
            );
            assert!(cb >= 20);
            let mut buf = vec![0u16; (cb / 2) as usize];
            assert_eq!(
                FormatVerisignExtension(1, 0, 0, std::ptr::null_mut(), std::ptr::null(), der.as_ptr(), der.len() as u32, buf.as_mut_ptr() as *mut c_void, &mut cb),
                TRUE
            );
            let formatted = crate::strings::from_wide(buf.as_ptr());
            assert!(formatted.contains("1.2.3.4"));

            // CertTrustInit checks cdwTrustStepErrors at offset 72 and padwTrustStepErrors at offset 80.
            let mut prov_data = [0u8; 96];
            let mut step_errs = [0u32; 4];
            let step_ptr = step_errs.as_mut_ptr();
            std::ptr::write_unaligned(prov_data.as_mut_ptr().add(80) as *mut *const u32, step_ptr);
            // cdwTrustStepErrors == 0 => S_FALSE
            assert_eq!(CertTrustInit(prov_data.as_ptr()), S_FALSE);
            std::ptr::write_unaligned(prov_data.as_mut_ptr().add(72) as *mut u32, 4u32);
            assert_eq!(CertTrustInit(prov_data.as_ptr()), S_OK);
            std::ptr::write_unaligned(step_ptr, 1);
            assert_eq!(CertTrustInit(prov_data.as_ptr()), S_FALSE);

            // CertViewPropertiesW / A pass valid 120-byte CryptUiViewCertificateStructW
            assert_eq!(std::mem::size_of::<cryptui::CryptUiViewCertificateStructW>(), 120);
            let dummy_cert = 1usize as *const c_void;
            let info_a = CertViewPropertiesA {
                dw_size: std::mem::size_of::<CertViewPropertiesA>() as u32,
                _pad0: 0,
                hwnd_parent: std::ptr::null_mut(),
                h_instance: std::ptr::null_mut(),
                dw_flags: 0,
                _pad1: 0,
                sz_title: b"Test Cert\0".as_ptr(),
                p_cert_context: dummy_cert,
            };
            assert_eq!(CertViewPropertiesA(&info_a), FALSE);
            // Must reach CryptUIDlgViewCertificateW's headless ERROR_CANCELLED (1223), not ERROR_INVALID_PARAMETER (87).
            assert_eq!(crate::teb::last_error(), 1223);

            assert_eq!(ORDINALS.len(), 21);
        }
    }
}
