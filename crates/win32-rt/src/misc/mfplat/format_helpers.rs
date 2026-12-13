//! Media type & video/audio format conversion helpers for `mfplat.dll`.
//!
//! Based on Wine 11.23 `dlls/mfplat/mediatype.c` and `dlls/mfplat/main.c`
//! (`LGPL-2.1-or-later`).
//!
//! Implements:
//! - `MFGetStrideForBitmapInfoHeader`
//! - `MFCalculateImageSize`
//! - `MFGetPlaneSize`
//! - `MFCompareFullToPartialMediaType`
//! - `MFInitMediaTypeFromWaveFormatEx`
//! - `MFCreateWaveFormatExFromMFMediaType`
//! - `MFInitMediaTypeFromVideoInfoHeader`
//! - `MFInitMediaTypeFromVideoInfoHeader2`
//! - `MFAverageTimePerFrameToFrameRate`
//! - `MFFrameRateToAverageTimePerFrame`
//! - `MFllMulDiv`

use std::ffi::c_void;

use crate::com::{com_call_slot, com_call_slot_raw, guid, read_guid, write_null_out, Guid};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK};

use super::{
    MF_ATTRIBUTES_MATCH_OUR_ITEMS, MF_E_INVALIDMEDIATYPE, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
};

// ============================================================================
// Standard Media Type Major Types, Subtypes & Attribute GUIDs (mfapi.h / uuids.h)
// ============================================================================

#[inline]
pub const fn make_fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    u32::from_le_bytes([a, b, c, d])
}

#[inline]
pub const fn mediatype_guid(format: u32) -> Guid {
    Guid {
        d1: format,
        d2: 0x0000,
        d3: 0x0010,
        d4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
    }
}

#[inline]
pub fn guid_data1(g: &Guid) -> u32 {
    g.d1
}

#[inline]
pub fn is_mediatype_base_guid(g: &Guid) -> bool {
    g.d2 == 0x0000 && g.d3 == 0x0010 && g.d4 == [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]
}

// Major types
pub const MF_MEDIA_TYPE_AUDIO: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
pub const MF_MEDIA_TYPE_VIDEO: Guid = guid("73646976-0000-0010-8000-00aa00389b71");

// D3DFORMAT constants used by MFVideoFormat_*
pub const D3DFMT_R8G8B8: u32 = 20;
pub const D3DFMT_A8R8G8B8: u32 = 21;
pub const D3DFMT_X8R8G8B8: u32 = 22;
pub const D3DFMT_R5G6B5: u32 = 23;
pub const D3DFMT_X1R5G5B5: u32 = 24;
pub const D3DFMT_A2B10G10R10: u32 = 31;
pub const D3DFMT_A8B8G8R8: u32 = 32;
pub const D3DFMT_A2R10G10B10: u32 = 35;
pub const D3DFMT_P8: u32 = 41;
pub const D3DFMT_L8: u32 = 50;
pub const D3DFMT_D16: u32 = 80;
pub const D3DFMT_L16: u32 = 81;
pub const D3DFMT_A16B16G16R16F: u32 = 113;
pub const D3DFMT_A1: u32 = 118;

// Video subtypes (MFVideoFormat_*)
pub const MF_VIDEO_FORMAT_RGB1: Guid = mediatype_guid(D3DFMT_A1);
pub const MF_VIDEO_FORMAT_RGB4: Guid = mediatype_guid(make_fourcc(b'4', b'P', b'x', b'x'));
pub const MF_VIDEO_FORMAT_RGB8: Guid = mediatype_guid(D3DFMT_P8);
pub const MF_VIDEO_FORMAT_RGB555: Guid = mediatype_guid(D3DFMT_X1R5G5B5);
pub const MF_VIDEO_FORMAT_RGB565: Guid = mediatype_guid(D3DFMT_R5G6B5);
pub const MF_VIDEO_FORMAT_RGB24: Guid = mediatype_guid(D3DFMT_R8G8B8);
pub const MF_VIDEO_FORMAT_RGB32: Guid = mediatype_guid(D3DFMT_X8R8G8B8);
pub const MF_VIDEO_FORMAT_ARGB32: Guid = mediatype_guid(D3DFMT_A8R8G8B8);
pub const MF_VIDEO_FORMAT_ABGR32: Guid = mediatype_guid(D3DFMT_A8B8G8R8);
pub const MF_VIDEO_FORMAT_A2R10G10B10: Guid = mediatype_guid(D3DFMT_A2B10G10R10);
pub const MF_VIDEO_FORMAT_A2B10G10R10: Guid = mediatype_guid(D3DFMT_A2R10G10B10);
pub const MF_VIDEO_FORMAT_A16B16G16R16F: Guid = mediatype_guid(D3DFMT_A16B16G16R16F);
pub const MF_VIDEO_FORMAT_L8: Guid = mediatype_guid(D3DFMT_L8);
pub const MF_VIDEO_FORMAT_L16: Guid = mediatype_guid(D3DFMT_L16);
pub const MF_VIDEO_FORMAT_D16: Guid = mediatype_guid(D3DFMT_D16);
pub const MF_VIDEO_FORMAT_AYUV: Guid = mediatype_guid(make_fourcc(b'A', b'Y', b'U', b'V'));
pub const MF_VIDEO_FORMAT_I420: Guid = mediatype_guid(make_fourcc(b'I', b'4', b'2', b'0'));
pub const MF_VIDEO_FORMAT_IMC1: Guid = mediatype_guid(make_fourcc(b'I', b'M', b'C', b'1'));
pub const MF_VIDEO_FORMAT_IMC2: Guid = mediatype_guid(make_fourcc(b'I', b'M', b'C', b'2'));
pub const MF_VIDEO_FORMAT_IMC3: Guid = mediatype_guid(make_fourcc(b'I', b'M', b'C', b'3'));
pub const MF_VIDEO_FORMAT_IMC4: Guid = mediatype_guid(make_fourcc(b'I', b'M', b'C', b'4'));
pub const MF_VIDEO_FORMAT_IYUV: Guid = mediatype_guid(make_fourcc(b'I', b'Y', b'U', b'V'));
pub const MF_VIDEO_FORMAT_NV11: Guid = mediatype_guid(make_fourcc(b'N', b'V', b'1', b'1'));
pub const MF_VIDEO_FORMAT_NV12: Guid = mediatype_guid(make_fourcc(b'N', b'V', b'1', b'2'));
pub const MF_VIDEO_FORMAT_P010: Guid = mediatype_guid(make_fourcc(b'P', b'0', b'1', b'0'));
pub const MF_VIDEO_FORMAT_UYVY: Guid = mediatype_guid(make_fourcc(b'U', b'Y', b'V', b'Y'));
pub const MF_VIDEO_FORMAT_YUY2: Guid = mediatype_guid(make_fourcc(b'Y', b'U', b'Y', b'2'));
pub const MF_VIDEO_FORMAT_YV12: Guid = mediatype_guid(make_fourcc(b'Y', b'V', b'1', b'2'));
pub const MF_VIDEO_FORMAT_YVYU: Guid = mediatype_guid(make_fourcc(b'Y', b'V', b'Y', b'U'));

// DirectShow RGB MEDIASUBTYPE_* equivalents
pub const MEDIASUBTYPE_RGB8: Guid = guid("e436eb7a-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB565: Guid = guid("e436eb7b-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB555: Guid = guid("e436eb7c-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB24: Guid = guid("e436eb7d-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_RGB32: Guid = guid("e436eb7e-524f-11ce-9f53-0020af0ba770");
pub const MEDIASUBTYPE_ARGB32: Guid = guid("773c9ac0-3274-11d0-b724-00aa006c1a01");

// Audio subtypes (MFAudioFormat_*)
pub const WAVE_FORMAT_PCM: u16 = 0x0001;
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
pub const WAVE_FORMAT_MPEG_HEAAC: u16 = 0x1610;
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

pub const MF_AUDIO_FORMAT_PCM: Guid = mediatype_guid(WAVE_FORMAT_PCM as u32);
pub const MF_AUDIO_FORMAT_FLOAT: Guid = mediatype_guid(WAVE_FORMAT_IEEE_FLOAT as u32);
pub const MF_AUDIO_FORMAT_AAC: Guid = mediatype_guid(WAVE_FORMAT_MPEG_HEAAC as u32);

pub const MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE: u32 = 1;

// Media type attributes (mfapi.h)
pub const MF_MT_FRAME_RATE: Guid = guid("c459a2e8-3d2c-4e44-b132-fee5156c7bb0");
pub const MF_MT_FRAME_SIZE: Guid = guid("1652c33d-d6b2-4012-b834-72030849a37d");
pub const MF_MT_GEOMETRIC_APERTURE: Guid = guid("66758743-7e5f-400d-980a-aa8596c85696");
pub const MF_MT_INTERLACE_MODE: Guid = guid("e2724bb8-e676-4806-b4b2-a8d6efb44ccd");
pub const MF_MT_MINIMUM_DISPLAY_APERTURE: Guid = guid("d7388766-18fe-48c6-a177-ee894867c8c4");
pub const MF_MT_PIXEL_ASPECT_RATIO: Guid = guid("c6376a1e-8d0a-4027-be45-6d9a0ad39bb6");
pub const MF_MT_SAMPLE_SIZE: Guid = guid("dad3ab78-1990-408b-bce2-eba673dacc10");
pub const MF_MT_DEFAULT_STRIDE: Guid = guid("644b4e48-1e02-4516-b0eb-c01ca9d49ac6");
pub const MF_MT_PAN_SCAN_APERTURE: Guid = guid("79614dde-9187-48fb-b8c7-4d52689de649");
pub const MF_MT_PAN_SCAN_ENABLED: Guid = guid("4b7f6bc3-8b13-40b2-a993-abf630b8204e");
pub const MF_MT_VIDEO_CHROMA_SITING: Guid = guid("65df2370-c773-4c33-aa64-843e068efb0c");
pub const MF_MT_VIDEO_LIGHTING: Guid = guid("53a0529c-890b-4216-8bf9-599367ad6d20");
pub const MF_MT_VIDEO_NOMINAL_RANGE: Guid = guid("c21b8ee5-b956-4071-8daf-325edf5cab11");
pub const MF_MT_VIDEO_PRIMARIES: Guid = guid("dbfbe4d7-0740-4ee0-8192-850ab0e21935");
pub const MF_MT_VIDEO_ROTATION: Guid = guid("c380465d-2271-428c-9b83-ecea3b4a85c1");
pub const MF_MT_TRANSFER_FUNCTION: Guid = guid("5fb0fce9-be5c-4935-a811-ec838f8eed93");
pub const MF_MT_YUV_MATRIX: Guid = guid("3e23d450-2c75-4d25-a00e-b91670d12327");

pub const MF_MT_AUDIO_NUM_CHANNELS: Guid = guid("37e48bf5-645e-4c5b-89de-ada9e29b696a");
pub const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = guid("5faeeae7-0290-4c31-9e8a-c534f68d9dba");
pub const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid = guid("1aab75c8-cfef-451c-ab95-ac034b8e1731");
pub const MF_MT_AUDIO_BLOCK_ALIGNMENT: Guid = guid("322de230-9eeb-43bd-ab7a-ff412251541d");
pub const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = guid("f2deb57f-40fa-4764-aa33-ed4f2d1ff669");
pub const MF_MT_AUDIO_VALID_BITS_PER_SAMPLE: Guid = guid("d9bf8d6a-9530-4b7c-9ddf-ff6fd58bbd06");
pub const MF_MT_AUDIO_SAMPLES_PER_BLOCK: Guid = guid("aab15aac-e13a-4995-9222-501ea15c6877");
pub const MF_MT_AUDIO_CHANNEL_MASK: Guid = guid("55fb5765-644a-4caf-8479-938983bb1588");
pub const MF_MT_AUDIO_PREFER_WAVEFORMATEX: Guid = guid("a901aaba-e037-458a-bdf6-545be2074042");
pub const MF_MT_AAC_PAYLOAD_TYPE: Guid = guid("bfbabe79-7434-4d1c-94f0-72a3b9e17188");
pub const MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION: Guid =
    guid("7632f0e6-9538-4d61-acda-ea29c8c14456");

// Interlace & AMCONTROL flags (dvdmedia.h / mfobjects.h)
const AMCONTROL_COLORINFO_PRESENT: u32 = 0x0000_0080;
const AMINTERLACE_IS_INTERLACED: u32 = 0x0000_0001;
const AMINTERLACE_DISPLAY_MODE_BOB_OR_WEAVE: u32 = 0x0000_0080;
const MF_VIDEO_INTERLACE_PROGRESSIVE: u32 = 2;
const MF_VIDEO_INTERLACE_MIXED_INTERLACE_OR_PROGRESSIVE: u32 = 7;

// Default speaker masks per channel count (0..=6) from Wine 11.23 mediatype.c
const DEFAULT_CHANNEL_MASK: [u32; 7] = [
    0,
    0x0000_0001, // SPEAKER_FRONT_LEFT
    0x0000_0003, // FRONT_LEFT | FRONT_RIGHT
    0x0000_0007, // FRONT_LEFT | FRONT_RIGHT | FRONT_CENTER
    0x0000_0033, // KSAUDIO_SPEAKER_QUAD
    0x0000_0037, // QUAD | FRONT_CENTER
    0x0000_003F, // KSAUDIO_SPEAKER_5POINT1
];

// ============================================================================
// Wire Structs (packed/unaligned-safe Win64 ABI)
// ============================================================================

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct WaveFormatEx {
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
pub struct WaveFormatExtensible {
    pub format: WaveFormatEx,
    pub samples: u16, // union: wValidBitsPerSample / wSamplesPerBlock
    pub dw_channel_mask: u32,
    pub sub_format: Guid,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct HeAacWaveInfo {
    pub wfx: WaveFormatEx,
    pub w_payload_type: u16,
    pub w_audio_profile_level_indication: u16,
    pub w_struct_type: u16,
    pub w_reserved1: u16,
    pub dw_reserved2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RectRaw {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BitmapInfoHeaderRaw {
    pub bi_size: u32,
    pub bi_width: i32,
    pub bi_height: i32,
    pub bi_planes: u16,
    pub bi_bit_count: u16,
    pub bi_compression: u32,
    pub bi_size_image: u32,
    pub bi_x_pels_per_meter: i32,
    pub bi_y_pels_per_meter: i32,
    pub bi_clr_used: u32,
    pub bi_clr_important: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VideoInfoHeaderRaw {
    pub rc_source: RectRaw,
    pub rc_target: RectRaw,
    pub dw_bit_rate: u32,
    pub dw_bit_error_rate: u32,
    pub avg_time_per_frame: i64,
    pub bmi_header: BitmapInfoHeaderRaw,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VideoInfoHeader2Raw {
    pub rc_source: RectRaw,
    pub rc_target: RectRaw,
    pub dw_bit_rate: u32,
    pub dw_bit_error_rate: u32,
    pub avg_time_per_frame: i64,
    pub dw_interlace_flags: u32,
    pub dw_copy_protect_flags: u32,
    pub dw_pict_aspect_ratio_x: u32,
    pub dw_pict_aspect_ratio_y: u32,
    pub dw_control_flags: u32,
    pub dw_reserved2: u32,
    pub bmi_header: BitmapInfoHeaderRaw,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct MfOffsetRaw {
    pub fract: u16,
    pub value: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct MfVideoAreaRaw {
    pub offset_x: MfOffsetRaw,
    pub offset_y: MfOffsetRaw,
    pub cx: i32,
    pub cy: i32,
}

const _: () = assert!(std::mem::size_of::<WaveFormatEx>() == 18);
const _: () = assert!(std::mem::size_of::<WaveFormatExtensible>() == 40);
const _: () = assert!(std::mem::size_of::<HeAacWaveInfo>() == 30);
const _: () = assert!(std::mem::size_of::<BitmapInfoHeaderRaw>() == 40);
const _: () = assert!(std::mem::size_of::<VideoInfoHeaderRaw>() == 88);
const _: () = assert!(std::mem::size_of::<VideoInfoHeader2Raw>() == 112);
const _: () = assert!(std::mem::size_of::<MfVideoAreaRaw>() == 16);

// ============================================================================
// Uncompressed Video Format Table (Wine 11.23 dlls/mfplat/mediatype.c)
// ============================================================================

#[derive(Clone, Copy)]
pub(crate) struct UncompressedVideoFormat {
    pub subtype: Guid,
    pub bpp: u8,
    pub alignment: u8,
    pub bottom_up: bool,
    pub yuv: bool,
}

const VIDEO_FORMATS: &[UncompressedVideoFormat] = &[
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB1, bpp: 1, alignment: 0, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB4, bpp: 4, alignment: 0, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB24, bpp: 24, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_ARGB32, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB32, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB565, bpp: 16, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB555, bpp: 16, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_ABGR32, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_A2R10G10B10, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_A2B10G10R10, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_RGB8, bpp: 8, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_L8, bpp: 8, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_AYUV, bpp: 32, alignment: 3, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_I420, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_IMC1, bpp: 16, alignment: 3, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_IMC2, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_IMC3, bpp: 16, alignment: 3, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_IMC4, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_IYUV, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_NV11, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_NV12, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_P010, bpp: 24, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_D16, bpp: 16, alignment: 3, bottom_up: false, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_L16, bpp: 16, alignment: 3, bottom_up: false, yuv: false },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_UYVY, bpp: 16, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_YUY2, bpp: 16, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_YV12, bpp: 12, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_YVYU, bpp: 16, alignment: 0, bottom_up: false, yuv: true },
    UncompressedVideoFormat { subtype: MF_VIDEO_FORMAT_A16B16G16R16F, bpp: 64, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_RGB8, bpp: 8, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_RGB565, bpp: 16, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_RGB555, bpp: 16, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_RGB24, bpp: 24, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_RGB32, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
    UncompressedVideoFormat { subtype: MEDIASUBTYPE_ARGB32, bpp: 32, alignment: 3, bottom_up: true, yuv: false },
];

pub(crate) fn lookup_video_format(subtype: &Guid) -> Option<&'static UncompressedVideoFormat> {
    VIDEO_FORMATS.iter().find(|f| f.subtype == *subtype)
}

pub(crate) fn checked_stride_for_format(format: &UncompressedVideoFormat, width: u32) -> Option<u32> {
    let w = width as u64;
    let raw = if format.bpp < 8 {
        w.checked_mul(format.bpp as u64)? / 8
    } else if format.subtype == MF_VIDEO_FORMAT_P010 {
        w.checked_mul(2)?
    } else {
        let align = format.alignment as u64;
        let bytes = w.checked_mul((format.bpp / 8) as u64)?;
        bytes.checked_add(align)? & !align
    };
    u32::try_from(raw).ok()
}

pub(crate) fn stride_for_format(format: &UncompressedVideoFormat, width: u32) -> u32 {
    checked_stride_for_format(format, width).unwrap_or(u32::MAX)
}

pub(crate) fn is_yuv_fourcc(fourcc: u32) -> bool {
    let subtype = mediatype_guid(fourcc);
    lookup_video_format(&subtype).is_some_and(|f| f.yuv)
}

// ============================================================================
// MFGetStrideForBitmapInfoHeader / MFCalculateImageSize / MFGetPlaneSize
// ============================================================================

pub(super) unsafe fn get_stride_for_bitmap_info_header(
    fourcc: u32,
    width: u32,
    pl_stride: *mut i32,
) -> HRESULT {
    if pl_stride.is_null() {
        return E_POINTER;
    }
    let subtype = mediatype_guid(fourcc);
    let Some(format) = lookup_video_format(&subtype) else {
        std::ptr::write_unaligned(pl_stride, 0);
        return MF_E_INVALIDMEDIATYPE;
    };
    let Some(abs_stride) = checked_stride_for_format(format, width).filter(|&s| s <= i32::MAX as u32) else {
        std::ptr::write_unaligned(pl_stride, 0);
        return E_INVALIDARG;
    };
    let stride = if format.bottom_up {
        -(abs_stride as i32)
    } else {
        abs_stride as i32
    };
    std::ptr::write_unaligned(pl_stride, stride);
    S_OK
}

pub(super) unsafe fn calculate_image_size(
    guid_subtype: *const Guid,
    width: u32,
    height: u32,
    pcb_image_size: *mut u32,
) -> HRESULT {
    if pcb_image_size.is_null() {
        return E_POINTER;
    }
    if height == 0 {
        return E_INVALIDARG;
    }
    let Some(subtype) = read_guid(guid_subtype) else {
        std::ptr::write_unaligned(pcb_image_size, 0);
        return E_POINTER;
    };
    let Some(format) = lookup_video_format(&subtype) else {
        std::ptr::write_unaligned(pcb_image_size, 0);
        return E_INVALIDARG;
    };

    const FOURCC_IMC2: u32 = make_fourcc(b'I', b'M', b'C', b'2');
    const FOURCC_IMC4: u32 = make_fourcc(b'I', b'M', b'C', b'4');
    const FOURCC_NV12: u32 = make_fourcc(b'N', b'V', b'1', b'2');
    const FOURCC_YV12: u32 = make_fourcc(b'Y', b'V', b'1', b'2');
    const FOURCC_I420: u32 = make_fourcc(b'I', b'4', b'2', b'0');
    const FOURCC_IYUV: u32 = make_fourcc(b'I', b'Y', b'U', b'V');
    const FOURCC_P010: u32 = make_fourcc(b'P', b'0', b'1', b'0');
    const FOURCC_NV11: u32 = make_fourcc(b'N', b'V', b'1', b'1');

    let size = if is_mediatype_base_guid(&subtype) {
        match guid_data1(&subtype) {
            FOURCC_IMC2 | FOURCC_IMC4 | FOURCC_NV12 | FOURCC_YV12 | FOURCC_I420 | FOURCC_IYUV => {
                // 2x2 chroma subsampling: Y (w_even * h) + UV (w_even * h / 2)
                let w_even = (width.saturating_add(1)) & !1;
                (w_even as u64).saturating_mul(height as u64).saturating_mul(3) / 2
            }
            FOURCC_P010 => {
                // 16-bit 4:2:0: 2 bytes/sample * 3/2 = * 3
                let w_even = (width.saturating_add(1)) & !1;
                (w_even as u64).saturating_mul(height as u64).saturating_mul(3)
            }
            FOURCC_NV11 => {
                let w_aligned = (width.saturating_add(3)) & !3;
                (w_aligned as u64).saturating_mul(height as u64).saturating_mul(3) / 2
            }
            D3DFMT_L8 | D3DFMT_L16 | D3DFMT_D16 => {
                (width as u64)
                    .saturating_mul((format.bpp / 8) as u64)
                    .saturating_mul(height as u64)
            }
            _ => (stride_for_format(format, width) as u64).saturating_mul(height as u64),
        }
    } else {
        (stride_for_format(format, width) as u64).saturating_mul(height as u64)
    };

    if size > u32::MAX as u64 {
        std::ptr::write_unaligned(pcb_image_size, 0);
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcb_image_size, size as u32);
    S_OK
}

pub(super) unsafe fn get_plane_size(
    fourcc: u32,
    width: u32,
    height: u32,
    pdw_size: *mut u32,
) -> HRESULT {
    if pdw_size.is_null() {
        return E_POINTER;
    }
    let subtype = mediatype_guid(fourcc);
    let stride = lookup_video_format(&subtype)
        .map(|f| stride_for_format(f, width) as u64)
        .unwrap_or(0);

    const FOURCC_IMC2: u32 = make_fourcc(b'I', b'M', b'C', b'2');
    const FOURCC_IMC4: u32 = make_fourcc(b'I', b'M', b'C', b'4');
    const FOURCC_NV12: u32 = make_fourcc(b'N', b'V', b'1', b'2');
    const FOURCC_YV12: u32 = make_fourcc(b'Y', b'V', b'1', b'2');
    const FOURCC_I420: u32 = make_fourcc(b'I', b'4', b'2', b'0');
    const FOURCC_IYUV: u32 = make_fourcc(b'I', b'Y', b'U', b'V');
    const FOURCC_NV11: u32 = make_fourcc(b'N', b'V', b'1', b'1');
    const FOURCC_P010: u32 = make_fourcc(b'P', b'0', b'1', b'0');

    let size = match fourcc {
        FOURCC_IMC2
        | FOURCC_IMC4
        | FOURCC_NV12
        | FOURCC_YV12
        | FOURCC_I420
        | FOURCC_IYUV
        | FOURCC_NV11
        | FOURCC_P010 => stride.saturating_mul(height as u64).saturating_mul(3) / 2,
        _ => stride.saturating_mul(height as u64),
    };
    std::ptr::write_unaligned(pdw_size, size.min(u32::MAX as u64) as u32);
    S_OK
}

// ============================================================================
// MFCompareFullToPartialMediaType
// ============================================================================

pub(super) unsafe fn compare_full_to_partial_media_type(
    p_full_type: *mut c_void,
    p_partial_type: *mut c_void,
) -> BOOL {
    if p_full_type.is_null() || p_partial_type.is_null() {
        return FALSE;
    }
    let mut major = Guid::ZERO;
    // IMFMediaType::GetMajorType is slot 33.
    if com_call_slot(p_partial_type, 33, (&mut major as *mut Guid) as u64, 0, 0) < 0 {
        return FALSE;
    }
    let mut result: BOOL = FALSE;
    // IMFAttributes::Compare is slot 6.
    if com_call_slot(
        p_partial_type,
        6,
        p_full_type as u64,
        MF_ATTRIBUTES_MATCH_OUR_ITEMS as u64,
        (&mut result as *mut BOOL) as u64,
    ) < 0
    {
        return FALSE;
    }
    result
}

// ============================================================================
// Frame Rate <-> Average Time Per Frame & MFllMulDiv
// ============================================================================

const KNOWN_RATES: &[(u64, u32, u32)] = &[
    (417_188, 24_000, 1_001),
    (416_667, 24, 1),
    (400_000, 25, 1),
    (333_667, 30_000, 1_001),
    (333_333, 30, 1),
    (200_000, 50, 1),
    (166_833, 60_000, 1_001),
    (166_667, 60, 1),
];

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let m = a % b;
        a = b;
        b = m;
    }
    a.max(1)
}

pub(super) unsafe fn frame_rate_to_avg_time_per_frame(
    numerator: u32,
    denominator: u32,
    p_avg_time: *mut u64,
) -> HRESULT {
    if p_avg_time.is_null() {
        return E_POINTER;
    }
    if let Some(&(time, _, _)) = KNOWN_RATES
        .iter()
        .find(|&&(_, n, d)| n == numerator && d == denominator)
    {
        std::ptr::write_unaligned(p_avg_time, time);
        return S_OK;
    }
    let avg = if numerator != 0 {
        (denominator as u64).saturating_mul(10_000_000) / (numerator as u64)
    } else {
        0
    };
    std::ptr::write_unaligned(p_avg_time, avg);
    S_OK
}

pub(super) unsafe fn avg_time_per_frame_to_frame_rate(
    avg_time: u64,
    p_num: *mut u32,
    p_den: *mut u32,
) -> HRESULT {
    if p_num.is_null() || p_den.is_null() {
        return E_POINTER;
    }
    if let Some(&(_, n, d)) = KNOWN_RATES
        .iter()
        .find(|&&(t, _, _)| avg_time >= t.saturating_sub(30) && avg_time <= t.saturating_add(30))
    {
        std::ptr::write_unaligned(p_num, n);
        std::ptr::write_unaligned(p_den, d);
        return S_OK;
    }
    if avg_time != 0 {
        let clamped = avg_time.min(100_000_000);
        let g = gcd_u64(10_000_000, clamped);
        std::ptr::write_unaligned(p_num, (10_000_000 / g) as u32);
        std::ptr::write_unaligned(p_den, (clamped / g) as u32);
    } else {
        std::ptr::write_unaligned(p_num, 0);
        std::ptr::write_unaligned(p_den, 0);
    }
    S_OK
}

/// Exact 128-bit `((a * b) + d) / c` with signed overflow clamping (matching Wine 11.23 `MFllMulDiv`).
pub(super) fn ll_mul_div(a: i64, b: i64, c: i64, d: i64) -> i64 {
    if c == 0 {
        return if (a < 0) ^ (b < 0) { i64::MIN } else { i64::MAX };
    }
    let prod = (a as i128) * (b as i128);
    let numer = prod + (d as i128);
    let quot = numer / (c as i128);
    if quot > i64::MAX as i128 {
        i64::MAX
    } else if quot < i64::MIN as i128 {
        i64::MIN
    } else {
        quot as i64
    }
}

// ============================================================================
// COM Attribute Helpers on Any IMFMediaType*
// ============================================================================

#[inline]
pub(super) unsafe fn mt_get_u32(mt: *mut c_void, key: &Guid) -> Option<u32> {
    let mut val = 0u32;
    if com_call_slot(mt, 7, (key as *const Guid) as u64, (&mut val as *mut u32) as u64, 0) >= 0 {
        Some(val)
    } else {
        None
    }
}

#[inline]
pub(super) unsafe fn mt_has_item(mt: *mut c_void, key: &Guid) -> bool {
    com_call_slot(mt, 3, (key as *const Guid) as u64, 0, 0) >= 0
}

#[inline]
pub(super) unsafe fn mt_set_u32(mt: *mut c_void, key: &Guid, val: u32, hr: &mut HRESULT) {
    if *hr >= 0 {
        *hr = com_call_slot(mt, 21, (key as *const Guid) as u64, val as u64, 0);
    }
}

#[inline]
pub(super) unsafe fn mt_set_u64_pair(mt: *mut c_void, key: &Guid, high: u32, low: u32, hr: &mut HRESULT) {
    if *hr >= 0 {
        let packed = ((high as u64) << 32) | (low as u64);
        *hr = com_call_slot(mt, 22, (key as *const Guid) as u64, packed, 0);
    }
}

#[inline]
pub(super) unsafe fn mt_set_guid(mt: *mut c_void, key: &Guid, val: &Guid, hr: &mut HRESULT) {
    if *hr >= 0 {
        *hr = com_call_slot(
            mt,
            24,
            (key as *const Guid) as u64,
            (val as *const Guid) as u64,
            0,
        );
    }
}

#[inline]
pub(super) unsafe fn mt_set_blob(mt: *mut c_void, key: &Guid, data: *const u8, len: u32, hr: &mut HRESULT) {
    if *hr >= 0 {
        *hr = com_call_slot(mt, 26, (key as *const Guid) as u64, data as u64, len as u64);
    }
}

// ============================================================================
// MFInitMediaTypeFromWaveFormatEx / MFCreateWaveFormatExFromMFMediaType
// ============================================================================

pub(super) unsafe fn init_media_type_from_wave_format_ex(
    p_media_type: *mut c_void,
    p_wave_format: *const u8,
    cb_buf_size: u32,
) -> HRESULT {
    if p_media_type.is_null() || p_wave_format.is_null() {
        return E_POINTER;
    }
    let wfx_size = std::mem::size_of::<WaveFormatEx>();
    if (cb_buf_size as usize) < wfx_size {
        return E_INVALIDARG;
    }
    let wfx = std::ptr::read_unaligned(p_wave_format as *const WaveFormatEx);
    let cb_size = wfx.cb_size as usize;
    if wfx_size.saturating_add(cb_size) > cb_buf_size as usize {
        return E_INVALIDARG;
    }

    // Validate format-specific trailing headers BEFORE mutating `p_media_type` via DeleteAllItems.
    let w_format_tag = wfx.w_format_tag;
    let ext_extra = std::mem::size_of::<WaveFormatExtensible>() - wfx_size;
    let aac_extra = std::mem::size_of::<HeAacWaveInfo>() - wfx_size;
    let pre_subtype = if w_format_tag == WAVE_FORMAT_EXTENSIBLE {
        if cb_size < ext_extra {
            return E_INVALIDARG;
        }
        let wfex = std::ptr::read_unaligned(p_wave_format as *const WaveFormatExtensible);
        wfex.sub_format
    } else {
        mediatype_guid(w_format_tag as u32)
    };
    if pre_subtype == MF_AUDIO_FORMAT_AAC && cb_size < aac_extra {
        return E_INVALIDARG;
    }

    // DeleteAllItems (slot 20)
    let mut hr = com_call_slot(p_media_type, 20, 0, 0, 0);
    mt_set_guid(p_media_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO, &mut hr);

    let w_bits = wfx.w_bits_per_sample;
    let (subtype, user_data_ptr, user_data_size) = if w_format_tag == WAVE_FORMAT_EXTENSIBLE {
        let wfex = std::ptr::read_unaligned(p_wave_format as *const WaveFormatExtensible);
        let ch_mask = wfex.dw_channel_mask;
        let valid_bits = wfex.samples;
        if ch_mask != 0 {
            mt_set_u32(p_media_type, &MF_MT_AUDIO_CHANNEL_MASK, ch_mask, &mut hr);
        }
        if w_bits != 0 && valid_bits != 0 {
            mt_set_u32(
                p_media_type,
                &MF_MT_AUDIO_VALID_BITS_PER_SAMPLE,
                valid_bits as u32,
                &mut hr,
            );
        }
        let sub = wfex.sub_format;
        (
            sub,
            p_wave_format.add(std::mem::size_of::<WaveFormatExtensible>()),
            cb_size - ext_extra,
        )
    } else {
        mt_set_u32(p_media_type, &MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1, &mut hr);
        (pre_subtype, p_wave_format.add(wfx_size), cb_size)
    };

    mt_set_guid(p_media_type, &MF_MT_SUBTYPE, &subtype, &mut hr);

    let n_channels = wfx.n_channels;
    let n_samples_per_sec = wfx.n_samples_per_sec;
    let n_avg_bytes_per_sec = wfx.n_avg_bytes_per_sec;
    let n_block_align = wfx.n_block_align;

    if n_channels != 0 {
        mt_set_u32(p_media_type, &MF_MT_AUDIO_NUM_CHANNELS, n_channels as u32, &mut hr);
    }
    if n_samples_per_sec != 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_AUDIO_SAMPLES_PER_SECOND,
            n_samples_per_sec,
            &mut hr,
        );
    }
    if n_avg_bytes_per_sec != 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            n_avg_bytes_per_sec,
            &mut hr,
        );
    }
    if n_block_align != 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_AUDIO_BLOCK_ALIGNMENT,
            n_block_align as u32,
            &mut hr,
        );
    }
    if w_bits != 0 {
        mt_set_u32(p_media_type, &MF_MT_AUDIO_BITS_PER_SAMPLE, w_bits as u32, &mut hr);
    }

    if subtype == MF_AUDIO_FORMAT_PCM || subtype == MF_AUDIO_FORMAT_FLOAT {
        mt_set_u32(p_media_type, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1, &mut hr);
    }

    if subtype == MF_AUDIO_FORMAT_AAC {
        let aac_extra = std::mem::size_of::<HeAacWaveInfo>() - wfx_size;
        if cb_size < aac_extra {
            return E_INVALIDARG;
        }
        let info = std::ptr::read_unaligned(p_wave_format as *const HeAacWaveInfo);
        let profile = info.w_audio_profile_level_indication;
        let payload = info.w_payload_type;
        mt_set_u32(
            p_media_type,
            &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
            profile as u32,
            &mut hr,
        );
        mt_set_u32(p_media_type, &MF_MT_AAC_PAYLOAD_TYPE, payload as u32, &mut hr);
    }

    if user_data_size > 0 {
        mt_set_blob(
            p_media_type,
            &MF_MT_USER_DATA,
            user_data_ptr,
            user_data_size as u32,
            &mut hr,
        );
    }

    hr
}

pub(super) unsafe fn create_wave_format_ex_from_media_type(
    p_media_type: *mut c_void,
    pp_wf: *mut *mut u8,
    pcb_size: *mut u32,
    mut flags: u32,
) -> HRESULT {
    if pp_wf.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_wf as *mut *mut c_void);
    if !pcb_size.is_null() {
        std::ptr::write_unaligned(pcb_size, 0);
    }
    if p_media_type.is_null() {
        return E_POINTER;
    }

    let mut major = Guid::ZERO;
    let hr = com_call_slot(
        p_media_type,
        10, // IMFAttributes::GetGUID
        (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
        (&mut major as *mut Guid) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    let mut subtype = Guid::ZERO;
    let hr = com_call_slot(
        p_media_type,
        10,
        (&MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut subtype as *mut Guid) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if major != MF_MEDIA_TYPE_AUDIO {
        return E_INVALIDARG;
    }

    let mut user_size = 0u32;
    if com_call_slot(
        p_media_type,
        14, // IMFAttributes::GetBlobSize
        (&MF_MT_USER_DATA as *const Guid) as u64,
        (&mut user_size as *mut u32) as u64,
        0,
    ) < 0
    {
        user_size = 0;
    }

    let n_channels = mt_get_u32(p_media_type, &MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0);
    if n_channels > 2 && mt_has_item(p_media_type, &MF_MT_AUDIO_CHANNEL_MASK) {
        if mt_has_item(p_media_type, &MF_MT_AUDIO_VALID_BITS_PER_SAMPLE)
            || mt_has_item(p_media_type, &MF_MT_AUDIO_SAMPLES_PER_BLOCK)
        {
            flags = MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE;
        }
    }

    let d1 = guid_data1(&subtype);
    if (d1 >> 16) != 0 || !is_mediatype_base_guid(&subtype) {
        flags = MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE;
    }

    let wfx_size = std::mem::size_of::<WaveFormatEx>();
    let ext_extra = if flags == MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE {
        std::mem::size_of::<WaveFormatExtensible>() - wfx_size
    } else {
        0
    };

    let Some(total_size) = wfx_size
        .checked_add(ext_extra)
        .and_then(|v| v.checked_add(user_size as usize))
    else {
        return E_OUTOFMEMORY;
    };
    if total_size > u32::MAX as usize {
        return E_OUTOFMEMORY;
    }

    let mem = CoTaskMemAlloc(total_size) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_bytes(mem, 0, total_size);

    let mut wfx = WaveFormatEx {
        w_format_tag: d1 as u16,
        n_channels: n_channels as u16,
        n_samples_per_sec: mt_get_u32(p_media_type, &MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0),
        n_avg_bytes_per_sec: mt_get_u32(p_media_type, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND)
            .unwrap_or(0),
        n_block_align: mt_get_u32(p_media_type, &MF_MT_AUDIO_BLOCK_ALIGNMENT).unwrap_or(0) as u16,
        w_bits_per_sample: mt_get_u32(p_media_type, &MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0)
            as u16,
        cb_size: (user_size as usize + ext_extra).min(u16::MAX as usize) as u16,
    };

    let user_dst = if flags == MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE {
        wfx.w_format_tag = WAVE_FORMAT_EXTENSIBLE;
        let samples = mt_get_u32(p_media_type, &MF_MT_AUDIO_SAMPLES_PER_BLOCK)
            .or_else(|| mt_get_u32(p_media_type, &MF_MT_AUDIO_VALID_BITS_PER_SAMPLE))
            .unwrap_or(0) as u16;
        let ch_mask = if let Some(m) = mt_get_u32(p_media_type, &MF_MT_AUDIO_CHANNEL_MASK) {
            m
        } else if (n_channels as usize) < DEFAULT_CHANNEL_MASK.len() {
            DEFAULT_CHANNEL_MASK[n_channels as usize]
        } else {
            0
        };
        let wfex = WaveFormatExtensible {
            format: wfx,
            samples,
            dw_channel_mask: ch_mask,
            sub_format: subtype,
        };
        std::ptr::write_unaligned(mem as *mut WaveFormatExtensible, wfex);
        mem.add(std::mem::size_of::<WaveFormatExtensible>())
    } else {
        std::ptr::write_unaligned(mem as *mut WaveFormatEx, wfx);
        mem.add(wfx_size)
    };

    if user_size > 0 {
        let _ = com_call_slot_raw(
            p_media_type,
            15, // IMFAttributes::GetBlob(key, buf, buf_size, out_size)
            &[
                (&MF_MT_USER_DATA as *const Guid) as u64,
                user_dst as u64,
                user_size as u64,
                0,
            ],
        );
    }

    std::ptr::write_unaligned(pp_wf, mem);
    if !pcb_size.is_null() {
        std::ptr::write_unaligned(pcb_size, total_size as u32);
    }
    S_OK
}

// ============================================================================
// MFInitMediaTypeFromVideoInfoHeader / MFInitMediaTypeFromVideoInfoHeader2
// ============================================================================

pub(super) unsafe fn init_media_type_from_video_info_header2(
    p_media_type: *mut c_void,
    p_vih2: *const u8,
    cb_buf_size: u32,
    p_subtype: *const Guid,
) -> HRESULT {
    if p_media_type.is_null() || p_vih2.is_null() {
        return E_POINTER;
    }
    let vih2_size = std::mem::size_of::<VideoInfoHeader2Raw>();
    if (cb_buf_size as usize) < vih2_size {
        return E_INVALIDARG;
    }
    let vih = std::ptr::read_unaligned(p_vih2 as *const VideoInfoHeader2Raw);

    let subtype = if let Some(g) = read_guid(p_subtype) {
        g
    } else {
        match vih.bmi_header.bi_bit_count {
            1 => MF_VIDEO_FORMAT_RGB1,
            4 => MF_VIDEO_FORMAT_RGB4,
            8 => MF_VIDEO_FORMAT_RGB8,
            16 => MF_VIDEO_FORMAT_RGB555,
            24 => MF_VIDEO_FORMAT_RGB24,
            32 => MF_VIDEO_FORMAT_RGB32,
            _ => return E_INVALIDARG,
        }
    };

    let _ = com_call_slot(p_media_type, 20, 0, 0, 0); // DeleteAllItems

    let width = vih.bmi_header.bi_width.unsigned_abs();
    let height = vih.bmi_header.bi_height.unsigned_abs();
    let mut hr = S_OK;

    mt_set_guid(p_media_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO, &mut hr);
    mt_set_guid(p_media_type, &MF_MT_SUBTYPE, &subtype, &mut hr);
    mt_set_u64_pair(p_media_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1, &mut hr);
    if width != 0 || height != 0 {
        mt_set_u64_pair(p_media_type, &MF_MT_FRAME_SIZE, width, height, &mut hr);
    }

    let mut stride = 0i32;
    if get_stride_for_bitmap_info_header(guid_data1(&subtype), width, &mut stride) >= 0 {
        if vih.bmi_header.bi_height < 0 {
            stride = stride.wrapping_neg();
        }
        if stride != 0 {
            mt_set_u32(p_media_type, &MF_MT_DEFAULT_STRIDE, stride as u32, &mut hr);
            let mut img_sz = 0u32;
            let sample_sz = if calculate_image_size(&subtype, width, height, &mut img_sz) >= 0 {
                img_sz
            } else {
                stride.unsigned_abs().saturating_mul(height)
            };
            mt_set_u32(p_media_type, &MF_MT_SAMPLE_SIZE, sample_sz, &mut hr);
        }
        mt_set_u32(p_media_type, &MF_MT_FIXED_SIZE_SAMPLES, 1, &mut hr);
        mt_set_u32(p_media_type, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1, &mut hr);
    }

    if vih.bmi_header.bi_size_image != 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_SAMPLE_SIZE,
            vih.bmi_header.bi_size_image,
            &mut hr,
        );
    }

    if vih.rc_source.left != 0
        || vih.rc_source.top != 0
        || vih.rc_source.right != 0
        || vih.rc_source.bottom != 0
    {
        let aperture = MfVideoAreaRaw {
            offset_x: MfOffsetRaw {
                fract: 0,
                value: vih.rc_source.left as i16,
            },
            offset_y: MfOffsetRaw {
                fract: 0,
                value: vih.rc_source.top as i16,
            },
            cx: vih.rc_source.right.saturating_sub(vih.rc_source.left),
            cy: vih.rc_source.bottom.saturating_sub(vih.rc_source.top),
        };
        mt_set_u32(p_media_type, &MF_MT_PAN_SCAN_ENABLED, 1, &mut hr);
        mt_set_blob(
            p_media_type,
            &MF_MT_PAN_SCAN_APERTURE,
            (&aperture as *const MfVideoAreaRaw) as *const u8,
            std::mem::size_of::<MfVideoAreaRaw>() as u32,
            &mut hr,
        );
        mt_set_blob(
            p_media_type,
            &MF_MT_MINIMUM_DISPLAY_APERTURE,
            (&aperture as *const MfVideoAreaRaw) as *const u8,
            std::mem::size_of::<MfVideoAreaRaw>() as u32,
            &mut hr,
        );
    }

    if hr >= 0 && vih.avg_time_per_frame > 0 {
        let mut num = 0u32;
        let mut den = 0u32;
        if avg_time_per_frame_to_frame_rate(vih.avg_time_per_frame as u64, &mut num, &mut den) >= 0
        {
            mt_set_u64_pair(p_media_type, &MF_MT_FRAME_RATE, num, den, &mut hr);
        }
    }

    if (vih.dw_control_flags & AMCONTROL_COLORINFO_PRESENT) != 0 {
        let cf = vih.dw_control_flags;
        let chroma = (cf >> 8) & 0xF;
        let nominal = (cf >> 12) & 0x7;
        let matrix = (cf >> 15) & 0x7;
        let lighting = (cf >> 18) & 0xF;
        let primaries = (cf >> 22) & 0x1F;
        let transfer = (cf >> 27) & 0x1F;
        if chroma != 0 {
            mt_set_u32(p_media_type, &MF_MT_VIDEO_CHROMA_SITING, chroma, &mut hr);
        }
        if nominal != 0 {
            mt_set_u32(p_media_type, &MF_MT_VIDEO_NOMINAL_RANGE, nominal, &mut hr);
        }
        if matrix != 0 {
            mt_set_u32(p_media_type, &MF_MT_YUV_MATRIX, matrix, &mut hr);
        }
        if lighting != 0 {
            mt_set_u32(p_media_type, &MF_MT_VIDEO_LIGHTING, lighting, &mut hr);
        }
        if primaries != 0 {
            mt_set_u32(p_media_type, &MF_MT_VIDEO_PRIMARIES, primaries, &mut hr);
        }
        if transfer != 0 {
            mt_set_u32(p_media_type, &MF_MT_TRANSFER_FUNCTION, transfer, &mut hr);
        }
    }

    if (vih.dw_interlace_flags & AMINTERLACE_IS_INTERLACED) == 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_INTERLACE_MODE,
            MF_VIDEO_INTERLACE_PROGRESSIVE,
            &mut hr,
        );
    } else if (vih.dw_interlace_flags & AMINTERLACE_DISPLAY_MODE_BOB_OR_WEAVE) != 0 {
        mt_set_u32(
            p_media_type,
            &MF_MT_INTERLACE_MODE,
            MF_VIDEO_INTERLACE_MIXED_INTERLACE_OR_PROGRESSIVE,
            &mut hr,
        );
    }

    if (cb_buf_size as usize) > vih2_size {
        let extra = (cb_buf_size as usize) - vih2_size;
        mt_set_blob(
            p_media_type,
            &MF_MT_USER_DATA,
            p_vih2.add(vih2_size),
            extra as u32,
            &mut hr,
        );
    }

    hr
}

pub(super) unsafe fn init_media_type_from_video_info_header(
    p_media_type: *mut c_void,
    p_vih: *const u8,
    cb_buf_size: u32,
    p_subtype: *const Guid,
) -> HRESULT {
    if p_media_type.is_null() || p_vih.is_null() {
        return E_POINTER;
    }
    let vih_size = std::mem::size_of::<VideoInfoHeaderRaw>();
    if (cb_buf_size as usize) < vih_size {
        return E_INVALIDARG;
    }
    let vih = std::ptr::read_unaligned(p_vih as *const VideoInfoHeaderRaw);
    let vih2 = VideoInfoHeader2Raw {
        rc_source: vih.rc_source,
        rc_target: vih.rc_target,
        dw_bit_rate: vih.dw_bit_rate,
        dw_bit_error_rate: vih.dw_bit_error_rate,
        avg_time_per_frame: vih.avg_time_per_frame,
        dw_interlace_flags: 0,
        dw_copy_protect_flags: 0,
        dw_pict_aspect_ratio_x: 0,
        dw_pict_aspect_ratio_y: 0,
        dw_control_flags: 0,
        dw_reserved2: 0,
        bmi_header: vih.bmi_header,
    };
    let mut hr = init_media_type_from_video_info_header2(
        p_media_type,
        (&vih2 as *const VideoInfoHeader2Raw) as *const u8,
        std::mem::size_of::<VideoInfoHeader2Raw>() as u32,
        p_subtype,
    );
    if (cb_buf_size as usize) > vih_size {
        let extra = (cb_buf_size as usize) - vih_size;
        mt_set_blob(
            p_media_type,
            &MF_MT_USER_DATA,
            p_vih.add(vih_size),
            extra as u32,
            &mut hr,
        );
    }
    hr
}

// MFMapDX9FormatToDXGIFormat and MFMapDXGIFormatToDX9Format from Wine 12.0-rc2,
// dlls/mfplat/mediatype.c, Copyright 2017 Alistair Leslie-Hughes, LGPL-2.1-or-later.
// Only one-to-one mappings belong here. The asymmetric depth and sRGB cases follow.
const DX9_DXGI_FORMATS: &[(u32, u32)] = &[
    (116, 2), // A32B32G32R32F
    (D3DFMT_A16B16G16R16F, 10),
    (36, 11), // A16B16G16R16
    (110, 13), // Q16W16V16U16
    (115, 16), // G32R32F
    (D3DFMT_A2B10G10R10, 24),
    (D3DFMT_A8B8G8R8, 28),
    (63, 31), // Q8W8V8U8
    (112, 34), // G16R16F
    (34, 35), // G16R16
    (64, 37), // V16U16
    (82, 40), // D32F_LOCKABLE
    (114, 41), // R32F
    (75, 45), // D24S8
    (60, 51), // V8U8
    (111, 54), // R16F
    (D3DFMT_L16, 56),
    (D3DFMT_L8, 61),
    (28, 65), // A8
    (u32::from_le_bytes(*b"DXT1"), 71),
    (u32::from_le_bytes(*b"DXT2"), 74),
    (u32::from_le_bytes(*b"DXT4"), 77),
    (D3DFMT_A8R8G8B8, 87),
    (D3DFMT_X8R8G8B8, 88),
    (u32::from_le_bytes(*b"AYUV"), 100),
    (u32::from_le_bytes(*b"Y410"), 101),
    (u32::from_le_bytes(*b"Y416"), 102),
    (u32::from_le_bytes(*b"NV12"), 103),
    (u32::from_le_bytes(*b"P010"), 104),
    (u32::from_le_bytes(*b"P016"), 105),
    (u32::from_le_bytes(*b"420O"), 106),
    (u32::from_le_bytes(*b"YUY2"), 107),
    (u32::from_le_bytes(*b"Y210"), 108),
    (u32::from_le_bytes(*b"Y216"), 109),
    (u32::from_le_bytes(*b"NV11"), 110),
    (u32::from_le_bytes(*b"AI44"), 111),
    (u32::from_le_bytes(*b"IA44"), 112),
    (D3DFMT_P8, 113),
    (40, 114), // A8P8
];

pub(super) fn map_dxgi_to_dx9(format: u32) -> u32 {
    let canonical = match format {
        55 => return 70, // D16_UNORM -> D16_LOCKABLE (one way)
        29 | 91 => 87,
        93 => 88,
        72 | 75 | 78 => format - 1,
        _ => format,
    };
    DX9_DXGI_FORMATS
        .iter()
        .find(|&&(_, dxgi)| dxgi == canonical)
        .map_or(0, |&(dx9, _)| dx9)
}

pub(super) fn map_dx9_to_dxgi(format: u32) -> u32 {
    DX9_DXGI_FORMATS
        .iter()
        .find(|&&(dx9, _)| dx9 == format)
        .map_or(0, |&(_, dxgi)| dxgi)
}
