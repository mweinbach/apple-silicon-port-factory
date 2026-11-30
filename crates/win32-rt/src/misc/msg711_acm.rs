// Ported from Wine 11.23 dlls/msg711.acm/ (LGPL-2.1-or-later)

//! `msg711.acm`: Microsoft CCITT G.711 A-Law and u-Law Audio Compression Manager codec driver.
//!
//! Exports `DriverProc` handling standard installable driver lifecycle messages and
//! full `ACMDM_*` codec messages, delegating bidirectional ITU-T G.711 A-law,
//! u-law, and PCM conversions to `crate::misc::msacm32`.

use std::ptr;

use crate::misc::imaadp32_acm::acm_drv::{
    def_driver_proc, dispatch_common_drv_msg, fill_driver_details_w, make_wide_fixed,
    read_wfx_bounded, read_wfx_safe, AcmDrvFormatSuggest, AcmDrvStreamInstance, AcmDrvStreamSize,
    MsAcmStreamBridge, ACMDM_DRIVER_DETAILS, ACMDM_FORMATTAG_DETAILS, ACMDM_FORMAT_DETAILS,
    ACMDM_FORMAT_SUGGEST, ACMDM_STREAM_CLOSE, ACMDM_STREAM_CONVERT, ACMDM_STREAM_OPEN,
    ACMDM_STREAM_SIZE, MM_MICROSOFT, MM_MSFT_ACM_G711, PCM_WFX_SIZE, WAVE_FORMAT_ALAW,
    WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM, WAVE_FORMAT_UNKNOWN, WFX_SIZE,
};
use crate::misc::msacm32::{
    AcmDriverDetailsW, AcmFormatDetailsW, AcmFormatTagDetailsW, AcmStreamHeader, MMRESULT,
    PcmWaveFormatPacked, WaveFormatExPacked, ACMDRIVERDETAILS_SUPPORTF_CODEC, ACMERR_NOTPOSSIBLE,
    ACMFORMATDETAILS_FORMAT_CHARS, ACMFORMATTAGDETAILS_FORMATTAG_CHARS, ACM_FORMATDETAILSF_FORMAT,
    ACM_FORMATDETAILSF_INDEX, ACM_FORMATSUGGESTF_NCHANNELS, ACM_FORMATSUGGESTF_NSAMPLESPERSEC,
    ACM_FORMATSUGGESTF_WBITSPERSAMPLE, ACM_FORMATSUGGESTF_WFORMATTAG,
    ACM_FORMATTAGDETAILSF_FORMATTAG, ACM_FORMATTAGDETAILSF_INDEX,
    ACM_FORMATTAGDETAILSF_LARGESTSIZE, ACM_STREAMOPENF_ASYNC, ACM_STREAMSIZEF_DESTINATION,
    ACM_STREAMSIZEF_QUERYMASK, ACM_STREAMSIZEF_SOURCE, MMSYSERR_INVALPARAM, MMSYSERR_NOERROR,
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
    StdFmt { channels: 1, bits: 16, rate: 8000 },
    StdFmt { channels: 2, bits: 16, rate: 8000 },
    StdFmt { channels: 1, bits: 16, rate: 11025 },
    StdFmt { channels: 2, bits: 16, rate: 11025 },
    StdFmt { channels: 1, bits: 16, rate: 22050 },
    StdFmt { channels: 2, bits: 16, rate: 22050 },
    StdFmt { channels: 1, bits: 16, rate: 44100 },
    StdFmt { channels: 2, bits: 16, rate: 44100 },
];

const LAW_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 8, rate: 8000 },
    StdFmt { channels: 2, bits: 8, rate: 8000 },
    StdFmt { channels: 1, bits: 8, rate: 11025 },
    StdFmt { channels: 2, bits: 8, rate: 11025 },
    StdFmt { channels: 1, bits: 8, rate: 22050 },
    StdFmt { channels: 2, bits: 8, rate: 22050 },
    StdFmt { channels: 1, bits: 8, rate: 44100 },
    StdFmt { channels: 2, bits: 8, rate: 44100 },
];

fn get_format_index(wfx: &WaveFormatExPacked) -> Option<u32> {
    let table = match wfx.w_format_tag {
        WAVE_FORMAT_PCM => PCM_FORMATS,
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => LAW_FORMATS,
        _ => return None,
    };
    for (i, f) in table.iter().enumerate() {
        if wfx.n_channels == f.channels
            && wfx.n_samples_per_sec == f.rate
            && wfx.w_bits_per_sample == f.bits
        {
            return Some(i as u32);
        }
    }
    let ch = wfx.n_channels;
    match wfx.w_format_tag {
        WAVE_FORMAT_PCM => {
            if (1..=2).contains(&ch)
                && wfx.w_bits_per_sample == 16
                && wfx.n_samples_per_sec > 0
                && (wfx.n_block_align == 0 || wfx.n_block_align == 2 * ch)
            {
                return Some(table.len() as u32);
            }
        }
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => {
            if (1..=2).contains(&ch)
                && wfx.w_bits_per_sample == 8
                && wfx.n_samples_per_sec > 0
                && (wfx.n_block_align == 0 || wfx.n_block_align == ch)
            {
                return Some(table.len() as u32);
            }
        }
        _ => {}
    }
    None
}

unsafe fn format_tag_details(paftd: *mut AcmFormatTagDetailsW, dw_query: DWORD) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(paftd);
    let idx: u32 = match dw_query {
        ACM_FORMATTAGDETAILSF_INDEX => {
            if d.dw_format_tag_index >= 3 {
                return ACMERR_NOTPOSSIBLE;
            }
            d.dw_format_tag_index
        }
        ACM_FORMATTAGDETAILSF_LARGESTSIZE => match d.dw_format_tag as u16 {
            WAVE_FORMAT_UNKNOWN | WAVE_FORMAT_ALAW => 1,
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_MULAW => 2,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        ACM_FORMATTAGDETAILSF_FORMATTAG => match d.dw_format_tag as u16 {
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_ALAW => 1,
            WAVE_FORMAT_MULAW => 2,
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
            d.dw_format_tag = WAVE_FORMAT_ALAW as u32;
            d.cb_format_size = WFX_SIZE;
            d.c_standard_formats = LAW_FORMATS.len() as u32;
            d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("CCITT A-Law");
        }
        _ => {
            d.dw_format_tag = WAVE_FORMAT_MULAW as u32;
            d.cb_format_size = WFX_SIZE;
            d.c_standard_formats = LAW_FORMATS.len() as u32;
            d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("CCITT u-Law");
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
                let ba = fmt.channels * 2;
                let pcm = PcmWaveFormatPacked {
                    w_format_tag: WAVE_FORMAT_PCM,
                    n_channels: fmt.channels,
                    n_samples_per_sec: fmt.rate,
                    n_avg_bytes_per_sec: fmt.rate * ba as u32,
                    n_block_align: ba,
                    w_bits_per_sample: 16,
                };
                ptr::write_unaligned(d.pwfx as *mut PcmWaveFormatPacked, pcm);
            }
            tag @ (WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW) => {
                if d.cbwfx < WFX_SIZE {
                    return ACMERR_NOTPOSSIBLE;
                }
                let Some(fmt) = LAW_FORMATS.get(d.dw_format_index as usize) else {
                    return ACMERR_NOTPOSSIBLE;
                };
                let wfx = WaveFormatExPacked {
                    w_format_tag: tag,
                    n_channels: fmt.channels,
                    n_samples_per_sec: fmt.rate,
                    n_avg_bytes_per_sec: fmt.rate * fmt.channels as u32,
                    n_block_align: fmt.channels,
                    w_bits_per_sample: 8,
                    cb_size: 0,
                };
                ptr::write_unaligned(d.pwfx, wfx);
            }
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

    let dst_tag = if (adfs.fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 {
        dst_cur.w_format_tag
    } else if src.w_format_tag == WAVE_FORMAT_PCM {
        WAVE_FORMAT_ALAW
    } else {
        WAVE_FORMAT_PCM
    };
    if dst_tag == src.w_format_tag {
        return ACMERR_NOTPOSSIBLE;
    }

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
    } else if dst_tag == WAVE_FORMAT_PCM {
        16
    } else {
        8
    };

    if dst_ch != src.n_channels || dst_rate != src.n_samples_per_sec {
        return ACMERR_NOTPOSSIBLE;
    }

    match dst_tag {
        WAVE_FORMAT_PCM => {
            if dst_bits != 16 {
                return ACMERR_NOTPOSSIBLE;
            }
            let ba = dst_ch * 2;
            let pcm = PcmWaveFormatPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: dst_ch,
                n_samples_per_sec: dst_rate,
                n_avg_bytes_per_sec: dst_rate.saturating_mul(ba as u32),
                n_block_align: ba,
                w_bits_per_sample: 16,
            };
            ptr::write_unaligned(adfs.pwfx_dst as *mut PcmWaveFormatPacked, pcm);
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => {
            if dst_bits != 8 || adfs.cbwfx_dst < WFX_SIZE {
                return ACMERR_NOTPOSSIBLE;
            }
            let wfx = WaveFormatExPacked {
                w_format_tag: dst_tag,
                n_channels: dst_ch,
                n_samples_per_sec: dst_rate,
                n_avg_bytes_per_sec: dst_rate.saturating_mul(dst_ch as u32),
                n_block_align: dst_ch,
                w_bits_per_sample: 8,
                cb_size: 0,
            };
            ptr::write_unaligned(adfs.pwfx_dst, wfx);
            MMSYSERR_NOERROR
        }
        _ => ACMERR_NOTPOSSIBLE,
    }
}

unsafe fn stream_open(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
    if adsi.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let inst = ptr::read_unaligned(adsi);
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
    if src.n_samples_per_sec != dst.n_samples_per_sec || src.n_channels != dst.n_channels {
        return MMSYSERR_NOTSUPPORTED;
    }
    let supported_pair = matches!(
        (src.w_format_tag, dst.w_format_tag),
        (WAVE_FORMAT_PCM, WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW)
            | (WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM)
            | (WAVE_FORMAT_ALAW, WAVE_FORMAT_MULAW)
            | (WAVE_FORMAT_MULAW, WAVE_FORMAT_ALAW)
    );
    if !supported_pair {
        return MMSYSERR_NOTSUPPORTED;
    }
    let min_src = src.n_block_align.max(1) as u32;
    MsAcmStreamBridge::open(adsi, min_src)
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

    let src_is_law = matches!(src.w_format_tag, WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW);
    let dst_is_law = matches!(dst.w_format_tag, WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW);

    match ss.fdw_size & ACM_STREAMSIZEF_QUERYMASK {
        ACM_STREAMSIZEF_DESTINATION => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst_is_law {
                ss.cb_src_length = ss.cb_dst_length.saturating_mul(2);
            } else if src_is_law && dst.w_format_tag == WAVE_FORMAT_PCM {
                ss.cb_src_length = ss.cb_dst_length / 2;
            } else if src_is_law && dst_is_law {
                ss.cb_src_length = ss.cb_dst_length;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        ACM_STREAMSIZEF_SOURCE => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst_is_law {
                ss.cb_dst_length = ss.cb_src_length / 2;
            } else if src_is_law && dst.w_format_tag == WAVE_FORMAT_PCM {
                ss.cb_dst_length = ss.cb_src_length.saturating_mul(2);
            } else if src_is_law && dst_is_law {
                ss.cb_dst_length = ss.cb_src_length;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        _ => return MMSYSERR_NOTSUPPORTED,
    }

    ptr::write_unaligned(adss, ss);
    MMSYSERR_NOERROR
}

/// Exported ACM driver entry point (`msg711.acm!DriverProc`).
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
            MM_MICROSOFT,
            MM_MSFT_ACM_G711,
            0x0100_0000,
            0x0100_0000,
            3,
            "Microsoft CCITT G.711",
            "Microsoft CCITT G.711 A-Law and u-Law CODEC",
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
        ACMDM_STREAM_OPEN => {
            stream_open(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR
        }
        ACMDM_STREAM_CLOSE => {
            MsAcmStreamBridge::close(l_param1 as *mut AcmDrvStreamInstance) as LONG_PTR
        }
        ACMDM_STREAM_SIZE => stream_size(
            l_param1 as *const AcmDrvStreamInstance,
            l_param2 as *mut AcmDrvStreamSize,
        ) as LONG_PTR,
        ACMDM_STREAM_CONVERT => MsAcmStreamBridge::convert(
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
    fn details_and_three_format_tags() {
        unsafe {
            let mut det: AcmDriverDetailsW = std::mem::zeroed();
            det.cb_struct = std::mem::size_of::<AcmDriverDetailsW>() as u32;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_DRIVER_DETAILS,
                    (&mut det as *mut AcmDriverDetailsW) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let pid = det.w_pid;
            let tags = det.c_format_tags;
            assert_eq!(pid, MM_MSFT_ACM_G711);
            assert_eq!(tags, 3);

            for (idx, expected_tag) in [
                (0u32, WAVE_FORMAT_PCM as u32),
                (1u32, WAVE_FORMAT_ALAW as u32),
                (2u32, WAVE_FORMAT_MULAW as u32),
            ] {
                let mut ftd: AcmFormatTagDetailsW = std::mem::zeroed();
                ftd.cb_struct = std::mem::size_of::<AcmFormatTagDetailsW>() as u32;
                ftd.dw_format_tag_index = idx;
                assert_eq!(
                    DriverProc(
                        0,
                        ptr::null_mut(),
                        ACMDM_FORMATTAG_DETAILS,
                        (&mut ftd as *mut AcmFormatTagDetailsW) as LONG_PTR,
                        ACM_FORMATTAGDETAILSF_INDEX as LONG_PTR,
                    ),
                    MMSYSERR_NOERROR as LONG_PTR
                );
                let got = ftd.dw_format_tag;
                assert_eq!(got, expected_tag);
            }
        }
    }

    #[test]
    fn pcm_ulaw_alaw_roundtrip() {
        unsafe {
            let mut pcm_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: 8000,
                n_avg_bytes_per_sec: 16000,
                n_block_align: 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut ulaw_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_MULAW,
                n_channels: 1,
                n_samples_per_sec: 8000,
                n_avg_bytes_per_sec: 8000,
                n_block_align: 1,
                w_bits_per_sample: 8,
                cb_size: 0,
            };
            let mut alaw_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_ALAW,
                n_channels: 1,
                n_samples_per_sec: 8000,
                n_avg_bytes_per_sec: 8000,
                n_block_align: 1,
                w_bits_per_sample: 8,
                cb_size: 0,
            };

            let samples: [i16; 4] = [0, 4096, -8192, 16384];
            let mut src_pcm = Vec::new();
            for s in samples {
                src_pcm.extend_from_slice(&s.to_le_bytes());
            }

            // PCM -> u-law
            let mut enc = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut pcm_wfx,
                pwfx_dst: &mut ulaw_wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut enc as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let mut ulaw_buf = [0u8; 4];
            let mut hdr: AcmStreamHeader = std::mem::zeroed();
            hdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            hdr.pb_src = src_pcm.as_mut_ptr();
            hdr.cb_src_length = src_pcm.len() as u32;
            hdr.pb_dst = ulaw_buf.as_mut_ptr();
            hdr.cb_dst_length = ulaw_buf.len() as u32;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&enc as *const _) as LONG_PTR,
                    (&mut hdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ hdr.cb_dst_length_used }, 4);
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut enc as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // u-law -> A-law transcode
            let mut xcd = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut ulaw_wfx,
                pwfx_dst: &mut alaw_wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut xcd as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let mut alaw_buf = [0u8; 4];
            let mut xhdr: AcmStreamHeader = std::mem::zeroed();
            xhdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            xhdr.pb_src = ulaw_buf.as_mut_ptr();
            xhdr.cb_src_length = 4;
            xhdr.pb_dst = alaw_buf.as_mut_ptr();
            xhdr.cb_dst_length = 4;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&xcd as *const _) as LONG_PTR,
                    (&mut xhdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ xhdr.cb_dst_length_used }, 4);
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut xcd as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // A-law -> PCM
            let mut dec = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut alaw_wfx,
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
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_OPEN, (&mut dec as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let mut out_pcm = [0u8; 8];
            let mut dhdr: AcmStreamHeader = std::mem::zeroed();
            dhdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            dhdr.pb_src = alaw_buf.as_mut_ptr();
            dhdr.cb_src_length = 4;
            dhdr.pb_dst = out_pcm.as_mut_ptr();
            dhdr.cb_dst_length = 8;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&dec as *const _) as LONG_PTR,
                    (&mut dhdr as *mut _) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!({ dhdr.cb_dst_length_used }, 8);
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_STREAM_CLOSE, (&mut dec as *mut _) as LONG_PTR, 0),
                MMSYSERR_NOERROR as LONG_PTR
            );

            for (i, &orig) in samples.iter().enumerate() {
                let got = i16::from_le_bytes([out_pcm[i * 2], out_pcm[i * 2 + 1]]);
                let err = (orig as i32 - got as i32).abs();
                assert!(err < 1024, "sample {i}: orig={orig} got={got} err={err}");
            }
        }
    }
}
