//! `colorcnv.dll` — Windows Media Color Converter DMO / MFT (`CLSID_CColorConvertDMO`).
//!
//! Ported from Wine 11.23 `dlls/colorcnv/` (LGPL-2.1-or-later).
//!
//! Implements both `IMediaObject` (DMO) and `IMFTransform` (MFT), plus
//! `IPropertyStore` and `IPropertyBag`, backed by pure-Rust BT.601 studio-swing
//! pixel conversion kernels supporting `RGB32`, `ARGB32`, `RGB24`, `RGB565`,
//! `RGB555`, `NV12`, `I420`, `IYUV`, `YV12`, `YUY2`, `UYVY`, and `AYUV`.
//!
//! Also exposes `pub(crate)` DMO/MFT wire structures, media-type helpers, and
//! pixel conversion routines shared by `vidreszr`, `mp3dmod`, and `wmadmod`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::iyuv_32::{rgb_to_yuv_bt601, yuv_to_rgb_bt601};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};
use crate::misc::mfplat::format_helpers::{
    D3DFMT_A8R8G8B8, D3DFMT_R5G6B5, D3DFMT_R8G8B8, D3DFMT_X1R5G5B5, D3DFMT_X8R8G8B8,
    MEDIASUBTYPE_ARGB32, MEDIASUBTYPE_RGB24, MEDIASUBTYPE_RGB32, MEDIASUBTYPE_RGB555,
    MEDIASUBTYPE_RGB565, MF_MEDIA_TYPE_VIDEO, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE,
    MF_VIDEO_FORMAT_ARGB32, MF_VIDEO_FORMAT_AYUV, MF_VIDEO_FORMAT_I420, MF_VIDEO_FORMAT_IYUV,
    MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_RGB24, MF_VIDEO_FORMAT_RGB32, MF_VIDEO_FORMAT_RGB555,
    MF_VIDEO_FORMAT_RGB565, MF_VIDEO_FORMAT_UYVY, MF_VIDEO_FORMAT_YUY2, MF_VIDEO_FORMAT_YV12,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    IID_IMFMediaBuffer, IID_IMFMediaType, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER,
    MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::msrle32::{make_fourcc, BitmapInfoHeader, BI_BITFIELDS, BI_RGB};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::from_wide;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub(crate) const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub(crate) const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs, IIDs, Error Codes & Shared DMO / MFT Constants
// ============================================================================

pub const CLSID_CColorConvertDMO: Guid = guid("98230571-0087-4204-b020-3282538e57d3");

pub(crate) const IID_IMediaObject: Guid = guid("d8ad0f58-5494-4102-97c5-ec798e59bcf4");
#[allow(dead_code)]
pub(crate) const IID_IMediaBuffer: Guid = guid("59eff8b9-938c-4a26-82f2-95cb84cdc837");
pub(crate) const IID_IPropertyStore: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
pub(crate) const IID_IPropertyBag: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");

pub(crate) const FORMAT_VIDEO_INFO: Guid = guid("05589f80-c356-11ce-bf01-00aa0055595a");
pub(crate) const FORMAT_VIDEO_INFO2: Guid = guid("f72a76a0-eb0a-11d0-ace4-0000c0cc16ba");
pub(crate) const FORMAT_WAVE_FORMAT_EX: Guid = guid("05589f81-c356-11ce-bf01-00aa0055595a");

// DMO HRESULTs (mediaerr.h)
pub(crate) const DMO_E_INVALIDSTREAMINDEX: HRESULT = 0x8004_0201u32 as HRESULT;
pub(crate) const DMO_E_INVALIDTYPE: HRESULT = 0x8004_0202u32 as HRESULT;
pub(crate) const DMO_E_TYPE_NOT_SET: HRESULT = 0x8004_0203u32 as HRESULT;
pub(crate) const DMO_E_NOTACCEPTING: HRESULT = 0x8004_0204u32 as HRESULT;
pub(crate) const DMO_E_TYPE_NOT_ACCEPTED: HRESULT = 0x8004_0205u32 as HRESULT;
pub(crate) const DMO_E_NO_MORE_ITEMS: HRESULT = 0x8004_0206u32 as HRESULT;

// DMO flags
pub(crate) const DMO_INPUT_STREAMF_WHOLE_SAMPLES: u32 = 0x0000_0001;
pub(crate) const DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER: u32 = 0x0000_0002;
pub(crate) const DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE: u32 = 0x0000_0004;
pub(crate) const DMO_OUTPUT_STREAMF_WHOLE_SAMPLES: u32 = 0x0000_0001;
pub(crate) const DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER: u32 = 0x0000_0002;
pub(crate) const DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE: u32 = 0x0000_0004;
pub(crate) const DMO_INPUT_STATUSF_ACCEPT_DATA: u32 = 0x0000_0001;
pub(crate) const DMO_SET_TYPEF_TEST_ONLY: u32 = 0x0000_0001;
pub(crate) const DMO_SET_TYPEF_CLEAR: u32 = 0x0000_0002;
pub(crate) const DMO_INPUT_DATA_BUFFERF_SYNCPOINT: u32 = 0x0000_0001;
pub(crate) const DMO_INPUT_DATA_BUFFERF_TIME: u32 = 0x0000_0002;
pub(crate) const DMO_INPUT_DATA_BUFFERF_TIMELENGTH: u32 = 0x0000_0004;
pub(crate) const DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT: u32 = 0x0000_0001;
pub(crate) const DMO_OUTPUT_DATA_BUFFERF_TIME: u32 = 0x0000_0002;
pub(crate) const DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH: u32 = 0x0000_0004;
pub(crate) const DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE: u32 = 0x0100_0000;
pub(crate) const DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER: u32 = 0x0000_0001;

// MFT flags
pub(crate) const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
pub(crate) const MFT_INPUT_STREAM_WHOLE_SAMPLES: u32 = 0x0000_0001;
pub(crate) const MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER: u32 = 0x0000_0002;
pub(crate) const MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE: u32 = 0x0000_0004;
pub(crate) const MFT_OUTPUT_STREAM_WHOLE_SAMPLES: u32 = 0x0000_0001;
pub(crate) const MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER: u32 = 0x0000_0002;
pub(crate) const MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE: u32 = 0x0000_0004;
pub(crate) const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x0000_0200;
pub(crate) const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
pub(crate) const MFT_OUTPUT_STATUS_SAMPLE_READY: u32 = 0x0000_0001;
pub(crate) const MFT_PROCESS_OUTPUT_STATUS_NEW_STREAMS: u32 = 0x0000_0100;
pub(crate) const MFT_OUTPUT_DATA_BUFFER_INCOMPLETE: u32 = 0x0100_0000;

// DMO-style RGB subtypes (D3DFMT_* with DirectShow RGB base GUID)
#[inline]
const fn dmo_rgb_guid(d3dfmt: u32) -> Guid {
    Guid {
        d1: d3dfmt,
        d2: 0x524F,
        d3: 0x11CE,
        d4: [0x9F, 0x53, 0x00, 0x20, 0xAF, 0x0B, 0xA7, 0x70],
    }
}

const DMO_VIDEO_RGB24: Guid = dmo_rgb_guid(D3DFMT_R8G8B8);
const DMO_VIDEO_ARGB32: Guid = dmo_rgb_guid(D3DFMT_A8R8G8B8);
const DMO_VIDEO_RGB32: Guid = dmo_rgb_guid(D3DFMT_X8R8G8B8);
const DMO_VIDEO_RGB565: Guid = dmo_rgb_guid(D3DFMT_R5G6B5);
const DMO_VIDEO_RGB555: Guid = dmo_rgb_guid(D3DFMT_X1R5G5B5);

// ============================================================================
// Wire Structures (mediaobj.idl / mftransform.idl / amvideo.h / propsys.idl)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct DmoMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub b_fixed_size_samples: BOOL,
    pub b_temporal_compression: BOOL,
    pub l_sample_size: u32,
    pub formattype: Guid,
    pub p_unk: *mut c_void,
    pub cb_format: u32,
    pub pb_format: *mut u8,
}
const _: () = assert!(std::mem::size_of::<DmoMediaType>() == 88);

impl Default for DmoMediaType {
    fn default() -> Self {
        Self {
            majortype: Guid::ZERO,
            subtype: Guid::ZERO,
            b_fixed_size_samples: 0,
            b_temporal_compression: 0,
            l_sample_size: 0,
            formattype: Guid::ZERO,
            p_unk: ptr::null_mut(),
            cb_format: 0,
            pb_format: ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct DmoOutputDataBuffer {
    pub p_buffer: *mut c_void,
    pub dw_status: u32,
    pub rt_timestamp: i64,
    pub rt_timelength: i64,
}
const _: () = assert!(std::mem::size_of::<DmoOutputDataBuffer>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct MftInputStreamInfo {
    pub hns_max_latency: i64,
    pub dw_flags: u32,
    pub cb_size: u32,
    pub cb_max_lookahead: u32,
    pub cb_alignment: u32,
}
const _: () = assert!(std::mem::size_of::<MftInputStreamInfo>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VideoInfoHeader {
    pub rc_source: [i32; 4],
    pub rc_target: [i32; 4],
    pub dw_bit_rate: u32,
    pub dw_bit_error_rate: u32,
    pub avg_time_per_frame: i64,
    pub bmi_header: BitmapInfoHeader,
}
const _: () = assert!(std::mem::size_of::<VideoInfoHeader>() == 88);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VideoInfoHeader2 {
    pub rc_source: [i32; 4],
    pub rc_target: [i32; 4],
    pub dw_bit_rate: u32,
    pub dw_bit_error_rate: u32,
    pub avg_time_per_frame: i64,
    pub dw_interlace_flags: u32,
    pub dw_copy_protect_flags: u32,
    pub dw_pict_aspect_ratio_x: u32,
    pub dw_pict_aspect_ratio_y: u32,
    pub dw_control_flags: u32,
    pub dw_reserved2: u32,
    pub bmi_header: BitmapInfoHeader,
}
const _: () = assert!(std::mem::size_of::<VideoInfoHeader2>() == 112);

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PropertyKey {
    pub fmtid: Guid,
    pub pid: u32,
}
const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct PropVariantRaw {
    pub vt: u16,
    pub w_reserved1: u16,
    pub w_reserved2: u16,
    pub w_reserved3: u16,
    pub val1: u64,
    pub val2: u64,
}
const _: () = assert!(std::mem::size_of::<PropVariantRaw>() == 24);

// ============================================================================
// Video Pixel Format & Pure-Rust Conversion Kernels
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoPixelFormat {
    Rgb32,
    Argb32,
    Rgb24,
    Rgb565,
    Rgb555,
    Nv12,
    I420,
    Iyuv,
    Yv12,
    Yuy2,
    Uyvy,
    Ayuv,
}

pub(crate) const SUPPORTED_VIDEO_FORMATS: &[VideoPixelFormat] = &[
    VideoPixelFormat::Yv12,
    VideoPixelFormat::I420,
    VideoPixelFormat::Iyuv,
    VideoPixelFormat::Nv12,
    VideoPixelFormat::Yuy2,
    VideoPixelFormat::Uyvy,
    VideoPixelFormat::Ayuv,
    VideoPixelFormat::Rgb32,
    VideoPixelFormat::Argb32,
    VideoPixelFormat::Rgb24,
    VideoPixelFormat::Rgb565,
    VideoPixelFormat::Rgb555,
];

impl VideoPixelFormat {
    pub(crate) fn from_subtype(g: &Guid) -> Option<Self> {
        if *g == MF_VIDEO_FORMAT_RGB32 || *g == MEDIASUBTYPE_RGB32 || *g == DMO_VIDEO_RGB32 {
            Some(Self::Rgb32)
        } else if *g == MF_VIDEO_FORMAT_ARGB32
            || *g == MEDIASUBTYPE_ARGB32
            || *g == DMO_VIDEO_ARGB32
        {
            Some(Self::Argb32)
        } else if *g == MF_VIDEO_FORMAT_RGB24 || *g == MEDIASUBTYPE_RGB24 || *g == DMO_VIDEO_RGB24
        {
            Some(Self::Rgb24)
        } else if *g == MF_VIDEO_FORMAT_RGB565
            || *g == MEDIASUBTYPE_RGB565
            || *g == DMO_VIDEO_RGB565
        {
            Some(Self::Rgb565)
        } else if *g == MF_VIDEO_FORMAT_RGB555
            || *g == MEDIASUBTYPE_RGB555
            || *g == DMO_VIDEO_RGB555
        {
            Some(Self::Rgb555)
        } else if *g == MF_VIDEO_FORMAT_NV12 {
            Some(Self::Nv12)
        } else if *g == MF_VIDEO_FORMAT_I420 {
            Some(Self::I420)
        } else if *g == MF_VIDEO_FORMAT_IYUV {
            Some(Self::Iyuv)
        } else if *g == MF_VIDEO_FORMAT_YV12 {
            Some(Self::Yv12)
        } else if *g == MF_VIDEO_FORMAT_YUY2 {
            Some(Self::Yuy2)
        } else if *g == MF_VIDEO_FORMAT_UYVY {
            Some(Self::Uyvy)
        } else if *g == MF_VIDEO_FORMAT_AYUV {
            Some(Self::Ayuv)
        } else {
            None
        }
    }

    pub(crate) fn mf_subtype(self) -> Guid {
        match self {
            Self::Rgb32 => MF_VIDEO_FORMAT_RGB32,
            Self::Argb32 => MF_VIDEO_FORMAT_ARGB32,
            Self::Rgb24 => MF_VIDEO_FORMAT_RGB24,
            Self::Rgb565 => MF_VIDEO_FORMAT_RGB565,
            Self::Rgb555 => MF_VIDEO_FORMAT_RGB555,
            Self::Nv12 => MF_VIDEO_FORMAT_NV12,
            Self::I420 => MF_VIDEO_FORMAT_I420,
            Self::Iyuv => MF_VIDEO_FORMAT_IYUV,
            Self::Yv12 => MF_VIDEO_FORMAT_YV12,
            Self::Yuy2 => MF_VIDEO_FORMAT_YUY2,
            Self::Uyvy => MF_VIDEO_FORMAT_UYVY,
            Self::Ayuv => MF_VIDEO_FORMAT_AYUV,
        }
    }

    pub(crate) fn dmo_subtype(self) -> Guid {
        match self {
            Self::Rgb32 => MEDIASUBTYPE_RGB32,
            Self::Argb32 => MEDIASUBTYPE_ARGB32,
            Self::Rgb24 => MEDIASUBTYPE_RGB24,
            Self::Rgb565 => MEDIASUBTYPE_RGB565,
            Self::Rgb555 => MEDIASUBTYPE_RGB555,
            _ => self.mf_subtype(),
        }
    }

    pub(crate) fn is_rgb(self) -> bool {
        matches!(
            self,
            Self::Rgb32 | Self::Argb32 | Self::Rgb24 | Self::Rgb565 | Self::Rgb555
        )
    }

    pub(crate) fn min_row_bytes(self, width: usize) -> Option<usize> {
        match self {
            Self::Rgb32 | Self::Argb32 | Self::Ayuv => width.checked_mul(4),
            Self::Rgb24 => width.checked_mul(3),
            Self::Rgb565 | Self::Rgb555 | Self::Yuy2 | Self::Uyvy => width.checked_mul(2),
            Self::Nv12 | Self::I420 | Self::Iyuv | Self::Yv12 => Some(width),
        }
    }

    pub(crate) fn default_stride_checked(self, width: usize) -> Option<usize> {
        match self {
            Self::Rgb32 | Self::Argb32 | Self::Ayuv => width.checked_mul(4),
            Self::Rgb24 => width.checked_mul(3)?.checked_add(3).map(|n| n & !3),
            Self::Rgb565 | Self::Rgb555 => width.checked_mul(2)?.checked_add(3).map(|n| n & !3),
            Self::Yuy2 | Self::Uyvy => width.checked_mul(2),
            Self::Nv12 | Self::I420 | Self::Iyuv | Self::Yv12 => Some(width),
        }
    }

    pub(crate) fn default_stride(self, width: usize) -> usize {
        self.default_stride_checked(width).unwrap_or(0)
    }

    pub(crate) fn frame_size_checked(self, height: usize, stride: usize) -> Option<usize> {
        match self {
            Self::Rgb32
            | Self::Argb32
            | Self::Rgb24
            | Self::Rgb565
            | Self::Rgb555
            | Self::Yuy2
            | Self::Uyvy
            | Self::Ayuv => stride.checked_mul(height),
            Self::Nv12 => {
                let y_size = stride.checked_mul(height)?;
                let uv_size = stride.checked_mul(height / 2)?;
                y_size.checked_add(uv_size)
            }
            Self::I420 | Self::Iyuv | Self::Yv12 => {
                let y_size = stride.checked_mul(height)?;
                let c_size = (stride / 2).checked_mul(height / 2)?;
                y_size.checked_add(c_size)?.checked_add(c_size)
            }
        }
    }

    pub(crate) fn bi_bit_count(self) -> u16 {
        match self {
            Self::Rgb32 | Self::Argb32 | Self::Ayuv => 32,
            Self::Rgb24 => 24,
            Self::Rgb565 | Self::Rgb555 | Self::Yuy2 | Self::Uyvy => 16,
            Self::Nv12 | Self::I420 | Self::Iyuv | Self::Yv12 => 12,
        }
    }

    pub(crate) fn bi_compression(self) -> u32 {
        match self {
            Self::Rgb32 | Self::Argb32 | Self::Rgb24 | Self::Rgb555 => BI_RGB,
            Self::Rgb565 => BI_BITFIELDS,
            Self::Nv12 => make_fourcc(b'N', b'V', b'1', b'2'),
            Self::I420 => make_fourcc(b'I', b'4', b'2', b'0'),
            Self::Iyuv => make_fourcc(b'I', b'Y', b'U', b'V'),
            Self::Yv12 => make_fourcc(b'Y', b'V', b'1', b'2'),
            Self::Yuy2 => make_fourcc(b'Y', b'U', b'Y', b'2'),
            Self::Uyvy => make_fourcc(b'U', b'Y', b'V', b'Y'),
            Self::Ayuv => make_fourcc(b'A', b'Y', b'U', b'V'),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VideoStreamSpec {
    pub format: VideoPixelFormat,
    pub subtype: Guid,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub top_down: bool,
    pub rc_source: [i32; 4],
    pub rc_target: [i32; 4],
    pub frame_rate: u64,
    pub pixel_aspect: u64,
    pub avg_time_per_frame: i64,
}

impl VideoStreamSpec {
    pub(crate) fn frame_byte_size_checked(&self) -> Option<usize> {
        let min_row = self.format.min_row_bytes(self.width)?;
        if self.width == 0 || self.height == 0 || self.stride < min_row {
            return None;
        }
        self.format.frame_size_checked(self.height, self.stride)
    }

    pub(crate) fn frame_byte_size(&self) -> usize {
        self.frame_byte_size_checked().unwrap_or(0)
    }
}

/// Decode any supported video format into a tightly packed top-down RGBA8 buffer (`w * h * 4`).
pub(crate) fn decode_frame_to_rgba(spec: &VideoStreamSpec, src: &[u8]) -> Option<Vec<u8>> {
    let w = spec.width;
    let h = spec.height;
    let stride = spec.stride;
    let min_row = spec.format.min_row_bytes(w)?;
    if w == 0 || h == 0 || stride < min_row {
        return None;
    }
    let needed = spec.format.frame_size_checked(h, stride)?;
    if src.len() < needed {
        return None;
    }
    let rgba_len = w.checked_mul(h)?.checked_mul(4)?;
    let mut rgba = vec![0u8; rgba_len];

    match spec.format {
        VideoPixelFormat::Rgb32 | VideoPixelFormat::Argb32 => {
            let keep_alpha = spec.format == VideoPixelFormat::Argb32;
            for y in 0..h {
                let src_row = if spec.top_down { y } else { h - 1 - y };
                let row = &src[src_row * stride..src_row * stride + w * 4];
                for x in 0..w {
                    let b = row[x * 4];
                    let g = row[x * 4 + 1];
                    let r = row[x * 4 + 2];
                    let a = if keep_alpha { row[x * 4 + 3] } else { 0xFF };
                    let o = (y * w + x) * 4;
                    rgba[o] = r;
                    rgba[o + 1] = g;
                    rgba[o + 2] = b;
                    rgba[o + 3] = a;
                }
            }
        }
        VideoPixelFormat::Rgb24 => {
            for y in 0..h {
                let src_row = if spec.top_down { y } else { h - 1 - y };
                let row = &src[src_row * stride..src_row * stride + w * 3];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    rgba[o] = row[x * 3 + 2];
                    rgba[o + 1] = row[x * 3 + 1];
                    rgba[o + 2] = row[x * 3];
                    rgba[o + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::Rgb565 => {
            for y in 0..h {
                let src_row = if spec.top_down { y } else { h - 1 - y };
                let row = &src[src_row * stride..src_row * stride + w * 2];
                for x in 0..w {
                    let c = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let b5 = (c & 0x1F) as u8;
                    let g6 = ((c >> 5) & 0x3F) as u8;
                    let r5 = ((c >> 11) & 0x1F) as u8;
                    let o = (y * w + x) * 4;
                    rgba[o] = (r5 << 3) | (r5 >> 2);
                    rgba[o + 1] = (g6 << 2) | (g6 >> 4);
                    rgba[o + 2] = (b5 << 3) | (b5 >> 2);
                    rgba[o + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::Rgb555 => {
            for y in 0..h {
                let src_row = if spec.top_down { y } else { h - 1 - y };
                let row = &src[src_row * stride..src_row * stride + w * 2];
                for x in 0..w {
                    let c = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let b5 = (c & 0x1F) as u8;
                    let g5 = ((c >> 5) & 0x1F) as u8;
                    let r5 = ((c >> 10) & 0x1F) as u8;
                    let o = (y * w + x) * 4;
                    rgba[o] = (r5 << 3) | (r5 >> 2);
                    rgba[o + 1] = (g5 << 3) | (g5 >> 2);
                    rgba[o + 2] = (b5 << 3) | (b5 >> 2);
                    rgba[o + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::Nv12 => {
            let y_plane = &src[0..stride * h];
            let uv_plane = &src[stride * h..];
            for y in 0..h {
                let cy = y / 2;
                for x in 0..w {
                    let yv = y_plane[y * stride + x];
                    let uv_off = cy * stride + (x & !1);
                    let uv = uv_plane.get(uv_off).copied().unwrap_or(128);
                    let vv = uv_plane.get(uv_off + 1).copied().unwrap_or(128);
                    let (r, g, b) = yuv_to_rgb_bt601(yv, uv, vv);
                    let o = (y * w + x) * 4;
                    rgba[o] = r;
                    rgba[o + 1] = g;
                    rgba[o + 2] = b;
                    rgba[o + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::I420 | VideoPixelFormat::Iyuv | VideoPixelFormat::Yv12 => {
            let y_size = stride * h;
            let c_stride = stride / 2;
            let c_h = h / 2;
            let c_size = c_stride * c_h;
            let y_plane = &src[0..y_size];
            let (u_plane, v_plane) = if spec.format == VideoPixelFormat::Yv12 {
                (&src[y_size + c_size..], &src[y_size..y_size + c_size])
            } else {
                (&src[y_size..y_size + c_size], &src[y_size + c_size..])
            };
            for y in 0..h {
                let cy = (y / 2).min(c_h.saturating_sub(1));
                for x in 0..w {
                    let cx = (x / 2).min(c_stride.saturating_sub(1));
                    let yv = y_plane[y * stride + x];
                    let uv = u_plane.get(cy * c_stride + cx).copied().unwrap_or(128);
                    let vv = v_plane.get(cy * c_stride + cx).copied().unwrap_or(128);
                    let (r, g, b) = yuv_to_rgb_bt601(yv, uv, vv);
                    let o = (y * w + x) * 4;
                    rgba[o] = r;
                    rgba[o + 1] = g;
                    rgba[o + 2] = b;
                    rgba[o + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::Yuy2 | VideoPixelFormat::Uyvy => {
            let is_yuy2 = spec.format == VideoPixelFormat::Yuy2;
            for y in 0..h {
                let row = &src[y * stride..];
                for pair in 0..(w / 2) {
                    let b0 = row[pair * 4];
                    let b1 = row[pair * 4 + 1];
                    let b2 = row[pair * 4 + 2];
                    let b3 = row[pair * 4 + 3];
                    let (y0, y1, u, v) = if is_yuy2 {
                        (b0, b2, b1, b3)
                    } else {
                        (b1, b3, b0, b2)
                    };
                    let (r0, g0, b0_rgb) = yuv_to_rgb_bt601(y0, u, v);
                    let (r1, g1, b1_rgb) = yuv_to_rgb_bt601(y1, u, v);
                    let o0 = (y * w + pair * 2) * 4;
                    rgba[o0] = r0;
                    rgba[o0 + 1] = g0;
                    rgba[o0 + 2] = b0_rgb;
                    rgba[o0 + 3] = 0xFF;
                    let o1 = o0 + 4;
                    rgba[o1] = r1;
                    rgba[o1 + 1] = g1;
                    rgba[o1 + 2] = b1_rgb;
                    rgba[o1 + 3] = 0xFF;
                }
            }
        }
        VideoPixelFormat::Ayuv => {
            for y in 0..h {
                let row = &src[y * stride..];
                for x in 0..w {
                    let vv = row[x * 4];
                    let uv = row[x * 4 + 1];
                    let yv = row[x * 4 + 2];
                    let a = row[x * 4 + 3];
                    let (r, g, b) = yuv_to_rgb_bt601(yv, uv, vv);
                    let o = (y * w + x) * 4;
                    rgba[o] = r;
                    rgba[o + 1] = g;
                    rgba[o + 2] = b;
                    rgba[o + 3] = a;
                }
            }
        }
    }

    Some(rgba)
}

/// Encode a tightly packed top-down RGBA8 buffer (`w * h * 4`) into any supported output format.
pub(crate) fn encode_rgba_to_frame(spec: &VideoStreamSpec, rgba: &[u8], dst: &mut [u8]) -> bool {
    let w = spec.width;
    let h = spec.height;
    let stride = spec.stride;
    let Some(min_row) = spec.format.min_row_bytes(w) else {
        return false;
    };
    if w == 0 || h == 0 || stride < min_row {
        return false;
    }
    let Some(needed) = spec.format.frame_size_checked(h, stride) else {
        return false;
    };
    let Some(rgba_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    if rgba.len() < rgba_len || dst.len() < needed {
        return false;
    }

    match spec.format {
        VideoPixelFormat::Rgb32 | VideoPixelFormat::Argb32 => {
            let keep_alpha = spec.format == VideoPixelFormat::Argb32;
            for y in 0..h {
                let dst_row = if spec.top_down { y } else { h - 1 - y };
                let row = &mut dst[dst_row * stride..dst_row * stride + w * 4];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    row[x * 4] = rgba[o + 2];
                    row[x * 4 + 1] = rgba[o + 1];
                    row[x * 4 + 2] = rgba[o];
                    row[x * 4 + 3] = if keep_alpha { rgba[o + 3] } else { 0xFF };
                }
            }
        }
        VideoPixelFormat::Rgb24 => {
            for y in 0..h {
                let dst_row = if spec.top_down { y } else { h - 1 - y };
                let row = &mut dst[dst_row * stride..dst_row * stride + w * 3];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    row[x * 3] = rgba[o + 2];
                    row[x * 3 + 1] = rgba[o + 1];
                    row[x * 3 + 2] = rgba[o];
                }
            }
        }
        VideoPixelFormat::Rgb565 => {
            for y in 0..h {
                let dst_row = if spec.top_down { y } else { h - 1 - y };
                let row = &mut dst[dst_row * stride..dst_row * stride + w * 2];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    let packed = (((rgba[o] >> 3) as u16) << 11)
                        | (((rgba[o + 1] >> 2) as u16) << 5)
                        | ((rgba[o + 2] >> 3) as u16);
                    let le = packed.to_le_bytes();
                    row[x * 2] = le[0];
                    row[x * 2 + 1] = le[1];
                }
            }
        }
        VideoPixelFormat::Rgb555 => {
            for y in 0..h {
                let dst_row = if spec.top_down { y } else { h - 1 - y };
                let row = &mut dst[dst_row * stride..dst_row * stride + w * 2];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    let packed = (((rgba[o] >> 3) as u16) << 10)
                        | (((rgba[o + 1] >> 3) as u16) << 5)
                        | ((rgba[o + 2] >> 3) as u16);
                    let le = packed.to_le_bytes();
                    row[x * 2] = le[0];
                    row[x * 2 + 1] = le[1];
                }
            }
        }
        VideoPixelFormat::Nv12 => {
            let y_size = stride * h;
            let (y_plane, uv_plane) = dst.split_at_mut(y_size);
            for by in 0..(h / 2) {
                for bx in 0..(w / 2) {
                    let mut u_sum = 0u32;
                    let mut v_sum = 0u32;
                    for sy in 0..2 {
                        for sx in 0..2 {
                            let px = bx * 2 + sx;
                            let py = by * 2 + sy;
                            let o = (py * w + px) * 4;
                            let (yv, uv, vv) = rgb_to_yuv_bt601(rgba[o], rgba[o + 1], rgba[o + 2]);
                            y_plane[py * stride + px] = yv;
                            u_sum += uv as u32;
                            v_sum += vv as u32;
                        }
                    }
                    let uv_off = by * stride + bx * 2;
                    if uv_off + 1 < uv_plane.len() {
                        uv_plane[uv_off] = ((u_sum + 2) / 4) as u8;
                        uv_plane[uv_off + 1] = ((v_sum + 2) / 4) as u8;
                    }
                }
            }
        }
        VideoPixelFormat::I420 | VideoPixelFormat::Iyuv | VideoPixelFormat::Yv12 => {
            let y_size = stride * h;
            let c_stride = stride / 2;
            let c_size = c_stride * (h / 2);
            let (y_plane, chroma) = dst.split_at_mut(y_size);
            let (p1, p2) = chroma.split_at_mut(c_size);
            let (u_plane, v_plane) = if spec.format == VideoPixelFormat::Yv12 {
                (p2, p1)
            } else {
                (p1, p2)
            };
            for by in 0..(h / 2) {
                for bx in 0..(w / 2) {
                    let mut u_sum = 0u32;
                    let mut v_sum = 0u32;
                    for sy in 0..2 {
                        for sx in 0..2 {
                            let px = bx * 2 + sx;
                            let py = by * 2 + sy;
                            let o = (py * w + px) * 4;
                            let (yv, uv, vv) = rgb_to_yuv_bt601(rgba[o], rgba[o + 1], rgba[o + 2]);
                            y_plane[py * stride + px] = yv;
                            u_sum += uv as u32;
                            v_sum += vv as u32;
                        }
                    }
                    let c_off = by * c_stride + bx;
                    if c_off < u_plane.len() && c_off < v_plane.len() {
                        u_plane[c_off] = ((u_sum + 2) / 4) as u8;
                        v_plane[c_off] = ((v_sum + 2) / 4) as u8;
                    }
                }
            }
        }
        VideoPixelFormat::Yuy2 | VideoPixelFormat::Uyvy => {
            let is_yuy2 = spec.format == VideoPixelFormat::Yuy2;
            for y in 0..h {
                let row = &mut dst[y * stride..];
                for pair in 0..(w / 2) {
                    let o0 = (y * w + pair * 2) * 4;
                    let o1 = o0 + 4;
                    let (y0, u0, v0) = rgb_to_yuv_bt601(rgba[o0], rgba[o0 + 1], rgba[o0 + 2]);
                    let (y1, u1, v1) = rgb_to_yuv_bt601(rgba[o1], rgba[o1 + 1], rgba[o1 + 2]);
                    let u = ((u0 as u16 + u1 as u16 + 1) / 2) as u8;
                    let v = ((v0 as u16 + v1 as u16 + 1) / 2) as u8;
                    let bytes = if is_yuy2 {
                        [y0, u, y1, v]
                    } else {
                        [u, y0, v, y1]
                    };
                    row[pair * 4..pair * 4 + 4].copy_from_slice(&bytes);
                }
            }
        }
        VideoPixelFormat::Ayuv => {
            for y in 0..h {
                let row = &mut dst[y * stride..];
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    let (yv, uv, vv) = rgb_to_yuv_bt601(rgba[o], rgba[o + 1], rgba[o + 2]);
                    row[x * 4] = vv;
                    row[x * 4 + 1] = uv;
                    row[x * 4 + 2] = yv;
                    row[x * 4 + 3] = rgba[o + 3];
                }
            }
        }
    }

    true
}

// ============================================================================
// Shared DMO / MF Media Type & Buffer Helpers (NEVER hold a Mutex across calls)
// ============================================================================

pub(crate) unsafe fn parse_video_dmo_media_type(
    pmt: *const DmoMediaType,
) -> Result<VideoStreamSpec, HRESULT> {
    if pmt.is_null() {
        return Err(E_POINTER);
    }
    let mt = ptr::read_unaligned(pmt);
    if mt.majortype != MF_MEDIA_TYPE_VIDEO {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let Some(format) = VideoPixelFormat::from_subtype(&mt.subtype) else {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    };

    let (bih, rc_src, rc_dst, avg_time) = if mt.formattype == FORMAT_VIDEO_INFO
        && !mt.pb_format.is_null()
        && mt.cb_format as usize >= std::mem::size_of::<VideoInfoHeader>()
    {
        let vih = ptr::read_unaligned(mt.pb_format as *const VideoInfoHeader);
        (
            vih.bmi_header,
            vih.rc_source,
            vih.rc_target,
            vih.avg_time_per_frame,
        )
    } else if mt.formattype == FORMAT_VIDEO_INFO2
        && !mt.pb_format.is_null()
        && mt.cb_format as usize >= std::mem::size_of::<VideoInfoHeader2>()
    {
        let vih2 = ptr::read_unaligned(mt.pb_format as *const VideoInfoHeader2);
        (
            vih2.bmi_header,
            vih2.rc_source,
            vih2.rc_target,
            vih2.avg_time_per_frame,
        )
    } else {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    };

    if bih.bi_width <= 0 || bih.bi_height == 0 || bih.bi_height == i32::MIN {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let width = bih.bi_width as usize;
    let height = bih.bi_height.unsigned_abs() as usize;
    let top_down = !format.is_rgb() || bih.bi_height < 0;
    let stride = format
        .default_stride_checked(width)
        .ok_or(DMO_E_TYPE_NOT_ACCEPTED)?;
    if stride > i32::MAX as usize {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }
    let frame_sz = format
        .frame_size_checked(height, stride)
        .ok_or(DMO_E_TYPE_NOT_ACCEPTED)?;
    if u32::try_from(frame_sz).is_err()
        || width.checked_mul(height).and_then(|n| n.checked_mul(4)).is_none()
    {
        return Err(DMO_E_TYPE_NOT_ACCEPTED);
    }

    Ok(VideoStreamSpec {
        format,
        subtype: mt.subtype,
        width,
        height,
        stride,
        top_down,
        rc_source: rc_src,
        rc_target: rc_dst,
        frame_rate: (30u64 << 32) | 1,
        pixel_aspect: (1u64 << 32) | 1,
        avg_time_per_frame: avg_time,
    })
}

pub(crate) unsafe fn write_video_dmo_media_type(
    pmt: *mut DmoMediaType,
    spec: &VideoStreamSpec,
    include_format_block: bool,
) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let mut mt = DmoMediaType {
        majortype: MF_MEDIA_TYPE_VIDEO,
        subtype: spec.subtype,
        b_fixed_size_samples: 1,
        b_temporal_compression: 0,
        l_sample_size: spec.frame_byte_size() as u32,
        formattype: if include_format_block {
            FORMAT_VIDEO_INFO
        } else {
            Guid::ZERO
        },
        p_unk: ptr::null_mut(),
        cb_format: 0,
        pb_format: ptr::null_mut(),
    };

    if include_format_block && spec.width > 0 && spec.height > 0 {
        let cb = std::mem::size_of::<VideoInfoHeader>();
        let buf = CoTaskMemAlloc(cb) as *mut u8;
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        let vih = VideoInfoHeader {
            rc_source: spec.rc_source,
            rc_target: spec.rc_target,
            dw_bit_rate: 0,
            dw_bit_error_rate: 0,
            avg_time_per_frame: spec.avg_time_per_frame,
            bmi_header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: spec.width as i32,
                bi_height: if spec.format.is_rgb() && spec.top_down {
                    -(spec.height as i32)
                } else {
                    spec.height as i32
                },
                bi_planes: 1,
                bi_bit_count: spec.format.bi_bit_count(),
                bi_compression: spec.format.bi_compression(),
                bi_size_image: spec.frame_byte_size() as u32,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
        };
        ptr::write_unaligned(buf as *mut VideoInfoHeader, vih);
        mt.cb_format = cb as u32;
        mt.pb_format = buf;
    }

    ptr::write_unaligned(pmt, mt);
    S_OK
}

pub(crate) unsafe fn mf_attr_get_guid(obj: *mut c_void, key: &Guid) -> Option<Guid> {
    let mut out = Guid::ZERO;
    if com_call_slot(obj, 10, key as *const Guid as u64, &mut out as *mut Guid as u64, 0) == S_OK {
        Some(out)
    } else {
        None
    }
}

pub(crate) unsafe fn mf_attr_get_u32(obj: *mut c_void, key: &Guid) -> Option<u32> {
    let mut out = 0u32;
    if com_call_slot(obj, 7, key as *const Guid as u64, &mut out as *mut u32 as u64, 0) == S_OK {
        Some(out)
    } else {
        None
    }
}

pub(crate) unsafe fn mf_attr_get_u64(obj: *mut c_void, key: &Guid) -> Option<u64> {
    let mut out = 0u64;
    if com_call_slot(obj, 8, key as *const Guid as u64, &mut out as *mut u64 as u64, 0) == S_OK {
        Some(out)
    } else {
        None
    }
}

pub(crate) unsafe fn mf_attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) -> HRESULT {
    com_call_slot(obj, 24, key as *const Guid as u64, val as *const Guid as u64, 0)
}

pub(crate) unsafe fn mf_attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) -> HRESULT {
    com_call_slot(obj, 21, key as *const Guid as u64, val as u64, 0)
}

pub(crate) unsafe fn mf_attr_set_u64(obj: *mut c_void, key: &Guid, val: u64) -> HRESULT {
    com_call_slot(obj, 22, key as *const Guid as u64, val, 0)
}

pub(crate) unsafe fn parse_video_mf_media_type(
    mt: *mut c_void,
) -> Result<VideoStreamSpec, HRESULT> {
    if mt.is_null() {
        return Err(E_POINTER);
    }
    let major = mf_attr_get_guid(mt, &MF_MT_MAJOR_TYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if major != MF_MEDIA_TYPE_VIDEO {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let subtype = mf_attr_get_guid(mt, &MF_MT_SUBTYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let format = VideoPixelFormat::from_subtype(&subtype).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let frame_size = mf_attr_get_u64(mt, &MF_MT_FRAME_SIZE).ok_or(MF_E_INVALIDMEDIATYPE)?;
    let width = (frame_size >> 32) as usize;
    let height = (frame_size & 0xFFFF_FFFF) as usize;
    if width == 0 || height == 0 || width > i32::MAX as usize || height > i32::MAX as usize {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let min_row = format
        .min_row_bytes(width)
        .ok_or(MF_E_INVALIDMEDIATYPE)?;
    let default_stride = format
        .default_stride_checked(width)
        .ok_or(MF_E_INVALIDMEDIATYPE)?;
    let (stride, top_down) = match mf_attr_get_u32(mt, &MF_MT_DEFAULT_STRIDE) {
        Some(raw) => {
            let signed = raw as i32;
            if signed == i32::MIN {
                return Err(MF_E_INVALIDMEDIATYPE);
            } else if signed < 0 {
                (signed.unsigned_abs() as usize, false)
            } else if signed > 0 {
                (signed as usize, true)
            } else {
                (default_stride, true)
            }
        }
        None => (default_stride, true),
    };
    if stride < min_row || stride > i32::MAX as usize {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let frame_sz = format
        .frame_size_checked(height, stride)
        .ok_or(MF_E_INVALIDMEDIATYPE)?;
    if u32::try_from(frame_sz).is_err()
        || width.checked_mul(height).and_then(|n| n.checked_mul(4)).is_none()
    {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let frame_rate = mf_attr_get_u64(mt, &MF_MT_FRAME_RATE).unwrap_or((30u64 << 32) | 1);
    let pixel_aspect = mf_attr_get_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1u64 << 32) | 1);

    Ok(VideoStreamSpec {
        format,
        subtype,
        width,
        height,
        stride,
        top_down,
        rc_source: [0, 0, width as i32, height as i32],
        rc_target: [0, 0, width as i32, height as i32],
        frame_rate,
        pixel_aspect,
        avg_time_per_frame: 0,
    })
}

pub(crate) unsafe fn create_video_mf_media_type(
    spec: Option<&VideoStreamSpec>,
    format: VideoPixelFormat,
) -> Result<*mut c_void, HRESULT> {
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return Err(if hr != S_OK { hr } else { E_OUTOFMEMORY });
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &format.mf_subtype());
    let _ = mf_attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    let _ = mf_attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
    if let Some(s) = spec {
        if s.width > 0 && s.height > 0 {
            let packed = ((s.width as u64) << 32) | (s.height as u64);
            let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, packed);
            if let Some(stride) = format.default_stride_checked(s.width) {
                if let Ok(signed_pos) = i32::try_from(stride) {
                    let signed_stride = if s.top_down { signed_pos } else { -signed_pos };
                    let _ = mf_attr_set_u32(mt, &MF_MT_DEFAULT_STRIDE, signed_stride as u32);
                }
                if let Some(sz) = format.frame_size_checked(s.height, stride) {
                    if let Ok(sz32) = u32::try_from(sz) {
                        let _ = mf_attr_set_u32(mt, &MF_MT_SAMPLE_SIZE, sz32);
                    }
                }
            }
            let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_RATE, s.frame_rate);
            let _ = mf_attr_set_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO, s.pixel_aspect);
            let _ = mf_attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2); // Progressive
        }
    }
    Ok(mt)
}

/// Read all bytes from an `IMediaBuffer*` (via slot 5 `GetBufferAndLength`).
pub(crate) unsafe fn read_dmo_buffer(buf: *mut c_void) -> Option<Vec<u8>> {
    if buf.is_null() {
        return None;
    }
    let mut ptr_data: *mut u8 = ptr::null_mut();
    let mut len: DWORD = 0;
    let hr = com_call_slot(
        buf,
        5,
        &mut ptr_data as *mut *mut u8 as u64,
        &mut len as *mut DWORD as u64,
        0,
    );
    if hr != S_OK || ptr_data.is_null() {
        return None;
    }
    let mut out = vec![0u8; len as usize];
    if len > 0 {
        ptr::copy_nonoverlapping(ptr_data, out.as_mut_ptr(), len as usize);
    }
    Some(out)
}

/// Write bytes into an `IMediaBuffer*` (using `GetMaxLength`, `GetBufferAndLength`, `SetLength`).
pub(crate) unsafe fn write_dmo_buffer(buf: *mut c_void, data: &[u8]) -> HRESULT {
    if buf.is_null() {
        return E_POINTER;
    }
    let mut max_len: DWORD = 0;
    let hr = com_call_slot(buf, 4, &mut max_len as *mut DWORD as u64, 0, 0);
    if hr != S_OK {
        return hr;
    }
    let mut ptr_data: *mut u8 = ptr::null_mut();
    let mut cur_len: DWORD = 0;
    let hr = com_call_slot(
        buf,
        5,
        &mut ptr_data as *mut *mut u8 as u64,
        &mut cur_len as *mut DWORD as u64,
        0,
    );
    if hr != S_OK || ptr_data.is_null() {
        return if hr != S_OK { hr } else { E_INVALIDARG };
    }
    if (cur_len as usize).saturating_add(data.len()) > max_len as usize {
        return E_INVALIDARG;
    }
    if !data.is_empty() {
        ptr::copy_nonoverlapping(data.as_ptr(), ptr_data.add(cur_len as usize), data.len());
    }
    com_call_slot(buf, 3, (cur_len + data.len() as DWORD) as u64, 0, 0)
}

/// Read contiguous bytes + timestamp/duration from an `IMFSample*`.
pub(crate) unsafe fn read_mf_sample(sample: *mut c_void) -> Option<(Vec<u8>, Option<i64>, Option<i64>)> {
    if sample.is_null() {
        return None;
    }
    let mut buf: *mut c_void = ptr::null_mut();
    if com_call_slot(sample, 41, &mut buf as *mut *mut c_void as u64, 0, 0) != S_OK || buf.is_null()
    {
        return None;
    }

    let mut data_ptr: *mut u8 = ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        &mut data_ptr as *mut *mut u8 as u64,
        &mut max_len as *mut u32 as u64,
        &mut cur_len as *mut u32 as u64,
    );
    let data = if hr == S_OK && !data_ptr.is_null() {
        let mut v = vec![0u8; cur_len as usize];
        if cur_len > 0 {
            ptr::copy_nonoverlapping(data_ptr, v.as_mut_ptr(), cur_len as usize);
        }
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        Some(v)
    } else {
        None
    };
    com_call_release(buf);

    let data = data?;

    let mut ts = 0i64;
    let sample_time = if com_call_slot(sample, 35, &mut ts as *mut i64 as u64, 0, 0) == S_OK {
        Some(ts)
    } else {
        None
    };

    let mut dur = 0i64;
    let sample_dur = if com_call_slot(sample, 37, &mut dur as *mut i64 as u64, 0, 0) == S_OK {
        Some(dur)
    } else {
        None
    };

    Some((data, sample_time, sample_dur))
}

/// Write bytes + optional timestamp/duration into an `IMFSample*` (allocating a new sample if `*p_sample` is null).
pub(crate) unsafe fn write_mf_sample(
    p_sample: &mut *mut c_void,
    data: &[u8],
    timestamp: Option<i64>,
    duration: Option<i64>,
) -> HRESULT {
    let created_sample;
    let sample = if (*p_sample).is_null() {
        let mut s: *mut c_void = ptr::null_mut();
        let hr = MFCreateSample(&mut s);
        if hr != S_OK || s.is_null() {
            return if hr != S_OK { hr } else { E_OUTOFMEMORY };
        }
        let mut buf: *mut c_void = ptr::null_mut();
        let hr = MFCreateMemoryBuffer(data.len().max(1) as u32, &mut buf);
        if hr != S_OK || buf.is_null() {
            com_call_release(s);
            return if hr != S_OK { hr } else { E_OUTOFMEMORY };
        }
        let hr = com_call_slot(s, 42, buf as u64, 0, 0);
        com_call_release(buf);
        if hr != S_OK {
            com_call_release(s);
            return hr;
        }
        *p_sample = s;
        created_sample = true;
        s
    } else {
        created_sample = false;
        *p_sample
    };

    let mut buf: *mut c_void = ptr::null_mut();
    let hr = com_call_slot(sample, 41, &mut buf as *mut *mut c_void as u64, 0, 0);
    if hr != S_OK || buf.is_null() {
        if created_sample {
            com_call_release(sample);
            *p_sample = ptr::null_mut();
        }
        return if hr != S_OK { hr } else { E_INVALIDARG };
    }

    let mut data_ptr: *mut u8 = ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        &mut data_ptr as *mut *mut u8 as u64,
        &mut max_len as *mut u32 as u64,
        &mut cur_len as *mut u32 as u64,
    );
    if hr != S_OK || data_ptr.is_null() {
        com_call_release(buf);
        if created_sample {
            com_call_release(sample);
            *p_sample = ptr::null_mut();
        }
        return if hr != S_OK { hr } else { E_INVALIDARG };
    }
    if (max_len as usize) < data.len() {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        if created_sample {
            com_call_release(sample);
            *p_sample = ptr::null_mut();
        }
        return E_INVALIDARG;
    }
    if !data.is_empty() {
        ptr::copy_nonoverlapping(data.as_ptr(), data_ptr, data.len());
    }
    let _ = com_call_slot(buf, 4, 0, 0, 0);
    let hr = com_call_slot(buf, 6, data.len() as u64, 0, 0);
    com_call_release(buf);
    if hr != S_OK {
        if created_sample {
            com_call_release(sample);
            *p_sample = ptr::null_mut();
        }
        return hr;
    }

    if let Some(ts) = timestamp {
        let _ = com_call_slot(sample, 36, ts as u64, 0, 0);
    }
    if let Some(dur) = duration {
        let _ = com_call_slot(sample, 38, dur as u64, 0, 0);
    }
    S_OK
}

// ============================================================================
// CColorConvertDMO Multi-Interface COM Object
// ============================================================================

struct PendingFrame {
    rgba: Vec<u8>,
    flags: u32,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct ColorConvertState {
    input: Option<VideoStreamSpec>,
    output: Option<VideoStreamSpec>,
    pending: Option<PendingFrame>,
    properties: HashMap<PropertyKey, PropVariantRaw>,
    bag_props: HashMap<String, PropVariantRaw>,
}

impl ColorConvertState {
    fn new() -> Self {
        Self {
            input: None,
            output: None,
            pending: None,
            properties: HashMap::new(),
            bag_props: HashMap::new(),
        }
    }
}

#[repr(C)]
struct ColorConvertObj {
    vtbl_dmo: *const usize,
    vtbl_mft: *const usize,
    vtbl_props: *const usize,
    vtbl_bag: *const usize,
    ref_count: AtomicU32,
    state: Mutex<ColorConvertState>,
}

static DMO_VTBL: OnceLock<[usize; 24]> = OnceLock::new();
static MFT_VTBL: OnceLock<[usize; 26]> = OnceLock::new();
static PROPS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static BAG_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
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
unsafe fn obj_from_dmo(this: usize) -> *mut ColorConvertObj {
    if this == 0 {
        ptr::null_mut()
    } else {
        this as *mut ColorConvertObj
    }
}

#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut ColorConvertObj {
    let off = offset_of!(ColorConvertObj, vtbl_mft);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ColorConvertObj
    }
}

#[inline]
unsafe fn obj_from_props(this: usize) -> *mut ColorConvertObj {
    let off = offset_of!(ColorConvertObj, vtbl_props);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ColorConvertObj
    }
}

#[inline]
unsafe fn obj_from_bag(this: usize) -> *mut ColorConvertObj {
    let off = offset_of!(ColorConvertObj, vtbl_bag);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ColorConvertObj
    }
}

unsafe fn cc_qi_inner(
    obj: *mut ColorConvertObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
        base + offset_of!(ColorConvertObj, vtbl_mft)
    } else if iid == IID_IPropertyStore {
        base + offset_of!(ColorConvertObj, vtbl_props)
    } else if iid == IID_IPropertyBag {
        base + offset_of!(ColorConvertObj, vtbl_bag)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn cc_add_ref_inner(obj: *mut ColorConvertObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn cc_release_inner(obj: *mut ColorConvertObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
    }
    prev - 1
}

// --- IUnknown thunks ---

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    cc_qi_inner(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    cc_add_ref_inner(obj_from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    cc_release_inner(obj_from_dmo(this))
}

unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    cc_qi_inner(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
    cc_add_ref_inner(obj_from_mft(this))
}
unsafe extern "win64" fn mft_release(this: usize) -> u32 {
    cc_release_inner(obj_from_mft(this))
}

unsafe extern "win64" fn props_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    cc_qi_inner(obj_from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: usize) -> u32 {
    cc_add_ref_inner(obj_from_props(this))
}
unsafe extern "win64" fn props_release(this: usize) -> u32 {
    cc_release_inner(obj_from_props(this))
}

unsafe extern "win64" fn bag_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    cc_qi_inner(obj_from_bag(this), riid, ppv)
}
unsafe extern "win64" fn bag_add_ref(this: usize) -> u32 {
    cc_add_ref_inner(obj_from_bag(this))
}
unsafe extern "win64" fn bag_release(this: usize) -> u32 {
    cc_release_inner(obj_from_bag(this))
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
    ptr::write_unaligned(
        flags,
        DMO_INPUT_STREAMF_WHOLE_SAMPLES
            | DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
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
        DMO_OUTPUT_STREAMF_WHOLE_SAMPLES
            | DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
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
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let spec = VideoStreamSpec {
        format: fmt,
        subtype: fmt.dmo_subtype(),
        width: 0,
        height: 0,
        stride: 0,
        top_down: !fmt.is_rgb(),
        rc_source: [0; 4],
        rc_target: [0; 4],
        frame_rate: 0,
        pixel_aspect: 0,
        avg_time_per_frame: 0,
    };
    write_video_dmo_media_type(pmt, &spec, false)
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
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let in_spec = (*obj).state.lock().unwrap().input.clone();
    let spec = match in_spec {
        Some(s) => VideoStreamSpec {
            format: fmt,
            subtype: fmt.dmo_subtype(),
            width: s.width,
            height: s.height,
            stride: fmt.default_stride(s.width),
            top_down: !fmt.is_rgb(),
            rc_source: s.rc_source,
            rc_target: s.rc_target,
            frame_rate: s.frame_rate,
            pixel_aspect: s.pixel_aspect,
            avg_time_per_frame: s.avg_time_per_frame,
        },
        None => VideoStreamSpec {
            format: fmt,
            subtype: fmt.dmo_subtype(),
            width: 0,
            height: 0,
            stride: 0,
            top_down: !fmt.is_rgb(),
            rc_source: [0; 4],
            rc_target: [0; 4],
            frame_rate: 0,
            pixel_aspect: 0,
            avg_time_per_frame: 0,
        },
    };
    write_video_dmo_media_type(pmt, &spec, spec.width > 0)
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
        st.pending = None;
        return S_OK;
    }
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if let Some(ref out) = st.output {
        if out.width != spec.width || out.height != spec.height {
            return DMO_E_TYPE_NOT_ACCEPTED;
        }
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        st.input = Some(spec);
        st.pending = None;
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
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    let Some(ref inp) = st.input else {
        return DMO_E_TYPE_NOT_SET;
    };
    if inp.width != spec.width || inp.height != spec.height {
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
    let spec = match (*obj).state.lock().unwrap().input.clone() {
        Some(s) => s,
        None => return DMO_E_TYPE_NOT_SET,
    };
    write_video_dmo_media_type(pmt, &spec, true)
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
    let spec = match (*obj).state.lock().unwrap().output.clone() {
        Some(s) => s,
        None => return DMO_E_TYPE_NOT_SET,
    };
    write_video_dmo_media_type(pmt, &spec, true)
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
    let Some(ref inp) = st.input else {
        return DMO_E_TYPE_NOT_SET;
    };
    if st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    ptr::write_unaligned(pcb_size, inp.frame_byte_size() as u32);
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
    ptr::write_unaligned(pcb_size, out.frame_byte_size() as u32);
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
    (*obj).state.lock().unwrap().pending = None;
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
    let obj = require_obj!(obj_from_dmo(this));
    (*obj).state.lock().unwrap().pending = None;
    S_OK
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
    let accept = if st.pending.is_none() {
        DMO_INPUT_STATUSF_ACCEPT_DATA
    } else {
        0
    };
    ptr::write_unaligned(flags, accept);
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
    let in_spec = {
        let st = (*obj).state.lock().unwrap();
        let Some(ref inp) = st.input else {
            return DMO_E_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        if st.pending.is_some() {
            return DMO_E_NOTACCEPTING;
        }
        inp.clone()
    };

    // Call IMediaBuffer outside Mutex!
    let Some(bytes) = read_dmo_buffer(p_buffer) else {
        return E_INVALIDARG;
    };
    let Some(rgba) = decode_frame_to_rgba(&in_spec, &bytes) else {
        return E_INVALIDARG;
    };

    let mut st = (*obj).state.lock().unwrap();
    if st.pending.is_some() {
        return DMO_E_NOTACCEPTING;
    }
    st.pending = Some(PendingFrame {
        rgba,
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
    let obj = require_obj!(obj_from_dmo(this));
    if !pdw_status.is_null() {
        ptr::write_unaligned(pdw_status, 0);
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if p_outputs.is_null() {
        return E_POINTER;
    }
    let (out_spec, frame) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return DMO_E_TYPE_NOT_SET;
        };
        let Some(frame) = st.pending.take() else {
            return S_FALSE;
        };
        (out, frame)
    };

    let mut out_buf = ptr::read_unaligned(p_outputs);
    out_buf.dw_status = 0;

    if out_buf.p_buffer.is_null() {
        if (dw_flags & DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER) != 0 {
            ptr::write_unaligned(p_outputs, out_buf);
            return S_OK;
        }
        // Put frame back if caller didn't want discard
        (*obj).state.lock().unwrap().pending = Some(frame);
        return S_FALSE;
    }

    let Some(out_bytes) = out_spec.frame_byte_size_checked() else {
        return E_INVALIDARG;
    };
    let mut encoded = vec![0u8; out_bytes];
    if !encode_rgba_to_frame(&out_spec, &frame.rgba, &mut encoded) {
        return E_INVALIDARG;
    }

    let hr = write_dmo_buffer(out_buf.p_buffer, &encoded);
    if hr != S_OK {
        (*obj).state.lock().unwrap().pending = Some(frame);
        return hr;
    }

    let mut status = 0u32;
    if (frame.flags & DMO_INPUT_DATA_BUFFERF_SYNCPOINT) != 0 {
        status |= DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT;
    }
    if let Some(ts) = frame.timestamp {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIME;
        out_buf.rt_timestamp = ts;
    }
    if let Some(dur) = frame.duration {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
        out_buf.rt_timelength = dur;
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
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let sz = st.input.as_ref().map_or(0, |s| s.frame_byte_size() as u32);
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES
                | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
                | MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
            cb_size: sz,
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
    let sz = st.output.as_ref().map_or(0, |s| s.frame_byte_size() as u32);
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES
                | MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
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
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    match create_video_mf_media_type(None, fmt) {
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
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let in_spec = (*obj).state.lock().unwrap().input.clone();
    match create_video_mf_media_type(in_spec.as_ref(), fmt) {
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
        st.pending = None;
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(mt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if let Some(ref out) = st.output {
        if out.width != spec.width || out.height != spec.height {
            return MF_E_INVALIDMEDIATYPE;
        }
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        st.input = Some(spec);
        st.pending = None;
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
    let spec = match parse_video_mf_media_type(mt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    let Some(ref inp) = st.input else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    if inp.width != spec.width || inp.height != spec.height {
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
    match create_video_mf_media_type(Some(&spec), spec.format) {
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
    match create_video_mf_media_type(Some(&spec), spec.format) {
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
    ptr::write_unaligned(
        flags,
        if st.pending.is_none() {
            MFT_INPUT_STATUS_ACCEPT_DATA
        } else {
            0
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: usize, flags: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    ptr::write_unaligned(
        flags,
        if st.pending.is_some() {
            MFT_OUTPUT_STATUS_SAMPLE_READY
        } else {
            0
        },
    );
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

unsafe extern "win64" fn mft_process_message(
    this: usize,
    msg: u32,
    _param: usize,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => {
            (*obj).state.lock().unwrap().pending = None;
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
    let in_spec = {
        let st = (*obj).state.lock().unwrap();
        let Some(ref inp) = st.input else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending.is_some() {
            return MF_E_NOTACCEPTING;
        }
        inp.clone()
    };

    let Some((bytes, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let Some(rgba) = decode_frame_to_rgba(&in_spec, &bytes) else {
        return E_INVALIDARG;
    };

    let mut st = (*obj).state.lock().unwrap();
    if st.pending.is_some() {
        return MF_E_NOTACCEPTING;
    }
    st.pending = Some(PendingFrame {
        rgba,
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
    let obj = require_obj!(obj_from_mft(this));
    if !status.is_null() {
        ptr::write_unaligned(status, 0);
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if samples.is_null() {
        return E_POINTER;
    }
    let (out_spec, frame) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        let Some(frame) = st.pending.take() else {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        };
        (out, frame)
    };

    let Some(out_bytes) = out_spec.frame_byte_size_checked() else {
        return E_INVALIDARG;
    };
    let mut encoded = vec![0u8; out_bytes];
    if !encode_rgba_to_frame(&out_spec, &frame.rgba, &mut encoded) {
        return E_INVALIDARG;
    }

    let mut out_buf = ptr::read_unaligned(samples);
    let hr = write_mf_sample(
        &mut out_buf.p_sample,
        &encoded,
        frame.timestamp,
        frame.duration,
    );
    if hr != S_OK {
        (*obj).state.lock().unwrap().pending = Some(frame);
        return hr;
    }
    out_buf.dw_status = 0;
    out_buf.p_events = ptr::null_mut();
    ptr::write_unaligned(samples, out_buf);
    S_OK
}

// --- IPropertyStore (slots 3..7) ---

unsafe extern "win64" fn props_get_count(this: usize, out: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if out.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    ptr::write_unaligned(out, st.properties.len() as u32);
    S_OK
}

unsafe extern "win64" fn props_get_at(
    this: usize,
    idx: DWORD,
    out_key: *mut PropertyKey,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if out_key.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let Some(key) = st.properties.keys().nth(idx as usize) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(out_key, *key);
    S_OK
}

unsafe extern "win64" fn props_get_value(
    this: usize,
    key: *const PropertyKey,
    out_pv: *mut PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if key.is_null() || out_pv.is_null() {
        return E_POINTER;
    }
    let k = ptr::read_unaligned(key);
    let st = (*obj).state.lock().unwrap();
    let val = st.properties.get(&k).copied().unwrap_or_default();
    ptr::write_unaligned(out_pv, val);
    S_OK
}

unsafe extern "win64" fn props_set_value(
    this: usize,
    key: *const PropertyKey,
    pv: *const PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if key.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let k = ptr::read_unaligned(key);
    let v = ptr::read_unaligned(pv);
    (*obj).state.lock().unwrap().properties.insert(k, v);
    S_OK
}

unsafe extern "win64" fn props_commit(this: usize) -> HRESULT {
    let _obj = require_obj!(obj_from_props(this));
    S_OK
}

// --- IPropertyBag (slots 3..4) ---

unsafe extern "win64" fn bag_read(
    this: usize,
    name: *const u16,
    out_var: *mut PropVariantRaw,
    _err_log: *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_bag(this));
    if name.is_null() || out_var.is_null() {
        return E_POINTER;
    }
    let key = from_wide(name);
    let st = (*obj).state.lock().unwrap();
    match st.bag_props.get(&key) {
        Some(&v) => {
            ptr::write_unaligned(out_var, v);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn bag_write(
    this: usize,
    name: *const u16,
    var: *const PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_bag(this));
    if name.is_null() || var.is_null() {
        return E_POINTER;
    }
    let key = from_wide(name);
    let val = ptr::read_unaligned(var);
    (*obj).state.lock().unwrap().bag_props.insert(key, val);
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

fn props_vtable() -> *const usize {
    register_vtable_once(&PROPS_VTBL, || {
        [
            props_qi as *const () as usize,
            props_add_ref as *const () as usize,
            props_release as *const () as usize,
            props_get_count as *const () as usize,
            props_get_at as *const () as usize,
            props_get_value as *const () as usize,
            props_set_value as *const () as usize,
            props_commit as *const () as usize,
        ]
    })
}

fn bag_vtable() -> *const usize {
    register_vtable_once(&BAG_VTBL, || {
        [
            bag_qi as *const () as usize,
            bag_add_ref as *const () as usize,
            bag_release as *const () as usize,
            bag_read as *const () as usize,
            bag_write as *const () as usize,
        ]
    })
}

unsafe fn create_color_convert_instance(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(ColorConvertObj {
        vtbl_dmo: dmo_vtable(),
        vtbl_mft: mft_vtable(),
        vtbl_props: props_vtable(),
        vtbl_bag: bag_vtable(),
        ref_count: AtomicU32::new(1),
        state: Mutex::new(ColorConvertState::new()),
    }));
    let hr = cc_qi_inner(obj, riid, ppv);
    cc_release_inner(obj);
    hr
}

struct ColorCnvClassFactory;

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper::<ColorCnvClassFactory>(
        this as *mut ComObj<ColorCnvClassFactory>,
        riid,
        ppv,
        &[IID_IClassFactory],
    )
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    crate::com::com_add_ref::<ColorCnvClassFactory>(this as *mut ComObj<ColorCnvClassFactory>)
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    crate::com::com_release::<ColorCnvClassFactory>(this as *mut ComObj<ColorCnvClassFactory>)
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
    create_color_convert_instance(riid, ppv)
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
    if clsid != CLSID_CColorConvertDMO {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), ColorCnvClassFactory) as *mut c_void;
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

// Avoid unused warnings for re-exported helpers used by sibling DMO modules.
#[allow(dead_code)]
pub(crate) fn _dmo_shared_anchor() {
    let _ = (
        com_call_add_ref as unsafe fn(*mut c_void) -> u32,
        com_call_slot_raw as unsafe fn(*mut c_void, usize, &[u64]) -> Option<u64>,
        CoTaskMemFree as unsafe extern "win64" fn(*mut c_void),
        IID_IMFMediaBuffer,
        IID_IMFMediaType,
        DMO_E_INVALIDTYPE,
        DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
        MFT_PROCESS_OUTPUT_STATUS_NEW_STREAMS,
        MFT_OUTPUT_DATA_BUFFER_INCOMPLETE,
        FORMAT_WAVE_FORMAT_EX,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple in-test `IMediaBuffer` COM object for DMO unit tests.
    struct TestMediaBuffer {
        data: Mutex<(Vec<u8>, usize)>,
    }

    static TEST_BUF_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

    unsafe extern "win64" fn tb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        crate::com::qi_helper::<TestMediaBuffer>(
            this as *mut ComObj<TestMediaBuffer>,
            riid,
            ppv,
            &[IID_IMediaBuffer],
        )
    }
    unsafe extern "win64" fn tb_add_ref(this: usize) -> u32 {
        crate::com::com_add_ref::<TestMediaBuffer>(this as *mut ComObj<TestMediaBuffer>)
    }
    unsafe extern "win64" fn tb_release(this: usize) -> u32 {
        crate::com::com_release::<TestMediaBuffer>(this as *mut ComObj<TestMediaBuffer>)
    }
    unsafe extern "win64" fn tb_set_len(this: usize, len: DWORD) -> HRESULT {
        let obj = &*(this as *const ComObj<TestMediaBuffer>);
        let mut g = obj.inner.data.lock().unwrap();
        if len as usize > g.0.len() {
            return E_INVALIDARG;
        }
        g.1 = len as usize;
        S_OK
    }
    unsafe extern "win64" fn tb_get_max(this: usize, out: *mut DWORD) -> HRESULT {
        let obj = &*(this as *const ComObj<TestMediaBuffer>);
        let g = obj.inner.data.lock().unwrap();
        ptr::write_unaligned(out, g.0.len() as DWORD);
        S_OK
    }
    unsafe extern "win64" fn tb_get_buf(
        this: usize,
        out_ptr: *mut *mut u8,
        out_len: *mut DWORD,
    ) -> HRESULT {
        let obj = &*(this as *const ComObj<TestMediaBuffer>);
        let mut g = obj.inner.data.lock().unwrap();
        if !out_ptr.is_null() {
            ptr::write_unaligned(out_ptr, g.0.as_mut_ptr());
        }
        if !out_len.is_null() {
            ptr::write_unaligned(out_len, g.1 as DWORD);
        }
        S_OK
    }

    fn make_test_dmo_buf(initial: &[u8], cap: usize) -> *mut c_void {
        let vtbl = register_vtable_once(&TEST_BUF_VTBL, || {
            [
                tb_qi as *const () as usize,
                tb_add_ref as *const () as usize,
                tb_release as *const () as usize,
                tb_set_len as *const () as usize,
                tb_get_max as *const () as usize,
                tb_get_buf as *const () as usize,
            ]
        });
        let mut vec = vec![0u8; cap.max(initial.len())];
        vec[..initial.len()].copy_from_slice(initial);
        ComObj::new(
            vtbl,
            TestMediaBuffer {
                data: Mutex::new((vec, initial.len())),
            },
        ) as *mut c_void
    }

    #[test]
    fn colorcnv_dmo_nv12_to_rgb32_and_canonical_iunknown() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CColorConvertDMO, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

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

            // Verify canonical IUnknown identity across IMediaObject, IMFTransform, IPropertyStore, IPropertyBag
            let mut mft: *mut c_void = ptr::null_mut();
            let mut ps: *mut c_void = ptr::null_mut();
            let mut pb: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IMFTransform, &mut mft), S_OK);
            assert_eq!(com_call_qi(dmo, &IID_IPropertyStore, &mut ps), S_OK);
            assert_eq!(com_call_qi(dmo, &IID_IPropertyBag, &mut pb), S_OK);

            let mut unk1: *mut c_void = ptr::null_mut();
            let mut unk2: *mut c_void = ptr::null_mut();
            let mut unk3: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(dmo, &IID_IUnknown, &mut unk1), S_OK);
            assert_eq!(com_call_qi(mft, &IID_IUnknown, &mut unk2), S_OK);
            assert_eq!(com_call_qi(ps, &IID_IUnknown, &mut unk3), S_OK);
            assert_eq!(unk1, unk2);
            assert_eq!(unk2, unk3);
            com_call_release(unk1);
            com_call_release(unk2);
            com_call_release(unk3);
            com_call_release(ps);
            com_call_release(pb);

            // Configure 4x4 NV12 input -> 4x4 top-down RGB32 output via IMediaObject
            let w = 4usize;
            let h = 4usize;
            let (y_val, u_val, v_val) = rgb_to_yuv_bt601(200, 80, 40);
            let mut nv12 = vec![y_val; w * h];
            for _ in 0..(w * h / 4) {
                nv12.push(u_val);
                nv12.push(v_val);
            }

            let mut mt_in = DmoMediaType::default();
            let spec_in = VideoStreamSpec {
                format: VideoPixelFormat::Nv12,
                subtype: MF_VIDEO_FORMAT_NV12,
                width: w,
                height: h,
                stride: w,
                top_down: true,
                rc_source: [0, 0, w as i32, h as i32],
                rc_target: [0, 0, w as i32, h as i32],
                frame_rate: 0,
                pixel_aspect: 0,
                avg_time_per_frame: 0,
            };
            assert_eq!(write_video_dmo_media_type(&mut mt_in, &spec_in, true), S_OK);

            let mut mt_out = DmoMediaType::default();
            let spec_out = VideoStreamSpec {
                format: VideoPixelFormat::Rgb32,
                subtype: MEDIASUBTYPE_RGB32,
                width: w,
                height: h,
                stride: w * 4,
                top_down: true,
                rc_source: [0, 0, w as i32, h as i32],
                rc_target: [0, 0, w as i32, h as i32],
                frame_rate: 0,
                pixel_aspect: 0,
                avg_time_per_frame: 0,
            };
            assert_eq!(write_video_dmo_media_type(&mut mt_out, &spec_out, true), S_OK);

            assert_eq!(
                com_call_slot(dmo, 8, 0, &mt_in as *const DmoMediaType as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(dmo, 9, 0, &mt_out as *const DmoMediaType as u64, 0),
                S_OK
            );

            CoTaskMemFree(mt_in.pb_format as *mut c_void);
            CoTaskMemFree(mt_out.pb_format as *mut c_void);

            let in_buf = make_test_dmo_buf(&nv12, nv12.len());
            let out_buf = make_test_dmo_buf(&[], w * h * 4);

            assert_eq!(
                com_call_slot_raw(
                    dmo,
                    21,
                    &[
                        0,
                        in_buf as u64,
                        (DMO_INPUT_DATA_BUFFERF_SYNCPOINT | DMO_INPUT_DATA_BUFFERF_TIME) as u64,
                        12345,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut odb = DmoOutputDataBuffer {
                p_buffer: out_buf,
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
                S_OK
            );
            assert_eq!(odb.rt_timestamp, 12345);

            let rgb_out = read_dmo_buffer(out_buf).unwrap();
            assert_eq!(rgb_out.len(), w * h * 4);
            for px in rgb_out.chunks_exact(4) {
                assert!((px[0] as i32 - 40).abs() <= 3, "B={}", px[0]);
                assert!((px[1] as i32 - 80).abs() <= 3, "G={}", px[1]);
                assert!((px[2] as i32 - 200).abs() <= 3, "R={}", px[2]);
            }

            com_call_release(in_buf);
            com_call_release(out_buf);
            com_call_release(mft);
            com_call_release(dmo);
        }
    }

    #[test]
    fn colorcnv_mft_yuy2_to_rgb24_sample_flow() {
        unsafe {
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(create_color_convert_instance(&IID_IMFTransform, &mut mft), S_OK);

            let w = 4usize;
            let h = 2usize;
            let mut mt_in: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_in), S_OK);
            mf_attr_set_guid(mt_in, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            mf_attr_set_guid(mt_in, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_YUY2);
            mf_attr_set_u64(mt_in, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));

            let mut mt_out: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_out), S_OK);
            mf_attr_set_guid(mt_out, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            mf_attr_set_guid(mt_out, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB24);
            mf_attr_set_u64(mt_out, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));

            assert_eq!(com_call_slot(mft, 15, 0, mt_in as u64, 0), S_OK);
            assert_eq!(com_call_slot(mft, 16, 0, mt_out as u64, 0), S_OK);
            com_call_release(mt_in);
            com_call_release(mt_out);

            let (yv, uv, vv) = rgb_to_yuv_bt601(60, 180, 90);
            let mut yuy2 = Vec::with_capacity(w * h * 2);
            for _ in 0..(w * h / 2) {
                yuy2.extend_from_slice(&[yv, uv, yv, vv]);
            }
            let mut in_sample: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_sample, &yuy2, Some(777), Some(333)), S_OK);

            assert_eq!(com_call_slot(mft, 24, 0, in_sample as u64, 0), S_OK);
            let mut out_odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let mut status = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    mft,
                    25,
                    &[
                        0,
                        1,
                        &mut out_odb as *mut MftOutputDataBuffer as u64,
                        &mut status as *mut u32 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!out_odb.p_sample.is_null());

            let (rgb24, ts, dur) = read_mf_sample(out_odb.p_sample).unwrap();
            assert_eq!(ts, Some(777));
            assert_eq!(dur, Some(333));
            assert_eq!(rgb24.len(), w * h * 3);
            for px in rgb24.chunks_exact(3) {
                assert!((px[0] as i32 - 90).abs() <= 3);
                assert!((px[1] as i32 - 180).abs() <= 3);
                assert!((px[2] as i32 - 60).abs() <= 3);
            }

            com_call_release(out_odb.p_sample);
            com_call_release(in_sample);
            com_call_release(mft);
        }
    }

    #[test]
    fn colorcnv_null_this_and_invalid_stride_rejected() {
        unsafe {
            let mut out: *mut c_void = ptr::null_mut();
            assert_eq!(dmo_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(dmo_add_ref(0), 0);
            assert_eq!(dmo_release(0), 0);
            assert_eq!(dmo_flush(0), E_POINTER);
            assert_eq!(mft_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_qi(4, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_add_ref(0), 0);
            assert_eq!(mft_release(0), 0);
            let mut flags = 0u32;
            assert_eq!(mft_get_output_status(0, &mut flags), E_POINTER);
            assert_eq!(props_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(props_release(4), 0);
            assert_eq!(props_get_count(0, &mut flags), E_POINTER);
            assert_eq!(bag_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(bag_release(4), 0);

            // Under-sized MF_MT_DEFAULT_STRIDE must be rejected.
            let mut mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, (16u64 << 32) | 16);
            mf_attr_set_u32(mt, &MF_MT_DEFAULT_STRIDE, 4);
            assert_eq!(parse_video_mf_media_type(mt).unwrap_err(), MF_E_INVALIDMEDIATYPE);

            // i32::MIN stride must be rejected.
            mf_attr_set_u32(mt, &MF_MT_DEFAULT_STRIDE, i32::MIN as u32);
            assert_eq!(parse_video_mf_media_type(mt).unwrap_err(), MF_E_INVALIDMEDIATYPE);

            // Overflowing dimensions must be rejected.
            mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, (0x4000_0000u64 << 32) | 0x4000_0000);
            mf_attr_set_u32(mt, &MF_MT_DEFAULT_STRIDE, 0);
            assert_eq!(parse_video_mf_media_type(mt).unwrap_err(), MF_E_INVALIDMEDIATYPE);
            com_call_release(mt);

            // Direct conversion calls with undersized stride must safely fail instead of panicking.
            let bad_spec = VideoStreamSpec {
                format: VideoPixelFormat::Rgb32,
                subtype: MF_VIDEO_FORMAT_RGB32,
                width: 16,
                height: 4,
                stride: 8,
                top_down: true,
                rc_source: [0, 0, 16, 4],
                rc_target: [0, 0, 16, 4],
                frame_rate: (30u64 << 32) | 1,
                pixel_aspect: (1u64 << 32) | 1,
                avg_time_per_frame: 0,
            };
            assert!(decode_frame_to_rgba(&bad_spec, &[0u8; 64]).is_none());
            let mut dst = vec![0u8; 64];
            assert!(!encode_rgba_to_frame(&bad_spec, &vec![0u8; 16 * 4 * 4], &mut dst));
        }
    }
}
