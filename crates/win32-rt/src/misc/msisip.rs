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

const CFBF_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;

// ============================================================================
// Pure-Rust MS-CFB (OLE Compound File) Reader
// ============================================================================

struct CfbFile<'a> {
    data: &'a [u8],
    sector_size: usize,
    mini_sector_size: usize,
    mini_cutoff: u32,
    first_dir_sector: u32,
    first_minifat_sector: u32,
    fat: Vec<u32>,
}

impl<'a> CfbFile<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if data.len() < 512 || data[0..8] != CFBF_MAGIC {
            return None;
        }
        let sector_shift = u16::from_le_bytes(data[30..32].try_into().ok()?);
        let mini_shift = u16::from_le_bytes(data[32..34].try_into().ok()?);
        if !(9..=12).contains(&sector_shift) || !(3..=9).contains(&mini_shift) {
            return None;
        }
        let sector_size = 1usize << sector_shift;
        let mini_sector_size = 1usize << mini_shift;
        let first_dir_sector = u32::from_le_bytes(data[48..52].try_into().ok()?);
        let mini_cutoff = u32::from_le_bytes(data[56..60].try_into().ok()?);
        let first_minifat_sector = u32::from_le_bytes(data[60..64].try_into().ok()?);

        // Read FAT sector indices from header DIFAT (up to 109 entries at offset 76..512).
        let mut fat = Vec::new();
        for i in 0..109 {
            let off = 76 + i * 4;
            let sect = u32::from_le_bytes(data[off..off + 4].try_into().ok()?);
            if sect == FREESECT || sect == ENDOFCHAIN {
                continue;
            }
            let s_off = (sect as usize + 1).checked_mul(sector_size)?;
            if s_off + sector_size > data.len() {
                break;
            }
            for chunk in data[s_off..s_off + sector_size].chunks_exact(4) {
                fat.push(u32::from_le_bytes(chunk.try_into().ok()?));
            }
        }

        Some(Self {
            data,
            sector_size,
            mini_sector_size,
            mini_cutoff,
            first_dir_sector,
            first_minifat_sector,
            fat,
        })
    }

    fn sector_slice(&self, sect: u32) -> Option<&'a [u8]> {
        let off = (sect as usize + 1).checked_mul(self.sector_size)?;
        let end = off.checked_add(self.sector_size)?;
        self.data.get(off..end)
    }

    fn read_chain(&self, start: u32, max_bytes: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut cur = start;
        let mut steps = 0usize;
        while cur != ENDOFCHAIN && cur != FREESECT && steps < 65_536 {
            let slice = self.sector_slice(cur)?;
            out.extend_from_slice(slice);
            if out.len() >= max_bytes {
                out.truncate(max_bytes);
                return Some(out);
            }
            cur = *self.fat.get(cur as usize).unwrap_or(&ENDOFCHAIN);
            steps += 1;
        }
        if out.len() > max_bytes {
            out.truncate(max_bytes);
        }
        Some(out)
    }

    fn dir_entries(&self) -> Vec<&'a [u8]> {
        let mut entries = Vec::new();
        let mut cur = self.first_dir_sector;
        let mut steps = 0usize;
        while cur != ENDOFCHAIN && cur != FREESECT && steps < 4096 {
            let Some(sect) = self.sector_slice(cur) else { break; };
            for e in sect.chunks_exact(128) {
                entries.push(e);
            }
            cur = *self.fat.get(cur as usize).unwrap_or(&ENDOFCHAIN);
            steps += 1;
        }
        entries
    }

    fn root_clsid(&self) -> Option<[u8; 16]> {
        let entries = self.dir_entries();
        let root = entries.first()?;
        if root[66] != 5 {
            // 5 = Root Storage Object
            return None;
        }
        root[80..96].try_into().ok()
    }

    fn read_stream(&self, target_name: &str) -> Option<Vec<u8>> {
        let entries = self.dir_entries();
        let root = *entries.first()?;
        let root_start = u32::from_le_bytes(root[116..120].try_into().ok()?);
        let root_size = u32::from_le_bytes(root[120..124].try_into().ok()?) as usize;

        for e in &entries[1..] {
            if e[66] != 2 {
                // 2 = Stream Object
                continue;
            }
            let name_bytes = u16::from_le_bytes(e[64..66].try_into().ok()?) as usize;
            if name_bytes < 2 || name_bytes > 64 || name_bytes % 2 != 0 {
                continue;
            }
            let u16_count = (name_bytes / 2) - 1;
            let mut w = Vec::with_capacity(u16_count);
            for i in 0..u16_count {
                w.push(u16::from_le_bytes([e[i * 2], e[i * 2 + 1]]));
            }
            let name = String::from_utf16_lossy(&w);
            if name != target_name {
                continue;
            }
            let start = u32::from_le_bytes(e[116..120].try_into().ok()?);
            let size = u32::from_le_bytes(e[120..124].try_into().ok()?);
            if size < self.mini_cutoff && self.first_minifat_sector != ENDOFCHAIN && root_start != ENDOFCHAIN {
                let mini_stream = self.read_chain(root_start, root_size)?;
                let mini_fat_bytes = self.read_chain(self.first_minifat_sector, usize::MAX)?;
                let mut mfat = Vec::with_capacity(mini_fat_bytes.len() / 4);
                for c in mini_fat_bytes.chunks_exact(4) {
                    mfat.push(u32::from_le_bytes(c.try_into().ok()?));
                }
                let mut out = Vec::new();
                let mut cur = start;
                let mut steps = 0usize;
                while cur != ENDOFCHAIN && cur != FREESECT && steps < 65_536 {
                    let m_off = (cur as usize).checked_mul(self.mini_sector_size)?;
                    let m_end = m_off.checked_add(self.mini_sector_size)?;
                    out.extend_from_slice(mini_stream.get(m_off..m_end)?);
                    if out.len() >= size as usize {
                        out.truncate(size as usize);
                        return Some(out);
                    }
                    cur = *mfat.get(cur as usize).unwrap_or(&ENDOFCHAIN);
                    steps += 1;
                }
                out.truncate(size as usize);
                return Some(out);
            }
            return self.read_chain(start, size as usize);
        }
        None
    }
}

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
    let Ok(bytes) = std::fs::read(&host_path) else {
        return FALSE;
    };
    let Some(cfb) = CfbFile::parse(&bytes) else {
        return FALSE;
    };
    let Some(clsid) = cfb.root_clsid() else {
        return FALSE;
    };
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
    let Ok(bytes) = std::fs::read(&host_path) else {
        return FALSE;
    };
    let Some(cfb) = CfbFile::parse(&bytes) else {
        return FALSE;
    };
    let Some(stream) = cfb.read_stream("\u{0005}DigitalSignature") else {
        return FALSE;
    };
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

    /// Build a minimal valid 4-sector (2048-byte) MS-CFB file with Root Entry CLSID
    /// and a `\x05DigitalSignature` stream stored in sector 2.
    fn build_minimal_msi_cfb(clsid: &[u8; 16], sig_stream: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 4 * 512];
        // Header (sector -1, offset 0..512)
        buf[0..8].copy_from_slice(&CFBF_MAGIC);
        buf[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
        buf[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
        buf[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little-endian BOM
        buf[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector_shift = 9 (512 bytes)
        buf[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini_shift = 6 (64 bytes)
        buf[44..48].copy_from_slice(&1u32.to_le_bytes()); // num FAT sectors = 1
        buf[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
        buf[56..60].copy_from_slice(&0u32.to_le_bytes()); // mini_cutoff = 0 (force regular FAT stream)
        buf[60..64].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // no mini FAT
        buf[68..72].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // no DIFAT chain
        // DIFAT[0] = sector 0, rest = FREESECT
        buf[76..80].copy_from_slice(&0u32.to_le_bytes());
        for i in 1..109 {
            buf[76 + i * 4..80 + i * 4].copy_from_slice(&FREESECT.to_le_bytes());
        }

        // Sector 0 (offset 512..1024): FAT
        let fat = &mut buf[512..1024];
        for c in fat.chunks_exact_mut(4) {
            c.copy_from_slice(&FREESECT.to_le_bytes());
        }
        fat[0..4].copy_from_slice(&0xFFFF_FFFDu32.to_le_bytes()); // FATSECT
        fat[4..8].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // dir sector 1
        fat[8..12].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // stream sector 2

        // Sector 1 (offset 1024..1536): Directory entries
        // Entry 0: Root Entry
        let root_name: Vec<u16> = "Root Entry\0".encode_utf16().collect();
        for (i, &w) in root_name.iter().enumerate() {
            buf[1024 + i * 2..1024 + i * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        buf[1024 + 64..1024 + 66].copy_from_slice(&((root_name.len() * 2) as u16).to_le_bytes());
        buf[1024 + 66] = 5; // Root Storage
        buf[1024 + 80..1024 + 96].copy_from_slice(clsid);
        buf[1024 + 116..1024 + 120].copy_from_slice(&ENDOFCHAIN.to_le_bytes());

        // Entry 1: \x05DigitalSignature stream
        let ds_off = 1024 + 128;
        let ds_name: Vec<u16> = "\u{0005}DigitalSignature\0".encode_utf16().collect();
        for (i, &w) in ds_name.iter().enumerate() {
            buf[ds_off + i * 2..ds_off + i * 2 + 2].copy_from_slice(&w.to_le_bytes());
        }
        buf[ds_off + 64..ds_off + 66].copy_from_slice(&((ds_name.len() * 2) as u16).to_le_bytes());
        buf[ds_off + 66] = 2; // Stream
        buf[ds_off + 116..ds_off + 120].copy_from_slice(&2u32.to_le_bytes()); // start sector 2
        buf[ds_off + 120..ds_off + 124].copy_from_slice(&(sig_stream.len() as u32).to_le_bytes());

        // Sector 2 (offset 1536..2048): stream content
        buf[1536..1536 + sig_stream.len()].copy_from_slice(sig_stream);
        buf
    }

    #[test]
    fn msisip_recognizes_msi_and_extracts_digital_signature() {
        unsafe {
            let der_sig: [u8; 8] = [0x30, 0x06, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
            let cfb_bytes = build_minimal_msi_cfb(&CLSID_MSI_DATABASE, &der_sig);

            let tmp_dir = std::env::temp_dir().join(format!("msisip_test_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let file_path = tmp_dir.join("sample.msi");
            std::fs::write(&file_path, &cfb_bytes).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("M:\\MsiSipTest", &tmp_dir);

            let wpath = crate::strings::to_wide_z("M:\\MsiSipTest\\sample.msi");
            let mut subj = [0u8; 16];
            assert_eq!(MsiSIPIsMyTypeOfFile(wpath.as_ptr(), subj.as_mut_ptr()), TRUE);
            assert_eq!(subj, MY_SUBJECT_GUID);

            let mut si = std::mem::zeroed::<SipSubjectInfo>();
            si.cb_size = std::mem::size_of::<SipSubjectInfo>() as u32;
            si.pws_file_name = wpath.as_ptr();

            let mut enc = 0u32;
            let mut cb = 0u32;
            assert_eq!(MsiSIPGetSignedDataMsg(&si, &mut enc, 0, &mut cb, std::ptr::null_mut()), TRUE);
            assert_eq!(cb as usize, der_sig.len());

            let mut out = vec![0u8; cb as usize];
            assert_eq!(MsiSIPGetSignedDataMsg(&si, &mut enc, 0, &mut cb, out.as_mut_ptr()), TRUE);
            assert_eq!(out, der_sig);
            assert_eq!(enc, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }
}
