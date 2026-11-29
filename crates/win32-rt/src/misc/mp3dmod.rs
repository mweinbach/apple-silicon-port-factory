//! `mp3dmod.dll` — Windows Media MP3 Decoder DMO / MFT (`CLSID_CMP3DecMediaObject`).
//!
//! Ported from Wine 11.23 `dlls/mp3dmod/` (LGPL-2.1-or-later).
//!
//! Implements `IMediaObject` and `IMFTransform` with canonical `IUnknown` identity,
//! full MPEG-1/2/2.5 Layer I/II/III frame header parsing, PCM/IEEE-float media-type
//! negotiation, and optional runtime FFmpeg (`AV_CODEC_ID_MP3`) decoding when
//! `libavcodec` is present on the host. Also exposes `pub(crate)` audio DMO/MFT
//! helpers reused by `wmadmod.rs`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, guid, read_guid, register_vtable_once, write_null_out, ComObj,
    Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    mf_attr_get_guid, mf_attr_get_u32, mf_attr_set_guid, mf_attr_set_u32, read_dmo_buffer,
    read_mf_sample, write_dmo_buffer, write_mf_sample, DmoMediaType, DmoOutputDataBuffer,
    MftInputStreamInfo, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, DMO_E_INVALIDSTREAMINDEX,
    DMO_E_NOTACCEPTING, DMO_E_NO_MORE_ITEMS, DMO_E_TYPE_NOT_ACCEPTED, DMO_E_TYPE_NOT_SET,
    DMO_INPUT_DATA_BUFFERF_SYNCPOINT, DMO_INPUT_DATA_BUFFERF_TIME,
    DMO_INPUT_DATA_BUFFERF_TIMELENGTH, DMO_INPUT_STATUSF_ACCEPT_DATA,
    DMO_INPUT_STREAMF_WHOLE_SAMPLES, DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
    DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT, DMO_OUTPUT_DATA_BUFFERF_TIME,
    DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH, DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
    DMO_OUTPUT_STREAMF_WHOLE_SAMPLES, DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER,
    DMO_SET_TYPEF_CLEAR, DMO_SET_TYPEF_TEST_ONLY, FORMAT_WAVE_FORMAT_EX, IID_IMediaObject,
    MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_WHOLE_SAMPLES, MFT_OUTPUT_STATUS_SAMPLE_READY,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM, MF_MEDIA_TYPE_AUDIO,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_SAMPLE_SIZE,
    WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_PCM,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MFCreateMediaType, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER,
    MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_FIXED_SIZE_SAMPLES,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_CMP3DecMediaObject: Guid = guid("bbeea841-0a63-4f52-a7ab-a9b3a84ed38a");

pub(crate) const WAVE_FORMAT_MPEG: u16 = 0x0050;
pub(crate) const WAVE_FORMAT_MPEGLAYER3: u16 = 0x0055;

pub(crate) const MEDIASUBTYPE_MPEG1_AUDIO_PAYLOAD: Guid = mediatype_guid(WAVE_FORMAT_MPEG as u32);
pub(crate) const MEDIASUBTYPE_MP3: Guid = mediatype_guid(WAVE_FORMAT_MPEGLAYER3 as u32);

// ============================================================================
// Shared Audio DMO/MFT Structures & Media Type Helpers
// ============================================================================

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub(crate) struct WaveFormatEx {
    pub w_format_tag: u16,
    pub n_channels: u16,
    pub n_samples_per_sec: u32,
    pub n_avg_bytes_per_sec: u32,
    pub n_block_align: u16,
    pub w_bits_per_sample: u16,
    pub cb_size: u16,
}
const _: () = assert!(std::mem::size_of::<WaveFormatEx>() == 18);

#[derive(Clone, Debug)]
pub(crate) struct AudioStreamSpec {
    pub subtype: Guid,
    pub format_tag: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub avg_bytes_per_sec: u32,
    pub block_align: u16,
    pub bits_per_sample: u16,
    pub extra_data: Vec<u8>,
}

impl AudioStreamSpec {
    pub(crate) fn pcm(channels: u16, sample_rate: u32, bits_per_sample: u16) -> Self {
        let block_align = channels.saturating_mul(bits_per_sample / 8).max(1);
        Self {
            subtype: MF_AUDIO_FORMAT_PCM,
            format_tag: WAVE_FORMAT_PCM,
            channels,
            sample_rate,
            avg_bytes_per_sec: sample_rate.saturating_mul(block_align as u32),
            block_align,
            bits_per_sample,
            extra_data: Vec::new(),
        }
    }

    pub(crate) fn ieee_float(channels: u16, sample_rate: u32) -> Self {
        let block_align = channels.saturating_mul(4).max(4);
        Self {
            subtype: MF_AUDIO_FORMAT_FLOAT,
            format_tag: WAVE_FORMAT_IEEE_FLOAT,
            channels,
            sample_rate,
            avg_bytes_per_sec: sample_rate.saturating_mul(block_align as u32),
            block_align,
            bits_per_sample: 32,
            extra_data: Vec::new(),
        }
    }
}

pub(crate) unsafe fn parse_audio_dmo_media_type(
    pmt: *const DmoMediaType,
    allowed_subtypes: &[Guid],
) -> Result<AudioStreamSpec, HRESULT> {
    if pmt.is_null() {
        return Err(E_POINTER);
    }
    let mt = ptr::read_unaligned(pmt);
    if mt.majortype != MF_MEDIA_TYPE_AUDIO {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    if !allowed_subtypes.iter().any(|g| *g == mt.subtype) {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    if mt.formattype != FORMAT_WAVE_FORMAT_EX
        || mt.pb_format.is_null()
        || (mt.cb_format as usize) < std::mem::size_of::<WaveFormatEx>()
    {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let wfx = ptr::read_unaligned(mt.pb_format as *const WaveFormatEx);
    let channels = wfx.n_channels;
    let sample_rate = wfx.n_samples_per_sec;
    if channels == 0 || sample_rate == 0 {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let extra_len = (mt.cb_format as usize)
        .saturating_sub(std::mem::size_of::<WaveFormatEx>())
        .min(wfx.cb_size as usize);
    let mut extra_data = vec![0u8; extra_len];
    if extra_len > 0 {
        ptr::copy_nonoverlapping(
            mt.pb_format.add(std::mem::size_of::<WaveFormatEx>()),
            extra_data.as_mut_ptr(),
            extra_len,
        );
    }
    Ok(AudioStreamSpec {
        subtype: mt.subtype,
        format_tag: wfx.w_format_tag,
        channels,
        sample_rate,
        avg_bytes_per_sec: wfx.n_avg_bytes_per_sec,
        block_align: wfx.n_block_align,
        bits_per_sample: wfx.w_bits_per_sample,
        extra_data,
    })
}

pub(crate) unsafe fn write_audio_dmo_media_type(
    pmt: *mut DmoMediaType,
    spec: &AudioStreamSpec,
    include_format_block: bool,
) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let fixed = spec.format_tag == WAVE_FORMAT_PCM || spec.format_tag == WAVE_FORMAT_IEEE_FLOAT;
    let mut mt = DmoMediaType {
        majortype: MF_MEDIA_TYPE_AUDIO,
        subtype: spec.subtype,
        b_fixed_size_samples: if fixed { 1 } else { 0 },
        b_temporal_compression: 0,
        l_sample_size: if fixed { spec.block_align as u32 } else { 0 },
        formattype: if include_format_block {
            FORMAT_WAVE_FORMAT_EX
        } else {
            Guid::ZERO
        },
        p_unk: ptr::null_mut(),
        cb_format: 0,
        pb_format: ptr::null_mut(),
    };
    if include_format_block && spec.channels > 0 && spec.sample_rate > 0 {
        let cb = std::mem::size_of::<WaveFormatEx>() + spec.extra_data.len();
        let buf = CoTaskMemAlloc(cb) as *mut u8;
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        let wfx = WaveFormatEx {
            w_format_tag: spec.format_tag,
            n_channels: spec.channels,
            n_samples_per_sec: spec.sample_rate,
            n_avg_bytes_per_sec: spec.avg_bytes_per_sec,
            n_block_align: spec.block_align,
            w_bits_per_sample: spec.bits_per_sample,
            cb_size: spec.extra_data.len() as u16,
        };
        ptr::write_unaligned(buf as *mut WaveFormatEx, wfx);
        if !spec.extra_data.is_empty() {
            ptr::copy_nonoverlapping(
                spec.extra_data.as_ptr(),
                buf.add(std::mem::size_of::<WaveFormatEx>()),
                spec.extra_data.len(),
            );
        }
        mt.cb_format = cb as u32;
        mt.pb_format = buf;
    }
    ptr::write_unaligned(pmt, mt);
    S_OK
}

pub(crate) unsafe fn parse_audio_mf_media_type(
    mt: *mut c_void,
    allowed_subtypes: &[Guid],
) -> Result<AudioStreamSpec, HRESULT> {
    if mt.is_null() {
        return Err(E_POINTER);
    }
    let major = mf_attr_get_guid(mt, &MF_MT_MAJOR_TYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if major != MF_MEDIA_TYPE_AUDIO {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let subtype = mf_attr_get_guid(mt, &MF_MT_SUBTYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if !allowed_subtypes.iter().any(|g| *g == subtype) {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let channels = mf_attr_get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let sample_rate =
        mf_attr_get_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if channels == 0 || channels > 8 || sample_rate == 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let bits = mf_attr_get_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(
        if subtype == MF_AUDIO_FORMAT_FLOAT {
            32
        } else {
            16
        },
    ) as u16;
    let block_align = mf_attr_get_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT)
        .unwrap_or((channels * (bits.max(8) as u32 / 8)).max(1)) as u16;
    let avg_bytes = mf_attr_get_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)
        .unwrap_or(sample_rate.saturating_mul(block_align as u32));

    Ok(AudioStreamSpec {
        subtype,
        format_tag: (subtype.d1 & 0xFFFF) as u16,
        channels: channels as u16,
        sample_rate,
        avg_bytes_per_sec: avg_bytes,
        block_align,
        bits_per_sample: bits,
        extra_data: Vec::new(),
    })
}

pub(crate) unsafe fn create_audio_mf_media_type(spec: &AudioStreamSpec) -> Result<*mut c_void, HRESULT> {
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return Err(if hr != S_OK { hr } else { E_OUTOFMEMORY });
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &spec.subtype);
    let _ = mf_attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    if spec.channels > 0 && spec.sample_rate > 0 {
        let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS, spec.channels as u32);
        let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND, spec.sample_rate);
        if spec.bits_per_sample > 0 {
            let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE, spec.bits_per_sample as u32);
        }
        if spec.block_align > 0 {
            let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_BLOCK_ALIGNMENT, spec.block_align as u32);
            let _ = mf_attr_set_u32(mt, &MF_MT_SAMPLE_SIZE, spec.block_align as u32);
        }
        if spec.avg_bytes_per_sec > 0 {
            let _ = mf_attr_set_u32(mt, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, spec.avg_bytes_per_sec);
        }
        if spec.format_tag == WAVE_FORMAT_PCM || spec.format_tag == WAVE_FORMAT_IEEE_FLOAT {
            let _ = mf_attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
        }
    }
    Ok(mt)
}

// ============================================================================
// MPEG-1/2/2.5 Audio Frame Header Parser
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MpegFrameHeader {
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub frame_bytes: usize,
    pub samples_per_frame: usize,
}

/// Parse an MPEG-1/2/2.5 Layer I/II/III frame header at the start of `data`.
pub(crate) fn parse_mpeg_frame_header(data: &[u8]) -> Option<MpegFrameHeader> {
    if data.len() < 4 {
        return None;
    }
    let hdr = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    // 11-bit frame sync
    if (hdr & 0xFFE0_0000) != 0xFFE0_0000 {
        return None;
    }
    let version_bits = (hdr >> 19) & 3; // 0=MPEG2.5, 1=reserved, 2=MPEG2, 3=MPEG1
    let layer_bits = (hdr >> 17) & 3; // 0=reserved, 1=L3, 2=L2, 3=L1
    let bitrate_idx = ((hdr >> 12) & 0x0F) as usize;
    let sr_idx = ((hdr >> 10) & 3) as usize;
    let padding = ((hdr >> 9) & 1) as usize;
    let channel_mode = (hdr >> 6) & 3; // 3 = mono, 0/1/2 = 2ch

    if version_bits == 1 || layer_bits == 0 || bitrate_idx == 0 || bitrate_idx == 15 || sr_idx == 3 {
        return None;
    }

    const SR_TABLE: [[u32; 3]; 3] = [
        [44100, 48000, 32000], // MPEG 1
        [22050, 24000, 16000], // MPEG 2
        [11025, 12000, 8000],  // MPEG 2.5
    ];
    let ver_row = match version_bits {
        3 => 0,
        2 => 1,
        _ => 2,
    };
    let sample_rate = SR_TABLE[ver_row][sr_idx];

    const BR_V1_L1: [u32; 16] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0];
    const BR_V1_L2: [u32; 16] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0];
    const BR_V1_L3: [u32; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    const BR_V2_L1: [u32; 16] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0];
    const BR_V2_L23: [u32; 16] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];

    let bitrate_kbps = match (version_bits == 3, layer_bits) {
        (true, 3) => BR_V1_L1[bitrate_idx],
        (true, 2) => BR_V1_L2[bitrate_idx],
        (true, 1) => BR_V1_L3[bitrate_idx],
        (false, 3) => BR_V2_L1[bitrate_idx],
        (false, _) => BR_V2_L23[bitrate_idx],
        _ => 0,
    };
    if bitrate_kbps == 0 {
        return None;
    }

    let (samples_per_frame, frame_bytes) = match (version_bits == 3, layer_bits) {
        (_, 3) => {
            let bytes = ((12 * bitrate_kbps as usize * 1000) / sample_rate as usize + padding) * 4;
            (384, bytes)
        }
        (true, 2) | (false, 2) => {
            let bytes = (144 * bitrate_kbps as usize * 1000) / sample_rate as usize + padding;
            (1152, bytes)
        }
        (true, 1) => {
            let bytes = (144 * bitrate_kbps as usize * 1000) / sample_rate as usize + padding;
            (1152, bytes)
        }
        (false, 1) => {
            let bytes = (72 * bitrate_kbps as usize * 1000) / sample_rate as usize + padding;
            (576, bytes)
        }
        _ => return None,
    };

    Some(MpegFrameHeader {
        sample_rate,
        channels: if channel_mode == 3 { 1 } else { 2 },
        bitrate_kbps,
        frame_bytes,
        samples_per_frame,
    })
}

/// Optional host-native MP3 packet decode via dynamically loaded FFmpeg when available.
fn try_decode_mp3_ffmpeg(
    packet: &[u8],
    out_spec: &AudioStreamSpec,
) -> Option<Vec<u8>> {
    use crate::misc::mediadecoders::ffmpeg::{
        ffmpeg, AvChannelLayout, AVFRAME_CH_LAYOUT_OFF, AVFRAME_DATA_OFF, AVFRAME_FORMAT_OFF,
        AVFRAME_NB_SAMPLES_OFF, AVPACKET_DATA_OFF, AVPACKET_SIZE_OFF, AV_CODEC_ID_MP3,
        AV_SAMPLE_FMT_FLT, AV_SAMPLE_FMT_FLTP, AV_SAMPLE_FMT_S16, AV_SAMPLE_FMT_S16P,
    };

    let api = ffmpeg()?;
    unsafe {
        let codec = (api.avcodec_find_decoder)(AV_CODEC_ID_MP3);
        if codec.is_null() {
            return None;
        }
        let ctx = (api.avcodec_alloc_context3)(codec);
        if ctx.is_null() {
            return None;
        }
        if (api.avcodec_open2)(ctx, codec, ptr::null_mut()) < 0 {
            let mut ctx_ptr = ctx;
            (api.avcodec_free_context)(&mut ctx_ptr);
            return None;
        }

        let avpkt = (api.av_packet_alloc)();
        let avframe = (api.av_frame_alloc)();
        if avpkt.is_null() || avframe.is_null() {
            if !avpkt.is_null() {
                let mut p = avpkt;
                (api.av_packet_free)(&mut p);
            }
            if !avframe.is_null() {
                let mut f = avframe;
                (api.av_frame_free)(&mut f);
            }
            let mut ctx_ptr = ctx;
            (api.avcodec_free_context)(&mut ctx_ptr);
            return None;
        }

        let mut padded = vec![0u8; packet.len() + 64];
        padded[..packet.len()].copy_from_slice(packet);
        ptr::write_unaligned((avpkt as *mut u8).add(AVPACKET_DATA_OFF) as *mut *mut u8, padded.as_mut_ptr());
        ptr::write_unaligned((avpkt as *mut u8).add(AVPACKET_SIZE_OFF) as *mut i32, packet.len() as i32);

        let mut float_interleaved: Vec<f32> = Vec::new();
        let target_ch = out_spec.channels.max(1) as usize;

        if (api.avcodec_send_packet)(ctx, avpkt) >= 0 {
            let _ = (api.avcodec_send_packet)(ctx, ptr::null());
            while (api.avcodec_receive_frame)(ctx, avframe) >= 0 {
                let nb_samples =
                    ptr::read_unaligned((avframe as *const u8).add(AVFRAME_NB_SAMPLES_OFF) as *const i32)
                        .max(0) as usize;
                let fmt = ptr::read_unaligned(
                    (avframe as *const u8).add(AVFRAME_FORMAT_OFF) as *const i32,
                );
                let ch_layout = ptr::read_unaligned(
                    (avframe as *const u8).add(AVFRAME_CH_LAYOUT_OFF) as *const AvChannelLayout,
                );
                let src_ch = ch_layout.nb_channels.max(0) as usize;
                let data_ptrs = ptr::read_unaligned(
                    (avframe as *const u8).add(AVFRAME_DATA_OFF) as *const [*mut u8; 8],
                );
                if nb_samples == 0 || src_ch == 0 || data_ptrs[0].is_null() {
                    continue;
                }
                if nb_samples.checked_mul(src_ch).is_none() {
                    continue;
                }
                for i in 0..nb_samples {
                    for ch in 0..target_ch {
                        let src_c = ch.min(src_ch - 1);
                        let sample_f32 = match fmt {
                            AV_SAMPLE_FMT_FLTP => {
                                let plane_idx = src_c.min(7);
                                let plane = if !data_ptrs[plane_idx].is_null() {
                                    data_ptrs[plane_idx]
                                } else {
                                    data_ptrs[0]
                                };
                                ptr::read_unaligned((plane as *const f32).add(i))
                            }
                            AV_SAMPLE_FMT_FLT => {
                                ptr::read_unaligned((data_ptrs[0] as *const f32).add(i * src_ch + src_c))
                            }
                            AV_SAMPLE_FMT_S16P => {
                                let plane_idx = src_c.min(7);
                                let plane = if !data_ptrs[plane_idx].is_null() {
                                    data_ptrs[plane_idx]
                                } else {
                                    data_ptrs[0]
                                };
                                ptr::read_unaligned((plane as *const i16).add(i)) as f32 / 32768.0
                            }
                            AV_SAMPLE_FMT_S16 => {
                                ptr::read_unaligned((data_ptrs[0] as *const i16).add(i * src_ch + src_c))
                                    as f32
                                    / 32768.0
                            }
                            _ => 0.0,
                        };
                        float_interleaved.push(sample_f32.clamp(-1.0, 1.0));
                    }
                }
            }
        }

        ptr::write_unaligned((avpkt as *mut u8).add(AVPACKET_DATA_OFF) as *mut *mut u8, ptr::null_mut());
        ptr::write_unaligned((avpkt as *mut u8).add(AVPACKET_SIZE_OFF) as *mut i32, 0i32);
        let mut p = avpkt;
        (api.av_packet_free)(&mut p);
        let mut f = avframe;
        (api.av_frame_free)(&mut f);
        let mut ctx_ptr = ctx;
        (api.avcodec_free_context)(&mut ctx_ptr);

        if float_interleaved.is_empty() {
            return None;
        }

        let mut out_bytes = Vec::new();
        if out_spec.format_tag == WAVE_FORMAT_IEEE_FLOAT {
            out_bytes.reserve(float_interleaved.len() * 4);
            for s in float_interleaved {
                out_bytes.extend_from_slice(&s.to_le_bytes());
            }
        } else if out_spec.bits_per_sample == 8 {
            out_bytes.reserve(float_interleaved.len());
            for s in float_interleaved {
                let u = ((s * 127.0) + 128.0).round().clamp(0.0, 255.0) as u8;
                out_bytes.push(u);
            }
        } else {
            out_bytes.reserve(float_interleaved.len() * 2);
            for s in float_interleaved {
                let v = (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
                out_bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        Some(out_bytes)
    }
}

// ============================================================================
// CMP3DecMediaObject Multi-Interface COM Object
// ============================================================================

const MP3_INPUT_SUBTYPES: &[Guid] = &[MEDIASUBTYPE_MP3, MEDIASUBTYPE_MPEG1_AUDIO_PAYLOAD];
const MP3_OUTPUT_SUBTYPES: &[Guid] = &[MF_AUDIO_FORMAT_PCM, MF_AUDIO_FORMAT_FLOAT];

struct PendingAudioPacket {
    data: Vec<u8>,
    flags: u32,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct Mp3DecState {
    input: Option<AudioStreamSpec>,
    output: Option<AudioStreamSpec>,
    pending_in: Option<PendingAudioPacket>,
    decoded_out: VecDeque<u8>,
    last_flags: u32,
    last_ts: Option<i64>,
    last_dur: Option<i64>,
}

impl Mp3DecState {
    fn new() -> Self {
        Self {
            input: None,
            output: None,
            pending_in: None,
            decoded_out: VecDeque::new(),
            last_flags: 0,
            last_ts: None,
            last_dur: None,
        }
    }

    fn output_candidate(&self, idx: usize) -> Option<AudioStreamSpec> {
        let inp = self.input.as_ref()?;
        let sr = inp.sample_rate;
        let ch = inp.channels;
        let mut list = vec![
            AudioStreamSpec::pcm(ch, sr, 16),
            AudioStreamSpec::pcm(ch, sr, 8),
            AudioStreamSpec::ieee_float(ch, sr),
        ];
        if ch == 2 {
            list.push(AudioStreamSpec::pcm(1, sr, 16));
            list.push(AudioStreamSpec::pcm(1, sr, 8));
        }
        list.get(idx).cloned()
    }

    fn validate_output(&self, out: &AudioStreamSpec) -> bool {
        let Some(ref inp) = self.input else {
            return false;
        };
        if out.sample_rate != inp.sample_rate {
            return false;
        }
        if out.channels == 0 || out.channels > inp.channels {
            return false;
        }
        match out.format_tag {
            WAVE_FORMAT_PCM => matches!(out.bits_per_sample, 8 | 16),
            WAVE_FORMAT_IEEE_FLOAT => out.bits_per_sample == 32,
            _ => false,
        }
    }
}

#[repr(C)]
struct Mp3DecObj {
    vtbl_dmo: *const usize,
    vtbl_mft: *const usize,
    ref_count: AtomicU32,
    state: Mutex<Mp3DecState>,
}

static DMO_VTBL: OnceLock<[usize; 24]> = OnceLock::new();
static MFT_VTBL: OnceLock<[usize; 26]> = OnceLock::new();
static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

macro_rules! require_obj {
    ($expr:expr) => {{
        let p = $expr;
        if p.is_null() {
            return E_POINTER;
        }
        p
    }};
}

#[inline]
unsafe fn obj_from_dmo(this: usize) -> *mut Mp3DecObj {
    if this == 0 {
        ptr::null_mut()
    } else {
        this as *mut Mp3DecObj
    }
}
#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut Mp3DecObj {
    let off = offset_of!(Mp3DecObj, vtbl_mft);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut Mp3DecObj
    }
}

unsafe fn mp3_qi_inner(obj: *mut Mp3DecObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as usize;
    let target = if iid == IID_IUnknown || iid == IID_IMediaObject {
        base
    } else if iid == IID_IMFTransform {
        base + offset_of!(Mp3DecObj, vtbl_mft)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn mp3_add_ref(obj: *mut Mp3DecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn mp3_release(obj: *mut Mp3DecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::Release);
    if prev <= 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mp3_qi_inner(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    mp3_add_ref(obj_from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    mp3_release(obj_from_dmo(this))
}
unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mp3_qi_inner(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
    mp3_add_ref(obj_from_mft(this))
}
unsafe extern "win64" fn mft_release(this: usize) -> u32 {
    mp3_release(obj_from_mft(this))
}

// --- IMediaObject (slots 3..23) ---

unsafe extern "win64" fn dmo_get_stream_count(
    this: usize,
    pc_in: *mut DWORD,
    pc_out: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pc_in, 1);
    ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(flags, DMO_INPUT_STREAMF_WHOLE_SAMPLES);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        flags,
        DMO_OUTPUT_STREAMF_WHOLE_SAMPLES | DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
    S_OK
}

unsafe extern "win64" fn dmo_get_input_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let Some(&sub) = MP3_INPUT_SUBTYPES.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let spec = AudioStreamSpec {
        subtype: sub,
        format_tag: (sub.d1 & 0xFFFF) as u16,
        channels: 0,
        sample_rate: 0,
        avg_bytes_per_sec: 0,
        block_align: 0,
        bits_per_sample: 0,
        extra_data: Vec::new(),
    };
    write_audio_dmo_media_type(pmt, &spec, false)
}

unsafe extern "win64" fn dmo_get_output_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let Some(spec) = st.output_candidate(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    drop(st);
    if pmt.is_null() {
        return S_OK;
    }
    write_audio_dmo_media_type(pmt, &spec, true)
}

unsafe extern "win64" fn dmo_set_input_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = None;
        st.pending_in = None;
        st.decoded_out.clear();
        return S_OK;
    }
    let spec = match parse_audio_dmo_media_type(pmt, MP3_INPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending_in = None;
        st.decoded_out.clear();
    }
    S_OK
}

unsafe extern "win64" fn dmo_set_output_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        (*obj).state.lock().unwrap().output = None;
        return S_OK;
    }
    let spec = match parse_audio_dmo_media_type(pmt, MP3_OUTPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if !st.validate_output(&spec) {
        return DMO_E_TYPE_NOT_ACCEPTED;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        st.output = Some(spec);
    }
    S_OK
}

unsafe extern "win64" fn dmo_get_input_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(spec) = (*obj).state.lock().unwrap().input.clone() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_audio_dmo_media_type(pmt, &spec, true)
}

unsafe extern "win64" fn dmo_get_output_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(spec) = (*obj).state.lock().unwrap().output.clone() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_audio_dmo_media_type(pmt, &spec, true)
}

unsafe extern "win64" fn dmo_get_input_size_info(
    this: usize,
    idx: DWORD,
    pcb_size: *mut DWORD,
    pcb_lookahead: *mut DWORD,
    pcb_align: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pcb_size.is_null() || pcb_lookahead.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    ptr::write_unaligned(pcb_size, 0);
    ptr::write_unaligned(pcb_lookahead, 0);
    ptr::write_unaligned(pcb_align, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_size_info(
    this: usize,
    idx: DWORD,
    pcb_size: *mut DWORD,
    pcb_align: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pcb_size.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let Some(ref out) = st.output else {
        return DMO_E_TYPE_NOT_SET;
    };
    // One MPEG-1 Layer III frame = 1152 samples per channel
    ptr::write_unaligned(pcb_size, 1152 * out.block_align as u32);
    ptr::write_unaligned(pcb_align, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_max_latency(
    this: usize,
    idx: DWORD,
    _prt: *mut i64,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn dmo_set_input_max_latency(
    this: usize,
    idx: DWORD,
    _rt: i64,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn dmo_flush(this: usize) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    let mut st = (*obj).state.lock().unwrap();
    st.pending_in = None;
    st.decoded_out.clear();
    S_OK
}
unsafe extern "win64" fn dmo_discontinuity(this: usize, idx: DWORD) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    S_OK
}
unsafe extern "win64" fn dmo_alloc_streaming(this: usize) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    S_OK
}
unsafe extern "win64" fn dmo_free_streaming(this: usize) -> HRESULT {
    dmo_flush(this)
}

unsafe extern "win64" fn dmo_get_input_status(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let can_accept = st.pending_in.is_none() && st.decoded_out.is_empty();
    ptr::write_unaligned(
        flags,
        if can_accept {
            DMO_INPUT_STATUSF_ACCEPT_DATA
        } else {
            0
        },
    );
    S_OK
}

unsafe extern "win64" fn dmo_process_input(
    this: usize,
    idx: DWORD,
    p_buffer: *mut c_void,
    dw_flags: DWORD,
    rt_timestamp: i64,
    rt_timelength: i64,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    {
        let st = (*obj).state.lock().unwrap();
        if st.input.is_none() || st.output.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        if st.pending_in.is_some() || !st.decoded_out.is_empty() {
            return DMO_E_NOTACCEPTING;
        }
    }
    let Some(bytes) = read_dmo_buffer(p_buffer) else {
        return E_INVALIDARG;
    };
    if let Some(hdr) = parse_mpeg_frame_header(&bytes) {
        log::trace!(
            target: "mp3dmod",
            "ProcessInput MPEG frame: {} Hz {} ch {} kbps ({} bytes, {} samples)",
            hdr.sample_rate,
            hdr.channels,
            hdr.bitrate_kbps,
            hdr.frame_bytes,
            hdr.samples_per_frame,
        );
    }
    let mut st = (*obj).state.lock().unwrap();
    if st.pending_in.is_some() {
        return DMO_E_NOTACCEPTING;
    }
    st.pending_in = Some(PendingAudioPacket {
        data: bytes,
        flags: dw_flags,
        timestamp: if (dw_flags & DMO_INPUT_DATA_BUFFERF_TIME) != 0 {
            Some(rt_timestamp)
        } else {
            None
        },
        duration: if (dw_flags & DMO_INPUT_DATA_BUFFERF_TIMELENGTH) != 0 {
            Some(rt_timelength)
        } else {
            None
        },
    });
    S_OK
}

unsafe extern "win64" fn dmo_process_output(
    this: usize,
    dw_flags: DWORD,
    count: DWORD,
    p_outputs: *mut DmoOutputDataBuffer,
    pdw_status: *mut DWORD,
) -> HRESULT {
    if !pdw_status.is_null() {
        ptr::write_unaligned(pdw_status, 0);
    }
    let obj = require_obj!(obj_from_dmo(this));
    if count != 1 {
        return E_INVALIDARG;
    }
    if p_outputs.is_null() {
        return E_POINTER;
    }
    let (out_spec, maybe_pkt) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return DMO_E_TYPE_NOT_SET;
        };
        if st.decoded_out.is_empty() && st.pending_in.is_none() {
            return S_FALSE;
        }
        (out, st.pending_in.take())
    };

    if let Some(pkt) = maybe_pkt {
        if let Some(pcm) = try_decode_mp3_ffmpeg(&pkt.data, &out_spec) {
            let mut st = (*obj).state.lock().unwrap();
            st.decoded_out.extend(pcm);
            st.last_flags = pkt.flags;
            st.last_ts = pkt.timestamp;
            st.last_dur = pkt.duration;
        } else {
            // Honest failure when host has no native MP3 decoder or packet is invalid.
            return E_NOTIMPL;
        }
    }

    let mut out_buf = ptr::read_unaligned(p_outputs);
    out_buf.dw_status = 0;

    let (chunk, more, flags, ts, dur) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.decoded_out.is_empty() {
            return S_FALSE;
        }
        if out_buf.p_buffer.is_null() {
            if (dw_flags & DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER) != 0 {
                st.decoded_out.clear();
                ptr::write_unaligned(p_outputs, out_buf);
                return S_OK;
            }
            return S_FALSE;
        }
        let data: Vec<u8> = st.decoded_out.drain(..).collect();
        (data, !st.decoded_out.is_empty(), st.last_flags, st.last_ts, st.last_dur)
    };

    let hr = write_dmo_buffer(out_buf.p_buffer, &chunk);
    if hr != S_OK {
        return hr;
    }

    let mut status = 0u32;
    if (flags & DMO_INPUT_DATA_BUFFERF_SYNCPOINT) != 0 {
        status |= DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT;
    }
    if let Some(t) = ts {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIME;
        out_buf.rt_timestamp = t;
    }
    if let Some(d) = dur {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
        out_buf.rt_timelength = d;
    }
    if more {
        status |= DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE;
    }
    out_buf.dw_status = status;
    ptr::write_unaligned(p_outputs, out_buf);
    S_OK
}

unsafe extern "win64" fn dmo_lock(this: usize, _b_lock: i32) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    S_OK
}

// --- IMFTransform (slots 3..25) ---

unsafe extern "win64" fn mft_get_stream_limits(
    this: usize,
    in_min: *mut DWORD,
    in_max: *mut DWORD,
    out_min: *mut DWORD,
    out_max: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if in_min.is_null() || in_max.is_null() || out_min.is_null() || out_max.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(in_min, 1);
    ptr::write_unaligned(in_max, 1);
    ptr::write_unaligned(out_min, 1);
    ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_count(
    this: usize,
    inputs: *mut DWORD,
    outputs: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(inputs, 1);
    ptr::write_unaligned(outputs, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_ids(
    this: usize,
    _in_sz: DWORD,
    _inputs: *mut DWORD,
    _out_sz: DWORD,
    _outputs: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES,
            cb_size: 0,
            cb_max_lookahead: 0,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let sz = st
        .output
        .as_ref()
        .map_or(4608, |o| 1152 * o.block_align as u32);
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES
                | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            cb_size: sz,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_attributes(this: usize, out: *mut *mut c_void) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if out.is_null() {
        return E_POINTER;
    }
    MFCreateAttributes(out, 0)
}

unsafe extern "win64" fn mft_get_input_stream_attributes(
    this: usize,
    id: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_output_stream_attributes(
    this: usize,
    id: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_delete_input_stream(this: usize, _id: DWORD) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}
unsafe extern "win64" fn mft_add_input_streams(
    this: usize,
    _streams: DWORD,
    _ids: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_available_type(
    this: usize,
    id: DWORD,
    index: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(&sub) = MP3_INPUT_SUBTYPES.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let spec = AudioStreamSpec {
        subtype: sub,
        format_tag: (sub.d1 & 0xFFFF) as u16,
        channels: 0,
        sample_rate: 0,
        avg_bytes_per_sec: 0,
        block_align: 0,
        bits_per_sample: 0,
        extra_data: Vec::new(),
    };
    match create_audio_mf_media_type(&spec) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_available_type(
    this: usize,
    id: DWORD,
    index: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let Some(spec) = st.output_candidate(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    drop(st);
    match create_audio_mf_media_type(&spec) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_set_input_type(
    this: usize,
    id: DWORD,
    mt: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if mt.is_null() {
        let mut st = (*obj).state.lock().unwrap();
        st.input = None;
        st.pending_in = None;
        st.decoded_out.clear();
        return S_OK;
    }
    let spec = match parse_audio_mf_media_type(mt, MP3_INPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending_in = None;
        st.decoded_out.clear();
    }
    S_OK
}

unsafe extern "win64" fn mft_set_output_type(
    this: usize,
    id: DWORD,
    mt: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if mt.is_null() {
        (*obj).state.lock().unwrap().output = None;
        return S_OK;
    }
    let spec = match parse_audio_mf_media_type(mt, MP3_OUTPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if !st.validate_output(&spec) {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        st.output = Some(spec);
    }
    S_OK
}

unsafe extern "win64" fn mft_get_input_current_type(
    this: usize,
    id: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(spec) = (*obj).state.lock().unwrap().input.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_audio_mf_media_type(&spec) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_current_type(
    this: usize,
    id: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(spec) = (*obj).state.lock().unwrap().output.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_audio_mf_media_type(&spec) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_input_status(
    this: usize,
    id: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let accept = st.pending_in.is_none() && st.decoded_out.is_empty();
    ptr::write_unaligned(flags, if accept { MFT_INPUT_STATUS_ACCEPT_DATA } else { 0 });
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: usize, flags: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let ready = st.pending_in.is_some() || !st.decoded_out.is_empty();
    ptr::write_unaligned(flags, if ready { MFT_OUTPUT_STATUS_SAMPLE_READY } else { 0 });
    S_OK
}

unsafe extern "win64" fn mft_set_output_bounds(this: usize, _lower: i64, _upper: i64) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}
unsafe extern "win64" fn mft_process_event(
    this: usize,
    id: DWORD,
    _event: *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn mft_process_message(this: usize, msg: u32, _param: usize) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => {
            let mut st = (*obj).state.lock().unwrap();
            st.pending_in = None;
            st.decoded_out.clear();
            S_OK
        }
        MFT_MESSAGE_COMMAND_DRAIN
        | MFT_MESSAGE_NOTIFY_START_OF_STREAM
        | MFT_MESSAGE_NOTIFY_END_OF_STREAM => S_OK,
        _ => S_OK,
    }
}

unsafe extern "win64" fn mft_process_input(
    this: usize,
    id: DWORD,
    sample: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }
    {
        let st = (*obj).state.lock().unwrap();
        if st.input.is_none() || st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending_in.is_some() || !st.decoded_out.is_empty() {
            return MF_E_NOTACCEPTING;
        }
    }
    let Some((bytes, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.pending_in.is_some() {
        return MF_E_NOTACCEPTING;
    }
    st.pending_in = Some(PendingAudioPacket {
        data: bytes,
        flags: 0,
        timestamp: ts,
        duration: dur,
    });
    S_OK
}

unsafe extern "win64" fn mft_process_output(
    this: usize,
    _flags: DWORD,
    count: DWORD,
    samples: *mut MftOutputDataBuffer,
    status: *mut DWORD,
) -> HRESULT {
    if !status.is_null() {
        ptr::write_unaligned(status, 0);
    }
    let obj = require_obj!(obj_from_mft(this));
    if count != 1 {
        return E_INVALIDARG;
    }
    if samples.is_null() {
        return E_POINTER;
    }
    let (out_spec, maybe_pkt) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.decoded_out.is_empty() && st.pending_in.is_none() {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        }
        (out, st.pending_in.take())
    };

    if let Some(pkt) = maybe_pkt {
        if let Some(pcm) = try_decode_mp3_ffmpeg(&pkt.data, &out_spec) {
            let mut st = (*obj).state.lock().unwrap();
            st.decoded_out.extend(pcm);
            st.last_ts = pkt.timestamp;
            st.last_dur = pkt.duration;
        } else {
            return E_NOTIMPL;
        }
    }

    let (chunk, ts, dur) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.decoded_out.is_empty() {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        }
        (st.decoded_out.drain(..).collect::<Vec<u8>>(), st.last_ts, st.last_dur)
    };

    let mut out_buf = ptr::read_unaligned(samples);
    let hr = write_mf_sample(&mut out_buf.p_sample, &chunk, ts, dur);
    if hr != S_OK {
        return hr;
    }
    out_buf.dw_status = 0;
    out_buf.p_events = ptr::null_mut();
    ptr::write_unaligned(samples, out_buf);
    S_OK
}

// ============================================================================
// Vtable Registration & ClassFactory
// ============================================================================

fn dmo_vtable() -> *const usize {
    register_vtable_once(&DMO_VTBL, || {
        [
            dmo_qi as *const () as usize,
            dmo_add_ref as *const () as usize,
            dmo_release as *const () as usize,
            dmo_get_stream_count as *const () as usize,
            dmo_get_input_stream_info as *const () as usize,
            dmo_get_output_stream_info as *const () as usize,
            dmo_get_input_type as *const () as usize,
            dmo_get_output_type as *const () as usize,
            dmo_set_input_type as *const () as usize,
            dmo_set_output_type as *const () as usize,
            dmo_get_input_current_type as *const () as usize,
            dmo_get_output_current_type as *const () as usize,
            dmo_get_input_size_info as *const () as usize,
            dmo_get_output_size_info as *const () as usize,
            dmo_get_input_max_latency as *const () as usize,
            dmo_set_input_max_latency as *const () as usize,
            dmo_flush as *const () as usize,
            dmo_discontinuity as *const () as usize,
            dmo_alloc_streaming as *const () as usize,
            dmo_free_streaming as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ]
    })
}

fn mft_vtable() -> *const usize {
    register_vtable_once(&MFT_VTBL, || {
        [
            mft_qi as *const () as usize,
            mft_add_ref as *const () as usize,
            mft_release as *const () as usize,
            mft_get_stream_limits as *const () as usize,
            mft_get_stream_count as *const () as usize,
            mft_get_stream_ids as *const () as usize,
            mft_get_input_stream_info as *const () as usize,
            mft_get_output_stream_info as *const () as usize,
            mft_get_attributes as *const () as usize,
            mft_get_input_stream_attributes as *const () as usize,
            mft_get_output_stream_attributes as *const () as usize,
            mft_delete_input_stream as *const () as usize,
            mft_add_input_streams as *const () as usize,
            mft_get_input_available_type as *const () as usize,
            mft_get_output_available_type as *const () as usize,
            mft_set_input_type as *const () as usize,
            mft_set_output_type as *const () as usize,
            mft_get_input_current_type as *const () as usize,
            mft_get_output_current_type as *const () as usize,
            mft_get_input_status as *const () as usize,
            mft_get_output_status as *const () as usize,
            mft_set_output_bounds as *const () as usize,
            mft_process_event as *const () as usize,
            mft_process_message as *const () as usize,
            mft_process_input as *const () as usize,
            mft_process_output as *const () as usize,
        ]
    })
}

unsafe fn create_mp3_instance(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(Mp3DecObj {
        vtbl_dmo: dmo_vtable(),
        vtbl_mft: mft_vtable(),
        ref_count: AtomicU32::new(1),
        state: Mutex::new(Mp3DecState::new()),
    }));
    let hr = mp3_qi_inner(obj, riid, ppv);
    mp3_release(obj);
    hr
}

struct Mp3ClassFactory;

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper::<Mp3ClassFactory>(
        this as *mut ComObj<Mp3ClassFactory>,
        riid,
        ppv,
        &[IID_IClassFactory],
    )
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    crate::com::com_add_ref::<Mp3ClassFactory>(this as *mut ComObj<Mp3ClassFactory>)
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    crate::com::com_release::<Mp3ClassFactory>(this as *mut ComObj<Mp3ClassFactory>)
}
unsafe extern "win64" fn cf_create_instance(
    _this: usize,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_mp3_instance(riid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: usize, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtable() -> *const usize {
    register_vtable_once(&CF_VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported Win64 Entry Points
// ============================================================================

pub unsafe extern "win64" fn CreateInstance(
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_mp3_instance(riid, ppv)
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
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    if clsid != CLSID_CMP3DecMediaObject {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), Mp3ClassFactory) as *mut c_void;
    let hr = com_call_qi(cf, riid, ppv);
    com_call_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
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
    use crate::com::{com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn mp3dmod_header_parser_and_dmo_type_negotiation() {
        // Valid MPEG-1 Layer III 128 kbps 44100 Hz stereo frame header: 0xFF 0xFB 0x90 0x00
        let hdr = parse_mpeg_frame_header(&[0xFF, 0xFB, 0x90, 0x00]).unwrap();
        assert_eq!(hdr.sample_rate, 44100);
        assert_eq!(hdr.channels, 2);
        assert_eq!(hdr.bitrate_kbps, 128);
        assert_eq!(hdr.samples_per_frame, 1152);
        assert_eq!(hdr.frame_bytes, 417);
        assert!(parse_mpeg_frame_header(&[0x00, 0x00, 0x00, 0x00]).is_none());

        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CMP3DecMediaObject, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut dmo: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMediaObject as *const Guid as u64,
                    &mut dmo as *mut *mut c_void as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            // Check canonical IUnknown between IMediaObject and IMFTransform
            let mut mft: *mut c_void = ptr::null_mut();
            let mut u1: *mut c_void = ptr::null_mut();
            let mut u2: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IMFTransform, &mut mft), S_OK);
            assert_eq!(com_call_qi(dmo, &IID_IUnknown, &mut u1), S_OK);
            assert_eq!(com_call_qi(mft, &IID_IUnknown, &mut u2), S_OK);
            assert_eq!(u1, u2);
            com_call_release(u1);
            com_call_release(u2);

            // Negotiate MP3 44.1kHz stereo -> PCM 16-bit 44.1kHz stereo
            let in_spec = AudioStreamSpec {
                subtype: MEDIASUBTYPE_MP3,
                format_tag: WAVE_FORMAT_MPEGLAYER3,
                channels: 2,
                sample_rate: 44100,
                avg_bytes_per_sec: 16000,
                block_align: 1,
                bits_per_sample: 0,
                extra_data: Vec::new(),
            };
            let mut mt_in = DmoMediaType::default();
            assert_eq!(write_audio_dmo_media_type(&mut mt_in, &in_spec, true), S_OK);

            assert_eq!(
                com_call_slot(dmo, 8, 0, &mt_in as *const DmoMediaType as u64, 0),
                S_OK
            );
            CoTaskMemFree(mt_in.pb_format as *mut c_void);

            let mut mt_out = DmoMediaType::default();
            assert_eq!(
                com_call_slot(dmo, 7, 0, 0, &mut mt_out as *mut DmoMediaType as u64),
                S_OK
            );
            assert_eq!(mt_out.subtype, MF_AUDIO_FORMAT_PCM);
            assert_eq!(
                com_call_slot(dmo, 9, 0, &mt_out as *const DmoMediaType as u64, 0),
                S_OK
            );
            CoTaskMemFree(mt_out.pb_format as *mut c_void);

            // ProcessOutput with no input returns S_FALSE (DMO) / MF_E_TRANSFORM_NEED_MORE_INPUT (MFT)
            let mut odb = DmoOutputDataBuffer {
                p_buffer: ptr::null_mut(),
                dw_status: 0,
                rt_timestamp: 0,
                rt_timelength: 0,
            };
            let mut status = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    dmo,
                    22,
                    &[
                        0,
                        1,
                        &mut odb as *mut DmoOutputDataBuffer as u64,
                        &mut status as *mut u32 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_FALSE
            );

            let mut mft_odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            assert_eq!(
                com_call_slot_raw(
                    mft,
                    25,
                    &[
                        0,
                        1,
                        &mut mft_odb as *mut MftOutputDataBuffer as u64,
                        &mut status as *mut u32 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                MF_E_TRANSFORM_NEED_MORE_INPUT
            );

            com_call_release(mft);
            com_call_release(dmo);
        }
    }

    #[test]
    fn mp3dmod_null_this_guards() {
        unsafe {
            let mut out: *mut c_void = ptr::null_mut();
            let mut flags = 0u32;
            assert_eq!(dmo_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(dmo_add_ref(0), 0);
            assert_eq!(dmo_release(0), 0);
            assert_eq!(dmo_flush(0), E_POINTER);
            assert_eq!(mft_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_qi(4, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_add_ref(0), 0);
            assert_eq!(mft_release(0), 0);
            assert_eq!(mft_get_output_status(0, &mut flags), E_POINTER);
        }
    }
}
