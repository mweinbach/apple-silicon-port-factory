// Ported from Wine 11.23 include/msacmdrv.h, include/mmreg.h, and
// dlls/{imaadp32,msadp32,msg711,msgsm32,l3codeca}.acm/ (LGPL-2.1-or-later)

//! Shared ACM driver ABI definitions, `DRV_*`/`ACMDM_*` messages, and
//! `crate::misc::msacm32` delegation helpers for standalone `.acm` codec DLLs.

use std::ffi::c_void;
use std::ptr;

use crate::misc::msacm32::{
    acmStreamClose, acmStreamConvert, acmStreamOpen, acmStreamPrepareHeader,
    acmStreamUnprepareHeader, AcmDriverDetailsW, AcmStreamHeader, AdpcmCoefSet, HACMSTREAM,
    MMRESULT, PcmWaveFormatPacked, WaveFormatExPacked, ACMDRIVERDETAILS_COPYRIGHT_CHARS,
    ACMDRIVERDETAILS_FEATURES_CHARS, ACMDRIVERDETAILS_LICENSING_CHARS,
    ACMDRIVERDETAILS_LONGNAME_CHARS, ACMDRIVERDETAILS_SHORTNAME_CHARS,
    ACMDRIVERDETAILS_SUPPORTF_CODEC, ACMERR_NOTPOSSIBLE, ACM_STREAMOPENF_ASYNC,
    ACM_STREAMOPENF_QUERY, MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM, MMSYSERR_NOERROR,
    MMSYSERR_NOTSUPPORTED,
};
use crate::types::{DWORD, DWORD_PTR, HANDLE, LONG_PTR, UINT};

// ============================================================================
// Standard Installable Driver Messages (mmsystem.h / mmddk.h)
// ============================================================================

pub const DRV_LOAD: UINT = 0x0001;
pub const DRV_ENABLE: UINT = 0x0002;
pub const DRV_OPEN: UINT = 0x0003;
pub const DRV_CLOSE: UINT = 0x0004;
pub const DRV_DISABLE: UINT = 0x0005;
pub const DRV_FREE: UINT = 0x0006;
pub const DRV_CONFIGURE: UINT = 0x0007;
pub const DRV_QUERYCONFIGURE: UINT = 0x0008;
pub const DRV_INSTALL: UINT = 0x0009;
pub const DRV_REMOVE: UINT = 0x000A;
pub const DRV_EXITSESSION: UINT = 0x000B;
pub const DRV_POWER: UINT = 0x000F;
pub const DRV_USER: UINT = 0x4000;

pub const DRVCNF_OK: LONG_PTR = 1;
pub const DRVCNF_RESTART: LONG_PTR = 2;

// ============================================================================
// ACM Driver Messages (msacm.h / msacmdrv.h)
// ============================================================================

pub const ACMDM_BASE: UINT = DRV_USER + 0x2000;
pub const ACMDM_DRIVER_NOTIFY: UINT = ACMDM_BASE + 1;
pub const ACMDM_DRIVER_DETAILS: UINT = ACMDM_BASE + 10;
pub const ACMDM_DRIVER_ABOUT: UINT = ACMDM_BASE + 11;
pub const ACMDM_HARDWARE_WAVE_CAPS_INPUT: UINT = ACMDM_BASE + 20;
pub const ACMDM_HARDWARE_WAVE_CAPS_OUTPUT: UINT = ACMDM_BASE + 21;
pub const ACMDM_FORMATTAG_DETAILS: UINT = ACMDM_BASE + 25;
pub const ACMDM_FORMAT_DETAILS: UINT = ACMDM_BASE + 26;
pub const ACMDM_FORMAT_SUGGEST: UINT = ACMDM_BASE + 27;
pub const ACMDM_FILTERTAG_DETAILS: UINT = ACMDM_BASE + 50;
pub const ACMDM_FILTER_DETAILS: UINT = ACMDM_BASE + 51;
pub const ACMDM_STREAM_OPEN: UINT = ACMDM_BASE + 76;
pub const ACMDM_STREAM_CLOSE: UINT = ACMDM_BASE + 77;
pub const ACMDM_STREAM_SIZE: UINT = ACMDM_BASE + 78;
pub const ACMDM_STREAM_CONVERT: UINT = ACMDM_BASE + 79;
pub const ACMDM_STREAM_RESET: UINT = ACMDM_BASE + 80;
pub const ACMDM_STREAM_PREPARE: UINT = ACMDM_BASE + 81;
pub const ACMDM_STREAM_UNPREPARE: UINT = ACMDM_BASE + 82;

// ============================================================================
// Wave Format Tags, Manufacturer / Product IDs & Constants (mmreg.h)
// ============================================================================

pub const WAVE_FORMAT_UNKNOWN: u16 = 0x0000;
pub const WAVE_FORMAT_PCM: u16 = 0x0001;
pub const WAVE_FORMAT_ADPCM: u16 = 0x0002;
pub const WAVE_FORMAT_ALAW: u16 = 0x0006;
pub const WAVE_FORMAT_MULAW: u16 = 0x0007;
pub const WAVE_FORMAT_IMA_ADPCM: u16 = 0x0011;
pub const WAVE_FORMAT_GSM610: u16 = 0x0031;
pub const WAVE_FORMAT_MPEG: u16 = 0x0050;
pub const WAVE_FORMAT_MPEGLAYER3: u16 = 0x0055;

pub const MM_MICROSOFT: u16 = 0x0001;
pub const MM_FRAUNHOFER_IIS: u16 = 0x00AC;

pub const MM_MSFT_ACM_MSADPCM: u16 = 0x0021;
pub const MM_MSFT_ACM_IMAADPCM: u16 = 0x0022;
pub const MM_MSFT_ACM_GSM610: u16 = 0x0024;
pub const MM_MSFT_ACM_G711: u16 = 0x0025;
pub const MM_FHGIIS_MPEGLAYER3_DECODE: u16 = 0x0009;

pub const ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC: u32 = u32::from_le_bytes(*b"audc");
pub const ACMDRIVERDETAILS_FCCCOMP_UNDEFINED: u32 = 0;

pub const PCM_WFX_SIZE: u32 = 16;
pub const WFX_SIZE: u32 = 18;
pub const IMA_WFX_SIZE: u32 = 20;
pub const GSM610_WFX_SIZE: u32 = 20;
pub const MPEGLAYER3_WFX_SIZE: u32 = 30;
pub const MPEG1_WFX_SIZE: u32 = 40;
pub const MSADPCM_WFX_SIZE: u32 = 50;

pub const MPEGLAYER3_WFX_EXTRA_BYTES: u16 = 12;
pub const MPEGLAYER3_ID_MPEG: u16 = 1;

/// Standard 7-entry MS-ADPCM predictor coefficient table (`iCoef1`, `iCoef2`).
pub const MSADPCM_DEFAULT_COEFS: [(i16, i16); 7] = [
    (256, 0),
    (512, -256),
    (0, 0),
    (192, 64),
    (240, 0),
    (460, -208),
    (392, -232),
];

// ============================================================================
// Win64 ACM Driver Structures (msacmdrv.h / mmreg.h)
// ============================================================================

/// `ACMDRVSTREAMINSTANCE` on Win64 (naturally aligned per `msacmdrv.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcmDrvStreamInstance {
    pub cb_struct: DWORD,
    pub pwfx_src: *mut WaveFormatExPacked,
    pub pwfx_dst: *mut WaveFormatExPacked,
    pub pwfltr: *mut c_void,
    pub dw_callback: DWORD_PTR,
    pub dw_instance: DWORD_PTR,
    pub fdw_open: DWORD,
    pub fdw_driver: DWORD,
    pub dw_driver: DWORD_PTR,
    pub has: HANDLE,
}

/// `ACMDRVSTREAMSIZE` (`msacmdrv.h`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcmDrvStreamSize {
    pub cb_struct: DWORD,
    pub fdw_size: DWORD,
    pub cb_src_length: DWORD,
    pub cb_dst_length: DWORD,
}

/// `ACMDRVFORMATSUGGEST` on Win64 (naturally aligned per `msacmdrv.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcmDrvFormatSuggest {
    pub cb_struct: DWORD,
    pub fdw_suggest: DWORD,
    pub pwfx_src: *mut WaveFormatExPacked,
    pub cbwfx_src: DWORD,
    pub pwfx_dst: *mut WaveFormatExPacked,
    pub cbwfx_dst: DWORD,
}

/// `GSM610WAVEFORMAT` (`mmreg.h`, `#pragma pack(1)`).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct Gsm610WaveFormat {
    pub wfx: WaveFormatExPacked,
    pub w_samples_per_block: u16,
}

/// `MPEGLAYER3WAVEFORMAT` (`mmreg.h`, `#pragma pack(1)`).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct MpegLayer3WaveFormat {
    pub wfx: WaveFormatExPacked,
    pub w_id: u16,
    pub fdw_flags: u32,
    pub n_block_size: u16,
    pub n_frames_per_block: u16,
    pub n_codec_delay: u16,
}

/// `MPEG1WAVEFORMAT` (`mmreg.h`, `#pragma pack(1)`).
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct Mpeg1WaveFormat {
    pub wfx: WaveFormatExPacked,
    pub fw_head_layer: u16,
    pub dw_head_bitrate: u32,
    pub fw_head_mode: u16,
    pub fw_head_mode_ext: u16,
    pub w_head_emphasis: u16,
    pub fw_head_flags: u16,
    pub dw_pts_low: u32,
    pub dw_pts_high: u32,
}

const _: () = assert!(std::mem::size_of::<AcmDrvStreamInstance>() == 72);
const _: () = assert!(std::mem::size_of::<AcmDrvStreamSize>() == 16);
const _: () = assert!(std::mem::size_of::<AcmDrvFormatSuggest>() == 40);
const _: () = assert!(std::mem::size_of::<Gsm610WaveFormat>() == 20);
const _: () = assert!(std::mem::size_of::<MpegLayer3WaveFormat>() == 30);
const _: () = assert!(std::mem::size_of::<Mpeg1WaveFormat>() == 40);

// ============================================================================
// Common Helper Functions
// ============================================================================

/// Encode an ASCII/UTF-8 Rust string into a NUL-terminated fixed UTF-16 array.
pub fn make_wide_fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut dst = [0u16; N];
    for (slot, ch) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = ch;
    }
    dst
}

/// Safely read a `WAVEFORMATEX` without reading past 16 bytes for `WAVE_FORMAT_PCM`.
pub unsafe fn read_wfx_safe(ptr_wfx: *const WaveFormatExPacked) -> Option<WaveFormatExPacked> {
    if ptr_wfx.is_null() {
        return None;
    }
    let pcm = ptr::read_unaligned(ptr_wfx as *const PcmWaveFormatPacked);
    let cb_size = if pcm.w_format_tag == WAVE_FORMAT_PCM {
        0
    } else {
        ptr::read_unaligned((ptr_wfx as *const u8).add(16) as *const u16)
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

/// Bounded read of `WAVEFORMATEX` respecting caller-supplied `cb_bytes`.
pub unsafe fn read_wfx_bounded(
    ptr_wfx: *const WaveFormatExPacked,
    cb_bytes: u32,
) -> Option<WaveFormatExPacked> {
    if ptr_wfx.is_null() || cb_bytes < PCM_WFX_SIZE {
        return None;
    }
    let pcm = ptr::read_unaligned(ptr_wfx as *const PcmWaveFormatPacked);
    let cb_size = if pcm.w_format_tag == WAVE_FORMAT_PCM || cb_bytes < WFX_SIZE {
        0
    } else {
        ptr::read_unaligned((ptr_wfx as *const u8).add(16) as *const u16)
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

/// Fill an `ACMDRIVERDETAILSW` buffer safely respecting `cbStruct`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn fill_driver_details_w(
    padd: *mut AcmDriverDetailsW,
    w_mid: u16,
    w_pid: u16,
    vdw_acm: u32,
    vdw_driver: u32,
    c_format_tags: u32,
    short_name: &str,
    long_name: &str,
) -> MMRESULT {
    if padd.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let req_size = ptr::read_unaligned(padd as *const u32) as usize;
    let full_size = std::mem::size_of::<AcmDriverDetailsW>();
    if req_size != 0 && req_size < 4 {
        return MMSYSERR_INVALPARAM;
    }
    let details = AcmDriverDetailsW {
        cb_struct: if req_size == 0 {
            full_size as u32
        } else {
            req_size.min(full_size) as u32
        },
        fcc_type: ACMDRIVERDETAILS_FCCTYPE_AUDIOCODEC,
        fcc_comp: ACMDRIVERDETAILS_FCCCOMP_UNDEFINED,
        w_mid,
        w_pid,
        vdw_acm,
        vdw_driver,
        fdw_support: ACMDRIVERDETAILS_SUPPORTF_CODEC,
        c_format_tags,
        c_filter_tags: 0,
        hicon: ptr::null_mut(),
        sz_short_name: make_wide_fixed::<ACMDRIVERDETAILS_SHORTNAME_CHARS>(short_name),
        sz_long_name: make_wide_fixed::<ACMDRIVERDETAILS_LONGNAME_CHARS>(long_name),
        sz_copyright: make_wide_fixed::<ACMDRIVERDETAILS_COPYRIGHT_CHARS>("Builtin ACM Audio Codec"),
        sz_licensing: make_wide_fixed::<ACMDRIVERDETAILS_LICENSING_CHARS>("LGPL-2.1-or-later"),
        sz_features: [0u16; ACMDRIVERDETAILS_FEATURES_CHARS],
    };
    let copy_len = if req_size == 0 {
        full_size
    } else {
        req_size.min(full_size)
    };
    let src_bytes: [u8; std::mem::size_of::<AcmDriverDetailsW>()] =
        std::mem::transmute(details);
    ptr::copy_nonoverlapping(src_bytes.as_ptr(), padd as *mut u8, copy_len);
    MMSYSERR_NOERROR
}

/// Build the default 7-entry MS-ADPCM `AdpcmCoefSet` array.
pub fn default_msadpcm_coefs() -> [AdpcmCoefSet; 7] {
    let mut coefs = [AdpcmCoefSet {
        i_coef1: 0,
        i_coef2: 0,
    }; 7];
    for (slot, &(c1, c2)) in coefs.iter_mut().zip(MSADPCM_DEFAULT_COEFS.iter()) {
        *slot = AdpcmCoefSet {
            i_coef1: c1,
            i_coef2: c2,
        };
    }
    coefs
}

/// Standard `DefDriverProc` fallback for unhandled driver messages.
pub fn def_driver_proc(w_msg: UINT) -> LONG_PTR {
    match w_msg {
        DRV_LOAD | DRV_FREE | DRV_ENABLE | DRV_DISABLE | DRV_OPEN | DRV_CLOSE | DRV_EXITSESSION
        | DRV_POWER => 1,
        _ => 0,
    }
}

/// Standard non-codec driver lifecycle message dispatch (`DRV_*` and unsupported `ACMDM_*`).
/// Returns `Some(result)` if the message is handled generically, `None` for codec-specific messages.
pub fn dispatch_common_drv_msg(w_msg: UINT) -> Option<LONG_PTR> {
    match w_msg {
        DRV_LOAD | DRV_FREE | DRV_OPEN | DRV_CLOSE | DRV_ENABLE | DRV_DISABLE
        | DRV_QUERYCONFIGURE => Some(1),
        DRV_CONFIGURE => Some(DRVCNF_OK),
        DRV_INSTALL | DRV_REMOVE => Some(DRVCNF_RESTART),
        ACMDM_DRIVER_NOTIFY | ACMDM_STREAM_PREPARE | ACMDM_STREAM_UNPREPARE => {
            Some(MMSYSERR_NOERROR as LONG_PTR)
        }
        ACMDM_DRIVER_ABOUT
        | ACMDM_HARDWARE_WAVE_CAPS_INPUT
        | ACMDM_HARDWARE_WAVE_CAPS_OUTPUT
        | ACMDM_FILTERTAG_DETAILS
        | ACMDM_FILTER_DETAILS
        | ACMDM_STREAM_RESET => Some(MMSYSERR_NOTSUPPORTED as LONG_PTR),
        _ => None,
    }
}

// ============================================================================
// Bridge to `crate::misc::msacm32` Built-in Codecs (IMA-ADPCM / MS-ADPCM / G.711)
// ============================================================================

/// Per-stream state stored in `ACMDRVSTREAMINSTANCE::dwDriver` when delegating
/// real audio conversion to `crate::misc::msacm32`.
pub struct MsAcmStreamBridge {
    pub has: HACMSTREAM,
    pub min_src_block: u32,
}

impl MsAcmStreamBridge {
    /// Open a real `msacm32` stream for the validated source/destination pair.
    pub unsafe fn open(
        adsi: *mut AcmDrvStreamInstance,
        min_src_block: u32,
    ) -> MMRESULT {
        if adsi.is_null() {
            return MMSYSERR_INVALPARAM;
        }
        let mut inst = ptr::read_unaligned(adsi);
        if (inst.fdw_open & ACM_STREAMOPENF_ASYNC) != 0 {
            return ACMERR_NOTPOSSIBLE;
        }
        if inst.pwfx_src.is_null() || inst.pwfx_dst.is_null() {
            return MMSYSERR_INVALPARAM;
        }
        let is_query = (inst.fdw_open & ACM_STREAMOPENF_QUERY) != 0;
        let mut has: HACMSTREAM = ptr::null_mut();
        let mmr = acmStreamOpen(
            if is_query { ptr::null_mut() } else { &mut has },
            ptr::null_mut(),
            inst.pwfx_src as *const WaveFormatExPacked,
            inst.pwfx_dst as *const WaveFormatExPacked,
            ptr::null(),
            0,
            0,
            inst.fdw_open,
        );
        if mmr != MMSYSERR_NOERROR {
            return mmr;
        }
        if is_query {
            return MMSYSERR_NOERROR;
        }
        let boxed = Box::new(Self {
            has,
            min_src_block: min_src_block.max(1),
        });
        inst.dw_driver = Box::into_raw(boxed) as DWORD_PTR;
        ptr::write_unaligned(adsi, inst);
        MMSYSERR_NOERROR
    }

    /// Close a stream previously opened with [`MsAcmStreamBridge::open`].
    pub unsafe fn close(adsi: *mut AcmDrvStreamInstance) -> MMRESULT {
        if adsi.is_null() {
            return MMSYSERR_INVALPARAM;
        }
        let mut inst = ptr::read_unaligned(adsi);
        if inst.dw_driver == 0 {
            return MMSYSERR_NOERROR;
        }
        let boxed = Box::from_raw(inst.dw_driver as *mut Self);
        inst.dw_driver = 0;
        ptr::write_unaligned(adsi, inst);
        acmStreamClose(boxed.has, 0)
    }

    /// Convert audio through the underlying `msacm32` stream.
    pub unsafe fn convert(
        adsi: *const AcmDrvStreamInstance,
        adsh: *mut AcmStreamHeader,
    ) -> MMRESULT {
        if adsi.is_null() || adsh.is_null() {
            return MMSYSERR_INVALPARAM;
        }
        let inst = ptr::read_unaligned(adsi);
        if inst.dw_driver == 0 {
            return MMSYSERR_INVALHANDLE;
        }
        let bridge = &*(inst.dw_driver as *const Self);
        let mut hdr = ptr::read_unaligned(adsh);
        hdr.cb_src_length_used = 0;
        hdr.cb_dst_length_used = 0;

        if hdr.cb_src_length == 0
            || hdr.cb_dst_length == 0
            || hdr.pb_src.is_null()
            || hdr.pb_dst.is_null()
            || hdr.cb_src_length < bridge.min_src_block
        {
            ptr::write_unaligned(adsh, hdr);
            return MMSYSERR_NOERROR;
        }

        let mut local = AcmStreamHeader {
            cb_struct: std::mem::size_of::<AcmStreamHeader>() as u32,
            fdw_status: 0,
            dw_user: 0,
            pb_src: hdr.pb_src,
            cb_src_length: hdr.cb_src_length,
            cb_src_length_used: 0,
            dw_src_user: 0,
            pb_dst: hdr.pb_dst,
            cb_dst_length: hdr.cb_dst_length,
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
        };

        let prep = acmStreamPrepareHeader(bridge.has, &mut local, 0);
        if prep != MMSYSERR_NOERROR {
            ptr::write_unaligned(adsh, hdr);
            return prep;
        }
        let mmr = acmStreamConvert(bridge.has, &mut local, hdr.fdw_convert);
        let _ = acmStreamUnprepareHeader(bridge.has, &mut local, 0);
        if mmr == MMSYSERR_NOERROR {
            hdr.cb_src_length_used = local.cb_src_length_used;
            hdr.cb_dst_length_used = local.cb_dst_length_used;
        }
        ptr::write_unaligned(adsh, hdr);
        mmr
    }
}
