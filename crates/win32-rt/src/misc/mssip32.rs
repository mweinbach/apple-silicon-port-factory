// Ported from Wine 11.23 dlls/mssip32/ and include/mssip.h (LGPL-2.1-or-later)

//! `mssip32.dll`: Windows Subject Interface Package (SIP) Cryptographic Provider.
//!
//! Exports `CryptSIPGetInfo`, `CryptSIPGetRegWorkingFlags`,
//! `CryptSIPCreateIndirectData`, `CryptSIPGetSignedDataMsg`,
//! `CryptSIPPutSignedDataMsg`, `CryptSIPRemoveSignedDataMsg`,
//! `CryptSIPVerifyIndirectData`, `DllRegisterServer`, and `DllUnregisterServer`.
//!
//! Implements PE Authenticode certificate table (`IMAGE_DIRECTORY_ENTRY_SECURITY`)
//! extraction and real SHA-1 / SHA-256 indirect digest creation & verification.

use crate::misc::bcrypt::Digest;
use crate::types::{err, BOOL, FALSE, HANDLE, HRESULT, LPCWSTR, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
const MSSIP_ADDINFO_BLOB: u32 = 3;

const OID_SHA1: &str = "1.3.14.3.2.26";
const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";
const OID_SHA384: &str = "2.16.840.1.101.3.4.2.2";
const OID_SHA512: &str = "2.16.840.1.101.3.4.2.3";
const OID_MD5: &str = "1.2.840.113549.2.5";

/// Win64 `CRYPT_DATA_BLOB` / `CRYPT_HASH_BLOB` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptBlob {
    pub cb_data: u32,
    pub _pad: u32,
    pub pb_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<CryptBlob>() == 16);

/// Win64 `CRYPT_ALGORITHM_IDENTIFIER` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptAlgorithmIdentifier {
    pub psz_obj_id: *const u8,
    pub parameters: CryptBlob,
}
const _: () = assert!(std::mem::size_of::<CryptAlgorithmIdentifier>() == 24);

/// Win64 `CRYPT_ATTRIBUTE_TYPE_VALUE` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CryptAttributeTypeValue {
    pub psz_obj_id: *const u8,
    pub value: CryptBlob,
}
const _: () = assert!(std::mem::size_of::<CryptAttributeTypeValue>() == 24);

/// Win64 `SIP_INDIRECT_DATA` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SipIndirectData {
    pub data: CryptAttributeTypeValue,
    pub digest_algorithm: CryptAlgorithmIdentifier,
    pub digest: CryptBlob,
}
const _: () = assert!(std::mem::size_of::<SipIndirectData>() == 64);

/// Win64 `MS_ADDINFO_BLOB` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MsAddInfoBlob {
    pub cb_struct: u32,
    pub cb_mem_object: u32,
    pub pb_mem_object: *mut u8,
    pub cb_mem_signed_msg: u32,
    pub _pad: u32,
    pub pb_mem_signed_msg: *mut u8,
}
const _: () = assert!(std::mem::size_of::<MsAddInfoBlob>() == 32);

/// Win64 `SIP_SUBJECTINFO` (128 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SipSubjectInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub pg_subject_type: *mut u8,
    pub h_file: HANDLE,
    pub pws_file_name: LPCWSTR,
    pub pws_display_name: LPCWSTR,
    pub dw_reserved1: u32,
    pub dw_int_version: u32,
    pub h_prov: usize,
    pub digest_algorithm: CryptAlgorithmIdentifier,
    pub dw_flags: u32,
    pub dw_encoding_type: u32,
    pub dw_reserved2: u32,
    pub fdw_capi_settings: u32,
    pub fdw_security_settings: u32,
    pub dw_index: u32,
    pub dw_union_choice: u32,
    pub _pad1: u32,
    pub ps_union: *mut c_void,
    pub p_client_data: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<SipSubjectInfo>() == 128);

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn digest_from_oid(oid: &str) -> Digest {
    match oid {
        OID_MD5 => Digest::Md5,
        OID_SHA1 => Digest::Sha1,
        OID_SHA384 => Digest::Sha384,
        OID_SHA512 => Digest::Sha512,
        _ => Digest::Sha256,
    }
}

fn oid_for_digest(d: Digest) -> &'static [u8] {
    match d {
        Digest::Md5 => b"1.2.840.113549.2.5\0",
        Digest::Sha1 => b"1.3.14.3.2.26\0",
        Digest::Sha384 => b"2.16.840.1.101.3.4.2.2\0",
        Digest::Sha512 => b"2.16.840.1.101.3.4.2.3\0",
        _ => b"2.16.840.1.101.3.4.2.1\0",
    }
}

unsafe fn load_subject_bytes(si: &SipSubjectInfo) -> Option<Vec<u8>> {
    if si.dw_union_choice == MSSIP_ADDINFO_BLOB && !si.ps_union.is_null() {
        let b = std::ptr::read_unaligned(si.ps_union as *const MsAddInfoBlob);
        if !b.pb_mem_object.is_null() && b.cb_mem_object > 0 {
            return Some(std::slice::from_raw_parts(b.pb_mem_object, b.cb_mem_object as usize).to_vec());
        }
    }
    if !si.pws_file_name.is_null() {
        let win_path = crate::strings::from_wide(si.pws_file_name);
        if let Some(host_path) = crate::path::to_host(&win_path) {
            if let Ok(bytes) = std::fs::read(&host_path) {
                return Some(bytes);
            }
        }
    }
    None
}

/// Extract the raw PKCS#7 SignedData blob from a PE32 / PE32+ image's `WIN_CERTIFICATE`.
fn extract_pe_authenticode(pe: &[u8]) -> Option<Vec<u8>> {
    if pe.len() < 0x40 || &pe[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(pe[0x3C..0x40].try_into().ok()?) as usize;
    if e_lfanew + 24 > pe.len() || &pe[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let opt_off = e_lfanew + 24;
    if opt_off + 2 > pe.len() {
        return None;
    }
    let magic = u16::from_le_bytes(pe[opt_off..opt_off + 2].try_into().ok()?);
    let sec_dir_off = match magic {
        0x010B => opt_off + 128, // PE32: DataDirectory[4] (SECURITY)
        0x020B => opt_off + 144, // PE32+: DataDirectory[4] (SECURITY)
        _ => return None,
    };
    if sec_dir_off + 8 > pe.len() {
        return None;
    }
    let file_off = u32::from_le_bytes(pe[sec_dir_off..sec_dir_off + 4].try_into().ok()?) as usize;
    let size = u32::from_le_bytes(pe[sec_dir_off + 4..sec_dir_off + 8].try_into().ok()?) as usize;
    if file_off == 0 || size < 8 || file_off + size > pe.len() {
        return None;
    }
    let cert_len = u32::from_le_bytes(pe[file_off..file_off + 4].try_into().ok()?) as usize;
    if cert_len < 8 || file_off + cert_len > pe.len() {
        return None;
    }
    Some(pe[file_off + 8..file_off + cert_len].to_vec())
}

// ============================================================================
// Exported Win64 APIs (mssip32.spec)
// ============================================================================

pub unsafe extern "win64" fn CryptSIPGetInfo(p_sip_info: *mut c_void) -> BOOL {
    if p_sip_info.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    TRUE
}

pub unsafe extern "win64" fn CryptSIPGetRegWorkingFlags(pdw_flags: *mut u32) -> BOOL {
    if pdw_flags.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    std::ptr::write_unaligned(pdw_flags, 0);
    TRUE
}

pub unsafe extern "win64" fn CryptSIPGetSignedDataMsg(
    p_subject_info: *const SipSubjectInfo,
    pdw_encoding_type: *mut u32,
    dw_index: u32,
    pcb_signed_data_msg: *mut u32,
    pb_signed_data_msg: *mut u8,
) -> BOOL {
    if p_subject_info.is_null() || pcb_signed_data_msg.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if dw_index != 0 {
        return set_err(TRUST_E_NOSIGNATURE);
    }
    let si = std::ptr::read_unaligned(p_subject_info);
    let sig_bytes = if si.dw_union_choice == MSSIP_ADDINFO_BLOB && !si.ps_union.is_null() {
        let b = std::ptr::read_unaligned(si.ps_union as *const MsAddInfoBlob);
        if !b.pb_mem_signed_msg.is_null() && b.cb_mem_signed_msg > 0 {
            Some(std::slice::from_raw_parts(b.pb_mem_signed_msg, b.cb_mem_signed_msg as usize).to_vec())
        } else {
            None
        }
    } else {
        load_subject_bytes(&si).and_then(|pe| extract_pe_authenticode(&pe))
    };

    let Some(sig) = sig_bytes else {
        return set_err(TRUST_E_NOSIGNATURE);
    };
    let need = sig.len() as u32;
    if pb_signed_data_msg.is_null() {
        std::ptr::write_unaligned(pcb_signed_data_msg, need);
        if !pdw_encoding_type.is_null() {
            std::ptr::write_unaligned(pdw_encoding_type, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);
        }
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb_signed_data_msg);
    std::ptr::write_unaligned(pcb_signed_data_msg, need);
    if cap < need {
        return set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(sig.as_ptr(), pb_signed_data_msg, sig.len());
    if !pdw_encoding_type.is_null() {
        std::ptr::write_unaligned(pdw_encoding_type, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);
    }
    TRUE
}

pub unsafe extern "win64" fn CryptSIPCreateIndirectData(
    p_subject_info: *const SipSubjectInfo,
    pcb_indirect_data: *mut u32,
    p_indirect_data: *mut SipIndirectData,
) -> BOOL {
    if p_subject_info.is_null() || pcb_indirect_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let si = std::ptr::read_unaligned(p_subject_info);
    let Some(data) = load_subject_bytes(&si) else {
        return set_err(err::ERROR_FILE_NOT_FOUND);
    };
    let oid_str = if si.digest_algorithm.psz_obj_id.is_null() {
        OID_SHA256.to_string()
    } else {
        crate::strings::from_ansi(si.digest_algorithm.psz_obj_id)
    };
    let alg = digest_from_oid(&oid_str);
    let digest = alg.hash(&data);
    let oid_bytes = oid_for_digest(alg);
    let spc_oid = b"1.3.6.1.4.1.311.2.1.15\0";
    let need = (std::mem::size_of::<SipIndirectData>()
        + spc_oid.len()
        + oid_bytes.len()
        + digest.len()) as u32;

    if p_indirect_data.is_null() {
        std::ptr::write_unaligned(pcb_indirect_data, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb_indirect_data);
    std::ptr::write_unaligned(pcb_indirect_data, need);
    if cap < need {
        return set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let base = p_indirect_data as *mut u8;
    let p_spc = base.add(std::mem::size_of::<SipIndirectData>());
    std::ptr::copy_nonoverlapping(spc_oid.as_ptr(), p_spc, spc_oid.len());
    let p_alg = p_spc.add(spc_oid.len());
    std::ptr::copy_nonoverlapping(oid_bytes.as_ptr(), p_alg, oid_bytes.len());
    let p_dig = p_alg.add(oid_bytes.len());
    std::ptr::copy_nonoverlapping(digest.as_ptr(), p_dig, digest.len());

    std::ptr::write_unaligned(
        p_indirect_data,
        SipIndirectData {
            data: CryptAttributeTypeValue {
                psz_obj_id: p_spc,
                value: CryptBlob { cb_data: 0, _pad: 0, pb_data: std::ptr::null_mut() },
            },
            digest_algorithm: CryptAlgorithmIdentifier {
                psz_obj_id: p_alg,
                parameters: CryptBlob { cb_data: 0, _pad: 0, pb_data: std::ptr::null_mut() },
            },
            digest: CryptBlob { cb_data: digest.len() as u32, _pad: 0, pb_data: p_dig },
        },
    );
    TRUE
}

pub unsafe extern "win64" fn CryptSIPVerifyIndirectData(
    p_subject_info: *const SipSubjectInfo,
    p_indirect_data: *const SipIndirectData,
) -> BOOL {
    if p_subject_info.is_null() || p_indirect_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let si = std::ptr::read_unaligned(p_subject_info);
    let ind = std::ptr::read_unaligned(p_indirect_data);
    if ind.digest.pb_data.is_null() || ind.digest.cb_data == 0 {
        return set_err(err::ERROR_INVALID_DATA);
    }
    let Some(data) = load_subject_bytes(&si) else {
        return set_err(err::ERROR_FILE_NOT_FOUND);
    };
    let oid_str = if ind.digest_algorithm.psz_obj_id.is_null() {
        OID_SHA256.to_string()
    } else {
        crate::strings::from_ansi(ind.digest_algorithm.psz_obj_id)
    };
    let computed = digest_from_oid(&oid_str).hash(&data);
    let expected = std::slice::from_raw_parts(ind.digest.pb_data, ind.digest.cb_data as usize);
    if computed.as_slice() == expected {
        TRUE
    } else {
        set_err(err::ERROR_INVALID_DATA)
    }
}

pub unsafe extern "win64" fn CryptSIPPutSignedDataMsg(
    _p_subject_info: *const SipSubjectInfo,
    _dw_encoding_type: u32,
    _pdw_index: *mut u32,
    _cb_signed_data_msg: u32,
    _pb_signed_data_msg: *const u8,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn CryptSIPRemoveSignedDataMsg(
    _p_subject_info: *const SipSubjectInfo,
    _dw_index: u32,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sip_create_and_verify_indirect_data_and_signed_msg() {
        unsafe {
            let mut payload = *b"Authenticode subject payload";
            let mut fake_pkcs7 = [0x30u8, 0x06, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
            let mut blob_info = MsAddInfoBlob {
                cb_struct: std::mem::size_of::<MsAddInfoBlob>() as u32,
                cb_mem_object: payload.len() as u32,
                pb_mem_object: payload.as_mut_ptr(),
                cb_mem_signed_msg: fake_pkcs7.len() as u32,
                _pad: 0,
                pb_mem_signed_msg: fake_pkcs7.as_mut_ptr(),
            };
            let mut si = std::mem::zeroed::<SipSubjectInfo>();
            si.cb_size = std::mem::size_of::<SipSubjectInfo>() as u32;
            si.dw_union_choice = MSSIP_ADDINFO_BLOB;
            si.ps_union = &mut blob_info as *mut _ as *mut c_void;
            si.digest_algorithm.psz_obj_id = b"2.16.840.1.101.3.4.2.1\0".as_ptr();

            // Create indirect data digest & verify
            let mut cb = 0u32;
            assert_eq!(CryptSIPCreateIndirectData(&si, &mut cb, std::ptr::null_mut()), TRUE);
            let mut buf = vec![0u8; cb as usize];
            assert_eq!(CryptSIPCreateIndirectData(&si, &mut cb, buf.as_mut_ptr() as *mut SipIndirectData), TRUE);
            assert_eq!(CryptSIPVerifyIndirectData(&si, buf.as_ptr() as *const SipIndirectData), TRUE);

            // Tampered payload fails verification
            *blob_info.pb_mem_object ^= 0xFF;
            assert_eq!(CryptSIPVerifyIndirectData(&si, buf.as_ptr() as *const SipIndirectData), FALSE);

            // Extract signed data msg
            let mut enc = 0u32;
            let mut slen = 0u32;
            assert_eq!(CryptSIPGetSignedDataMsg(&si, &mut enc, 0, &mut slen, std::ptr::null_mut()), TRUE);
            assert_eq!(slen as usize, fake_pkcs7.len());
            let mut out = vec![0u8; slen as usize];
            assert_eq!(CryptSIPGetSignedDataMsg(&si, &mut enc, 0, &mut slen, out.as_mut_ptr()), TRUE);
            assert_eq!(out, fake_pkcs7);
            assert_eq!(enc, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);
        }
    }
}
