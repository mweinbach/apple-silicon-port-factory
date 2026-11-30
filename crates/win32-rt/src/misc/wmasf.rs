// Ported from Wine 11.23 dlls/wmasf/ (LGPL-2.1-or-later)
//! `wmasf.dll`: Windows Media Advanced Systems Format (ASF) header, object, codec-ID,
//! and timestamp conversion helpers.
//!
//! Also provides the crate-internal ASF binary header parser (`parse_asf_header`) and
//! canonical ASF top-level & header child GUIDs shared by `wmvcore.rs` and `mfasfsrcsnk.rs`.

use std::ffi::c_void;

use crate::com::{guid, read_guid, write_guid, write_null_out, Guid};
use crate::misc::mferror::{MF_E_ASF_INVALIDDATA, MF_E_ASF_MISSINGDATA, MF_E_ASF_PARSINGINCOMPLETE};
use crate::misc::mfplat::format_helpers::{is_mediatype_base_guid, mediatype_guid};
use crate::strings::from_wide;
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
pub const NS_E_INVALID_DATA: HRESULT = 0xC00D_002Fu32 as HRESULT;
pub const NS_E_FILE_NOT_FOUND: HRESULT = 0xC00D_001Au32 as HRESULT;
pub const NS_E_FILE_READ: HRESULT = 0xC00D_0019u32 as HRESULT;

// ============================================================================
// Standard Microsoft ASF Specification Object GUIDs
// ============================================================================

/// Minimum size of an ASF Header Object (16-byte GUID + 8-byte size + 4-byte count + 2 reserved).
pub const ASF_MIN_HEADER_SIZE: usize = 30;
/// Size of a generic ASF object header (16-byte GUID + 8-byte little-endian size).
pub const ASF_OBJECT_HEADER_SIZE: usize = 24;

pub const ASF_HEADER_OBJECT: Guid = guid("75b22630-668e-11cf-a6d9-00aa0062ce6c");
pub const ASF_DATA_OBJECT: Guid = guid("75b22636-668e-11cf-a6d9-00aa0062ce6c");
pub const ASF_SIMPLE_INDEX_OBJECT: Guid = guid("33000890-e5b1-11cf-89f4-00a0c90349cb");
pub const ASF_INDEX_OBJECT: Guid = guid("d6e229d3-35da-11d1-9034-00a0c90349be");
pub const ASF_FILE_PROPERTIES_OBJECT: Guid = guid("8cabdca1-a947-11cf-8ee4-00c00c205365");
pub const ASF_STREAM_PROPERTIES_OBJECT: Guid = guid("b7dc0791-a9b7-11cf-8ee6-00c00c205365");
pub const ASF_HEADER_EXTENSION_OBJECT: Guid = guid("5fbf03b5-a92e-11cf-8ee3-00c00c205365");
pub const ASF_CODEC_LIST_OBJECT: Guid = guid("86d15240-311d-11d0-a3a4-00a0c90348f6");
pub const ASF_CONTENT_DESCRIPTION_OBJECT: Guid = guid("75b22633-668e-11cf-a6d9-00aa0062ce6c");
pub const ASF_EXTENDED_CONTENT_DESCRIPTION_OBJECT: Guid =
    guid("d2d0a440-e307-11d2-97f0-00a0c95ea850");
pub const ASF_CONTENT_ENCRYPTION_OBJECT: Guid = guid("2211b3fb-bd23-11d2-b4b7-00a0c955fc6e");
pub const ASF_EXTENDED_CONTENT_ENCRYPTION_OBJECT: Guid =
    guid("298ae614-2622-4c17-b935-dae07ee9289c");
pub const ASF_DIGITAL_SIGNATURE_OBJECT: Guid = guid("2211b3fc-bd23-11d2-b4b7-00a0c955fc6e");
pub const ASF_AUDIO_MEDIA: Guid = guid("f8699e40-5b4d-11cf-a8fd-00805f5c442b");
pub const ASF_VIDEO_MEDIA: Guid = guid("bc19efc0-5b4d-11cf-a8fd-00805f5c442b");
pub const ASF_NO_ERROR_CORRECTION: Guid = guid("20fb5700-5b55-11cf-a8fd-00805f5c442b");

/// Parsed stream summary from an ASF Stream Properties Object.
#[derive(Clone, Debug)]
pub(crate) struct AsfStreamInfo {
    pub stream_number: u16,
    pub stream_type: Guid,
    pub type_specific_data: Vec<u8>,
}

/// Parsed ASF Header Object summary shared across `wmasf`, `wmvcore`, and `mfasfsrcsnk`.
#[derive(Clone, Debug, Default)]
pub(crate) struct AsfHeaderInfo {
    pub header_size: u64,
    pub file_id: Guid,
    pub file_size: u64,
    pub data_packets_count: u64,
    pub play_duration_100ns: u64,
    pub send_duration_100ns: u64,
    pub preroll_ms: u64,
    pub flags: u32,
    pub min_packet_size: u32,
    pub max_packet_size: u32,
    pub max_bitrate: u32,
    pub is_protected: bool,
    pub title: String,
    pub author: String,
    pub copyright: String,
    pub description: String,
    pub rating: String,
    pub streams: Vec<AsfStreamInfo>,
}

#[inline]
fn read_guid_slice(b: &[u8]) -> Option<Guid> {
    if b.len() < 16 {
        return None;
    }
    let arr: [u8; 16] = b[..16].try_into().ok()?;
    Some(Guid::from_bytes(arr))
}

#[inline]
fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn read_u64_le(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn decode_utf16_le_bytes(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

/// Inspect the leading 30 bytes of an ASF Header Object and return the full header size.
pub(crate) fn parse_asf_header_size(data: &[u8]) -> Result<u64, HRESULT> {
    if data.len() < ASF_MIN_HEADER_SIZE {
        return Err(MF_E_ASF_PARSINGINCOMPLETE);
    }
    let obj_id = read_guid_slice(data).ok_or(MF_E_ASF_PARSINGINCOMPLETE)?;
    if obj_id != ASF_HEADER_OBJECT {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    let size = read_u64_le(data, 16).ok_or(MF_E_ASF_INVALIDDATA)?;
    if size < ASF_MIN_HEADER_SIZE as u64 {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    Ok(size)
}

/// Parse an ASF Header Object (30-byte header + child objects) from raw bytes.
pub(crate) fn parse_asf_header(data: &[u8]) -> Result<AsfHeaderInfo, HRESULT> {
    let header_size = parse_asf_header_size(data)?;
    let num_objects = read_u32_le(data, 24).ok_or(MF_E_ASF_INVALIDDATA)?;
    let available = (header_size as usize).min(data.len());
    let mut info = AsfHeaderInfo {
        header_size,
        ..Default::default()
    };

    let mut pos = ASF_MIN_HEADER_SIZE;
    let mut parsed_children = 0u32;
    while parsed_children < num_objects && pos + ASF_OBJECT_HEADER_SIZE <= available {
        let Some(child_id) = read_guid_slice(&data[pos..]) else {
            break;
        };
        let Some(child_size) = read_u64_le(data, pos + 16) else {
            break;
        };
        if child_size < ASF_OBJECT_HEADER_SIZE as u64 {
            return Err(MF_E_ASF_INVALIDDATA);
        }
        let child_end = pos.saturating_add(child_size as usize);
        if child_end > available {
            break;
        }
        let payload = &data[pos + ASF_OBJECT_HEADER_SIZE..child_end];

        if child_id == ASF_FILE_PROPERTIES_OBJECT && payload.len() >= 80 {
            if let Some(fid) = read_guid_slice(payload) {
                info.file_id = fid;
            }
            info.file_size = read_u64_le(payload, 16).unwrap_or(0);
            info.data_packets_count = read_u64_le(payload, 32).unwrap_or(0);
            info.play_duration_100ns = read_u64_le(payload, 40).unwrap_or(0);
            info.send_duration_100ns = read_u64_le(payload, 48).unwrap_or(0);
            info.preroll_ms = read_u64_le(payload, 56).unwrap_or(0);
            info.flags = read_u32_le(payload, 64).unwrap_or(0);
            info.min_packet_size = read_u32_le(payload, 68).unwrap_or(0);
            info.max_packet_size = read_u32_le(payload, 72).unwrap_or(0);
            info.max_bitrate = read_u32_le(payload, 76).unwrap_or(0);
        } else if child_id == ASF_STREAM_PROPERTIES_OBJECT && payload.len() >= 54 {
            let stream_type = read_guid_slice(payload).unwrap_or(Guid::ZERO);
            let ts_len = read_u32_le(payload, 40).unwrap_or(0) as usize;
            let flags = read_u16_le(payload, 48).unwrap_or(0);
            let stream_number = flags & 0x007F;
            let encrypted = (flags & 0x8000) != 0;
            if encrypted {
                info.is_protected = true;
            }
            let ts_data = payload
                .get(54..54usize.saturating_add(ts_len).min(payload.len()))
                .unwrap_or(&[])
                .to_vec();
            info.streams.push(AsfStreamInfo {
                stream_number,
                stream_type,
                type_specific_data: ts_data,
            });
        } else if child_id == ASF_CONTENT_ENCRYPTION_OBJECT
            || child_id == ASF_EXTENDED_CONTENT_ENCRYPTION_OBJECT
        {
            info.is_protected = true;
        } else if child_id == ASF_CONTENT_DESCRIPTION_OBJECT && payload.len() >= 10 {
            let title_len = read_u16_le(payload, 0).unwrap_or(0) as usize;
            let author_len = read_u16_le(payload, 2).unwrap_or(0) as usize;
            let copy_len = read_u16_le(payload, 4).unwrap_or(0) as usize;
            let desc_len = read_u16_le(payload, 6).unwrap_or(0) as usize;
            let rating_len = read_u16_le(payload, 8).unwrap_or(0) as usize;
            let mut off = 10usize;
            for (len, dst) in [
                (title_len, &mut info.title),
                (author_len, &mut info.author),
                (copy_len, &mut info.copyright),
                (desc_len, &mut info.description),
                (rating_len, &mut info.rating),
            ] {
                if let Some(slice) = payload.get(off..off.saturating_add(len)) {
                    *dst = decode_utf16_le_bytes(slice);
                }
                off = off.saturating_add(len);
            }
        }

        pos = child_end;
        parsed_children += 1;
    }

    Ok(info)
}

/// Build a valid minimal binary ASF Header Object from stream metadata.
pub(crate) fn build_asf_header_bytes(
    file_id: Guid,
    play_duration_100ns: u64,
    min_packet_size: u32,
    max_packet_size: u32,
    max_bitrate: u32,
    streams: &[(u16, Guid, &[u8])],
) -> Vec<u8> {
    let mut children = Vec::new();
    let mut child_count = 0u32;

    // 1. File Properties Object (24 + 80 = 104 bytes)
    children.extend_from_slice(&ASF_FILE_PROPERTIES_OBJECT.to_bytes());
    children.extend_from_slice(&104u64.to_le_bytes());
    children.extend_from_slice(&file_id.to_bytes());
    children.extend_from_slice(&0u64.to_le_bytes()); // file_size
    children.extend_from_slice(&0u64.to_le_bytes()); // creation_date
    children.extend_from_slice(&0u64.to_le_bytes()); // data_packets_count
    children.extend_from_slice(&play_duration_100ns.to_le_bytes());
    children.extend_from_slice(&play_duration_100ns.to_le_bytes()); // send_duration
    children.extend_from_slice(&0u64.to_le_bytes()); // preroll
    children.extend_from_slice(&0x02u32.to_le_bytes()); // flags = seekable
    let pkt_min = if min_packet_size == 0 { 3200 } else { min_packet_size };
    let pkt_max = if max_packet_size < pkt_min { pkt_min } else { max_packet_size };
    children.extend_from_slice(&pkt_min.to_le_bytes());
    children.extend_from_slice(&pkt_max.to_le_bytes());
    children.extend_from_slice(&max_bitrate.to_le_bytes());
    child_count += 1;

    // 2. Stream Properties Objects
    for &(stream_num, stream_type, ts_data) in streams {
        let obj_size = (ASF_OBJECT_HEADER_SIZE + 54 + ts_data.len()) as u64;
        children.extend_from_slice(&ASF_STREAM_PROPERTIES_OBJECT.to_bytes());
        children.extend_from_slice(&obj_size.to_le_bytes());
        children.extend_from_slice(&stream_type.to_bytes());
        children.extend_from_slice(&ASF_NO_ERROR_CORRECTION.to_bytes());
        children.extend_from_slice(&0u64.to_le_bytes()); // time_offset
        children.extend_from_slice(&(ts_data.len() as u32).to_le_bytes());
        children.extend_from_slice(&0u32.to_le_bytes()); // error_correction_data_len
        children.extend_from_slice(&(stream_num & 0x007F).to_le_bytes());
        children.extend_from_slice(&0u32.to_le_bytes()); // reserved
        children.extend_from_slice(ts_data);
        child_count += 1;
    }

    let total_size = (ASF_MIN_HEADER_SIZE + children.len()) as u64;
    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(&ASF_HEADER_OBJECT.to_bytes());
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&child_count.to_le_bytes());
    out.push(0x01); // reserved1
    out.push(0x02); // reserved2
    out.extend_from_slice(&children);
    out
}

/// Find the byte slice `(offset, size)` of a child object inside an ASF Header Object.
fn find_child_object(data: &[u8], target: &Guid) -> Result<(usize, usize), HRESULT> {
    let header_size = parse_asf_header_size(data)?;
    let num_objects = read_u32_le(data, 24).ok_or(MF_E_ASF_INVALIDDATA)?;
    let available = (header_size as usize).min(data.len());
    let mut pos = ASF_MIN_HEADER_SIZE;
    for _ in 0..num_objects {
        if pos + ASF_OBJECT_HEADER_SIZE > available {
            break;
        }
        let child_id = read_guid_slice(&data[pos..]).ok_or(MF_E_ASF_INVALIDDATA)?;
        let child_size = read_u64_le(data, pos + 16).ok_or(MF_E_ASF_INVALIDDATA)?;
        if child_size < ASF_OBJECT_HEADER_SIZE as u64 {
            return Err(MF_E_ASF_INVALIDDATA);
        }
        let sz = child_size as usize;
        if pos.saturating_add(sz) > available {
            break;
        }
        if child_id == *target {
            return Ok((pos, sz));
        }
        pos = pos.saturating_add(sz);
    }
    Err(MF_E_ASF_MISSINGDATA)
}

// ============================================================================
// Win64 DLL Exports
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

/// Convert a 32-bit ASF codec ID (FourCC or WaveFormatEx tag) into its canonical media subtype GUID.
pub unsafe extern "win64" fn ASFGUIDFromCodecID(codec_id: u32, pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    write_guid(pguid, mediatype_guid(codec_id));
    S_OK
}

/// Extract a 32-bit ASF codec ID from a canonical media subtype GUID.
pub unsafe extern "win64" fn ASFGUIDToCodecID(
    pguid: *const Guid,
    pcodec_id: *mut u32,
) -> HRESULT {
    if pguid.is_null() || pcodec_id.is_null() {
        return E_POINTER;
    }
    let Some(g) = read_guid(pguid) else {
        return E_POINTER;
    };
    if !is_mediatype_base_guid(&g) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcodec_id, g.d1);
    S_OK
}

/// Return the standard Windows Media ASF timebase (10,000,000 ticks/sec = 100ns units).
pub unsafe extern "win64" fn ASFGetTimeBase(ptime_base: *mut u64) -> HRESULT {
    if ptime_base.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptime_base, 10_000_000u64);
    S_OK
}

/// Locate a child object by GUID inside an ASF header buffer.
pub unsafe extern "win64" fn ASFGetHeaderObject(
    p_header: *const u8,
    cb_header: u32,
    pguid_object: *const Guid,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    if !pp_object.is_null() {
        std::ptr::write_unaligned(pp_object, std::ptr::null());
    }
    if !pcb_object.is_null() {
        std::ptr::write_unaligned(pcb_object, 0);
    }
    if p_header.is_null() || pguid_object.is_null() {
        return E_POINTER;
    }
    let Some(target) = read_guid(pguid_object) else {
        return E_POINTER;
    };
    let slice = std::slice::from_raw_parts(p_header, cb_header as usize);
    match find_child_object(slice, &target) {
        Ok((off, sz)) => {
            if !pp_object.is_null() {
                std::ptr::write_unaligned(pp_object, p_header.add(off));
            }
            if !pcb_object.is_null() {
                std::ptr::write_unaligned(pcb_object, sz as u32);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn ASFFindHeaderObject(
    p_header: *const u8,
    cb_header: u32,
    pguid_object: *const Guid,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    ASFGetHeaderObject(p_header, cb_header, pguid_object, pp_object, pcb_object)
}

/// Locate an ASF Stream Properties Object matching `stream_number` inside an ASF header buffer.
pub unsafe extern "win64" fn ASFGetStreamPropertiesObject(
    p_header: *const u8,
    cb_header: u32,
    stream_number: u16,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    if !pp_object.is_null() {
        std::ptr::write_unaligned(pp_object, std::ptr::null());
    }
    if !pcb_object.is_null() {
        std::ptr::write_unaligned(pcb_object, 0);
    }
    if p_header.is_null() {
        return E_POINTER;
    }
    let data = std::slice::from_raw_parts(p_header, cb_header as usize);
    let header_size = match parse_asf_header_size(data) {
        Ok(sz) => sz,
        Err(hr) => return hr,
    };
    let num_objects = read_u32_le(data, 24).unwrap_or(0);
    let available = (header_size as usize).min(data.len());
    let mut pos = ASF_MIN_HEADER_SIZE;
    for _ in 0..num_objects {
        if pos + ASF_OBJECT_HEADER_SIZE > available {
            break;
        }
        let Some(child_id) = read_guid_slice(&data[pos..]) else {
            break;
        };
        let Some(child_size) = read_u64_le(data, pos + 16) else {
            break;
        };
        if child_size < ASF_OBJECT_HEADER_SIZE as u64 {
            return MF_E_ASF_INVALIDDATA;
        }
        let sz = child_size as usize;
        if pos.saturating_add(sz) > available {
            break;
        }
        if child_id == ASF_STREAM_PROPERTIES_OBJECT && sz >= ASF_OBJECT_HEADER_SIZE + 54 {
            let flags = read_u16_le(data, pos + ASF_OBJECT_HEADER_SIZE + 48).unwrap_or(0);
            if (flags & 0x007F) == (stream_number & 0x007F) {
                if !pp_object.is_null() {
                    std::ptr::write_unaligned(pp_object, p_header.add(pos));
                }
                if !pcb_object.is_null() {
                    std::ptr::write_unaligned(pcb_object, sz as u32);
                }
                return S_OK;
            }
        }
        pos = pos.saturating_add(sz);
    }
    MF_E_ASF_MISSINGDATA
}

pub unsafe extern "win64" fn ASFFindStreamPropertiesObject(
    p_header: *const u8,
    cb_header: u32,
    stream_number: u16,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    ASFGetStreamPropertiesObject(p_header, cb_header, stream_number, pp_object, pcb_object)
}

/// Locate a top-level ASF object (`ASF_HEADER_OBJECT`, `ASF_DATA_OBJECT`, etc.) in a buffer.
pub unsafe extern "win64" fn ASFGetRootObject(
    p_buf: *const u8,
    cb_buf: u32,
    pguid_object: *const Guid,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    if !pp_object.is_null() {
        std::ptr::write_unaligned(pp_object, std::ptr::null());
    }
    if !pcb_object.is_null() {
        std::ptr::write_unaligned(pcb_object, 0);
    }
    if p_buf.is_null() || pguid_object.is_null() {
        return E_POINTER;
    }
    let Some(target) = read_guid(pguid_object) else {
        return E_POINTER;
    };
    let data = std::slice::from_raw_parts(p_buf, cb_buf as usize);
    let mut pos = 0usize;
    while pos + ASF_OBJECT_HEADER_SIZE <= data.len() {
        let Some(id) = read_guid_slice(&data[pos..]) else {
            break;
        };
        let Some(sz64) = read_u64_le(data, pos + 16) else {
            break;
        };
        if sz64 < ASF_OBJECT_HEADER_SIZE as u64 {
            return MF_E_ASF_INVALIDDATA;
        }
        let sz = (sz64 as usize).min(data.len() - pos);
        if id == target {
            if !pp_object.is_null() {
                std::ptr::write_unaligned(pp_object, p_buf.add(pos));
            }
            if !pcb_object.is_null() {
                std::ptr::write_unaligned(pcb_object, sz as u32);
            }
            return S_OK;
        }
        if sz64 as usize > data.len() - pos {
            break;
        }
        pos += sz64 as usize;
    }
    MF_E_ASF_MISSINGDATA
}

pub unsafe extern "win64" fn ASFFindRootObject(
    p_buf: *const u8,
    cb_buf: u32,
    pguid_object: *const Guid,
    pp_object: *mut *const u8,
    pcb_object: *mut u32,
) -> HRESULT {
    ASFGetRootObject(p_buf, cb_buf, pguid_object, pp_object, pcb_object)
}

/// Read an ASF header from a Windows file path into a caller buffer (or query its required size).
pub unsafe extern "win64" fn ASFReadHeaderFromFile(
    pwsz_filename: *const u16,
    p_buf: *mut u8,
    pcb_buf: *mut u32,
) -> HRESULT {
    if pwsz_filename.is_null() || pcb_buf.is_null() {
        return E_POINTER;
    }
    let win_path = from_wide(pwsz_filename);
    let host_path = crate::path::to_host(&win_path)
        .unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    let Ok(bytes) = std::fs::read(&host_path) else {
        return NS_E_FILE_NOT_FOUND;
    };
    let header_size = match parse_asf_header_size(&bytes) {
        Ok(sz) => sz as usize,
        Err(hr) => return hr,
    };
    if bytes.len() < header_size {
        return MF_E_ASF_PARSINGINCOMPLETE;
    }
    let cap = std::ptr::read_unaligned(pcb_buf) as usize;
    std::ptr::write_unaligned(pcb_buf, header_size as u32);
    if p_buf.is_null() || cap < header_size {
        return crate::misc::mferror::MF_E_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_buf, header_size);
    S_OK
}

// Timestamp conversion helpers (100ns <-> ms send/presentation times)

pub unsafe extern "win64" fn ASFTimeToPresTime(time_100ns: u64, preroll_ms: u64) -> u64 {
    (time_100ns / 10_000).saturating_add(preroll_ms)
}

pub unsafe extern "win64" fn ASFPresTimeToTime(pres_ms: u64, preroll_ms: u64) -> u64 {
    pres_ms.saturating_sub(preroll_ms).saturating_mul(10_000)
}

pub unsafe extern "win64" fn ASFTimeToSendTime(time_100ns: u64) -> u32 {
    (time_100ns / 10_000) as u32
}

pub unsafe extern "win64" fn ASFSendTimeToTime(send_ms: u32) -> u64 {
    (send_ms as u64).saturating_mul(10_000)
}

pub unsafe extern "win64" fn ASFPresTimeToSendTime(pres_ms: u64, preroll_ms: u64) -> u32 {
    pres_ms.saturating_sub(preroll_ms) as u32
}

pub unsafe extern "win64" fn ASFSendTimeToPresTime(send_ms: u32, preroll_ms: u64) -> u64 {
    (send_ms as u64).saturating_add(preroll_ms)
}

pub unsafe extern "win64" fn ASFAddPresDelta(pres_ms: u64, delta_ms: i64) -> u64 {
    if delta_ms >= 0 {
        pres_ms.saturating_add(delta_ms as u64)
    } else {
        pres_ms.saturating_sub(delta_ms.unsigned_abs())
    }
}

pub unsafe extern "win64" fn ASFAddSendDelta(send_ms: u32, delta_ms: i32) -> u32 {
    if delta_ms >= 0 {
        send_ms.saturating_add(delta_ms as u32)
    } else {
        send_ms.saturating_sub(delta_ms.unsigned_abs())
    }
}

pub unsafe extern "win64" fn ASFCalculatePresDelta(pres_a: u64, pres_b: u64) -> i64 {
    pres_a.wrapping_sub(pres_b) as i64
}

pub unsafe extern "win64" fn ASFPresDeltaTimeToTime(delta_ms: i64) -> i64 {
    delta_ms.saturating_mul(10_000)
}

pub unsafe extern "win64" fn ASFTimeToPresDeltaTime(time_100ns: i64) -> i64 {
    time_100ns / 10_000
}

pub unsafe extern "win64" fn ASFPresDeltaToFull(base_pres_ms: u64, delta_ms: i32) -> u64 {
    ASFAddPresDelta(base_pres_ms, delta_ms as i64)
}

pub unsafe extern "win64" fn ASFPresFullToDelta(full_pres_ms: u64, base_pres_ms: u64) -> i32 {
    full_pres_ms.wrapping_sub(base_pres_ms) as i32
}

// Internal legacy wmasf factory/helper entry points returning documented E_NOTIMPL
pub unsafe extern "win64" fn ASFCreateLibrary(_reserved: *mut c_void, pp_lib: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_lib);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateAsfCellPoolAllocator(pp_alloc: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_alloc);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateIndexMaker(pp_maker: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_maker);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateIndexMakerFileSink(pp_sink: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_sink);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateBitrateTracker(pp_tracker: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_tracker);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFWriteHeaderToFile(
    _filename: *const u16,
    _header: *const u8,
    _cb_header: u32,
) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateIOMonitor(pp_mon: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_mon);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFGetDataUnitInfo(
    _unit: *mut c_void,
    _info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFSetDataUnitInfo(
    _unit: *mut c_void,
    _info: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateMediaObjectIndexMaker(pp_maker: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_maker);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFCreateStreamSelector(pp_sel: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_sel);
    E_NOTIMPL
}
pub unsafe extern "win64" fn ASFReadHeaderFromFileHandle(
    _handle: *mut c_void,
    _buf: *mut u8,
    _cb_buf: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::misc::mfplat::format_helpers::make_fourcc;

    #[test]
    fn wmasf_codec_guid_and_time_helpers() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x10usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            let fourcc = make_fourcc(b'W', b'M', b'V', b'3');
            let mut g = Guid::ZERO;
            assert_eq!(ASFGUIDFromCodecID(fourcc, &mut g), S_OK);
            let mut back = 0u32;
            assert_eq!(ASFGUIDToCodecID(&g, &mut back), S_OK);
            assert_eq!(back, fourcc);

            // Non-mediatype base GUID must fail with E_INVALIDARG
            assert_eq!(ASFGUIDToCodecID(&ASF_HEADER_OBJECT, &mut back), E_INVALIDARG);

            let mut tb = 0u64;
            assert_eq!(ASFGetTimeBase(&mut tb), S_OK);
            assert_eq!(tb, 10_000_000);

            assert_eq!(ASFTimeToPresTime(20_000_000, 500), 2500);
            assert_eq!(ASFPresTimeToTime(2500, 500), 20_000_000);
            assert_eq!(ASFTimeToSendTime(15_000_000), 1500);
            assert_eq!(ASFSendTimeToTime(1500), 15_000_000);
        }
    }

    #[test]
    fn wmasf_build_and_parse_header_objects() {
        let fid = guid("11223344-5566-7788-99aa-bbccddeeff00");
        let audio_ts = [0x01u8, 0x00, 0x02, 0x00, 0x44, 0xAC, 0x00, 0x00];
        let hdr = build_asf_header_bytes(
            fid,
            50_000_000,
            4096,
            4096,
            128_000,
            &[(1, ASF_AUDIO_MEDIA, &audio_ts), (2, ASF_VIDEO_MEDIA, &[0u8; 16])],
        );

        let parsed = parse_asf_header(&hdr).expect("valid ASF header");
        assert_eq!(parsed.header_size, hdr.len() as u64);
        assert_eq!(u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]), 3);
        assert_eq!(parsed.file_id, fid);
        assert_eq!(parsed.play_duration_100ns, 50_000_000);
        assert_eq!(parsed.max_packet_size, 4096);
        assert_eq!(parsed.max_bitrate, 128_000);
        assert!(!parsed.is_protected);
        assert_eq!(parsed.streams.len(), 2);
        assert_eq!(parsed.streams[0].stream_number, 1);
        assert_eq!(parsed.streams[0].stream_type, ASF_AUDIO_MEDIA);
        assert_eq!(parsed.streams[1].stream_number, 2);
        assert_eq!(parsed.streams[1].stream_type, ASF_VIDEO_MEDIA);

        unsafe {
            let mut obj_ptr: *const u8 = std::ptr::null();
            let mut obj_sz: u32 = 0;
            assert_eq!(
                ASFGetHeaderObject(
                    hdr.as_ptr(),
                    hdr.len() as u32,
                    &ASF_FILE_PROPERTIES_OBJECT,
                    &mut obj_ptr,
                    &mut obj_sz,
                ),
                S_OK
            );
            assert!(!obj_ptr.is_null());
            assert_eq!(obj_sz, 104);

            let mut sp_ptr: *const u8 = std::ptr::null();
            let mut sp_sz: u32 = 0;
            assert_eq!(
                ASFGetStreamPropertiesObject(
                    hdr.as_ptr(),
                    hdr.len() as u32,
                    2,
                    &mut sp_ptr,
                    &mut sp_sz,
                ),
                S_OK
            );
            assert!(!sp_ptr.is_null());
            assert_eq!(sp_sz as usize, ASF_OBJECT_HEADER_SIZE + 54 + 16);

            assert_eq!(
                ASFGetStreamPropertiesObject(
                    hdr.as_ptr(),
                    hdr.len() as u32,
                    99,
                    &mut sp_ptr,
                    &mut sp_sz,
                ),
                MF_E_ASF_MISSINGDATA
            );
        }
    }
}
