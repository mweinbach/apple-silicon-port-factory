// Ported from Wine 11.23 dlls/imaadp32.acm/ (LGPL-2.1-or-later)

//! `imaadp32.acm`: Microsoft IMA / DVI ADPCM Audio Compression Manager codec driver.
//!
//! Exports `DriverProc` handling standard installable driver lifecycle messages and
//! full `ACMDM_*` codec messages (`ACMDM_DRIVER_DETAILS`, `ACMDM_FORMATTAG_DETAILS`,
//! `ACMDM_FORMAT_DETAILS`, `ACMDM_FORMAT_SUGGEST`, `ACMDM_STREAM_OPEN`,
//! `ACMDM_STREAM_SIZE`, `ACMDM_STREAM_CONVERT`, `ACMDM_STREAM_CLOSE`), delegating
//! real 4-bit IMA ADPCM encode/decode to `crate::misc::msacm32`.

pub(crate) mod acm_drv;

use std::ptr;

use acm_drv::{
    def_driver_proc, dispatch_common_drv_msg, fill_driver_details_w, make_wide_fixed,
    read_wfx_bounded, read_wfx_safe, AcmDrvFormatSuggest, AcmDrvStreamInstance, AcmDrvStreamSize,
    MsAcmStreamBridge, ACMDM_DRIVER_DETAILS, ACMDM_FORMATTAG_DETAILS, ACMDM_FORMAT_DETAILS,
    ACMDM_FORMAT_SUGGEST, ACMDM_STREAM_CLOSE, ACMDM_STREAM_CONVERT, ACMDM_STREAM_OPEN,
    ACMDM_STREAM_SIZE, IMA_WFX_SIZE, MM_MICROSOFT, MM_MSFT_ACM_IMAADPCM, PCM_WFX_SIZE,
    WAVE_FORMAT_IMA_ADPCM, WAVE_FORMAT_PCM, WAVE_FORMAT_UNKNOWN,
};
use crate::misc::msacm32::{
    AcmDriverDetailsW, AcmFormatDetailsW, AcmFormatTagDetailsW, AcmStreamHeader,
    ImaAdpcmWaveFormat, MMRESULT, PcmWaveFormatPacked, WaveFormatExPacked,
    ACMDRIVERDETAILS_SUPPORTF_CODEC, ACMERR_NOTPOSSIBLE, ACMFORMATDETAILS_FORMAT_CHARS,
    ACMFORMATTAGDETAILS_FORMATTAG_CHARS, ACM_FORMATDETAILSF_FORMAT, ACM_FORMATDETAILSF_INDEX,
    ACM_FORMATSUGGESTF_NCHANNELS, ACM_FORMATSUGGESTF_NSAMPLESPERSEC,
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
    StdFmt { channels: 1, bits: 8, rate: 8000 },
    StdFmt { channels: 2, bits: 8, rate: 8000 },
    StdFmt { channels: 1, bits: 16, rate: 8000 },
    StdFmt { channels: 2, bits: 16, rate: 8000 },
    StdFmt { channels: 1, bits: 8, rate: 11025 },
    StdFmt { channels: 2, bits: 8, rate: 11025 },
    StdFmt { channels: 1, bits: 16, rate: 11025 },
    StdFmt { channels: 2, bits: 16, rate: 11025 },
    StdFmt { channels: 1, bits: 8, rate: 22050 },
    StdFmt { channels: 2, bits: 8, rate: 22050 },
    StdFmt { channels: 1, bits: 16, rate: 22050 },
    StdFmt { channels: 2, bits: 16, rate: 22050 },
    StdFmt { channels: 1, bits: 8, rate: 44100 },
    StdFmt { channels: 2, bits: 8, rate: 44100 },
    StdFmt { channels: 1, bits: 16, rate: 44100 },
    StdFmt { channels: 2, bits: 16, rate: 44100 },
];

const ADPCM_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 4, rate: 8000 },
    StdFmt { channels: 2, bits: 4, rate: 8000 },
    StdFmt { channels: 1, bits: 4, rate: 11025 },
    StdFmt { channels: 2, bits: 4, rate: 11025 },
    StdFmt { channels: 1, bits: 4, rate: 22050 },
    StdFmt { channels: 2, bits: 4, rate: 22050 },
    StdFmt { channels: 1, bits: 4, rate: 44100 },
    StdFmt { channels: 2, bits: 4, rate: 44100 },
];

fn get_format_index(wfx: &WaveFormatExPacked) -> Option<u32> {
    let table = match wfx.w_format_tag {
        WAVE_FORMAT_PCM => PCM_FORMATS,
        WAVE_FORMAT_IMA_ADPCM => ADPCM_FORMATS,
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
                && wfx.n_block_align == 2 * ch
                && wfx.n_avg_bytes_per_sec == wfx.n_samples_per_sec.saturating_mul(2 * ch as u32)
            {
                return Some(table.len() as u32);
            }
        }
        WAVE_FORMAT_IMA_ADPCM => {
            if (1..=2).contains(&ch)
                && wfx.w_bits_per_sample == 4
                && wfx.n_samples_per_sec > 0
                && wfx.cb_size >= 2
            {
                return Some(table.len() as u32);
            }
        }
        _ => {}
    }
    None
}

fn default_block_align(rate: u32, channels: u16) -> u16 {
    let base: u16 = if rate <= 11025 {
        256
    } else if rate <= 22050 {
        512
    } else {
        1024
    };
    base.saturating_mul(channels.max(1))
}

fn calc_samples_per_block(block_align: u16, channels: u16) -> u16 {
    let ch = channels.max(1) as u32;
    let ba = block_align as u32;
    let hdr = 4 * ch;
    if ba <= hdr {
        return 1;
    }
    (((ba - hdr) * 2) / ch + 1) as u16
}

fn build_ima_wfx(channels: u16, rate: u32, existing_ba: u16) -> ImaAdpcmWaveFormat {
    let ba = if existing_ba >= 4 * channels {
        existing_ba
    } else {
        default_block_align(rate, channels)
    };
    let spb = calc_samples_per_block(ba, channels);
    let avg = if spb > 0 {
        ((rate as u64 * ba as u64) / spb as u64) as u32
    } else {
        0
    };
    ImaAdpcmWaveFormat {
        wfx: WaveFormatExPacked {
            w_format_tag: WAVE_FORMAT_IMA_ADPCM,
            n_channels: channels,
            n_samples_per_sec: rate,
            n_avg_bytes_per_sec: avg,
            n_block_align: ba,
            w_bits_per_sample: 4,
            cb_size: 2,
        },
        w_samples_per_block: spb,
    }
}

unsafe fn read_ima_spb(pwfx: *const WaveFormatExPacked, wfx: &WaveFormatExPacked) -> u16 {
    if wfx.cb_size >= 2 {
        let spb = ptr::read_unaligned((pwfx as *const u8).add(18) as *const u16);
        if spb > 0 {
            return spb;
        }
    }
    calc_samples_per_block(wfx.n_block_align, wfx.n_channels)
}

unsafe fn format_tag_details(paftd: *mut AcmFormatTagDetailsW, dw_query: DWORD) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = ptr::read_unaligned(paftd);
    let idx: u32 = match dw_query {
        ACM_FORMATTAGDETAILSF_INDEX => {
            if d.dw_format_tag_index >= 2 {
                return ACMERR_NOTPOSSIBLE;
            }
            d.dw_format_tag_index
        }
        ACM_FORMATTAGDETAILSF_LARGESTSIZE => match d.dw_format_tag as u16 {
            WAVE_FORMAT_UNKNOWN | WAVE_FORMAT_IMA_ADPCM => 1,
            WAVE_FORMAT_PCM => 0,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        ACM_FORMATTAGDETAILSF_FORMATTAG => match d.dw_format_tag as u16 {
            WAVE_FORMAT_PCM => 0,
            WAVE_FORMAT_IMA_ADPCM => 1,
            _ => return ACMERR_NOTPOSSIBLE,
        },
        _ => return MMSYSERR_NOTSUPPORTED,
    };

    d.dw_format_tag_index = idx;
    d.fdw_support = ACMDRIVERDETAILS_SUPPORTF_CODEC;
    if idx == 0 {
        d.dw_format_tag = WAVE_FORMAT_PCM as u32;
        d.cb_format_size = PCM_WFX_SIZE;
        d.c_standard_formats = PCM_FORMATS.len() as u32;
        d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("PCM");
    } else {
        d.dw_format_tag = WAVE_FORMAT_IMA_ADPCM as u32;
        d.cb_format_size = IMA_WFX_SIZE;
        d.c_standard_formats = ADPCM_FORMATS.len() as u32;
        d.sz_format_tag = make_wide_fixed::<ACMFORMATTAGDETAILS_FORMATTAG_CHARS>("IMA ADPCM");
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
            WAVE_FORMAT_IMA_ADPCM => {
                if d.cbwfx < IMA_WFX_SIZE {
                    return ACMERR_NOTPOSSIBLE;
                }
                let Some(fmt) = ADPCM_FORMATS.get(d.dw_format_index as usize) else {
                    return ACMERR_NOTPOSSIBLE;
                };
                let ima = build_ima_wfx(fmt.channels, fmt.rate, 0);
                ptr::write_unaligned(d.pwfx as *mut ImaAdpcmWaveFormat, ima);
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
        WAVE_FORMAT_IMA_ADPCM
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
        4
    };

    if dst_ch != src.n_channels || dst_rate != src.n_samples_per_sec {
        return ACMERR_NOTPOSSIBLE;
    }

    match dst_tag {
        WAVE_FORMAT_PCM => {
            if adfs.cbwfx_src < IMA_WFX_SIZE || !matches!(dst_bits, 8 | 16) {
                return ACMERR_NOTPOSSIBLE;
            }
            let ba = dst_ch * (dst_bits / 8);
            let pcm = PcmWaveFormatPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: dst_ch,
                n_samples_per_sec: dst_rate,
                n_avg_bytes_per_sec: dst_rate.saturating_mul(ba as u32),
                n_block_align: ba,
                w_bits_per_sample: dst_bits,
            };
            let check = WaveFormatExPacked {
                w_format_tag: pcm.w_format_tag,
                n_channels: pcm.n_channels,
                n_samples_per_sec: pcm.n_samples_per_sec,
                n_avg_bytes_per_sec: pcm.n_avg_bytes_per_sec,
                n_block_align: pcm.n_block_align,
                w_bits_per_sample: pcm.w_bits_per_sample,
                cb_size: 0,
            };
            if get_format_index(&check).is_none() {
                return ACMERR_NOTPOSSIBLE;
            }
            ptr::write_unaligned(adfs.pwfx_dst as *mut PcmWaveFormatPacked, pcm);
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_IMA_ADPCM => {
            if adfs.cbwfx_dst < IMA_WFX_SIZE || dst_bits != 4 {
                return ACMERR_NOTPOSSIBLE;
            }
            let ima = build_ima_wfx(dst_ch, dst_rate, 0);
            if get_format_index(&ima.wfx).is_none() {
                return ACMERR_NOTPOSSIBLE;
            }
            ptr::write_unaligned(adfs.pwfx_dst as *mut ImaAdpcmWaveFormat, ima);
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

    let min_src_block = match (src.w_format_tag, dst.w_format_tag) {
        (WAVE_FORMAT_IMA_ADPCM, WAVE_FORMAT_PCM) => {
            if !matches!(dst.w_bits_per_sample, 8 | 16) {
                return MMSYSERR_NOTSUPPORTED;
            }
            let spb = read_ima_spb(inst.pwfx_src, &src) as u32;
            if spb == 0 || ((spb - 1) & 3) != 0 {
                return MMSYSERR_NOTSUPPORTED;
            }
            if (((spb - 1) / 2) + 4) * (src.n_channels as u32) < src.n_block_align as u32 {
                return MMSYSERR_NOTSUPPORTED;
            }
            src.n_block_align as u32
        }
        (WAVE_FORMAT_PCM, WAVE_FORMAT_IMA_ADPCM) => {
            if src.w_bits_per_sample != 16 {
                return MMSYSERR_NOTSUPPORTED;
            }
            let spb = read_ima_spb(inst.pwfx_dst, &dst) as u32;
            if spb == 0 || ((spb - 1) & 3) != 0 {
                return MMSYSERR_NOTSUPPORTED;
            }
            if (((spb - 1) / 2) + 4) * (dst.n_channels as u32) < dst.n_block_align as u32 {
                return MMSYSERR_NOTSUPPORTED;
            }
            spb * src.n_block_align as u32
        }
        _ => return MMSYSERR_NOTSUPPORTED,
    };

    MsAcmStreamBridge::open(adsi, min_src_block)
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

    match ss.fdw_size & ACM_STREAMSIZEF_QUERYMASK {
        ACM_STREAMSIZEF_DESTINATION => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst.w_format_tag == WAVE_FORMAT_IMA_ADPCM {
                let dst_ba = dst.n_block_align as u64;
                let spb = read_ima_spb(inst.pwfx_dst, &dst) as u64;
                if dst_ba == 0 || spb == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let nblocks = (ss.cb_dst_length as u64) / dst_ba;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                ss.cb_src_length = nblocks
                    .saturating_mul(src.n_block_align as u64)
                    .saturating_mul(spb)
                    .min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_IMA_ADPCM
                && dst.w_format_tag == WAVE_FORMAT_PCM
            {
                let spb = read_ima_spb(inst.pwfx_src, &src) as u64;
                let pcm_blk = (dst.n_block_align as u64).saturating_mul(spb);
                if pcm_blk == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let nblocks = (ss.cb_dst_length as u64) / pcm_blk;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                ss.cb_src_length = nblocks
                    .saturating_mul(src.n_block_align as u64)
                    .min(u32::MAX as u64) as u32;
            } else {
                return MMSYSERR_NOTSUPPORTED;
            }
        }
        ACM_STREAMSIZEF_SOURCE => {
            if src.w_format_tag == WAVE_FORMAT_PCM && dst.w_format_tag == WAVE_FORMAT_IMA_ADPCM {
                let spb = read_ima_spb(inst.pwfx_dst, &dst) as u64;
                let pcm_blk = (src.n_block_align as u64).saturating_mul(spb);
                if pcm_blk == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mut nblocks = (ss.cb_src_length as u64) / pcm_blk;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                if (ss.cb_src_length as u64) % pcm_blk != 0 {
                    nblocks = nblocks.saturating_add(1);
                }
                ss.cb_dst_length = nblocks
                    .saturating_mul(dst.n_block_align as u64)
                    .min(u32::MAX as u64) as u32;
            } else if src.w_format_tag == WAVE_FORMAT_IMA_ADPCM
                && dst.w_format_tag == WAVE_FORMAT_PCM
            {
                let src_ba = src.n_block_align as u64;
                let spb = read_ima_spb(inst.pwfx_src, &src) as u64;
                if src_ba == 0 || spb == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                let mut nblocks = (ss.cb_src_length as u64) / src_ba;
                if nblocks == 0 {
                    return ACMERR_NOTPOSSIBLE;
                }
                if (ss.cb_src_length as u64) % src_ba != 0 {
                    nblocks = nblocks.saturating_add(1);
                }
                ss.cb_dst_length = nblocks
                    .saturating_mul(dst.n_block_align as u64)
                    .saturating_mul(spb)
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

/// Exported ACM driver entry point (`imaadp32.acm!DriverProc`).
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
            MM_MSFT_ACM_IMAADPCM,
            0x0332_0000,
            0x0400_0000,
            2,
            "Microsoft IMA ADPCM",
            "Microsoft IMA ADPCM CODEC",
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
    use acm_drv::{
        DRVCNF_RESTART, DRV_CLOSE, DRV_ENABLE, DRV_INSTALL, DRV_LOAD, DRV_OPEN,
        DRV_QUERYCONFIGURE, DRV_REMOVE,
    };
    use crate::misc::msacm32::ACM_STREAMCONVERTF_START;

    #[test]
    fn lifecycle_and_driver_details() {
        unsafe {
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_LOAD, 0, 0), 1);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_ENABLE, 0, 0), 1);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0), 1);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_QUERYCONFIGURE, 0, 0), 1);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_INSTALL, 0, 0), DRVCNF_RESTART);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_REMOVE, 0, 0), DRVCNF_RESTART);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);

            let mut det: AcmDriverDetailsW = std::mem::zeroed();
            det.cb_struct = std::mem::size_of::<AcmDriverDetailsW>() as u32;
            let res = DriverProc(
                0,
                ptr::null_mut(),
                ACMDM_DRIVER_DETAILS,
                (&mut det as *mut AcmDriverDetailsW) as LONG_PTR,
                0,
            );
            assert_eq!(res, MMSYSERR_NOERROR as LONG_PTR);
            let w_pid = det.w_pid;
            let c_tags = det.c_format_tags;
            assert_eq!(w_pid, MM_MSFT_ACM_IMAADPCM);
            assert_eq!(c_tags, 2);

            // Null pointer check
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ACMDM_DRIVER_DETAILS, 0, 0),
                MMSYSERR_INVALPARAM as LONG_PTR
            );
        }
    }

    #[test]
    fn format_tags_details_and_suggest() {
        unsafe {
            let mut ftd: AcmFormatTagDetailsW = std::mem::zeroed();
            ftd.cb_struct = std::mem::size_of::<AcmFormatTagDetailsW>() as u32;
            ftd.dw_format_tag = WAVE_FORMAT_UNKNOWN as u32;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_FORMATTAG_DETAILS,
                    (&mut ftd as *mut AcmFormatTagDetailsW) as LONG_PTR,
                    ACM_FORMATTAGDETAILSF_LARGESTSIZE as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let tag = ftd.dw_format_tag;
            let cb = ftd.cb_format_size;
            assert_eq!(tag, WAVE_FORMAT_IMA_ADPCM as u32);
            assert_eq!(cb, IMA_WFX_SIZE);

            let mut ima_wfx: ImaAdpcmWaveFormat = std::mem::zeroed();
            let mut afd: AcmFormatDetailsW = std::mem::zeroed();
            afd.cb_struct = std::mem::size_of::<AcmFormatDetailsW>() as u32;
            afd.dw_format_tag = WAVE_FORMAT_IMA_ADPCM as u32;
            afd.dw_format_index = 4; // mono 22050 Hz
            afd.pwfx = &mut ima_wfx.wfx as *mut WaveFormatExPacked;
            afd.cbwfx = IMA_WFX_SIZE;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_FORMAT_DETAILS,
                    (&mut afd as *mut AcmFormatDetailsW) as LONG_PTR,
                    ACM_FORMATDETAILSF_INDEX as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let sr = ima_wfx.wfx.n_samples_per_sec;
            let spb = ima_wfx.w_samples_per_block;
            assert_eq!(sr, 22050);
            assert_eq!(spb, 1017);

            // Suggest PCM from IMA ADPCM
            let mut pcm_wfx: WaveFormatExPacked = std::mem::zeroed();
            let mut suggest = AcmDrvFormatSuggest {
                cb_struct: std::mem::size_of::<AcmDrvFormatSuggest>() as u32,
                fdw_suggest: 0,
                pwfx_src: &mut ima_wfx.wfx,
                cbwfx_src: IMA_WFX_SIZE,
                pwfx_dst: &mut pcm_wfx,
                cbwfx_dst: PCM_WFX_SIZE,
            };
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_FORMAT_SUGGEST,
                    (&mut suggest as *mut AcmDrvFormatSuggest) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let dst_tag = pcm_wfx.w_format_tag;
            let dst_bits = pcm_wfx.w_bits_per_sample;
            let dst_sr = pcm_wfx.n_samples_per_sec;
            assert_eq!(dst_tag, WAVE_FORMAT_PCM);
            assert_eq!(dst_bits, 16);
            assert_eq!(dst_sr, 22050);
        }
    }

    #[test]
    fn roundtrip_encode_and_decode_stream() {
        unsafe {
            let mut ima_wfx = build_ima_wfx(1, 11025, 0);
            let spb = ima_wfx.w_samples_per_block as usize;
            let ba = ima_wfx.wfx.n_block_align as usize;
            let mut pcm_wfx = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: 11025,
                n_avg_bytes_per_sec: 22050,
                n_block_align: 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            };

            // Generate a smooth ramp PCM block
            let mut src_pcm = vec![0u8; spb * 2];
            for i in 0..spb {
                let s = (((i as i32 * 40) % 16000) - 8000) as i16;
                src_pcm[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
            }

            // 1. Open PCM -> IMA ADPCM stream
            let mut enc_inst = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut pcm_wfx,
                pwfx_dst: &mut ima_wfx.wfx,
                pwfltr: ptr::null_mut(),
                dw_callback: 0,
                dw_instance: 0,
                fdw_open: 0,
                fdw_driver: 0,
                dw_driver: 0,
                has: ptr::null_mut(),
            };
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_OPEN,
                    (&mut enc_inst as *mut AcmDrvStreamInstance) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // Check ACMDM_STREAM_SIZE
            let mut ss = AcmDrvStreamSize {
                cb_struct: std::mem::size_of::<AcmDrvStreamSize>() as u32,
                fdw_size: ACM_STREAMSIZEF_SOURCE,
                cb_src_length: src_pcm.len() as u32,
                cb_dst_length: 0,
            };
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_SIZE,
                    (&enc_inst as *const AcmDrvStreamInstance) as LONG_PTR,
                    (&mut ss as *mut AcmDrvStreamSize) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            assert_eq!(ss.cb_dst_length as usize, ba);

            let mut encoded = vec![0u8; ba];
            let mut enc_hdr: AcmStreamHeader = std::mem::zeroed();
            enc_hdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            enc_hdr.pb_src = src_pcm.as_mut_ptr();
            enc_hdr.cb_src_length = src_pcm.len() as u32;
            enc_hdr.pb_dst = encoded.as_mut_ptr();
            enc_hdr.cb_dst_length = encoded.len() as u32;
            enc_hdr.fdw_convert = ACM_STREAMCONVERTF_START;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&enc_inst as *const AcmDrvStreamInstance) as LONG_PTR,
                    (&mut enc_hdr as *mut AcmStreamHeader) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let enc_src_used = enc_hdr.cb_src_length_used;
            let enc_dst_used = enc_hdr.cb_dst_length_used;
            assert_eq!(enc_src_used as usize, src_pcm.len());
            assert_eq!(enc_dst_used as usize, ba);

            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CLOSE,
                    (&mut enc_inst as *mut AcmDrvStreamInstance) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );

            // 2. Open IMA ADPCM -> PCM stream and decode back
            let mut dec_inst = AcmDrvStreamInstance {
                cb_struct: std::mem::size_of::<AcmDrvStreamInstance>() as u32,
                pwfx_src: &mut ima_wfx.wfx,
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
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_OPEN,
                    (&mut dec_inst as *mut AcmDrvStreamInstance) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );

            let mut decoded = vec![0u8; spb * 2];
            let mut dec_hdr: AcmStreamHeader = std::mem::zeroed();
            dec_hdr.cb_struct = std::mem::size_of::<AcmStreamHeader>() as u32;
            dec_hdr.pb_src = encoded.as_mut_ptr();
            dec_hdr.cb_src_length = encoded.len() as u32;
            dec_hdr.pb_dst = decoded.as_mut_ptr();
            dec_hdr.cb_dst_length = decoded.len() as u32;
            dec_hdr.fdw_convert = ACM_STREAMCONVERTF_START;
            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CONVERT,
                    (&dec_inst as *const AcmDrvStreamInstance) as LONG_PTR,
                    (&mut dec_hdr as *mut AcmStreamHeader) as LONG_PTR,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
            let dec_dst_used = dec_hdr.cb_dst_length_used;
            assert_eq!(dec_dst_used as usize, spb * 2);

            // First sample is stored verbatim in the IMA header
            let first_in = i16::from_le_bytes([src_pcm[0], src_pcm[1]]);
            let first_out = i16::from_le_bytes([decoded[0], decoded[1]]);
            assert_eq!(first_in, first_out);

            assert_eq!(
                DriverProc(
                    0,
                    ptr::null_mut(),
                    ACMDM_STREAM_CLOSE,
                    (&mut dec_inst as *mut AcmDrvStreamInstance) as LONG_PTR,
                    0,
                ),
                MMSYSERR_NOERROR as LONG_PTR
            );
        }
    }
}
