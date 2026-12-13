// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! WIC decoders, encoders, component/codec/pixel-format metadata infos,
//! component enumerator, IWICImagingFactory / IWICImagingFactory2 /
//! IWICComponentFactory, and COM IClassFactory.

#![allow(non_snake_case, dead_code)]

use super::abi::*;
use super::codecs::{
    decode_auto, decode_by_container, detect_container_format, encode_bmp, encode_jpeg, encode_png,
    DecodedFrame, DecodedImage,
};
use super::convert::convert_buffer;
use super::objects::{
    create_wic_bitmap, extract_palette_from_source, new_wic_bitmap_clipper,
    new_wic_bitmap_flip_rotator, new_wic_bitmap_scaler, new_wic_color_context,
    new_wic_color_transform, new_wic_format_converter,
    new_wic_metadata_query_reader, new_wic_palette, new_wic_property_bag, new_wic_stream,
    new_wic_stream_from_vec, read_palette_colors,
};
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, qi_helper, read_guid,
    register_vtable_once, warn_qi_failed_once, write_guid, write_null_out, ComObj, ComPtr, Guid,
    IID_IClassFactory, IID_IUnknown,
};
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ============================================================================
// Dual-Interface COM Object Helper (shared refcount + canonical IUnknown)
// ============================================================================

#[repr(C)]
struct DualObj<T> {
    primary_vtbl: *const usize,
    secondary_vtbl: *const usize,
    refs: AtomicU32,
    inner: T,
}

impl<T> DualObj<T> {
    fn new(primary_vtbl: *const usize, secondary_vtbl: *const usize, inner: T) -> *mut Self {
        Box::into_raw(Box::new(Self {
            primary_vtbl,
            secondary_vtbl,
            refs: AtomicU32::new(1),
            inner,
        }))
    }

    #[inline]
    unsafe fn secondary_ptr(this: *mut Self) -> *mut c_void {
        std::ptr::addr_of_mut!((*this).secondary_vtbl) as *mut c_void
    }

    #[inline]
    unsafe fn from_secondary(sec: *mut c_void) -> *mut Self {
        if sec.is_null() {
            return std::ptr::null_mut();
        }
        (sec as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }

    #[inline]
    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    #[inline]
    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

// ============================================================================
// Codec Registry Metadata
// ============================================================================

#[derive(Clone, Copy)]
pub struct CodecMeta {
    pub clsid: Guid,
    pub container: Guid,
    pub is_decoder: bool,
    pub friendly_name: &'static str,
    pub mime_types: &'static str,
    pub extensions: &'static str,
    pub supports_animation: bool,
    pub supports_chroma_key: bool,
    pub supports_lossless: bool,
    pub supports_multiframe: bool,
    pub pixel_formats: &'static [Guid],
}

static BMP_FORMATS: &[Guid] = &[
    GUID_WICPixelFormat1bppIndexed,
    GUID_WICPixelFormat4bppIndexed,
    GUID_WICPixelFormat8bppIndexed,
    GUID_WICPixelFormat16bppBGR555,
    GUID_WICPixelFormat16bppBGR565,
    GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGR,
    GUID_WICPixelFormat32bppBGRA,
];

static PNG_FORMATS: &[Guid] = &[
    GUID_WICPixelFormatBlackWhite,
    GUID_WICPixelFormat2bppGray,
    GUID_WICPixelFormat4bppGray,
    GUID_WICPixelFormat8bppGray,
    GUID_WICPixelFormat16bppGray,
    GUID_WICPixelFormat1bppIndexed,
    GUID_WICPixelFormat2bppIndexed,
    GUID_WICPixelFormat4bppIndexed,
    GUID_WICPixelFormat8bppIndexed,
    GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat48bppRGB,
    GUID_WICPixelFormat64bppRGBA,
];

static ICO_FORMATS: &[Guid] = &[GUID_WICPixelFormat32bppBGRA];

static DDS_FORMATS: &[Guid] = &[
    GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppPBGRA,
    GUID_WICPixelFormat32bppRGBA,
    GUID_WICPixelFormat32bppBGR,
    GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat16bppBGR565,
    GUID_WICPixelFormat8bppGray,
    GUID_WICPixelFormat64bppRGBA,
    GUID_WICPixelFormat128bppRGBAFloat,
];

static JPEG_FORMATS: &[Guid] = &[GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat8bppGray];
static GIF_FORMATS: &[Guid] = &[GUID_WICPixelFormat8bppIndexed, GUID_WICPixelFormat32bppBGRA];
static TIFF_FORMATS: &[Guid] = &[GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA];

pub static DECODER_METAS: &[CodecMeta] = &[
    CodecMeta {
        clsid: CLSID_WICBmpDecoder,
        container: GUID_ContainerFormatBmp,
        is_decoder: true,
        friendly_name: "BMP Decoder",
        mime_types: "image/bmp",
        extensions: ".bmp,.dib,.rle",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: true,
        supports_multiframe: false,
        pixel_formats: BMP_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICPngDecoder,
        container: GUID_ContainerFormatPng,
        is_decoder: true,
        friendly_name: "PNG Decoder",
        mime_types: "image/png",
        extensions: ".png",
        supports_animation: false,
        supports_chroma_key: true,
        supports_lossless: true,
        supports_multiframe: false,
        pixel_formats: PNG_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICPngDecoder2,
        container: GUID_ContainerFormatPng,
        is_decoder: true,
        friendly_name: "PNG Decoder",
        mime_types: "image/png",
        extensions: ".png",
        supports_animation: false,
        supports_chroma_key: true,
        supports_lossless: true,
        supports_multiframe: false,
        pixel_formats: PNG_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICIcoDecoder,
        container: GUID_ContainerFormatIco,
        is_decoder: true,
        friendly_name: "ICO Decoder",
        mime_types: "image/vnd.microsoft.icon,image/x-icon",
        extensions: ".ico,.icon",
        supports_animation: false,
        supports_chroma_key: true,
        supports_lossless: true,
        supports_multiframe: true,
        pixel_formats: ICO_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICDdsDecoder,
        container: GUID_ContainerFormatDds,
        is_decoder: true,
        friendly_name: "DDS Decoder",
        mime_types: "image/vnd.ms-dds",
        extensions: ".dds",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: false,
        supports_multiframe: true,
        pixel_formats: DDS_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICJpegDecoder,
        container: GUID_ContainerFormatJpeg,
        is_decoder: true,
        friendly_name: "JPEG Decoder",
        mime_types: "image/jpeg,image/jpe,image/jpg",
        extensions: ".jpeg,.jpe,.jpg,.jfif,.exif",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: false,
        supports_multiframe: false,
        pixel_formats: JPEG_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICGifDecoder,
        container: GUID_ContainerFormatGif,
        is_decoder: true,
        friendly_name: "GIF Decoder",
        mime_types: "image/gif",
        extensions: ".gif",
        supports_animation: true,
        supports_chroma_key: true,
        supports_lossless: true,
        supports_multiframe: true,
        pixel_formats: GIF_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICTiffDecoder,
        container: GUID_ContainerFormatTiff,
        is_decoder: true,
        friendly_name: "TIFF Decoder",
        mime_types: "image/tiff,image/tif",
        extensions: ".tiff,.tif",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: true,
        supports_multiframe: true,
        pixel_formats: TIFF_FORMATS,
    },
];

pub static ENCODER_METAS: &[CodecMeta] = &[
    CodecMeta {
        clsid: CLSID_WICBmpEncoder,
        container: GUID_ContainerFormatBmp,
        is_decoder: false,
        friendly_name: "BMP Encoder",
        mime_types: "image/bmp",
        extensions: ".bmp,.dib,.rle",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: true,
        supports_multiframe: false,
        pixel_formats: BMP_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICPngEncoder,
        container: GUID_ContainerFormatPng,
        is_decoder: false,
        friendly_name: "PNG Encoder",
        mime_types: "image/png",
        extensions: ".png",
        supports_animation: false,
        supports_chroma_key: true,
        supports_lossless: true,
        supports_multiframe: false,
        pixel_formats: PNG_FORMATS,
    },
    CodecMeta {
        clsid: CLSID_WICJpegEncoder,
        container: GUID_ContainerFormatJpeg,
        is_decoder: false,
        friendly_name: "JPEG Encoder",
        mime_types: "image/jpeg,image/jpe,image/jpg",
        extensions: ".jpeg,.jpe,.jpg,.jfif,.exif",
        supports_animation: false,
        supports_chroma_key: false,
        supports_lossless: false,
        supports_multiframe: false,
        pixel_formats: JPEG_FORMATS,
    },
];

// ============================================================================
// IWICBitmapFrameDecode (11 slots) + Secondary IWICDdsFrameDecode (6 slots)
// ============================================================================

struct FrameDecodeInner {
    container: Guid,
    frame: Arc<DecodedFrame>,
}

type PFrameDecode = *mut DualObj<FrameDecodeInner>;

unsafe extern "win64" fn frame_dec_qi(
    this: PFrameDecode,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWICBitmapSource || iid == IID_IWICBitmapFrameDecode {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IWICDdsFrameDecode && (&(*this).inner.frame).dds_meta.is_some() {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(ppv, DualObj::secondary_ptr(this));
        S_OK
    } else {
        warn_qi_failed_once("WicBitmapFrameDecode", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn frame_dec_add_ref(this: PFrameDecode) -> u32 {
    DualObj::add_ref(this)
}

unsafe extern "win64" fn frame_dec_release(this: PFrameDecode) -> u32 {
    DualObj::release(this)
}

unsafe extern "win64" fn frame_dec_get_size(
    this: PFrameDecode,
    pw: *mut u32,
    ph: *mut u32,
) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    std::ptr::write_unaligned(pw, f.width);
    std::ptr::write_unaligned(ph, f.height);
    S_OK
}

unsafe extern "win64" fn frame_dec_get_pixel_format(
    this: PFrameDecode,
    pfmt: *mut Guid,
) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    write_guid(pfmt, f.pixel_format);
    S_OK
}

unsafe extern "win64" fn frame_dec_get_resolution(
    this: PFrameDecode,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    std::ptr::write_unaligned(pdx, f.dpi_x);
    std::ptr::write_unaligned(pdy, f.dpi_y);
    S_OK
}

unsafe extern "win64" fn frame_dec_copy_palette(
    this: PFrameDecode,
    p_pal: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    let pal = &f.palette;
    if pal.is_empty() {
        return WINCODEC_ERR_PALETTEUNAVAILABLE;
    }
    com_call_slot(p_pal, 4, pal.as_ptr() as u64, pal.len() as u64, 0)
}

unsafe extern "win64" fn frame_dec_copy_pixels(
    this: PFrameDecode,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    copy_pixels(
        f.bpp,
        f.pixels.as_ptr(),
        f.width,
        f.height,
        f.stride as usize,
        prc,
        cb_stride,
        cb_buf_size,
        pb_buffer,
    )
}

unsafe extern "win64" fn frame_dec_get_metadata_reader(
    this: PFrameDecode,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_reader);
    if this.is_null() || pp_reader.is_null() {
        return E_INVALIDARG;
    }
    let c = (*this).inner.container;
    if c == GUID_ContainerFormatBmp || c == GUID_ContainerFormatIco {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    }
    std::ptr::write_unaligned(pp_reader, new_wic_metadata_query_reader(c));
    S_OK
}

unsafe extern "win64" fn frame_dec_get_color_contexts(
    this: PFrameDecode,
    c_count: u32,
    pp_contexts: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    if this.is_null() || pc_actual.is_null() {
        return E_INVALIDARG;
    }
    let f = &(*this).inner.frame;
    let prof = &f.icc_profile;
    let total = if prof.is_some() { 1u32 } else { 0u32 };
    std::ptr::write_unaligned(pc_actual, total);
    if pp_contexts.is_null() {
        return S_OK;
    }
    if c_count < total {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    if let Some(p) = prof {
        let cc = std::ptr::read_unaligned(pp_contexts);
        if cc.is_null() {
            return E_INVALIDARG;
        }
        let Ok(plen) = u32::try_from(p.len()) else {
            return E_FAIL;
        };
        // IWICColorContext::InitializeFromMemory (slot 4)
        let hr = com_call_slot(cc, 4, p.as_ptr() as u64, plen as u64, 0);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn frame_dec_get_thumbnail(
    this: PFrameDecode,
    pp_thumb: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_thumb);
    if this.is_null() || pp_thumb.is_null() {
        return E_INVALIDARG;
    }
    if (*this).inner.container == GUID_ContainerFormatIco {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(pp_thumb, this as *mut c_void);
        return S_OK;
    }
    WINCODEC_ERR_CODECNOTHUMBNAIL
}

// Secondary IWICDdsFrameDecode methods
unsafe extern "win64" fn dds_frame_qi(
    sec: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    frame_dec_qi(DualObj::<FrameDecodeInner>::from_secondary(sec), riid, ppv)
}
unsafe extern "win64" fn dds_frame_add_ref(sec: *mut c_void) -> u32 {
    DualObj::add_ref(DualObj::<FrameDecodeInner>::from_secondary(sec))
}
unsafe extern "win64" fn dds_frame_release(sec: *mut c_void) -> u32 {
    DualObj::release(DualObj::<FrameDecodeInner>::from_secondary(sec))
}
unsafe extern "win64" fn dds_frame_get_size_in_blocks(
    sec: *mut c_void,
    pw: *mut u32,
    ph: *mut u32,
) -> HRESULT {
    if sec.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let this = DualObj::<FrameDecodeInner>::from_secondary(sec);
    let f = &(*this).inner.frame;
    let Some(ref meta) = f.dds_meta else {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    };
    std::ptr::write_unaligned(pw, meta.width_in_blocks);
    std::ptr::write_unaligned(ph, meta.height_in_blocks);
    S_OK
}
unsafe extern "win64" fn dds_frame_get_format_info(
    sec: *mut c_void,
    pinfo: *mut WICDdsFormatInfo,
) -> HRESULT {
    if sec.is_null() || pinfo.is_null() {
        return E_INVALIDARG;
    }
    let this = DualObj::<FrameDecodeInner>::from_secondary(sec);
    let f = &(*this).inner.frame;
    let Some(ref meta) = f.dds_meta else {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    };
    std::ptr::write_unaligned(pinfo, meta.format_info);
    S_OK
}
unsafe extern "win64" fn dds_frame_copy_blocks(
    sec: *mut c_void,
    prc: *const WICRect,
    stride: u32,
    buf_size: u32,
    buf: *mut u8,
) -> HRESULT {
    if sec.is_null() || buf.is_null() {
        return E_INVALIDARG;
    }
    let this = DualObj::<FrameDecodeInner>::from_secondary(sec);
    let f = &(*this).inner.frame;
    let Some(ref meta) = f.dds_meta else {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    };
    let bpb = meta.format_info.BytesPerBlock;
    let src_stride = meta.width_in_blocks as usize * bpb as usize;
    copy_pixels(
        bpb * 8,
        meta.block_data.as_ptr(),
        meta.width_in_blocks,
        meta.height_in_blocks,
        src_stride,
        prc,
        stride,
        buf_size,
        buf,
    )
}

fn frame_decode_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            frame_dec_qi as *const () as usize,
            frame_dec_add_ref as *const () as usize,
            frame_dec_release as *const () as usize,
            frame_dec_get_size as *const () as usize,
            frame_dec_get_pixel_format as *const () as usize,
            frame_dec_get_resolution as *const () as usize,
            frame_dec_copy_palette as *const () as usize,
            frame_dec_copy_pixels as *const () as usize,
            frame_dec_get_metadata_reader as *const () as usize,
            frame_dec_get_color_contexts as *const () as usize,
            frame_dec_get_thumbnail as *const () as usize,
        ]
    })
}

fn dds_frame_decode_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dds_frame_qi as *const () as usize,
            dds_frame_add_ref as *const () as usize,
            dds_frame_release as *const () as usize,
            dds_frame_get_size_in_blocks as *const () as usize,
            dds_frame_get_format_info as *const () as usize,
            dds_frame_copy_blocks as *const () as usize,
        ]
    })
}

fn new_frame_decode(container: Guid, frame: Arc<DecodedFrame>) -> *mut c_void {
    DualObj::new(
        frame_decode_vtbl(),
        dds_frame_decode_vtbl(),
        FrameDecodeInner { container, frame },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmapDecoder (14 slots) + Secondary IWICDdsDecoder (5 slots)
// ============================================================================

struct DecoderState {
    expected_container: Option<Guid>,
    decoded: Option<Arc<DecodedImage>>,
}

struct DecoderInner {
    state: Mutex<DecoderState>,
}

type PDecoder = *mut DualObj<DecoderInner>;

unsafe extern "win64" fn dec_qi(
    this: PDecoder,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWICBitmapDecoder {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IWICDdsDecoder {
        let is_dds = {
            let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.expected_container == Some(GUID_ContainerFormatDds)
                || st
                    .decoded
                    .as_ref()
                    .is_some_and(|d| d.container_format == GUID_ContainerFormatDds)
        };
        if is_dds {
            DualObj::add_ref(this);
            std::ptr::write_unaligned(ppv, DualObj::secondary_ptr(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    } else {
        warn_qi_failed_once("WicBitmapDecoder", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn dec_add_ref(this: PDecoder) -> u32 {
    DualObj::add_ref(this)
}

unsafe extern "win64" fn dec_release(this: PDecoder) -> u32 {
    DualObj::release(this)
}

unsafe extern "win64" fn dec_query_capability(
    this: PDecoder,
    p_stream: *mut c_void,
    pdw_cap: *mut u32,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() || pdw_cap.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_cap, 0);
    let bytes = match istream_read_all(p_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let expected = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .expected_container;
    let detected = detect_container_format(&bytes);
    let can_decode = match (expected, detected) {
        (Some(exp), Some(det)) if exp == det => decode_by_container(&exp, &bytes).is_ok(),
        (None, Some(det)) => decode_by_container(&det, &bytes).is_ok(),
        _ => false,
    };
    if can_decode {
        let caps = WICBitmapDecoderCapabilitySameEncoder
            | WICBitmapDecoderCapabilityCanDecodeAllImages
            | WICBitmapDecoderCapabilityCanDecodeSomeImages;
        std::ptr::write_unaligned(pdw_cap, caps);
    }
    S_OK
}

unsafe extern "win64" fn dec_initialize(
    this: PDecoder,
    p_stream: *mut c_void,
    _cache_options: u32,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() {
        return E_INVALIDARG;
    }
    let expected = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.decoded.is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.expected_container
    };
    let bytes = match istream_read_all(p_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let img = match expected {
        Some(c) => match decode_by_container(&c, &bytes) {
            Ok(i) => i,
            Err(hr) => return hr,
        },
        None => match decode_auto(&bytes) {
            Ok(i) => i,
            Err(hr) => return hr,
        },
    };
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.decoded.is_some() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    st.expected_container = Some(img.container_format);
    st.decoded = Some(Arc::new(img));
    S_OK
}

unsafe extern "win64" fn dec_get_container_format(
    this: PDecoder,
    pguid: *mut Guid,
) -> HRESULT {
    if this.is_null() || pguid.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref img) = st.decoded {
        write_guid(pguid, img.container_format);
        S_OK
    } else if let Some(exp) = st.expected_container {
        write_guid(pguid, exp);
        S_OK
    } else {
        WINCODEC_ERR_NOTINITIALIZED
    }
}

unsafe extern "win64" fn dec_get_decoder_info(
    this: PDecoder,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_info);
    if this.is_null() || pp_info.is_null() {
        return E_INVALIDARG;
    }
    let clsid = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref img) = st.decoded {
            img.decoder_clsid
        } else if let Some(exp) = st.expected_container {
            DECODER_METAS
                .iter()
                .find(|m| m.container == exp)
                .map(|m| m.clsid)
                .unwrap_or(CLSID_WICBmpDecoder)
        } else {
            return WINCODEC_ERR_NOTINITIALIZED;
        }
    };
    create_component_info_by_clsid(&clsid, pp_info)
}

unsafe extern "win64" fn dec_copy_palette(this: PDecoder, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let colors = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.decoded
            .as_ref()
            .and_then(|d| d.frames.first())
            .map(|f| f.palette.clone())
    };
    let Some(colors) = colors else {
        return WINCODEC_ERR_PALETTEUNAVAILABLE;
    };
    if colors.is_empty() {
        return WINCODEC_ERR_PALETTEUNAVAILABLE;
    }
    com_call_slot(p_pal, 4, colors.as_ptr() as u64, colors.len() as u64, 0)
}

unsafe extern "win64" fn dec_get_metadata_reader(
    this: PDecoder,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_reader);
    if this.is_null() || pp_reader.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref img) = st.decoded else {
        return WINCODEC_ERR_NOTINITIALIZED;
    };
    if img.container_format == GUID_ContainerFormatBmp
        || img.container_format == GUID_ContainerFormatIco
    {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    }
    std::ptr::write_unaligned(pp_reader, new_wic_metadata_query_reader(img.container_format));
    S_OK
}

unsafe extern "win64" fn dec_get_preview(
    _this: PDecoder,
    pp_src: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_src);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

unsafe extern "win64" fn dec_get_color_contexts(
    _this: PDecoder,
    _c_count: u32,
    _pp_ctx: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    if pc_actual.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_actual, 0);
    S_OK
}

unsafe extern "win64" fn dec_get_thumbnail(
    _this: PDecoder,
    pp_thumb: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_thumb);
    WINCODEC_ERR_CODECNOTHUMBNAIL
}

unsafe extern "win64" fn dec_get_frame_count(this: PDecoder, p_count: *mut u32) -> HRESULT {
    if this.is_null() || p_count.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref img) = st.decoded else {
        std::ptr::write_unaligned(p_count, 0);
        return S_OK;
    };
    std::ptr::write_unaligned(p_count, img.frames.len() as u32);
    S_OK
}

unsafe extern "win64" fn dec_get_frame(
    this: PDecoder,
    index: u32,
    pp_frame: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_frame);
    if this.is_null() || pp_frame.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref img) = st.decoded else {
        return WINCODEC_ERR_NOTINITIALIZED;
    };
    let Some(frame) = img.frames.get(index as usize) else {
        return WINCODEC_ERR_FRAMEMISSING;
    };
    let obj = new_frame_decode(img.container_format, Arc::new(frame.clone()));
    std::ptr::write_unaligned(pp_frame, obj);
    S_OK
}

// Secondary IWICDdsDecoder methods
unsafe extern "win64" fn dds_dec_qi(
    sec: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dec_qi(DualObj::<DecoderInner>::from_secondary(sec), riid, ppv)
}
unsafe extern "win64" fn dds_dec_add_ref(sec: *mut c_void) -> u32 {
    DualObj::add_ref(DualObj::<DecoderInner>::from_secondary(sec))
}
unsafe extern "win64" fn dds_dec_release(sec: *mut c_void) -> u32 {
    DualObj::release(DualObj::<DecoderInner>::from_secondary(sec))
}
unsafe extern "win64" fn dds_dec_get_parameters(
    sec: *mut c_void,
    params: *mut WICDdsParameters,
) -> HRESULT {
    if sec.is_null() || params.is_null() {
        return E_INVALIDARG;
    }
    let this = DualObj::<DecoderInner>::from_secondary(sec);
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref img) = st.decoded else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    let Some(p) = img.dds_params else {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    };
    std::ptr::write_unaligned(params, p);
    S_OK
}
unsafe extern "win64" fn dds_dec_get_frame(
    sec: *mut c_void,
    array_index: u32,
    mip_level: u32,
    slice_index: u32,
    pp_frame: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_frame);
    if sec.is_null() || pp_frame.is_null() {
        return E_INVALIDARG;
    }
    let this = DualObj::<DecoderInner>::from_secondary(sec);
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref img) = st.decoded else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    let Some(p) = img.dds_params else {
        return WINCODEC_ERR_UNSUPPORTEDOPERATION;
    };
    let face_mult = if p.Dimension == WICDdsTextureCube { 6u32 } else { 1u32 };
    let total_arr = p.ArraySize.saturating_mul(face_mult);
    if array_index >= total_arr || mip_level >= p.MipLevels {
        return E_INVALIDARG;
    }
    let mut frames_per_arr = 0u32;
    let mut offset_in_arr = 0u32;
    let mut d = if p.Dimension == WICDdsTexture3D { p.Depth.max(1) } else { 1 };
    for m in 0..p.MipLevels {
        if m == mip_level {
            if slice_index >= d {
                return E_INVALIDARG;
            }
            offset_in_arr = frames_per_arr + slice_index;
        }
        frames_per_arr += d;
        d = (d / 2).max(1);
    }
    let flat_idx = (array_index * frames_per_arr + offset_in_arr) as usize;
    let Some(frame) = img.frames.get(flat_idx) else {
        return WINCODEC_ERR_FRAMEMISSING;
    };
    std::ptr::write_unaligned(pp_frame, new_frame_decode(img.container_format, Arc::new(frame.clone())));
    S_OK
}

fn decoder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dec_qi as *const () as usize,
            dec_add_ref as *const () as usize,
            dec_release as *const () as usize,
            dec_query_capability as *const () as usize,
            dec_initialize as *const () as usize,
            dec_get_container_format as *const () as usize,
            dec_get_decoder_info as *const () as usize,
            dec_copy_palette as *const () as usize,
            dec_get_metadata_reader as *const () as usize,
            dec_get_preview as *const () as usize,
            dec_get_color_contexts as *const () as usize,
            dec_get_thumbnail as *const () as usize,
            dec_get_frame_count as *const () as usize,
            dec_get_frame as *const () as usize,
        ]
    })
}

fn dds_decoder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dds_dec_qi as *const () as usize,
            dds_dec_add_ref as *const () as usize,
            dds_dec_release as *const () as usize,
            dds_dec_get_parameters as *const () as usize,
            dds_dec_get_frame as *const () as usize,
        ]
    })
}

pub fn new_wic_decoder(expected_container: Option<Guid>) -> *mut c_void {
    DualObj::new(
        decoder_vtbl(),
        dds_decoder_vtbl(),
        DecoderInner {
            state: Mutex::new(DecoderState {
                expected_container,
                decoded: None,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmapEncoder (13 slots) & IWICBitmapFrameEncode (14 slots)
// ============================================================================

struct EncodedFrameData {
    width: u32,
    height: u32,
    pixel_format: Guid,
    stride: u32,
    pixels: Vec<u8>,
    palette: Vec<u32>,
    dpi_x: f64,
    dpi_y: f64,
}

struct EncoderState {
    container: Guid,
    stream: Option<Arc<ComPtr>>,
    palette: Vec<u32>,
    frames: Vec<EncodedFrameData>,
    committed: bool,
}

pub struct EncoderInner {
    state: Arc<Mutex<EncoderState>>,
}

type PEncoder = *mut ComObj<EncoderInner>;

struct FrameEncodeState {
    parent: Arc<Mutex<EncoderState>>,
    initialized: bool,
    width: u32,
    height: u32,
    pixel_format: Option<Guid>,
    dpi_x: f64,
    dpi_y: f64,
    palette: Vec<u32>,
    stride: u32,
    pixels: Vec<u8>,
    lines_written: u32,
    committed: bool,
}

pub struct FrameEncodeInner {
    state: Mutex<FrameEncodeState>,
}

type PFrameEncode = *mut ComObj<FrameEncodeInner>;

fn negotiate_encoder_format(container: &Guid, requested: &Guid) -> Guid {
    if *container == GUID_ContainerFormatBmp {
        if *requested == GUID_WICPixelFormat24bppBGR
            || *requested == GUID_WICPixelFormat32bppBGR
            || *requested == GUID_WICPixelFormat32bppBGRA
            || *requested == GUID_WICPixelFormat16bppBGR555
            || *requested == GUID_WICPixelFormat8bppIndexed
            || *requested == GUID_WICPixelFormat4bppIndexed
            || *requested == GUID_WICPixelFormat1bppIndexed
        {
            *requested
        } else {
            GUID_WICPixelFormat24bppBGR
        }
    } else if *container == GUID_ContainerFormatPng {
        if *requested == GUID_WICPixelFormat32bppBGRA
            || *requested == GUID_WICPixelFormat32bppRGBA
            || *requested == GUID_WICPixelFormat24bppBGR
            || *requested == GUID_WICPixelFormat24bppRGB
            || *requested == GUID_WICPixelFormat8bppGray
            // Packed PNG palette formats per Wine 12.0-rc2
            // dlls/windowscodecs/libpng.c (LGPL-2.1-or-later).
            || *requested == GUID_WICPixelFormat1bppIndexed
            || *requested == GUID_WICPixelFormat2bppIndexed
            || *requested == GUID_WICPixelFormat4bppIndexed
            || *requested == GUID_WICPixelFormat8bppIndexed
            || *requested == GUID_WICPixelFormat48bppRGB
            || *requested == GUID_WICPixelFormat64bppRGBA
        {
            *requested
        } else {
            GUID_WICPixelFormat32bppBGRA
        }
    } else {
        GUID_WICPixelFormat24bppBGR
    }
}

unsafe extern "win64" fn fe_qi(
    this: PFrameEncode,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapFrameEncode])
}

unsafe extern "win64" fn fe_initialize(
    this: PFrameEncode,
    _opts: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized {
        return WINCODEC_ERR_WRONGSTATE;
    }
    st.initialized = true;
    S_OK
}

unsafe extern "win64" fn fe_set_size(this: PFrameEncode, w: u32, h: u32) -> HRESULT {
    if this.is_null() || w == 0 || h == 0 {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized || !st.pixels.is_empty() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    st.width = w;
    st.height = h;
    S_OK
}

unsafe extern "win64" fn fe_set_resolution_impl(
    this: PFrameEncode,
    dpi_x: f64,
    dpi_y: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return WINCODEC_ERR_WRONGSTATE;
    }
    st.dpi_x = dpi_x;
    st.dpi_y = dpi_y;
    S_OK
}
crate::win64_bridge!(fn fe_set_resolution_impl(PFrameEncode, f64, f64) -> HRESULT);

unsafe extern "win64" fn fe_set_pixel_format(
    this: PFrameEncode,
    pfmt: *mut Guid,
) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized || !st.pixels.is_empty() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let container = st.parent.lock().unwrap_or_else(|e| e.into_inner()).container;
    let req = std::ptr::read_unaligned(pfmt);
    let chosen = negotiate_encoder_format(&container, &req);
    st.pixel_format = Some(chosen);
    write_guid(pfmt, chosen);
    S_OK
}

unsafe extern "win64" fn fe_set_color_contexts(
    _this: PFrameEncode,
    _c_count: u32,
    _pp_ctx: *mut *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn fe_set_palette(this: PFrameEncode, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let colors = read_palette_colors(p_pal);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return WINCODEC_ERR_NOTINITIALIZED;
    }
    st.palette = colors;
    S_OK
}

unsafe extern "win64" fn fe_set_thumbnail(
    _this: PFrameEncode,
    _p_thumb: *mut c_void,
) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

unsafe extern "win64" fn fe_write_pixels(
    this: PFrameEncode,
    line_count: u32,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_pixels: *const u8,
) -> HRESULT {
    if this.is_null() || (line_count > 0 && pb_pixels.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized || st.committed || st.width == 0 || st.height == 0 {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let fmt = match st.pixel_format {
        Some(f) => f,
        None => {
            let container = st.parent.lock().unwrap_or_else(|e| e.into_inner()).container;
            let def = negotiate_encoder_format(&container, &GUID_WICPixelFormat32bppBGRA);
            st.pixel_format = Some(def);
            def
        }
    };
    let Some(bpp) = pixel_format_bpp(&fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(row_bytes) = packed_row_bytes(st.width, bpp) else {
        return E_INVALIDARG;
    };
    if cb_stride < row_bytes {
        return E_INVALIDARG;
    }
    if st.lines_written.saturating_add(line_count) > st.height {
        return WINCODEC_ERR_CODECTOOMANYSCANLINES;
    }
    if line_count == 0 {
        return S_OK;
    }
    let min_in = (cb_stride as u64) * ((line_count - 1) as u64) + row_bytes as u64;
    if (cb_buf_size as u64) < min_in {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    if st.pixels.is_empty() {
        let stride = aligned_stride(st.width, bpp).unwrap_or(row_bytes);
        let total = match checked_image_buf_len(stride as usize, st.height as usize) {
            Ok(n) => n,
            Err(hr) => return hr,
        };
        st.stride = stride;
        st.pixels = vec![0u8; total];
    }
    let dst_stride = st.stride as usize;
    let start_line = st.lines_written as usize;
    for i in 0..(line_count as usize) {
        let dst_off = (start_line + i) * dst_stride;
        std::ptr::copy_nonoverlapping(
            pb_pixels.add(i * cb_stride as usize),
            st.pixels.as_mut_ptr().add(dst_off),
            row_bytes as usize,
        );
    }
    st.lines_written += line_count;
    S_OK
}

unsafe extern "win64" fn fe_write_source(
    this: PFrameEncode,
    p_src: *mut c_void,
    prc: *const WICRect,
) -> HRESULT {
    if this.is_null() || p_src.is_null() {
        return E_INVALIDARG;
    }
    let (src_w, src_h) = match source_get_size(p_src) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let rc = if prc.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: src_w as i32,
            Height: src_h as i32,
        }
    } else {
        let r = std::ptr::read_unaligned(prc);
        if r.Width <= 0 || r.Height <= 0 {
            WICRect {
                X: 0,
                Y: 0,
                Width: src_w as i32,
                Height: src_h as i32,
            }
        } else {
            r
        }
    };
    let src_fmt = match source_get_pixel_format(p_src) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let src_res = source_get_resolution(p_src).ok();
    let (dst_fmt, dst_w, dst_h) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized || st.committed {
            return WINCODEC_ERR_WRONGSTATE;
        }
        if st.width == 0 && st.height == 0 {
            st.width = rc.Width as u32;
            st.height = rc.Height as u32;
        }
        let container = st.parent.lock().unwrap_or_else(|e| e.into_inner()).container;
        let chosen = match st.pixel_format {
            Some(f) => f,
            None => {
                let c = negotiate_encoder_format(&container, &src_fmt);
                st.pixel_format = Some(c);
                c
            }
        };
        if st.dpi_x == 0.0 || st.dpi_y == 0.0 {
            if let Some((dx, dy)) = src_res {
                st.dpi_x = dx;
                st.dpi_y = dy;
            }
        }
        (chosen, st.width, st.height)
    };
    if rc.Width as u32 != dst_w || rc.Height as u32 > dst_h {
        return E_INVALIDARG;
    }

    let Some(src_bpp) = pixel_format_bpp(&src_fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(src_stride) = packed_row_bytes(rc.Width as u32, src_bpp) else {
        return E_INVALIDARG;
    };
    let src_len = match checked_image_buf_len(src_stride as usize, rc.Height as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let src_len_u32 = match u32::try_from(src_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut src_buf = vec![0u8; src_len];
    let hr = source_copy_pixels(p_src, &rc, src_stride, src_len_u32, src_buf.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let src_pal = extract_palette_from_source(p_src);
    if !src_pal.is_empty() {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.palette.is_empty() {
            st.palette = src_pal.clone();
        }
    }

    let Some(dst_bpp) = pixel_format_bpp(&dst_fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(dst_stride) = packed_row_bytes(rc.Width as u32, dst_bpp) else {
        return E_INVALIDARG;
    };
    let dst_len = match checked_image_buf_len(dst_stride as usize, rc.Height as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let dst_len_u32 = match u32::try_from(dst_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut dst_buf = vec![0u8; dst_len];
    let dst_pal = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).palette.clone();
    if let Err(e) = convert_buffer(
        &src_fmt,
        &src_buf,
        src_stride,
        &src_pal,
        &dst_fmt,
        &mut dst_buf,
        dst_stride,
        &dst_pal,
        rc.Width as u32,
        rc.Height as u32,
        0.0,
    ) {
        return e;
    }
    fe_write_pixels(this, rc.Height as u32, dst_stride, dst_len_u32, dst_buf.as_ptr())
}

unsafe extern "win64" fn fe_commit(this: PFrameEncode) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized || st.committed || st.width == 0 || st.height == 0 || st.pixels.is_empty() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let fmt = st.pixel_format.unwrap_or(GUID_WICPixelFormat32bppBGRA);
    let data = EncodedFrameData {
        width: st.width,
        height: st.height,
        pixel_format: fmt,
        stride: st.stride,
        pixels: std::mem::take(&mut st.pixels),
        palette: st.palette.clone(),
        dpi_x: if st.dpi_x > 0.0 { st.dpi_x } else { 96.0 },
        dpi_y: if st.dpi_y > 0.0 { st.dpi_y } else { 96.0 },
    };
    st.committed = true;
    let parent = st.parent.clone();
    drop(st);
    let mut enc = parent.lock().unwrap_or_else(|e| e.into_inner());
    enc.frames.push(data);
    S_OK
}

unsafe extern "win64" fn fe_get_metadata_writer(
    _this: PFrameEncode,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_writer);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

fn frame_encode_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fe_qi as *const () as usize,
            com_add_ref::<FrameEncodeInner> as *const () as usize,
            com_release::<FrameEncodeInner> as *const () as usize,
            fe_initialize as *const () as usize,
            fe_set_size as *const () as usize,
            crate::bridge_entry!(fe_set_resolution_impl) as usize,
            fe_set_pixel_format as *const () as usize,
            fe_set_color_contexts as *const () as usize,
            fe_set_palette as *const () as usize,
            fe_set_thumbnail as *const () as usize,
            fe_write_pixels as *const () as usize,
            fe_write_source as *const () as usize,
            fe_commit as *const () as usize,
            fe_get_metadata_writer as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn enc_qi(
    this: PEncoder,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapEncoder])
}

unsafe extern "win64" fn enc_initialize(
    this: PEncoder,
    p_stream: *mut c_void,
    _cache_option: u32,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_stream).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.stream.is_some() {
            drop(st);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.stream = Some(retained);
    }
    S_OK
}

unsafe extern "win64" fn enc_get_container_format(this: PEncoder, pguid: *mut Guid) -> HRESULT {
    if this.is_null() || pguid.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    write_guid(pguid, st.container);
    S_OK
}

unsafe extern "win64" fn enc_get_encoder_info(
    this: PEncoder,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_info);
    if this.is_null() || pp_info.is_null() {
        return E_INVALIDARG;
    }
    let container = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).container;
    let Some(meta) = ENCODER_METAS.iter().find(|m| m.container == container) else {
        return WINCODEC_ERR_COMPONENTNOTFOUND;
    };
    create_component_info_by_clsid(&meta.clsid, pp_info)
}

unsafe extern "win64" fn enc_set_color_contexts(
    _this: PEncoder,
    _c_count: u32,
    _pp_ctx: *mut *mut c_void,
) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

unsafe extern "win64" fn enc_set_palette(this: PEncoder, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let colors = read_palette_colors(p_pal);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.palette = colors;
    S_OK
}

unsafe extern "win64" fn enc_set_thumbnail(_this: PEncoder, _p_thumb: *mut c_void) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

unsafe extern "win64" fn enc_set_preview(_this: PEncoder, _p_prev: *mut c_void) -> HRESULT {
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

unsafe extern "win64" fn enc_create_new_frame(
    this: PEncoder,
    pp_frame: *mut *mut c_void,
    pp_opts: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_frame);
    write_null_out(pp_opts);
    if this.is_null() || pp_frame.is_null() {
        return E_INVALIDARG;
    }
    let parent = ComObj::inner(this).state.clone();
    {
        let st = parent.lock().unwrap_or_else(|e| e.into_inner());
        if st.stream.is_none() || st.committed {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let frame = ComObj::new(
        frame_encode_vtbl(),
        FrameEncodeInner {
            state: Mutex::new(FrameEncodeState {
                parent,
                initialized: false,
                width: 0,
                height: 0,
                pixel_format: None,
                dpi_x: 0.0,
                dpi_y: 0.0,
                palette: Vec::new(),
                stride: 0,
                pixels: Vec::new(),
                lines_written: 0,
                committed: false,
            }),
        },
    );
    std::ptr::write_unaligned(pp_frame, frame as *mut c_void);
    if !pp_opts.is_null() {
        std::ptr::write_unaligned(pp_opts, new_wic_property_bag());
    }
    S_OK
}

unsafe extern "win64" fn enc_commit(this: PEncoder) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (stream, container, frame, enc_pal) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.committed {
            return WINCODEC_ERR_WRONGSTATE;
        }
        let Some(stream) = st.stream.clone() else {
            return WINCODEC_ERR_NOTINITIALIZED;
        };
        let Some(frame) = st.frames.pop() else {
            return WINCODEC_ERR_FRAMEMISSING;
        };
        st.committed = true;
        (stream, st.container, frame, st.palette.clone())
    };
    let pal = if frame.palette.is_empty() { &enc_pal } else { &frame.palette };
    let encoded = if container == GUID_ContainerFormatBmp {
        encode_bmp(
            frame.width,
            frame.height,
            &frame.pixel_format,
            frame.stride,
            &frame.pixels,
            pal,
            frame.dpi_x,
            frame.dpi_y,
        )
    } else if container == GUID_ContainerFormatPng {
        encode_png(
            frame.width,
            frame.height,
            &frame.pixel_format,
            frame.stride,
            &frame.pixels,
            pal,
            frame.dpi_x,
            frame.dpi_y,
        )
    } else if container == GUID_ContainerFormatJpeg {
        encode_jpeg(
            frame.width,
            frame.height,
            &frame.pixel_format,
            frame.stride,
            &frame.pixels,
        )
    } else {
        Err(WINCODEC_ERR_COMPONENTNOTFOUND)
    };
    match encoded {
        Ok(bytes) => istream_write_all(stream.as_ptr(), &bytes),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn enc_get_metadata_writer(
    _this: PEncoder,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_writer);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

fn encoder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enc_qi as *const () as usize,
            com_add_ref::<EncoderInner> as *const () as usize,
            com_release::<EncoderInner> as *const () as usize,
            enc_initialize as *const () as usize,
            enc_get_container_format as *const () as usize,
            enc_get_encoder_info as *const () as usize,
            enc_set_color_contexts as *const () as usize,
            enc_set_palette as *const () as usize,
            enc_set_thumbnail as *const () as usize,
            enc_set_preview as *const () as usize,
            enc_create_new_frame as *const () as usize,
            enc_commit as *const () as usize,
            enc_get_metadata_writer as *const () as usize,
        ]
    })
}

pub fn new_wic_encoder(container: Guid) -> Result<*mut c_void, HRESULT> {
    if !ENCODER_METAS.iter().any(|m| m.container == container) {
        return Err(WINCODEC_ERR_COMPONENTNOTFOUND);
    }
    Ok(ComObj::new(
        encoder_vtbl(),
        EncoderInner {
            state: Arc::new(Mutex::new(EncoderState {
                container,
                stream: None,
                palette: Vec::new(),
                frames: Vec::new(),
                committed: false,
            })),
        },
    ) as *mut c_void)
}

// ============================================================================
// IWICComponentInfo / IWICPixelFormatInfo2 / IWICBitmapDecoderInfo /
// IWICBitmapEncoderInfo / IWICFormatConverterInfo
// ============================================================================

struct PixelFormatInfoInner {
    desc: &'static PixelFormatDesc,
}
type PPixelFormatInfo = *mut ComObj<PixelFormatInfoInner>;

unsafe extern "win64" fn pfi_qi(
    this: PPixelFormatInfo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWICComponentInfo, IID_IWICPixelFormatInfo, IID_IWICPixelFormatInfo2],
    )
}
unsafe extern "win64" fn pfi_get_type(_this: PPixelFormatInfo, p: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, WICPixelFormat);
    S_OK
}
unsafe extern "win64" fn pfi_get_clsid(this: PPixelFormatInfo, p: *mut Guid) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    write_guid(p, ComObj::inner(this).desc.guid);
    S_OK
}
unsafe extern "win64" fn pfi_get_signing(_this: PPixelFormatInfo, p: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, WICComponentSigned | WICComponentSafe);
    S_OK
}
unsafe extern "win64" fn pfi_get_author(
    _this: PPixelFormatInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("Microsoft Corporation", cch, buf, pcch)
}
unsafe extern "win64" fn pfi_get_vendor(_this: PPixelFormatInfo, p: *mut Guid) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    write_guid(p, GUID_VendorMicrosoft);
    S_OK
}
unsafe extern "win64" fn pfi_get_version(
    _this: PPixelFormatInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn pfi_get_spec_version(
    _this: PPixelFormatInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn pfi_get_friendly_name(
    this: PPixelFormatInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_wic_string(ComObj::inner(this).desc.friendly_name, cch, buf, pcch)
}
unsafe extern "win64" fn pfi_get_format_guid(this: PPixelFormatInfo, p: *mut Guid) -> HRESULT {
    pfi_get_clsid(this, p)
}
unsafe extern "win64" fn pfi_get_color_context(
    _this: PPixelFormatInfo,
    pp: *mut *mut c_void,
) -> HRESULT {
    if pp.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pp, new_wic_color_context());
    S_OK
}
unsafe extern "win64" fn pfi_get_bpp(this: PPixelFormatInfo, p: *mut u32) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, ComObj::inner(this).desc.bpp);
    S_OK
}
unsafe extern "win64" fn pfi_get_channel_count(this: PPixelFormatInfo, p: *mut u32) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, ComObj::inner(this).desc.channel_count);
    S_OK
}
unsafe extern "win64" fn pfi_get_channel_mask(
    this: PPixelFormatInfo,
    channel_idx: u32,
    cb_buf: u32,
    pb_buf: *mut u8,
    pcb_actual: *mut u32,
) -> HRESULT {
    if this.is_null() || pcb_actual.is_null() {
        return E_INVALIDARG;
    }
    let masks = ComObj::inner(this).desc.masks;
    let Some(mask) = masks.get(channel_idx as usize) else {
        return E_INVALIDARG;
    };
    let len = mask.len() as u32;
    std::ptr::write_unaligned(pcb_actual, len);
    if pb_buf.is_null() || cb_buf == 0 {
        return S_OK;
    }
    if cb_buf < len {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    std::ptr::copy_nonoverlapping(mask.as_ptr(), pb_buf, mask.len());
    S_OK
}
unsafe extern "win64" fn pfi_supports_transparency(this: PPixelFormatInfo, p: *mut BOOL) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).desc.supports_transparency { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn pfi_get_numeric_repr(this: PPixelFormatInfo, p: *mut u32) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, ComObj::inner(this).desc.numeric_repr);
    S_OK
}

fn pixel_format_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pfi_qi as *const () as usize,
            com_add_ref::<PixelFormatInfoInner> as *const () as usize,
            com_release::<PixelFormatInfoInner> as *const () as usize,
            pfi_get_type as *const () as usize,
            pfi_get_clsid as *const () as usize,
            pfi_get_signing as *const () as usize,
            pfi_get_author as *const () as usize,
            pfi_get_vendor as *const () as usize,
            pfi_get_version as *const () as usize,
            pfi_get_spec_version as *const () as usize,
            pfi_get_friendly_name as *const () as usize,
            pfi_get_format_guid as *const () as usize,
            pfi_get_color_context as *const () as usize,
            pfi_get_bpp as *const () as usize,
            pfi_get_channel_count as *const () as usize,
            pfi_get_channel_mask as *const () as usize,
            pfi_supports_transparency as *const () as usize,
            pfi_get_numeric_repr as *const () as usize,
        ]
    })
}

struct CodecInfoInner {
    meta: &'static CodecMeta,
}
type PCodecInfo = *mut ComObj<CodecInfoInner>;

unsafe extern "win64" fn ci_qi(
    this: PCodecInfo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let is_dec = ComObj::inner(this).meta.is_decoder;
    if is_dec {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IWICComponentInfo, IID_IWICBitmapCodecInfo, IID_IWICBitmapDecoderInfo],
        )
    } else {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IWICComponentInfo, IID_IWICBitmapCodecInfo, IID_IWICBitmapEncoderInfo],
        )
    }
}
unsafe extern "win64" fn ci_get_type(this: PCodecInfo, p: *mut u32) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).meta.is_decoder { WICDecoder } else { WICEncoder });
    S_OK
}
unsafe extern "win64" fn ci_get_clsid(this: PCodecInfo, p: *mut Guid) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    write_guid(p, ComObj::inner(this).meta.clsid);
    S_OK
}
unsafe extern "win64" fn ci_get_signing(_this: PCodecInfo, p: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, WICComponentSigned | WICComponentSafe);
    S_OK
}
unsafe extern "win64" fn ci_get_author(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("Microsoft Corporation", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_vendor(_this: PCodecInfo, p: *mut Guid) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    write_guid(p, GUID_VendorMicrosoft);
    S_OK
}
unsafe extern "win64" fn ci_get_version(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_spec_version(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_friendly_name(
    this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_wic_string(ComObj::inner(this).meta.friendly_name, cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_container_format(this: PCodecInfo, p: *mut Guid) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    write_guid(p, ComObj::inner(this).meta.container);
    S_OK
}
unsafe extern "win64" fn ci_get_pixel_formats(
    this: PCodecInfo,
    c_formats: u32,
    p_formats: *mut Guid,
    pc_actual: *mut u32,
) -> HRESULT {
    if this.is_null() || pc_actual.is_null() {
        return E_INVALIDARG;
    }
    let fmts = ComObj::inner(this).meta.pixel_formats;
    std::ptr::write_unaligned(pc_actual, fmts.len() as u32);
    if p_formats.is_null() || c_formats == 0 {
        return S_OK;
    }
    let n = (c_formats as usize).min(fmts.len());
    for i in 0..n {
        write_guid(p_formats.add(i), fmts[i]);
    }
    S_OK
}
unsafe extern "win64" fn ci_get_cm_version(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_dev_mfr(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_dev_models(
    _this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    write_wic_string("", cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_mime_types(
    this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_wic_string(ComObj::inner(this).meta.mime_types, cch, buf, pcch)
}
unsafe extern "win64" fn ci_get_file_extensions(
    this: PCodecInfo,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    write_wic_string(ComObj::inner(this).meta.extensions, cch, buf, pcch)
}
unsafe extern "win64" fn ci_supports_animation(this: PCodecInfo, p: *mut BOOL) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).meta.supports_animation { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ci_supports_chroma_key(this: PCodecInfo, p: *mut BOOL) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).meta.supports_chroma_key { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ci_supports_lossless(this: PCodecInfo, p: *mut BOOL) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).meta.supports_lossless { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ci_supports_multiframe(this: PCodecInfo, p: *mut BOOL) -> HRESULT {
    if this.is_null() || p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, if ComObj::inner(this).meta.supports_multiframe { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ci_matches_mime(
    this: PCodecInfo,
    wz_mime: LPCWSTR,
    pf: *mut BOOL,
) -> HRESULT {
    if this.is_null() || wz_mime.is_null() || pf.is_null() {
        return E_INVALIDARG;
    }
    let query = from_wide(wz_mime).to_ascii_lowercase();
    let matched = ComObj::inner(this)
        .meta
        .mime_types
        .split(',')
        .any(|m| m.trim().eq_ignore_ascii_case(&query));
    std::ptr::write_unaligned(pf, if matched { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn di_get_patterns(
    _this: PCodecInfo,
    _cb_size: u32,
    _p_patterns: *mut WICBitmapPattern,
    pc_patterns: *mut u32,
    pcb_actual: *mut u32,
) -> HRESULT {
    if !pc_patterns.is_null() {
        std::ptr::write_unaligned(pc_patterns, 0);
    }
    if !pcb_actual.is_null() {
        std::ptr::write_unaligned(pcb_actual, 0);
    }
    S_OK
}
unsafe extern "win64" fn di_matches_pattern(
    this: PCodecInfo,
    p_stream: *mut c_void,
    pf: *mut BOOL,
) -> HRESULT {
    if this.is_null() || p_stream.is_null() || pf.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pf, FALSE);
    let mut header = [0u8; 16];
    let hr = istream_seek(p_stream, 0, STREAM_SEEK_SET, None);
    if hr < 0 {
        return hr;
    }
    let n = match istream_read(p_stream, &mut header) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let detected = detect_container_format(&header[..n]);
    if detected == Some(ComObj::inner(this).meta.container) {
        std::ptr::write_unaligned(pf, TRUE);
    }
    S_OK
}
unsafe extern "win64" fn di_create_instance(
    this: PCodecInfo,
    pp_dec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_dec);
    if this.is_null() || pp_dec.is_null() {
        return E_INVALIDARG;
    }
    let dec = new_wic_decoder(Some(ComObj::inner(this).meta.container));
    std::ptr::write_unaligned(pp_dec, dec);
    S_OK
}
unsafe extern "win64" fn ei_create_instance(
    this: PCodecInfo,
    pp_enc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enc);
    if this.is_null() || pp_enc.is_null() {
        return E_INVALIDARG;
    }
    match new_wic_encoder(ComObj::inner(this).meta.container) {
        Ok(e) => {
            std::ptr::write_unaligned(pp_enc, e);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn decoder_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi as *const () as usize,
            com_add_ref::<CodecInfoInner> as *const () as usize,
            com_release::<CodecInfoInner> as *const () as usize,
            ci_get_type as *const () as usize,
            ci_get_clsid as *const () as usize,
            ci_get_signing as *const () as usize,
            ci_get_author as *const () as usize,
            ci_get_vendor as *const () as usize,
            ci_get_version as *const () as usize,
            ci_get_spec_version as *const () as usize,
            ci_get_friendly_name as *const () as usize,
            ci_get_container_format as *const () as usize,
            ci_get_pixel_formats as *const () as usize,
            ci_get_cm_version as *const () as usize,
            ci_get_dev_mfr as *const () as usize,
            ci_get_dev_models as *const () as usize,
            ci_get_mime_types as *const () as usize,
            ci_get_file_extensions as *const () as usize,
            ci_supports_animation as *const () as usize,
            ci_supports_chroma_key as *const () as usize,
            ci_supports_lossless as *const () as usize,
            ci_supports_multiframe as *const () as usize,
            ci_matches_mime as *const () as usize,
            di_get_patterns as *const () as usize,
            di_matches_pattern as *const () as usize,
            di_create_instance as *const () as usize,
        ]
    })
}

fn encoder_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ci_qi as *const () as usize,
            com_add_ref::<CodecInfoInner> as *const () as usize,
            com_release::<CodecInfoInner> as *const () as usize,
            ci_get_type as *const () as usize,
            ci_get_clsid as *const () as usize,
            ci_get_signing as *const () as usize,
            ci_get_author as *const () as usize,
            ci_get_vendor as *const () as usize,
            ci_get_version as *const () as usize,
            ci_get_spec_version as *const () as usize,
            ci_get_friendly_name as *const () as usize,
            ci_get_container_format as *const () as usize,
            ci_get_pixel_formats as *const () as usize,
            ci_get_cm_version as *const () as usize,
            ci_get_dev_mfr as *const () as usize,
            ci_get_dev_models as *const () as usize,
            ci_get_mime_types as *const () as usize,
            ci_get_file_extensions as *const () as usize,
            ci_supports_animation as *const () as usize,
            ci_supports_chroma_key as *const () as usize,
            ci_supports_lossless as *const () as usize,
            ci_supports_multiframe as *const () as usize,
            ci_matches_mime as *const () as usize,
            ei_create_instance as *const () as usize,
        ]
    })
}

struct ConverterInfoInner;
type PConvInfo = *mut ComObj<ConverterInfoInner>;

unsafe extern "win64" fn fci_qi(
    this: PConvInfo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICComponentInfo, IID_IWICFormatConverterInfo])
}
unsafe extern "win64" fn fci_get_type(_this: PConvInfo, p: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, WICPixelFormatConverter);
    S_OK
}
unsafe extern "win64" fn fci_get_clsid(_this: PConvInfo, p: *mut Guid) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    write_guid(p, CLSID_WICDefaultFormatConverter);
    S_OK
}
unsafe extern "win64" fn fci_get_signing(_this: PConvInfo, p: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(p, WICComponentSigned | WICComponentSafe);
    S_OK
}
unsafe extern "win64" fn fci_get_author(_: PConvInfo, cch: u32, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    write_wic_string("Microsoft Corporation", cch, buf, pcch)
}
unsafe extern "win64" fn fci_get_vendor(_: PConvInfo, p: *mut Guid) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    write_guid(p, GUID_VendorMicrosoft);
    S_OK
}
unsafe extern "win64" fn fci_get_version(_: PConvInfo, cch: u32, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn fci_get_spec_version(_: PConvInfo, cch: u32, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    write_wic_string("1.0.0.0", cch, buf, pcch)
}
unsafe extern "win64" fn fci_get_friendly_name(_: PConvInfo, cch: u32, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    write_wic_string("Default Pixel Format Converter", cch, buf, pcch)
}
unsafe extern "win64" fn fci_get_pixel_formats(
    _this: PConvInfo,
    c_formats: u32,
    p_formats: *mut Guid,
    pc_actual: *mut u32,
) -> HRESULT {
    if pc_actual.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pc_actual, PIXEL_FORMATS.len() as u32);
    if p_formats.is_null() || c_formats == 0 {
        return S_OK;
    }
    let n = (c_formats as usize).min(PIXEL_FORMATS.len());
    for i in 0..n {
        write_guid(p_formats.add(i), PIXEL_FORMATS[i].guid);
    }
    S_OK
}
unsafe extern "win64" fn fci_create_instance(_: PConvInfo, pp: *mut *mut c_void) -> HRESULT {
    write_null_out(pp);
    if pp.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pp, new_wic_format_converter());
    S_OK
}

fn converter_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fci_qi as *const () as usize,
            com_add_ref::<ConverterInfoInner> as *const () as usize,
            com_release::<ConverterInfoInner> as *const () as usize,
            fci_get_type as *const () as usize,
            fci_get_clsid as *const () as usize,
            fci_get_signing as *const () as usize,
            fci_get_author as *const () as usize,
            fci_get_vendor as *const () as usize,
            fci_get_version as *const () as usize,
            fci_get_spec_version as *const () as usize,
            fci_get_friendly_name as *const () as usize,
            fci_get_pixel_formats as *const () as usize,
            fci_create_instance as *const () as usize,
        ]
    })
}

pub unsafe fn create_component_info_by_clsid(
    clsid: &Guid,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_info);
    if pp_info.is_null() {
        return E_INVALIDARG;
    }
    if let Some(desc) = pixel_format_desc(clsid) {
        let obj = ComObj::new(pixel_format_info_vtbl(), PixelFormatInfoInner { desc });
        std::ptr::write_unaligned(pp_info, obj as *mut c_void);
        return S_OK;
    }
    if let Some(meta) = DECODER_METAS.iter().find(|m| m.clsid == *clsid) {
        let obj = ComObj::new(decoder_info_vtbl(), CodecInfoInner { meta });
        std::ptr::write_unaligned(pp_info, obj as *mut c_void);
        return S_OK;
    }
    if let Some(meta) = ENCODER_METAS.iter().find(|m| m.clsid == *clsid) {
        let obj = ComObj::new(encoder_info_vtbl(), CodecInfoInner { meta });
        std::ptr::write_unaligned(pp_info, obj as *mut c_void);
        return S_OK;
    }
    if *clsid == CLSID_WICDefaultFormatConverter {
        let obj = ComObj::new(converter_info_vtbl(), ConverterInfoInner);
        std::ptr::write_unaligned(pp_info, obj as *mut c_void);
        return S_OK;
    }
    WINCODEC_ERR_COMPONENTNOTFOUND
}

// ============================================================================
// IEnumUnknown (7 slots) for CreateComponentEnumerator
// ============================================================================

struct EnumUnknownState {
    items: Vec<Guid>,
    idx: usize,
}

struct EnumUnknownInner {
    state: Mutex<EnumUnknownState>,
}

type PEnumUnk = *mut ComObj<EnumUnknownInner>;

unsafe extern "win64" fn eu_qi(this: PEnumUnk, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumUnknown])
}

unsafe extern "win64" fn eu_next(
    this: PEnumUnk,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || (celt > 0 && rgelt.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && st.idx < st.items.len() {
        let g = st.items[st.idx];
        st.idx += 1;
        let mut obj: *mut c_void = std::ptr::null_mut();
        if create_component_info_by_clsid(&g, &mut obj) >= 0 && !obj.is_null() {
            std::ptr::write_unaligned(rgelt.add(fetched as usize), obj);
            fetched += 1;
        }
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn eu_skip(this: PEnumUnk, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.items.len().saturating_sub(st.idx);
    if (celt as usize) <= rem {
        st.idx += celt as usize;
        S_OK
    } else {
        st.idx = st.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn eu_reset(this: PEnumUnk) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).idx = 0;
    S_OK
}

unsafe extern "win64" fn eu_clone(this: PEnumUnk, pp: *mut *mut c_void) -> HRESULT {
    write_null_out(pp);
    if this.is_null() || pp.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let obj = ComObj::new(
        enum_unknown_vtbl(),
        EnumUnknownInner {
            state: Mutex::new(EnumUnknownState {
                items: st.items.clone(),
                idx: st.idx,
            }),
        },
    );
    std::ptr::write_unaligned(pp, obj as *mut c_void);
    S_OK
}

fn enum_unknown_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            eu_qi as *const () as usize,
            com_add_ref::<EnumUnknownInner> as *const () as usize,
            com_release::<EnumUnknownInner> as *const () as usize,
            eu_next as *const () as usize,
            eu_skip as *const () as usize,
            eu_reset as *const () as usize,
            eu_clone as *const () as usize,
        ]
    })
}

fn new_component_enumerator(component_types: u32) -> *mut c_void {
    let mut items = Vec::new();
    if (component_types & WICDecoder) != 0 {
        for m in DECODER_METAS {
            items.push(m.clsid);
        }
    }
    if (component_types & WICEncoder) != 0 {
        for m in ENCODER_METAS {
            items.push(m.clsid);
        }
    }
    if (component_types & WICPixelFormatConverter) != 0 {
        items.push(CLSID_WICDefaultFormatConverter);
    }
    if (component_types & WICPixelFormat) != 0 {
        for p in PIXEL_FORMATS {
            items.push(p.guid);
        }
    }
    ComObj::new(
        enum_unknown_vtbl(),
        EnumUnknownInner {
            state: Mutex::new(EnumUnknownState { items, idx: 0 }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICImagingFactory / IWICImagingFactory2 (29 slots) +
// Secondary IWICComponentFactory (35 slots)
// ============================================================================

struct ImagingFactoryInner;
type PImgFactory = *mut DualObj<ImagingFactoryInner>;

unsafe extern "win64" fn fac_qi(
    this: PImgFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWICImagingFactory || iid == IID_IWICImagingFactory2 {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IWICComponentFactory {
        DualObj::add_ref(this);
        std::ptr::write_unaligned(ppv, DualObj::secondary_ptr(this));
        S_OK
    } else {
        warn_qi_failed_once("WicImagingFactory", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn fac_add_ref(this: PImgFactory) -> u32 {
    DualObj::add_ref(this)
}

unsafe extern "win64" fn fac_release(this: PImgFactory) -> u32 {
    DualObj::release(this)
}

unsafe extern "win64" fn fac_create_decoder_from_filename(
    this: PImgFactory,
    wz_filename: LPCWSTR,
    pguid_vendor: *const Guid,
    dw_desired_access: u32,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_decoder);
    if this.is_null() || wz_filename.is_null() || pp_decoder.is_null() {
        return E_INVALIDARG;
    }
    let stream = new_wic_stream();
    let hr = com_call_slot(stream, 15, wz_filename as u64, dw_desired_access as u64, 0);
    if hr < 0 {
        com_call_release(stream);
        return hr;
    }
    let hr = fac_create_decoder_from_stream(this, stream, pguid_vendor, metadata_options, pp_decoder);
    com_call_release(stream);
    hr
}

unsafe extern "win64" fn fac_create_decoder_from_stream(
    _this: PImgFactory,
    p_stream: *mut c_void,
    _pguid_vendor: *const Guid,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_decoder);
    if p_stream.is_null() || pp_decoder.is_null() {
        return E_INVALIDARG;
    }
    let dec = new_wic_decoder(None);
    let hr = com_call_slot(dec, 4, p_stream as u64, metadata_options as u64, 0);
    if hr < 0 {
        com_call_release(dec);
        return hr;
    }
    std::ptr::write_unaligned(pp_decoder, dec);
    S_OK
}

unsafe extern "win64" fn fac_create_decoder_from_file_handle(
    this: PImgFactory,
    h_file: usize,
    pguid_vendor: *const Guid,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_decoder);
    if this.is_null() || h_file == 0 || h_file == usize::MAX || pp_decoder.is_null() {
        return E_INVALIDARG;
    }
    let handle = h_file as HANDLE;
    let mut size: i64 = 0;
    if crate::kernel32::file::GetFileSizeEx(handle, &mut size) == FALSE || size < 0 {
        return hresult_from_win32(crate::teb::last_error());
    }
    if (size as u64) > MAX_STREAM_BYTES as u64 {
        return WINCODEC_ERR_IMAGESIZEOUTOFRANGE;
    }
    let mut new_pos: i64 = 0;
    let _ = crate::kernel32::file::SetFilePointerEx(handle, 0, &mut new_pos, 0 /* FILE_BEGIN */);
    let cap = (size as usize).min(64 * 1024);
    let mut data = Vec::with_capacity(cap);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let mut got = 0u32;
        if crate::kernel32::file::ReadFile(
            handle,
            chunk.as_mut_ptr() as *mut c_void,
            chunk.len() as u32,
            &mut got,
            std::ptr::null_mut(),
        ) == FALSE
        {
            return hresult_from_win32(crate::teb::last_error());
        }
        if got == 0 {
            break;
        }
        let n = got as usize;
        if data.len().saturating_add(n) > MAX_STREAM_BYTES {
            return WINCODEC_ERR_IMAGESIZEOUTOFRANGE;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    let stream = new_wic_stream_from_vec(data, false);
    let hr = fac_create_decoder_from_stream(this, stream, pguid_vendor, metadata_options, pp_decoder);
    com_call_release(stream);
    hr
}

unsafe extern "win64" fn fac_create_component_info(
    _this: PImgFactory,
    clsid: *const Guid,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    let Some(g) = read_guid(clsid) else {
        write_null_out(pp_info);
        return E_INVALIDARG;
    };
    create_component_info_by_clsid(&g, pp_info)
}

unsafe extern "win64" fn fac_create_decoder(
    _this: PImgFactory,
    guid_container: *const Guid,
    _pguid_vendor: *const Guid,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_decoder);
    let Some(container) = read_guid(guid_container) else {
        return E_INVALIDARG;
    };
    if pp_decoder.is_null() {
        return E_INVALIDARG;
    }
    if !DECODER_METAS.iter().any(|m| m.container == container) {
        return WINCODEC_ERR_COMPONENTNOTFOUND;
    }
    std::ptr::write_unaligned(pp_decoder, new_wic_decoder(Some(container)));
    S_OK
}

unsafe extern "win64" fn fac_create_encoder(
    _this: PImgFactory,
    guid_container: *const Guid,
    _pguid_vendor: *const Guid,
    pp_encoder: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_encoder);
    let Some(container) = read_guid(guid_container) else {
        return E_INVALIDARG;
    };
    if pp_encoder.is_null() {
        return E_INVALIDARG;
    }
    match new_wic_encoder(container) {
        Ok(enc) => {
            std::ptr::write_unaligned(pp_encoder, enc);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fac_create_palette(
    _this: PImgFactory,
    pp_pal: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_pal);
    if pp_pal.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_pal, new_wic_palette());
    S_OK
}

unsafe extern "win64" fn fac_create_format_converter(
    _this: PImgFactory,
    pp_conv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_conv);
    if pp_conv.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_conv, new_wic_format_converter());
    S_OK
}

unsafe extern "win64" fn fac_create_bitmap_scaler(
    _this: PImgFactory,
    pp_scaler: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_scaler);
    if pp_scaler.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_scaler, new_wic_bitmap_scaler());
    S_OK
}

unsafe extern "win64" fn fac_create_bitmap_clipper(
    _this: PImgFactory,
    pp_clipper: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_clipper);
    if pp_clipper.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_clipper, new_wic_bitmap_clipper());
    S_OK
}

unsafe extern "win64" fn fac_create_bitmap_flip_rotator(
    _this: PImgFactory,
    pp_fr: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_fr);
    if pp_fr.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_fr, new_wic_bitmap_flip_rotator());
    S_OK
}

unsafe extern "win64" fn fac_create_stream(
    _this: PImgFactory,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stream);
    if pp_stream.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_stream, new_wic_stream());
    S_OK
}

unsafe extern "win64" fn fac_create_color_context(
    _this: PImgFactory,
    pp_cc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_cc);
    if pp_cc.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_cc, new_wic_color_context());
    S_OK
}

unsafe extern "win64" fn fac_create_color_transformer(
    _this: PImgFactory,
    pp_ct: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_ct);
    if pp_ct.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_ct, new_wic_color_transform());
    S_OK
}

unsafe extern "win64" fn fac_create_bitmap(
    _this: PImgFactory,
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    _option: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    let Some(fmt) = read_guid(pixel_format) else {
        return E_INVALIDARG;
    };
    if pp_bitmap.is_null() {
        return E_INVALIDARG;
    }
    match create_wic_bitmap(width, height, 0, 0, &fmt, None) {
        Ok(bmp) => {
            std::ptr::write_unaligned(pp_bitmap, bmp);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn create_bitmap_from_source_rect_impl(
    src: *mut c_void,
    rect: Option<WICRect>,
    option: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    if src.is_null() || pp_bitmap.is_null() {
        return E_INVALIDARG;
    }
    if rect.is_none() && option == WICBitmapNoCache {
        let mut existing: *mut c_void = std::ptr::null_mut();
        if com_call_qi(src, &IID_IWICBitmap, &mut existing) >= 0 && !existing.is_null() {
            std::ptr::write_unaligned(pp_bitmap, existing);
            return S_OK;
        }
    }
    let (src_w, src_h) = match source_get_size(src) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let rc = match rect {
        Some(r) => {
            if r.X < 0 || r.Y < 0 || r.Width <= 0 || r.Height <= 0 {
                return E_INVALIDARG;
            }
            let x = r.X as u32;
            let y = r.Y as u32;
            if x >= src_w || y >= src_h {
                return E_INVALIDARG;
            }
            let w = (src_w - x).min(r.Width as u32);
            let h = (src_h - y).min(r.Height as u32);
            WICRect { X: r.X, Y: r.Y, Width: w as i32, Height: h as i32 }
        }
        None => WICRect { X: 0, Y: 0, Width: src_w as i32, Height: src_h as i32 },
    };
    let fmt = match source_get_pixel_format(src) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let bmp = match create_wic_bitmap(rc.Width as u32, rc.Height as u32, 0, 0, &fmt, None) {
        Ok(b) => b,
        Err(hr) => return hr,
    };

    let mut lock: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(bmp, 8, 0, WICBitmapLockWrite as u64, &mut lock as *mut *mut c_void as u64);
    if hr < 0 || lock.is_null() {
        com_call_release(bmp);
        return if hr < 0 { hr } else { E_FAIL };
    }
    let mut stride = 0u32;
    let mut buf_size = 0u32;
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let _ = com_call_slot(lock, 4, &mut stride as *mut u32 as u64, 0, 0);
    let _ = com_call_slot(
        lock,
        5,
        &mut buf_size as *mut u32 as u64,
        &mut data_ptr as *mut *mut u8 as u64,
        0,
    );
    let copy_hr = source_copy_pixels(src, &rc, stride, buf_size, data_ptr);
    com_call_release(lock);
    if copy_hr < 0 {
        com_call_release(bmp);
        return copy_hr;
    }

    let pal = extract_palette_from_source(src);
    if !pal.is_empty() {
        let p = new_wic_palette();
        if com_call_slot(p, 4, pal.as_ptr() as u64, pal.len() as u64, 0) >= 0 {
            let _ = com_call_slot(bmp, 9, p as u64, 0, 0);
        }
        com_call_release(p);
    }
    if let Ok((dx, dy)) = source_get_resolution(src) {
        let _ = com_call_slot_f64_f64(bmp, 10, dx, dy);
    }
    std::ptr::write_unaligned(pp_bitmap, bmp);
    S_OK
}

unsafe extern "win64" fn fac_create_bitmap_from_source(
    _this: PImgFactory,
    p_src: *mut c_void,
    option: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    create_bitmap_from_source_rect_impl(p_src, None, option, pp_bitmap)
}

unsafe extern "win64" fn fac_create_bitmap_from_source_rect(
    _this: PImgFactory,
    p_src: *mut c_void,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    let rc = WICRect {
        X: x as i32,
        Y: y as i32,
        Width: w as i32,
        Height: h as i32,
    };
    create_bitmap_from_source_rect_impl(p_src, Some(rc), WICBitmapCacheOnLoad, pp_bitmap)
}

unsafe extern "win64" fn fac_create_bitmap_from_memory(
    _this: PImgFactory,
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *const u8,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    if cb_stride == 0 || cb_buf_size == 0 || pb_buffer.is_null() || pp_bitmap.is_null() {
        return E_INVALIDARG;
    }
    let Some(fmt) = read_guid(pixel_format) else {
        return E_INVALIDARG;
    };
    match create_wic_bitmap(
        width,
        height,
        cb_stride,
        cb_buf_size,
        &fmt,
        Some((pb_buffer, cb_buf_size as usize)),
    ) {
        Ok(bmp) => {
            std::ptr::write_unaligned(pp_bitmap, bmp);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fac_create_bitmap_from_hbitmap(
    _this: PImgFactory,
    h_bitmap: usize,
    _h_palette: usize,
    options: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    if h_bitmap == 0 || pp_bitmap.is_null() {
        return E_INVALIDARG;
    }
    // Query BITMAP (32 bytes on x64): bmType(4), bmWidth(4), bmHeight(4), bmWidthBytes(4), bmPlanes(2), bmBitsPixel(2), pad(4), bmBits(8)
    let mut bm = [0u8; 32];
    if crate::misc::gdi32::GetObjectW(h_bitmap, 32, bm.as_mut_ptr()) < 24 {
        return WINCODEC_ERR_WIN32ERROR;
    }
    let w = i32::from_le_bytes([bm[4], bm[5], bm[6], bm[7]]);
    let raw_h = i32::from_le_bytes([bm[8], bm[9], bm[10], bm[11]]);
    if w <= 0 || raw_h == 0 || raw_h == i32::MIN {
        return E_INVALIDARG;
    }
    let h = raw_h.unsigned_abs();
    let fmt = match options {
        WICBitmapUseAlpha => GUID_WICPixelFormat32bppBGRA,
        WICBitmapUsePremultipliedAlpha => GUID_WICPixelFormat32bppPBGRA,
        WICBitmapIgnoreAlpha => GUID_WICPixelFormat32bppBGR,
        _ => return E_INVALIDARG,
    };
    let Some(stride) = (w as u32).checked_mul(4) else {
        return WINCODEC_ERR_IMAGESIZEOUTOFRANGE;
    };
    let total = match checked_image_buf_len(stride as usize, h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let total_u32 = match u32::try_from(total) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut bits = vec![0u8; total];
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&w.to_le_bytes());
    bmi[8..12].copy_from_slice(&(-(h as i32)).to_le_bytes()); // top-down
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
    let dc = crate::misc::gdi32::CreateCompatibleDC(0);
    let lines = crate::misc::gdi32::GetDIBits(dc, h_bitmap, 0, h, bits.as_mut_ptr(), bmi.as_mut_ptr(), 0);
    let _ = crate::misc::gdi32::DeleteDC(dc);
    if lines == 0 {
        return WINCODEC_ERR_WIN32ERROR;
    }
    match create_wic_bitmap(w as u32, h, stride, total_u32, &fmt, Some((bits.as_ptr(), bits.len()))) {
        Ok(bmp) => {
            std::ptr::write_unaligned(pp_bitmap, bmp);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fac_create_bitmap_from_hicon(
    _this: PImgFactory,
    _h_icon: usize,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    E_NOTIMPL
}

unsafe extern "win64" fn fac_create_component_enumerator(
    _this: PImgFactory,
    component_types: u32,
    _options: u32,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if pp_enum.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_enum, new_component_enumerator(component_types));
    S_OK
}

unsafe extern "win64" fn fac_create_fast_meta_from_dec(
    _this: PImgFactory,
    _p_dec: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_NOTIMPL
}

unsafe extern "win64" fn fac_create_fast_meta_from_frame(
    _this: PImgFactory,
    _p_frame: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_NOTIMPL
}

unsafe extern "win64" fn fac_create_query_writer(
    _this: PImgFactory,
    _fmt: *const Guid,
    _vendor: *const Guid,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_NOTIMPL
}

unsafe extern "win64" fn fac_create_query_writer_from_reader(
    _this: PImgFactory,
    _reader: *mut c_void,
    _vendor: *const Guid,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_NOTIMPL
}

unsafe extern "win64" fn fac_create_image_encoder(
    _this: PImgFactory,
    _device: *mut c_void,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    E_NOTIMPL
}

// Secondary IWICComponentFactory thunks (delegating slots 0..27 + implementing 28..34)
macro_rules! cf_delegate {
    ($fn_name:ident => $target:ident ($($arg:ident : $ty:ty),*)) => {
        unsafe extern "win64" fn $fn_name(sec: *mut c_void, $($arg: $ty),*) -> HRESULT {
            $target(DualObj::from_secondary(sec), $($arg),*)
        }
    };
}

unsafe extern "win64" fn cf_add_ref(sec: *mut c_void) -> u32 {
    DualObj::add_ref(DualObj::<ImagingFactoryInner>::from_secondary(sec))
}
unsafe extern "win64" fn cf_release(sec: *mut c_void) -> u32 {
    DualObj::release(DualObj::<ImagingFactoryInner>::from_secondary(sec))
}
cf_delegate!(cf_qi => fac_qi(riid: *const Guid, ppv: *mut *mut c_void));
cf_delegate!(cf_dec_filename => fac_create_decoder_from_filename(a: LPCWSTR, b: *const Guid, c: u32, d: u32, e: *mut *mut c_void));
cf_delegate!(cf_dec_stream => fac_create_decoder_from_stream(a: *mut c_void, b: *const Guid, c: u32, d: *mut *mut c_void));
cf_delegate!(cf_dec_handle => fac_create_decoder_from_file_handle(a: usize, b: *const Guid, c: u32, d: *mut *mut c_void));
cf_delegate!(cf_comp_info => fac_create_component_info(a: *const Guid, b: *mut *mut c_void));
cf_delegate!(cf_decoder => fac_create_decoder(a: *const Guid, b: *const Guid, c: *mut *mut c_void));
cf_delegate!(cf_encoder => fac_create_encoder(a: *const Guid, b: *const Guid, c: *mut *mut c_void));
cf_delegate!(cf_palette => fac_create_palette(a: *mut *mut c_void));
cf_delegate!(cf_converter => fac_create_format_converter(a: *mut *mut c_void));
cf_delegate!(cf_scaler => fac_create_bitmap_scaler(a: *mut *mut c_void));
cf_delegate!(cf_clipper => fac_create_bitmap_clipper(a: *mut *mut c_void));
cf_delegate!(cf_flip_rot => fac_create_bitmap_flip_rotator(a: *mut *mut c_void));
cf_delegate!(cf_stream => fac_create_stream(a: *mut *mut c_void));
cf_delegate!(cf_color_ctx => fac_create_color_context(a: *mut *mut c_void));
cf_delegate!(cf_color_xf => fac_create_color_transformer(a: *mut *mut c_void));
cf_delegate!(cf_bitmap => fac_create_bitmap(a: u32, b: u32, c: *const Guid, d: u32, e: *mut *mut c_void));
cf_delegate!(cf_bmp_src => fac_create_bitmap_from_source(a: *mut c_void, b: u32, c: *mut *mut c_void));
cf_delegate!(cf_bmp_rect => fac_create_bitmap_from_source_rect(a: *mut c_void, b: u32, c: u32, d: u32, e: u32, f: *mut *mut c_void));
cf_delegate!(cf_bmp_mem => fac_create_bitmap_from_memory(a: u32, b: u32, c: *const Guid, d: u32, e: u32, f: *const u8, g: *mut *mut c_void));
cf_delegate!(cf_bmp_hbm => fac_create_bitmap_from_hbitmap(a: usize, b: usize, c: u32, d: *mut *mut c_void));
cf_delegate!(cf_bmp_hicon => fac_create_bitmap_from_hicon(a: usize, b: *mut *mut c_void));
cf_delegate!(cf_comp_enum => fac_create_component_enumerator(a: u32, b: u32, c: *mut *mut c_void));
cf_delegate!(cf_fast_dec => fac_create_fast_meta_from_dec(a: *mut c_void, b: *mut *mut c_void));
cf_delegate!(cf_fast_frm => fac_create_fast_meta_from_frame(a: *mut c_void, b: *mut *mut c_void));
cf_delegate!(cf_qw => fac_create_query_writer(a: *const Guid, b: *const Guid, c: *mut *mut c_void));
cf_delegate!(cf_qw_rdr => fac_create_query_writer_from_reader(a: *mut c_void, b: *const Guid, c: *mut *mut c_void));

unsafe extern "win64" fn cf_not_impl_5(
    _sec: *mut c_void,
    _a: *const Guid,
    _b: *const Guid,
    _c: u32,
    _d: *mut c_void,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}
unsafe extern "win64" fn cf_not_impl_4(
    _sec: *mut c_void,
    _a: *const Guid,
    _b: *const Guid,
    _c: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}
unsafe extern "win64" fn cf_not_impl_3(
    _sec: *mut c_void,
    _a: *mut c_void,
    _b: *const Guid,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}
unsafe extern "win64" fn cf_not_impl_2(
    _sec: *mut c_void,
    _a: *mut c_void,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}
unsafe extern "win64" fn cf_create_encoder_prop_bag(
    _sec: *mut c_void,
    _opts: *mut c_void,
    _count: u32,
    pp_bag: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bag);
    if pp_bag.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_bag, new_wic_property_bag());
    S_OK
}

fn imaging_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fac_qi as *const () as usize,
            fac_add_ref as *const () as usize,
            fac_release as *const () as usize,
            fac_create_decoder_from_filename as *const () as usize,
            fac_create_decoder_from_stream as *const () as usize,
            fac_create_decoder_from_file_handle as *const () as usize,
            fac_create_component_info as *const () as usize,
            fac_create_decoder as *const () as usize,
            fac_create_encoder as *const () as usize,
            fac_create_palette as *const () as usize,
            fac_create_format_converter as *const () as usize,
            fac_create_bitmap_scaler as *const () as usize,
            fac_create_bitmap_clipper as *const () as usize,
            fac_create_bitmap_flip_rotator as *const () as usize,
            fac_create_stream as *const () as usize,
            fac_create_color_context as *const () as usize,
            fac_create_color_transformer as *const () as usize,
            fac_create_bitmap as *const () as usize,
            fac_create_bitmap_from_source as *const () as usize,
            fac_create_bitmap_from_source_rect as *const () as usize,
            fac_create_bitmap_from_memory as *const () as usize,
            fac_create_bitmap_from_hbitmap as *const () as usize,
            fac_create_bitmap_from_hicon as *const () as usize,
            fac_create_component_enumerator as *const () as usize,
            fac_create_fast_meta_from_dec as *const () as usize,
            fac_create_fast_meta_from_frame as *const () as usize,
            fac_create_query_writer as *const () as usize,
            fac_create_query_writer_from_reader as *const () as usize,
            fac_create_image_encoder as *const () as usize,
        ]
    })
}

fn component_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 35]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_dec_filename as *const () as usize,
            cf_dec_stream as *const () as usize,
            cf_dec_handle as *const () as usize,
            cf_comp_info as *const () as usize,
            cf_decoder as *const () as usize,
            cf_encoder as *const () as usize,
            cf_palette as *const () as usize,
            cf_converter as *const () as usize,
            cf_scaler as *const () as usize,
            cf_clipper as *const () as usize,
            cf_flip_rot as *const () as usize,
            cf_stream as *const () as usize,
            cf_color_ctx as *const () as usize,
            cf_color_xf as *const () as usize,
            cf_bitmap as *const () as usize,
            cf_bmp_src as *const () as usize,
            cf_bmp_rect as *const () as usize,
            cf_bmp_mem as *const () as usize,
            cf_bmp_hbm as *const () as usize,
            cf_bmp_hicon as *const () as usize,
            cf_comp_enum as *const () as usize,
            cf_fast_dec as *const () as usize,
            cf_fast_frm as *const () as usize,
            cf_qw as *const () as usize,
            cf_qw_rdr as *const () as usize,
            cf_not_impl_5 as *const () as usize,
            cf_not_impl_5 as *const () as usize,
            cf_not_impl_4 as *const () as usize,
            cf_not_impl_3 as *const () as usize,
            cf_not_impl_2 as *const () as usize,
            cf_not_impl_2 as *const () as usize,
            cf_create_encoder_prop_bag as *const () as usize,
        ]
    })
}

pub unsafe fn create_imaging_factory_guid(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let fac = DualObj::new(imaging_factory_vtbl(), component_factory_vtbl(), ImagingFactoryInner);
    let hr = fac_qi(fac, &iid, ppv);
    DualObj::release(fac);
    hr
}

// ============================================================================
// IClassFactory (5 slots) for DllGetClassObject
// ============================================================================

#[derive(Clone, Copy)]
pub enum WicClassKind {
    ImagingFactory,
    Decoder(Guid),
    Encoder(Guid),
    FormatConverter,
}

pub fn class_kind_for_clsid(clsid: &Guid) -> Option<WicClassKind> {
    if *clsid == CLSID_WICImagingFactory || *clsid == CLSID_WICImagingFactory2 {
        return Some(WicClassKind::ImagingFactory);
    }
    if *clsid == CLSID_WICDefaultFormatConverter {
        return Some(WicClassKind::FormatConverter);
    }
    if let Some(m) = DECODER_METAS.iter().find(|m| m.clsid == *clsid) {
        return Some(WicClassKind::Decoder(m.container));
    }
    if let Some(m) = ENCODER_METAS.iter().find(|m| m.clsid == *clsid) {
        return Some(WicClassKind::Encoder(m.container));
    }
    None
}

struct ClassFactoryInner {
    kind: WicClassKind,
}

type PClassFac = *mut ComObj<ClassFactoryInner>;

unsafe extern "win64" fn clf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

pub unsafe fn create_instance_for_kind(
    kind: WicClassKind,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    match kind {
        WicClassKind::ImagingFactory => create_imaging_factory_guid(iid, ppv),
        WicClassKind::Decoder(container) => {
            let dec = new_wic_decoder(Some(container));
            let hr = com_call_qi(dec, iid, ppv);
            com_call_release(dec);
            hr
        }
        WicClassKind::Encoder(container) => match new_wic_encoder(container) {
            Ok(enc) => {
                let hr = com_call_qi(enc, iid, ppv);
                com_call_release(enc);
                hr
            }
            Err(hr) => hr,
        },
        WicClassKind::FormatConverter => {
            let conv = new_wic_format_converter();
            let hr = com_call_qi(conv, iid, ppv);
            com_call_release(conv);
            hr
        }
    }
}

unsafe extern "win64" fn clf_create_instance(
    this: PClassFac,
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    create_instance_for_kind(ComObj::inner(this).kind, &iid, ppv)
}

unsafe extern "win64" fn clf_lock_server(_this: PClassFac, _lock: BOOL) -> HRESULT {
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            clf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            clf_create_instance as *const () as usize,
            clf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe fn create_class_factory(
    kind: WicClassKind,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let cf = ComObj::new(class_factory_vtbl(), ClassFactoryInner { kind });
    let hr = clf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

#[cfg(test)]
mod indexed_negotiation_tests {
    use super::*;

    #[test]
    fn png_negotiates_both_sixteen_bit_rgb_layouts() {
        for fmt in [GUID_WICPixelFormat48bppRGB, GUID_WICPixelFormat64bppRGBA] {
            assert_eq!(negotiate_encoder_format(&GUID_ContainerFormatPng, &fmt), fmt);
        }
    }

    #[test]
    fn png_accepts_packed_indices_without_changing_bmp_formats() {
        for fmt in [
            GUID_WICPixelFormat1bppIndexed,
            GUID_WICPixelFormat2bppIndexed,
            GUID_WICPixelFormat4bppIndexed,
            GUID_WICPixelFormat8bppIndexed,
        ] {
            assert_eq!(
                negotiate_encoder_format(&GUID_ContainerFormatPng, &fmt),
                fmt
            );
        }
        assert_eq!(
            negotiate_encoder_format(&GUID_ContainerFormatBmp, &GUID_WICPixelFormat2bppIndexed),
            GUID_WICPixelFormat24bppBGR
        );
    }
}
