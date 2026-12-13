//! Pure-Rust standards-compliant media container muxers (ISO BMFF MP4, RIFF WAVE, RIFF AVI)
//! and output target abstraction (host `File` or COM `IMFByteStream`) for `mfreadwrite.dll`.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
use crate::types::{E_FAIL, E_INVALIDARG, HRESULT};

use super::codecs::{
    build_aac_lc_audio_specific_config, build_avcc_from_sps_pps, PacketFraming,
};
use super::E_ACCESSDENIED;

pub(super) mod sink;

/// Supported output container types for `MFCreateSinkWriterFromURL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContainerKind {
    Mp4,
    Wave,
    Avi,
}

/// Output stream codec metadata needed by the container muxer.
#[derive(Clone, Debug)]
pub(crate) enum TrackFormat {
    VideoH264 {
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
        avg_bitrate: u32,
        avcc: Option<Vec<u8>>,
        sps_list: Vec<Vec<u8>>,
        pps_list: Vec<Vec<u8>>,
    },
    VideoHevc {
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
        avg_bitrate: u32,
        hvcc: Option<Vec<u8>>,
        vps_list: Vec<Vec<u8>>,
        sps_list: Vec<Vec<u8>>,
        pps_list: Vec<Vec<u8>>,
    },
    VideoRaw {
        fourcc: [u8; 4],
        width: u32,
        height: u32,
        bit_count: u16,
        fps_num: u32,
        fps_den: u32,
    },
    AudioAac {
        sample_rate: u32,
        channels: u16,
        avg_bitrate: u32,
        audio_specific_config: Vec<u8>,
    },
    AudioPcm {
        sample_rate: u32,
        channels: u16,
        bits_per_sample: u16,
        is_float: bool,
    },
}

/// Per-sample index entry recorded during streaming write.
#[derive(Clone, Debug)]
struct SampleRecord {
    offset: u64,
    size: u32,
    pts_100ns: i64,
    dur_100ns: i64,
    is_keyframe: bool,
}

struct TrackMuxState {
    format: TrackFormat,
    samples: Vec<SampleRecord>,
    total_bytes: u64,
    avi_chunk_count: u64,
    /// Leading encoder priming delay in media timescale ticks (e.g. 2112 samples for Apple AAC-LC).
    encoder_delay_samples: u32,
    /// Trimmed valid presentation span in media timescale ticks (excluding priming & trailing padding).
    valid_media_ticks: Option<u64>,
}

/// Low-level output sink backed either by a host `File`, a seekable COM `IMFByteStream`,
/// or an in-memory buffer flushed sequentially to a non-seekable `IMFByteStream` on finalize.
pub(crate) enum OutputTarget {
    File(File),
    SeekableByteStream {
        ptr: usize, // AddRef'd IMFByteStream*
        base_pos: u64,
        pos: u64,   // relative to base_pos
    },
    BufferedByteStream {
        ptr: usize, // AddRef'd IMFByteStream*
        buf: Vec<u8>,
        pos: usize,
    },
}

unsafe impl Send for OutputTarget {}

impl Drop for OutputTarget {
    fn drop(&mut self) {
        match self {
            OutputTarget::File(_) => {}
            OutputTarget::SeekableByteStream { ptr, .. }
            | OutputTarget::BufferedByteStream { ptr, .. } => {
                if *ptr != 0 {
                    let p = std::mem::replace(ptr, 0);
                    unsafe { com_call_release(p as *mut c_void) };
                }
            }
        }
    }
}

/// `MFBYTESTREAM_IS_WRITABLE` (`mfobjects.h`).
const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
/// `MFBYTESTREAM_IS_SEEKABLE` (`mfobjects.h`).
const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;
/// `msoBegin` (`MFBYTESTREAM_SEEK_ORIGIN`).
const MSO_BEGIN: u32 = 0;

impl OutputTarget {
    /// Wrap an already-AddRef'd `IMFByteStream*`. Takes ownership of the reference
    /// (releasing it automatically if validation fails).
    pub(crate) unsafe fn from_byte_stream(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let mut caps = 0u32;
        // IMFByteStream::GetCapabilities is slot 3.
        let hr = com_call_slot(ptr, 3, (&mut caps as *mut u32) as u64, 0, 0);
        if hr >= 0 && caps != 0 && (caps & MFBYTESTREAM_IS_WRITABLE) == 0 {
            com_call_release(ptr);
            return Err(E_ACCESSDENIED);
        }
        if hr >= 0 && (caps & MFBYTESTREAM_IS_SEEKABLE) != 0 {
            let mut cur_pos = 0u64;
            // IMFByteStream::GetCurrentPosition is slot 6.
            let base_pos = if com_call_slot(ptr, 6, (&mut cur_pos as *mut u64) as u64, 0, 0) >= 0 {
                cur_pos
            } else {
                0
            };
            Ok(OutputTarget::SeekableByteStream {
                ptr: ptr as usize,
                base_pos,
                pos: 0,
            })
        } else {
            Ok(OutputTarget::BufferedByteStream {
                ptr: ptr as usize,
                buf: Vec::new(),
                pos: 0,
            })
        }
    }

    pub(crate) fn position(&mut self) -> Result<u64, HRESULT> {
        match self {
            OutputTarget::File(f) => f.stream_position().map_err(|_| E_FAIL),
            OutputTarget::SeekableByteStream { pos, .. } => Ok(*pos),
            OutputTarget::BufferedByteStream { pos, .. } => Ok(*pos as u64),
        }
    }

    pub(crate) fn write_all(&mut self, mut data: &[u8]) -> Result<(), HRESULT> {
        match self {
            OutputTarget::File(f) => f.write_all(data).map_err(|_| E_FAIL),
            OutputTarget::SeekableByteStream { ptr, pos, .. } => {
                while !data.is_empty() {
                    let chunk = data.len().min(u32::MAX as usize) as u32;
                    let mut written = 0u32;
                    // IMFByteStream::Write is slot 12.
                    let hr = unsafe {
                        com_call_slot(
                            *ptr as *mut c_void,
                            12,
                            data.as_ptr() as u64,
                            chunk as u64,
                            (&mut written as *mut u32) as u64,
                        )
                    };
                    if hr < 0 {
                        return Err(hr);
                    }
                    if written == 0 || written > chunk {
                        return Err(E_FAIL);
                    }
                    let n = written as usize;
                    *pos = pos.saturating_add(n as u64);
                    data = &data[n..];
                }
                Ok(())
            }
            OutputTarget::BufferedByteStream { buf, pos, .. } => {
                let end = pos.checked_add(data.len()).ok_or(E_FAIL)?;
                if end > buf.len() {
                    buf.resize(end, 0);
                }
                buf[*pos..end].copy_from_slice(data);
                *pos = end;
                Ok(())
            }
        }
    }

    pub(crate) fn seek_start(&mut self, offset: u64) -> Result<(), HRESULT> {
        match self {
            OutputTarget::File(f) => f.seek(SeekFrom::Start(offset)).map(|_| ()).map_err(|_| E_FAIL),
            OutputTarget::SeekableByteStream { ptr, base_pos, pos } => {
                let target_abs = base_pos.checked_add(offset).ok_or(E_FAIL)?;
                let mut new_pos = 0u64;
                // IMFByteStream::Seek(SeekOrigin, llSeekOffset, dwSeekFlags, pqwCurrentPosition) is slot 15.
                let hr = unsafe {
                    com_call_slot_raw(
                        *ptr as *mut c_void,
                        15,
                        &[
                            MSO_BEGIN as u64,
                            target_abs,
                            0,
                            (&mut new_pos as *mut u64) as u64,
                        ],
                    )
                    .map(|r| r as HRESULT)
                    .unwrap_or(E_FAIL)
                };
                if hr == crate::types::E_NOTIMPL {
                    // Some IMFByteStream adapters only expose absolute seeks.
                    let set = unsafe { com_call_slot(*ptr as *mut c_void, 7, target_abs, 0, 0) };
                    if set < 0 {
                        return Err(set);
                    }
                    new_pos = target_abs;
                } else if hr < 0 {
                    return Err(hr);
                }
                if new_pos != target_abs {
                    return Err(E_FAIL);
                }
                *pos = offset;
                Ok(())
            }
            OutputTarget::BufferedByteStream { pos, .. } => {
                *pos = usize::try_from(offset).map_err(|_| E_FAIL)?;
                Ok(())
            }
        }
    }

    pub(crate) fn flush_final(&mut self) -> Result<(), HRESULT> {
        match self {
            OutputTarget::File(f) => f.flush().map_err(|_| E_FAIL),
            OutputTarget::SeekableByteStream { ptr, .. } => {
                // IMFByteStream::Flush is slot 16.
                let hr = unsafe { com_call_slot(*ptr as *mut c_void, 16, 0, 0, 0) };
                if hr < 0 { Err(hr) } else { Ok(()) }
            }
            OutputTarget::BufferedByteStream { ptr, buf, .. } => {
                let mut rem = buf.as_slice();
                while !rem.is_empty() {
                    let chunk = rem.len().min(u32::MAX as usize) as u32;
                    let mut written = 0u32;
                    let hr = unsafe {
                        com_call_slot(
                            *ptr as *mut c_void,
                            12,
                            rem.as_ptr() as u64,
                            chunk as u64,
                            (&mut written as *mut u32) as u64,
                        )
                    };
                    if hr < 0 {
                        return Err(hr);
                    }
                    if written == 0 || written > chunk {
                        return Err(E_FAIL);
                    }
                    let n = written as usize;
                    rem = &rem[n..];
                }
                let hr = unsafe { com_call_slot(*ptr as *mut c_void, 16, 0, 0, 0) };
                if hr < 0 { Err(hr) } else { Ok(()) }
            }
        }
    }
}

// ============================================================================
// Annex-B <-> AVCC/HVCC helpers for H.264 / HEVC streams
// ============================================================================

/// Return the declared NAL length-prefix width (`1`, `2`, or `4` bytes) from an ISO 14496-15
/// `avcC` record (`lengthSizeMinusOne = avcc[4] & 0x03`). Returns `None` if malformed or using
/// the invalid 3-byte value (`lengthSizeMinusOne == 2`).
pub(crate) fn avcc_nal_length_size(avcc: &[u8]) -> Option<usize> {
    if avcc.len() < 5 {
        return None;
    }
    match (avcc[4] & 0x03) + 1 {
        1 => Some(1),
        2 => Some(2),
        4 => Some(4),
        _ => None,
    }
}

/// Return the declared NAL length-prefix width (`1`, `2`, or `4` bytes) from an ISO 14496-15
/// `hvcC` record (`lengthSizeMinusOne = hvcc[21] & 0x03`). Returns `None` if malformed or using
/// the invalid 3-byte value (`lengthSizeMinusOne == 2`).
pub(crate) fn hvcc_nal_length_size(hvcc: &[u8]) -> Option<usize> {
    if hvcc.len() < 22 {
        return None;
    }
    match (hvcc[21] & 0x03) + 1 {
        1 => Some(1),
        2 => Some(2),
        4 => Some(4),
        _ => None,
    }
}

/// Split an exact, non-empty sequence of `len_size`-byte (`1`, `2`, or `4`) big-endian
/// length-prefixed NAL units (ISO 14496-15 AVCC/HVCC framing) into raw NAL slices.
/// Returns `None` if empty, truncated, unsupported `len_size`, or containing zero-length NALs.
pub(crate) fn split_length_prefixed_nals_with_size(
    data: &[u8],
    len_size: usize,
) -> Option<Vec<&[u8]>> {
    if !matches!(len_size, 1 | 2 | 4) || data.len() <= len_size {
        return None;
    }
    let mut nals = Vec::new();
    let mut off = 0usize;
    while off < data.len() {
        if off + len_size > data.len() {
            return None;
        }
        let nal_len = match len_size {
            1 => data[off] as usize,
            2 => u16::from_be_bytes([data[off], data[off + 1]]) as usize,
            4 => u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
                as usize,
            _ => return None,
        };
        if nal_len == 0 {
            return None;
        }
        off += len_size;
        if nal_len > data.len() - off {
            return None;
        }
        nals.push(&data[off..off + nal_len]);
        off += nal_len;
    }
    if nals.is_empty() { None } else { Some(nals) }
}

/// Split an exact, non-empty sequence of 4-byte big-endian length-prefixed NAL units
/// (ISO 14496-15 AVCC/HVCC framing) into raw NAL slices. Returns `None` if empty, truncated,
/// or containing zero-length NALs.
pub(crate) fn split_length_prefixed_nals(data: &[u8]) -> Option<Vec<&[u8]>> {
    split_length_prefixed_nals_with_size(data, 4)
}

/// Encode raw NAL slices with 4-byte big-endian length prefixes (ISO 14496-15 `lengthSizeMinusOne = 3`).
fn write_nals_4byte(nals: &[&[u8]]) -> Result<Vec<u8>, HRESULT> {
    let total: usize = nals
        .iter()
        .filter(|n| !n.is_empty())
        .map(|n| 4 + n.len())
        .sum();
    let mut out = Vec::with_capacity(total);
    for &nal in nals {
        if nal.is_empty() {
            continue;
        }
        let len32 = u32::try_from(nal.len()).map_err(|_| E_INVALIDARG)?;
        out.extend_from_slice(&len32.to_be_bytes());
        out.extend_from_slice(nal);
    }
    Ok(out)
}

/// Returns true iff `data` is an exact, non-empty sequence of 4-byte big-endian length-prefixed
/// NAL units (ISO 14496-15 AVCC/HVCC framing) with no trailing or truncated bytes.
fn is_valid_length_prefixed_nals(data: &[u8]) -> bool {
    split_length_prefixed_nals(data).is_some()
}

pub(crate) fn has_annex_b_start_code(data: &[u8]) -> bool {
    if data.len() >= 4 && data[0] == 0 && data[1] == 0 && data[2] == 0 && data[3] == 1 {
        return true;
    }
    if data.len() >= 3 && data[0] == 0 && data[1] == 0 && data[2] == 1 {
        // Guard against 4-byte length-prefixed NALs of length 256..=511 (`00 00 01 XX`).
        return !is_valid_length_prefixed_nals(data);
    }
    false
}

/// Extract raw SPS and PPS NAL units from an ISO 14496-15 `avcC` configuration record.
pub(crate) fn extract_param_sets_from_avcc(avcc: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if avcc.len() < 7 {
        return out;
    }
    let mut off = 5usize;
    let num_sps = (avcc[off] & 0x1F) as usize;
    off += 1;
    for _ in 0..num_sps {
        if off + 2 > avcc.len() {
            return out;
        }
        let len = u16::from_be_bytes([avcc[off], avcc[off + 1]]) as usize;
        off += 2;
        if off + len > avcc.len() {
            return out;
        }
        if len > 0 {
            out.push(avcc[off..off + len].to_vec());
        }
        off += len;
    }
    if off >= avcc.len() {
        return out;
    }
    let num_pps = avcc[off] as usize;
    off += 1;
    for _ in 0..num_pps {
        if off + 2 > avcc.len() {
            return out;
        }
        let len = u16::from_be_bytes([avcc[off], avcc[off + 1]]) as usize;
        off += 2;
        if off + len > avcc.len() {
            return out;
        }
        if len > 0 {
            out.push(avcc[off..off + len].to_vec());
        }
        off += len;
    }
    out
}

/// Extract raw VPS/SPS/PPS NAL units from an ISO 14496-15 `hvcC` configuration record.
pub(crate) fn extract_param_sets_from_hvcc(hvcc: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if hvcc.len() < 23 {
        return out;
    }
    let num_arrays = hvcc[22] as usize;
    let mut off = 23usize;
    for _ in 0..num_arrays {
        if off + 3 > hvcc.len() {
            return out;
        }
        let nal_type = hvcc[off] & 0x3F;
        let num_nalus = u16::from_be_bytes([hvcc[off + 1], hvcc[off + 2]]) as usize;
        off += 3;
        for _ in 0..num_nalus {
            if off + 2 > hvcc.len() {
                return out;
            }
            let len = u16::from_be_bytes([hvcc[off], hvcc[off + 1]]) as usize;
            off += 2;
            if off + len > hvcc.len() {
                return out;
            }
            if len > 0 && matches!(nal_type, 32..=34) {
                out.push(hvcc[off..off + len].to_vec());
            }
            off += len;
        }
    }
    out
}

/// Convert parsed raw NAL slices into Annex-B (`00 00 00 01`) framing, prepending any missing
/// parameter sets (e.g. SPS/PPS or VPS/SPS/PPS on keyframes).
fn convert_nals_to_annex_b(nals: &[&[u8]], param_sets: &[Vec<u8>]) -> Vec<u8> {
    let payload_len: usize = nals.iter().map(|n| 4 + n.len()).sum();
    let extra: usize = param_sets.iter().map(|p| 4 + p.len()).sum();
    let mut out = Vec::with_capacity(payload_len + extra);
    for ps in param_sets {
        if !ps.is_empty() && !nals.iter().any(|n| *n == ps.as_slice()) {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(ps);
        }
    }
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

/// Prepend any missing parameter sets as Annex-B (`00 00 00 01`) NAL units before an existing
/// Annex-B access unit. Returns `None` if every parameter set is already present in `existing_nals`.
fn prepend_missing_param_sets_annex_b(
    data: &[u8],
    existing_nals: &[&[u8]],
    param_sets: &[Vec<u8>],
) -> Option<Vec<u8>> {
    let missing: Vec<&[u8]> = param_sets
        .iter()
        .map(Vec::as_slice)
        .filter(|ps| !ps.is_empty() && !existing_nals.iter().any(|n| n == ps))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let prefix_len: usize = missing.iter().map(|ps| 4 + ps.len()).sum();
    let mut out = Vec::with_capacity(prefix_len + data.len());
    for ps in missing {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(ps);
    }
    out.extend_from_slice(data);
    Some(out)
}

fn h264_param_sets(
    avcc: Option<&[u8]>,
    sps_list: &[Vec<u8>],
    pps_list: &[Vec<u8>],
) -> Vec<Vec<u8>> {
    let mut params = avcc.map(extract_param_sets_from_avcc).unwrap_or_default();
    for ps in sps_list.iter().chain(pps_list.iter()) {
        if !ps.is_empty() && !params.iter().any(|existing| existing == ps) {
            params.push(ps.clone());
        }
    }
    params
}

fn hevc_param_sets(
    hvcc: Option<&[u8]>,
    vps_list: &[Vec<u8>],
    sps_list: &[Vec<u8>],
    pps_list: &[Vec<u8>],
) -> Vec<Vec<u8>> {
    let mut params = hvcc.map(extract_param_sets_from_hvcc).unwrap_or_default();
    for ps in vps_list
        .iter()
        .chain(sps_list.iter())
        .chain(pps_list.iter())
    {
        if !ps.is_empty() && !params.iter().any(|existing| existing == ps) {
            params.push(ps.clone());
        }
    }
    params
}

/// Split an Annex-B bitstream (`00 00 01` or `00 00 00 01` start codes) into raw NAL slices.
pub(crate) fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new(); // (start_code_pos, nal_payload_pos)
    let mut i = 0usize;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let payload_start = starts[idx].1;
        let payload_end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            data.len()
        };
        if payload_start < payload_end {
            nals.push(&data[payload_start..payload_end]);
        }
    }
    nals
}

/// Strip ITU-T H.264/H.265 emulation prevention bytes (`0x00 0x00 0x03`) to recover raw RBSP.
fn nal_to_rbsp(nal_payload: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(nal_payload.len());
    let mut zeros = 0u8;
    for &b in nal_payload {
        if zeros >= 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        rbsp.push(b);
        zeros = if b == 0 { zeros.saturating_add(1) } else { 0 };
    }
    rbsp
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn remaining_bits(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.bit_pos)
    }

    fn read_bit(&mut self) -> Option<u32> {
        if self.bit_pos >= self.data.len().saturating_mul(8) {
            return None;
        }
        let byte = self.data[self.bit_pos >> 3];
        let shift = 7 - (self.bit_pos & 7);
        self.bit_pos += 1;
        Some(((byte >> shift) & 1) as u32)
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        if n > 32 || (n as usize) > self.remaining_bits() {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | self.read_bit()?;
        }
        Some(val)
    }

    fn skip_bits(&mut self, n: usize) -> Option<()> {
        if n > self.remaining_bits() {
            return None;
        }
        self.bit_pos += n;
        Some(())
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut leading_zeros = 0u8;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 31 {
                return None;
            }
        }
        if leading_zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(leading_zeros)?;
        let val = ((1u64 << leading_zeros) - 1) + (suffix as u64);
        u32::try_from(val).ok()
    }
}

#[derive(Clone, Copy, Debug)]
struct HevcPtl {
    profile_space: u8,
    tier_flag: u8,
    profile_idc: u8,
    profile_compatibility_flags: u32,
    constraint_flags: [u8; 6],
    level_idc: u8,
}

#[derive(Clone, Copy, Debug)]
struct HevcSpsInfo {
    ptl: HevcPtl,
    num_temporal_layers: u8,
    temporal_id_nested: u8,
    chroma_format_idc: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
}

/// Parse ITU-T H.265 Section 7.3.3 `profile_tier_level(1, max_sub_layers_minus1)`.
fn parse_hevc_ptl(br: &mut BitReader<'_>, max_sub_layers_minus1: u8) -> Option<HevcPtl> {
    let profile_space = br.read_bits(2)? as u8;
    let tier_flag = br.read_bits(1)? as u8;
    let profile_idc = br.read_bits(5)? as u8;
    let profile_compatibility_flags = br.read_bits(32)?;
    let mut constraint_flags = [0u8; 6];
    for b in &mut constraint_flags {
        *b = br.read_bits(8)? as u8;
    }
    let level_idc = br.read_bits(8)? as u8;

    let n_sub = (max_sub_layers_minus1 as usize).min(7);
    let mut sub_profile_present = [false; 7];
    let mut sub_level_present = [false; 7];
    for i in 0..n_sub {
        sub_profile_present[i] = br.read_bit()? != 0;
        sub_level_present[i] = br.read_bit()? != 0;
    }
    if n_sub > 0 {
        for _ in n_sub..8 {
            br.skip_bits(2)?;
        }
    }
    for i in 0..n_sub {
        if sub_profile_present[i] {
            br.skip_bits(88)?;
        }
        if sub_level_present[i] {
            br.skip_bits(8)?;
        }
    }

    Some(HevcPtl {
        profile_space,
        tier_flag,
        profile_idc,
        profile_compatibility_flags,
        constraint_flags,
        level_idc,
    })
}

/// Parse ITU-T H.265 Section 7.3.2.1 VPS NAL unit for PTL and temporal-layer metadata.
fn parse_hevc_vps(nal: &[u8]) -> Option<(HevcPtl, u8, u8)> {
    if nal.len() < 3 || ((nal[0] >> 1) & 0x3F) != 32 {
        return None;
    }
    let rbsp = nal_to_rbsp(&nal[2..]);
    let mut br = BitReader::new(&rbsp);
    br.skip_bits(4)?; // vps_video_parameter_set_id
    br.skip_bits(2)?; // vps_base_layer_internal_flag + vps_base_layer_available_flag
    br.skip_bits(6)?; // vps_max_layers_minus1
    let max_sub_layers_minus1 = br.read_bits(3)? as u8;
    let temporal_id_nesting_flag = br.read_bits(1)? as u8;
    br.skip_bits(16)?; // vps_reserved_0xffff_16bits
    let ptl = parse_hevc_ptl(&mut br, max_sub_layers_minus1)?;
    Some((ptl, (max_sub_layers_minus1 + 1).min(7), temporal_id_nesting_flag))
}

/// Parse ITU-T H.265 Section 7.3.2.2.1 SPS NAL unit for PTL, temporal-layer, chroma, and bit depths.
fn parse_hevc_sps(nal: &[u8]) -> Option<HevcSpsInfo> {
    if nal.len() < 3 || ((nal[0] >> 1) & 0x3F) != 33 {
        return None;
    }
    let rbsp = nal_to_rbsp(&nal[2..]);
    let mut br = BitReader::new(&rbsp);
    br.skip_bits(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = br.read_bits(3)? as u8;
    let temporal_id_nesting_flag = br.read_bits(1)? as u8;
    let ptl = parse_hevc_ptl(&mut br, max_sub_layers_minus1)?;
    let _sps_id = br.read_ue()?;
    let chroma_format_idc = br.read_ue()?;
    if chroma_format_idc > 3 {
        return None;
    }
    if chroma_format_idc == 3 {
        br.skip_bits(1)?; // separate_colour_plane_flag
    }
    let _pic_width = br.read_ue()?;
    let _pic_height = br.read_ue()?;
    if br.read_bit()? != 0 {
        // conformance_window_flag
        let _ = br.read_ue()?;
        let _ = br.read_ue()?;
        let _ = br.read_ue()?;
        let _ = br.read_ue()?;
    }
    let bit_depth_luma_minus8 = br.read_ue()?;
    let bit_depth_chroma_minus8 = br.read_ue()?;
    if bit_depth_luma_minus8 > 7 || bit_depth_chroma_minus8 > 7 {
        return None;
    }
    Some(HevcSpsInfo {
        ptl,
        num_temporal_layers: (max_sub_layers_minus1 + 1).min(7),
        temporal_id_nested: temporal_id_nesting_flag,
        chroma_format_idc: chroma_format_idc as u8,
        bit_depth_luma_minus8: bit_depth_luma_minus8 as u8,
        bit_depth_chroma_minus8: bit_depth_chroma_minus8 as u8,
    })
}

/// Build an ISO 14496-15 `hvcC` configuration record from raw HEVC VPS/SPS/PPS NAL units,
/// deriving profile, tier, level, compatibility/constraint flags, chroma format, bit depths,
/// and temporal-layer metadata from the parsed parameter sets.
pub(crate) fn build_hvcc_from_param_sets(
    vps_list: &[Vec<u8>],
    sps_list: &[Vec<u8>],
    pps_list: &[Vec<u8>],
) -> Option<Vec<u8>> {
    if sps_list.is_empty() {
        return None;
    }
    let mut ptl_seen = false;
    let mut general_profile_space = 0u8;
    let mut general_tier_flag = 0u8;
    let mut general_profile_idc = 0u8;
    let mut general_profile_compatibility_flags = u32::MAX;
    let mut general_constraint_indicator_flags = [0xFFu8; 6];
    let mut general_level_idc = 0u8;
    let mut num_temporal_layers = 0u8;
    let mut temporal_id_nested = 1u8;
    let mut sps_seen = false;
    let mut chroma_format_idc = 0u8;
    let mut bit_depth_luma_minus8 = 0u8;
    let mut bit_depth_chroma_minus8 = 0u8;

    let mut merge_ptl = |ptl: HevcPtl, layers: u8, nested: u8| {
        if !ptl_seen {
            general_profile_space = ptl.profile_space;
            general_tier_flag = ptl.tier_flag;
            general_profile_idc = ptl.profile_idc;
            general_profile_compatibility_flags = ptl.profile_compatibility_flags;
            general_constraint_indicator_flags = ptl.constraint_flags;
            general_level_idc = ptl.level_idc;
            num_temporal_layers = layers.min(7);
            temporal_id_nested = nested & 1;
            ptl_seen = true;
        } else {
            general_profile_space = ptl.profile_space;
            if general_tier_flag < ptl.tier_flag {
                general_level_idc = ptl.level_idc;
            } else if general_tier_flag == ptl.tier_flag {
                general_level_idc = general_level_idc.max(ptl.level_idc);
            }
            general_tier_flag = general_tier_flag.max(ptl.tier_flag);
            general_profile_idc = general_profile_idc.max(ptl.profile_idc);
            general_profile_compatibility_flags &= ptl.profile_compatibility_flags;
            for (dst, &src) in general_constraint_indicator_flags
                .iter_mut()
                .zip(&ptl.constraint_flags)
            {
                *dst &= src;
            }
            num_temporal_layers = num_temporal_layers.max(layers.min(7));
            temporal_id_nested &= nested & 1;
        }
    };

    for vps in vps_list {
        if let Some((ptl, layers, nested)) = parse_hevc_vps(vps) {
            merge_ptl(ptl, layers, nested);
        }
    }
    for sps in sps_list {
        if let Some(info) = parse_hevc_sps(sps) {
            merge_ptl(info.ptl, info.num_temporal_layers, info.temporal_id_nested);
            chroma_format_idc = info.chroma_format_idc;
            bit_depth_luma_minus8 = info.bit_depth_luma_minus8;
            bit_depth_chroma_minus8 = info.bit_depth_chroma_minus8;
            sps_seen = true;
        }
    }
    if !sps_seen || !ptl_seen {
        return None;
    }

    let mut arrays: Vec<(u8, &[Vec<u8>])> = Vec::new();
    if !vps_list.is_empty() {
        arrays.push((32, vps_list));
    }
    if !sps_list.is_empty() {
        arrays.push((33, sps_list));
    }
    if !pps_list.is_empty() {
        arrays.push((34, pps_list));
    }
    let mut out = Vec::with_capacity(64);
    out.push(1); // configurationVersion
    out.push(
        ((general_profile_space & 0x03) << 6)
            | ((general_tier_flag & 0x01) << 5)
            | (general_profile_idc & 0x1F),
    );
    out.extend_from_slice(&general_profile_compatibility_flags.to_be_bytes());
    out.extend_from_slice(&general_constraint_indicator_flags);
    out.push(general_level_idc);
    out.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc = 0
    out.push(0xFC); // parallelismType = 0
    out.push(0xFC | (chroma_format_idc & 0x03));
    out.push(0xF8 | (bit_depth_luma_minus8 & 0x07));
    out.push(0xF8 | (bit_depth_chroma_minus8 & 0x07));
    out.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate = 0
    out.push(((num_temporal_layers & 0x07) << 3) | ((temporal_id_nested & 0x01) << 2) | 0x03);
    out.push(arrays.len() as u8);
    for (nal_type, list) in arrays {
        out.push(0x80 | (nal_type & 0x3F)); // array_completeness = 1
        let cnt = list.len().min(u16::MAX as usize) as u16;
        out.extend_from_slice(&cnt.to_be_bytes());
        for nal in list.iter().take(cnt as usize) {
            let len = nal.len().min(u16::MAX as usize) as u16;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&nal[..len as usize]);
        }
    }
    Some(out)
}

/// Record unique H.264 SPS/PPS parameter sets and IDR keyframe flags from parsed NAL units.
fn collect_h264_param_sets_from_nals(
    nals: &[&[u8]],
    sps_list: &mut Vec<Vec<u8>>,
    pps_list: &mut Vec<Vec<u8>>,
    is_keyframe: &mut bool,
) {
    for &nal in nals {
        if nal.is_empty() {
            continue;
        }
        match nal[0] & 0x1F {
            7 => {
                if !sps_list.iter().any(|x| x.as_slice() == nal) {
                    sps_list.push(nal.to_vec());
                }
            }
            8 => {
                if !pps_list.iter().any(|x| x.as_slice() == nal) {
                    pps_list.push(nal.to_vec());
                }
            }
            5 => {
                *is_keyframe = true;
            }
            _ => {}
        }
    }
}

/// Record unique HEVC VPS/SPS/PPS parameter sets and IRAP keyframe flags from parsed NAL units.
fn collect_hevc_param_sets_from_nals(
    nals: &[&[u8]],
    vps_list: &mut Vec<Vec<u8>>,
    sps_list: &mut Vec<Vec<u8>>,
    pps_list: &mut Vec<Vec<u8>>,
    is_keyframe: &mut bool,
) {
    for &nal in nals {
        if nal.is_empty() {
            continue;
        }
        match (nal[0] >> 1) & 0x3F {
            32 => {
                if !vps_list.iter().any(|x| x.as_slice() == nal) {
                    vps_list.push(nal.to_vec());
                }
            }
            33 => {
                if !sps_list.iter().any(|x| x.as_slice() == nal) {
                    sps_list.push(nal.to_vec());
                }
            }
            34 => {
                if !pps_list.iter().any(|x| x.as_slice() == nal) {
                    pps_list.push(nal.to_vec());
                }
            }
            16..=21 => {
                *is_keyframe = true;
            }
            _ => {}
        }
    }
}

/// Convert H.264 Annex-B sample bytes to 4-byte length-prefixed AVCC format, updating SPS/PPS.
fn normalize_h264_for_mp4(
    data: &[u8],
    sps_list: &mut Vec<Vec<u8>>,
    pps_list: &mut Vec<Vec<u8>>,
    is_keyframe: &mut bool,
) -> Vec<u8> {
    if !has_annex_b_start_code(data) {
        return data.to_vec();
    }
    let nals = split_annex_b_nals(data);
    collect_h264_param_sets_from_nals(&nals, sps_list, pps_list, is_keyframe);
    let mut out = Vec::with_capacity(data.len() + nals.len() * 4);
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        if let Ok(len32) = u32::try_from(nal.len()) {
            out.extend_from_slice(&len32.to_be_bytes());
            out.extend_from_slice(nal);
        }
    }
    out
}

/// Convert HEVC Annex-B sample bytes to 4-byte length-prefixed HVCC format, updating VPS/SPS/PPS.
fn normalize_hevc_for_mp4(
    data: &[u8],
    vps_list: &mut Vec<Vec<u8>>,
    sps_list: &mut Vec<Vec<u8>>,
    pps_list: &mut Vec<Vec<u8>>,
    is_keyframe: &mut bool,
) -> Vec<u8> {
    if !has_annex_b_start_code(data) {
        return data.to_vec();
    }
    let nals = split_annex_b_nals(data);
    collect_hevc_param_sets_from_nals(&nals, vps_list, sps_list, pps_list, is_keyframe);
    let mut out = Vec::with_capacity(data.len() + nals.len() * 4);
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        if let Ok(len32) = u32::try_from(nal.len()) {
            out.extend_from_slice(&len32.to_be_bytes());
            out.extend_from_slice(nal);
        }
    }
    out
}

// ============================================================================
// ContainerMuxer (MP4 / WAVE / AVI)
// ============================================================================

pub(crate) struct ContainerMuxer {
    kind: ContainerKind,
    target: OutputTarget,
    tracks: Vec<TrackMuxState>,
    started: bool,
    finalized: bool,
    // Container-specific stream bookmarks
    direct: Option<Box<sink::Direct>>,
    mp4_mdat_start: u64,
    wave_data_start: u64,
    wave_data_bytes: u64,
    avi_movi_list_start: u64,
    avi_idx_entries: Vec<AviIdxEntry>,
}

struct AviIdxEntry {
    chunk_id: [u8; 4],
    flags: u32,
    offset_from_movi: u32,
    size: u32,
}

impl ContainerMuxer {
    pub(crate) fn new(kind: ContainerKind, target: OutputTarget) -> Self {
        Self {
            kind,
            target,
            tracks: Vec::new(),
            started: false,
            finalized: false,
            direct: None,
            mp4_mdat_start: 0,
            wave_data_start: 0,
            wave_data_bytes: 0,
            avi_movi_list_start: 0,
            avi_idx_entries: Vec::new(),
        }
    }

    pub(crate) fn is_finalized(&self) -> bool {
        self.finalized
    }

    pub(crate) fn add_track(&mut self, format: TrackFormat) -> usize {
        let idx = self.tracks.len();
        self.tracks.push(TrackMuxState {
            format,
            samples: Vec::new(),
            total_bytes: 0,
            avi_chunk_count: 0,
            encoder_delay_samples: 0,
            valid_media_ticks: None,
        });
        idx
    }

    /// Replace the track's video decoder configuration with the native encoder's actual
    /// `avcC`/`hvcC` atom, clearing any stale out-of-band parameter sets from the target
    /// media type so the container always matches the emitted bitstream.
    pub(crate) fn set_video_codec_config(&mut self, track_idx: usize, config: Vec<u8>) {
        let Some(t) = self.tracks.get_mut(track_idx) else {
            return;
        };
        match &mut t.format {
            TrackFormat::VideoH264 {
                avcc,
                sps_list,
                pps_list,
                ..
            } => {
                if avcc.as_deref() != Some(config.as_slice()) {
                    *avcc = Some(config);
                    sps_list.clear();
                    pps_list.clear();
                }
            }
            TrackFormat::VideoHevc {
                hvcc,
                vps_list,
                sps_list,
                pps_list,
                ..
            } => {
                if hvcc.as_deref() != Some(config.as_slice()) {
                    *hvcc = Some(config);
                    vps_list.clear();
                    sps_list.clear();
                    pps_list.clear();
                }
            }
            _ => {}
        }
    }

    /// Clear any caller-supplied target `MF_MT_MPEG_SEQUENCE_HEADER` when switching a track
    /// to native VideoToolbox encoding before writing starts so stale parameter sets cannot
    /// leak into the container before the encoder emits its real `avcC`/`hvcC`.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn clear_video_codec_config(&mut self, track_idx: usize) {
        let Some(t) = self.tracks.get_mut(track_idx) else {
            return;
        };
        match &mut t.format {
            TrackFormat::VideoH264 {
                avcc,
                sps_list,
                pps_list,
                ..
            } => {
                *avcc = None;
                sps_list.clear();
                pps_list.clear();
            }
            TrackFormat::VideoHevc {
                hvcc,
                vps_list,
                sps_list,
                pps_list,
                ..
            } => {
                *hvcc = None;
                vps_list.clear();
                sps_list.clear();
                pps_list.clear();
            }
            _ => {}
        }
    }

    pub(crate) fn merge_video_decoder_config(
        &mut self,
        track_idx: usize,
        raw_cfg: Option<Vec<u8>>,
        vps: Vec<Vec<u8>>,
        sps: Vec<Vec<u8>>,
        pps: Vec<Vec<u8>>,
    ) {
        let Some(t) = self.tracks.get_mut(track_idx) else {
            return;
        };
        match &mut t.format {
            TrackFormat::VideoH264 {
                avcc,
                sps_list,
                pps_list,
                ..
            } => {
                if avcc.is_none() && sps_list.is_empty() && pps_list.is_empty() {
                    if let Some(cfg) = raw_cfg {
                        *avcc = Some(cfg);
                    }
                }
                for n in sps {
                    if !n.is_empty() && !sps_list.iter().any(|x| x == &n) {
                        sps_list.push(n);
                    }
                }
                for n in pps {
                    if !n.is_empty() && !pps_list.iter().any(|x| x == &n) {
                        pps_list.push(n);
                    }
                }
            }
            TrackFormat::VideoHevc {
                hvcc,
                vps_list,
                sps_list,
                pps_list,
                ..
            } => {
                if hvcc.is_none()
                    && vps_list.is_empty()
                    && sps_list.is_empty()
                    && pps_list.is_empty()
                {
                    if let Some(cfg) = raw_cfg {
                        *hvcc = Some(cfg);
                    }
                }
                for n in vps {
                    if !n.is_empty() && !vps_list.iter().any(|x| x == &n) {
                        vps_list.push(n);
                    }
                }
                for n in sps {
                    if !n.is_empty() && !sps_list.iter().any(|x| x == &n) {
                        sps_list.push(n);
                    }
                }
                for n in pps {
                    if !n.is_empty() && !pps_list.iter().any(|x| x == &n) {
                        pps_list.push(n);
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn set_audio_specific_config(&mut self, track_idx: usize, asc: Vec<u8>) {
        if let Some(TrackMuxState {
            format: TrackFormat::AudioAac {
                audio_specific_config,
                ..
            },
            ..
        }) = self.tracks.get_mut(track_idx)
        {
            // Keep AVI `hdrl` length invariant after `begin_avi()` has reserved its header span.
            let avi_len_locked = self.started && self.kind == ContainerKind::Avi;
            if !asc.is_empty() && (!avi_len_locked || asc.len() == audio_specific_config.len()) {
                *audio_specific_config = asc;
            }
        }
    }

    pub(crate) fn set_audio_trim(
        &mut self,
        track_idx: usize,
        encoder_delay_samples: u32,
        valid_media_ticks: Option<u64>,
    ) {
        if let Some(tr) = self.tracks.get_mut(track_idx) {
            tr.encoder_delay_samples = encoder_delay_samples;
            tr.valid_media_ticks = valid_media_ticks;
        }
    }

    pub(crate) fn begin(&mut self) -> Result<(), HRESULT> {
        if self.started {
            return Ok(());
        }
        match self.kind {
            ContainerKind::Mp4 => self.begin_mp4()?,
            ContainerKind::Wave => self.begin_wave()?,
            ContainerKind::Avi => self.begin_avi()?,
        }
        self.started = true;
        Ok(())
    }

    pub(crate) fn write_sample(
        &mut self,
        track_idx: usize,
        data: &[u8],
        pts_100ns: i64,
        dur_100ns: i64,
        mut is_keyframe: bool,
        framing: PacketFraming,
    ) -> Result<u64, HRESULT> {
        if !self.started || self.finalized {
            return Err(E_FAIL);
        }
        if track_idx >= self.tracks.len() {
            return Err(E_INVALIDARG);
        }

        match self.kind {
            ContainerKind::Mp4 => {
                // Native VideoToolbox packets are already 4-byte length-prefixed AVCC/HVCC;
                // bypass Annex-B detection so 256..=511-byte NALs (`00 00 01 XX`) are never mangled,
                // while still extracting inline parameter sets when no out-of-band `avcC`/`hvcC`
                // configuration has been supplied.
                let owned_payload: Option<Vec<u8>> = if framing == PacketFraming::LengthPrefixed {
                    match &mut self.tracks[track_idx].format {
                        TrackFormat::VideoH264 {
                            avcc,
                            sps_list,
                            pps_list,
                            ..
                        } if avcc.is_none() => {
                            if let Some(nals) = split_length_prefixed_nals(data) {
                                collect_h264_param_sets_from_nals(
                                    &nals,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                            }
                        }
                        TrackFormat::VideoHevc {
                            hvcc,
                            vps_list,
                            sps_list,
                            pps_list,
                            ..
                        } if hvcc.is_none() => {
                            if let Some(nals) = split_length_prefixed_nals(data) {
                                collect_hevc_param_sets_from_nals(
                                    &nals,
                                    vps_list,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                            }
                        }
                        _ => {}
                    }
                    None
                } else {
                    match &mut self.tracks[track_idx].format {
                        TrackFormat::VideoH264 {
                            avcc,
                            sps_list,
                            pps_list,
                            ..
                        } => {
                            let declared_len_size = match avcc.as_deref() {
                                Some(cfg) => avcc_nal_length_size(cfg).ok_or(E_INVALIDARG)?,
                                None => 4,
                            };
                            if has_annex_b_start_code(data) {
                                Some(normalize_h264_for_mp4(
                                    data,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                ))
                            } else if declared_len_size != 4 {
                                if let Some(nals) =
                                    split_length_prefixed_nals_with_size(data, declared_len_size)
                                {
                                    collect_h264_param_sets_from_nals(
                                        &nals,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                    Some(write_nals_4byte(&nals)?)
                                } else if let Some(nals) = split_length_prefixed_nals(data) {
                                    collect_h264_param_sets_from_nals(
                                        &nals,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                    None
                                } else {
                                    return Err(E_INVALIDARG);
                                }
                            } else {
                                if let Some(nals) = split_length_prefixed_nals(data) {
                                    collect_h264_param_sets_from_nals(
                                        &nals,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                }
                                None
                            }
                        }
                        TrackFormat::VideoHevc {
                            hvcc,
                            vps_list,
                            sps_list,
                            pps_list,
                            ..
                        } => {
                            let declared_len_size = match hvcc.as_deref() {
                                Some(cfg) => hvcc_nal_length_size(cfg).ok_or(E_INVALIDARG)?,
                                None => 4,
                            };
                            if has_annex_b_start_code(data) {
                                Some(normalize_hevc_for_mp4(
                                    data,
                                    vps_list,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                ))
                            } else if declared_len_size != 4 {
                                if let Some(nals) =
                                    split_length_prefixed_nals_with_size(data, declared_len_size)
                                {
                                    collect_hevc_param_sets_from_nals(
                                        &nals,
                                        vps_list,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                    Some(write_nals_4byte(&nals)?)
                                } else if let Some(nals) = split_length_prefixed_nals(data) {
                                    collect_hevc_param_sets_from_nals(
                                        &nals,
                                        vps_list,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                    None
                                } else {
                                    return Err(E_INVALIDARG);
                                }
                            } else {
                                if let Some(nals) = split_length_prefixed_nals(data) {
                                    collect_hevc_param_sets_from_nals(
                                        &nals,
                                        vps_list,
                                        sps_list,
                                        pps_list,
                                        &mut is_keyframe,
                                    );
                                }
                                None
                            }
                        }
                        _ => None,
                    }
                };
                let bytes = owned_payload.as_deref().unwrap_or(data);
                if self.fragmented() {
                    return self.fragment(track_idx, bytes, pts_100ns, dur_100ns, is_keyframe);
                }
                let size32 = u32::try_from(bytes.len()).map_err(|_| E_INVALIDARG)?;
                let offset = self.target.position()?;
                self.target.write_all(bytes)?;
                let tr = &mut self.tracks[track_idx];
                tr.samples.push(SampleRecord {
                    offset,
                    size: size32,
                    pts_100ns,
                    dur_100ns,
                    is_keyframe,
                });
                tr.total_bytes = tr.total_bytes.saturating_add(bytes.len() as u64);
                Ok(bytes.len() as u64)
            }
            ContainerKind::Wave => {
                let next_total = self
                    .wave_data_bytes
                    .checked_add(data.len() as u64)
                    .ok_or(E_FAIL)?;
                if next_total > (u32::MAX as u64) - 64 {
                    return Err(E_FAIL);
                }
                let offset = self.target.position()?;
                self.target.write_all(data)?;
                self.wave_data_bytes = next_total;
                let tr = &mut self.tracks[track_idx];
                tr.samples.push(SampleRecord {
                    offset,
                    size: data.len() as u32,
                    pts_100ns,
                    dur_100ns,
                    is_keyframe: true,
                });
                tr.total_bytes = tr.total_bytes.saturating_add(data.len() as u64);
                Ok(data.len() as u64)
            }
            ContainerKind::Avi => {
                // AVI H.264 / HEVC streams expect Annex-B start-code framing with inline
                // parameter sets on keyframes rather than length-prefixed AVCC/HVCC.
                let owned_avi_payload: Option<Vec<u8>> = {
                    let tr = &mut self.tracks[track_idx];
                    let is_first = tr.samples.is_empty();
                    let declared_len_size = match &tr.format {
                        TrackFormat::VideoH264 { avcc: Some(cfg), .. } => {
                            avcc_nal_length_size(cfg).ok_or(E_INVALIDARG)?
                        }
                        TrackFormat::VideoHevc { hvcc: Some(cfg), .. } => {
                            hvcc_nal_length_size(cfg).ok_or(E_INVALIDARG)?
                        }
                        _ => 4,
                    };
                    let lp_nals = if framing == PacketFraming::LengthPrefixed {
                        split_length_prefixed_nals(data)
                    } else if has_annex_b_start_code(data) {
                        None
                    } else {
                        split_length_prefixed_nals_with_size(data, declared_len_size).or_else(
                            || {
                                if declared_len_size != 4 {
                                    split_length_prefixed_nals(data)
                                } else {
                                    None
                                }
                            },
                        )
                    };
                    if let Some(nals) = lp_nals {
                        match &mut tr.format {
                            TrackFormat::VideoH264 {
                                avcc,
                                sps_list,
                                pps_list,
                                ..
                            } => {
                                collect_h264_param_sets_from_nals(
                                    &nals,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                                let params = if is_keyframe || is_first {
                                    h264_param_sets(avcc.as_deref(), sps_list, pps_list)
                                } else {
                                    Vec::new()
                                };
                                Some(convert_nals_to_annex_b(&nals, &params))
                            }
                            TrackFormat::VideoHevc {
                                hvcc,
                                vps_list,
                                sps_list,
                                pps_list,
                                ..
                            } => {
                                collect_hevc_param_sets_from_nals(
                                    &nals,
                                    vps_list,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                                let params = if is_keyframe || is_first {
                                    hevc_param_sets(hvcc.as_deref(), vps_list, sps_list, pps_list)
                                } else {
                                    Vec::new()
                                };
                                Some(convert_nals_to_annex_b(&nals, &params))
                            }
                            _ => None,
                        }
                    } else {
                        match &mut tr.format {
                            TrackFormat::VideoH264 {
                                avcc,
                                sps_list,
                                pps_list,
                                ..
                            } if has_annex_b_start_code(data) => {
                                let nals = split_annex_b_nals(data);
                                collect_h264_param_sets_from_nals(
                                    &nals,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                                if is_keyframe || is_first {
                                    let params =
                                        h264_param_sets(avcc.as_deref(), sps_list, pps_list);
                                    prepend_missing_param_sets_annex_b(data, &nals, &params)
                                } else {
                                    None
                                }
                            }
                            TrackFormat::VideoHevc {
                                hvcc,
                                vps_list,
                                sps_list,
                                pps_list,
                                ..
                            } if has_annex_b_start_code(data) => {
                                let nals = split_annex_b_nals(data);
                                collect_hevc_param_sets_from_nals(
                                    &nals,
                                    vps_list,
                                    sps_list,
                                    pps_list,
                                    &mut is_keyframe,
                                );
                                if is_keyframe || is_first {
                                    let params = hevc_param_sets(
                                        hvcc.as_deref(),
                                        vps_list,
                                        sps_list,
                                        pps_list,
                                    );
                                    prepend_missing_param_sets_annex_b(data, &nals, &params)
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        }
                    }
                };
                let bytes = owned_avi_payload.as_deref().unwrap_or(data);
                let size32 = u32::try_from(bytes.len()).map_err(|_| E_INVALIDARG)?;
                let is_video = matches!(
                    self.tracks[track_idx].format,
                    TrackFormat::VideoH264 { .. }
                        | TrackFormat::VideoHevc { .. }
                        | TrackFormat::VideoRaw { .. }
                );
                let d0 = b'0' + ((track_idx / 10) % 10) as u8;
                let d1 = b'0' + (track_idx % 10) as u8;
                let chunk_id = if is_video {
                    [d0, d1, b'd', b'c']
                } else {
                    [d0, d1, b'w', b'b']
                };

                // Preserve forward timestamp gaps in AVI by inserting zero-byte drop frames
                // (for video / VBR AAC) or silent PCM padding (for uncompressed audio).
                if let Some(first_pts) = self.tracks[track_idx].samples.first().map(|s| s.pts_100ns)
                {
                    if pts_100ns > first_pts {
                        let rel_100ns = (pts_100ns as i128 - first_pts as i128) as u128;
                        enum AviGap {
                            None,
                            ZeroChunks(u64),
                            SilentPcm {
                                bytes: u64,
                                fill: u8,
                                block_align: usize,
                            },
                        }
                        let gap = match &self.tracks[track_idx].format {
                            TrackFormat::VideoH264 {
                                fps_num, fps_den, ..
                            }
                            | TrackFormat::VideoHevc {
                                fps_num, fps_den, ..
                            }
                            | TrackFormat::VideoRaw {
                                fps_num, fps_den, ..
                            } => {
                                let num = (*fps_num).max(1) as u128;
                                let den = (*fps_den).max(1) as u128;
                                let target_slot = ((rel_100ns * num + 5_000_000 * den)
                                    / (10_000_000 * den))
                                    as u64;
                                let cur = self.tracks[track_idx].avi_chunk_count;
                                if target_slot > cur {
                                    AviGap::ZeroChunks(target_slot - cur)
                                } else {
                                    AviGap::None
                                }
                            }
                            TrackFormat::AudioPcm {
                                sample_rate,
                                channels,
                                bits_per_sample,
                                is_float,
                            } => {
                                let sr = (*sample_rate).max(1) as u128;
                                let block_align =
                                    ((*channels as u64) * ((*bits_per_sample as u64) / 8)).max(1);
                                let cur_frames = self.tracks[track_idx].total_bytes / block_align;
                                let target_frames =
                                    ((rel_100ns * sr + 5_000_000) / 10_000_000) as u64;
                                let min_gap_frames = ((*sample_rate as u64) / 1000).max(1);
                                if target_frames > cur_frames + min_gap_frames {
                                    let pad_frames = target_frames - cur_frames;
                                    let pad_bytes = pad_frames
                                        .checked_mul(block_align)
                                        .ok_or(E_INVALIDARG)?;
                                    let fill = if !*is_float && *bits_per_sample == 8 {
                                        0x80
                                    } else {
                                        0x00
                                    };
                                    AviGap::SilentPcm {
                                        bytes: pad_bytes,
                                        fill,
                                        block_align: block_align as usize,
                                    }
                                } else {
                                    AviGap::None
                                }
                            }
                            TrackFormat::AudioAac { sample_rate, .. } => {
                                let sr = (*sample_rate).max(1) as u128;
                                let target_pkt = ((rel_100ns * sr + 5_000_000 * 1024)
                                    / (10_000_000 * 1024))
                                    as u64;
                                let cur = self.tracks[track_idx].avi_chunk_count;
                                if target_pkt > cur {
                                    AviGap::ZeroChunks(target_pkt - cur)
                                } else {
                                    AviGap::None
                                }
                            }
                        };

                        match gap {
                            AviGap::None => {}
                            AviGap::ZeroChunks(n) => {
                                if n > 1_000_000 {
                                    return Err(E_INVALIDARG);
                                }
                                for _ in 0..n {
                                    let zpos = self.target.position()?;
                                    let zrel = u32::try_from(
                                        zpos.saturating_sub(self.avi_movi_list_start + 8),
                                    )
                                    .map_err(|_| E_FAIL)?;
                                    self.target.write_all(&chunk_id)?;
                                    self.target.write_all(&0u32.to_le_bytes())?;
                                    self.avi_idx_entries.push(AviIdxEntry {
                                        chunk_id,
                                        flags: 0,
                                        offset_from_movi: zrel,
                                        size: 0,
                                    });
                                }
                                self.tracks[track_idx].avi_chunk_count =
                                    self.tracks[track_idx].avi_chunk_count.saturating_add(n);
                            }
                            AviGap::SilentPcm {
                                bytes: mut rem,
                                fill,
                                block_align,
                            } => {
                                if rem > 256 * 1024 * 1024 {
                                    return Err(E_INVALIDARG);
                                }
                                // Keep every AVI PCM silence chunk aligned to complete frames
                                // (`block_align`) so independent chunk decoders never split samples.
                                let ba = block_align.max(1);
                                let max_chunk = (65536 / ba).max(1) * ba;
                                let silence = vec![fill; (rem as usize).min(max_chunk)];
                                while rem > 0 {
                                    let take = (rem as usize).min(silence.len());
                                    let spos = self.target.position()?;
                                    let srel = u32::try_from(
                                        spos.saturating_sub(self.avi_movi_list_start + 8),
                                    )
                                    .map_err(|_| E_FAIL)?;
                                    self.target.write_all(&chunk_id)?;
                                    self.target.write_all(&(take as u32).to_le_bytes())?;
                                    self.target.write_all(&silence[..take])?;
                                    if (take & 1) != 0 {
                                        self.target.write_all(&[0u8])?;
                                    }
                                    self.avi_idx_entries.push(AviIdxEntry {
                                        chunk_id,
                                        flags: 0x10,
                                        offset_from_movi: srel,
                                        size: take as u32,
                                    });
                                    self.tracks[track_idx].total_bytes = self.tracks[track_idx]
                                        .total_bytes
                                        .saturating_add(take as u64);
                                    self.tracks[track_idx].avi_chunk_count = self.tracks[track_idx]
                                        .avi_chunk_count
                                        .saturating_add(1);
                                    rem -= take as u64;
                                }
                            }
                        }
                    }
                }

                let chunk_pos = self.target.position()?;
                let rel_off = u32::try_from(
                    chunk_pos
                        .saturating_sub(self.avi_movi_list_start + 8),
                )
                .map_err(|_| E_FAIL)?;
                self.target.write_all(&chunk_id)?;
                self.target.write_all(&size32.to_le_bytes())?;
                self.target.write_all(bytes)?;
                if (bytes.len() & 1) != 0 {
                    self.target.write_all(&[0u8])?;
                }
                self.avi_idx_entries.push(AviIdxEntry {
                    chunk_id,
                    flags: if is_keyframe || !is_video { 0x10 } else { 0 }, // AVIIF_KEYFRAME
                    offset_from_movi: rel_off,
                    size: size32,
                });
                let tr = &mut self.tracks[track_idx];
                tr.samples.push(SampleRecord {
                    offset: chunk_pos + 8,
                    size: size32,
                    pts_100ns,
                    dur_100ns,
                    is_keyframe,
                });
                tr.total_bytes = tr.total_bytes.saturating_add(bytes.len() as u64);
                tr.avi_chunk_count = tr.avi_chunk_count.saturating_add(1);
                Ok(bytes.len() as u64)
            }
        }
    }

    pub(crate) fn finalize(&mut self) -> Result<(), HRESULT> {
        if self.finalized {
            return Ok(());
        }
        if !self.started {
            return Err(E_FAIL);
        }
        match self.kind {
            ContainerKind::Mp4 => self.finalize_mp4()?,
            ContainerKind::Wave => self.finalize_wave()?,
            ContainerKind::Avi => self.finalize_avi()?,
        }
        self.target.flush_final()?;
        self.finalized = true;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // WAVE container implementation
    // ------------------------------------------------------------------------

    fn begin_wave(&mut self) -> Result<(), HRESULT> {
        let Some(TrackMuxState {
            format:
                TrackFormat::AudioPcm {
                    sample_rate,
                    channels,
                    bits_per_sample,
                    is_float,
                },
            ..
        }) = self.tracks.first()
        else {
            return Err(E_INVALIDARG);
        };
        let fmt_tag: u16 = if *is_float { 3 } else { 1 };
        let block_align: u16 = (*channels).saturating_mul((*bits_per_sample) / 8);
        let avg_bps: u32 = (*sample_rate).saturating_mul(block_align as u32);
        let fmt_chunk_size: u32 = if *is_float { 18 } else { 16 };

        let mut hdr = Vec::with_capacity(48);
        hdr.extend_from_slice(b"RIFF");
        hdr.extend_from_slice(&0u32.to_le_bytes()); // patched on finalize
        hdr.extend_from_slice(b"WAVE");
        hdr.extend_from_slice(b"fmt ");
        hdr.extend_from_slice(&fmt_chunk_size.to_le_bytes());
        hdr.extend_from_slice(&fmt_tag.to_le_bytes());
        hdr.extend_from_slice(&channels.to_le_bytes());
        hdr.extend_from_slice(&sample_rate.to_le_bytes());
        hdr.extend_from_slice(&avg_bps.to_le_bytes());
        hdr.extend_from_slice(&block_align.to_le_bytes());
        hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
        if *is_float {
            hdr.extend_from_slice(&0u16.to_le_bytes()); // cbSize = 0
        }
        hdr.extend_from_slice(b"data");
        hdr.extend_from_slice(&0u32.to_le_bytes()); // patched on finalize
        self.target.write_all(&hdr)?;
        self.wave_data_start = hdr.len() as u64;
        self.wave_data_bytes = 0;
        Ok(())
    }

    fn finalize_wave(&mut self) -> Result<(), HRESULT> {
        if (self.wave_data_bytes & 1) != 0 {
            self.target.write_all(&[0u8])?;
        }
        let end_pos = self.target.position()?;
        let riff_size = u32::try_from(end_pos.saturating_sub(8)).map_err(|_| E_FAIL)?;
        let data_size = u32::try_from(self.wave_data_bytes).map_err(|_| E_FAIL)?;
        self.target.seek_start(4)?;
        self.target.write_all(&riff_size.to_le_bytes())?;
        self.target.seek_start(self.wave_data_start - 4)?;
        self.target.write_all(&data_size.to_le_bytes())?;
        self.target.seek_start(end_pos)?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // AVI container implementation
    // ------------------------------------------------------------------------

    fn build_avi_hdrl(&self) -> Vec<u8> {
        // Determine primary video metrics for `avih`.
        let mut width = 0u32;
        let mut height = 0u32;
        let mut microsec_per_frame = 33_333u32;
        let mut total_frames = 0u32;
        let mut max_bps = 0u32;

        // Common AVI timeline origin across all tracks (0 for non-negative timestamps, or earliest
        // negative PTS) so per-stream start delays are encoded in `strh.dwStart`.
        let avi_origin_100ns: i64 = self
            .tracks
            .iter()
            .filter_map(|tr| tr.samples.first().map(|s| s.pts_100ns))
            .fold(0i64, |acc, p| acc.min(p));

        for tr in &self.tracks {
            match &tr.format {
                TrackFormat::VideoH264 {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                    avg_bitrate,
                    ..
                }
                | TrackFormat::VideoHevc {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                    avg_bitrate,
                    ..
                } => {
                    if width == 0 {
                        width = *w;
                        height = *h;
                        if *fps_num > 0 && *fps_den > 0 {
                            microsec_per_frame =
                                ((*fps_den as u64 * 1_000_000) / (*fps_num as u64)).max(1) as u32;
                        }
                        total_frames = tr.avi_chunk_count.min(u32::MAX as u64) as u32;
                    }
                    max_bps = max_bps.saturating_add(*avg_bitrate / 8);
                }
                TrackFormat::VideoRaw {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                    bit_count,
                    ..
                } => {
                    if width == 0 {
                        width = *w;
                        height = *h;
                        if *fps_num > 0 && *fps_den > 0 {
                            microsec_per_frame =
                                ((*fps_den as u64 * 1_000_000) / (*fps_num as u64)).max(1) as u32;
                        }
                        total_frames = tr.avi_chunk_count.min(u32::MAX as u64) as u32;
                    }
                    let frame_sz = ((*w as u64) * (*h as u64) * (*bit_count as u64)) / 8;
                    max_bps = max_bps.saturating_add(frame_sz.min(u32::MAX as u64) as u32);
                }
                TrackFormat::AudioPcm {
                    sample_rate,
                    channels,
                    bits_per_sample,
                    ..
                } => {
                    let bps = sample_rate
                        .saturating_mul(*channels as u32)
                        .saturating_mul((*bits_per_sample / 8) as u32);
                    max_bps = max_bps.saturating_add(bps);
                }
                TrackFormat::AudioAac { avg_bitrate, .. } => {
                    max_bps = max_bps.saturating_add(*avg_bitrate / 8);
                }
            }
        }

        // `avih` chunk (56 bytes payload)
        let mut avih = Vec::with_capacity(64);
        avih.extend_from_slice(b"avih");
        avih.extend_from_slice(&56u32.to_le_bytes());
        avih.extend_from_slice(&microsec_per_frame.to_le_bytes());
        avih.extend_from_slice(&max_bps.to_le_bytes());
        avih.extend_from_slice(&0u32.to_le_bytes()); // dwPaddingGranularity
        avih.extend_from_slice(&0x10u32.to_le_bytes()); // AVIF_HASINDEX
        avih.extend_from_slice(&total_frames.to_le_bytes());
        avih.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
        avih.extend_from_slice(&(self.tracks.len() as u32).to_le_bytes());
        avih.extend_from_slice(&0u32.to_le_bytes()); // dwSuggestedBufferSize
        avih.extend_from_slice(&width.to_le_bytes());
        avih.extend_from_slice(&height.to_le_bytes());
        avih.extend_from_slice(&[0u8; 16]); // dwReserved[4]

        let mut hdrl_body = Vec::new();
        hdrl_body.extend_from_slice(b"hdrl");
        hdrl_body.extend_from_slice(&avih);

        for tr in &self.tracks {
            let mut strl_body = Vec::new();
            strl_body.extend_from_slice(b"strl");
            let delay_100ns = tr
                .samples
                .first()
                .map(|s| (s.pts_100ns as i128 - avi_origin_100ns as i128).max(0) as u128)
                .unwrap_or(0);
            let calc_dw_start = |scale: u32, rate: u32| -> u32 {
                if delay_100ns == 0 || scale == 0 || rate == 0 {
                    return 0;
                }
                ((delay_100ns * (rate as u128) + 5_000_000 * (scale as u128))
                    / (10_000_000 * (scale as u128)))
                    .min(u32::MAX as u128) as u32
            };
            match &tr.format {
                TrackFormat::VideoH264 {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                    ..
                }
                | TrackFormat::VideoHevc {
                    width: w,
                    height: h,
                    fps_num,
                    fps_den,
                    ..
                } => {
                    let fourcc = if matches!(tr.format, TrackFormat::VideoH264 { .. }) {
                        *b"H264"
                    } else {
                        *b"HEVC"
                    };
                    let scale = (*fps_den).max(1);
                    let rate = (*fps_num).max(1);
                    let dw_start = calc_dw_start(scale, rate);
                    let max_sz = tr.samples.iter().map(|s| s.size).max().unwrap_or(0);
                    write_avi_strh(
                        &mut strl_body,
                        *b"vids",
                        fourcc,
                        scale,
                        rate,
                        dw_start,
                        tr.avi_chunk_count.min(u32::MAX as u64) as u32,
                        max_sz,
                        0,
                        *w as u16,
                        *h as u16,
                    );
                    write_avi_video_strf(&mut strl_body, *w, *h, 24, fourcc, (*w) * (*h) * 3);
                }
                TrackFormat::VideoRaw {
                    fourcc,
                    width: w,
                    height: h,
                    bit_count,
                    fps_num,
                    fps_den,
                } => {
                    let scale = (*fps_den).max(1);
                    let rate = (*fps_num).max(1);
                    let dw_start = calc_dw_start(scale, rate);
                    let max_sz = tr.samples.iter().map(|s| s.size).max().unwrap_or(0);
                    let bi_comp = if *fourcc == [0, 0, 0, 0] {
                        [0, 0, 0, 0]
                    } else {
                        *fourcc
                    };
                    write_avi_strh(
                        &mut strl_body,
                        *b"vids",
                        *fourcc,
                        scale,
                        rate,
                        dw_start,
                        tr.avi_chunk_count.min(u32::MAX as u64) as u32,
                        max_sz,
                        0,
                        *w as u16,
                        *h as u16,
                    );
                    let img_sz = (((*w as u64) * (*h as u64) * (*bit_count as u64)) / 8)
                        .min(u32::MAX as u64) as u32;
                    write_avi_video_strf(&mut strl_body, *w, *h, *bit_count, bi_comp, img_sz);
                }
                TrackFormat::AudioPcm {
                    sample_rate,
                    channels,
                    bits_per_sample,
                    is_float,
                } => {
                    let block_align = (*channels).saturating_mul((*bits_per_sample) / 8).max(1);
                    let avg_bps = sample_rate.saturating_mul(block_align as u32);
                    let dw_start = calc_dw_start(block_align as u32, avg_bps);
                    let total_samples = (tr.total_bytes / (block_align as u64)).min(u32::MAX as u64) as u32;
                    let max_sz = tr.samples.iter().map(|s| s.size).max().unwrap_or(0);
                    write_avi_strh(
                        &mut strl_body,
                        *b"auds",
                        [0, 0, 0, 0],
                        block_align as u32,
                        avg_bps,
                        dw_start,
                        total_samples,
                        max_sz,
                        block_align as u32,
                        0,
                        0,
                    );
                    let fmt_tag: u16 = if *is_float { 3 } else { 1 };
                    let mut strf = Vec::with_capacity(26);
                    strf.extend_from_slice(b"strf");
                    strf.extend_from_slice(&18u32.to_le_bytes());
                    strf.extend_from_slice(&fmt_tag.to_le_bytes());
                    strf.extend_from_slice(&channels.to_le_bytes());
                    strf.extend_from_slice(&sample_rate.to_le_bytes());
                    strf.extend_from_slice(&avg_bps.to_le_bytes());
                    strf.extend_from_slice(&block_align.to_le_bytes());
                    strf.extend_from_slice(&bits_per_sample.to_le_bytes());
                    strf.extend_from_slice(&0u16.to_le_bytes());
                    strl_body.extend_from_slice(&strf);
                }
                TrackFormat::AudioAac {
                    sample_rate,
                    channels,
                    avg_bitrate,
                    audio_specific_config,
                } => {
                    let avg_bps = (*avg_bitrate / 8).max(16_000);
                    let dw_start = calc_dw_start(1024, *sample_rate);
                    let max_sz = tr.samples.iter().map(|s| s.size).max().unwrap_or(0);
                    write_avi_strh(
                        &mut strl_body,
                        *b"auds",
                        [0, 0, 0, 0],
                        1024,
                        *sample_rate,
                        dw_start,
                        tr.avi_chunk_count.min(u32::MAX as u64) as u32,
                        max_sz,
                        0,
                        0,
                        0,
                    );
                    let asc_fallback;
                    let asc: &[u8] = if audio_specific_config.is_empty() {
                        asc_fallback = build_aac_lc_audio_specific_config(*sample_rate, *channels);
                        &asc_fallback
                    } else {
                        audio_specific_config.as_slice()
                    };
                    let cb_size = asc.len().min(u16::MAX as usize) as u16;
                    let chunk_size = 18u32 + (cb_size as u32);
                    let mut strf = Vec::with_capacity(8 + chunk_size as usize + 1);
                    strf.extend_from_slice(b"strf");
                    strf.extend_from_slice(&chunk_size.to_le_bytes());
                    strf.extend_from_slice(&0x00FFu16.to_le_bytes()); // WAVE_FORMAT_RAW_AAC1
                    strf.extend_from_slice(&channels.to_le_bytes());
                    strf.extend_from_slice(&sample_rate.to_le_bytes());
                    strf.extend_from_slice(&avg_bps.to_le_bytes());
                    strf.extend_from_slice(&1u16.to_le_bytes());
                    strf.extend_from_slice(&0u16.to_le_bytes());
                    strf.extend_from_slice(&cb_size.to_le_bytes());
                    strf.extend_from_slice(&asc[..cb_size as usize]);
                    if (chunk_size & 1) != 0 {
                        strf.push(0); // RIFF word-alignment pad byte
                    }
                    strl_body.extend_from_slice(&strf);
                }
            }
            hdrl_body.extend_from_slice(b"LIST");
            hdrl_body.extend_from_slice(&(strl_body.len() as u32).to_le_bytes());
            hdrl_body.extend_from_slice(&strl_body);
        }

        let mut list = Vec::with_capacity(8 + hdrl_body.len());
        list.extend_from_slice(b"LIST");
        list.extend_from_slice(&(hdrl_body.len() as u32).to_le_bytes());
        list.extend_from_slice(&hdrl_body);
        list
    }

    fn begin_avi(&mut self) -> Result<(), HRESULT> {
        let hdrl = self.build_avi_hdrl();
        let mut prefix = Vec::with_capacity(12 + hdrl.len() + 12);
        prefix.extend_from_slice(b"RIFF");
        prefix.extend_from_slice(&0u32.to_le_bytes()); // patched on finalize
        prefix.extend_from_slice(b"AVI ");
        prefix.extend_from_slice(&hdrl);
        self.avi_movi_list_start = prefix.len() as u64;
        prefix.extend_from_slice(b"LIST");
        prefix.extend_from_slice(&0u32.to_le_bytes()); // movi size patched on finalize
        prefix.extend_from_slice(b"movi");
        self.target.write_all(&prefix)?;
        Ok(())
    }

    fn finalize_avi(&mut self) -> Result<(), HRESULT> {
        let movi_end = self.target.position()?;
        let movi_size =
            u32::try_from(movi_end.saturating_sub(self.avi_movi_list_start + 8)).map_err(|_| E_FAIL)?;

        // Write `idx1` index chunk right after `movi`.
        let idx_payload_bytes = self
            .avi_idx_entries
            .len()
            .checked_mul(16)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(E_FAIL)?;
        let mut idx1 = Vec::with_capacity(8 + idx_payload_bytes as usize);
        idx1.extend_from_slice(b"idx1");
        idx1.extend_from_slice(&idx_payload_bytes.to_le_bytes());
        for e in &self.avi_idx_entries {
            idx1.extend_from_slice(&e.chunk_id);
            idx1.extend_from_slice(&e.flags.to_le_bytes());
            idx1.extend_from_slice(&e.offset_from_movi.to_le_bytes());
            idx1.extend_from_slice(&e.size.to_le_bytes());
        }
        self.target.write_all(&idx1)?;
        let end_pos = self.target.position()?;

        // Rewrite updated `hdrl` (exact frame counts / suggested buffer sizes) in-place (identical length!),
        // patch `RIFF` size and `movi` LIST size, and restore end position.
        let hdrl = self.build_avi_hdrl();
        debug_assert_eq!(12 + hdrl.len() as u64, self.avi_movi_list_start);
        let riff_size = u32::try_from(end_pos.saturating_sub(8)).map_err(|_| E_FAIL)?;
        self.target.seek_start(4)?;
        self.target.write_all(&riff_size.to_le_bytes())?;
        self.target.seek_start(12)?;
        self.target.write_all(&hdrl)?;
        self.target.seek_start(self.avi_movi_list_start + 4)?;
        self.target.write_all(&movi_size.to_le_bytes())?;
        self.target.seek_start(end_pos)?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // ISO BMFF / MP4 container implementation
    // ------------------------------------------------------------------------

    fn begin_mp4(&mut self) -> Result<(), HRESULT> {
        let has_hevc = self
            .tracks
            .iter()
            .any(|t| matches!(t.format, TrackFormat::VideoHevc { .. }));
        let mut ftyp = Vec::with_capacity(32);
        let mut body = Vec::with_capacity(24);
        body.extend_from_slice(self.brand());
        body.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        body.extend_from_slice(b"isom");
        body.extend_from_slice(b"iso2");
        body.extend_from_slice(if has_hevc { b"hvc1" } else { b"avc1" });
        body.extend_from_slice(b"mp41");
        write_mp4_box(&mut ftyp, *b"ftyp", &body);
        self.target.write_all(&ftyp)?;
        if self.fragmented() {
            // Delay moov until the first packet can supply in-band configuration.
            return Ok(());
        }

        // Write 16-byte extended-size `mdat` header so >4 GiB recordings work without moving data.
        self.mp4_mdat_start = ftyp.len() as u64;
        let mut mdat_hdr = [0u8; 16];
        mdat_hdr[0..4].copy_from_slice(&1u32.to_be_bytes()); // size == 1 => 64-bit largesize follows
        mdat_hdr[4..8].copy_from_slice(b"mdat");
        mdat_hdr[8..16].copy_from_slice(&16u64.to_be_bytes()); // patched on finalize
        self.target.write_all(&mdat_hdr)?;
        Ok(())
    }

    fn finalize_mp4(&mut self) -> Result<(), HRESULT> {
        if self.fragmented() {
            return self.fragment_header();
        }
        let mdat_end = self.target.position()?;
        let mdat_size = mdat_end.saturating_sub(self.mp4_mdat_start);

        let moov = self.build_mp4_moov();
        self.target.write_all(&moov)?;
        let end_pos = self.target.position()?;

        // Patch 64-bit `mdat` largesize in-place.
        self.target.seek_start(self.mp4_mdat_start + 8)?;
        self.target.write_all(&mdat_size.to_be_bytes())?;
        self.target.seek_start(end_pos)?;
        Ok(())
    }

    fn build_mp4_moov(&self) -> Vec<u8> {
        const MOVIE_TIMESCALE: u32 = 1000; // milliseconds
        // Common movie origin: 0 for non-negative timelines (preserving explicit non-zero track
        // start offsets via `edts`/`elst`), or the earliest negative PTS if any track starts < 0.
        let movie_origin_100ns: i64 = self
            .tracks
            .iter()
            .filter_map(|tr| tr.samples.iter().map(|s| s.pts_100ns).min())
            .fold(0i64, |acc, p| acc.min(p));

        let mut movie_dur_ms = 0u32;
        let mut trak_boxes: Vec<Vec<u8>> = Vec::with_capacity(self.tracks.len());

        for (idx, tr) in self.tracks.iter().enumerate() {
            let track_id = (idx + 1) as u32;
            let (trak, track_dur_movie) =
                build_mp4_trak(track_id, MOVIE_TIMESCALE, movie_origin_100ns, tr);
            movie_dur_ms = movie_dur_ms.max(track_dur_movie);
            trak_boxes.push(trak);
        }

        let mut mvhd_body = Vec::with_capacity(100);
        mvhd_body.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
        mvhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
        mvhd_body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
        mvhd_body.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
        mvhd_body.extend_from_slice(&movie_dur_ms.to_be_bytes());
        mvhd_body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
        mvhd_body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
        mvhd_body.extend_from_slice(&[0u8; 10]); // reserved
        // Identity unity matrix (9 x u32)
        for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
            mvhd_body.extend_from_slice(&v.to_be_bytes());
        }
        mvhd_body.extend_from_slice(&[0u8; 24]); // pre_defined[6]
        mvhd_body.extend_from_slice(&((self.tracks.len() + 1) as u32).to_be_bytes()); // next_track_ID

        let mut moov_body = Vec::new();
        write_mp4_box(&mut moov_body, *b"mvhd", &mvhd_body);
        for t in trak_boxes {
            moov_body.extend_from_slice(&t);
        }
        let mut moov = Vec::new();
        write_mp4_box(&mut moov, *b"moov", &moov_body);
        moov
    }
}

#[allow(clippy::too_many_arguments)]
fn write_avi_strh(
    out: &mut Vec<u8>,
    fcc_type: [u8; 4],
    fcc_handler: [u8; 4],
    scale: u32,
    rate: u32,
    start: u32,
    length: u32,
    suggested_buf: u32,
    sample_size: u32,
    right: u16,
    bottom: u16,
) {
    out.extend_from_slice(b"strh");
    out.extend_from_slice(&56u32.to_le_bytes());
    out.extend_from_slice(&fcc_type);
    out.extend_from_slice(&fcc_handler);
    out.extend_from_slice(&0u32.to_le_bytes()); // dwFlags
    out.extend_from_slice(&0u16.to_le_bytes()); // wPriority
    out.extend_from_slice(&0u16.to_le_bytes()); // wLanguage
    out.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
    out.extend_from_slice(&scale.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes()); // dwStart
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&suggested_buf.to_le_bytes());
    out.extend_from_slice(&u32::MAX.to_le_bytes()); // dwQuality (-1 = default)
    out.extend_from_slice(&sample_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // rcFrame.left
    out.extend_from_slice(&0u16.to_le_bytes()); // rcFrame.top
    out.extend_from_slice(&right.to_le_bytes());
    out.extend_from_slice(&bottom.to_le_bytes());
}

fn write_avi_video_strf(
    out: &mut Vec<u8>,
    width: u32,
    height: u32,
    bit_count: u16,
    compression: [u8; 4],
    size_image: u32,
) {
    out.extend_from_slice(b"strf");
    out.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&bit_count.to_le_bytes());
    out.extend_from_slice(&compression);
    out.extend_from_slice(&size_image.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
}

fn write_mp4_box(out: &mut Vec<u8>, fourcc: [u8; 4], payload: &[u8]) {
    let total = (8usize + payload.len()) as u32;
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(payload);
}

fn mp4_description(format: &TrackFormat) -> (bool, u32, u32, u32, u32) {
    match format {
        TrackFormat::VideoH264 {
            width,
            height,
            fps_num,
            fps_den,
            ..
        }
        | TrackFormat::VideoHevc {
            width,
            height,
            fps_num,
            fps_den,
            ..
        }
        | TrackFormat::VideoRaw {
            width,
            height,
            fps_num,
            fps_den,
            ..
        } => {
            let ts = 90_000u32;
            let def = if *fps_num > 0 && *fps_den > 0 {
                ((ts as u64 * *fps_den as u64) / (*fps_num as u64)).max(1) as u32
            } else {
                3_000
            };
            (true, ts, def, *width, *height)
        }
        TrackFormat::AudioAac { sample_rate, .. } => (false, (*sample_rate).max(1), 1024, 0, 0),
        TrackFormat::AudioPcm { sample_rate, .. } => (false, (*sample_rate).max(1), 1024, 0, 0),
    }
}

fn build_mp4_trak(
    track_id: u32,
    movie_timescale: u32,
    movie_origin_100ns: i64,
    tr: &TrackMuxState,
) -> (Vec<u8>, u32) {
    let (is_video, media_timescale, default_sample_ticks, width, height) = mp4_description(&tr.format);

    // Compute per-sample durations (`stts`) and optional composition offsets (`ctts`), preserving
    // presentation timestamp gaps and track start offsets (`edts`/`elst`) relative to movie origin.
    let pcm_block_align: Option<u32> = match &tr.format {
        TrackFormat::AudioPcm {
            channels,
            bits_per_sample,
            ..
        } => Some(((*channels as u32) * ((*bits_per_sample as u32) / 8)).max(1)),
        _ => None,
    };
    let dur_to_ticks = |s: &SampleRecord| -> u32 {
        if s.dur_100ns > 0 {
            (((s.dur_100ns as u128) * (media_timescale as u128) + 5_000_000) / 10_000_000)
                .clamp(1, u32::MAX as u128) as u32
        } else if let Some(ba) = pcm_block_align {
            (s.size / ba).max(1)
        } else {
            default_sample_ticks
        }
    };

    let track_min_pts_100ns = tr.samples.iter().map(|s| s.pts_100ns).min().unwrap_or(movie_origin_100ns);
    let track_delay_100ns = (track_min_pts_100ns as i128 - movie_origin_100ns as i128).max(0) as u128;
    let track_delay_movie: u64 = ((track_delay_100ns * movie_timescale as u128 + 5_000_000)
        / 10_000_000) as u64;

    let pts_ticks: Vec<i64> = tr
        .samples
        .iter()
        .map(|s| {
            let rel_100ns = (s.pts_100ns as i128 - track_min_pts_100ns as i128).max(0);
            ((rel_100ns * media_timescale as i128 + 5_000_000) / 10_000_000) as i64
        })
        .collect();

    let all_same_pts = tr
        .samples
        .first()
        .map(|first| tr.samples.iter().all(|s| s.pts_100ns == first.pts_100ns))
        .unwrap_or(true);
    let is_monotonic_pts = tr.samples.windows(2).all(|w| w[1].pts_100ns >= w[0].pts_100ns);

    let mut sample_durations: Vec<u32> = Vec::with_capacity(tr.samples.len());
    let mut ctts_offsets: Vec<i32> = Vec::new();

    if tr.samples.is_empty() {
        // Empty track
    } else if all_same_pts {
        // Untimestamped samples (e.g. all PTS == 0): rely on explicit durations / defaults.
        for s in &tr.samples {
            sample_durations.push(dur_to_ticks(s));
        }
    } else if is_monotonic_pts {
        // Monotonic presentation timestamps: honor exact inter-sample PTS spacing (including gaps).
        let mut cur_dts_ticks = 0i64;
        for i in 0..tr.samples.len() {
            let delta = if i + 1 < tr.samples.len() {
                if tr.samples[i + 1].pts_100ns > tr.samples[i].pts_100ns {
                    let target_next = pts_ticks[i + 1];
                    if target_next > cur_dts_ticks {
                        (target_next - cur_dts_ticks).clamp(1, u32::MAX as i64) as u32
                    } else {
                        dur_to_ticks(&tr.samples[i])
                    }
                } else {
                    dur_to_ticks(&tr.samples[i])
                }
            } else {
                dur_to_ticks(&tr.samples[i])
            };
            sample_durations.push(delta);
            cur_dts_ticks = cur_dts_ticks.saturating_add(delta as i64);
        }
    } else {
        // Out-of-order PTS (e.g. B-frame passthrough): build monotonic DTS from sorted PTS
        // timeline and record exact signed `ctts` version-1 composition offsets (PTS - DTS).
        let mut sorted_pts = pts_ticks.clone();
        sorted_pts.sort_unstable();
        let mut cur_dts_ticks = 0i64;
        ctts_offsets.reserve(tr.samples.len());
        for i in 0..tr.samples.len() {
            let ctts = (pts_ticks[i] - cur_dts_ticks).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            ctts_offsets.push(ctts);
            let delta = if i + 1 < sorted_pts.len() && sorted_pts[i + 1] > cur_dts_ticks {
                (sorted_pts[i + 1] - cur_dts_ticks).clamp(1, u32::MAX as i64) as u32
            } else {
                dur_to_ticks(&tr.samples[i])
            };
            sample_durations.push(delta);
            cur_dts_ticks = cur_dts_ticks.saturating_add(delta as i64);
        }
    }

    let total_media_ticks: u64 = sample_durations.iter().map(|&d| d as u64).sum();
    let trim_start_ticks = (tr.encoder_delay_samples as u64).min(total_media_ticks);
    let available_media_ticks = total_media_ticks.saturating_sub(trim_start_ticks);
    let play_media_ticks = tr
        .valid_media_ticks
        .map(|v| v.min(available_media_ticks))
        .unwrap_or(available_media_ticks);
    let mut play_dur_movie: u64 =
        ((play_media_ticks as u128 * movie_timescale as u128 + (media_timescale as u128 / 2))
            / media_timescale as u128) as u64;
    if play_media_ticks > 0 && play_dur_movie == 0 {
        play_dur_movie = 1;
    }
    let track_dur_movie = track_delay_movie
        .saturating_add(play_dur_movie)
        .min(u32::MAX as u64) as u32;

    // `tkhd` (version 0, flags = 3 = enabled | in_movie)
    let mut tkhd_body = Vec::with_capacity(84);
    tkhd_body.extend_from_slice(&0x0000_0003u32.to_be_bytes());
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    tkhd_body.extend_from_slice(&track_id.to_be_bytes());
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // reserved
    tkhd_body.extend_from_slice(&track_dur_movie.to_be_bytes());
    tkhd_body.extend_from_slice(&[0u8; 8]); // reserved[2]
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // layer
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    let vol: u16 = if is_video { 0 } else { 0x0100 };
    tkhd_body.extend_from_slice(&vol.to_be_bytes());
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd_body.extend_from_slice(&v.to_be_bytes());
    }
    tkhd_body.extend_from_slice(&(width << 16).to_be_bytes()); // 16.16 fixed-point width
    tkhd_body.extend_from_slice(&(height << 16).to_be_bytes()); // 16.16 fixed-point height

    // `mdhd`
    let mut mdhd_body = Vec::with_capacity(24);
    mdhd_body.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
    mdhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    mdhd_body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    mdhd_body.extend_from_slice(&media_timescale.to_be_bytes());
    mdhd_body.extend_from_slice(&(total_media_ticks.min(u32::MAX as u64) as u32).to_be_bytes());
    mdhd_body.extend_from_slice(&0x55C4u16.to_be_bytes()); // language "und"
    mdhd_body.extend_from_slice(&0u16.to_be_bytes());

    // `hdlr`
    let mut hdlr_body = Vec::with_capacity(36);
    hdlr_body.extend_from_slice(&0u32.to_be_bytes()); // version=0, flags=0
    hdlr_body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    hdlr_body.extend_from_slice(if is_video { b"vide" } else { b"soun" });
    hdlr_body.extend_from_slice(&[0u8; 12]); // reserved
    hdlr_body.extend_from_slice(if is_video {
        b"VideoHandler\0"
    } else {
        b"SoundHandler\0"
    });

    // `minf` -> (`vmhd` or `smhd`) + `dinf` + `stbl`
    let mut minf_body = Vec::new();
    if is_video {
        let mut vmhd = Vec::with_capacity(12);
        vmhd.extend_from_slice(&0x0000_0001u32.to_be_bytes()); // version=0, flags=1
        vmhd.extend_from_slice(&[0u8; 8]);
        write_mp4_box(&mut minf_body, *b"vmhd", &vmhd);
    } else {
        let smhd = [0u8; 8];
        write_mp4_box(&mut minf_body, *b"smhd", &smhd);
    }

    // `dinf` -> `dref` -> `url ` (self-contained flag = 1)
    let mut url_box = Vec::new();
    write_mp4_box(&mut url_box, *b"url ", &0x0000_0001u32.to_be_bytes());
    let mut dref_body = Vec::with_capacity(8 + url_box.len());
    dref_body.extend_from_slice(&0u32.to_be_bytes());
    dref_body.extend_from_slice(&1u32.to_be_bytes());
    dref_body.extend_from_slice(&url_box);
    let mut dinf_body = Vec::new();
    write_mp4_box(&mut dinf_body, *b"dref", &dref_body);
    write_mp4_box(&mut minf_body, *b"dinf", &dinf_body);

    // `stbl`: `stsd`, `stts`, optional `stss`, `stsc`, `stsz`, `stco`/`co64`
    let mut stbl_body = Vec::new();
    let sample_entry = build_mp4_sample_entry(&tr.format);
    let mut stsd_body = Vec::with_capacity(8 + sample_entry.len());
    stsd_body.extend_from_slice(&0u32.to_be_bytes()); // version/flags
    stsd_body.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
    stsd_body.extend_from_slice(&sample_entry);
    write_mp4_box(&mut stbl_body, *b"stsd", &stsd_body);

    // `stts` (run-length encoded sample durations)
    let mut stts_runs: Vec<(u32, u32)> = Vec::new();
    for &dur in &sample_durations {
        if let Some(last) = stts_runs.last_mut() {
            if last.1 == dur {
                last.0 += 1;
                continue;
            }
        }
        stts_runs.push((1, dur));
    }
    let mut stts_body = Vec::with_capacity(8 + stts_runs.len() * 8);
    stts_body.extend_from_slice(&0u32.to_be_bytes());
    stts_body.extend_from_slice(&(stts_runs.len() as u32).to_be_bytes());
    for (cnt, delta) in stts_runs {
        stts_body.extend_from_slice(&cnt.to_be_bytes());
        stts_body.extend_from_slice(&delta.to_be_bytes());
    }
    write_mp4_box(&mut stbl_body, *b"stts", &stts_body);

    // Optional `ctts` (version 1 signed composition time offsets for out-of-order PTS)
    if ctts_offsets.iter().any(|&o| o != 0) {
        let mut ctts_runs: Vec<(u32, i32)> = Vec::new();
        for &off in &ctts_offsets {
            if let Some(last) = ctts_runs.last_mut() {
                if last.1 == off {
                    last.0 += 1;
                    continue;
                }
            }
            ctts_runs.push((1, off));
        }
        let mut ctts_body = Vec::with_capacity(8 + ctts_runs.len() * 8);
        ctts_body.extend_from_slice(&0x0100_0000u32.to_be_bytes()); // version=1, flags=0
        ctts_body.extend_from_slice(&(ctts_runs.len() as u32).to_be_bytes());
        for (cnt, off) in ctts_runs {
            ctts_body.extend_from_slice(&cnt.to_be_bytes());
            ctts_body.extend_from_slice(&off.to_be_bytes());
        }
        write_mp4_box(&mut stbl_body, *b"ctts", &ctts_body);
    }

    // `stss` (sync sample table for video tracks)
    if is_video && !tr.samples.is_empty() {
        let syncs: Vec<u32> = tr
            .samples
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_keyframe.then_some((i + 1) as u32))
            .collect();
        if !syncs.is_empty() && syncs.len() < tr.samples.len() {
            let mut stss_body = Vec::with_capacity(8 + syncs.len() * 4);
            stss_body.extend_from_slice(&0u32.to_be_bytes());
            stss_body.extend_from_slice(&(syncs.len() as u32).to_be_bytes());
            for idx1 in syncs {
                stss_body.extend_from_slice(&idx1.to_be_bytes());
            }
            write_mp4_box(&mut stbl_body, *b"stss", &stss_body);
        }
    }

    // `stsc` (1 sample per chunk -> 1 compact entry covering all chunks!)
    let mut stsc_body = Vec::with_capacity(20);
    stsc_body.extend_from_slice(&0u32.to_be_bytes());
    if tr.samples.is_empty() {
        stsc_body.extend_from_slice(&0u32.to_be_bytes());
    } else {
        stsc_body.extend_from_slice(&1u32.to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // samples_per_chunk
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    }
    write_mp4_box(&mut stbl_body, *b"stsc", &stsc_body);

    // `stsz`
    let mut stsz_body = Vec::with_capacity(12 + tr.samples.len() * 4);
    stsz_body.extend_from_slice(&0u32.to_be_bytes()); // version/flags
    stsz_body.extend_from_slice(&0u32.to_be_bytes()); // sample_size = 0 (variable)
    stsz_body.extend_from_slice(&(tr.samples.len() as u32).to_be_bytes());
    for s in &tr.samples {
        stsz_body.extend_from_slice(&s.size.to_be_bytes());
    }
    write_mp4_box(&mut stbl_body, *b"stsz", &stsz_body);

    // `stco` (32-bit offsets) or `co64` (64-bit offsets when >4 GiB)
    let needs_co64 = tr.samples.iter().any(|s| s.offset > u32::MAX as u64);
    if needs_co64 {
        let mut co64_body = Vec::with_capacity(8 + tr.samples.len() * 8);
        co64_body.extend_from_slice(&0u32.to_be_bytes());
        co64_body.extend_from_slice(&(tr.samples.len() as u32).to_be_bytes());
        for s in &tr.samples {
            co64_body.extend_from_slice(&s.offset.to_be_bytes());
        }
        write_mp4_box(&mut stbl_body, *b"co64", &co64_body);
    } else {
        let mut stco_body = Vec::with_capacity(8 + tr.samples.len() * 4);
        stco_body.extend_from_slice(&0u32.to_be_bytes());
        stco_body.extend_from_slice(&(tr.samples.len() as u32).to_be_bytes());
        for s in &tr.samples {
            stco_body.extend_from_slice(&(s.offset as u32).to_be_bytes());
        }
        write_mp4_box(&mut stbl_body, *b"stco", &stco_body);
    }

    write_mp4_box(&mut minf_body, *b"stbl", &stbl_body);

    let mut mdia_body = Vec::new();
    write_mp4_box(&mut mdia_body, *b"mdhd", &mdhd_body);
    write_mp4_box(&mut mdia_body, *b"hdlr", &hdlr_body);
    write_mp4_box(&mut mdia_body, *b"minf", &minf_body);

    let mut trak_body = Vec::new();
    write_mp4_box(&mut trak_body, *b"tkhd", &tkhd_body);
    // Emit `edts` -> `elst` (version 1) when track starts after the movie timeline origin OR has
    // explicit encoder priming delay / trailing trim (e.g. Apple AAC-LC 2112-sample priming).
    let needs_edit_list = !tr.samples.is_empty()
        && (track_delay_movie > 0 || trim_start_ticks > 0 || tr.valid_media_ticks.is_some());
    if needs_edit_list {
        let mut entries: Vec<(u64, i64)> = Vec::with_capacity(2);
        if track_delay_movie > 0 {
            entries.push((track_delay_movie, -1));
        }
        if play_dur_movie > 0 {
            entries.push((play_dur_movie, trim_start_ticks as i64));
        }
        if !entries.is_empty() {
            let mut elst_body = Vec::with_capacity(8 + entries.len() * 20);
            elst_body.extend_from_slice(&0x0100_0000u32.to_be_bytes()); // version=1, flags=0
            elst_body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
            for (seg_dur, media_time) in entries {
                elst_body.extend_from_slice(&seg_dur.to_be_bytes());
                elst_body.extend_from_slice(&media_time.to_be_bytes());
                elst_body.extend_from_slice(&1i16.to_be_bytes()); // media_rate_integer = 1
                elst_body.extend_from_slice(&0i16.to_be_bytes()); // media_rate_fraction = 0
            }
            let mut edts_body = Vec::new();
            write_mp4_box(&mut edts_body, *b"elst", &elst_body);
            write_mp4_box(&mut trak_body, *b"edts", &edts_body);
        }
    }
    write_mp4_box(&mut trak_body, *b"mdia", &mdia_body);
    let mut trak = Vec::new();
    write_mp4_box(&mut trak, *b"trak", &trak_body);
    (trak, track_dur_movie)
}

fn build_mp4_sample_entry(fmt: &TrackFormat) -> Vec<u8> {
    let mut box_out = Vec::new();
    match fmt {
        TrackFormat::VideoH264 {
            width,
            height,
            avcc,
            sps_list,
            pps_list,
            ..
        } => {
            let mut body = build_visual_sample_entry_header(*width, *height);
            let cfg = avcc
                .clone()
                .map(|mut c| {
                    if c.len() >= 5 {
                        // All MP4 video samples are normalized to 4-byte NAL length prefixes.
                        c[4] = (c[4] & 0xFC) | 0x03;
                    }
                    c
                })
                .or_else(|| build_avcc_from_sps_pps(sps_list, pps_list));
            if let Some(cfg_bytes) = cfg {
                write_mp4_box(&mut body, *b"avcC", &cfg_bytes);
            }
            write_mp4_box(&mut box_out, *b"avc1", &body);
        }
        TrackFormat::VideoHevc {
            width,
            height,
            hvcc,
            vps_list,
            sps_list,
            pps_list,
            ..
        } => {
            let mut body = build_visual_sample_entry_header(*width, *height);
            let cfg = hvcc
                .clone()
                .map(|mut c| {
                    if c.len() >= 22 {
                        // All MP4 video samples are normalized to 4-byte NAL length prefixes.
                        c[21] = (c[21] & 0xFC) | 0x03;
                    }
                    c
                })
                .or_else(|| build_hvcc_from_param_sets(vps_list, sps_list, pps_list));
            if let Some(cfg_bytes) = cfg {
                write_mp4_box(&mut body, *b"hvcC", &cfg_bytes);
            }
            write_mp4_box(&mut box_out, *b"hvc1", &body);
        }
        TrackFormat::VideoRaw {
            fourcc,
            width,
            height,
            ..
        } => {
            let body = build_visual_sample_entry_header(*width, *height);
            let tag = if *fourcc == [0, 0, 0, 0] { *b"raw " } else { *fourcc };
            write_mp4_box(&mut box_out, tag, &body);
        }
        TrackFormat::AudioAac {
            sample_rate,
            channels,
            avg_bitrate,
            audio_specific_config,
        } => {
            let mut body = if *sample_rate > u16::MAX as u32 {
                build_audio_sample_entry_v2(*sample_rate, *channels, 0, 0, 0, 1024)
            } else {
                build_audio_sample_entry_v0(*channels, 16, *sample_rate)
            };
            let asc = if audio_specific_config.is_empty() {
                build_aac_lc_audio_specific_config(*sample_rate, *channels)
            } else {
                audio_specific_config.clone()
            };
            let esds = build_mp4_esds(&asc, (*avg_bitrate).max(128_000));
            write_mp4_box(&mut body, *b"esds", &esds);
            write_mp4_box(&mut box_out, *b"mp4a", &body);
        }
        TrackFormat::AudioPcm {
            sample_rate,
            channels,
            bits_per_sample,
            is_float,
        } => {
            // Use QuickTime Sound Sample Description v2 (`lpcm`) whenever exact float/LE flags,
            // >16-bit integer depth, or >65535 Hz sample rates are needed; otherwise compact v0
            // `raw ` (8-bit unsigned) or `sowt` (16-bit little-endian signed).
            if *is_float || *bits_per_sample > 16 || *sample_rate > u16::MAX as u32 {
                let block_align = (*channels as u32) * ((*bits_per_sample as u32) / 8);
                // CoreAudio / QTFF lpcm formatSpecificFlags (bit 1 = BigEndian stays 0 for LE):
                // bit 0 = IsFloat, bit 2 = IsSignedInteger, bit 3 = IsPacked.
                let flags: u32 = if *is_float {
                    0x01 | 0x08
                } else if *bits_per_sample == 8 {
                    0x08
                } else {
                    0x04 | 0x08
                };
                let body = build_audio_sample_entry_v2(
                    *sample_rate,
                    *channels,
                    *bits_per_sample as u32,
                    flags,
                    block_align,
                    1,
                );
                write_mp4_box(&mut box_out, *b"lpcm", &body);
            } else {
                let body = build_audio_sample_entry_v0(*channels, *bits_per_sample, *sample_rate);
                let tag = if *bits_per_sample == 8 { *b"raw " } else { *b"sowt" };
                write_mp4_box(&mut box_out, tag, &body);
            }
        }
    }
    box_out
}

fn build_visual_sample_entry_header(width: u32, height: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(96);
    body.extend_from_slice(&[0u8; 6]); // reserved
    body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    body.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
    body.extend_from_slice(&(width.min(u16::MAX as u32) as u16).to_be_bytes());
    body.extend_from_slice(&(height.min(u16::MAX as u32) as u16).to_be_bytes());
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72 dpi
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72 dpi
    body.extend_from_slice(&0u32.to_be_bytes()); // reserved
    body.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    body.extend_from_slice(&[0u8; 32]); // compressorname
    body.extend_from_slice(&0x0018u16.to_be_bytes()); // depth = 24
    body.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined = -1
    body
}

fn build_audio_sample_entry_v0(channels: u16, sample_size: u16, sample_rate: u32) -> Vec<u8> {
    debug_assert!(sample_rate <= u16::MAX as u32);
    let mut body = Vec::with_capacity(64);
    body.extend_from_slice(&[0u8; 6]); // reserved
    body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    body.extend_from_slice(&[0u8; 8]); // version=0, revision=0, vendor=0
    body.extend_from_slice(&channels.to_be_bytes());
    body.extend_from_slice(&sample_size.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    let sr_fixed = sample_rate << 16;
    body.extend_from_slice(&sr_fixed.to_be_bytes());
    body
}

/// QuickTime / ISO BMFF Sound Sample Description Version 2 (64-byte payload, `sizeOfStructOnly = 72`),
/// supporting full IEEE-754 `f64` sample rates (>65535 Hz) and explicit CoreAudio LPCM format flags.
fn build_audio_sample_entry_v2(
    sample_rate: u32,
    channels: u16,
    bits_per_channel: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(64);
    body.extend_from_slice(&[0u8; 6]); // reserved
    body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    body.extend_from_slice(&2u16.to_be_bytes()); // version = 2
    body.extend_from_slice(&0u16.to_be_bytes()); // revision_level
    body.extend_from_slice(&0u32.to_be_bytes()); // vendor
    body.extend_from_slice(&3u16.to_be_bytes()); // always3
    body.extend_from_slice(&16u16.to_be_bytes()); // always16
    body.extend_from_slice(&(-2i16).to_be_bytes()); // alwaysMinus2
    body.extend_from_slice(&0u16.to_be_bytes()); // always0
    body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // always65536
    body.extend_from_slice(&72u32.to_be_bytes()); // sizeOfStructOnly (8B hdr + 64B payload)
    body.extend_from_slice(&(sample_rate as f64).to_be_bytes()); // audioSampleRate (IEEE f64)
    body.extend_from_slice(&(channels as u32).to_be_bytes()); // numAudioChannels
    body.extend_from_slice(&0x7F00_0000u32.to_be_bytes()); // always7F000000
    body.extend_from_slice(&bits_per_channel.to_be_bytes()); // constBitsPerChannel
    body.extend_from_slice(&format_flags.to_be_bytes()); // formatSpecificFlags
    body.extend_from_slice(&bytes_per_packet.to_be_bytes()); // constBytesPerAudioPacket
    body.extend_from_slice(&frames_per_packet.to_be_bytes()); // constLPCMFramesPerAudioPacket
    debug_assert_eq!(body.len(), 64);
    body
}

fn push_esds_vlq_len(out: &mut Vec<u8>, len: usize) {
    let mut bytes = [0u8; 4];
    let mut n = 0usize;
    let mut v = len;
    loop {
        bytes[n] = (v & 0x7F) as u8;
        v >>= 7;
        n += 1;
        if v == 0 || n == 4 {
            break;
        }
    }
    for i in (0..n).rev() {
        let b = if i == 0 { bytes[i] } else { bytes[i] | 0x80 };
        out.push(b);
    }
}

fn build_mp4_esds(asc: &[u8], avg_bitrate: u32) -> Vec<u8> {
    // FullBox version=0, flags=0 + ES_Descriptor(0x03) -> DecoderConfigDescriptor(0x04)
    // -> DecoderSpecificInfo(0x05) + SLConfigDescriptor(0x06).
    let mut dsi = Vec::with_capacity(2 + asc.len());
    dsi.push(0x05); // DecSpecificInfoTag
    push_esds_vlq_len(&mut dsi, asc.len());
    dsi.extend_from_slice(asc);

    let mut dec_cfg_body = Vec::with_capacity(13 + dsi.len());
    dec_cfg_body.push(0x40); // objectTypeIndication = Audio ISO/IEC 14496-3 (AAC)
    dec_cfg_body.push(0x15); // streamType=5 (audio) << 2 | 1
    dec_cfg_body.extend_from_slice(&[0x00, 0x18, 0x00]); // bufferSizeDB
    dec_cfg_body.extend_from_slice(&avg_bitrate.to_be_bytes()); // maxBitrate
    dec_cfg_body.extend_from_slice(&avg_bitrate.to_be_bytes()); // avgBitrate
    dec_cfg_body.extend_from_slice(&dsi);

    let mut dec_cfg = Vec::with_capacity(2 + dec_cfg_body.len());
    dec_cfg.push(0x04); // DecoderConfigDescrTag
    push_esds_vlq_len(&mut dec_cfg, dec_cfg_body.len());
    dec_cfg.extend_from_slice(&dec_cfg_body);

    let sl_cfg = [0x06u8, 0x01, 0x02]; // SLConfigDescrTag, len=1, predefined=MP4

    let mut es_body = Vec::with_capacity(3 + dec_cfg.len() + sl_cfg.len());
    es_body.extend_from_slice(&1u16.to_be_bytes()); // ES_ID
    es_body.push(0x00); // flags
    es_body.extend_from_slice(&dec_cfg);
    es_body.extend_from_slice(&sl_cfg);

    let mut out = Vec::with_capacity(4 + 2 + es_body.len());
    out.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    out.push(0x03); // ES_DescrTag
    push_esds_vlq_len(&mut out, es_body.len());
    out.extend_from_slice(&es_body);
    out
}
