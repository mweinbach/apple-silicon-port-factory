// Ported from Wine 11.23 dlls/l3codeca.acm/ (LGPL-2.1-or-later)

//! `l3codeca.acm`: Fraunhofer IIS MPEG Layer-3 Audio Compression Manager codec driver.
//!
//! Exports `DriverProc` handling standard installable driver lifecycle messages and
//! full `ACMDM_*` codec messages (`ACMDM_DRIVER_DETAILS`, `ACMDM_FORMATTAG_DETAILS`,
//! `ACMDM_FORMAT_DETAILS`, `ACMDM_FORMAT_SUGGEST`, `ACMDM_STREAM_OPEN`,
//! `ACMDM_STREAM_SIZE`, `ACMDM_STREAM_CONVERT`, `ACMDM_STREAM_CLOSE`), with MPEG
//! frame header parsing and optional host FFmpeg (`AV_CODEC_ID_MP3`) decoding.

use std::collections::VecDeque;
use std::ptr;

use crate::misc::imaadp32_acm::acm_drv::{
    def_driver_proc, dispatch_common_drv_msg, fill_driver_details_w, make_wide_fixed,
    read_wfx_bounded, read_wfx_safe, AcmDrvFormatSuggest, AcmDrvStreamInstance, AcmDrvStreamSize,
    MpegLayer3WaveFormat, ACMDM_DRIVER_DETAILS, ACMDM_FORMATTAG_DETAILS, ACMDM_FORMAT_DETAILS,
    ACMDM_FORMAT_SUGGEST, ACMDM_STREAM_CLOSE, ACMDM_STREAM_CONVERT, ACMDM_STREAM_OPEN,
    ACMDM_STREAM_SIZE, MM_FHGIIS_MPEGLAYER3_DECODE, MM_FRAUNHOFER_IIS, MPEG1_WFX_SIZE,
    MPEGLAYER3_ID_MPEG, MPEGLAYER3_WFX_EXTRA_BYTES, MPEGLAYER3_WFX_SIZE, PCM_WFX_SIZE,
    WAVE_FORMAT_MPEG, WAVE_FORMAT_MPEGLAYER3, WAVE_FORMAT_PCM, WAVE_FORMAT_UNKNOWN,
};
use crate::misc::mp3dmod::parse_mpeg_frame_header;
use crate::misc::msacm32::{
    AcmDriverDetailsW, AcmFormatDetailsW, AcmFormatTagDetailsW, AcmStreamHeader, MMRESULT,
    PcmWaveFormatPacked, WaveFormatExPacked, ACMDRIVERDETAILS_SUPPORTF_CODEC, ACMERR_NOTPOSSIBLE,
    ACMFORMATDETAILS_FORMAT_CHARS, ACMFORMATTAGDETAILS_FORMATTAG_CHARS, ACM_FORMATDETAILSF_FORMAT,
    ACM_FORMATDETAILSF_INDEX, ACM_FORMATSUGGESTF_NCHANNELS, ACM_FORMATSUGGESTF_NSAMPLESPERSEC,
    ACM_FORMATSUGGESTF_WBITSPERSAMPLE, ACM_FORMATSUGGESTF_WFORMATTAG,
    ACM_FORMATTAGDETAILSF_FORMATTAG, ACM_FORMATTAGDETAILSF_INDEX,
    ACM_FORMATTAGDETAILSF_LARGESTSIZE, ACM_STREAMCONVERTF_START, ACM_STREAMOPENF_ASYNC,
    ACM_STREAMOPENF_QUERY, ACM_STREAMSIZEF_DESTINATION, ACM_STREAMSIZEF_QUERYMASK,
    ACM_STREAMSIZEF_SOURCE, MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM, MMSYSERR_NOERROR,
    MMSYSERR_NOTSUPPORTED,
};
use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[derive(Clone, Copy)]
struct StdFmt {
    channels: u16,
    bits: u16,
    rate: u32,
}

const PCM_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 8, rate: 8000 },
    StdFmt { channels: 2, bits: 8, rate: 8000 },
    StdFmt { channels: 1, bits: 16, rate: 8000 },
    StdFmt { channels: 2, bits: 16, rate: 8000 },
    StdFmt { channels: 1, bits: 8, rate: 11025 },
    StdFmt { channels: 2, bits: 8, rate: 11025 },
    StdFmt { channels: 1, bits: 16, rate: 11025 },
    StdFmt { channels: 2, bits: 16, rate: 11025 },
    StdFmt { channels: 1, bits: 8, rate: 12000 },
    StdFmt { channels: 2, bits: 8, rate: 12000 },
    StdFmt { channels: 1, bits: 16, rate: 12000 },
    StdFmt { channels: 2, bits: 16, rate: 12000 },
    StdFmt { channels: 1, bits: 8, rate: 16000 },
    StdFmt { channels: 2, bits: 8, rate: 16000 },
    StdFmt { channels: 1, bits: 16, rate: 16000 },
    StdFmt { channels: 2, bits: 16, rate: 16000 },
    StdFmt { channels: 1, bits: 8, rate: 22050 },
    StdFmt { channels: 2, bits: 8, rate: 22050 },
    StdFmt { channels: 1, bits: 16, rate: 22050 },
    StdFmt { channels: 2, bits: 16, rate: 22050 },
    StdFmt { channels: 1, bits: 8, rate: 24000 },
    StdFmt { channels: 2, bits: 8, rate: 24000 },
    StdFmt { channels: 1, bits: 16, rate: 24000 },
    StdFmt { channels: 2, bits: 16, rate: 24000 },
    StdFmt { channels: 1, bits: 8, rate: 32000 },
    StdFmt { channels: 2, bits: 8, rate: 32000 },
    StdFmt { channels: 1, bits: 16, rate: 32000 },
    StdFmt { channels: 2, bits: 16, rate: 32000 },
    StdFmt { channels: 1, bits: 8, rate: 44100 },
    StdFmt { channels: 2, bits: 8, rate: 44100 },
    StdFmt { channels: 1, bits: 16, rate: 44100 },
    StdFmt { channels: 2, bits: 16, rate: 44100 },
    StdFmt { channels: 1, bits: 8, rate: 48000 },
    StdFmt { channels: 2, bits: 8, rate: 48000 },
    StdFmt { channels: 1, bits: 16, rate: 48000 },
    StdFmt { channels: 2, bits: 16, rate: 48000 },
];

const MPEG3_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 0, rate: 8000 },
    StdFmt { channels: 2, bits: 0, rate: 8000 },
    StdFmt { channels: 1, bits: 0, rate: 11025 },
    StdFmt { channels: 2, bits: 0, rate: 11025 },
    StdFmt { channels: 1, bits: 0, rate: 12000 },
    StdFmt { channels: 2, bits: 0, rate: 12000 },
    StdFmt { channels: 1, bits: 0, rate: 16000 },
    StdFmt { channels: 2, bits: 0, rate: 16000 },
    StdFmt { channels: 1, bits: 0, rate: 22050 },
    StdFmt { channels: 2, bits: 0, rate: 22050 },
    StdFmt { channels: 1, bits: 0, rate: 24000 },
    StdFmt { channels: 2, bits: 0, rate: 24000 },
    StdFmt { channels: 1, bits: 0, rate: 32000 },
    StdFmt { channels: 2, bits: 0, rate: 32000 },
    StdFmt { channels: 1, bits: 0, rate: 44100 },
    StdFmt { channels: 2, bits: 0, rate: 44100 },
    StdFmt { channels: 1, bits: 0, rate: 48000 },
    StdFmt { channels: 2, bits: 0, rate: 48000 },
];

fn get_format_index(wfx: &WaveFormatExPacked) -> Option<u32> {
    let table = match wfx.w_format_tag {
        WAVE_FORMAT_PCM => PCM_FORMATS,
        WAVE_FORMAT_MPEG | WAVE_FORMAT_MPEGLAYER3 => MPEG3_FORMATS,
        _ => return None,
    };
    for (i, f) in table.iter().enumerate() {
        if wfx.n_channels == f.channels
            && wfx.n_samples_per_sec == f.rate
            && (wfx.w_bits_per_sample == f.bits || f.bits == 0)
        {
            return Some(i as u32);
        }
    }
    None
}

/// Decode an MP3 packet to 16-bit interleaved PCM using host FFmpeg when present.
fn decode_mp3_packet_pcm16(packet: &[u8], target_ch: usize) -> Option<Vec<u8>> {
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
        ptr::write_unaligned(
            (avpkt as *mut u8).add(AVPACKET_DATA_OFF) as *mut *mut u8,
            padded.as_mut_ptr(),
        );
        ptr::write_unaligned(
            (avpkt as *mut u8).add(AVPACKET_SIZE_OFF) as *mut i32,
            packet.len() as i32,
        );

        let mut out_bytes = Vec::new();
        let ch_out = target_ch.max(1);

        if (api.avcodec_send_packet)(ctx, avpkt) >= 0 {
            let _ = (api.avcodec_send_packet)(ctx, ptr::null());
            while (api.avcodec_receive_frame)(ctx, avframe) >= 0 {
                let nb_samples = ptr::read_unaligned(
                    (avframe as *const u8).add(AVFRAME_NB_SAMPLES_OFF) as *const i32,
                )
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
                    for ch in 0..ch_out {
                        let sc = ch.min(src_ch - 1);
                        let sample_i16 = match fmt {
                            AV_SAMPLE_FMT_FLTP => {
                                let p = data_ptrs[sc.min(7)];
                                let plane = if p.is_null() { data_ptrs[0] } else { p };
                                let f = ptr::read_unaligned((plane as *const f32).add(i));
                                (f.clamp(-1.0, 1.0) * 32767.0).round() as i16
                            }
                            AV_SAMPLE_FMT_FLT => {
                                let f = ptr::read_unaligned(
                                    (data_ptrs[0] as *const f32).add(i * src_ch + sc),
                                );
                                (f.clamp(-1.0, 1.0) * 32767.0).round() as i16
                            }
                            AV_SAMPLE_FMT_S16P => {
                                let p = data_ptrs[sc.min(7)];
                                let plane = if p.is_null() { data_ptrs[0] } else { p };
                                ptr::read_unaligned((plane as *const i16).add(i))
                            }
                            AV_SAMPLE_FMT_S16 => ptr::read_unaligned(
                                (data_ptrs[0] as *const i16).add(i * src_ch + sc),
                            ),
                            _ => 0i16,
                        };
                        out_bytes.extend_from_slice(&sample_i16.to_le_bytes());
                    }
                }
            }
        }

        ptr::write_unaligned(
            (avpkt as *mut u8).add(AVPACKET_DATA_OFF) as *mut *mut u8,
            ptr::null_mut(),
        );
        ptr::write_unaligned((avpkt as *mut u8).add(AVPACKET_SIZE_OFF) as *mut i32, 0i32);
        let mut p = avpkt;
        (api.av_packet_free)(&mut p);
        let mut f = avframe;
        (api.av_frame_free)(&mut f);
        let mut ctx_ptr = ctx;
        (api.avcodec_free_context)(&mut ctx_ptr);

        if out_bytes.is_empty() {
            None
        } else {
            Some(out_bytes)
        }
    }
}

struct Mp3StreamState {
    channels: usize,
    pending_in: Vec<u8>,
    pending_out: VecDeque<u8>,
}

impl Mp3StreamState {
    fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            pending_in: Vec::new(),
            pending_out: VecDeque::new(),
        }
    }

    fn reset(&mut self) {
        self.pending_in.clear();
        self.pending_out.clear();
    }
}

unsafe fn format_tag_details(paftd: *mut AcmFormatTagDetailsW, dw_query: DWORD) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(paftd);
    let idx: u32 = match dw_query {
        ACM_FORMATTAGDETAILSF_INDEX => {
            if d.dw_format_tag_index > 2 {
                return ACMERR_NOTPOSSIBLE;
            }
            d.dw_format_tag_index
        }
        ACM_FORMATTAGDETAILSF_LARGESTSIZE => match d.dw_format_tag as u16 {
            WAVE_FORMAT_UNKNOWN | WAVE_FORMAT_MPEG => 2,
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_MPEGLAYER3 => 1,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        ACM_FORMATTAGDETAILSF_FORMATTAG => match d.dw_format_tag as u16 {
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_MPEGLAYER3 => 1,
            WAVE_FORMAT_MPEG => 2,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        _ => return MMSYSERR_NOTSUPPORTED,
    };

    d.dw_format_tag_index = idx;
    d.fdw_support = ACMDRIVERDETAILS_SUPPORTF_CODEC;
    match idx {
        0 => {
            d.dw_format_tag = WAVE_FORMAT_PCM as u32;
            d.cb_format_size = PCM_WFX_SIZE;
            d.c_standard_formats = PCM_FORMATS.len() as u32;
            d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("PCM");
        }
        1 => {
            d.dw_format_tag = WAVE_FORMAT_MPEGLAYER3 as u32;
            d.cb_format_size = MPEGLAYER3_WFX_SIZE;
            d.c_standard_formats = 0;
            d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("MPeg3");
        }
        _ => {
            d.dw_format_tag = WAVE_FORMAT_MPEG as u32;
            d.cb_format_size = MPEG1_WFX_SIZE;
            d.c_standard_formats = 0;
            d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("MPeg");
        }
    }
    ptr::write_unaligned(paftd, d);
    MMSYSERR_NOERROR
}

unsafe fn format_details(pafd: *mut AcmFormatDetailsW, dw_query: DWORD) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(pafd);
    if d.pwfx.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    match dw_query {
        ACM_FORMATDETAILSF_FORMAT => {
            let Some(wfx) = read_wfx_bounded(d.pwfx, d.cbwfx) else {
                return ACMERR_NOTPOSSIBLE;
            };
            if get_format_index(&wfx).is_none() {
                return ACMERR_NOTPOSSIBLE;
            }
        }
        ACM_FORMATDETAILSF_INDEX => match d.dw_format_tag as u16 {
            WAVE_FORMAT_PCM => {
                if d.cbwfx < PCM_WFX_SIZE {
                    return ACMERR_NOTPOSSIBLE;
                }
                let Some(fmt) = PCM_FORMATS.get(d.dw_format_index as usize) else {
                    return ACMERR_NOTPOSSIBLE;
                };
                let ba = fmt.channels * (fmt.bits / 8);
                let pcm = PcmWaveFormatPacked {
                    w_format_tag: WAVE_FORMAT_PCM,
                    n_channels: fmt.channels,
                    n_samples_per_sec: fmt.rate,
                    n_avg_bytes_per_sec: fmt.rate * ba as u32,
                    n_block_align: ba,
                    w_bits_per_sample: fmt.bits,
                };
                ptr::write_unaligned(d.pwfx as *mut PcmWaveFormatPacked, pcm);
            }
            WAVE_FORMAT_MPEGLAYER3 | WAVE_FORMAT_MPEG => return ACMERR_NOTPOSSIBLE,
            _ => return MMSYSERR_INVALPARAM,
        },
        _ => return MMSYSERR_NOTSUPPORTED,
    }
    d.fdw_support = ACMDRIVERDETAILS_SUPPORTF_CODEC;
    d.sz_format = [0u16; ACMFORMATDETAILS_FORMAT_CHARS];
    ptr::write_unaligned(pafd, d);
    MMSYSERR_NOERROR
}

unsafe fn format_suggest(padfs: *mut AcmDrvFormatSuggest) -> MMRESULT {
    if padfs.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let adfs = ptr::read_unaligned(padfs);
    if adfs.pwfx_src.is_null()
        || adfs.pwfx_dst.is_null()
        || adfs.cbwfx_src < PCM_WFX_SIZE
        || adfs.cbwfx_dst < PCM_WFX_SIZE
    {
        return ACMERR_NOTPOSSIBLE;
    }
    let Some(src) = read_wfx_bounded(adfs.pwfx_src, adfs.cbwfx_src) else {
        return ACMERR_NOTPOSSIBLE;
    };
    if get_format_index(&src).is_none() {
        return ACMERR_NOTPOSSIBLE;
    }
    let dst_cur = read_wfx_bounded(adfs.pwfx_dst, adfs.cbwfx_dst).unwrap_or_default();

    let dst_ch = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_NCHANNELS) != 0 {
        dst_cur.n_channels
    } else {
        src.n_channels
    };
    let dst_rate = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_NSAMPLESPERSEC) != 0 {
        dst_cur.n_samples_per_sec
    } else {
        src.n_samples_per_sec
    };
    let dst_bits = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_WBITSPERSAMPLE) != 0 {
        dst_cur.w_bits_per_sample
    } else {
        16
    };
    let dst_tag = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 {
        dst_cur.w_format_tag
    } else if src.w_format_tag == WAVE_FORMAT_PCM {
        return ACMERR_NOTPOSSIBLE;
    } else {
        WAVE_FORMAT_PCM
    };

    if dst_tag != WAVE_FORMAT_PCM || dst_ch != src.n_channels || dst_rate != src.n_samples_per_sec {
        return ACMERR_NOTPOSSIBLE;
    }
    let ba = dst_ch * (dst_bits / 8);
    let check = WaveFormatExPacked {
        w_format_tag: WAVE_FORMAT_PCM,
        n_channels: dst_ch,
        n_samples_per_sec: dst_rate,
        n_avg_bytes_per_sec: dst_rate.saturating_mul(ba as u32),
        n_block_align: ba,
        w_bits_per_sample: dst_bits,
        cb_size: 0,
    };
    if get_format_index(&check).is_none() {
        return ACMERR_NOTPOSSIBLE;
    }
    let pcm = PcmWaveFormatPacked {
        w_format_tag: WAVE_FORMAT_PCM,
        n_channels: dst_ch,
        n_samples_per_sec: dst_rate,
        n_avg_bytes_per_sec: dst_rate.saturating_mul(ba as u32),
        n_block_align: ba,
        w_bits_per_sample: dst_bits,
    };
    ptr::write_unaligned(adfs.pwfx_dst as *mut PcmWaveFormatPacked, pcm);
    MMSYSERR_NOERROR
}

unsafe fn stream_open(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
    if adsi.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut inst = ptr::read_unaligned(adsi);
    if (inst.fdw_open & ACM_STREAMOPENF_ASYNC) != 0 {
        return ACMERR_NOTPOSSIBLE;
    }
    let Some(src) = read_wfx_safe(inst.pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };
    let Some(dst) = read_wfx_safe(inst.pwfx_dst) else {
        return MMSYSERR_INVALPARAM;
    };
    if get_format_index(&src).is_none() || get_format_index(&dst).is_none() {
        return ACMERR_NOTPOSSIBLE;
    }
    if dst.w_format_tag != WAVE_FORMAT_PCM {
        return MMSYSERR_NOTSUPPORTED;
    }
    if !matches!(src.w_format_tag, WAVE_FORMAT_MPEGLAYER3 | WAVE_FORMAT_MPEG) {
        return MMSYSERR_NOTSUPPORTED;
    }
    if src.w_format_tag == WAVE_FORMAT_MPEGLAYER3 {
        if src.cb_size < MPEGLAYER3_WFX_EXTRA_BYTES {
            return ACMERR_NOTPOSSIBLE;
        }
        let mp3 = ptr::read_unaligned(inst.pwfx_src as *const MpegLayer3WaveFormat);
        if mp3.w_id != MPEGLAYER3_ID_MPEG {
            return ACMERR_NOTPOSSIBLE;
        }
    }
    if src.n_samples_per_sec != dst.n_samples_per_sec
        || src.n_channels != dst.n_channels
        || dst.w_bits_per_sample != 16
    {
        return MMSYSERR_NOTSUPPORTED;
    }
    if (inst.fdw_open & ACM_STREAMOPENF_QUERY) != 0 {
        return MMSYSERR_NOERROR;
    }
    let state = Box::new(Mp3StreamState::new(dst.n_channels as usize));
    inst.dw_driver = Box::into_raw(state) as DWORD_PTR;
    ptr::write_unaligned(adsi, inst);
    MMSYSERR_NOERROR
}

unsafe fn stream_close(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
    if adsi.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut inst = ptr::read_unaligned(adsi);
    if inst.dw_driver != 0 {
        drop(Box::from_raw(inst.dw_driver as *mut Mp3StreamState));
        inst.dw_driver = 0;
        ptr::write_unaligned(adsi, inst);
    }
    MMSYSERR_NOERROR
}

unsafe fn stream_size(
    adsi: *const AcmDrvStreamInstance,
    adss: *mut AcmDrvStreamSize,
) -> MMRESULT {
    if adsi.is_null() || adss.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let inst = ptr::read_unaligned(adsi);
    let mut ss = ptr::read_unaligned(adss);
    let Some(src) = read_wfx_safe(inst.pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };
    let Some(dst) = read_wfx_safe(inst.pwfx_dst) else {
        return MMSYSERR_INVALPARAM;
    };

    let src_is_mpeg = matches!(src.w_format_tag, WAVE_FORMAT_MPEGLAYER3 | WAVE_FORMAT_MPEG);
    let dst_is_mpeg = matches!(dst.w_format_tag, WAVE_FORMAT_MPEGLAYER3 | WAVE_FORMAT_MPEG);

    match ss.fdw_size & ACM_STREAMSIZEF_QUERYMASK {
        ACM_STREAMSIZEF_DESTINATION => {
            if src_is_mpeg && dst.w_format_tag == WAVE_FORMAT_PCM {
                let pcm_frame = (dst.n_block_align as u64).saturating_mul(1152);
                if pcm_frame == 0 || src.n_samples_per_sec == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let nblocks = (ss.cb_dst_length as u64) / pcm_frame;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mp3_frame =
                    ((src.n_avg_bytes_per_sec as u64).saturating_mul(1152)) / src.n_samples_per_sec as u64;
                ss.cb_src_length = nblocks.saturating_mul(mp3_frame.max(1)).min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_PCM && dst_is_mpeg {
                if dst.n_samples_per_sec == 0 || ss.cb_dst_length <= 3000 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mp3_frame =
                    ((dst.n_avg_bytes_per_sec as u64).saturating_mul(1152)) / dst.n_samples_per_sec as u64;
                if mp3_frame == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let nblocks = ((ss.cb_dst_length - 3000) as u64) / mp3_frame;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                ss.cb_src_length = nblocks
                    .saturating_mul(1152)
                    .saturating_mul(src.n_block_align as u64)
                    .min(u32::MAX as u64) as u32;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        ACM_STREAMSIZEF_SOURCE => {
            if src_is_mpeg && dst.w_format_tag == WAVE_FORMAT_PCM {
                if src.n_samples_per_sec == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mp3_frame =
                    ((src.n_avg_bytes_per_sec as u64).saturating_mul(1152)) / src.n_samples_per_sec as u64;
                if mp3_frame == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mut nblocks = (ss.cb_src_length as u64) / mp3_frame;
                if (ss.cb_src_length as u64) % mp3_frame != 0 {
                    nblocks = nblocks.saturating_add(1);
                }
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                ss.cb_dst_length = nblocks
                    .saturating_mul(1152)
                    .saturating_mul(dst.n_block_align as u64)
                    .min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_PCM && dst_is_mpeg {
                let pcm_frame = (src.n_block_align as u64).saturating_mul(1152);
                if pcm_frame == 0 || dst.n_samples_per_sec == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mut nblocks = (ss.cb_src_length as u64) / pcm_frame;
                if (ss.cb_src_length as u64) % pcm_frame != 0 {
                    nblocks = nblocks.saturating_add(1);
                }
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mp3_frame =
                    ((dst.n_avg_bytes_per_sec as u64).saturating_mul(1152)) / dst.n_samples_per_sec as u64;
                ss.cb_dst_length = 3000u64
                    .saturating_add(nblocks.saturating_mul(mp3_frame))
                    .min(u32::MAX as u64) as u32;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        _ => return MMSYSERR_NOTSUPPORTED,
    }
    ptr::write_unaligned(adss, ss);
    MMSYSERR_NOERROR
}

unsafe fn stream_convert(
    adsi: *const AcmDrvStreamInstance,
    adsh: *mut AcmStreamHeader,
) -> MMRESULT {
    stream_convert_with_decoder(adsi, adsh, decode_mp3_packet_pcm16)
}

unsafe fn stream_convert_with_decoder<F>(
    adsi: *const AcmDrvStreamInstance,
    adsh: *mut AcmStreamHeader,
    mut decode_packet: F,
) -> MMRESULT
where
    F: FnMut(&[u8], usize) -> Option<Vec<u8>>,
{
    if adsi.is_null() || adsh.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let inst = ptr::read_unaligned(adsi);
    if inst.dw_driver == 0 {
        return MMSYSERR_INVALHANDLE;
    }
    let state = &mut *(inst.dw_driver as *mut Mp3StreamState);
    let mut hdr = ptr::read_unaligned(adsh);
    hdr.cb_src_length_used = 0;
    hdr.cb_dst_length_used = 0;

    let src_len = hdr.cb_src_length as usize;
    let dst_len = hdr.cb_dst_length as usize;
    if (src_len > 0 && hdr.pb_src.is_null()) || (dst_len > 0 && hdr.pb_dst.is_null()) {
        return MMSYSERR_INVALPARAM;
    }

    if (hdr.fdw_convert & ACM_STREAMCONVERTF_START) != 0 {
        state.reset();
    }

    let prev_pending_in = state.pending_in.len();
    if src_len > 0 {
        let mut incoming = vec![0u8; src_len];
        ptr::copy_nonoverlapping(hdr.pb_src, incoming.as_mut_ptr(), src_len);
        state.pending_in.extend_from_slice(&incoming);
        hdr.cb_src_length_used = src_len as u32;
    }

    // Attempt to decode queued MPEG frames via host FFmpeg when available.
    if !state.pending_in.is_empty() {
        let mut consumed = 0usize;
        let mut decoded_any = false;
        while consumed + 4 <= state.pending_in.len() {
            let slice = &state.pending_in[consumed..];
            if let Some(frame_hdr) = parse_mpeg_frame_header(slice) {
                if frame_hdr.frame_bytes == 0 || frame_hdr.frame_bytes > slice.len() {
                    break;
                }
                let pkt = &slice[..frame_hdr.frame_bytes];
                if let Some(pcm) = decode_packet(pkt, state.channels) {
                    state.pending_out.extend(pcm);
                    consumed += frame_hdr.frame_bytes;
                    decoded_any = true;
                } else if decoded_any {
                    // Already decoded at least one frame: break so `consumed` is
                    // drained and `state.pending_out` is copied into `hdr.pb_dst`.
                    break;
                } else {
                    // No host MP3 decoder available or invalid first payload:
                    // restore unconsumed input and report nothing consumed/produced.
                    state.pending_in.truncate(prev_pending_in);
                    hdr.cb_src_length_used = 0;
                    hdr.cb_dst_length_used = 0;
                    ptr::write_unaligned(adsh, hdr);
                    return ACMERR_NOTPOSSIBLE;
                }
            } else {
                consumed += 1;
            }
        }
        if consumed > 0 {
            state.pending_in.drain(..consumed);
        }
    }

    if dst_len > 0 && !state.pending_out.is_empty() {
        let n = dst_len.min(state.pending_out.len());
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            if let Some(b) = state.pending_out.pop_front() {
                out.push(b);
            }
        }
        ptr::copy_nonoverlapping(out.as_ptr(), hdr.pb_dst, out.len());
        hdr.cb_dst_length_used = out.len() as u32;
    }

    ptr::write_unaligned(adsh, hdr);
    MMSYSERR_NOERROR
}

/// Exported ACM driver entry point (`l3codeca.acm!DriverProc`).
pub unsafe extern "win64" fn DriverProc(
    _dw_dev_id: DWORD_PTR,
    _h_driv: HANDLE,
    w_msg: UINT,
    l_param1: LONG_PTR,
    l_param2: LONG_PTR,
) -> LONG_PTR {
    if let Some(res) = dispatch_common_drv_msg(w_msg) {
        return res;
    }
    match w_msg {
        ACMDM_DRIVER_DETAILS => fill_driver_details_w(
            l_param1 as *mut AcmDriverDetailsW,
            MM_FRAUNHOFER_IIS,
            MM_FHGIIS_MPEGLAYER3_DECODE,
            0x0100_0000,
            0x0100_0000,
            3,
            "MPEG Layer-3 Codec",
            "Fraunhofer IIS MPEG Layer-3 Codec",
        ) as LONG_PTR,
        ACMDM_FORMATTAG_DETAILS => {
            format_tag_details(l_param1 as *mut AcmFormatTagDetailsW, l_param2 as DWORD) as LONG_PTR
        }
        ACMDM_FORMAT_DETAILS => {
            format_details(l_param1 as *mut AcmFormatDetailsW, l_param2 as DWORD) as LONG_PTR
        }
        ACMDM_FORMAT_SUGGEST => {
            format_suggest(l_param1 as *mut AcmDrvFormatSuggest) as LONG_PTR
        }
        ACMDM_STREAM_OPEN => stream_open(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR,
        ACMDM_STREAM_CLOSE => stream_close(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR,
        ACMDM_STREAM_SIZE => stream_size(
            l_param1 as *const AcmDrvStreamInstance,
            l_param2 as *mut AcmDrvStreamSize,
        ) as LONG_PTR,
        ACMDM_STREAM_CONVERT => stream_convert(
            l_param1 as *const AcmDrvStreamInstance,
            l_param2 as *mut AcmStreamHeader,
        ) as LONG_PTR,
        _ => def_driver_proc(w_msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_tags_and_suggest_decode_only() {
        unsafe {
            let mut det: AcmDriverDetailsW = std::mem::zeroed();
            det.cb_struct = std::mem::size_of::<AcmDriverDetailsW>() as u32;
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_DRIVER_DETAILS, (&mut det as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ det.w_mid }, MM_FRAUNHOFER_IIS);
            assert_eq!({ det.w_pid }, MM_FHGIIS_MPEGLAYER3_DECODE);
            assert_eq!({ det.c_format_tags }, 3);

            // Largest format tag is WAVE_FORMAT_MPEG (40 bytes)
            let mut ftd: AcmFormatTagDetailsW = std::mem::zeroed();
            ftd.cb_struct = std::mem::size_of::<AcmFormatTagDetailsW>() as u32;
            ftd.dw_format_tag = WAVE_FORMAT_UNKNOWN as u32;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_FORMATTAG_DETAILS,
                    (&mut ftd as *mut _) as LONG_PTR,
                    ACM_FORMATTAGDETAILSF_LARGESTSIZE as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ ftd.dw_format_tag }, WAVE_FORMAT_MPEG as u32);
            assert_eq!({ ftd.cb_format_size }, MPEG1_WFX_SIZE);

            // Suggest PCM from MP3 succeeds
            let mut mp3_wfx = MpegLayer3WaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_MPEGLAYER3,
                    n_channels: 2,
                    n_samples_per_sec: 44100,
                    n_avg_bytes_per_sec: 16000,
                    n_block_align: 1,
                    w_bits_per_sample: 0,
                    cb_size: MPEGLAYER3_WFX_EXTRA_BYTES,
                },
                w_id: MPEGLAYER3_ID_MPEG,
                fdw_flags: 0,
                n_block_size: 417,
                n_frames_per_block: 1,
                n_codec_delay: 0,
            };
            let mut pcm_wfx: WaveFormatExPacked = std::mem::zeroed();
            let mut suggest = AcmDrvFormatSuggest {
                cb_struct: std::mem::size_of::<AcmDrvFormatSuggest>() as u32,
                fdw_suggest: 0,
                pwfx_src: &mut mp3_wfx.wfx,
                cbwfx_src: MPEGLAYER3_WFX_SIZE,
                pwfx_dst: &mut pcm_wfx,
                cbwfx_dst: PCM_WFX_SIZE,
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_FORMAT_SUGGEST, (&mut suggest as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ pcm_wfx.w_format_tag }, WAVE_FORMAT_PCM);
            assert_eq!({ pcm_wfx.n_channels }, 2);
            assert_eq!({ pcm_wfx.n_samples_per_sec }, 44100);
            assert_eq!({ pcm_wfx.w_bits_per_sample }, 16);

            // Encoding PCM -> MP3 is refused
            let mut enc_suggest = AcmDrvFormatSuggest {
                cb_struct: std::mem::size_of::<AcmDrvFormatSuggest>() as u32,
                fdw_suggest: 0,
                pwfx_src: &mut pcm_wfx,
                cbwfx_src: PCM_WFX_SIZE,
                pwfx_dst: &mut mp3_wfx.wfx,
                cbwfx_dst: MPEGLAYER3_WFX_SIZE,
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_FORMAT_SUGGEST, (&mut enc_suggest as *mut _) as LONG_PTR, 0),
                ACMERR_NOTPOSSIBLE as LONG_PTR
            );
        }
    }

    #[test]
    fn stream_open_size_and_validation() {
        unsafe {
            let mut mp3_wfx = MpegLayer3WaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_MPEGLAYER3,
                    n_channels: 2,
                    n_samples_per_sec: 44100,
                    n_avg_bytes_per_sec: 16000,
                    n_block_align: 1,
                    w_bits_per_sample: 0,
                    cb_size: MPEGLAYER3_WFX_EXTRA_BYTES,
                },
                w_id: MPEGLAYER3_ID_MPEG,
                fdw_flags: 0,
                n_block_size: 417,
                n_frames_per_block: 1,
                n_codec_delay: 0,
            };
            let mut pcm_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 2,
                n_samples_per_sec: 44100,
                n_avg_bytes_per_sec: 176400,
                n_block_align: 4,
                w_bits_per_sample: 16,
                cb_size: 0,
            };

            let mut inst = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut mp3_wfx.wfx,
                pwfx_dst: &mut pcm_wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut inst as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            let mut ss = AcmDrvStreamSize {
                cb_struct: std::mem::size_of::<AcmDrvStreamSize>() as u32,
                fdw_size: ACM_STREAMSIZEF_SOURCE,
                cb_src_length: 418,
                cb_dst_length: 0,
            };
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_SIZE,
                    (&inst as *const _) as LONG_PTR,
                    (&mut ss as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert!(ss.cb_dst_length >= 1152 * 4);

            // Empty convert succeeds cleanly
            let mut hdr: AcmStreamHeader = std::mem::zeroed();
            hdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&inst as *const _) as LONG_PTR,
                    (&mut hdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );

            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut inst as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // Bad wID rejected
            mp3_wfx.w_id = 0;
            inst.pwfx_src = &mp3_wfx as *const _ as *mut WaveFormatExPacked;
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut inst as *mut _) as LONG_PTR, 0),
                ACMERR_NOTPOSSIBLE as LONG_PTR
            );
        }
    }

    #[test]
    fn stream_convert_flushes_decoded_pcm_and_resets_used_on_failure() {
        unsafe {
            let mut mp3_wfx = MpegLayer3WaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_MPEGLAYER3,
                    n_channels: 2,
                    n_samples_per_sec: 44100,
                    n_avg_bytes_per_sec: 16000,
                    n_block_align: 1,
                    w_bits_per_sample: 0,
                    cb_size: 12,
                },
                w_id: MPEGLAYER3_ID_MPEG,
                fdw_flags: 0,
                n_block_size: 417,
                n_frames_per_block: 1,
                n_codec_delay: 0,
            };
            let mut pcm_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 2,
                n_samples_per_sec: 44100,
                n_avg_bytes_per_sec: 176400,
                n_block_align: 4,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut inst = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut mp3_wfx.wfx,
                pwfx_dst: &mut pcm_wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut inst as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // Build two valid 417-byte MPEG1 Layer-3 128 kbps 44.1 kHz stereo frames.
            let mut two_frames = vec![0u8; 417 * 2];
            two_frames[0..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            two_frames[417..421].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            let mut dst = vec![0u8; 64];

            // Case 1: First frame decodes, second frame fails -> must return NOERROR and copy PCM.
            let mut hdr: AcmStreamHeader = std::mem::zeroed();
            hdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            hdr.pb_src = two_frames.as_mut_ptr();
            hdr.cb_src_length = two_frames.len() as u32;
            hdr.pb_dst = dst.as_mut_ptr();
            hdr.cb_dst_length = dst.len() as u32;
            let mut calls = 0usize;
            let res = stream_convert_with_decoder(&inst, &mut hdr, |_pkt, _ch| {
                calls += 1;
                if calls == 1 {
                    Some(vec![0x11, 0x22, 0x33, 0x44])
                } else {
                    None
                }
            });
            assert_eq!(res, MMSYSERR_NOERROR);
            assert_eq!({ hdr.cb_dst_length_used }, 4);
            assert_eq!(&dst[..4], &[0x11, 0x22, 0x33, 0x44]);

            // Case 2: Immediate failure (decoded_any == false) -> ACMERR_NOTPOSSIBLE with 0 used.
            let mut single_frame = vec![0u8; 417];
            single_frame[0..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            let mut hdr2: AcmStreamHeader = std::mem::zeroed();
            hdr2.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            hdr2.fdw_convert = ACM_STREAMCONVERTF_START;
            hdr2.pb_src = single_frame.as_mut_ptr();
            hdr2.cb_src_length = single_frame.len() as u32;
            hdr2.pb_dst = dst.as_mut_ptr();
            hdr2.cb_dst_length = dst.len() as u32;
            let res2 = stream_convert_with_decoder(&inst, &mut hdr2, |_pkt, _ch| None);
            assert_eq!(res2, ACMERR_NOTPOSSIBLE);
            assert_eq!({ hdr2.cb_src_length_used }, 0);
            assert_eq!({ hdr2.cb_dst_length_used }, 0);

            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut inst as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
        }
    }
}
