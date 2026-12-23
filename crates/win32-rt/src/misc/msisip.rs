// Ported from Wine 11.23 dlls/msisip/ (LGPL-2.1-or-later)

//! `msisip.dll`: Windows Installer (MSI/MSP/MST) Subject Interface Package.
//!
//! Exports all 8 ordinals (5..12) from `msisip.spec`, with a pure-Rust OLE
//! Compound Binary File Format (MS-CFB) reader supporting `MsiSIPIsMyTypeOfFile`
//! (matching `CLSID_MsiDatabase`, `CLSID_MsiPatch`, `CLSID_MsiTransform`) and
//! `MsiSIPGetSignedDataMsg` (extracting DER-encoded PKCS#7 signatures from the
//! `\x05DigitalSignature` stream).

use crate::misc::mssip32::{SipIndirectData, SipSubjectInfo};
use crate::types::{err, BOOL, FALSE, HRESULT, LPCWSTR, S_OK, TRUE};
use std::io::Read;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (5, "MsiSIPIsMyTypeOfFile"),
    (6, "MsiSIPGetSignedDataMsg"),
    (7, "MsiSIPPutSignedDataMsg"),
    (8, "MsiSIPRemoveSignedDataMsg"),
    (9, "MsiSIPCreateIndirectData"),
    (10, "MsiSIPVerifyIndirectData"),
    (11, "DllRegisterServer"),
    (12, "DllUnregisterServer"),
];

const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;

/// `{000c10f1-0000-0000-c000-000000000046}` (MSI SIP Subject GUID).
const MY_SUBJECT_GUID: [u8; 16] = [
    0xF1, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

const CLSID_MSI_TRANSFORM: [u8; 16] = [
    0x82, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const CLSID_MSI_DATABASE: [u8; 16] = [
    0x84, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const CLSID_MSI_PATCH: [u8; 16] = [
    0x86, 0x10, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

const DIGITAL_SIGNATURE_STREAM: &str = "/\u{0005}DigitalSignature";

/// Extract definite-length DER SEQUENCE (`0x30 ...`) prefix from a DigitalSignature stream.
fn extract_der_sequence(stream: &[u8]) -> Option<&[u8]> {
    if stream.len() < 2 || stream[0] != 0x30 {
        return None;
    }
    let b1 = stream[1];
    if b1 == 0x80 {
        return None; // Indefinite length unsupported per Wine msisip
    }
    let (hdr_len, data_len) = if (b1 & 0x80) != 0 {
        let n = (b1 & 0x7F) as usize;
        if n > 4 || 2 + n > stream.len() {
            return None;
        }
        let mut v = 0usize;
        for &b in &stream[2..2 + n] {
            v = (v << 8) | (b as usize);
        }
        (2 + n, v)
    } else {
        (2usize, b1 as usize)
    };
    let total = hdr_len.checked_add(data_len)?;
    stream.get(0..total)
}

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

// ============================================================================
// Exported Win64 APIs (msisip.spec, ordinals 5..12)
// ============================================================================

pub unsafe extern "win64" fn MsiSIPIsMyTypeOfFile(name: LPCWSTR, subject: *mut u8) -> BOOL {
    if name.is_null() || subject.is_null() {
        return FALSE;
    }
    let win_path = crate::strings::from_wide(name);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return FALSE;
    };
    let Ok(file) = std::fs::File::open(&host_path) else {
        return FALSE;
    };
    let Ok(cfb) = ms_cfb::CompoundFile::open(file) else {
        return FALSE;
    };
    let clsid = cfb.root_entry().clsid().to_bytes_le();
    if clsid == CLSID_MSI_DATABASE || clsid == CLSID_MSI_PATCH || clsid == CLSID_MSI_TRANSFORM {
        std::ptr::copy_nonoverlapping(MY_SUBJECT_GUID.as_ptr(), subject, 16);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn MsiSIPGetSignedDataMsg(
    p_subject_info: *const SipSubjectInfo,
    pdw_encoding_type: *mut u32,
    _dw_index: u32,
    pcb_signed_data_msg: *mut u32,
    pb_signed_data_msg: *mut u8,
) -> BOOL {
    if p_subject_info.is_null() || pcb_signed_data_msg.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let si = std::ptr::read_unaligned(p_subject_info);
    if si.pws_file_name.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let win_path = crate::strings::from_wide(si.pws_file_name);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return FALSE;
    };
    let Ok(file) = std::fs::File::open(&host_path) else {
        return FALSE;
    };
    let Ok(mut cfb) = ms_cfb::CompoundFile::open(file) else {
        return FALSE;
    };
    let Ok(mut entry) = cfb.open_stream(DIGITAL_SIGNATURE_STREAM) else {
        return FALSE;
    };
    let mut stream = Vec::new();
    if entry.read_to_end(&mut stream).is_err() {
        return FALSE;
    }
    let Some(sig) = extract_der_sequence(&stream) else {
        return FALSE;
    };
    let need = sig.len() as u32;
    if pb_signed_data_msg.is_null() {
        std::ptr::write_unaligned(pcb_signed_data_msg, need);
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

pub unsafe extern "win64" fn MsiSIPPutSignedDataMsg(
    _p_subject_info: *const SipSubjectInfo,
    _dw_encoding_type: u32,
    _pdw_index: *mut u32,
    _cb_signed_data_msg: u32,
    _pb_signed_data_msg: *const u8,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn MsiSIPRemoveSignedDataMsg(
    _p_subject_info: *const SipSubjectInfo,
    _dw_index: u32,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn MsiSIPCreateIndirectData(
    _p_subject_info: *const SipSubjectInfo,
    _pcb_indirect_data: *mut u32,
    _p_indirect_data: *mut SipIndirectData,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn MsiSIPVerifyIndirectData(
    _p_subject_info: *const SipSubjectInfo,
    _p_indirect_data: *const SipIndirectData,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid MS-CFB v3 file with Root Entry CLSID and a
    /// `\x05DigitalSignature` stream (plus an optional extra payload stream to
    /// exercise DIFAT chains past 109 FAT sectors).
    fn build_msi_cfb(clsid: &[u8; 16], sig_stream: &[u8], payload: Option<&[u8]>) -> Vec<u8> {
        use std::io::{Cursor, Write};
        let mut cf =
            ms_cfb::CompoundFile::create_with_version(ms_cfb::Version::V3, Cursor::new(Vec::new()))
                .unwrap();
        cf.set_storage_clsid("/", ms_cfb::Uuid::from_bytes_le(*clsid)).unwrap();
        cf.create_new_stream(DIGITAL_SIGNATURE_STREAM)
            .unwrap()
            .write_all(sig_stream)
            .unwrap();
        if let Some(extra) = payload {
            cf.create_new_stream("/Payload")
                .unwrap()
                .write_all(extra)
                .unwrap();
        }
        cf.flush().unwrap();
        cf.into_inner().into_inner()
    }

    #[test]
    fn msisip_recognizes_msi_and_extracts_digital_signature() {
        unsafe {
            let der_sig: [u8; 8] = [0x30, 0x06, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
            let tmp_dir = std::env::temp_dir().join(format!("msisip_test_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("M:\\MsiSipTest", &tmp_dir);

            let huge = vec![0x55u8; 110 * 128 * 512]; // >109 FAT sectors (DIFAT chain)
            for (name, extra) in [("sample.msi", None), ("large.msi", Some(huge.as_slice()))] {
                let cfb_bytes = build_msi_cfb(&CLSID_MSI_DATABASE, &der_sig, extra);
                std::fs::write(tmp_dir.join(name), &cfb_bytes).unwrap();
                let wpath = crate::strings::to_wide_z(&format!("M:\\MsiSipTest\\{name}"));
                let mut subj = [0u8; 16];
                assert_eq!(MsiSIPIsMyTypeOfFile(wpath.as_ptr(), subj.as_mut_ptr()), TRUE, "{name}");
                assert_eq!(subj, MY_SUBJECT_GUID);

                let mut si = std::mem::zeroed::<SipSubjectInfo>();
                si.cb_size = std::mem::size_of::<SipSubjectInfo>() as u32;
                si.pws_file_name = wpath.as_ptr();

                let mut enc = 0u32;
                let mut cb = 0u32;
                assert_eq!(
                    MsiSIPGetSignedDataMsg(&si, &mut enc, 0, &mut cb, std::ptr::null_mut()),
                    TRUE,
                    "{name}"
                );
                assert_eq!(cb as usize, der_sig.len());

                let mut out = vec![0u8; cb as usize];
                assert_eq!(
                    MsiSIPGetSignedDataMsg(&si, &mut enc, 0, &mut cb, out.as_mut_ptr()),
                    TRUE,
                    "{name}"
                );
                assert_eq!(out, der_sig);
                assert_eq!(enc, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);
            }

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }
}
