//! `IMFSinkWriter` / `IMFSinkWriterEx` COM object implementation for `mfreadwrite.dll`.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMF2DBuffer, IID_IMFAttributes, IID_IMFDXGIDeviceManager, IID_IMFMediaType,
    MF_E_INVALIDINDEX, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER,
    MF_E_UNSUPPORTED_SERVICE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::codecs::{
    build_aac_lc_audio_specific_config, AppleAudioEncoder, AppleVideoEncoder, EncodedPacket,
    PacketFraming, VideoCodec, VideoInputFormat,
};
use super::muxer::{ContainerKind, ContainerMuxer, OutputTarget, TrackFormat};
use super::{
    E_ACCESSDENIED, IID_IMFByteStream, IID_IMFSinkWriter, IID_IMFSinkWriterCallback,
    IID_IMFSinkWriterEx,
    MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFMediaType_Audio,
    MFMediaType_Video, MFSampleExtension_CleanPoint, MFTranscodeContainerType_AVI,
    MFTranscodeContainerType_FMPEG4, MFTranscodeContainerType_MPEG4,
    MFTranscodeContainerType_WAVE, MFVideoFormat_ARGB32, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_I420, MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoFormat_YUY2,
    MF_E_NOT_INITIALIZED, MF_E_SINK_NO_STREAMS, MF_E_TOPO_CODEC_NOT_FOUND,
    MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_MPEG_SEQUENCE_HEADER, MF_READWRITE_ENABLE_AUTOFINALIZE,
    MF_SINK_WRITER_ALL_STREAMS, MF_SINK_WRITER_ASYNC_CALLBACK, MF_SINK_WRITER_D3D_MANAGER,
    MF_SINK_WRITER_MEDIASINK, MF_TRANSCODE_CONTAINERTYPE, MfSinkWriterStatistics,
};

const HRESULT_ERROR_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as HRESULT;

// ============================================================================
// Helpers: UTF-16 & IMFAttributes / IMFMediaType reading (unaligned-safe)
// ============================================================================

unsafe fn read_wide_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut cur = ptr;
    for _ in 0..32768 {
        let ch = std::ptr::read_unaligned(cur);
        if ch == 0 {
            break;
        }
        units.push(ch);
        cur = cur.add(1);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn attr_get_guid(attrs: *mut c_void, key: &Guid) -> Option<Guid> {
    if attrs.is_null() {
        return None;
    }
    let mut out = Guid::ZERO;
    // IMFAttributes::GetGUID is slot 10.
    let hr = com_call_slot(
        attrs,
        10,
        (key as *const Guid) as u64,
        (&mut out as *mut Guid) as u64,
        0,
    );
    if hr >= 0 { Some(out) } else { None }
}

unsafe fn attr_get_u32(attrs: *mut c_void, key: &Guid) -> Option<u32> {
    if attrs.is_null() {
        return None;
    }
    let mut out = 0u32;
    // IMFAttributes::GetUINT32 is slot 7.
    let hr = com_call_slot(
        attrs,
        7,
        (key as *const Guid) as u64,
        (&mut out as *mut u32) as u64,
        0,
    );
    if hr >= 0 { Some(out) } else { None }
}

unsafe fn attr_get_u64(attrs: *mut c_void, key: &Guid) -> Option<u64> {
    if attrs.is_null() {
        return None;
    }
    let mut out = 0u64;
    // IMFAttributes::GetUINT64 is slot 8.
    let hr = com_call_slot(
        attrs,
        8,
        (key as *const Guid) as u64,
        (&mut out as *mut u64) as u64,
        0,
    );
    if hr >= 0 { Some(out) } else { None }
}

unsafe fn attr_get_blob(attrs: *mut c_void, key: &Guid) -> Option<Vec<u8>> {
    if attrs.is_null() {
        return None;
    }
    let mut len = 0u32;
    // IMFAttributes::GetBlobSize is slot 14.
    let hr = com_call_slot(
        attrs,
        14,
        (key as *const Guid) as u64,
        (&mut len as *mut u32) as u64,
        0,
    );
    if hr < 0 || len == 0 || len > 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let mut got = 0u32;
    // IMFAttributes::GetBlob is slot 15.
    let hr2 = com_call_slot_raw(
        attrs,
        15,
        &[
            (key as *const Guid) as u64,
            buf.as_mut_ptr() as u64,
            len as u64,
            (&mut got as *mut u32) as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL);
    if hr2 < 0 {
        return None;
    }
    buf.truncate((got as usize).min(buf.len()));
    Some(buf)
}

unsafe fn attr_get_unknown(attrs: *mut c_void, key: &Guid, riid: &Guid) -> Option<*mut c_void> {
    if attrs.is_null() {
        return None;
    }
    let mut out: *mut c_void = std::ptr::null_mut();
    // IMFAttributes::GetUnknown is slot 17.
    let hr = com_call_slot(
        attrs,
        17,
        (key as *const Guid) as u64,
        (riid as *const Guid) as u64,
        (&mut out as *mut *mut c_void) as u64,
    );
    if hr >= 0 && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

fn unpack_u32_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

fn strip_file_url_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("file:///")
        .or_else(|| trimmed.strip_prefix("FILE:///"))
    {
        rest.replace('/', "\\")
    } else if let Some(rest) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
    {
        rest.replace('/', "\\")
    } else {
        trimmed.to_string()
    }
}

fn container_from_guid(g: Guid) -> Option<ContainerKind> {
    if g == MFTranscodeContainerType_MPEG4 || g == MFTranscodeContainerType_FMPEG4 {
        Some(ContainerKind::Mp4)
    } else if g == MFTranscodeContainerType_WAVE {
        Some(ContainerKind::Wave)
    } else if g == MFTranscodeContainerType_AVI {
        Some(ContainerKind::Avi)
    } else {
        None
    }
}

fn container_from_url_extension(url: &str) -> Option<ContainerKind> {
    let lower = url.trim().to_ascii_lowercase();
    let dot = lower.rfind('.')?;
    match &lower[dot + 1..] {
        "mp4" | "m4v" | "m4a" | "mov" => Some(ContainerKind::Mp4),
        "wav" | "wave" => Some(ContainerKind::Wave),
        "avi" => Some(ContainerKind::Avi),
        _ => None,
    }
}

fn video_input_format_from_subtype(sub: Guid) -> Option<VideoInputFormat> {
    if sub == MFVideoFormat_RGB32 || sub == MFVideoFormat_ARGB32 {
        Some(VideoInputFormat::Bgra32)
    } else if sub == MFVideoFormat_NV12 {
        Some(VideoInputFormat::Nv12)
    } else if sub == MFVideoFormat_I420 {
        Some(VideoInputFormat::I420)
    } else if sub == MFVideoFormat_YUY2 {
        Some(VideoInputFormat::Yuy2)
    } else {
        None
    }
}

fn video_raw_fourcc_and_bpp(sub: Guid) -> Option<([u8; 4], u16)> {
    if sub == MFVideoFormat_RGB32 || sub == MFVideoFormat_ARGB32 {
        Some(([0, 0, 0, 0], 32)) // BI_RGB 32bpp
    } else if sub == MFVideoFormat_NV12 {
        Some((*b"NV12", 12))
    } else if sub == MFVideoFormat_I420 {
        Some((*b"I420", 12))
    } else if sub == MFVideoFormat_YUY2 {
        Some((*b"YUY2", 16))
    } else {
        None
    }
}

/// Extract AudioSpecificConfig from Windows MF `MF_MT_USER_DATA` (`HEAACWAVEINFO` starts with
/// 12 bytes of payload info before the raw ISO 14496-3 AudioSpecificConfig).
fn parse_mf_aac_user_data(blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() >= 14 {
        Some(blob[12..].to_vec())
    } else if blob.len() >= 2 {
        Some(blob.to_vec())
    } else {
        None
    }
}

/// Parse H.264 `MF_MT_MPEG_SEQUENCE_HEADER` in Annex-B, 4-byte length-prefixed, or raw `avcC` form.
/// Rejects raw `avcC` records with the invalid ISO 14496-15 3-byte length size (`lengthSizeMinusOne == 2`).
fn parse_h264_seq_header(
    hdr: &[u8],
) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>, Vec<Vec<u8>>), HRESULT> {
    let mut sps_list = Vec::new();
    let mut pps_list = Vec::new();
    let nals: Vec<&[u8]> = if super::muxer::has_annex_b_start_code(hdr) {
        super::muxer::split_annex_b_nals(hdr)
    } else if let Some(lp) = super::muxer::split_length_prefixed_nals(hdr) {
        lp
    } else if hdr.len() >= 7
        && hdr[0] == 1
        && (hdr[4] & 0xFC) == 0xFC
        && (hdr[5] & 0xE0) == 0xE0
        && !super::muxer::extract_param_sets_from_avcc(hdr).is_empty()
    {
        if super::muxer::avcc_nal_length_size(hdr).is_none() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        return Ok((Some(hdr.to_vec()), sps_list, pps_list));
    } else {
        Vec::new()
    };
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        match nal[0] & 0x1F {
            7 if !sps_list.iter().any(|x| x.as_slice() == nal) => sps_list.push(nal.to_vec()),
            8 if !pps_list.iter().any(|x| x.as_slice() == nal) => pps_list.push(nal.to_vec()),
            _ => {}
        }
    }
    Ok((None, sps_list, pps_list))
}

/// Parse HEVC `MF_MT_MPEG_SEQUENCE_HEADER` in Annex-B, 4-byte length-prefixed, or raw `hvcC` form.
/// Rejects raw `hvcC` records with the invalid ISO 14496-15 3-byte length size (`lengthSizeMinusOne == 2`).
fn parse_hevc_seq_header(
    hdr: &[u8],
) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<Vec<u8>>), HRESULT> {
    let mut vps_list = Vec::new();
    let mut sps_list = Vec::new();
    let mut pps_list = Vec::new();
    let nals: Vec<&[u8]> = if super::muxer::has_annex_b_start_code(hdr) {
        super::muxer::split_annex_b_nals(hdr)
    } else if let Some(lp) = super::muxer::split_length_prefixed_nals(hdr) {
        lp
    } else if hdr.len() >= 23
        && hdr[0] == 1
        && !super::muxer::extract_param_sets_from_hvcc(hdr).is_empty()
    {
        if super::muxer::hvcc_nal_length_size(hdr).is_none() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        return Ok((Some(hdr.to_vec()), vps_list, sps_list, pps_list));
    } else {
        Vec::new()
    };
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        match (nal[0] >> 1) & 0x3F {
            32 if !vps_list.iter().any(|x| x.as_slice() == nal) => vps_list.push(nal.to_vec()),
            33 if !sps_list.iter().any(|x| x.as_slice() == nal) => sps_list.push(nal.to_vec()),
            34 if !pps_list.iter().any(|x| x.as_slice() == nal) => pps_list.push(nal.to_vec()),
            _ => {}
        }
    }
    Ok((None, vps_list, sps_list, pps_list))
}

// ============================================================================
// Stream descriptor & per-stream encoder state
// ============================================================================

#[derive(Clone, Debug)]
struct ParsedMediaType {
    major: Guid,
    subtype: Guid,
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
    avg_bitrate: u32,
    default_stride: Option<i32>,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    aac_payload_type: Option<u32>,
    user_data: Option<Vec<u8>>,
    seq_header: Option<Vec<u8>>,
}

unsafe fn parse_media_type(mt: *mut c_void) -> Result<ParsedMediaType, HRESULT> {
    let Some(major) = attr_get_guid(mt, &MF_MT_MAJOR_TYPE) else {
        return Err(MF_E_INVALIDMEDIATYPE);
    };
    let Some(subtype) = attr_get_guid(mt, &MF_MT_SUBTYPE) else {
        return Err(MF_E_INVALIDMEDIATYPE);
    };
    let (width, height) = attr_get_u64(mt, &MF_MT_FRAME_SIZE)
        .map(unpack_u32_pair)
        .unwrap_or((0, 0));
    let (fps_num, fps_den) = attr_get_u64(mt, &MF_MT_FRAME_RATE)
        .map(unpack_u32_pair)
        .filter(|&(n, d)| n > 0 && d > 0)
        .unwrap_or((30, 1));
    let avg_bitrate = if major == MFMediaType_Audio {
        attr_get_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)
            .filter(|&b| b > 0)
            .map(|b| b.saturating_mul(8))
            .or_else(|| attr_get_u32(mt, &MF_MT_AVG_BITRATE))
            .unwrap_or(0)
    } else {
        attr_get_u32(mt, &MF_MT_AVG_BITRATE).unwrap_or(0)
    };
    let default_stride = attr_get_u32(mt, &MF_MT_DEFAULT_STRIDE).map(|v| v as i32);
    let channels = attr_get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0) as u16;
    let sample_rate = attr_get_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0);
    let bits_per_sample = attr_get_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0) as u16;
    let aac_payload_type = attr_get_u32(mt, &MF_MT_AAC_PAYLOAD_TYPE);
    let user_data = attr_get_blob(mt, &MF_MT_USER_DATA);
    let seq_header = attr_get_blob(mt, &MF_MT_MPEG_SEQUENCE_HEADER);

    Ok(ParsedMediaType {
        major,
        subtype,
        width,
        height,
        fps_num,
        fps_den,
        avg_bitrate,
        default_stride,
        channels,
        sample_rate,
        bits_per_sample,
        aac_payload_type,
        user_data,
        seq_header,
    })
}

/// The fixed-stream MP4 sink receives encoded packets directly. Share the
/// codec metadata parser with the URL writer without starting an encoder.
pub(super) unsafe fn mp4_sink_track(mt: *mut c_void) -> Result<TrackFormat, HRESULT> {
    let parsed = parse_media_type(mt)?;
    validate_target_for_container(ContainerKind::Mp4, 0, &parsed)
}

fn validate_target_for_container(
    kind: ContainerKind,
    existing_streams: usize,
    mt: &ParsedMediaType,
) -> Result<TrackFormat, HRESULT> {
    match kind {
        ContainerKind::Wave => {
            if existing_streams > 0 {
                return Err(MF_E_INVALIDREQUEST);
            }
            if mt.major != MFMediaType_Audio {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            let is_float = if mt.subtype == MFAudioFormat_PCM {
                false
            } else if mt.subtype == MFAudioFormat_Float {
                true
            } else {
                return Err(MF_E_TOPO_CODEC_NOT_FOUND);
            };
            if mt.channels == 0 || mt.sample_rate == 0 {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            let valid_bits = if is_float {
                mt.bits_per_sample == 32
            } else {
                matches!(mt.bits_per_sample, 8 | 16 | 24 | 32)
            };
            if !valid_bits {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            Ok(TrackFormat::AudioPcm {
                sample_rate: mt.sample_rate,
                channels: mt.channels,
                bits_per_sample: mt.bits_per_sample,
                is_float,
            })
        }
        ContainerKind::Mp4 => {
            if mt.major == MFMediaType_Video {
                if mt.width == 0 || mt.height == 0 {
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                if mt.subtype == MFVideoFormat_H264 {
                    let (avcc, sps_list, pps_list) = match mt.seq_header.as_deref() {
                        Some(hdr) => parse_h264_seq_header(hdr)?,
                        None => Default::default(),
                    };
                    Ok(TrackFormat::VideoH264 {
                        width: mt.width,
                        height: mt.height,
                        fps_num: mt.fps_num,
                        fps_den: mt.fps_den,
                        avg_bitrate: mt.avg_bitrate,
                        avcc,
                        sps_list,
                        pps_list,
                    })
                } else if mt.subtype == MFVideoFormat_HEVC {
                    let (hvcc, vps_list, sps_list, pps_list) = match mt.seq_header.as_deref() {
                        Some(hdr) => parse_hevc_seq_header(hdr)?,
                        None => Default::default(),
                    };
                    Ok(TrackFormat::VideoHevc {
                        width: mt.width,
                        height: mt.height,
                        fps_num: mt.fps_num,
                        fps_den: mt.fps_den,
                        avg_bitrate: mt.avg_bitrate,
                        hvcc,
                        vps_list,
                        sps_list,
                        pps_list,
                    })
                } else {
                    Err(MF_E_TOPO_CODEC_NOT_FOUND)
                }
            } else if mt.major == MFMediaType_Audio {
                if mt.channels == 0 || mt.sample_rate == 0 {
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                if mt.subtype == MFAudioFormat_AAC {
                    // MP4 `mp4a` expects raw AAC access units (MF_MT_AAC_PAYLOAD_TYPE == 0 / omitted).
                    if mt.aac_payload_type.unwrap_or(0) != 0 {
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                    let asc = mt
                        .user_data
                        .as_deref()
                        .and_then(parse_mf_aac_user_data)
                        .unwrap_or_else(|| {
                            build_aac_lc_audio_specific_config(mt.sample_rate, mt.channels)
                        });
                    Ok(TrackFormat::AudioAac {
                        sample_rate: mt.sample_rate,
                        channels: mt.channels,
                        avg_bitrate: mt.avg_bitrate,
                        audio_specific_config: asc,
                    })
                } else if mt.subtype == MFAudioFormat_PCM || mt.subtype == MFAudioFormat_Float {
                    let is_float = mt.subtype == MFAudioFormat_Float;
                    let bits = if mt.bits_per_sample == 0 {
                        if is_float { 32 } else { 16 }
                    } else {
                        mt.bits_per_sample
                    };
                    let valid_bits = if is_float {
                        bits == 32
                    } else {
                        matches!(bits, 8 | 16 | 24 | 32)
                    };
                    if !valid_bits {
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                    Ok(TrackFormat::AudioPcm {
                        sample_rate: mt.sample_rate,
                        channels: mt.channels,
                        bits_per_sample: bits,
                        is_float,
                    })
                } else {
                    Err(MF_E_TOPO_CODEC_NOT_FOUND)
                }
            } else {
                Err(MF_E_INVALIDMEDIATYPE)
            }
        }
        ContainerKind::Avi => {
            if mt.major == MFMediaType_Video {
                if mt.width == 0 || mt.height == 0 {
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                if mt.subtype == MFVideoFormat_H264 {
                    let (avcc, sps_list, pps_list) = match mt.seq_header.as_deref() {
                        Some(hdr) => parse_h264_seq_header(hdr)?,
                        None => Default::default(),
                    };
                    Ok(TrackFormat::VideoH264 {
                        width: mt.width,
                        height: mt.height,
                        fps_num: mt.fps_num,
                        fps_den: mt.fps_den,
                        avg_bitrate: mt.avg_bitrate,
                        avcc,
                        sps_list,
                        pps_list,
                    })
                } else if mt.subtype == MFVideoFormat_HEVC {
                    let (hvcc, vps_list, sps_list, pps_list) = match mt.seq_header.as_deref() {
                        Some(hdr) => parse_hevc_seq_header(hdr)?,
                        None => Default::default(),
                    };
                    Ok(TrackFormat::VideoHevc {
                        width: mt.width,
                        height: mt.height,
                        fps_num: mt.fps_num,
                        fps_den: mt.fps_den,
                        avg_bitrate: mt.avg_bitrate,
                        hvcc,
                        vps_list,
                        sps_list,
                        pps_list,
                    })
                } else if let Some((fourcc, bit_count)) = video_raw_fourcc_and_bpp(mt.subtype) {
                    Ok(TrackFormat::VideoRaw {
                        fourcc,
                        width: mt.width,
                        height: mt.height,
                        bit_count,
                        fps_num: mt.fps_num,
                        fps_den: mt.fps_den,
                    })
                } else {
                    Err(MF_E_TOPO_CODEC_NOT_FOUND)
                }
            } else if mt.major == MFMediaType_Audio {
                if mt.channels == 0 || mt.sample_rate == 0 {
                    return Err(MF_E_INVALIDMEDIATYPE);
                }
                if mt.subtype == MFAudioFormat_PCM || mt.subtype == MFAudioFormat_Float {
                    let is_float = mt.subtype == MFAudioFormat_Float;
                    let bits = if mt.bits_per_sample == 0 {
                        if is_float { 32 } else { 16 }
                    } else {
                        mt.bits_per_sample
                    };
                    let valid_bits = if is_float {
                        bits == 32
                    } else {
                        matches!(bits, 8 | 16 | 24 | 32)
                    };
                    if !valid_bits {
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                    Ok(TrackFormat::AudioPcm {
                        sample_rate: mt.sample_rate,
                        channels: mt.channels,
                        bits_per_sample: bits,
                        is_float,
                    })
                } else if mt.subtype == MFAudioFormat_AAC {
                    // AVI `WAVE_FORMAT_RAW_AAC1` expects raw AAC access units (MF_MT_AAC_PAYLOAD_TYPE == 0 / omitted).
                    if mt.aac_payload_type.unwrap_or(0) != 0 {
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                    let asc = mt
                        .user_data
                        .as_deref()
                        .and_then(parse_mf_aac_user_data)
                        .unwrap_or_else(|| {
                            build_aac_lc_audio_specific_config(mt.sample_rate, mt.channels)
                        });
                    Ok(TrackFormat::AudioAac {
                        sample_rate: mt.sample_rate,
                        channels: mt.channels,
                        avg_bitrate: mt.avg_bitrate,
                        audio_specific_config: asc,
                    })
                } else {
                    Err(MF_E_TOPO_CODEC_NOT_FOUND)
                }
            } else {
                Err(MF_E_INVALIDMEDIATYPE)
            }
        }
    }
}

enum StreamEncoder {
    Passthrough,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    Video(AppleVideoEncoder),
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    Audio(AppleAudioEncoder),
}

#[derive(Default, Clone, Copy)]
struct StreamStats {
    last_ts_received: i64,
    last_ts_encoded: i64,
    last_ts_processed: i64,
    last_stream_tick: i64,
    num_samples_received: u64,
    num_samples_encoded: u64,
    num_samples_processed: u64,
    num_stream_ticks: u64,
    byte_count_processed: u64,
}

struct StreamMeta {
    target_mt: ParsedMediaType,
    input_mt: Option<ParsedMediaType>,
    stats: StreamStats,
}

/// Owns one COM reference, releasing it on drop outside any mutex.
struct ComHandle(usize);

impl Drop for ComHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            let p = std::mem::replace(&mut self.0, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

/// All metadata & lifecycle state (NEVER held across guest COM calls or blocking I/O).
struct WriterState {
    kind: ContainerKind,
    started: bool,
    finalized: bool,
    auto_finalize: bool,
    async_callback: Option<Arc<ComHandle>>, // AddRef'd IMFSinkWriterCallback*
    d3d_manager: Option<Arc<ComHandle>>,    // AddRef'd IUnknown* (e.g., IMFDXGIDeviceManager*)
    streams: Vec<StreamMeta>,
}

impl StreamEncoder {
    fn input_seq(&self) -> u64 {
        match self {
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            StreamEncoder::Audio(enc) => enc.input_seq(),
            _ => 0,
        }
    }

    fn processed_seq(&self) -> u64 {
        match self {
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            StreamEncoder::Audio(enc) => enc.processed_seq(),
            _ => 0,
        }
    }
}

struct PendingMarker {
    target_seq: u64,
    context: usize,
}

/// Encoding + container muxing I/O pipeline (separate mutex from `WriterState` so re-entrant
/// `GetStatistics` / `QueryInterface` during `IMFByteStream::Write` never deadlocks).
struct WriterIo {
    muxer: ContainerMuxer,
    encoders: Vec<StreamEncoder>,
    pending_markers: Vec<Vec<PendingMarker>>,
}

#[repr(C)]
struct SinkWriterObj {
    vtbl: *const usize,
    refs: AtomicU32,
    tearing_down: std::sync::atomic::AtomicBool,
    io_owner: std::sync::atomic::AtomicU64,
    state: Mutex<WriterState>,
    io: Mutex<WriterIo>,
}

fn current_io_tid() -> u64 {
    static NEXT_TID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    thread_local! {
        static THIS_TID: u64 = NEXT_TID.fetch_add(1, Ordering::Relaxed);
    }
    THIS_TID.with(|&id| id)
}

/// Guard over `SinkWriterObj::io` that records the owning thread ID so synchronous reentrant
/// I/O calls from a guest `IMFByteStream::{Write,Seek,Flush}` callback return
/// `MF_E_INVALIDREQUEST` immediately instead of deadlocking on the non-reentrant mutex.
struct IoLockGuard<'a> {
    guard: std::sync::MutexGuard<'a, WriterIo>,
    owner: &'a std::sync::atomic::AtomicU64,
}

impl std::ops::Deref for IoLockGuard<'_> {
    type Target = WriterIo;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl std::ops::DerefMut for IoLockGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl Drop for IoLockGuard<'_> {
    fn drop(&mut self) {
        // Clear `owner` BEFORE Rust drops `self.guard` so no waiting thread observes a stale ID.
        self.owner.store(0, Ordering::Release);
    }
}

impl SinkWriterObj {
    fn lock_io(&self) -> Result<IoLockGuard<'_>, HRESULT> {
        let tid = current_io_tid();
        if self.io_owner.load(Ordering::Acquire) == tid {
            return Err(MF_E_INVALIDREQUEST);
        }
        let guard = self.io.lock().unwrap_or_else(|e| e.into_inner());
        self.io_owner.store(tid, Ordering::Release);
        Ok(IoLockGuard {
            guard,
            owner: &self.io_owner,
        })
    }
}

impl Drop for SinkWriterObj {
    fn drop(&mut self) {
        let should_auto_finalize = {
            let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
            st.auto_finalize && st.started && !st.finalized
        };
        if should_auto_finalize {
            let _ = finalize_inner(self);
        }
        // Mark teardown before releasing guest COM handles (`cb`, `d3d`, and `IMFByteStream`
        // inside `self.io`) so reentrant `GetStatistics` / `GetTransformForStream` cannot touch
        // mutexes that are being destroyed.
        self.tearing_down.store(true, Ordering::Release);
        // Detach owned COM handles before releasing them so `Drop` releases outside any lock.
        let (cb, d3d) = {
            let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
            (st.async_callback.take(), st.d3d_manager.take())
        };
        drop(cb);
        drop(d3d);
    }
}

#[inline]
unsafe fn writer_ref<'a>(this: usize) -> Option<&'a SinkWriterObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const SinkWriterObj))
    }
}

/// Atomically increment `obj.refs` only while `refs > 0` so a reentrant callback invoked
/// during `Drop` / autofinalize cannot resurrect a dead `SinkWriterObj` into a double-free.
#[inline]
fn try_add_ref_writer(obj: &SinkWriterObj) -> Option<u32> {
    let mut cur = obj.refs.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return None;
        }
        let next = cur.checked_add(1)?;
        match obj
            .refs
            .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(next),
            Err(actual) => cur = actual,
        }
    }
}

/// Method-lifetime COM self-reference pin keeping `SinkWriterObj` alive across outbound guest
/// COM calls (e.g. `IMFSample`, `IMFMediaType`, `IMFByteStream`, `IMFSinkWriterCallback`) even
/// if guest code reentrantly drops the caller's last `IMFSinkWriter` reference.
struct SinkWriterPin(*mut SinkWriterObj);

impl SinkWriterPin {
    #[inline]
    unsafe fn acquire(this: usize) -> Result<Self, HRESULT> {
        if this == 0 {
            return Err(E_INVALIDARG);
        }
        let ptr = this as *mut SinkWriterObj;
        if try_add_ref_writer(&*ptr).is_some() {
            Ok(Self(ptr))
        } else {
            Err(MF_E_INVALIDREQUEST)
        }
    }

    #[inline]
    fn obj(&self) -> &SinkWriterObj {
        unsafe { &*self.0 }
    }
}

impl Drop for SinkWriterPin {
    fn drop(&mut self) {
        unsafe {
            let _ = sw_release(self.0 as usize);
        }
    }
}

// ============================================================================
// Sample payload reading (IMF2DBuffer or ConvertToContiguousBuffer)
// ============================================================================

struct SamplePayload {
    bytes: Vec<u8>,
    stride_override: Option<i32>,
    pts_100ns: i64,
    dur_100ns: i64,
    is_keyframe: bool,
}

unsafe fn read_sample_payload(
    p_sample: *mut c_void,
    expected_video_dims: Option<(u32, u32, VideoInputFormat)>,
    default_stride: Option<i32>,
) -> Result<SamplePayload, HRESULT> {
    // GetSampleTime (35) and GetSampleDuration (37); missing metadata defaults to 0.
    let mut pts_100ns = 0i64;
    if com_call_slot(p_sample, 35, (&mut pts_100ns as *mut i64) as u64, 0, 0) < 0 {
        pts_100ns = 0;
    }
    let mut dur_100ns = 0i64;
    if com_call_slot(p_sample, 37, (&mut dur_100ns as *mut i64) as u64, 0, 0) < 0 {
        dur_100ns = 0;
    }
    let is_keyframe = attr_get_u32(p_sample, &MFSampleExtension_CleanPoint)
        .map(|v| v != 0)
        .unwrap_or(false);

    // If this is an uncompressed video frame with a single IMF2DBuffer (e.g. from DXGI / EVR),
    // read via Lock2D so stride (including negative bottom-up pitch) is honored exactly.
    if let Some((w, h, fmt)) = expected_video_dims {
        let mut buf_count = 0u32;
        // IMFSample::GetBufferCount is slot 39.
        if com_call_slot(p_sample, 39, (&mut buf_count as *mut u32) as u64, 0, 0) >= 0
            && buf_count == 1
        {
            let mut buf0: *mut c_void = std::ptr::null_mut();
            // IMFSample::GetBufferByIndex is slot 40.
            if com_call_slot(
                p_sample,
                40,
                0,
                (&mut buf0 as *mut *mut c_void) as u64,
                0,
            ) >= 0
                && !buf0.is_null()
            {
                let mut buf_max_len = 0u32;
                // IMFMediaBuffer::GetMaxLength is slot 7; used to distinguish true 2D surfaces
                // from 1D MFCreateMemoryBuffer objects whose Lock2D pitch equals the entire length.
                let _ = com_call_slot(buf0, 7, (&mut buf_max_len as *mut u32) as u64, 0, 0);
                let mut buf2d: *mut c_void = std::ptr::null_mut();
                let qhr = com_call_qi(buf0, &IID_IMF2DBuffer, &mut buf2d);
                com_call_release(buf0);
                if qhr >= 0 && !buf2d.is_null() {
                    let mut scan0: *mut u8 = std::ptr::null_mut();
                    let mut pitch: i32 = 0;
                    // IMF2DBuffer::Lock2D is slot 3, Unlock2D is slot 4.
                    let lhr = com_call_slot(
                        buf2d,
                        3,
                        (&mut scan0 as *mut *mut u8) as u64,
                        (&mut pitch as *mut i32) as u64,
                        0,
                    );
                    if lhr >= 0 && !scan0.is_null() && pitch != 0 {
                        let copied = copy_from_2d_buffer(
                            scan0,
                            pitch,
                            w as usize,
                            h as usize,
                            fmt,
                            buf_max_len as usize,
                        );
                        let _ = com_call_slot(buf2d, 4, 0, 0, 0);
                        com_call_release(buf2d);
                        if let Ok((bytes, tight_stride)) = copied {
                            return Ok(SamplePayload {
                                bytes,
                                stride_override: Some(tight_stride),
                                pts_100ns,
                                dur_100ns,
                                is_keyframe,
                            });
                        }
                    } else {
                        com_call_release(buf2d);
                    }
                }
            }
        }
    }

    // Standard path: IMFSample::ConvertToContiguousBuffer (slot 41) + IMFMediaBuffer::Lock (3).
    let mut buf: *mut c_void = std::ptr::null_mut();
    let bhr = com_call_slot(p_sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if bhr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        return Err(if bhr < 0 { bhr } else { E_FAIL });
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let lhr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if lhr < 0 {
        com_call_release(buf);
        return Err(lhr);
    }
    let bytes = if cur_len == 0 || data_ptr.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(data_ptr, cur_len as usize).to_vec()
    };
    let _ = com_call_slot(buf, 4, 0, 0, 0);
    com_call_release(buf);

    Ok(SamplePayload {
        bytes,
        stride_override: default_stride,
        pts_100ns,
        dur_100ns,
        is_keyframe,
    })
}

unsafe fn copy_from_2d_buffer(
    scan0: *const u8,
    pitch: i32,
    w: usize,
    h: usize,
    fmt: VideoInputFormat,
    buf_max_len: usize,
) -> Result<(Vec<u8>, i32), HRESULT> {
    if w == 0 || h == 0 {
        return Err(E_INVALIDARG);
    }
    let abs_pitch = pitch.unsigned_abs() as usize;
    match fmt {
        VideoInputFormat::Bgra32 | VideoInputFormat::Yuy2 => {
            let bpp = if fmt == VideoInputFormat::Bgra32 { 4 } else { 2 };
            let row_bytes = w.checked_mul(bpp).ok_or(E_INVALIDARG)?;
            if abs_pitch < row_bytes {
                return Err(E_INVALIDARG);
            }
            let needed_span = abs_pitch
                .checked_mul(h - 1)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or(E_INVALIDARG)?;
            if buf_max_len > 0 && needed_span > buf_max_len {
                return Err(E_INVALIDARG);
            }
            let mut out = vec![0u8; row_bytes.checked_mul(h).ok_or(E_INVALIDARG)?];
            for y in 0..h {
                let src_row = scan0.offset((y as isize) * (pitch as isize));
                std::ptr::copy_nonoverlapping(src_row, out.as_mut_ptr().add(y * row_bytes), row_bytes);
            }
            Ok((out, row_bytes as i32))
        }
        VideoInputFormat::Nv12 => {
            if pitch < 0 || abs_pitch < w {
                return Err(E_INVALIDARG);
            }
            let uv_h = (h + 1) / 2;
            let uv_row_bytes = ((w + 1) & !1).min(abs_pitch);
            let needed_span = abs_pitch
                .checked_mul(h + uv_h - 1)
                .and_then(|v| v.checked_add(uv_row_bytes))
                .ok_or(E_INVALIDARG)?;
            if buf_max_len > 0 && needed_span > buf_max_len {
                return Err(E_INVALIDARG);
            }
            let y_size = w.checked_mul(h).ok_or(E_INVALIDARG)?;
            let uv_size = w.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
            let mut out = vec![0u8; y_size.checked_add(uv_size).ok_or(E_INVALIDARG)?];
            for y in 0..h {
                let src_row = scan0.add(y * abs_pitch);
                std::ptr::copy_nonoverlapping(src_row, out.as_mut_ptr().add(y * w), w);
            }
            let uv_src_base = scan0.add(h * abs_pitch);
            let copy_uv = uv_row_bytes.min(w);
            for y in 0..uv_h {
                let src_row = uv_src_base.add(y * abs_pitch);
                std::ptr::copy_nonoverlapping(
                    src_row,
                    out.as_mut_ptr().add(y_size + y * w),
                    copy_uv,
                );
            }
            Ok((out, w as i32))
        }
        VideoInputFormat::I420 => {
            if pitch < 0 || abs_pitch < w {
                return Err(E_INVALIDARG);
            }
            let uv_w = (w + 1) / 2;
            let uv_h = (h + 1) / 2;
            let uv_pitch = (abs_pitch + 1) / 2;
            let needed_span = abs_pitch
                .checked_mul(h)
                .and_then(|v| v.checked_add(uv_pitch.checked_mul(uv_h)?.checked_mul(2)?))
                .ok_or(E_INVALIDARG)?;
            if buf_max_len > 0 && needed_span > buf_max_len {
                return Err(E_INVALIDARG);
            }
            let y_size = w.checked_mul(h).ok_or(E_INVALIDARG)?;
            let u_size = uv_w.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
            let mut out = vec![0u8; y_size.checked_add(u_size * 2).ok_or(E_INVALIDARG)?];
            for y in 0..h {
                std::ptr::copy_nonoverlapping(
                    scan0.add(y * abs_pitch),
                    out.as_mut_ptr().add(y * w),
                    w,
                );
            }
            let u_base = scan0.add(h * abs_pitch);
            let v_base = u_base.add(uv_h * uv_pitch);
            for y in 0..uv_h {
                std::ptr::copy_nonoverlapping(
                    u_base.add(y * uv_pitch),
                    out.as_mut_ptr().add(y_size + y * uv_w),
                    uv_w,
                );
                std::ptr::copy_nonoverlapping(
                    v_base.add(y * uv_pitch),
                    out.as_mut_ptr().add(y_size + u_size + y * uv_w),
                    uv_w,
                );
            }
            Ok((out, w as i32))
        }
    }
}

// ============================================================================
// Encoder flush & packet writing helpers
// ============================================================================

fn write_encoded_packets(
    io: &mut WriterIo,
    stream_idx: usize,
    packets: Vec<EncodedPacket>,
) -> Result<(u64, u64, Option<i64>), HRESULT> {
    let mut written_pkts = 0u64;
    let mut written_bytes = 0u64;
    let mut last_ts: Option<i64> = None;

    // Sync any newly discovered VideoToolbox `avcC`/`hvcC` atom or AudioToolbox priming/trim info.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    match io.encoders.get(stream_idx) {
        Some(StreamEncoder::Video(enc)) => {
            if let Some(cfg) = enc.codec_config() {
                io.muxer.set_video_codec_config(stream_idx, cfg);
            }
        }
        Some(StreamEncoder::Audio(enc)) => {
            let (delay, valid_ticks) = enc.trim_info();
            io.muxer.set_audio_trim(stream_idx, delay, valid_ticks);
        }
        _ => {}
    }

    for pkt in packets {
        let n = io.muxer.write_sample(
            stream_idx,
            &pkt.data,
            pkt.pts_100ns,
            pkt.dur_100ns,
            pkt.is_keyframe,
            pkt.framing,
        )?;
        written_pkts += 1;
        written_bytes = written_bytes.saturating_add(n);
        last_ts = Some(pkt.pts_100ns);
    }
    Ok((written_pkts, written_bytes, last_ts))
}

fn flush_stream_encoder(
    io: &mut WriterIo,
    stream_idx: usize,
    final_eof: bool,
) -> Result<(u64, u64, Option<i64>), HRESULT> {
    let pkts = match io.encoders.get_mut(stream_idx) {
        Some(StreamEncoder::Passthrough) | None => Vec::new(),
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        Some(StreamEncoder::Video(enc)) => enc.flush()?,
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        Some(StreamEncoder::Audio(enc)) => enc.flush(final_eof)?,
    };
    write_encoded_packets(io, stream_idx, pkts)
}

/// Discard all pending unemitted encoder samples for `IMFSinkWriter::Flush` without writing them
/// to the container (matching Windows MF's documented drop-pending-samples contract).
fn discard_stream_encoder(io: &mut WriterIo, stream_idx: usize) -> Result<(), HRESULT> {
    match io.encoders.get_mut(stream_idx) {
        Some(StreamEncoder::Passthrough) | None => Ok(()),
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        Some(StreamEncoder::Video(enc)) => enc.discard_pending(),
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        Some(StreamEncoder::Audio(enc)) => enc.discard_pending(),
    }
}

fn update_stream_processed_stats(
    obj: &SinkWriterObj,
    stream_idx: usize,
    pkts: u64,
    bytes: u64,
    last_ts: Option<i64>,
) {
    if pkts == 0 && bytes == 0 {
        return;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = st.streams.get_mut(stream_idx) {
        s.stats.num_samples_encoded = s.stats.num_samples_encoded.saturating_add(pkts);
        s.stats.num_samples_processed = s.stats.num_samples_processed.saturating_add(pkts);
        s.stats.byte_count_processed = s.stats.byte_count_processed.saturating_add(bytes);
        if let Some(ts) = last_ts {
            s.stats.last_ts_encoded = ts;
            s.stats.last_ts_processed = ts;
        }
    }
}

/// Pop queued markers on `stream_idx` (in FIFO order) whose pre-marker input has actually
/// passed through the encoder and been written to the muxer.
fn take_ready_markers(io: &mut WriterIo, stream_idx: usize) -> Vec<usize> {
    let processed = io
        .encoders
        .get(stream_idx)
        .map(StreamEncoder::processed_seq)
        .unwrap_or(0);
    let Some(queue) = io.pending_markers.get_mut(stream_idx) else {
        return Vec::new();
    };
    let mut split = 0usize;
    while split < queue.len() && queue[split].target_seq <= processed {
        split += 1;
    }
    if split == 0 {
        return Vec::new();
    }
    queue.drain(..split).map(|m| m.context).collect()
}

/// Invoke `IMFSinkWriterCallback::OnMarker(dwStreamIndex, pvContext)` for each ready marker
/// outside all writer locks.
unsafe fn dispatch_markers(
    obj: &SinkWriterObj,
    cb_override: Option<Arc<ComHandle>>,
    stream_idx: usize,
    contexts: Vec<usize>,
) {
    if contexts.is_empty() {
        return;
    }
    let cb_handle = cb_override.or_else(|| {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.async_callback.as_ref().map(Arc::clone)
    });
    if let Some(cb) = cb_handle {
        for ctx in contexts {
            // IMFSinkWriterCallback::OnMarker(DWORD dwStreamIndex, LPVOID pvContext) is slot 4.
            let _ = com_call_slot(cb.0 as *mut c_void, 4, stream_idx as u64, ctx as u64, 0);
        }
        drop(cb);
    }
}

fn finalize_inner(obj: &SinkWriterObj) -> HRESULT {
    let mut per_stream_flushed: Vec<(usize, u64, u64, Option<i64>)> = Vec::new();
    let mut per_stream_markers: Vec<(usize, Vec<usize>)> = Vec::new();
    let (cb_handle, final_hr) = {
        // Acquire `io` before mutating `state.finalized` so a reentrant `Finalize` from a guest
        // `IMFByteStream::Write` returns `MF_E_INVALIDREQUEST` without deadlocking or corrupting state.
        let mut io = match obj.lock_io() {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        let (stream_count, cb_handle) = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.started || st.finalized {
                return MF_E_INVALIDREQUEST;
            }
            st.finalized = true;
            (st.streams.len(), st.async_callback.as_ref().map(Arc::clone))
        };
        let mut res = S_OK;
        for idx in 0..stream_count {
            match flush_stream_encoder(&mut io, idx, true) {
                Ok((pkts, bytes, last_ts)) => {
                    per_stream_flushed.push((idx, pkts, bytes, last_ts));
                    let ready = take_ready_markers(&mut io, idx);
                    if !ready.is_empty() {
                        per_stream_markers.push((idx, ready));
                    }
                }
                Err(hr) => {
                    res = hr;
                    break;
                }
            }
        }
        if res >= 0 {
            if let Err(hr) = io.muxer.finalize() {
                res = hr;
            }
        }
        (cb_handle, res)
    };

    for (idx, pkts, bytes, last_ts) in per_stream_flushed {
        update_stream_processed_stats(obj, idx, pkts, bytes, last_ts);
    }

    if let Some(cb) = cb_handle {
        for (idx, contexts) in per_stream_markers {
            for ctx in contexts {
                // Deliver all pre-finalize pending markers strictly before OnFinalize.
                unsafe {
                    let _ = com_call_slot(cb.0 as *mut c_void, 4, idx as u64, ctx as u64, 0);
                }
            }
        }
        // IMFSinkWriterCallback::OnFinalize(HRESULT hrStatus) is slot 3.
        unsafe {
            let _ = com_call_slot(cb.0 as *mut c_void, 3, final_hr as u32 as u64, 0, 0);
        }
        drop(cb);
    }
    final_hr
}

// ============================================================================
// IMFSinkWriter / IMFSinkWriterEx vtable methods (slots 0..14)
// ============================================================================

unsafe extern "win64" fn sw_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(obj) = writer_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFSinkWriter || iid == IID_IMFSinkWriterEx {
        if try_add_ref_writer(obj).is_none() {
            return MF_E_INVALIDREQUEST;
        }
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("MFSinkWriter", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sw_add_ref(this: usize) -> u32 {
    let Some(obj) = writer_ref(this) else {
        return 0;
    };
    try_add_ref_writer(obj).unwrap_or(0)
}

unsafe extern "win64" fn sw_release(this: usize) -> u32 {
    let Some(obj) = writer_ref(this) else {
        return 0;
    };
    let mut cur = obj.refs.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return 0;
        }
        match obj.refs.compare_exchange_weak(
            cur,
            cur - 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                if cur == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut SinkWriterObj));
                    return 0;
                }
                return cur - 1;
            }
            Err(actual) => cur = actual,
        }
    }
}

unsafe extern "win64" fn sw_add_stream(
    this: usize,
    p_target_media_type: *mut c_void,
    pdw_stream_index: *mut u32,
) -> HRESULT {
    if p_target_media_type.is_null() || pdw_stream_index.is_null() {
        return E_POINTER;
    }
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let mut mt_qi: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(p_target_media_type, &IID_IMFMediaType, &mut mt_qi);
    if qhr < 0 || mt_qi.is_null() {
        return if qhr < 0 { qhr } else { E_NOINTERFACE };
    }
    let mut parsed = match parse_media_type(mt_qi) {
        Ok(p) => {
            com_call_release(mt_qi);
            p
        }
        Err(hr) => {
            com_call_release(mt_qi);
            return hr;
        }
    };

    let (kind, existing_len) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.started || st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        (st.kind, st.streams.len())
    };
    let track_fmt = match validate_target_for_container(kind, existing_len, &parsed) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    // Normalize stored target bit depth to the effective muxer default (e.g. 16-bit PCM / 32-bit
    // Float when omitted) so SetInputMediaType rejects mismatched PCM bit depths cleanly.
    if let TrackFormat::AudioPcm {
        bits_per_sample, ..
    } = &track_fmt
    {
        parsed.bits_per_sample = *bits_per_sample;
    }

    // Commit stream atomically across `io` and `state` (serialize through `io` first, then `state`,
    // matching the consistent lock order `io` -> `state` never violated anywhere else).
    let mut io = match obj.lock_io() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.started || st.finalized {
        return MF_E_INVALIDREQUEST;
    }
    if st.kind == ContainerKind::Wave && !st.streams.is_empty() {
        return MF_E_INVALIDREQUEST;
    }
    let idx = io.muxer.add_track(track_fmt);
    io.encoders.push(StreamEncoder::Passthrough);
    io.pending_markers.push(Vec::new());
    st.streams.push(StreamMeta {
        target_mt: parsed,
        input_mt: None,
        stats: StreamStats::default(),
    });
    std::ptr::write_unaligned(pdw_stream_index, idx as u32);
    S_OK
}

unsafe extern "win64" fn sw_set_input_media_type(
    this: usize,
    dw_stream_index: u32,
    p_input_media_type: *mut c_void,
    _p_encoding_parameters: *mut c_void,
) -> HRESULT {
    if p_input_media_type.is_null() {
        return E_POINTER;
    }
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let mut mt_qi: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(p_input_media_type, &IID_IMFMediaType, &mut mt_qi);
    if qhr < 0 || mt_qi.is_null() {
        return if qhr < 0 { qhr } else { E_NOINTERFACE };
    }
    let input_mt = match parse_media_type(mt_qi) {
        Ok(p) => {
            com_call_release(mt_qi);
            p
        }
        Err(hr) => {
            com_call_release(mt_qi);
            return hr;
        }
    };

    let target_mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        let Some(s) = st.streams.get(dw_stream_index as usize) else {
            return MF_E_INVALIDSTREAMNUMBER;
        };
        s.target_mt.clone()
    };

    if input_mt.major != target_mt.major {
        return MF_E_INVALIDMEDIATYPE;
    }

    // Build the matching encoder or passthrough pipeline outside `state` lock.
    type VideoConfigUpdate = (Option<Vec<u8>>, Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<Vec<u8>>);
    let (new_encoder, updated_asc, updated_video_cfg): (
        StreamEncoder,
        Option<Vec<u8>>,
        Option<VideoConfigUpdate>,
    ) = if input_mt.subtype == target_mt.subtype {
            // Passthrough: verify dimensions / audio parameters match if specified.
            if input_mt.major == MFMediaType_Video
                && input_mt.width != 0
                && input_mt.height != 0
                && (input_mt.width != target_mt.width || input_mt.height != target_mt.height)
            {
                return MF_E_INVALIDMEDIATYPE;
            }
            if input_mt.major == MFMediaType_Audio
                && ((input_mt.sample_rate != 0 && input_mt.sample_rate != target_mt.sample_rate)
                    || (input_mt.channels != 0 && input_mt.channels != target_mt.channels)
                    || (input_mt.bits_per_sample != 0
                        && target_mt.bits_per_sample != 0
                        && input_mt.bits_per_sample != target_mt.bits_per_sample)
                    || (input_mt.subtype == MFAudioFormat_AAC
                        && input_mt.aac_payload_type.unwrap_or(0) != 0))
            {
                return MF_E_INVALIDMEDIATYPE;
            }
            let passthrough_video_cfg = if input_mt.subtype == MFVideoFormat_H264 {
                match input_mt
                    .seq_header
                    .as_deref()
                    .or(target_mt.seq_header.as_deref())
                {
                    Some(hdr) => match parse_h264_seq_header(hdr) {
                        Ok((avcc, sps, pps)) => Some((avcc, Vec::new(), sps, pps)),
                        Err(hr) => return hr,
                    },
                    None => None,
                }
            } else if input_mt.subtype == MFVideoFormat_HEVC {
                match input_mt
                    .seq_header
                    .as_deref()
                    .or(target_mt.seq_header.as_deref())
                {
                    Some(hdr) => match parse_hevc_seq_header(hdr) {
                        Ok(cfg) => Some(cfg),
                        Err(hr) => return hr,
                    },
                    None => None,
                }
            } else {
                None
            };
            let passthrough_asc = if input_mt.subtype == MFAudioFormat_AAC
                && target_mt.user_data.is_none()
            {
                input_mt.user_data.as_deref().and_then(parse_mf_aac_user_data)
            } else {
                None
            };
            (StreamEncoder::Passthrough, passthrough_asc, passthrough_video_cfg)
        } else if target_mt.major == MFMediaType_Video
            && (target_mt.subtype == MFVideoFormat_H264 || target_mt.subtype == MFVideoFormat_HEVC)
        {
            let Some(in_fmt) = video_input_format_from_subtype(input_mt.subtype) else {
                return MF_E_TOPO_CODEC_NOT_FOUND;
            };
            let in_w = if input_mt.width > 0 { input_mt.width } else { target_mt.width };
            let in_h = if input_mt.height > 0 { input_mt.height } else { target_mt.height };
            if in_w != target_mt.width || in_h != target_mt.height {
                return MF_E_INVALIDMEDIATYPE;
            }
            let codec = if target_mt.subtype == MFVideoFormat_H264 {
                VideoCodec::H264
            } else {
                VideoCodec::Hevc
            };
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            {
                let enc = match AppleVideoEncoder::new(
                    codec,
                    in_fmt,
                    target_mt.width,
                    target_mt.height,
                    target_mt.fps_num,
                    target_mt.fps_den,
                    (target_mt.avg_bitrate > 0).then_some(target_mt.avg_bitrate),
                ) {
                    Ok(e) => e,
                    Err(hr) => return hr,
                };
                (StreamEncoder::Video(enc), None, None)
            }
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            {
                let _ = (codec, in_fmt);
                return MF_E_TOPO_CODEC_NOT_FOUND;
            }
        } else if target_mt.major == MFMediaType_Audio
            && target_mt.subtype == MFAudioFormat_AAC
            && (input_mt.subtype == MFAudioFormat_PCM || input_mt.subtype == MFAudioFormat_Float)
        {
            let is_float = input_mt.subtype == MFAudioFormat_Float;
            let sr = if input_mt.sample_rate > 0 {
                input_mt.sample_rate
            } else {
                target_mt.sample_rate
            };
            let ch = if input_mt.channels > 0 {
                input_mt.channels
            } else {
                target_mt.channels
            };
            if sr != target_mt.sample_rate || ch != target_mt.channels {
                return MF_E_INVALIDMEDIATYPE;
            }
            let bits = if input_mt.bits_per_sample > 0 {
                input_mt.bits_per_sample
            } else if is_float {
                32
            } else {
                16
            };
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            {
                let enc = match AppleAudioEncoder::new(
                    sr,
                    ch,
                    bits,
                    is_float,
                    (target_mt.avg_bitrate > 0).then_some(target_mt.avg_bitrate),
                ) {
                    Ok(e) => e,
                    Err(hr) => return hr,
                };
                let asc = enc.audio_specific_config().to_vec();
                (StreamEncoder::Audio(enc), Some(asc), None)
            }
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            {
                let _ = (bits, is_float);
                return MF_E_TOPO_CODEC_NOT_FOUND;
            }
        } else {
            return MF_E_TOPO_CODEC_NOT_FOUND;
        };

    let idx = dw_stream_index as usize;
    let ready_markers = {
        let mut io = match obj.lock_io() {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        let was_started = {
            let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.finalized || io.muxer.is_finalized() {
                return MF_E_INVALIDREQUEST;
            }
            if idx >= st.streams.len() || idx >= io.encoders.len() {
                return MF_E_INVALIDSTREAMNUMBER;
            }
            st.started
        };
        let (flushed, ready_markers) = if was_started {
            match flush_stream_encoder(&mut io, idx, true) {
                Ok(stats) => (Some(stats), take_ready_markers(&mut io, idx)),
                Err(hr) => return hr,
            }
        } else {
            (None, Vec::new())
        };
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((pkts, bytes, last_ts)) = flushed {
            if pkts > 0 || bytes > 0 {
                if let Some(s) = st.streams.get_mut(idx) {
                    s.stats.num_samples_encoded = s.stats.num_samples_encoded.saturating_add(pkts);
                    s.stats.num_samples_processed =
                        s.stats.num_samples_processed.saturating_add(pkts);
                    s.stats.byte_count_processed =
                        s.stats.byte_count_processed.saturating_add(bytes);
                    if let Some(ts) = last_ts {
                        s.stats.last_ts_encoded = ts;
                        s.stats.last_ts_processed = ts;
                    }
                }
            }
        }
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let is_native_video = matches!(new_encoder, StreamEncoder::Video(_));
        io.encoders[idx] = new_encoder;
        if let Some(q) = io.pending_markers.get_mut(idx) {
            q.clear();
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if is_native_video && !was_started {
            io.muxer.clear_video_codec_config(idx);
        }
        if let Some(asc) = updated_asc {
            io.muxer.set_audio_specific_config(idx, asc);
        }
        if let Some((raw_cfg, vps, sps, pps)) = updated_video_cfg {
            io.muxer
                .merge_video_decoder_config(idx, raw_cfg, vps, sps, pps);
        }
        st.streams[idx].input_mt = Some(input_mt);
        ready_markers
    };
    dispatch_markers(obj, None, idx, ready_markers);
    S_OK
}

unsafe extern "win64" fn sw_begin_writing(this: usize) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let mut io = match obj.lock_io() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.started || st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        if st.streams.is_empty() {
            return MF_E_SINK_NO_STREAMS;
        }
    }
    if let Err(hr) = io.muxer.begin() {
        return hr;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.finalized {
        return MF_E_INVALIDREQUEST;
    }
    st.started = true;
    S_OK
}

/// Normalize a raw uncompressed video frame to its declared tight AVI layout:
/// - `Bgra32`: tight bottom-up scanlines (`BI_RGB` with positive `biHeight`).
/// - `Yuy2` / `Nv12` / `I420`: tight top-down packed/planar layout with any input stride padding stripped.
fn normalize_raw_video_for_avi(
    src: Vec<u8>,
    w: usize,
    h: usize,
    fmt: VideoInputFormat,
    stride_override: Option<i32>,
) -> Result<Vec<u8>, HRESULT> {
    if w == 0 || h == 0 {
        return Err(E_INVALIDARG);
    }
    match fmt {
        VideoInputFormat::Bgra32 => {
            let row_bytes = w.checked_mul(4).ok_or(E_INVALIDARG)?;
            let signed_stride = stride_override.unwrap_or(row_bytes as i32);
            let src_stride = signed_stride.unsigned_abs() as usize;
            if src_stride < row_bytes {
                return Err(E_INVALIDARG);
            }
            let min_len = src_stride
                .checked_mul(h - 1)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or(E_INVALIDARG)?;
            if src.len() < min_len {
                return Err(E_INVALIDARG);
            }
            let tight_len = row_bytes.checked_mul(h).ok_or(E_INVALIDARG)?;
            if signed_stride < 0 && src_stride == row_bytes && src.len() == tight_len {
                return Ok(src);
            }
            let bottom_up_src = signed_stride < 0;
            let mut out = vec![0u8; tight_len];
            for dst_y in 0..h {
                let src_y = if bottom_up_src { dst_y } else { h - 1 - dst_y };
                let s_off = src_y * src_stride;
                let d_off = dst_y * row_bytes;
                out[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
            }
            Ok(out)
        }
        VideoInputFormat::Yuy2 => {
            let row_bytes = w.checked_mul(2).ok_or(E_INVALIDARG)?;
            let signed_stride = stride_override.unwrap_or(row_bytes as i32);
            let src_stride = signed_stride.unsigned_abs() as usize;
            if src_stride < row_bytes {
                return Err(E_INVALIDARG);
            }
            let min_len = src_stride
                .checked_mul(h - 1)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or(E_INVALIDARG)?;
            if src.len() < min_len {
                return Err(E_INVALIDARG);
            }
            let tight_len = row_bytes.checked_mul(h).ok_or(E_INVALIDARG)?;
            if signed_stride > 0 && src_stride == row_bytes && src.len() == tight_len {
                return Ok(src);
            }
            let bottom_up_src = signed_stride < 0;
            let mut out = vec![0u8; tight_len];
            for dst_y in 0..h {
                let src_y = if bottom_up_src { h - 1 - dst_y } else { dst_y };
                let s_off = src_y * src_stride;
                let d_off = dst_y * row_bytes;
                out[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
            }
            Ok(out)
        }
        VideoInputFormat::Nv12 => {
            let y_stride = stride_override
                .map(|s| s.unsigned_abs() as usize)
                .unwrap_or(w);
            if y_stride < w {
                return Err(E_INVALIDARG);
            }
            let uv_h = (h + 1) / 2;
            let uv_row_bytes = ((w + 1) & !1).min(y_stride);
            let src_y_bytes = y_stride.checked_mul(h).ok_or(E_INVALIDARG)?;
            let src_uv_min = y_stride
                .checked_mul(uv_h - 1)
                .and_then(|v| v.checked_add(uv_row_bytes))
                .ok_or(E_INVALIDARG)?;
            let min_len = src_y_bytes.checked_add(src_uv_min).ok_or(E_INVALIDARG)?;
            if src.len() < min_len {
                return Err(E_INVALIDARG);
            }
            let dst_y_bytes = w.checked_mul(h).ok_or(E_INVALIDARG)?;
            let dst_uv_bytes = w.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
            let tight_len = dst_y_bytes.checked_add(dst_uv_bytes).ok_or(E_INVALIDARG)?;
            if y_stride == w && src.len() == tight_len {
                return Ok(src);
            }
            let mut out = vec![0u8; tight_len];
            for y in 0..h {
                out[y * w..y * w + w].copy_from_slice(&src[y * y_stride..y * y_stride + w]);
            }
            let copy_uv = uv_row_bytes.min(w);
            for y in 0..uv_h {
                let s_off = src_y_bytes + y * y_stride;
                let d_off = dst_y_bytes + y * w;
                out[d_off..d_off + copy_uv].copy_from_slice(&src[s_off..s_off + copy_uv]);
            }
            Ok(out)
        }
        VideoInputFormat::I420 => {
            let y_stride = stride_override
                .map(|s| s.unsigned_abs() as usize)
                .unwrap_or(w);
            let uv_w = (w + 1) / 2;
            let uv_h = (h + 1) / 2;
            let uv_stride = (y_stride + 1) / 2;
            if y_stride < w || uv_stride < uv_w {
                return Err(E_INVALIDARG);
            }
            let src_y_bytes = y_stride.checked_mul(h).ok_or(E_INVALIDARG)?;
            let src_u_bytes = uv_stride.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
            let min_len = src_y_bytes
                .checked_add(src_u_bytes)
                .and_then(|v| v.checked_add(src_u_bytes))
                .ok_or(E_INVALIDARG)?;
            if src.len() < min_len {
                return Err(E_INVALIDARG);
            }
            let dst_y_bytes = w.checked_mul(h).ok_or(E_INVALIDARG)?;
            let dst_u_bytes = uv_w.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
            let tight_len = dst_y_bytes
                .checked_add(dst_u_bytes)
                .and_then(|v| v.checked_add(dst_u_bytes))
                .ok_or(E_INVALIDARG)?;
            if y_stride == w && uv_stride == uv_w && src.len() == tight_len {
                return Ok(src);
            }
            let mut out = vec![0u8; tight_len];
            for y in 0..h {
                out[y * w..y * w + w].copy_from_slice(&src[y * y_stride..y * y_stride + w]);
            }
            let src_v_base = src_y_bytes + src_u_bytes;
            let dst_v_base = dst_y_bytes + dst_u_bytes;
            for y in 0..uv_h {
                let su = src_y_bytes + y * uv_stride;
                let du = dst_y_bytes + y * uv_w;
                out[du..du + uv_w].copy_from_slice(&src[su..su + uv_w]);
                let sv = src_v_base + y * uv_stride;
                let dv = dst_v_base + y * uv_w;
                out[dv..dv + uv_w].copy_from_slice(&src[sv..sv + uv_w]);
            }
            Ok(out)
        }
    }
}

unsafe extern "win64" fn sw_write_sample(
    this: usize,
    dw_stream_index: u32,
    p_sample: *mut c_void,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let (container_kind, expected_video_dims, default_stride) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.started {
            return MF_E_NOT_INITIALIZED;
        }
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        let Some(s) = st.streams.get(dw_stream_index as usize) else {
            return MF_E_INVALIDSTREAMNUMBER;
        };
        let in_mt = s.input_mt.as_ref().unwrap_or(&s.target_mt);
        let dims = if in_mt.major == MFMediaType_Video {
            video_input_format_from_subtype(in_mt.subtype)
                .map(|fmt| (s.target_mt.width, s.target_mt.height, fmt))
        } else {
            None
        };
        (st.kind, dims, in_mt.default_stride)
    };

    // Read sample metadata & payload bytes OUTSIDE all locks so guest COM methods never deadlock.
    let payload = match read_sample_payload(p_sample, expected_video_dims, default_stride) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let idx = dw_stream_index as usize;
    let res = {
        let mut io = match obj.lock_io() {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        // Check finalized & record sample receipt atomically under `io` -> `state` so a
        // concurrent `Finalize()` cannot race between receipt and muxer write.
        {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.started {
                return MF_E_NOT_INITIALIZED;
            }
            if st.finalized || io.muxer.is_finalized() {
                return MF_E_INVALIDREQUEST;
            }
            if let Some(s) = st.streams.get_mut(idx) {
                s.stats.num_samples_received = s.stats.num_samples_received.saturating_add(1);
                s.stats.last_ts_received = payload.pts_100ns;
            } else {
                return MF_E_INVALIDSTREAMNUMBER;
            }
        }
        let pkts = match io.encoders.get_mut(idx) {
            None => return MF_E_INVALIDSTREAMNUMBER,
            Some(StreamEncoder::Passthrough) => {
                let data = match (container_kind, expected_video_dims) {
                    (ContainerKind::Avi, Some((w, h, fmt))) => {
                        match normalize_raw_video_for_avi(
                            payload.bytes,
                            w as usize,
                            h as usize,
                            fmt,
                            payload.stride_override,
                        ) {
                            Ok(b) => b,
                            Err(hr) => return hr,
                        }
                    }
                    _ => payload.bytes,
                };
                vec![EncodedPacket {
                    data,
                    pts_100ns: payload.pts_100ns,
                    dur_100ns: payload.dur_100ns,
                    is_keyframe: payload.is_keyframe,
                    framing: PacketFraming::Passthrough,
                }]
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            Some(StreamEncoder::Video(enc)) => match enc.encode_frame(
                &payload.bytes,
                payload.stride_override,
                payload.pts_100ns,
                payload.dur_100ns,
            ) {
                Ok(p) => p,
                Err(hr) => return hr,
            },
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            Some(StreamEncoder::Audio(enc)) => {
                match enc.encode_pcm(&payload.bytes, payload.pts_100ns) {
                    Ok(p) => p,
                    Err(hr) => return hr,
                }
            }
        };
        write_encoded_packets(&mut io, idx, pkts).map(|stats| (stats, take_ready_markers(&mut io, idx)))
    };

    match res {
        Ok(((pkts, bytes, last_ts), ready_markers)) => {
            update_stream_processed_stats(obj, idx, pkts, bytes, last_ts);
            dispatch_markers(obj, None, idx, ready_markers);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sw_send_stream_tick(
    this: usize,
    dw_stream_index: u32,
    ll_timestamp: i64,
) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.started {
        return MF_E_NOT_INITIALIZED;
    }
    if st.finalized {
        return MF_E_INVALIDREQUEST;
    }
    let Some(s) = st.streams.get_mut(dw_stream_index as usize) else {
        return MF_E_INVALIDSTREAMNUMBER;
    };
    s.stats.last_stream_tick = ll_timestamp;
    s.stats.num_stream_ticks = s.stats.num_stream_ticks.saturating_add(1);
    S_OK
}

unsafe extern "win64" fn sw_place_marker(
    this: usize,
    dw_stream_index: u32,
    pv_context: *const c_void,
) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let cb_handle = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.started {
            return MF_E_NOT_INITIALIZED;
        }
        if st.finalized {
            return MF_E_INVALIDREQUEST;
        }
        if (dw_stream_index as usize) >= st.streams.len() {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        // Per MSDN IMFSinkWriter::PlaceMarker, MF_SINK_WRITER_ASYNC_CALLBACK is required.
        match st.async_callback.as_ref() {
            Some(cb) => Arc::clone(cb),
            None => return MF_E_INVALIDREQUEST,
        }
    };

    // Drain whatever can be encoded now, queue the marker behind the current input watermark,
    // and only invoke `OnMarker` once all preceding input has actually passed through the encoder.
    let idx = dw_stream_index as usize;
    let flush_res = {
        match obj.lock_io() {
            Err(hr) => Err(hr),
            Ok(mut io) => {
                let finalized = {
                    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.finalized || io.muxer.is_finalized()
                };
                if finalized {
                    Err(MF_E_INVALIDREQUEST)
                } else {
                    flush_stream_encoder(&mut io, idx, false).map(|stats| {
                        let target_seq = io
                            .encoders
                            .get(idx)
                            .map(StreamEncoder::input_seq)
                            .unwrap_or(0);
                        if let Some(q) = io.pending_markers.get_mut(idx) {
                            q.push(PendingMarker {
                                target_seq,
                                context: pv_context as usize,
                            });
                        }
                        let ready = take_ready_markers(&mut io, idx);
                        (stats, ready)
                    })
                }
            }
        }
    };
    let ready_markers = match flush_res {
        Ok(((pkts, bytes, last_ts), ready)) => {
            update_stream_processed_stats(obj, idx, pkts, bytes, last_ts);
            ready
        }
        Err(hr) => {
            drop(cb_handle);
            return hr;
        }
    };

    dispatch_markers(obj, Some(cb_handle), idx, ready_markers);
    S_OK
}

unsafe extern "win64" fn sw_notify_end_of_segment(this: usize, dw_stream_index: u32) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let idx = dw_stream_index as usize;
    let flush_res = {
        let mut io = match obj.lock_io() {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        {
            let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.started {
                return MF_E_NOT_INITIALIZED;
            }
            if st.finalized || io.muxer.is_finalized() {
                return MF_E_INVALIDREQUEST;
            }
            if idx >= st.streams.len() {
                return MF_E_INVALIDSTREAMNUMBER;
            }
        }
        flush_stream_encoder(&mut io, idx, false)
            .map(|stats| (stats, take_ready_markers(&mut io, idx)))
    };
    match flush_res {
        Ok(((pkts, bytes, last_ts), ready_markers)) => {
            update_stream_processed_stats(obj, idx, pkts, bytes, last_ts);
            dispatch_markers(obj, None, idx, ready_markers);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sw_flush(this: usize, dw_stream_index: u32) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let mut io = match obj.lock_io() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let indices: Vec<usize> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.started {
            return MF_E_NOT_INITIALIZED;
        }
        if st.finalized || io.muxer.is_finalized() {
            return MF_E_INVALIDREQUEST;
        }
        if dw_stream_index == MF_SINK_WRITER_ALL_STREAMS {
            (0..st.streams.len()).collect()
        } else if (dw_stream_index as usize) < st.streams.len() {
            vec![dw_stream_index as usize]
        } else {
            return MF_E_INVALIDSTREAMNUMBER;
        }
    };
    for idx in indices {
        if let Err(hr) = discard_stream_encoder(&mut io, idx) {
            return hr;
        }
        if let Some(q) = io.pending_markers.get_mut(idx) {
            q.clear();
        }
    }
    S_OK
}

unsafe extern "win64" fn sw_finalize(this: usize) -> HRESULT {
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    finalize_inner(pin.obj())
}

unsafe extern "win64" fn sw_get_service_for_stream(
    this: usize,
    dw_stream_index: u32,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    if ppv_object.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_object);
    let pin = match SinkWriterPin::acquire(this) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let Some(target_iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let svc_guid = read_guid(guid_service).unwrap_or(Guid::ZERO);

    let d3d_mgr = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if dw_stream_index != MF_SINK_WRITER_MEDIASINK
            && (dw_stream_index as usize) >= st.streams.len()
        {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        if svc_guid == Guid::ZERO && target_iid == IID_IMFDXGIDeviceManager {
            st.d3d_manager.as_ref().map(Arc::clone)
        } else {
            None
        }
    };
    if let Some(mgr) = d3d_mgr {
        let hr = com_call_qi(mgr.0 as *mut c_void, &target_iid, ppv_object);
        drop(mgr);
        return hr;
    }
    MF_E_UNSUPPORTED_SERVICE
}

unsafe extern "win64" fn sw_get_statistics(
    this: usize,
    dw_stream_index: u32,
    p_stats: *mut MfSinkWriterStatistics,
) -> HRESULT {
    if p_stats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.tearing_down.load(Ordering::Acquire) {
        return MF_E_INVALIDREQUEST;
    }
    let cb = std::ptr::read_unaligned(p_stats as *const u32);
    if (cb as usize) < std::mem::size_of::<MfSinkWriterStatistics>() {
        return E_INVALIDARG;
    }

    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = MfSinkWriterStatistics {
        cb: std::mem::size_of::<MfSinkWriterStatistics>() as u32,
        ..MfSinkWriterStatistics::default()
    };

    if dw_stream_index == MF_SINK_WRITER_ALL_STREAMS {
        for s in &st.streams {
            out.ll_last_timestamp_received =
                out.ll_last_timestamp_received.max(s.stats.last_ts_received);
            out.ll_last_timestamp_encoded =
                out.ll_last_timestamp_encoded.max(s.stats.last_ts_encoded);
            out.ll_last_timestamp_processed =
                out.ll_last_timestamp_processed.max(s.stats.last_ts_processed);
            out.ll_last_stream_tick_received =
                out.ll_last_stream_tick_received.max(s.stats.last_stream_tick);
            out.qw_num_samples_received = out
                .qw_num_samples_received
                .saturating_add(s.stats.num_samples_received);
            out.qw_num_samples_encoded = out
                .qw_num_samples_encoded
                .saturating_add(s.stats.num_samples_encoded);
            out.qw_num_samples_processed = out
                .qw_num_samples_processed
                .saturating_add(s.stats.num_samples_processed);
            out.qw_num_stream_ticks_received = out
                .qw_num_stream_ticks_received
                .saturating_add(s.stats.num_stream_ticks);
            out.qw_byte_count_processed = out
                .qw_byte_count_processed
                .saturating_add(s.stats.byte_count_processed);
        }
    } else if let Some(s) = st.streams.get(dw_stream_index as usize) {
        out.ll_last_timestamp_received = s.stats.last_ts_received;
        out.ll_last_timestamp_encoded = s.stats.last_ts_encoded;
        out.ll_last_timestamp_processed = s.stats.last_ts_processed;
        out.ll_last_stream_tick_received = s.stats.last_stream_tick;
        out.qw_num_samples_received = s.stats.num_samples_received;
        out.qw_num_samples_encoded = s.stats.num_samples_encoded;
        out.qw_num_samples_processed = s.stats.num_samples_processed;
        out.qw_num_stream_ticks_received = s.stats.num_stream_ticks;
        out.qw_byte_count_processed = s.stats.byte_count_processed;
    } else {
        return MF_E_INVALIDSTREAMNUMBER;
    }

    std::ptr::write_unaligned(p_stats, out);
    S_OK
}

// IMFSinkWriterEx::GetTransformForStream (slot 14)
unsafe extern "win64" fn sw_get_transform_for_stream(
    this: usize,
    dw_stream_index: u32,
    _dw_transform_index: u32,
    p_guid_category: *mut Guid,
    pp_transform: *mut *mut c_void,
) -> HRESULT {
    if pp_transform.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_transform);
    if !p_guid_category.is_null() {
        std::ptr::write_unaligned(p_guid_category, Guid::ZERO);
    }
    let Some(obj) = writer_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.tearing_down.load(Ordering::Acquire) {
        return MF_E_INVALIDREQUEST;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if (dw_stream_index as usize) >= st.streams.len() {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    // Encoding runs natively on Apple VideoToolbox/AudioToolbox without guest MFT objects.
    MF_E_INVALIDINDEX
}

fn sink_writer_vtable() -> &'static [usize; 15] {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            sw_qi as *const () as usize,                      // 0 QueryInterface
            sw_add_ref as *const () as usize,                 // 1 AddRef
            sw_release as *const () as usize,                 // 2 Release
            sw_add_stream as *const () as usize,              // 3 AddStream
            sw_set_input_media_type as *const () as usize,    // 4 SetInputMediaType
            sw_begin_writing as *const () as usize,           // 5 BeginWriting
            sw_write_sample as *const () as usize,            // 6 WriteSample
            sw_send_stream_tick as *const () as usize,        // 7 SendStreamTick
            sw_place_marker as *const () as usize,            // 8 PlaceMarker
            sw_notify_end_of_segment as *const () as usize,   // 9 NotifyEndOfSegment
            sw_flush as *const () as usize,                   // 10 Flush
            sw_finalize as *const () as usize,                // 11 Finalize
            sw_get_service_for_stream as *const () as usize,  // 12 GetServiceForStream
            sw_get_statistics as *const () as usize,          // 13 GetStatistics
            sw_get_transform_for_stream as *const () as usize, // 14 GetTransformForStream (Ex)
        ])
    })
}

// ============================================================================
// Factory entry point: MFCreateSinkWriterFromURL
// ============================================================================

pub(super) unsafe fn create_sink_writer_from_url(
    pwsz_output_url: *const u16,
    p_byte_stream: *mut c_void,
    p_attributes: *mut c_void,
    pp_sink_writer: *mut *mut c_void,
) -> HRESULT {
    if pp_sink_writer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink_writer);

    let url_opt = read_wide_string(pwsz_output_url).filter(|s| !s.trim().is_empty());
    if url_opt.is_none() && p_byte_stream.is_null() {
        return E_INVALIDARG;
    }

    // Validate & read optional IMFAttributes.
    let mut attrs_qi: *mut c_void = std::ptr::null_mut();
    if !p_attributes.is_null() {
        let qhr = com_call_qi(p_attributes, &IID_IMFAttributes, &mut attrs_qi);
        if qhr < 0 || attrs_qi.is_null() {
            return if qhr < 0 { qhr } else { E_NOINTERFACE };
        }
    }

    let explicit_container_guid = attr_get_guid(attrs_qi, &MF_TRANSCODE_CONTAINERTYPE);
    let auto_finalize = attr_get_u32(attrs_qi, &MF_READWRITE_ENABLE_AUTOFINALIZE)
        .map(|v| v != 0)
        .unwrap_or(false);
    let async_callback = attr_get_unknown(
        attrs_qi,
        &MF_SINK_WRITER_ASYNC_CALLBACK,
        &IID_IMFSinkWriterCallback,
    )
    .map(|p| Arc::new(ComHandle(p as usize)));
    let d3d_manager = attr_get_unknown(attrs_qi, &MF_SINK_WRITER_D3D_MANAGER, &IID_IUnknown)
        .map(|p| Arc::new(ComHandle(p as usize)));

    if !attrs_qi.is_null() {
        com_call_release(attrs_qi);
    }

    // Determine output container type (explicit attribute takes precedence over URL extension).
    let container_kind = if let Some(g) = explicit_container_guid {
        match container_from_guid(g) {
            Some(k) => k,
            None => return MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
        }
    } else if let Some(url) = &url_opt {
        match container_from_url_extension(url) {
            Some(k) => k,
            None => return MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
        }
    } else {
        return MF_E_UNSUPPORTED_BYTESTREAM_TYPE;
    };

    // Acquire output target: guest IMFByteStream* if provided, otherwise host file via path::to_host.
    let target = if !p_byte_stream.is_null() {
        let mut bs_qi: *mut c_void = std::ptr::null_mut();
        let qhr = com_call_qi(p_byte_stream, &IID_IMFByteStream, &mut bs_qi);
        if qhr < 0 || bs_qi.is_null() {
            return if qhr < 0 { qhr } else { E_NOINTERFACE };
        }
        match OutputTarget::from_byte_stream(bs_qi) {
            Ok(t) => t,
            Err(hr) => return hr,
        }
    } else {
        let win_path = strip_file_url_prefix(url_opt.as_deref().unwrap_or(""));
        let Some(host_path) = crate::path::to_host(&win_path) else {
            return HRESULT_ERROR_PATH_NOT_FOUND;
        };
        if crate::path::is_protected_host_write(&host_path)
            || crate::path::is_host_private_keystore_path(&host_path)
            || host_path.is_dir()
        {
            log::warn!(
                "mfreadwrite: MFCreateSinkWriterFromURL blocked protected or directory path {:?}",
                host_path
            );
            return E_ACCESSDENIED;
        }
        let file = match OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(&host_path)
        {
            Ok(f) => f,
            Err(e) => {
                return match e.kind() {
                    std::io::ErrorKind::NotFound => HRESULT_ERROR_PATH_NOT_FOUND,
                    std::io::ErrorKind::PermissionDenied => E_ACCESSDENIED,
                    _ => E_FAIL,
                };
            }
        };
        OutputTarget::File(file)
    };

    let obj = Box::into_raw(Box::new(SinkWriterObj {
        vtbl: sink_writer_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        tearing_down: std::sync::atomic::AtomicBool::new(false),
        io_owner: std::sync::atomic::AtomicU64::new(0),
        state: Mutex::new(WriterState {
            kind: container_kind,
            started: false,
            finalized: false,
            auto_finalize,
            async_callback,
            d3d_manager,
            streams: Vec::new(),
        }),
        io: Mutex::new(WriterIo {
            muxer: ContainerMuxer::new(container_kind, target),
            encoders: Vec::new(),
            pending_markers: Vec::new(),
        }),
    }));

    std::ptr::write_unaligned(pp_sink_writer, obj as *mut c_void);
    S_OK
}
