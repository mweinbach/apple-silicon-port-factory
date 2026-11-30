// Ported from Wine 11.23 dlls/msacm32/, dlls/imaadp32.acm/, dlls/msadp32.acm/,
// and dlls/msg711.acm/ (LGPL-2.1-or-later)

//! `msacm32.dll`: Microsoft Audio Compression Manager (ACM) 32/64-bit runtime.
//!
//! Provides 4 built-in ACM drivers with real audio conversion kernels:
//! - `MS-PCM` (`WAVE_FORMAT_PCM` 8/16/24/32-bit & `WAVE_FORMAT_IEEE_FLOAT` 32-bit):
//!   bit-depth conversion, mono <-> stereo mixing, and linear-interpolated resampling.
//! - `Microsoft CCITT G.711` (`WAVE_FORMAT_ALAW`, `WAVE_FORMAT_MULAW`):
//!   ITU-T G.711 A-law and u-law decode/encode and direct A-law <-> u-law transcoding.
//! - `Microsoft IMA ADPCM` (`WAVE_FORMAT_IMA_ADPCM`):
//!   4-bit mono and stereo interleaved block decode & encode.
//! - `MS-ADPCM` (`WAVE_FORMAT_ADPCM`):
//!   4-bit mono and stereo block decode with standard or stream-supplied predictor coefficients.

mod codecs;

use codecs::{
    convert_g711, convert_ima_adpcm, convert_ms_adpcm, convert_pcm, ima_default_samples_per_block,
    msadpcm_default_samples_per_block, AcmFormatDesc, StreamCodec, MSADPCM_DEFAULT_COEFS,
    WAVE_FORMAT_ADPCM, WAVE_FORMAT_ALAW, WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_IMA_ADPCM,
    WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM, WAVE_FORMAT_UNKNOWN,
};
use crate::strings::{rd, wr};
use crate::types::{DWORD, DWORD_PTR, HANDLE, HINSTANCE, HWND, LONG_PTR, UINT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "acmDriverAddA"),
    (2, "acmDriverAddW"),
    (3, "acmDriverClose"),
    (4, "acmDriverDetailsA"),
    (5, "acmDriverDetailsW"),
    (6, "acmDriverEnum"),
    (7, "acmDriverID"),
    (8, "acmDriverMessage"),
    (9, "acmDriverOpen"),
    (10, "acmDriverPriority"),
    (11, "acmDriverRemove"),
    (12, "acmFilterChooseA"),
    (13, "acmFilterChooseW"),
    (14, "acmFilterDetailsA"),
    (15, "acmFilterDetailsW"),
    (16, "acmFilterEnumA"),
    (17, "acmFilterEnumW"),
    (18, "acmFilterTagDetailsA"),
    (19, "acmFilterTagDetailsW"),
    (20, "acmFilterTagEnumA"),
    (21, "acmFilterTagEnumW"),
    (22, "acmFormatChooseA"),
    (23, "acmFormatChooseW"),
    (24, "acmFormatDetailsA"),
    (25, "acmFormatDetailsW"),
    (26, "acmFormatEnumA"),
    (27, "acmFormatEnumW"),
    (28, "acmFormatSuggest"),
    (29, "acmFormatTagDetailsA"),
    (30, "acmFormatTagDetailsW"),
    (31, "acmFormatTagEnumA"),
    (32, "acmFormatTagEnumW"),
    (33, "acmGetVersion"),
    (34, "acmMetrics"),
    (35, "acmStreamClose"),
    (36, "acmStreamConvert"),
    (37, "acmStreamMessage"),
    (38, "acmStreamOpen"),
    (39, "acmStreamPrepareHeader"),
    (40, "acmStreamReset"),
    (41, "acmStreamSize"),
    (42, "acmStreamUnprepareHeader"),
];

// ============================================================================
// Constants & Win64 Packed Structures (msacm.h / msacmdrv.h / mmreg.h)
// ============================================================================

pub type MMRESULT = u32;
pub type HACMDRIVERID = HANDLE;
pub type HACMDRIVER = HANDLE;
pub type HACMSTREAM = HANDLE;
pub type HACMOBJ = HANDLE;

pub const MMSYSERR_NOERROR: MMRESULT = 0;
pub const MMSYSERR_ERROR: MMRESULT = 1;
pub const MMSYSERR_INVALHANDLE: MMRESULT = 5;
pub const MMSYSERR_NODRIVER: MMRESULT = 6;
pub const MMSYSERR_NOMEM: MMRESULT = 7;
pub const MMSYSERR_NOTSUPPORTED: MMRESULT = 8;
pub const MMSYSERR_INVALFLAG: MMRESULT = 10;
pub const MMSYSERR_INVALPARAM: MMRESULT = 11;

pub const ACMERR_BASE: MMRESULT = 512;
pub const ACMERR_NOTPOSSIBLE: MMRESULT = ACMERR_BASE;
pub const ACMERR_BUSY: MMRESULT = ACMERR_BASE + 1;
pub const ACMERR_UNPREPARED: MMRESULT = ACMERR_BASE + 2;
pub const ACMERR_CANCELED: MMRESULT = ACMERR_BASE + 3;

const ACM_VERSION_NT: u32 = 0x0400_0565; // 4.0.1381 (Windows NT)

const MM_MICROSOFT: u16 = 0x0001;
const MM_MSFT_ACM_MSADPCM: u16 = 0x0021;
const MM_MSFT_ACM_IMAADPCM: u16 = 0x0022;
const MM_MSFT_ACM_G711: u16 = 0x0025;
const MM_MSFT_ACM_PCM: u16 = 0x0026;

const ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC: u32 = u32::from_le_bytes(*b"audc");
const ACMDRIVERDETAILS_FCCCOMP_UNDEFINED: u32 = 0;

pub const ACMDRIVERDETAILS_SUPPORTF_CODEC: u32 = 0x0000_0001;
pub const ACMDRIVERDETAILS_SUPPORTF_CONVERTER: u32 = 0x0000_0002;
pub const ACMDRIVERDETAILS_SUPPORTF_FILTER: u32 = 0x0000_0004;
pub const ACMDRIVERDETAILS_SUPPORTF_HARDWARE: u32 = 0x0000_0008;
pub const ACMDRIVERDETAILS_SUPPORTF_LOCAL: u32 = 0x4000_0000;
pub const ACMDRIVERDETAILS_SUPPORTF_DISABLED: u32 = 0x8000_0000;

pub const ACM_DRIVERENUMF_NOLOCAL: u32 = 0x4000_0000;
pub const ACM_DRIVERENUMF_DISABLED: u32 = 0x8000_0000;

pub const ACM_DRIVERADDF_NAME: u32 = 0x0000_0001;
pub const ACM_DRIVERADDF_FUNCTION: u32 = 0x0000_0003;
pub const ACM_DRIVERADDF_NOTIFYHWND: u32 = 0x0000_0004;
pub const ACM_DRIVERADDF_TYPEMASK: u32 = 0x0000_0007;
pub const ACM_DRIVERADDF_GLOBAL: u32 = 0x0000_0008;

pub const ACM_DRIVERPRIORITYF_ENABLE: u32 = 0x0000_0001;
pub const ACM_DRIVERPRIORITYF_DISABLE: u32 = 0x0000_0002;
pub const ACM_DRIVERPRIORITYF_BEGIN: u32 = 0x0001_0000;
pub const ACM_DRIVERPRIORITYF_END: u32 = 0x0002_0000;

pub const ACM_METRIC_COUNT_DRIVERS: u32 = 1;
pub const ACM_METRIC_COUNT_CODECS: u32 = 2;
pub const ACM_METRIC_COUNT_CONVERTERS: u32 = 3;
pub const ACM_METRIC_COUNT_FILTERS: u32 = 4;
pub const ACM_METRIC_COUNT_DISABLED: u32 = 5;
pub const ACM_METRIC_COUNT_HARDWARE: u32 = 6;
pub const ACM_METRIC_COUNT_LOCAL_DRIVERS: u32 = 20;
pub const ACM_METRIC_COUNT_LOCAL_CODECS: u32 = 21;
pub const ACM_METRIC_COUNT_LOCAL_CONVERTERS: u32 = 22;
pub const ACM_METRIC_COUNT_LOCAL_FILTERS: u32 = 23;
pub const ACM_METRIC_COUNT_LOCAL_DISABLED: u32 = 24;
pub const ACM_METRIC_MAX_SIZE_FORMAT: u32 = 50;
pub const ACM_METRIC_MAX_SIZE_FILTER: u32 = 51;
pub const ACM_METRIC_DRIVER_SUPPORT: u32 = 100;
pub const ACM_METRIC_DRIVER_PRIORITY: u32 = 101;

pub const ACM_FORMATTAGDETAILSF_INDEX: u32 = 0x0000_0000;
pub const ACM_FORMATTAGDETAILSF_FORMATTAG: u32 = 0x0000_0001;
pub const ACM_FORMATTAGDETAILSF_LARGESTSIZE: u32 = 0x0000_0002;

pub const ACM_FORMATDETAILSF_INDEX: u32 = 0x0000_0000;
pub const ACM_FORMATDETAILSF_FORMAT: u32 = 0x0000_0001;

pub const ACM_FORMATENUMF_WFORMATTAG: u32 = 0x0001_0000;
pub const ACM_FORMATENUMF_NCHANNELS: u32 = 0x0002_0000;
pub const ACM_FORMATENUMF_NSAMPLESPERSEC: u32 = 0x0004_0000;
pub const ACM_FORMATENUMF_WBITSPERSAMPLE: u32 = 0x0008_0000;
pub const ACM_FORMATENUMF_CONVERT: u32 = 0x0010_0000;
pub const ACM_FORMATENUMF_SUGGEST: u32 = 0x0020_0000;
pub const ACM_FORMATENUMF_HARDWARE: u32 = 0x0040_0000;
pub const ACM_FORMATENUMF_INPUT: u32 = 0x0080_0000;
pub const ACM_FORMATENUMF_OUTPUT: u32 = 0x0100_0000;

pub const ACM_FORMATSUGGESTF_WFORMATTAG: u32 = 0x0001_0000;
pub const ACM_FORMATSUGGESTF_NCHANNELS: u32 = 0x0002_0000;
pub const ACM_FORMATSUGGESTF_NSAMPLESPERSEC: u32 = 0x0004_0000;
pub const ACM_FORMATSUGGESTF_WBITSPERSAMPLE: u32 = 0x0008_0000;

pub const ACM_STREAMOPENF_QUERY: u32 = 0x0000_0001;
pub const ACM_STREAMOPENF_ASYNC: u32 = 0x0000_0002;
pub const ACM_STREAMOPENF_NONREALTIME: u32 = 0x0000_0004;

pub const ACM_STREAMSIZEF_SOURCE: u32 = 0x0000_0000;
pub const ACM_STREAMSIZEF_DESTINATION: u32 = 0x0000_0001;
pub const ACM_STREAMSIZEF_QUERYMASK: u32 = 0x0000_000F;

pub const ACM_STREAMCONVERTF_BLOCKALIGN: u32 = 0x0000_0004;
pub const ACM_STREAMCONVERTF_START: u32 = 0x0000_0010;
pub const ACM_STREAMCONVERTF_END: u32 = 0x0000_0020;

pub const ACMSTREAMHEADER_STATUSF_DONE: u32 = 0x0001_0000;
pub const ACMSTREAMHEADER_STATUSF_PREPARED: u32 = 0x0002_0000;
pub const ACMSTREAMHEADER_STATUSF_INQUEUE: u32 = 0x0010_0000;

pub const ACMDRIVERDETAILS_SHORTNAME_CHARS: usize = 32;
pub const ACMDRIVERDETAILS_LONGNAME_CHARS: usize = 128;
pub const ACMDRIVERDETAILS_COPYRIGHT_CHARS: usize = 80;
pub const ACMDRIVERDETAILS_LICENSING_CHARS: usize = 128;
pub const ACMDRIVERDETAILS_FEATURES_CHARS: usize = 512;
pub const ACMFORMATTAGDETAILS_FORMATTAG_CHARS: usize = 48;
pub const ACMFORMATDETAILS_FORMAT_CHARS: usize = 128;
pub const ACMFILTERTAGDETAILS_FILTERTAG_CHARS: usize = 48;
pub const ACMFILTERDETAILS_FILTER_CHARS: usize = 128;

const PCM_WFX_SIZE: u32 = 16; // sizeof(PCMWAVEFORMAT)
const WFX_SIZE: u32 = 18; // sizeof(WAVEFORMATEX)
const IMA_WFX_SIZE: u32 = 20; // sizeof(IMAADPCMWAVEFORMAT)
const MSADPCM_WFX_SIZE: u32 = 50; // sizeof(WAVEFORMATEX) + 2 + 2 + 7 * 4

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct WaveFormatExPacked {
    pub w_format_tag: u16,
    pub n_channels: u16,
    pub n_samples_per_sec: u32,
    pub n_avg_bytes_per_sec: u32,
    pub n_block_align: u16,
    pub w_bits_per_sample: u16,
    pub cb_size: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct PcmWaveFormatPacked {
    pub w_format_tag: u16,
    pub n_channels: u16,
    pub n_samples_per_sec: u32,
    pub n_avg_bytes_per_sec: u32,
    pub n_block_align: u16,
    pub w_bits_per_sample: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AdpcmCoefSet {
    pub i_coef1: i16,
    pub i_coef2: i16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ImaAdpcmWaveFormat {
    pub wfx: WaveFormatExPacked,
    pub w_samples_per_block: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct MsAdpcmWaveFormat {
    pub wfx: WaveFormatExPacked,
    pub w_samples_per_block: u16,
    pub w_num_coef: u16,
    pub a_coef: [AdpcmCoefSet; 7],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmDriverDetailsA {
    pub cb_struct: u32,
    pub fcc_type: u32,
    pub fcc_comp: u32,
    pub w_mid: u16,
    pub w_pid: u16,
    pub vdw_acm: u32,
    pub vdw_driver: u32,
    pub fdw_support: u32,
    pub c_format_tags: u32,
    pub c_filter_tags: u32,
    pub hicon: HANDLE,
    pub sz_short_name: [u8; ACMDRIVERDETAILS_SHORTNAME_CHARS],
    pub sz_long_name: [u8; ACMDRIVERDETAILS_LONGNAME_CHARS],
    pub sz_copyright: [u8; ACMDRIVERDETAILS_COPYRIGHT_CHARS],
    pub sz_licensing: [u8; ACMDRIVERDETAILS_LICENSING_CHARS],
    pub sz_features: [u8; ACMDRIVERDETAILS_FEATURES_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmDriverDetailsW {
    pub cb_struct: u32,
    pub fcc_type: u32,
    pub fcc_comp: u32,
    pub w_mid: u16,
    pub w_pid: u16,
    pub vdw_acm: u32,
    pub vdw_driver: u32,
    pub fdw_support: u32,
    pub c_format_tags: u32,
    pub c_filter_tags: u32,
    pub hicon: HANDLE,
    pub sz_short_name: [u16; ACMDRIVERDETAILS_SHORTNAME_CHARS],
    pub sz_long_name: [u16; ACMDRIVERDETAILS_LONGNAME_CHARS],
    pub sz_copyright: [u16; ACMDRIVERDETAILS_COPYRIGHT_CHARS],
    pub sz_licensing: [u16; ACMDRIVERDETAILS_LICENSING_CHARS],
    pub sz_features: [u16; ACMDRIVERDETAILS_FEATURES_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFormatTagDetailsA {
    pub cb_struct: u32,
    pub dw_format_tag_index: u32,
    pub dw_format_tag: u32,
    pub cb_format_size: u32,
    pub fdw_support: u32,
    pub c_standard_formats: u32,
    pub sz_format_tag: [u8; ACMFORMATTAGDETAILS_FORMATTAG_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFormatTagDetailsW {
    pub cb_struct: u32,
    pub dw_format_tag_index: u32,
    pub dw_format_tag: u32,
    pub cb_format_size: u32,
    pub fdw_support: u32,
    pub c_standard_formats: u32,
    pub sz_format_tag: [u16; ACMFORMATTAGDETAILS_FORMATTAG_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFormatDetailsA {
    pub cb_struct: u32,
    pub dw_format_index: u32,
    pub dw_format_tag: u32,
    pub fdw_support: u32,
    pub pwfx: *mut WaveFormatExPacked,
    pub cbwfx: u32,
    pub sz_format: [u8; ACMFORMATDETAILS_FORMAT_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFormatDetailsW {
    pub cb_struct: u32,
    pub dw_format_index: u32,
    pub dw_format_tag: u32,
    pub fdw_support: u32,
    pub pwfx: *mut WaveFormatExPacked,
    pub cbwfx: u32,
    pub sz_format: [u16; ACMFORMATDETAILS_FORMAT_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFilterTagDetailsA {
    pub cb_struct: u32,
    pub dw_filter_tag_index: u32,
    pub dw_filter_tag: u32,
    pub cb_filter_size: u32,
    pub fdw_support: u32,
    pub c_standard_filters: u32,
    pub sz_filter_tag: [u8; ACMFILTERTAGDETAILS_FILTERTAG_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFilterTagDetailsW {
    pub cb_struct: u32,
    pub dw_filter_tag_index: u32,
    pub dw_filter_tag: u32,
    pub cb_filter_size: u32,
    pub fdw_support: u32,
    pub c_standard_filters: u32,
    pub sz_filter_tag: [u16; ACMFILTERTAGDETAILS_FILTERTAG_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFilterDetailsA {
    pub cb_struct: u32,
    pub dw_filter_index: u32,
    pub dw_filter_tag: u32,
    pub fdw_support: u32,
    pub pwfltr: *mut c_void,
    pub cbwfltr: u32,
    pub sz_filter: [u8; ACMFILTERDETAILS_FILTER_CHARS],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmFilterDetailsW {
    pub cb_struct: u32,
    pub dw_filter_index: u32,
    pub dw_filter_tag: u32,
    pub fdw_support: u32,
    pub pwfltr: *mut c_void,
    pub cbwfltr: u32,
    pub sz_filter: [u16; ACMFILTERDETAILS_FILTER_CHARS],
}

/// Public `ACMSTREAMHEADER` / internal `ACMDRVSTREAMHEADER` overlay (`msacm.h` / `msacmdrv.h`,
/// `#pragma pack(push, 1)` on x64 -> 124 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct AcmStreamHeader {
    pub cb_struct: u32,
    pub fdw_status: u32,
    pub dw_user: DWORD_PTR,
    pub pb_src: *mut u8,
    pub cb_src_length: u32,
    pub cb_src_length_used: u32,
    pub dw_src_user: DWORD_PTR,
    pub pb_dst: *mut u8,
    pub cb_dst_length: u32,
    pub cb_dst_length_used: u32,
    pub dw_dst_user: DWORD_PTR,
    // Internal ACMDRVSTREAMHEADER overlay matching dwReservedDriver[15] (60 bytes on x64):
    pub fdw_convert: u32,
    pub padsh_next: usize,
    pub fdw_driver: u32,
    pub dw_driver: usize,
    pub fdw_prepared: u32,
    pub dw_prepared: usize,
    pub pb_prepared_src: usize,
    pub cb_prepared_src_length: u32,
    pub pb_prepared_dst: usize,
    pub cb_prepared_dst_length: u32,
}

const _: () = assert!(std::mem::size_of::<PcmWaveFormatPacked>() == 16);
const _: () = assert!(std::mem::size_of::<WaveFormatExPacked>() == 18);
const _: () = assert!(std::mem::size_of::<ImaAdpcmWaveFormat>() == 20);
const _: () = assert!(std::mem::size_of::<MsAdpcmWaveFormat>() == 50);
const _: () = assert!(std::mem::size_of::<AcmDriverDetailsA>() == 924);
const _: () = assert!(std::mem::size_of::<AcmDriverDetailsW>() == 1804);
const _: () = assert!(std::mem::size_of::<AcmFormatTagDetailsA>() == 72);
const _: () = assert!(std::mem::size_of::<AcmFormatTagDetailsW>() == 120);
const _: () = assert!(std::mem::size_of::<AcmFormatDetailsA>() == 156);
const _: () = assert!(std::mem::size_of::<AcmFormatDetailsW>() == 284);
const _: () = assert!(std::mem::size_of::<AcmStreamHeader>() == 124);

// ============================================================================
// String Packing Helpers
// ============================================================================

fn write_ansi_fixed<const N: usize>(dst: &mut [u8; N], s: &str) {
    dst.fill(0);
    let bytes = s.as_bytes();
    let n = bytes.len().min(N.saturating_sub(1));
    dst[..n].copy_from_slice(&bytes[..n]);
}

fn make_wide_fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut dst = [0u16; N];
    for (slot, ch) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = ch;
    }
    dst
}

fn wide_fixed_to_string<const N: usize>(arr: [u16; N]) -> String {
    let end = arr.iter().position(|&c| c == 0).unwrap_or(N);
    String::from_utf16_lossy(&arr[..end])
}

fn format_description_str(sample_rate: u32, bits: u16, channels: u16) -> String {
    let ch_str = match channels {
        1 => "Mono",
        2 => "Stereo",
        _ => "Multi",
    };
    if bits > 0 {
        format!("{sample_rate} Hz; {bits} bits; {ch_str}")
    } else {
        format!("{sample_rate} Hz; {ch_str}")
    }
}

// ============================================================================
// Standard Format Tables & Builtin Driver Definitions
// ============================================================================

#[derive(Clone, Copy)]
struct StdFmt {
    channels: u16,
    bits: u16,
    rate: u32,
}

const PCM_STD_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 8, rate: 8000 },
    StdFmt { channels: 2, bits: 8, rate: 8000 },
    StdFmt { channels: 1, bits: 16, rate: 8000 },
    StdFmt { channels: 2, bits: 16, rate: 8000 },
    StdFmt { channels: 1, bits: 24, rate: 8000 },
    StdFmt { channels: 2, bits: 24, rate: 8000 },
    StdFmt { channels: 1, bits: 8, rate: 11025 },
    StdFmt { channels: 2, bits: 8, rate: 11025 },
    StdFmt { channels: 1, bits: 16, rate: 11025 },
    StdFmt { channels: 2, bits: 16, rate: 11025 },
    StdFmt { channels: 1, bits: 24, rate: 11025 },
    StdFmt { channels: 2, bits: 24, rate: 11025 },
    StdFmt { channels: 1, bits: 8, rate: 22050 },
    StdFmt { channels: 2, bits: 8, rate: 22050 },
    StdFmt { channels: 1, bits: 16, rate: 22050 },
    StdFmt { channels: 2, bits: 16, rate: 22050 },
    StdFmt { channels: 1, bits: 24, rate: 22050 },
    StdFmt { channels: 2, bits: 24, rate: 22050 },
    StdFmt { channels: 1, bits: 8, rate: 44100 },
    StdFmt { channels: 2, bits: 8, rate: 44100 },
    StdFmt { channels: 1, bits: 16, rate: 44100 },
    StdFmt { channels: 2, bits: 16, rate: 44100 },
    StdFmt { channels: 1, bits: 24, rate: 44100 },
    StdFmt { channels: 2, bits: 24, rate: 44100 },
    StdFmt { channels: 1, bits: 8, rate: 48000 },
    StdFmt { channels: 2, bits: 8, rate: 48000 },
    StdFmt { channels: 1, bits: 16, rate: 48000 },
    StdFmt { channels: 2, bits: 16, rate: 48000 },
    StdFmt { channels: 1, bits: 24, rate: 48000 },
    StdFmt { channels: 2, bits: 24, rate: 48000 },
    StdFmt { channels: 1, bits: 8, rate: 96000 },
    StdFmt { channels: 2, bits: 8, rate: 96000 },
    StdFmt { channels: 1, bits: 16, rate: 96000 },
    StdFmt { channels: 2, bits: 16, rate: 96000 },
    StdFmt { channels: 1, bits: 24, rate: 96000 },
    StdFmt { channels: 2, bits: 24, rate: 96000 },
];

const G711_PCM_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 16, rate: 8000 },
    StdFmt { channels: 2, bits: 16, rate: 8000 },
    StdFmt { channels: 1, bits: 16, rate: 11025 },
    StdFmt { channels: 2, bits: 16, rate: 11025 },
    StdFmt { channels: 1, bits: 16, rate: 22050 },
    StdFmt { channels: 2, bits: 16, rate: 22050 },
    StdFmt { channels: 1, bits: 16, rate: 44100 },
    StdFmt { channels: 2, bits: 16, rate: 44100 },
];

const G711_LAW_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 8, rate: 8000 },
    StdFmt { channels: 2, bits: 8, rate: 8000 },
    StdFmt { channels: 1, bits: 8, rate: 11025 },
    StdFmt { channels: 2, bits: 8, rate: 11025 },
    StdFmt { channels: 1, bits: 8, rate: 22050 },
    StdFmt { channels: 2, bits: 8, rate: 22050 },
    StdFmt { channels: 1, bits: 8, rate: 44100 },
    StdFmt { channels: 2, bits: 8, rate: 44100 },
];

const ADPCM_PCM_FORMATS: &[StdFmt] = &[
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

const ADPCM_4BIT_FORMATS: &[StdFmt] = &[
    StdFmt { channels: 1, bits: 4, rate: 8000 },
    StdFmt { channels: 2, bits: 4, rate: 8000 },
    StdFmt { channels: 1, bits: 4, rate: 11025 },
    StdFmt { channels: 2, bits: 4, rate: 11025 },
    StdFmt { channels: 1, bits: 4, rate: 22050 },
    StdFmt { channels: 2, bits: 4, rate: 22050 },
    StdFmt { channels: 1, bits: 4, rate: 44100 },
    StdFmt { channels: 2, bits: 4, rate: 44100 },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DriverKind {
    Pcm,
    G711,
    ImaAdpcm,
    MsAdpcm,
    Local { proc_addr: usize },
}

#[derive(Clone, Copy)]
struct FormatTagInfo {
    tag: u16,
    name: &'static str,
    cb_format_size: u32,
    std_formats: &'static [StdFmt],
}

#[derive(Clone)]
struct DriverEntry {
    id: usize,
    kind: DriverKind,
    w_mid: u16,
    w_pid: u16,
    vdw_acm: u32,
    vdw_driver: u32,
    fdw_support: u32,
    short_name: &'static str,
    long_name: &'static str,
    tags: Vec<FormatTagInfo>,
}

impl DriverEntry {
    fn max_format_size(&self) -> u32 {
        self.tags.iter().map(|t| t.cb_format_size).max().unwrap_or(0)
    }

    fn supports_tag(&self, tag: u16) -> bool {
        self.tags.iter().any(|t| t.tag == tag)
    }

    fn tag_by_value(&self, tag: u16) -> Option<(usize, &FormatTagInfo)> {
        self.tags.iter().enumerate().find(|(_, t)| t.tag == tag)
    }

    fn largest_tag(&self, filter_tag: u16) -> Option<(usize, &FormatTagInfo)> {
        if filter_tag != WAVE_FORMAT_UNKNOWN {
            return self.tag_by_value(filter_tag);
        }
        self.tags
            .iter()
            .enumerate()
            .max_by_key(|(_, t)| t.cb_format_size)
    }

    fn to_details_w(&self) -> AcmDriverDetailsW {
        let mut d = AcmDriverDetailsW {
            cb_struct: std::mem::size_of::<AcmDriverDetailsW>() as u32,
            fcc_type: ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC,
            fcc_comp: ACMDRIVERDETAILS_FCCCOMP_UNDEFINED,
            w_mid: self.w_mid,
            w_pid: self.w_pid,
            vdw_acm: self.vdw_acm,
            vdw_driver: self.vdw_driver,
            fdw_support: self.fdw_support,
            c_format_tags: self.tags.len() as u32,
            c_filter_tags: 0,
            hicon: std::ptr::null_mut(),
            sz_short_name: [0; ACMDRIVERDETAILS_SHORTNAME_CHARS],
            sz_long_name: [0; ACMDRIVERDETAILS_LONGNAME_CHARS],
            sz_copyright: [0; ACMDRIVERDETAILS_COPYRIGHT_CHARS],
            sz_licensing: [0; ACMDRIVERDETAILS_LICENSING_CHARS],
            sz_features: [0; ACMDRIVERDETAILS_FEATURES_CHARS],
        };
        d.sz_short_name = make_wide_fixed(self.short_name);
        d.sz_long_name = make_wide_fixed(self.long_name);
        d.sz_copyright = make_wide_fixed("Builtin ACM Audio Codec");
        d.sz_licensing = make_wide_fixed("LGPL-2.1-or-later");
        d
    }

    fn to_details_a(&self) -> AcmDriverDetailsA {
        let mut d = AcmDriverDetailsA {
            cb_struct: std::mem::size_of::<AcmDriverDetailsA>() as u32,
            fcc_type: ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC,
            fcc_comp: ACMDRIVERDETAILS_FCCCOMP_UNDEFINED,
            w_mid: self.w_mid,
            w_pid: self.w_pid,
            vdw_acm: self.vdw_acm,
            vdw_driver: self.vdw_driver,
            fdw_support: self.fdw_support,
            c_format_tags: self.tags.len() as u32,
            c_filter_tags: 0,
            hicon: std::ptr::null_mut(),
            sz_short_name: [0; ACMDRIVERDETAILS_SHORTNAME_CHARS],
            sz_long_name: [0; ACMDRIVERDETAILS_LONGNAME_CHARS],
            sz_copyright: [0; ACMDRIVERDETAILS_COPYRIGHT_CHARS],
            sz_licensing: [0; ACMDRIVERDETAILS_LICENSING_CHARS],
            sz_features: [0; ACMDRIVERDETAILS_FEATURES_CHARS],
        };
        write_ansi_fixed(&mut d.sz_short_name, self.short_name);
        write_ansi_fixed(&mut d.sz_long_name, self.long_name);
        write_ansi_fixed(&mut d.sz_copyright, "Builtin ACM Audio Codec");
        write_ansi_fixed(&mut d.sz_licensing, "LGPL-2.1-or-later");
        d
    }
}

struct OpenDriver {
    driver_id: usize,
}

struct AcmStream {
    driver_id: usize,
    src_fmt: AcmFormatDesc,
    dst_fmt: AcmFormatDesc,
    fdw_open: u32,
    codec: StreamCodec,
}

struct AcmRegistry {
    drivers: Vec<DriverEntry>,
    open_drivers: HashMap<usize, OpenDriver>,
    streams: HashMap<usize, AcmStream>,
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x0041_434D); // "ACM" base

fn next_handle() -> usize {
    NEXT_HANDLE.fetch_add(4, Ordering::Relaxed)
}

const DRIVER_ID_PCM: usize = 0x0041_0004;
const DRIVER_ID_G711: usize = 0x0041_0008;
const DRIVER_ID_IMA_ADPCM: usize = 0x0041_000C;
const DRIVER_ID_MS_ADPCM: usize = 0x0041_0010;

impl AcmRegistry {
    fn new() -> Self {
        let drivers = vec![
            DriverEntry {
                id: DRIVER_ID_PCM,
                kind: DriverKind::Pcm,
                w_mid: MM_MICROSOFT,
                w_pid: MM_MSFT_ACM_PCM,
                vdw_acm: 0x0100_0000,
                vdw_driver: 0x0100_0000,
                fdw_support: ACMDRIVERDETAILS_SUPPORTF_CONVERTER,
                short_name: "MS-PCM",
                long_name: "Microsoft PCM Converter",
                tags: vec![FormatTagInfo {
                    tag: WAVE_FORMAT_PCM,
                    name: "PCM",
                    cb_format_size: PCM_WFX_SIZE,
                    std_formats: PCM_STD_FORMATS,
                }],
            },
            DriverEntry {
                id: DRIVER_ID_G711,
                kind: DriverKind::G711,
                w_mid: MM_MICROSOFT,
                w_pid: MM_MSFT_ACM_G711,
                vdw_acm: 0x0100_0000,
                vdw_driver: 0x0100_0000,
                fdw_support: ACMDRIVERDETAILS_SUPPORTF_CODEC,
                short_name: "Microsoft CCITT G.711",
                long_name: "Microsoft CCITT G.711 A-Law and u-Law CODEC",
                tags: vec![
                    FormatTagInfo {
                        tag: WAVE_FORMAT_PCM,
                        name: "PCM",
                        cb_format_size: PCM_WFX_SIZE,
                        std_formats: G711_PCM_FORMATS,
                    },
                    FormatTagInfo {
                        tag: WAVE_FORMAT_ALAW,
                        name: "CCITT A-Law",
                        cb_format_size: WFX_SIZE,
                        std_formats: G711_LAW_FORMATS,
                    },
                    FormatTagInfo {
                        tag: WAVE_FORMAT_MULAW,
                        name: "CCITT u-Law",
                        cb_format_size: WFX_SIZE,
                        std_formats: G711_LAW_FORMATS,
                    },
                ],
            },
            DriverEntry {
                id: DRIVER_ID_IMA_ADPCM,
                kind: DriverKind::ImaAdpcm,
                w_mid: MM_MICROSOFT,
                w_pid: MM_MSFT_ACM_IMAADPCM,
                vdw_acm: 0x0332_0000,
                vdw_driver: 0x0400_0000,
                fdw_support: ACMDRIVERDETAILS_SUPPORTF_CODEC,
                short_name: "Microsoft IMA ADPCM",
                long_name: "Microsoft IMA ADPCM CODEC",
                tags: vec![
                    FormatTagInfo {
                        tag: WAVE_FORMAT_PCM,
                        name: "PCM",
                        cb_format_size: PCM_WFX_SIZE,
                        std_formats: ADPCM_PCM_FORMATS,
                    },
                    FormatTagInfo {
                        tag: WAVE_FORMAT_IMA_ADPCM,
                        name: "IMA ADPCM",
                        cb_format_size: IMA_WFX_SIZE,
                        std_formats: ADPCM_4BIT_FORMATS,
                    },
                ],
            },
            DriverEntry {
                id: DRIVER_ID_MS_ADPCM,
                kind: DriverKind::MsAdpcm,
                w_mid: MM_MICROSOFT,
                w_pid: MM_MSFT_ACM_MSADPCM,
                vdw_acm: 0x0100_0000,
                vdw_driver: 0x0100_0000,
                fdw_support: ACMDRIVERDETAILS_SUPPORTF_CODEC,
                short_name: "MS-ADPCM",
                long_name: "Microsoft ADPCM CODEC",
                tags: vec![
                    FormatTagInfo {
                        tag: WAVE_FORMAT_PCM,
                        name: "PCM",
                        cb_format_size: PCM_WFX_SIZE,
                        std_formats: ADPCM_PCM_FORMATS,
                    },
                    FormatTagInfo {
                        tag: WAVE_FORMAT_ADPCM,
                        name: "Microsoft ADPCM",
                        cb_format_size: MSADPCM_WFX_SIZE,
                        std_formats: ADPCM_4BIT_FORMATS,
                    },
                ],
            },
        ];
        Self {
            drivers,
            open_drivers: HashMap::new(),
            streams: HashMap::new(),
        }
    }

    fn driver_by_id(&self, id: usize) -> Option<&DriverEntry> {
        self.drivers.iter().find(|d| d.id == id)
    }

    fn driver_by_open(&self, had: usize) -> Option<&DriverEntry> {
        let open = self.open_drivers.get(&had)?;
        self.driver_by_id(open.driver_id)
    }

    fn driver_id_of_obj(&self, hao: usize) -> Option<usize> {
        if self.driver_by_id(hao).is_some() {
            return Some(hao);
        }
        if let Some(open) = self.open_drivers.get(&hao) {
            return Some(open.driver_id);
        }
        if let Some(st) = self.streams.get(&hao) {
            return Some(st.driver_id);
        }
        None
    }
}

fn registry() -> &'static Mutex<AcmRegistry> {
    static REG: OnceLock<Mutex<AcmRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(AcmRegistry::new()))
}

// ============================================================================
// Format Parsing, Construction & Validation Helpers
// ============================================================================

/// Read a `WAVEFORMATEX` safely without reading past 16 bytes for `WAVE_FORMAT_PCM`.
unsafe fn read_wfx_safe(ptr: *const WaveFormatExPacked) -> Option<WaveFormatExPacked> {
    if ptr.is_null() {
        return None;
    }
    let pcm = rd(ptr as *const PcmWaveFormatPacked);
    let cb_size = if pcm.w_format_tag == WAVE_FORMAT_PCM {
        0
    } else {
        rd((ptr as *const u8).add(16) as *const u16)
    };
    Some(WaveFormatExPacked {
        w_format_tag: pcm.w_format_tag,
        n_channels: pcm.n_channels,
        n_samples_per_sec: pcm.n_samples_per_sec,
        n_avg_bytes_per_sec: pcm.n_avg_bytes_per_sec,
        n_block_align: pcm.n_block_align,
        w_bits_per_sample: pcm.w_bits_per_sample,
        cb_size,
    })
}

/// Bounded variant of `read_wfx_safe` that never reads past `cb_bytes`.
unsafe fn read_wfx_bounded(
    ptr: *const WaveFormatExPacked,
    cb_bytes: u32,
) -> Option<WaveFormatExPacked> {
    if ptr.is_null() || cb_bytes < PCM_WFX_SIZE {
        return None;
    }
    let pcm = rd(ptr as *const PcmWaveFormatPacked);
    let cb_size = if pcm.w_format_tag == WAVE_FORMAT_PCM || cb_bytes < WFX_SIZE {
        0
    } else {
        rd((ptr as *const u8).add(16) as *const u16)
    };
    Some(WaveFormatExPacked {
        w_format_tag: pcm.w_format_tag,
        n_channels: pcm.n_channels,
        n_samples_per_sec: pcm.n_samples_per_sec,
        n_avg_bytes_per_sec: pcm.n_avg_bytes_per_sec,
        n_block_align: pcm.n_block_align,
        w_bits_per_sample: pcm.w_bits_per_sample,
        cb_size,
    })
}

unsafe fn parse_format_desc(ptr: *const WaveFormatExPacked) -> Option<AcmFormatDesc> {
    let wfx = read_wfx_safe(ptr)?;
    let ch = wfx.n_channels;
    let sr = wfx.n_samples_per_sec;
    if ch == 0 || ch > 32 || sr == 0 || sr > 768_000 {
        return None;
    }

    let mut samples_per_block = 1u16;
    let mut msadpcm_coefs = Vec::new();
    let mut block_align = wfx.n_block_align;

    match wfx.w_format_tag {
        WAVE_FORMAT_PCM => {
            if !matches!(wfx.w_bits_per_sample, 8 | 16 | 24 | 32) {
                return None;
            }
            let expected_ba = ch.checked_mul(wfx.w_bits_per_sample / 8)?;
            if block_align == 0 {
                block_align = expected_ba;
            } else if block_align != expected_ba {
                return None;
            }
        }
        WAVE_FORMAT_IEEE_FLOAT => {
            if wfx.w_bits_per_sample != 32 {
                return None;
            }
            let expected_ba = ch.checked_mul(4)?;
            if block_align == 0 {
                block_align = expected_ba;
            } else if block_align != expected_ba {
                return None;
            }
        }
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => {
            if wfx.w_bits_per_sample != 8 {
                return None;
            }
            if block_align == 0 {
                block_align = ch;
            }
        }
        WAVE_FORMAT_IMA_ADPCM => {
            if ch > 2 || wfx.w_bits_per_sample != 4 || block_align < 4 * ch {
                return None;
            }
            let spb = if wfx.cb_size >= 2 {
                rd((ptr as *const u8).add(18) as *const u16)
            } else {
                ima_default_samples_per_block(block_align, ch)
            };
            samples_per_block = if spb > 0 {
                spb
            } else {
                ima_default_samples_per_block(block_align, ch)
            };
        }
        WAVE_FORMAT_ADPCM => {
            if ch > 2 || wfx.w_bits_per_sample != 4 || block_align < 7 * ch {
                return None;
            }
            if wfx.cb_size >= 4 {
                let spb = rd((ptr as *const u8).add(18) as *const u16);
                let ncoef = rd((ptr as *const u8).add(20) as *const u16) as usize;
                samples_per_block = if spb >= 2 {
                    spb
                } else {
                    msadpcm_default_samples_per_block(block_align, ch)
                };
                let max_coefs = ((wfx.cb_size as usize).saturating_sub(4)) / 4;
                let count = ncoef.min(max_coefs).min(32);
                for i in 0..count {
                    let cs = rd((ptr as *const u8).add(22 + i * 4) as *const AdpcmCoefSet);
                    msadpcm_coefs.push((cs.i_coef1, cs.i_coef2));
                }
            } else {
                samples_per_block = msadpcm_default_samples_per_block(block_align, ch);
            }
            if msadpcm_coefs.is_empty() {
                msadpcm_coefs.extend_from_slice(&MSADPCM_DEFAULT_COEFS);
            }
        }
        _ => return None,
    }

    Some(AcmFormatDesc {
        tag: wfx.w_format_tag,
        channels: ch,
        sample_rate: sr,
        block_align,
        bits_per_sample: wfx.w_bits_per_sample,
        samples_per_block,
        msadpcm_coefs,
    })
}

fn default_adpcm_block_align(rate: u32, channels: u16) -> u16 {
    let base: u16 = if rate <= 11025 {
        256
    } else if rate <= 22050 {
        512
    } else {
        1024
    };
    base.saturating_mul(channels.max(1))
}

unsafe fn write_std_format(
    dst: *mut WaveFormatExPacked,
    cbwfx: u32,
    tag: u16,
    ch: u16,
    bits: u16,
    rate: u32,
) -> MMRESULT {
    match tag {
        WAVE_FORMAT_PCM => {
            if cbwfx < PCM_WFX_SIZE {
                return MMSYSERR_INVALPARAM;
            }
            let ba = ch.saturating_mul(bits / 8);
            let pcm = PcmWaveFormatPacked {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: ch,
                n_samples_per_sec: rate,
                n_avg_bytes_per_sec: rate.saturating_mul(ba as u32),
                n_block_align: ba,
                w_bits_per_sample: bits,
            };
            wr(dst as *mut PcmWaveFormatPacked, pcm);
            if cbwfx >= WFX_SIZE {
                wr((dst as *mut u8).add(16) as *mut u16, 0u16);
            }
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => {
            if cbwfx < WFX_SIZE {
                return ACMERR_NOTPOSSIBLE;
            }
            let wfx = WaveFormatExPacked {
                w_format_tag: tag,
                n_channels: ch,
                n_samples_per_sec: rate,
                n_avg_bytes_per_sec: rate.saturating_mul(ch as u32),
                n_block_align: ch,
                w_bits_per_sample: 8,
                cb_size: 0,
            };
            wr(dst, wfx);
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_IMA_ADPCM => {
            if cbwfx < IMA_WFX_SIZE {
                return ACMERR_NOTPOSSIBLE;
            }
            let ba = default_adpcm_block_align(rate, ch);
            let spb = ima_default_samples_per_block(ba, ch);
            let avg = if spb > 0 {
                ((rate as u64 * ba as u64) / spb as u64) as u32
            } else {
                0
            };
            let ima = ImaAdpcmWaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_IMA_ADPCM,
                    n_channels: ch,
                    n_samples_per_sec: rate,
                    n_avg_bytes_per_sec: avg,
                    n_block_align: ba,
                    w_bits_per_sample: 4,
                    cb_size: 2,
                },
                w_samples_per_block: spb,
            };
            wr(dst as *mut ImaAdpcmWaveFormat, ima);
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_ADPCM => {
            if cbwfx < MSADPCM_WFX_SIZE {
                return ACMERR_NOTPOSSIBLE;
            }
            let ba = default_adpcm_block_align(rate, ch);
            let spb = msadpcm_default_samples_per_block(ba, ch);
            let avg = if spb > 0 {
                ((rate as u64 * ba as u64) / spb as u64) as u32
            } else {
                0
            };
            let mut coefs = [AdpcmCoefSet { i_coef1: 0, i_coef2: 0 }; 7];
            for (slot, &(c1, c2)) in coefs.iter_mut().zip(MSADPCM_DEFAULT_COEFS.iter()) {
                *slot = AdpcmCoefSet { i_coef1: c1, i_coef2: c2 };
            }
            let ms = MsAdpcmWaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_ADPCM,
                    n_channels: ch,
                    n_samples_per_sec: rate,
                    n_avg_bytes_per_sec: avg,
                    n_block_align: ba,
                    w_bits_per_sample: 4,
                    cb_size: 32,
                },
                w_samples_per_block: spb,
                w_num_coef: 7,
                a_coef: coefs,
            };
            wr(dst as *mut MsAdpcmWaveFormat, ms);
            MMSYSERR_NOERROR
        }
        _ => ACMERR_NOTPOSSIBLE,
    }
}

fn driver_validates_format(kind: DriverKind, wfx: &WaveFormatExPacked) -> bool {
    let ch = wfx.n_channels;
    let sr = wfx.n_samples_per_sec;
    let bits = wfx.w_bits_per_sample;
    if ch == 0 || sr == 0 {
        return false;
    }
    match kind {
        DriverKind::Pcm => match wfx.w_format_tag {
            WAVE_FORMAT_PCM => {
                matches!(bits, 8 | 16 | 24 | 32)
                    && ch <= 2
                    && (wfx.n_block_align == 0 || wfx.n_block_align == ch * (bits / 8))
            }
            WAVE_FORMAT_IEEE_FLOAT => {
                bits == 32 && ch <= 2 && (wfx.n_block_align == 0 || wfx.n_block_align == ch * 4)
            }
            _ => false,
        },
        DriverKind::G711 => match wfx.w_format_tag {
            WAVE_FORMAT_PCM => ch <= 2 && matches!(bits, 8 | 16),
            WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => ch <= 2 && bits == 8,
            _ => false,
        },
        DriverKind::ImaAdpcm => match wfx.w_format_tag {
            WAVE_FORMAT_PCM => ch <= 2 && matches!(bits, 8 | 16),
            WAVE_FORMAT_IMA_ADPCM => ch <= 2 && bits == 4 && wfx.n_block_align >= 4 * ch,
            _ => false,
        },
        DriverKind::MsAdpcm => match wfx.w_format_tag {
            WAVE_FORMAT_PCM => ch <= 2 && matches!(bits, 8 | 16),
            WAVE_FORMAT_ADPCM => ch <= 2 && bits == 4 && wfx.n_block_align >= 7 * ch,
            _ => false,
        },
        DriverKind::Local { .. } => false,
    }
}

fn driver_can_open_stream(
    kind: DriverKind,
    src: &AcmFormatDesc,
    dst: &AcmFormatDesc,
) -> Option<StreamCodec> {
    match kind {
        DriverKind::Pcm => {
            let src_ok = matches!(src.tag, WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT);
            let dst_ok = matches!(dst.tag, WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT);
            if src_ok && dst_ok {
                Some(StreamCodec::Pcm {
                    rate_error: (src.sample_rate as u64) / 2,
                })
            } else {
                None
            }
        }
        DriverKind::G711 => {
            if src.channels != dst.channels || src.sample_rate != dst.sample_rate {
                return None;
            }
            let valid_pair = matches!(
                (src.tag, dst.tag),
                (WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM)
                    | (WAVE_FORMAT_PCM, WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW)
                    | (WAVE_FORMAT_ALAW, WAVE_FORMAT_MULAW)
                    | (WAVE_FORMAT_MULAW, WAVE_FORMAT_ALAW)
            );
            let pcm_bits_ok = (src.tag != WAVE_FORMAT_PCM || matches!(src.bits_per_sample, 8 | 16))
                && (dst.tag != WAVE_FORMAT_PCM || matches!(dst.bits_per_sample, 8 | 16));
            if valid_pair && pcm_bits_ok {
                Some(StreamCodec::G711)
            } else {
                None
            }
        }
        DriverKind::ImaAdpcm => {
            if src.channels != dst.channels
                || src.sample_rate != dst.sample_rate
                || src.channels > 2
            {
                return None;
            }
            if src.tag == WAVE_FORMAT_IMA_ADPCM
                && dst.tag == WAVE_FORMAT_PCM
                && matches!(dst.bits_per_sample, 8 | 16)
            {
                return Some(StreamCodec::ImaAdpcm {
                    step_index_l: 0,
                    step_index_r: 0,
                });
            }
            if src.tag == WAVE_FORMAT_PCM
                && dst.tag == WAVE_FORMAT_IMA_ADPCM
                && src.bits_per_sample == 16
            {
                return Some(StreamCodec::ImaAdpcm {
                    step_index_l: 0,
                    step_index_r: 0,
                });
            }
            None
        }
        DriverKind::MsAdpcm => {
            if src.channels != dst.channels
                || src.sample_rate != dst.sample_rate
                || src.channels > 2
            {
                return None;
            }
            if src.tag == WAVE_FORMAT_ADPCM
                && dst.tag == WAVE_FORMAT_PCM
                && matches!(dst.bits_per_sample, 8 | 16)
            {
                return Some(StreamCodec::MsAdpcm);
            }
            None
        }
        DriverKind::Local { .. } => None,
    }
}

unsafe fn suggest_for_driver(
    kind: DriverKind,
    src: &WaveFormatExPacked,
    dst: *mut WaveFormatExPacked,
    cbwfx_dst: u32,
    fdw_suggest: u32,
) -> MMRESULT {
    if !driver_validates_format(kind, src) {
        return ACMERR_NOTPOSSIBLE;
    }
    if cbwfx_dst < PCM_WFX_SIZE {
        return MMSYSERR_INVALPARAM;
    }
    let dst_cur = read_wfx_bounded(dst, cbwfx_dst).unwrap_or_default();
    let dst_ch = if (fdw_suggest & ACM_FORMATSUGGESTF_NCHANNELS) != 0 {
        dst_cur.n_channels
    } else {
        src.n_channels
    };
    let dst_rate = if (fdw_suggest & ACM_FORMATSUGGESTF_NSAMPLESPERSEC) != 0 {
        dst_cur.n_samples_per_sec
    } else {
        src.n_samples_per_sec
    };

    let dst_tag = if (fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 {
        dst_cur.w_format_tag
    } else {
        match kind {
            DriverKind::Pcm => WAVE_FORMAT_PCM,
            DriverKind::G711 => {
                if src.w_format_tag == WAVE_FORMAT_PCM {
                    WAVE_FORMAT_ALAW
                } else {
                    WAVE_FORMAT_PCM
                }
            }
            DriverKind::ImaAdpcm => {
                if src.w_format_tag == WAVE_FORMAT_PCM {
                    WAVE_FORMAT_IMA_ADPCM
                } else {
                    WAVE_FORMAT_PCM
                }
            }
            DriverKind::MsAdpcm => {
                if src.w_format_tag == WAVE_FORMAT_PCM {
                    return ACMERR_NOTPOSSIBLE;
                }
                WAVE_FORMAT_PCM
            }
            DriverKind::Local { .. } => return ACMERR_NOTPOSSIBLE,
        }
    };

    // Codecs convert *between* different tags (never PCM -> PCM).
    if !matches!(kind, DriverKind::Pcm) && dst_tag == src.w_format_tag {
        return ACMERR_NOTPOSSIBLE;
    }
    if matches!(kind, DriverKind::Pcm) && dst_tag != WAVE_FORMAT_PCM && dst_tag != WAVE_FORMAT_IEEE_FLOAT {
        return ACMERR_NOTPOSSIBLE;
    }

    let dst_bits = if (fdw_suggest & ACM_FORMATSUGGESTF_WBITSPERSAMPLE) != 0 {
        dst_cur.w_bits_per_sample
    } else {
        match dst_tag {
            WAVE_FORMAT_PCM => {
                if matches!(kind, DriverKind::Pcm) {
                    src.w_bits_per_sample
                } else {
                    16
                }
            }
            WAVE_FORMAT_IEEE_FLOAT => 32,
            WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => 8,
            WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM => 4,
            _ => return ACMERR_NOTPOSSIBLE,
        }
    };

    // Validate constraints for non-PCM codecs (same rate & channel count).
    if !matches!(kind, DriverKind::Pcm) && (dst_ch != src.n_channels || dst_rate != src.n_samples_per_sec) {
        return ACMERR_NOTPOSSIBLE;
    }
    if dst_ch == 0 || dst_ch > 2 || dst_rate == 0 {
        return ACMERR_NOTPOSSIBLE;
    }

    match dst_tag {
        WAVE_FORMAT_PCM => {
            if !matches!(dst_bits, 8 | 16 | 24 | 32) {
                return ACMERR_NOTPOSSIBLE;
            }
            if !matches!(kind, DriverKind::Pcm) && !matches!(dst_bits, 8 | 16) {
                return ACMERR_NOTPOSSIBLE;
            }
            write_std_format(dst, cbwfx_dst, WAVE_FORMAT_PCM, dst_ch, dst_bits, dst_rate)
        }
        WAVE_FORMAT_IEEE_FLOAT => {
            if dst_bits != 32 || cbwfx_dst < WFX_SIZE {
                return ACMERR_NOTPOSSIBLE;
            }
            let ba = dst_ch * 4;
            wr(
                dst,
                WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_IEEE_FLOAT,
                    n_channels: dst_ch,
                    n_samples_per_sec: dst_rate,
                    n_avg_bytes_per_sec: dst_rate.saturating_mul(ba as u32),
                    n_block_align: ba,
                    w_bits_per_sample: 32,
                    cb_size: 0,
                },
            );
            MMSYSERR_NOERROR
        }
        WAVE_FORMAT_ALAW | WAVE_FORMAT_MULAW => {
            if !matches!(kind, DriverKind::G711) || dst_bits != 8 {
                return ACMERR_NOTPOSSIBLE;
            }
            write_std_format(dst, cbwfx_dst, dst_tag, dst_ch, 8, dst_rate)
        }
        WAVE_FORMAT_IMA_ADPCM => {
            if !matches!(kind, DriverKind::ImaAdpcm) || dst_bits != 4 {
                return ACMERR_NOTPOSSIBLE;
            }
            write_std_format(dst, cbwfx_dst, WAVE_FORMAT_IMA_ADPCM, dst_ch, 4, dst_rate)
        }
        WAVE_FORMAT_ADPCM => {
            // MS-ADPCM is decode-only (matches Wine msadp32.c).
            ACMERR_NOTPOSSIBLE
        }
        _ => ACMERR_NOTPOSSIBLE,
    }
}

// ============================================================================
// Public Win64 DLL Exports
// ============================================================================

pub unsafe extern "win64" fn acmGetVersion() -> DWORD {
    ACM_VERSION_NT
}

pub unsafe extern "win64" fn acmMetrics(
    hao: HACMOBJ,
    u_metric: UINT,
    p_metric: *mut c_void,
) -> MMRESULT {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let hao_id = hao as usize;

    let count_matching = |local_only: bool, pred: &dyn Fn(&DriverEntry) -> bool| -> u32 {
        reg.drivers
            .iter()
            .filter(|d| {
                (!local_only || (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_LOCAL) != 0) && pred(d)
            })
            .count() as u32
    };

    match u_metric {
        ACM_METRIC_COUNT_DRIVERS | ACM_METRIC_COUNT_LOCAL_DRIVERS => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            let local = u_metric == ACM_METRIC_COUNT_LOCAL_DRIVERS;
            let n = count_matching(local, &|d| {
                (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0
            });
            wr(p_metric as *mut u32, n);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_COUNT_CODECS | ACM_METRIC_COUNT_LOCAL_CODECS => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            let local = u_metric == ACM_METRIC_COUNT_LOCAL_CODECS;
            let n = count_matching(local, &|d| {
                (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0
                    && (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_CODEC) != 0
            });
            wr(p_metric as *mut u32, n);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_COUNT_CONVERTERS | ACM_METRIC_COUNT_LOCAL_CONVERTERS => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            let local = u_metric == ACM_METRIC_COUNT_LOCAL_CONVERTERS;
            let n = count_matching(local, &|d| {
                (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0
                    && (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_CONVERTER) != 0
            });
            wr(p_metric as *mut u32, n);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_COUNT_FILTERS | ACM_METRIC_COUNT_LOCAL_FILTERS => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            let local = u_metric == ACM_METRIC_COUNT_LOCAL_FILTERS;
            let n = count_matching(local, &|d| {
                (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0
                    && (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_FILTER) != 0
            });
            wr(p_metric as *mut u32, n);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_COUNT_DISABLED | ACM_METRIC_COUNT_LOCAL_DISABLED => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            let local = u_metric == ACM_METRIC_COUNT_LOCAL_DISABLED;
            let n = count_matching(local, &|d| {
                (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) != 0
            });
            wr(p_metric as *mut u32, n);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_COUNT_HARDWARE => {
            if hao_id != 0 {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            wr(p_metric as *mut u32, 0u32);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_MAX_SIZE_FORMAT => {
            let max_sz = if hao_id == 0 {
                reg.drivers
                    .iter()
                    .filter(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
                    .map(|d| d.max_format_size())
                    .max()
                    .unwrap_or(WFX_SIZE)
            } else if let Some(d) = reg
                .driver_by_id(hao_id)
                .or_else(|| reg.driver_by_open(hao_id))
            {
                if (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0 {
                    d.max_format_size()
                } else {
                    0
                }
            } else {
                return MMSYSERR_INVALHANDLE;
            };
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            wr(p_metric as *mut u32, max_sz);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_MAX_SIZE_FILTER => {
            if hao_id != 0 && reg.driver_id_of_obj(hao_id).is_none() {
                return MMSYSERR_INVALHANDLE;
            }
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            wr(p_metric as *mut u32, 0u32);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_DRIVER_PRIORITY => {
            if hao_id == 0 {
                return MMSYSERR_INVALHANDLE;
            }
            let Some(pos) = reg.drivers.iter().position(|d| d.id == hao_id) else {
                return MMSYSERR_INVALHANDLE;
            };
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            wr(p_metric as *mut u32, (pos + 1) as u32);
            MMSYSERR_NOERROR
        }
        ACM_METRIC_DRIVER_SUPPORT => {
            if hao_id == 0 {
                return MMSYSERR_INVALHANDLE;
            }
            let Some(d) = reg.driver_by_id(hao_id) else {
                return MMSYSERR_INVALHANDLE;
            };
            if p_metric.is_null() {
                return MMSYSERR_INVALPARAM;
            }
            wr(p_metric as *mut u32, d.fdw_support);
            MMSYSERR_NOERROR
        }
        _ => MMSYSERR_NOTSUPPORTED,
    }
}

pub unsafe extern "win64" fn acmDriverEnum(
    fn_callback: *const c_void,
    dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_enum & !(ACM_DRIVERENUMF_NOLOCAL | ACM_DRIVERENUMF_DISABLED)) != 0 {
        return MMSYSERR_INVALFLAG;
    }

    // Snapshot driver list before dropping lock so callback can safely re-enter ACM APIs.
    let snapshot: Vec<(usize, u32)> = {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.drivers
            .iter()
            .filter_map(|d| {
                let disabled = (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) != 0;
                let local = (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_LOCAL) != 0;
                if disabled && (fdw_enum & ACM_DRIVERENUMF_DISABLED) == 0 {
                    return None;
                }
                if local && (fdw_enum & ACM_DRIVERENUMF_NOLOCAL) != 0 {
                    return None;
                }
                Some((d.id, d.fdw_support))
            })
            .collect()
    };

    for (hadid, support) in snapshot {
        let cont = crate::call_guest8(
            fn_callback as usize,
            hadid as u64,
            dw_instance as u64,
            support as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverDetailsW(
    hadid: HACMDRIVERID,
    padd: *mut AcmDriverDetailsW,
    fdw_details: DWORD,
) -> MMRESULT {
    if padd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let req_size = rd(padd as *const u32) as usize;
    if req_size < 4 {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(drv) = reg.driver_by_id(hadid as usize) else {
        return MMSYSERR_INVALHANDLE;
    };
    let mut full = drv.to_details_w();
    let copy_len = req_size.min(std::mem::size_of::<AcmDriverDetailsW>());
    full.cb_struct = copy_len as u32;
    std::ptr::copy_nonoverlapping(
        &full as *const AcmDriverDetailsW as *const u8,
        padd as *mut u8,
        copy_len,
    );
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverDetailsA(
    hadid: HACMDRIVERID,
    padd: *mut AcmDriverDetailsA,
    fdw_details: DWORD,
) -> MMRESULT {
    if padd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let req_size = rd(padd as *const u32) as usize;
    if req_size < 4 {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(drv) = reg.driver_by_id(hadid as usize) else {
        return MMSYSERR_INVALHANDLE;
    };
    let mut full = drv.to_details_a();
    let copy_len = req_size.min(std::mem::size_of::<AcmDriverDetailsA>());
    full.cb_struct = copy_len as u32;
    std::ptr::copy_nonoverlapping(
        &full as *const AcmDriverDetailsA as *const u8,
        padd as *mut u8,
        copy_len,
    );
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverOpen(
    phad: *mut HACMDRIVER,
    hadid: HACMDRIVERID,
    fdw_open: DWORD,
) -> MMRESULT {
    if phad.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_open != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.driver_by_id(hadid as usize).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    let h = next_handle();
    reg.open_drivers.insert(
        h,
        OpenDriver {
            driver_id: hadid as usize,
        },
    );
    wr(phad, h as HACMDRIVER);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverClose(had: HACMDRIVER, fdw_close: DWORD) -> MMRESULT {
    if fdw_close != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.open_drivers.remove(&(had as usize)).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverID(
    hao: HACMOBJ,
    phadid: *mut HACMDRIVERID,
    fdw_driver_id: DWORD,
) -> MMRESULT {
    if fdw_driver_id != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(did) = reg.driver_id_of_obj(hao as usize) else {
        return MMSYSERR_INVALHANDLE;
    };
    if phadid.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    wr(phadid, did as HACMDRIVERID);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverAddW(
    phadid: *mut HACMDRIVERID,
    _hinst: HINSTANCE,
    l_param: LONG_PTR,
    _dw_priority: DWORD,
    fdw_add: DWORD,
) -> MMRESULT {
    if phadid.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_add & !(ACM_DRIVERADDF_FUNCTION | ACM_DRIVERADDF_NOTIFYHWND | ACM_DRIVERADDF_GLOBAL))
        != 0
    {
        return MMSYSERR_INVALFLAG;
    }
    if (fdw_add & ACM_DRIVERADDF_FUNCTION) != 0 && (fdw_add & ACM_DRIVERADDF_NOTIFYHWND) != 0 {
        return MMSYSERR_INVALFLAG;
    }
    match fdw_add & ACM_DRIVERADDF_TYPEMASK {
        ACM_DRIVERADDF_FUNCTION => {
            if l_param == 0 {
                return MMSYSERR_INVALPARAM;
            }
            let id = next_handle();
            let entry = DriverEntry {
                id,
                kind: DriverKind::Local {
                    proc_addr: l_param as usize,
                },
                w_mid: 0,
                w_pid: 0,
                vdw_acm: ACM_VERSION_NT,
                vdw_driver: 0x0100_0000,
                fdw_support: ACMDRIVERDETAILS_SUPPORTF_LOCAL,
                short_name: "Local ACM Driver",
                long_name: "Application Local ACM Driver",
                tags: Vec::new(),
            };
            let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
            reg.drivers.insert(0, entry);
            wr(phadid, id as HACMDRIVERID);
            MMSYSERR_NOERROR
        }
        ACM_DRIVERADDF_NOTIFYHWND => {
            if l_param == 0 {
                return MMSYSERR_INVALPARAM;
            }
            let id = next_handle();
            wr(phadid, id as HACMDRIVERID);
            MMSYSERR_NOERROR
        }
        ACM_DRIVERADDF_NAME => {
            if l_param == 0 {
                return MMSYSERR_INVALPARAM;
            }
            MMSYSERR_NODRIVER
        }
        _ => MMSYSERR_INVALFLAG,
    }
}

pub unsafe extern "win64" fn acmDriverAddA(
    phadid: *mut HACMDRIVERID,
    hinst: HINSTANCE,
    l_param: LONG_PTR,
    dw_priority: DWORD,
    fdw_add: DWORD,
) -> MMRESULT {
    acmDriverAddW(phadid, hinst, l_param, dw_priority, fdw_add)
}

pub unsafe extern "win64" fn acmDriverRemove(
    hadid: HACMDRIVERID,
    fdw_remove: DWORD,
) -> MMRESULT {
    if fdw_remove != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = reg.drivers.iter().position(|d| d.id == hadid as usize) else {
        return MMSYSERR_INVALHANDLE;
    };
    reg.drivers.remove(pos);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverPriority(
    hadid: HACMDRIVERID,
    dw_priority: DWORD,
    fdw_priority: DWORD,
) -> MMRESULT {
    if (fdw_priority
        & !(ACM_DRIVERPRIORITYF_ENABLE
            | ACM_DRIVERPRIORITYF_DISABLE
            | ACM_DRIVERPRIORITYF_BEGIN
            | ACM_DRIVERPRIORITYF_END))
        != 0
    {
        return MMSYSERR_INVALFLAG;
    }
    if (fdw_priority & ACM_DRIVERPRIORITYF_ENABLE) != 0
        && (fdw_priority & ACM_DRIVERPRIORITYF_DISABLE) != 0
    {
        return MMSYSERR_INVALFLAG;
    }
    if (fdw_priority & ACM_DRIVERPRIORITYF_BEGIN) != 0
        && (fdw_priority & ACM_DRIVERPRIORITYF_END) != 0
    {
        return MMSYSERR_INVALFLAG;
    }
    if (fdw_priority & (ACM_DRIVERPRIORITYF_BEGIN | ACM_DRIVERPRIORITYF_END)) != 0 {
        if (fdw_priority & !(ACM_DRIVERPRIORITYF_BEGIN | ACM_DRIVERPRIORITYF_END)) != 0
            || dw_priority != 0
            || !hadid.is_null()
        {
            return MMSYSERR_INVALPARAM;
        }
        return MMSYSERR_NOERROR;
    }

    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = reg.drivers.iter().position(|d| d.id == hadid as usize) else {
        return MMSYSERR_INVALHANDLE;
    };
    if dw_priority != 0 {
        if (reg.drivers[pos].fdw_support & ACMDRIVERDETAILS_SUPPORTF_LOCAL) != 0 {
            return MMSYSERR_NOTSUPPORTED;
        }
        let drv = reg.drivers.remove(pos);
        if (dw_priority as i32) < 0 {
            reg.drivers.push(drv);
        } else {
            let insert_at = reg
                .drivers
                .iter()
                .position(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_LOCAL) == 0)
                .unwrap_or(reg.drivers.len());
            reg.drivers.insert(insert_at, drv);
        }
    }
    if let Some(d) = reg.drivers.iter_mut().find(|d| d.id == hadid as usize) {
        if (fdw_priority & ACM_DRIVERPRIORITYF_DISABLE) != 0 {
            d.fdw_support |= ACMDRIVERDETAILS_SUPPORTF_DISABLED;
        } else if (fdw_priority & ACM_DRIVERPRIORITYF_ENABLE) != 0 {
            d.fdw_support &= !ACMDRIVERDETAILS_SUPPORTF_DISABLED;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmDriverMessage(
    had: HACMDRIVER,
    u_msg: UINT,
    l_param1: LONG_PTR,
    l_param2: LONG_PTR,
) -> LONG_PTR {
    let proc_opt = {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        let drv = reg
            .driver_by_open(had as usize)
            .or_else(|| reg.driver_by_id(had as usize));
        match drv {
            Some(d) => match d.kind {
                DriverKind::Local { proc_addr } => Some(Some(proc_addr)),
                _ => Some(None),
            },
            None => None,
        }
    };
    match proc_opt {
        None => MMSYSERR_INVALHANDLE as LONG_PTR,
        Some(Some(proc_addr)) => crate::call_guest8(
            proc_addr,
            0,
            had as u64,
            u_msg as u64,
            l_param1 as u64,
            l_param2 as u64,
            0,
            0,
            0,
        ) as LONG_PTR,
        Some(None) => MMSYSERR_NOTSUPPORTED as LONG_PTR,
    }
}

pub unsafe extern "win64" fn acmFormatTagDetailsW(
    had: HACMDRIVER,
    paftd: *mut AcmFormatTagDetailsW,
    fdw_details: DWORD,
) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = rd(paftd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFormatTagDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_details
        & !(ACM_FORMATTAGDETAILSF_FORMATTAG
            | ACM_FORMATTAGDETAILSF_INDEX
            | ACM_FORMATTAGDETAILSF_LARGESTSIZE))
        != 0
    {
        return MMSYSERR_INVALFLAG;
    }

    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let had_id = had as usize;

    let resolved: Option<(usize, FormatTagInfo, u32)> = match fdw_details {
        ACM_FORMATTAGDETAILSF_INDEX => {
            if had_id == 0 {
                return MMSYSERR_INVALHANDLE;
            }
            let Some(drv) = reg.driver_by_open(had_id) else {
                return MMSYSERR_INVALHANDLE;
            };
            let idx = d.dw_format_tag_index as usize;
            drv.tags.get(idx).map(|t| (idx, *t, drv.fdw_support))
        }
        ACM_FORMATTAGDETAILSF_FORMATTAG => {
            let tag = d.dw_format_tag as u16;
            if had_id != 0 {
                let Some(drv) = reg.driver_by_open(had_id) else {
                    return MMSYSERR_INVALHANDLE;
                };
                drv.tag_by_value(tag).map(|(i, t)| (i, *t, drv.fdw_support))
            } else {
                reg.drivers
                    .iter()
                    .filter(|drv| (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
                    .find_map(|drv| drv.tag_by_value(tag).map(|(i, t)| (i, *t, drv.fdw_support)))
            }
        }
        ACM_FORMATTAGDETAILSF_LARGESTSIZE => {
            let filter_tag = d.dw_format_tag as u16;
            if had_id != 0 {
                let Some(drv) = reg.driver_by_open(had_id) else {
                    return MMSYSERR_INVALHANDLE;
                };
                drv.largest_tag(filter_tag)
                    .map(|(i, t)| (i, *t, drv.fdw_support))
            } else {
                reg.drivers
                    .iter()
                    .filter(|drv| (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
                    .filter_map(|drv| {
                        drv.largest_tag(filter_tag)
                            .map(|(i, t)| (i, *t, drv.fdw_support))
                    })
                    .max_by_key(|(_, t, _)| t.cb_format_size)
            }
        }
        _ => return MMSYSERR_INVALFLAG,
    };

    let Some((idx, tag_info, support)) = resolved else {
        return ACMERR_NOTPOSSIBLE;
    };

    d.dw_format_tag_index = idx as u32;
    d.dw_format_tag = tag_info.tag as u32;
    d.cb_format_size = tag_info.cb_format_size;
    d.fdw_support = support;
    d.c_standard_formats = tag_info.std_formats.len() as u32;
    d.sz_format_tag = make_wide_fixed(tag_info.name);
    wr(paftd, d);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatTagDetailsA(
    had: HACMDRIVER,
    paftda: *mut AcmFormatTagDetailsA,
    fdw_details: DWORD,
) -> MMRESULT {
    if paftda.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut da = rd(paftda);
    if (da.cb_struct as usize) < std::mem::size_of::<AcmFormatTagDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    let mut dw = AcmFormatTagDetailsW {
        cb_struct: std::mem::size_of::<AcmFormatTagDetailsW>() as u32,
        dw_format_tag_index: da.dw_format_tag_index,
        dw_format_tag: da.dw_format_tag,
        cb_format_size: 0,
        fdw_support: 0,
        c_standard_formats: 0,
        sz_format_tag: [0; ACMFORMATTAGDETAILS_FORMATTAG_CHARS],
    };
    let mmr = acmFormatTagDetailsW(had, &mut dw, fdw_details);
    if mmr == MMSYSERR_NOERROR {
        da.dw_format_tag_index = dw.dw_format_tag_index;
        da.dw_format_tag = dw.dw_format_tag;
        da.cb_format_size = dw.cb_format_size;
        da.fdw_support = dw.fdw_support;
        da.c_standard_formats = dw.c_standard_formats;
        let name = wide_fixed_to_string(dw.sz_format_tag);
        write_ansi_fixed(&mut da.sz_format_tag, &name);
        wr(paftda, da);
    }
    mmr
}

pub unsafe extern "win64" fn acmFormatTagEnumW(
    had: HACMDRIVER,
    paftd: *mut AcmFormatTagDetailsW,
    fn_callback: *const c_void,
    dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if paftd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let orig = rd(paftd);
    if (orig.cb_struct as usize) < std::mem::size_of::<AcmFormatTagDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_enum != 0 {
        return MMSYSERR_INVALFLAG;
    }

    let items: Vec<(usize, u32, usize, FormatTagInfo)> = {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut pcm_done = false;
        if !had.is_null() {
            let Some(drv) = reg.driver_by_open(had as usize) else {
                return MMSYSERR_INVALHANDLE;
            };
            for (i, t) in drv.tags.iter().enumerate() {
                out.push((drv.id, drv.fdw_support, i, *t));
            }
        } else {
            for drv in &reg.drivers {
                if (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) != 0 {
                    continue;
                }
                for (i, t) in drv.tags.iter().enumerate() {
                    if t.tag == WAVE_FORMAT_PCM {
                        if pcm_done {
                            continue;
                        }
                        pcm_done = true;
                    }
                    out.push((drv.id, drv.fdw_support, i, *t));
                }
            }
        }
        out
    };

    for (hadid, support, idx, tag_info) in items {
        let mut cur = rd(paftd);
        cur.dw_format_tag_index = idx as u32;
        cur.dw_format_tag = tag_info.tag as u32;
        cur.cb_format_size = tag_info.cb_format_size;
        cur.fdw_support = support;
        cur.c_standard_formats = tag_info.std_formats.len() as u32;
        cur.sz_format_tag = make_wide_fixed(tag_info.name);
        wr(paftd, cur);
        let cont = crate::call_guest8(
            fn_callback as usize,
            hadid as u64,
            paftd as u64,
            dw_instance as u64,
            support as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatTagEnumA(
    had: HACMDRIVER,
    paftda: *mut AcmFormatTagDetailsA,
    fn_callback: *const c_void,
    dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if paftda.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let orig = rd(paftda);
    if (orig.cb_struct as usize) < std::mem::size_of::<AcmFormatTagDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_enum != 0 {
        return MMSYSERR_INVALFLAG;
    }

    let items: Vec<(usize, u32, usize, FormatTagInfo)> = {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut pcm_done = false;
        if !had.is_null() {
            let Some(drv) = reg.driver_by_open(had as usize) else {
                return MMSYSERR_INVALHANDLE;
            };
            for (i, t) in drv.tags.iter().enumerate() {
                out.push((drv.id, drv.fdw_support, i, *t));
            }
        } else {
            for drv in &reg.drivers {
                if (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) != 0 {
                    continue;
                }
                for (i, t) in drv.tags.iter().enumerate() {
                    if t.tag == WAVE_FORMAT_PCM {
                        if pcm_done {
                            continue;
                        }
                        pcm_done = true;
                    }
                    out.push((drv.id, drv.fdw_support, i, *t));
                }
            }
        }
        out
    };

    for (hadid, support, idx, tag_info) in items {
        let mut cur = rd(paftda);
        cur.dw_format_tag_index = idx as u32;
        cur.dw_format_tag = tag_info.tag as u32;
        cur.cb_format_size = tag_info.cb_format_size;
        cur.fdw_support = support;
        cur.c_standard_formats = tag_info.std_formats.len() as u32;
        write_ansi_fixed(&mut cur.sz_format_tag, tag_info.name);
        wr(paftda, cur);
        let cont = crate::call_guest8(
            fn_callback as usize,
            hadid as u64,
            paftda as u64,
            dw_instance as u64,
            support as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatDetailsW(
    had: HACMDRIVER,
    pafd: *mut AcmFormatDetailsW,
    fdw_details: DWORD,
) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut d = rd(pafd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFormatDetailsW>()
        || d.pwfx.is_null()
        || d.cbwfx < PCM_WFX_SIZE
        || d.fdw_support != 0
        || d.dw_format_tag == WAVE_FORMAT_UNKNOWN as u32
    {
        return MMSYSERR_INVALPARAM;
    }

    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let had_id = had as usize;

    match fdw_details {
        ACM_FORMATDETAILSF_FORMAT => {
            let Some(wfx) = read_wfx_bounded(d.pwfx, d.cbwfx) else {
                return MMSYSERR_INVALPARAM;
            };
            if d.dw_format_tag != wfx.w_format_tag as u32 {
                return MMSYSERR_INVALPARAM;
            }
            let matched = if had_id != 0 {
                let Some(drv) = reg.driver_by_open(had_id) else {
                    return MMSYSERR_INVALHANDLE;
                };
                driver_validates_format(drv.kind, &wfx).then_some(drv.fdw_support)
            } else {
                reg.drivers
                    .iter()
                    .filter(|drv| (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
                    .find(|drv| driver_validates_format(drv.kind, &wfx))
                    .map(|drv| drv.fdw_support)
            };
            let Some(support) = matched else {
                return ACMERR_NOTPOSSIBLE;
            };
            d.fdw_support = support;
            let desc = format_description_str(
                wfx.n_samples_per_sec,
                wfx.w_bits_per_sample,
                wfx.n_channels,
            );
            d.sz_format = make_wide_fixed(&desc);
            wr(pafd, d);
            MMSYSERR_NOERROR
        }
        ACM_FORMATDETAILSF_INDEX => {
            let tag = d.dw_format_tag as u16;
            let drv_opt = if had_id != 0 {
                match reg.driver_by_open(had_id) {
                    Some(drv) => Some(drv),
                    None => return MMSYSERR_INVALHANDLE,
                }
            } else {
                reg.drivers
                    .iter()
                    .filter(|drv| (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
                    .find(|drv| drv.supports_tag(tag))
            };
            let Some(drv) = drv_opt else {
                return ACMERR_NOTPOSSIBLE;
            };
            let Some((_, tag_info)) = drv.tag_by_value(tag) else {
                return ACMERR_NOTPOSSIBLE;
            };
            let idx = d.dw_format_index as usize;
            let Some(fmt) = tag_info.std_formats.get(idx) else {
                return MMSYSERR_INVALPARAM;
            };
            let mmr = write_std_format(d.pwfx, d.cbwfx, tag, fmt.channels, fmt.bits, fmt.rate);
            if mmr != MMSYSERR_NOERROR {
                return mmr;
            }
            d.fdw_support = drv.fdw_support;
            let desc = format_description_str(fmt.rate, fmt.bits, fmt.channels);
            d.sz_format = make_wide_fixed(&desc);
            wr(pafd, d);
            MMSYSERR_NOERROR
        }
        _ => MMSYSERR_INVALFLAG,
    }
}

pub unsafe extern "win64" fn acmFormatDetailsA(
    had: HACMDRIVER,
    pafd: *mut AcmFormatDetailsA,
    fdw_details: DWORD,
) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut da = rd(pafd);
    if (da.cb_struct as usize) < std::mem::size_of::<AcmFormatDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    let mut dw = AcmFormatDetailsW {
        cb_struct: std::mem::size_of::<AcmFormatDetailsW>() as u32,
        dw_format_index: da.dw_format_index,
        dw_format_tag: da.dw_format_tag,
        fdw_support: da.fdw_support,
        pwfx: da.pwfx,
        cbwfx: da.cbwfx,
        sz_format: [0; ACMFORMATDETAILS_FORMAT_CHARS],
    };
    let mmr = acmFormatDetailsW(had, &mut dw, fdw_details);
    if mmr == MMSYSERR_NOERROR {
        da.dw_format_tag = dw.dw_format_tag;
        da.fdw_support = dw.fdw_support;
        let desc = wide_fixed_to_string(dw.sz_format);
        write_ansi_fixed(&mut da.sz_format, &desc);
        wr(pafd, da);
    }
    mmr
}

struct EnumFmtItem {
    hadid: usize,
    support: u32,
    tag: u16,
    fmt_index: u32,
    std: StdFmt,
}

unsafe fn collect_format_enum_items(
    had: HACMDRIVER,
    dw_format_tag: u32,
    pwfx: *mut WaveFormatExPacked,
    cbwfx: u32,
    fdw_enum: DWORD,
) -> Result<Vec<EnumFmtItem>, MMRESULT> {
    if pwfx.is_null() {
        return Err(MMSYSERR_INVALPARAM);
    }
    if (fdw_enum & ACM_FORMATENUMF_HARDWARE) != 0
        && (fdw_enum & (ACM_FORMATENUMF_INPUT | ACM_FORMATENUMF_OUTPUT)) == 0
    {
        return Err(MMSYSERR_INVALPARAM);
    }
    if cbwfx < PCM_WFX_SIZE {
        return Err(MMSYSERR_INVALPARAM);
    }
    let wfx_ref = if (fdw_enum
        & (ACM_FORMATENUMF_WFORMATTAG
            | ACM_FORMATENUMF_NCHANNELS
            | ACM_FORMATENUMF_NSAMPLESPERSEC
            | ACM_FORMATENUMF_WBITSPERSAMPLE
            | ACM_FORMATENUMF_CONVERT
            | ACM_FORMATENUMF_SUGGEST))
        != 0
    {
        read_wfx_bounded(pwfx, cbwfx).unwrap_or_default()
    } else {
        WaveFormatExPacked::default()
    };

    if (fdw_enum & ACM_FORMATENUMF_WFORMATTAG) != 0 && dw_format_tag != wfx_ref.w_format_tag as u32
    {
        return Err(MMSYSERR_INVALPARAM);
    }

    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let max_sz = if !had.is_null() {
        let Some(drv) = reg.driver_by_open(had as usize) else {
            return Err(MMSYSERR_INVALHANDLE);
        };
        drv.max_format_size()
    } else {
        reg.drivers
            .iter()
            .filter(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
            .map(|d| d.max_format_size())
            .max()
            .unwrap_or(WFX_SIZE)
    };
    if cbwfx < max_sz {
        return Err(MMSYSERR_INVALPARAM);
    }

    let drivers_slice: Vec<DriverEntry> = if !had.is_null() {
        vec![reg.driver_by_open(had as usize).unwrap().clone()]
    } else {
        reg.drivers
            .iter()
            .filter(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
            .cloned()
            .collect()
    };

    let mut out = Vec::new();
    for drv in drivers_slice {
        if (fdw_enum & ACM_FORMATENUMF_HARDWARE) != 0
            && (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_HARDWARE) == 0
        {
            continue;
        }
        for tag_info in &drv.tags {
            if (fdw_enum & ACM_FORMATENUMF_WFORMATTAG) != 0
                && tag_info.tag != wfx_ref.w_format_tag
            {
                continue;
            }
            for (j, &fmt) in tag_info.std_formats.iter().enumerate() {
                if (fdw_enum & ACM_FORMATENUMF_NCHANNELS) != 0
                    && fmt.channels != wfx_ref.n_channels
                {
                    continue;
                }
                if (fdw_enum & ACM_FORMATENUMF_NSAMPLESPERSEC) != 0
                    && fmt.rate != wfx_ref.n_samples_per_sec
                {
                    continue;
                }
                if (fdw_enum & ACM_FORMATENUMF_WBITSPERSAMPLE) != 0
                    && fmt.bits != wfx_ref.w_bits_per_sample
                {
                    continue;
                }
                out.push(EnumFmtItem {
                    hadid: drv.id,
                    support: drv.fdw_support,
                    tag: tag_info.tag,
                    fmt_index: j as u32,
                    std: fmt,
                });
            }
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn acmFormatEnumW(
    had: HACMDRIVER,
    pafd: *mut AcmFormatDetailsW,
    fn_callback: *const c_void,
    dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if pafd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let orig = rd(pafd);
    if (orig.cb_struct as usize) < std::mem::size_of::<AcmFormatDetailsW>() || orig.fdw_support != 0
    {
        return MMSYSERR_INVALPARAM;
    }

    let items = match collect_format_enum_items(
        had,
        orig.dw_format_tag,
        orig.pwfx,
        orig.cbwfx,
        fdw_enum,
    ) {
        Ok(v) => v,
        Err(mmr) => return mmr,
    };

    for item in items {
        if write_std_format(
            orig.pwfx,
            orig.cbwfx,
            item.tag,
            item.std.channels,
            item.std.bits,
            item.std.rate,
        ) != MMSYSERR_NOERROR
        {
            continue;
        }
        let mut cur = rd(pafd);
        cur.dw_format_index = item.fmt_index;
        cur.dw_format_tag = item.tag as u32;
        cur.fdw_support = item.support;
        let desc = format_description_str(item.std.rate, item.std.bits, item.std.channels);
        cur.sz_format = make_wide_fixed(&desc);
        wr(pafd, cur);
        let cont = crate::call_guest8(
            fn_callback as usize,
            item.hadid as u64,
            pafd as u64,
            dw_instance as u64,
            item.support as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatEnumA(
    had: HACMDRIVER,
    pafd: *mut AcmFormatDetailsA,
    fn_callback: *const c_void,
    dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if pafd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let orig = rd(pafd);
    if (orig.cb_struct as usize) < std::mem::size_of::<AcmFormatDetailsA>() || orig.fdw_support != 0
    {
        return MMSYSERR_INVALPARAM;
    }

    let items = match collect_format_enum_items(
        had,
        orig.dw_format_tag,
        orig.pwfx,
        orig.cbwfx,
        fdw_enum,
    ) {
        Ok(v) => v,
        Err(mmr) => return mmr,
    };

    for item in items {
        if write_std_format(
            orig.pwfx,
            orig.cbwfx,
            item.tag,
            item.std.channels,
            item.std.bits,
            item.std.rate,
        ) != MMSYSERR_NOERROR
        {
            continue;
        }
        let mut cur = rd(pafd);
        cur.dw_format_index = item.fmt_index;
        cur.dw_format_tag = item.tag as u32;
        cur.fdw_support = item.support;
        let desc = format_description_str(item.std.rate, item.std.bits, item.std.channels);
        write_ansi_fixed(&mut cur.sz_format, &desc);
        wr(pafd, cur);
        let cont = crate::call_guest8(
            fn_callback as usize,
            item.hadid as u64,
            pafd as u64,
            dw_instance as u64,
            item.support as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        if cont == 0 {
            break;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatSuggest(
    had: HACMDRIVER,
    pwfx_src: *const WaveFormatExPacked,
    pwfx_dst: *mut WaveFormatExPacked,
    cbwfx_dst: DWORD,
    fdw_suggest: DWORD,
) -> MMRESULT {
    if pwfx_src.is_null() || pwfx_dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_suggest
        & !(ACM_FORMATSUGGESTF_NCHANNELS
            | ACM_FORMATSUGGESTF_NSAMPLESPERSEC
            | ACM_FORMATSUGGESTF_WBITSPERSAMPLE
            | ACM_FORMATSUGGESTF_WFORMATTAG))
        != 0
    {
        return MMSYSERR_INVALFLAG;
    }

    let Some(src) = read_wfx_safe(pwfx_src) else {
        return MMSYSERR_INVALPARAM;
    };

    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let had_id = had as usize;

    // If source is valid PCM, driver is NULL, and no target tag was forced, copy PCM directly.
    if src.w_format_tag == WAVE_FORMAT_PCM
        && had_id == 0
        && (fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) == 0
        && driver_validates_format(DriverKind::Pcm, &src)
        && cbwfx_dst >= PCM_WFX_SIZE
    {
        return suggest_for_driver(DriverKind::Pcm, &src, pwfx_dst, cbwfx_dst, fdw_suggest);
    }

    // Validate cbwfx_dst before reading from pwfx_dst (read only the 2-byte wFormatTag when
    // ACM_FORMATSUGGESTF_WFORMATTAG is set and cbwfx_dst >= 2, never past cbwfx_dst).
    if cbwfx_dst < 2 {
        return MMSYSERR_INVALPARAM;
    }
    let filter_tag = if (fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 {
        rd(pwfx_dst as *const u16)
    } else {
        WAVE_FORMAT_UNKNOWN
    };

    let min_req_size: Option<u32> = if had_id != 0 {
        let Some(drv) = reg.driver_by_open(had_id) else {
            return MMSYSERR_INVALHANDLE;
        };
        drv.largest_tag(filter_tag).map(|(_, t)| t.cb_format_size)
    } else {
        reg.drivers
            .iter()
            .filter(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
            .filter_map(|d| d.largest_tag(filter_tag).map(|(_, t)| t.cb_format_size))
            .max()
    };

    if (fdw_suggest & ACM_FORMATSUGGESTF_WFORMATTAG) != 0 && min_req_size.is_none() {
        return ACMERR_NOTPOSSIBLE;
    }
    if let Some(req) = min_req_size {
        if cbwfx_dst < req {
            return MMSYSERR_INVALPARAM;
        }
    }
    if cbwfx_dst < PCM_WFX_SIZE {
        return MMSYSERR_INVALPARAM;
    }

    if had_id != 0 {
        let drv = reg.driver_by_open(had_id).unwrap();
        return suggest_for_driver(drv.kind, &src, pwfx_dst, cbwfx_dst, fdw_suggest);
    }

    for drv in &reg.drivers {
        if (drv.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) != 0 {
            continue;
        }
        if suggest_for_driver(drv.kind, &src, pwfx_dst, cbwfx_dst, fdw_suggest) == MMSYSERR_NOERROR
        {
            return MMSYSERR_NOERROR;
        }
    }
    ACMERR_NOTPOSSIBLE
}

pub unsafe extern "win64" fn acmStreamOpen(
    phas: *mut HACMSTREAM,
    had: HACMDRIVER,
    pwfx_src: *const WaveFormatExPacked,
    pwfx_dst: *const WaveFormatExPacked,
    pwfltr: *const c_void,
    _dw_callback: DWORD_PTR,
    _dw_instance: DWORD_PTR,
    fdw_open: DWORD,
) -> MMRESULT {
    let is_query = (fdw_open & ACM_STREAMOPENF_QUERY) != 0;
    if !is_query && phas.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if !is_query && !phas.is_null() {
        wr(phas, std::ptr::null_mut());
    }
    if pwfx_src.is_null() || pwfx_dst.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_open & ACM_STREAMOPENF_ASYNC) != 0 {
        // Built-in codecs are synchronous; honor honest refusal when ASYNC is explicitly required.
        return ACMERR_NOTPOSSIBLE;
    }

    let Some(src_desc) = parse_format_desc(pwfx_src) else {
        return ACMERR_NOTPOSSIBLE;
    };
    let Some(dst_desc) = parse_format_desc(pwfx_dst) else {
        return ACMERR_NOTPOSSIBLE;
    };
    if !pwfltr.is_null() && src_desc.tag != dst_desc.tag {
        return MMSYSERR_INVALPARAM;
    }

    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let had_id = had as usize;

    let chosen: Option<(usize, StreamCodec)> = if had_id != 0 {
        let Some(drv) = reg.driver_by_open(had_id) else {
            return MMSYSERR_INVALHANDLE;
        };
        driver_can_open_stream(drv.kind, &src_desc, &dst_desc).map(|c| (drv.id, c))
    } else {
        reg.drivers
            .iter()
            .filter(|d| (d.fdw_support & ACMDRIVERDETAILS_SUPPORTF_DISABLED) == 0)
            .find_map(|d| driver_can_open_stream(d.kind, &src_desc, &dst_desc).map(|c| (d.id, c)))
    };

    let Some((driver_id, codec)) = chosen else {
        return ACMERR_NOTPOSSIBLE;
    };
    if is_query {
        return MMSYSERR_NOERROR;
    }

    let h = next_handle();
    reg.streams.insert(
        h,
        AcmStream {
            driver_id,
            src_fmt: src_desc,
            dst_fmt: dst_desc,
            fdw_open,
            codec,
        },
    );
    wr(phas, h as HACMSTREAM);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamSize(
    has: HACMSTREAM,
    cb_input: DWORD,
    pdw_output_bytes: *mut DWORD,
    fdw_size: DWORD,
) -> MMRESULT {
    if pdw_output_bytes.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if (fdw_size & !ACM_STREAMSIZEF_QUERYMASK) != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let query = fdw_size & ACM_STREAMSIZEF_QUERYMASK;
    if query != ACM_STREAMSIZEF_SOURCE && query != ACM_STREAMSIZEF_DESTINATION {
        return MMSYSERR_INVALFLAG;
    }

    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = reg.streams.get(&(has as usize)) else {
        return MMSYSERR_INVALHANDLE;
    };
    wr(pdw_output_bytes, 0u32);

    let out_bytes: Option<u32> = match &st.codec {
        StreamCodec::Pcm { .. } => {
            let src_ba = st.src_fmt.block_align.max(1) as u64;
            let dst_ba = st.dst_fmt.block_align.max(1) as u64;
            let sr = st.src_fmt.sample_rate.max(1) as u64;
            let dr = st.dst_fmt.sample_rate.max(1) as u64;
            if query == ACM_STREAMSIZEF_SOURCE {
                let src_frames = (cb_input as u64) / src_ba;
                if src_frames == 0 {
                    None
                } else {
                    let dst_frames = (src_frames.saturating_mul(dr) + sr - 1) / sr;
                    Some(dst_frames.saturating_mul(dst_ba).min(u32::MAX as u64) as u32)
                }
            } else {
                let dst_frames = (cb_input as u64) / dst_ba;
                if dst_frames == 0 {
                    None
                } else {
                    let src_frames = (dst_frames.saturating_mul(sr) + dr - 1) / dr;
                    Some(src_frames.saturating_mul(src_ba).min(u32::MAX as u64) as u32)
                }
            }
        }
        StreamCodec::G711 => {
            let src_ba = st.src_fmt.block_align.max(1) as u64;
            let dst_ba = st.dst_fmt.block_align.max(1) as u64;
            if query == ACM_STREAMSIZEF_SOURCE {
                let frames = (cb_input as u64) / src_ba;
                (frames > 0).then(|| frames.saturating_mul(dst_ba).min(u32::MAX as u64) as u32)
            } else {
                let frames = (cb_input as u64) / dst_ba;
                (frames > 0).then(|| frames.saturating_mul(src_ba).min(u32::MAX as u64) as u32)
            }
        }
        StreamCodec::ImaAdpcm { .. } | StreamCodec::MsAdpcm => {
            let src_is_adpcm = matches!(st.src_fmt.tag, WAVE_FORMAT_IMA_ADPCM | WAVE_FORMAT_ADPCM);
            if src_is_adpcm {
                let adpcm_ba = st.src_fmt.block_align.max(1) as u64;
                let pcm_blk = (st.src_fmt.samples_per_block as u64)
                    .saturating_mul(st.dst_fmt.block_align.max(1) as u64);
                if pcm_blk == 0 {
                    None
                } else if query == ACM_STREAMSIZEF_SOURCE {
                    let nblocks = (cb_input as u64) / adpcm_ba;
                    if nblocks == 0 {
                        None
                    } else {
                        let extra = u64::from((cb_input as u64) % adpcm_ba != 0);
                        Some(
                            nblocks
                                .saturating_add(extra)
                                .saturating_mul(pcm_blk)
                                .min(u32::MAX as u64) as u32,
                        )
                    }
                } else {
                    let nblocks = (cb_input as u64) / pcm_blk;
                    (nblocks > 0)
                        .then(|| nblocks.saturating_mul(adpcm_ba).min(u32::MAX as u64) as u32)
                }
            } else {
                let adpcm_ba = st.dst_fmt.block_align.max(1) as u64;
                let pcm_blk = (st.dst_fmt.samples_per_block as u64)
                    .saturating_mul(st.src_fmt.block_align.max(1) as u64);
                if pcm_blk == 0 {
                    None
                } else if query == ACM_STREAMSIZEF_SOURCE {
                    let nblocks = (cb_input as u64) / pcm_blk;
                    if nblocks == 0 {
                        None
                    } else {
                        let extra = u64::from((cb_input as u64) % pcm_blk != 0);
                        Some(
                            nblocks
                                .saturating_add(extra)
                                .saturating_mul(adpcm_ba)
                                .min(u32::MAX as u64) as u32,
                        )
                    }
                } else {
                    let nblocks = (cb_input as u64) / adpcm_ba;
                    (nblocks > 0)
                        .then(|| nblocks.saturating_mul(pcm_blk).min(u32::MAX as u64) as u32)
                }
            }
        }
    };

    match out_bytes {
        Some(n) if n > 0 => {
            wr(pdw_output_bytes, n);
            MMSYSERR_NOERROR
        }
        _ => ACMERR_NOTPOSSIBLE,
    }
}

pub unsafe extern "win64" fn acmStreamPrepareHeader(
    has: HACMSTREAM,
    pash: *mut AcmStreamHeader,
    fdw_prepare: DWORD,
) -> MMRESULT {
    if fdw_prepare != 0 {
        return MMSYSERR_INVALFLAG;
    }
    if pash.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut hdr = rd(pash);
    if (hdr.cb_struct as usize) < std::mem::size_of::<AcmStreamHeader>() {
        return MMSYSERR_INVALPARAM;
    }
    if hdr.pb_src.is_null() || hdr.pb_dst.is_null() || hdr.cb_dst_length == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = reg.streams.get(&(has as usize)) else {
        return MMSYSERR_INVALHANDLE;
    };
    if matches!(st.src_fmt.tag, WAVE_FORMAT_PCM | WAVE_FORMAT_ADPCM)
        && hdr.cb_src_length < st.src_fmt.block_align as u32
    {
        return if hdr.cb_src_length == 0 {
            MMSYSERR_INVALPARAM
        } else {
            ACMERR_NOTPOSSIBLE
        };
    }

    hdr.fdw_status &= !ACMSTREAMHEADER_STATUSF_INQUEUE;
    hdr.fdw_status |= ACMSTREAMHEADER_STATUSF_PREPARED;
    hdr.fdw_convert = 0;
    hdr.padsh_next = 0;
    hdr.fdw_driver = 0;
    hdr.dw_driver = 0;
    hdr.fdw_prepared = hdr.fdw_status;
    hdr.dw_prepared = 0;
    hdr.pb_prepared_src = hdr.pb_src as usize;
    hdr.cb_prepared_src_length = hdr.cb_src_length;
    hdr.pb_prepared_dst = hdr.pb_dst as usize;
    hdr.cb_prepared_dst_length = hdr.cb_dst_length;
    wr(pash, hdr);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamUnprepareHeader(
    has: HACMSTREAM,
    pash: *mut AcmStreamHeader,
    _fdw_unprepare: DWORD,
) -> MMRESULT {
    if pash.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if !reg.streams.contains_key(&(has as usize)) {
        return MMSYSERR_INVALHANDLE;
    }
    let mut hdr = rd(pash);
    if (hdr.cb_struct as usize) < std::mem::size_of::<AcmStreamHeader>() {
        return MMSYSERR_INVALPARAM;
    }
    if (hdr.fdw_status & ACMSTREAMHEADER_STATUSF_PREPARED) == 0 {
        return ACMERR_UNPREPARED;
    }
    if hdr.pb_prepared_src != hdr.pb_src as usize
        || hdr.cb_prepared_src_length < hdr.cb_src_length
        || hdr.pb_prepared_dst != hdr.pb_dst as usize
        || hdr.cb_prepared_dst_length < hdr.cb_dst_length
    {
        return MMSYSERR_INVALPARAM;
    }
    hdr.fdw_status &= !(ACMSTREAMHEADER_STATUSF_INQUEUE | ACMSTREAMHEADER_STATUSF_PREPARED);
    wr(pash, hdr);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamConvert(
    has: HACMSTREAM,
    pash: *mut AcmStreamHeader,
    fdw_convert: DWORD,
) -> MMRESULT {
    if pash.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let mut hdr = rd(pash);
    if (hdr.cb_struct as usize) < std::mem::size_of::<AcmStreamHeader>() {
        return MMSYSERR_INVALPARAM;
    }
    if (hdr.fdw_status & ACMSTREAMHEADER_STATUSF_PREPARED) == 0 {
        return ACMERR_UNPREPARED;
    }
    if hdr.pb_prepared_src != hdr.pb_src as usize
        || hdr.cb_prepared_src_length < hdr.cb_src_length
        || hdr.pb_prepared_dst != hdr.pb_dst as usize
        || hdr.cb_prepared_dst_length < hdr.cb_dst_length
    {
        return MMSYSERR_INVALPARAM;
    }

    hdr.cb_src_length_used = 0;
    hdr.cb_dst_length_used = 0;

    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = reg.streams.get_mut(&(has as usize)) else {
        return MMSYSERR_INVALHANDLE;
    };

    if (fdw_convert & ACM_STREAMCONVERTF_START) != 0 {
        st.codec.reset(st.src_fmt.sample_rate);
    }

    let src_len = hdr.cb_src_length as usize;
    let dst_len = hdr.cb_dst_length as usize;
    let src_slice = if src_len == 0 || hdr.pb_src.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(hdr.pb_src as *const u8, src_len)
    };
    let dst_slice = if dst_len == 0 || hdr.pb_dst.is_null() {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(hdr.pb_dst, dst_len)
    };

    let (src_used, dst_used) = match &mut st.codec {
        StreamCodec::Pcm { rate_error } => {
            convert_pcm(&st.src_fmt, &st.dst_fmt, rate_error, src_slice, dst_slice)
        }
        StreamCodec::G711 => convert_g711(&st.src_fmt, &st.dst_fmt, src_slice, dst_slice),
        StreamCodec::ImaAdpcm {
            step_index_l,
            step_index_r,
        } => convert_ima_adpcm(
            &st.src_fmt,
            &st.dst_fmt,
            step_index_l,
            step_index_r,
            src_slice,
            dst_slice,
        ),
        StreamCodec::MsAdpcm => convert_ms_adpcm(&st.src_fmt, &st.dst_fmt, src_slice, dst_slice),
    };

    hdr.cb_src_length_used = src_used as u32;
    hdr.cb_dst_length_used = dst_used as u32;
    hdr.fdw_status |= ACMSTREAMHEADER_STATUSF_DONE;
    wr(pash, hdr);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamReset(has: HACMSTREAM, fdw_reset: DWORD) -> MMRESULT {
    if fdw_reset != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = reg.streams.get_mut(&(has as usize)) else {
        return MMSYSERR_INVALHANDLE;
    };
    let _ = st.fdw_open;
    st.codec.reset(st.src_fmt.sample_rate);
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamClose(has: HACMSTREAM, fdw_close: DWORD) -> MMRESULT {
    if fdw_close != 0 {
        return MMSYSERR_INVALFLAG;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.streams.remove(&(has as usize)).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmStreamMessage(
    has: HACMSTREAM,
    _u_msg: UINT,
    _l_param1: LONG_PTR,
    _l_param2: LONG_PTR,
) -> MMRESULT {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if !reg.streams.contains_key(&(has as usize)) {
        return MMSYSERR_INVALHANDLE;
    }
    MMSYSERR_NOTSUPPORTED
}

// ============================================================================
// Filter Queries & Modal Chooser Dialogs (honest Windows error codes)
// ============================================================================

pub unsafe extern "win64" fn acmFilterTagDetailsW(
    had: HACMDRIVER,
    paftd: *mut AcmFilterTagDetailsW,
    fdw_details: DWORD,
) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(paftd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterTagDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details > 2 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    ACMERR_NOTPOSSIBLE
}

pub unsafe extern "win64" fn acmFilterTagDetailsA(
    had: HACMDRIVER,
    paftd: *mut AcmFilterTagDetailsA,
    fdw_details: DWORD,
) -> MMRESULT {
    if paftd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(paftd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterTagDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details > 2 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    ACMERR_NOTPOSSIBLE
}

pub unsafe extern "win64" fn acmFilterTagEnumW(
    had: HACMDRIVER,
    paftd: *mut AcmFilterTagDetailsW,
    fn_callback: *const c_void,
    _dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if paftd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(paftd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterTagDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_enum != 0 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFilterTagEnumA(
    had: HACMDRIVER,
    paftd: *mut AcmFilterTagDetailsA,
    fn_callback: *const c_void,
    _dw_instance: DWORD_PTR,
    fdw_enum: DWORD,
) -> MMRESULT {
    if paftd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(paftd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterTagDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_enum != 0 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFilterDetailsW(
    had: HACMDRIVER,
    pafd: *mut AcmFilterDetailsW,
    fdw_details: DWORD,
) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(pafd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details > 1 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    ACMERR_NOTPOSSIBLE
}

pub unsafe extern "win64" fn acmFilterDetailsA(
    had: HACMDRIVER,
    pafd: *mut AcmFilterDetailsA,
    fdw_details: DWORD,
) -> MMRESULT {
    if pafd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(pafd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    if fdw_details > 1 {
        return MMSYSERR_INVALFLAG;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    ACMERR_NOTPOSSIBLE
}

pub unsafe extern "win64" fn acmFilterEnumW(
    had: HACMDRIVER,
    pafd: *mut AcmFilterDetailsW,
    fn_callback: *const c_void,
    _dw_instance: DWORD_PTR,
    _fdw_enum: DWORD,
) -> MMRESULT {
    if pafd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(pafd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterDetailsW>() {
        return MMSYSERR_INVALPARAM;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFilterEnumA(
    had: HACMDRIVER,
    pafd: *mut AcmFilterDetailsA,
    fn_callback: *const c_void,
    _dw_instance: DWORD_PTR,
    _fdw_enum: DWORD,
) -> MMRESULT {
    if pafd.is_null() || fn_callback.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let d = rd(pafd);
    if (d.cb_struct as usize) < std::mem::size_of::<AcmFilterDetailsA>() {
        return MMSYSERR_INVALPARAM;
    }
    if !had.is_null() {
        let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.driver_by_open(had as usize).is_none() {
            return MMSYSERR_INVALHANDLE;
        }
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "win64" fn acmFormatChooseA(pafmtc: *mut c_void) -> MMRESULT {
    if pafmtc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    ACMERR_CANCELED
}

pub unsafe extern "win64" fn acmFormatChooseW(pafmtc: *mut c_void) -> MMRESULT {
    if pafmtc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    ACMERR_CANCELED
}

pub unsafe extern "win64" fn acmFilterChooseA(pafltrc: *mut c_void) -> MMRESULT {
    if pafltrc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    ACMERR_CANCELED
}

pub unsafe extern "win64" fn acmFilterChooseW(pafltrc: *mut c_void) -> MMRESULT {
    if pafltrc.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    ACMERR_CANCELED
}

// Unused import suppression check for HWND (used in public API surface).
const _: Option<HWND> = None;

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pcm_wfx(ch: u16, bits: u16, rate: u32) -> WaveFormatExPacked {
        let ba = ch * (bits / 8);
        WaveFormatExPacked {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: ch,
            n_samples_per_sec: rate,
            n_avg_bytes_per_sec: rate * ba as u32,
            n_block_align: ba,
            w_bits_per_sample: bits,
            cb_size: 0,
        }
    }

    fn empty_header(src: &mut [u8], dst: &mut [u8]) -> AcmStreamHeader {
        AcmStreamHeader {
            cb_struct: std::mem::size_of::<AcmStreamHeader>() as u32,
            fdw_status: 0,
            dw_user: 0,
            pb_src: src.as_mut_ptr(),
            cb_src_length: src.len() as u32,
            cb_src_length_used: 0,
            dw_src_user: 0,
            pb_dst: dst.as_mut_ptr(),
            cb_dst_length: dst.len() as u32,
            cb_dst_length_used: 0,
            dw_dst_user: 0,
            fdw_convert: 0,
            padsh_next: 0,
            fdw_driver: 0,
            dw_driver: 0,
            fdw_prepared: 0,
            dw_prepared: 0,
            pb_prepared_src: 0,
            cb_prepared_src_length: 0,
            pb_prepared_dst: 0,
            cb_prepared_dst_length: 0,
        }
    }

    #[test]
    fn version_metrics_driver_enum_details_and_open_close() {
        unsafe {
            assert_eq!(acmGetVersion(), ACM_VERSION_NT);

            let mut count = 0u32;
            assert_eq!(
                acmMetrics(std::ptr::null_mut(), ACM_METRIC_COUNT_DRIVERS, &mut count as *mut _ as *mut c_void),
                MMSYSERR_NOERROR
            );
            assert!(count >= 4);

            let mut max_fmt = 0u32;
            assert_eq!(
                acmMetrics(std::ptr::null_mut(), ACM_METRIC_MAX_SIZE_FORMAT, &mut max_fmt as *mut _ as *mut c_void),
                MMSYSERR_NOERROR
            );
            assert!(max_fmt >= MSADPCM_WFX_SIZE);

            // Enumerate drivers via callback and verify re-entrant acmDriverDetailsA/W + acmDriverOpen/Close.
            unsafe extern "win64" fn enum_cb(hadid: HACMDRIVERID, dw_inst: DWORD_PTR, _support: DWORD) -> i32 {
                let ids = &mut *(dw_inst as *mut Vec<usize>);
                ids.push(hadid as usize);

                let mut dda: AcmDriverDetailsA = std::mem::zeroed();
                dda.cb_struct = std::mem::size_of::<AcmDriverDetailsA>() as u32;
                assert_eq!(acmDriverDetailsA(hadid, &mut dda, 0), MMSYSERR_NOERROR);
                assert_eq!({ dda.fcc_type }, ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC);

                let mut ddw: AcmDriverDetailsW = std::mem::zeroed();
                ddw.cb_struct = std::mem::size_of::<AcmDriverDetailsW>() as u32;
                assert_eq!(acmDriverDetailsW(hadid, &mut ddw, 0), MMSYSERR_NOERROR);

                let mut had: HACMDRIVER = std::ptr::null_mut();
                assert_eq!(acmDriverOpen(&mut had, hadid, 0), MMSYSERR_NOERROR);
                let mut queried_id: HACMDRIVERID = std::ptr::null_mut();
                assert_eq!(acmDriverID(had, &mut queried_id, 0), MMSYSERR_NOERROR);
                assert_eq!(queried_id, hadid);
                assert_eq!(acmDriverClose(had, 0), MMSYSERR_NOERROR);
                1
            }

            let mut ids: Vec<usize> = Vec::new();
            assert_eq!(
                acmDriverEnum(enum_cb as *const c_void, &mut ids as *mut _ as DWORD_PTR, 0),
                MMSYSERR_NOERROR
            );
            assert!(ids.len() >= 4);

            // Error paths.
            assert_eq!(acmDriverEnum(std::ptr::null(), 0, 0), MMSYSERR_INVALPARAM);
            assert_eq!(acmDriverClose(std::ptr::null_mut(), 0), MMSYSERR_INVALHANDLE);
            assert_eq!(acmDriverDetailsA(1 as HACMDRIVERID, std::ptr::null_mut(), 0), MMSYSERR_INVALPARAM);
        }
    }

    #[test]
    fn format_tag_details_format_details_enum_and_suggest() {
        unsafe {
            let mut ftd: AcmFormatTagDetailsA = std::mem::zeroed();
            ftd.cb_struct = std::mem::size_of::<AcmFormatTagDetailsA>() as u32;
            ftd.dw_format_tag = WAVE_FORMAT_IMA_ADPCM as u32;
            assert_eq!(
                acmFormatTagDetailsA(std::ptr::null_mut(), &mut ftd, ACM_FORMATTAGDETAILSF_FORMATTAG),
                MMSYSERR_NOERROR
            );
            assert_eq!({ ftd.cb_format_size }, IMA_WFX_SIZE);
            assert!({ ftd.c_standard_formats } >= 8);

            // acmFormatDetailsW for PCM 44100/16/stereo.
            let mut wfx = make_pcm_wfx(2, 16, 44100);
            let mut afd: AcmFormatDetailsW = std::mem::zeroed();
            afd.cb_struct = std::mem::size_of::<AcmFormatDetailsW>() as u32;
            afd.dw_format_tag = WAVE_FORMAT_PCM as u32;
            afd.pwfx = &mut wfx;
            afd.cbwfx = WFX_SIZE;
            assert_eq!(
                acmFormatDetailsW(std::ptr::null_mut(), &mut afd, ACM_FORMATDETAILSF_FORMAT),
                MMSYSERR_NOERROR
            );
            let desc = wide_fixed_to_string(afd.sz_format);
            assert!(desc.contains("44100 Hz") && desc.contains("16 bits") && desc.contains("Stereo"));

            // acmFormatEnumA filtered to WAVE_FORMAT_MULAW.
            unsafe extern "win64" fn fmt_cb(
                _hadid: HACMDRIVERID,
                pafd: *mut AcmFormatDetailsA,
                dw_inst: DWORD_PTR,
                _sup: DWORD,
            ) -> i32 {
                let cnt = &mut *(dw_inst as *mut u32);
                assert_eq!({ rd(pafd).dw_format_tag }, WAVE_FORMAT_MULAW as u32);
                *cnt += 1;
                1
            }

            let mut max_sz = 0u32;
            acmMetrics(std::ptr::null_mut(), ACM_METRIC_MAX_SIZE_FORMAT, &mut max_sz as *mut _ as *mut c_void);
            let mut wfx_buf = vec![0u8; max_sz as usize];
            let pwfx_enum = wfx_buf.as_mut_ptr() as *mut WaveFormatExPacked;
            wr(pwfx_enum, WaveFormatExPacked { w_format_tag: WAVE_FORMAT_MULAW, ..Default::default() });
            let mut afda: AcmFormatDetailsA = std::mem::zeroed();
            afda.cb_struct = std::mem::size_of::<AcmFormatDetailsA>() as u32;
            afda.dw_format_tag = WAVE_FORMAT_MULAW as u32;
            afda.pwfx = pwfx_enum;
            afda.cbwfx = max_sz;
            let mut count = 0u32;
            assert_eq!(
                acmFormatEnumA(
                    std::ptr::null_mut(),
                    &mut afda,
                    fmt_cb as *const c_void,
                    &mut count as *mut _ as DWORD_PTR,
                    ACM_FORMATENUMF_WFORMATTAG,
                ),
                MMSYSERR_NOERROR
            );
            assert_eq!(count, 8);

            // acmFormatSuggest from u-law -> PCM16.
            let src_ulaw = WaveFormatExPacked {
                w_format_tag: WAVE_FORMAT_MULAW,
                n_channels: 1,
                n_samples_per_sec: 8000,
                n_avg_bytes_per_sec: 8000,
                n_block_align: 1,
                w_bits_per_sample: 8,
                cb_size: 0,
            };
            let mut dst_buf = vec![0u8; max_sz as usize];
            let dst_ptr = dst_buf.as_mut_ptr() as *mut WaveFormatExPacked;
            assert_eq!(acmFormatSuggest(std::ptr::null_mut(), &src_ulaw, dst_ptr, max_sz, 0), MMSYSERR_NOERROR);
            let dst = rd(dst_ptr);
            assert_eq!({ dst.w_format_tag }, WAVE_FORMAT_PCM);
            assert_eq!({ dst.n_channels }, 1);
            assert_eq!({ dst.n_samples_per_sec }, 8000);
            assert_eq!({ dst.w_bits_per_sample }, 16);
        }
    }

    #[test]
    fn pcm_stream_bitdepth_channel_and_resample() {
        unsafe {
            // Convert 16-bit stereo 22050 Hz -> 8-bit mono 44100 Hz.
            let src_fmt = make_pcm_wfx(2, 16, 22050);
            let dst_fmt = make_pcm_wfx(1, 8, 44100);

            // Query first.
            assert_eq!(
                acmStreamOpen(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &src_fmt,
                    &dst_fmt,
                    std::ptr::null(),
                    0,
                    0,
                    ACM_STREAMOPENF_QUERY,
                ),
                MMSYSERR_NOERROR
            );

            let mut has: HACMSTREAM = std::ptr::null_mut();
            assert_eq!(
                acmStreamOpen(&mut has, std::ptr::null_mut(), &src_fmt, &dst_fmt, std::ptr::null(), 0, 0, 0),
                MMSYSERR_NOERROR
            );

            // 16 stereo 16-bit frames = 64 bytes -> ~32 mono 8-bit frames = 32 bytes.
            let mut src = Vec::with_capacity(64);
            for _ in 0..16 {
                src.extend_from_slice(&16384i16.to_le_bytes()); // L = +0.5
                src.extend_from_slice(&16384i16.to_le_bytes()); // R = +0.5
            }
            let mut dst_sz = 0u32;
            assert_eq!(acmStreamSize(has, src.len() as u32, &mut dst_sz, ACM_STREAMSIZEF_SOURCE), MMSYSERR_NOERROR);
            assert_eq!(dst_sz, 32);

            let mut dst = vec![0u8; dst_sz as usize];
            let mut hdr = empty_header(&mut src, &mut dst);
            // Converting before prepare must fail with ACMERR_UNPREPARED.
            assert_eq!(acmStreamConvert(has, &mut hdr, ACM_STREAMCONVERTF_START), ACMERR_UNPREPARED);

            assert_eq!(acmStreamPrepareHeader(has, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamConvert(has, &mut hdr, ACM_STREAMCONVERTF_START | ACM_STREAMCONVERTF_END), MMSYSERR_NOERROR);
            assert_eq!({ hdr.cb_src_length_used }, 64);
            assert_eq!({ hdr.cb_dst_length_used }, 32);
            // +0.5 -> ~192 in unsigned 8-bit PCM.
            assert!(dst.iter().all(|&b| (b as i32 - 192).abs() <= 2));

            assert_eq!(acmStreamReset(has, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamUnprepareHeader(has, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamClose(has, 0), MMSYSERR_NOERROR);
        }
    }

    #[test]
    fn g711_ulaw_and_alaw_roundtrip() {
        unsafe {
            for tag in [WAVE_FORMAT_MULAW, WAVE_FORMAT_ALAW] {
                let pcm_fmt = make_pcm_wfx(1, 16, 8000);
                let law_fmt = WaveFormatExPacked {
                    w_format_tag: tag,
                    n_channels: 1,
                    n_samples_per_sec: 8000,
                    n_avg_bytes_per_sec: 8000,
                    n_block_align: 1,
                    w_bits_per_sample: 8,
                    cb_size: 0,
                };

                // Encode PCM16 -> law
                let mut enc: HACMSTREAM = std::ptr::null_mut();
                assert_eq!(acmStreamOpen(&mut enc, std::ptr::null_mut(), &pcm_fmt, &law_fmt, std::ptr::null(), 0, 0, 0), MMSYSERR_NOERROR);
                let orig_samples: [i16; 8] = [0, 1000, -1000, 8000, -8000, 20000, -20000, 30000];
                let mut pcm_in: Vec<u8> = orig_samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                let mut law_buf = vec![0u8; 8];
                let mut h1 = empty_header(&mut pcm_in, &mut law_buf);
                assert_eq!(acmStreamPrepareHeader(enc, &mut h1, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamConvert(enc, &mut h1, 0), MMSYSERR_NOERROR);
                assert_eq!({ h1.cb_dst_length_used }, 8);
                assert_eq!(acmStreamUnprepareHeader(enc, &mut h1, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamClose(enc, 0), MMSYSERR_NOERROR);

                // Decode law -> PCM16
                let mut dec: HACMSTREAM = std::ptr::null_mut();
                assert_eq!(acmStreamOpen(&mut dec, std::ptr::null_mut(), &law_fmt, &pcm_fmt, std::ptr::null(), 0, 0, 0), MMSYSERR_NOERROR);
                let mut pcm_out = vec![0u8; 16];
                let mut h2 = empty_header(&mut law_buf, &mut pcm_out);
                assert_eq!(acmStreamPrepareHeader(dec, &mut h2, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamConvert(dec, &mut h2, 0), MMSYSERR_NOERROR);
                assert_eq!({ h2.cb_dst_length_used }, 16);
                assert_eq!(acmStreamUnprepareHeader(dec, &mut h2, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamClose(dec, 0), MMSYSERR_NOERROR);

                for (i, &orig) in orig_samples.iter().enumerate() {
                    let dec_s = i16::from_le_bytes([pcm_out[i * 2], pcm_out[i * 2 + 1]]);
                    let tol = (orig.abs() / 16).max(64);
                    assert!(
                        (dec_s as i32 - orig as i32).abs() <= tol as i32,
                        "tag={tag:#x} idx={i}: orig={orig} dec={dec_s}"
                    );
                }
            }
        }
    }

    #[test]
    fn ima_adpcm_encode_decode_roundtrip_mono_and_stereo() {
        unsafe {
            for channels in [1u16, 2u16] {
                let pcm_fmt = make_pcm_wfx(channels, 16, 22050);
                let ba = 512 * channels;
                let spb = ima_default_samples_per_block(ba, channels);
                let ima_fmt = ImaAdpcmWaveFormat {
                    wfx: WaveFormatExPacked {
                        w_format_tag: WAVE_FORMAT_IMA_ADPCM,
                        n_channels: channels,
                        n_samples_per_sec: 22050,
                        n_avg_bytes_per_sec: ((22050u64 * ba as u64) / spb as u64) as u32,
                        n_block_align: ba,
                        w_bits_per_sample: 4,
                        cb_size: 2,
                    },
                    w_samples_per_block: spb,
                };

                // Build 1 full block of smooth sine wave PCM16.
                let total_samples = spb as usize * channels as usize;
                let mut pcm_in = vec![0u8; total_samples * 2];
                for f in 0..(spb as usize) {
                    let s = (12000.0 * (2.0 * std::f32::consts::PI * 440.0 * f as f32 / 22050.0).sin()) as i16;
                    for c in 0..(channels as usize) {
                        let off = (f * channels as usize + c) * 2;
                        let val = if c == 0 { s } else { -s };
                        pcm_in[off..off + 2].copy_from_slice(&val.to_le_bytes());
                    }
                }

                // Encode PCM -> IMA ADPCM.
                let mut enc: HACMSTREAM = std::ptr::null_mut();
                assert_eq!(
                    acmStreamOpen(
                        &mut enc,
                        std::ptr::null_mut(),
                        &pcm_fmt,
                        &ima_fmt as *const _ as *const WaveFormatExPacked,
                        std::ptr::null(),
                        0,
                        0,
                        0,
                    ),
                    MMSYSERR_NOERROR
                );
                let mut enc_sz = 0u32;
                assert_eq!(acmStreamSize(enc, pcm_in.len() as u32, &mut enc_sz, ACM_STREAMSIZEF_SOURCE), MMSYSERR_NOERROR);
                assert_eq!(enc_sz, ba as u32);
                let mut adpcm_buf = vec![0u8; enc_sz as usize];
                let mut h1 = empty_header(&mut pcm_in, &mut adpcm_buf);
                assert_eq!(acmStreamPrepareHeader(enc, &mut h1, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamConvert(enc, &mut h1, ACM_STREAMCONVERTF_START), MMSYSERR_NOERROR);
                assert_eq!({ h1.cb_dst_length_used }, ba as u32);
                assert_eq!(acmStreamUnprepareHeader(enc, &mut h1, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamClose(enc, 0), MMSYSERR_NOERROR);

                // Decode IMA ADPCM -> PCM16.
                let mut dec: HACMSTREAM = std::ptr::null_mut();
                assert_eq!(
                    acmStreamOpen(
                        &mut dec,
                        std::ptr::null_mut(),
                        &ima_fmt as *const _ as *const WaveFormatExPacked,
                        &pcm_fmt,
                        std::ptr::null(),
                        0,
                        0,
                        0,
                    ),
                    MMSYSERR_NOERROR
                );
                let mut dec_sz = 0u32;
                assert_eq!(acmStreamSize(dec, adpcm_buf.len() as u32, &mut dec_sz, ACM_STREAMSIZEF_SOURCE), MMSYSERR_NOERROR);
                assert_eq!(dec_sz, pcm_in.len() as u32);
                let mut pcm_out = vec![0u8; dec_sz as usize];
                let mut h2 = empty_header(&mut adpcm_buf, &mut pcm_out);
                assert_eq!(acmStreamPrepareHeader(dec, &mut h2, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamConvert(dec, &mut h2, ACM_STREAMCONVERTF_START), MMSYSERR_NOERROR);
                assert_eq!({ h2.cb_dst_length_used }, dec_sz);
                assert_eq!(acmStreamUnprepareHeader(dec, &mut h2, 0), MMSYSERR_NOERROR);
                assert_eq!(acmStreamClose(dec, 0), MMSYSERR_NOERROR);

                // Verify decoded waveform closely tracks original sine wave (SNR check).
                let mut err_sq = 0.0f64;
                let mut sig_sq = 0.0f64;
                for i in 0..total_samples {
                    let a = i16::from_le_bytes([pcm_in[i * 2], pcm_in[i * 2 + 1]]) as f64;
                    let b = i16::from_le_bytes([pcm_out[i * 2], pcm_out[i * 2 + 1]]) as f64;
                    err_sq += (a - b) * (a - b);
                    sig_sq += a * a;
                }
                assert!(err_sq / sig_sq < 0.01, "IMA ADPCM {channels}ch roundtrip SNR too poor");
            }
        }
    }

    #[test]
    fn ms_adpcm_mono_and_stereo_decode() {
        unsafe {
            let pcm_fmt = make_pcm_wfx(1, 16, 22050);
            let mut coefs = [AdpcmCoefSet { i_coef1: 0, i_coef2: 0 }; 7];
            for (s, &(c1, c2)) in coefs.iter_mut().zip(MSADPCM_DEFAULT_COEFS.iter()) {
                *s = AdpcmCoefSet { i_coef1: c1, i_coef2: c2 };
            }
            // Small valid mono MS-ADPCM block: 7-byte header + 4 nibble bytes = 11 bytes -> 2 + 8 = 10 samples.
            let ba = 11u16;
            let spb = 10u16;
            let ms_fmt = MsAdpcmWaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_ADPCM,
                    n_channels: 1,
                    n_samples_per_sec: 22050,
                    n_avg_bytes_per_sec: 24255,
                    n_block_align: ba,
                    w_bits_per_sample: 4,
                    cb_size: 32,
                },
                w_samples_per_block: spb,
                w_num_coef: 7,
                a_coef: coefs,
            };

            let mut dec: HACMSTREAM = std::ptr::null_mut();
            assert_eq!(
                acmStreamOpen(
                    &mut dec,
                    std::ptr::null_mut(),
                    &ms_fmt as *const _ as *const WaveFormatExPacked,
                    &pcm_fmt,
                    std::ptr::null(),
                    0,
                    0,
                    0,
                ),
                MMSYSERR_NOERROR
            );

            // Construct a valid mono MS-ADPCM block:
            // predictor=0 (coef = {256, 0}), idelta=256, sample1=1000, sample2=500, nibbles = +1, +1, ...
            let mut blk = vec![0u8; ba as usize];
            blk[0] = 0; // coef index 0 -> (256, 0)
            blk[1..3].copy_from_slice(&256i16.to_le_bytes()); // idelta
            blk[3..5].copy_from_slice(&1000i16.to_le_bytes()); // sample1
            blk[5..7].copy_from_slice(&500i16.to_le_bytes()); // sample2
            blk[7] = 0x11; // hi nibble = +1, lo nibble = +1
            blk[8] = 0x00;
            blk[9] = 0x00;
            blk[10] = 0x00;

            let mut pcm_out = vec![0u8; spb as usize * 2];
            let mut hdr = empty_header(&mut blk, &mut pcm_out);
            assert_eq!(acmStreamPrepareHeader(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamConvert(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!({ hdr.cb_src_length_used }, ba as u32);
            assert_eq!({ hdr.cb_dst_length_used }, spb as u32 * 2);

            let s0 = i16::from_le_bytes([pcm_out[0], pcm_out[1]]);
            let s1 = i16::from_le_bytes([pcm_out[2], pcm_out[3]]);
            let s2 = i16::from_le_bytes([pcm_out[4], pcm_out[5]]);
            let s3 = i16::from_le_bytes([pcm_out[6], pcm_out[7]]);
            assert_eq!(s0, 500);  // sample2 emitted first
            assert_eq!(s1, 1000); // sample1 emitted second
            // pred = (1000 * 256)/256 + 1 * 256 = 1256; next idelta = (230*256)/256 = 230
            assert_eq!(s2, 1256);
            // pred = (1256 * 256)/256 + 1 * 230 = 1486
            assert_eq!(s3, 1486);

            assert_eq!(acmStreamUnprepareHeader(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamClose(dec, 0), MMSYSERR_NOERROR);
        }
    }

    #[test]
    fn ms_adpcm_loud_no_overflow_and_early_exit_src_used() {
        unsafe {
            let pcm_fmt = make_pcm_wfx(1, 16, 22050);
            let mut coefs = [AdpcmCoefSet { i_coef1: 0, i_coef2: 0 }; 7];
            for (s, &(c1, c2)) in coefs.iter_mut().zip(MSADPCM_DEFAULT_COEFS.iter()) {
                *s = AdpcmCoefSet { i_coef1: c1, i_coef2: c2 };
            }
            // Extreme worst-case coefficients (-32768, -32768) in slot 6 to stress i64 pred math.
            coefs[6] = AdpcmCoefSet { i_coef1: i16::MIN, i_coef2: i16::MIN };
            let ba = 39u16; // 7-byte header + 32 nibble bytes -> 2 + 64 = 66 samples
            let spb = 66u16;
            let ms_fmt = MsAdpcmWaveFormat {
                wfx: WaveFormatExPacked {
                    w_format_tag: WAVE_FORMAT_ADPCM,
                    n_channels: 1,
                    n_samples_per_sec: 22050,
                    n_avg_bytes_per_sec: 13000,
                    n_block_align: ba,
                    w_bits_per_sample: 4,
                    cb_size: 32,
                },
                w_samples_per_block: spb,
                w_num_coef: 7,
                a_coef: coefs,
            };

            let mut dec: HACMSTREAM = std::ptr::null_mut();
            assert_eq!(
                acmStreamOpen(
                    &mut dec,
                    std::ptr::null_mut(),
                    &ms_fmt as *const _ as *const WaveFormatExPacked,
                    &pcm_fmt,
                    std::ptr::null(),
                    0,
                    0,
                    0,
                ),
                MMSYSERR_NOERROR
            );

            // 2 blocks: block 0 has max idelta, (-32768, -32768) samples & coefs, and 64 0x8 nibbles
            // (MS_DELTA[8] = 768 triples idelta each nibble — would overflow i32 without clamping);
            // block 1 has an out-of-range predictor index (99) and must NOT be counted as consumed.
            let mut src = vec![0u8; ba as usize * 2];
            src[0] = 6; // extreme coef slot (-32768, -32768)
            src[1..3].copy_from_slice(&i16::MAX.to_le_bytes());
            src[3..5].copy_from_slice(&i16::MIN.to_le_bytes());
            src[5..7].copy_from_slice(&i16::MIN.to_le_bytes());
            for byte in &mut src[7..ba as usize] {
                *byte = 0x88;
            }
            src[ba as usize] = 99; // invalid predictor index in block 1

            let mut dst = vec![0u8; spb as usize * 2 * 2];
            let mut hdr = empty_header(&mut src, &mut dst);
            assert_eq!(acmStreamPrepareHeader(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamConvert(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            // Only block 0 was decoded; block 1 must remain unconsumed.
            assert_eq!({ hdr.cb_src_length_used }, ba as u32);
            assert_eq!({ hdr.cb_dst_length_used }, spb as u32 * 2);

            assert_eq!(acmStreamUnprepareHeader(dec, &mut hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamClose(dec, 0), MMSYSERR_NOERROR);
        }
    }

    #[test]
    fn pcm_chunked_upsampling_no_duplication_and_suggest_bounds() {
        unsafe {
            // 8 kHz -> 48 kHz (6x upsampling): verify chunked conversion with dst chunks SMALLER
            // than the 6:1 ratio (4 frames and 1 frame) matches single-shot output bit-for-bit
            // with zero infinite loops or duplicated samples.
            let src_fmt = make_pcm_wfx(1, 16, 8000);
            let dst_fmt = make_pcm_wfx(1, 16, 48000);

            let src_frames = 16usize;
            let mut src_bytes = Vec::with_capacity(src_frames * 2);
            for i in 0..src_frames {
                let s = ((i as i32) * 1500 - 10_000) as i16;
                src_bytes.extend_from_slice(&s.to_le_bytes());
            }

            // Reference single-shot conversion.
            let mut has_ref: HACMSTREAM = std::ptr::null_mut();
            assert_eq!(
                acmStreamOpen(&mut has_ref, std::ptr::null_mut(), &src_fmt, &dst_fmt, std::ptr::null(), 0, 0, 0),
                MMSYSERR_NOERROR
            );
            let mut ref_dst = vec![0u8; src_frames * 6 * 2];
            let mut ref_hdr = empty_header(&mut src_bytes, &mut ref_dst);
            assert_eq!(acmStreamPrepareHeader(has_ref, &mut ref_hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamConvert(has_ref, &mut ref_hdr, 0), MMSYSERR_NOERROR);
            assert_eq!({ ref_hdr.cb_src_length_used }, src_bytes.len() as u32);
            assert_eq!({ ref_hdr.cb_dst_length_used }, (src_frames * 6 * 2) as u32);
            assert_eq!(acmStreamUnprepareHeader(has_ref, &mut ref_hdr, 0), MMSYSERR_NOERROR);
            assert_eq!(acmStreamClose(has_ref, 0), MMSYSERR_NOERROR);

            for chunk_frames in [4usize, 1usize] {
                let mut has: HACMSTREAM = std::ptr::null_mut();
                assert_eq!(
                    acmStreamOpen(&mut has, std::ptr::null_mut(), &src_fmt, &dst_fmt, std::ptr::null(), 0, 0, 0),
                    MMSYSERR_NOERROR
                );
                let mut out_all = Vec::new();
                let mut src_pos = 0usize;
                let mut iters = 0usize;
                let mut chunk_dst = vec![0u8; chunk_frames * 2];
                while src_pos < src_bytes.len() {
                    iters += 1;
                    assert!(iters < 512, "chunked upsampling stalled at src_pos={src_pos}");
                    let mut hdr = empty_header(&mut src_bytes[src_pos..], &mut chunk_dst);
                    assert_eq!(acmStreamPrepareHeader(has, &mut hdr, 0), MMSYSERR_NOERROR);
                    assert_eq!(acmStreamConvert(has, &mut hdr, 0), MMSYSERR_NOERROR);
                    let su = { hdr.cb_src_length_used } as usize;
                    let du = { hdr.cb_dst_length_used } as usize;
                    assert!(su > 0 || du > 0, "expected forward progress per chunk");
                    out_all.extend_from_slice(&chunk_dst[..du]);
                    src_pos += su;
                    assert_eq!(acmStreamUnprepareHeader(has, &mut hdr, 0), MMSYSERR_NOERROR);
                }
                assert_eq!(acmStreamClose(has, 0), MMSYSERR_NOERROR);
                assert_eq!(out_all.len(), ref_dst.len());
                assert_eq!(out_all, ref_dst, "chunk_frames={chunk_frames} output diverged");
            }

            // acmFormatSuggest bounded reads on tiny destination buffers.
            let mut tiny_2 = WAVE_FORMAT_ALAW.to_le_bytes();
            assert_eq!(
                acmFormatSuggest(
                    std::ptr::null_mut(),
                    &src_fmt,
                    tiny_2.as_mut_ptr() as *mut WaveFormatExPacked,
                    0,
                    ACM_FORMATSUGGESTF_WFORMATTAG,
                ),
                MMSYSERR_INVALPARAM
            );
            assert_eq!(
                acmFormatSuggest(
                    std::ptr::null_mut(),
                    &src_fmt,
                    tiny_2.as_mut_ptr() as *mut WaveFormatExPacked,
                    2,
                    ACM_FORMATSUGGESTF_WFORMATTAG,
                ),
                MMSYSERR_INVALPARAM
            );
            let mut unknown_2 = 0x9999u16.to_le_bytes();
            assert_eq!(
                acmFormatSuggest(
                    std::ptr::null_mut(),
                    &src_fmt,
                    unknown_2.as_mut_ptr() as *mut WaveFormatExPacked,
                    2,
                    ACM_FORMATSUGGESTF_WFORMATTAG,
                ),
                ACMERR_NOTPOSSIBLE
            );
            // Exact 16-byte PCMWAVEFORMAT buffer initialized with a non-PCM tag: must NOT read
            // bytes 16..18 and must succeed on the PCM fast path (no WFORMATTAG flag).
            let mut pcm16 = PcmWaveFormatPacked {
                w_format_tag: WAVE_FORMAT_ALAW,
                n_channels: 0,
                n_samples_per_sec: 0,
                n_avg_bytes_per_sec: 0,
                n_block_align: 0,
                w_bits_per_sample: 0,
            };
            assert_eq!(
                acmFormatSuggest(
                    std::ptr::null_mut(),
                    &src_fmt,
                    &mut pcm16 as *mut PcmWaveFormatPacked as *mut WaveFormatExPacked,
                    PCM_WFX_SIZE,
                    0,
                ),
                MMSYSERR_NOERROR
            );
            assert_eq!({ pcm16.w_format_tag }, WAVE_FORMAT_PCM);
            assert_eq!({ pcm16.n_samples_per_sec }, 8000);
        }
    }
}
