// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! `windowscodecs.dll`: Windows Imaging Component (WIC) runtime.
//!
//! Provides `IWICImagingFactory` / `IWICImagingFactory2` / `IWICComponentFactory`,
//! real BMP / PNG / ICO / DDS / JPEG / GIF / TIFF decoders and BMP / PNG / JPEG
//! encoders, `IWICBitmap` / `IWICBitmapLock`, `IWICStream`, `IWICFormatConverter`,
//! `IWICBitmapScaler`, `IWICBitmapFlipRotator`, `IWICBitmapClipper`, `IWICPalette`,
//! `IWICColorContext`, `IWICComponentInfo` / `IWICPixelFormatInfo2`, section-backed
//! bitmaps, metadata mapping helpers, and `*_Proxy` DLL exports.

mod abi;
mod codecs;
mod convert;
mod factory;
mod objects;

// Share CPU image codecs with D3DX in-memory saves and GDI+ bitmap storage.
pub(super) use abi::{
    GUID_WICPixelFormat1bppIndexed, GUID_WICPixelFormat4bppIndexed,
    GUID_WICPixelFormat8bppIndexed, GUID_WICPixelFormat16bppBGR555, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGR, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat48bppRGB,
    GUID_WICPixelFormat64bppRGBA,
};
pub(super) use codecs::{decode_bmp, decode_ico_frame, decode_png, encode_bmp, encode_jpeg, encode_png};
use abi::*;
use crate::com::{com_call_add_ref, com_call_release, read_guid, write_guid, write_null_out, Guid};
use crate::strings::from_wide;
use crate::types::*;
use factory::{class_kind_for_clsid, create_class_factory, create_imaging_factory_guid};
use objects::{create_wic_bitmap_from_section_view, new_wic_format_converter};
use std::ffi::c_void;

// ============================================================================
// Float-Bridged Exports (Win64 XMM ABI exact on aarch64) & Ordinals
// ============================================================================

unsafe extern "win64" fn wic_bitmap_set_resolution_proxy_impl(
    iface: *mut c_void,
    dpi_x: f64,
    dpi_y: f64,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot_f64_f64(iface, 10, dpi_x, dpi_y)
}
crate::win64_bridge!(fn wic_bitmap_set_resolution_proxy_impl(*mut c_void, f64, f64) -> HRESULT);

unsafe extern "win64" fn wic_frame_encode_set_resolution_proxy_impl(
    iface: *mut c_void,
    dpi_x: f64,
    dpi_y: f64,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot_f64_f64(iface, 5, dpi_x, dpi_y)
}
crate::win64_bridge!(fn wic_frame_encode_set_resolution_proxy_impl(*mut c_void, f64, f64) -> HRESULT);

unsafe extern "win64" fn wic_format_converter_init_proxy_impl(
    iface: *mut c_void,
    p_source: *mut c_void,
    dst_format: *const Guid,
    dither: u32,
    p_palette: *mut c_void,
    alpha_threshold: f64,
    palette_translate: u32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    com_call_format_converter_init(
        iface,
        p_source,
        dst_format,
        dither,
        p_palette,
        alpha_threshold,
        palette_translate,
    )
}
crate::win64_bridge!(
    fn wic_format_converter_init_proxy_impl(
        *mut c_void,
        *mut c_void,
        *const Guid,
        u32,
        *mut c_void,
        f64,
        u32
    ) -> HRESULT
);

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "IWICBitmap_SetResolution_Proxy",
        ptr: crate::Ptr(crate::bridge_entry!(wic_bitmap_set_resolution_proxy_impl)),
    },
    crate::Export {
        name: "IWICBitmapFrameEncode_SetResolution_Proxy",
        ptr: crate::Ptr(crate::bridge_entry!(wic_frame_encode_set_resolution_proxy_impl)),
    },
    crate::Export {
        name: "IWICFormatConverter_Initialize_Proxy",
        ptr: crate::Ptr(crate::bridge_entry!(wic_format_converter_init_proxy_impl)),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Internal COM Factory Entry Point (for ole32 / com.rs CLSID wiring)
// ============================================================================

/// Create a WIC `IWICImagingFactory` / `IWICImagingFactory2` / `IWICComponentFactory`
/// instance for `CLSID_WICImagingFactory` (`{CACAF262-9370-4615-A13B-9F5539DA4C0A}`) or
/// `CLSID_WICImagingFactory2` (`{317D06E8-5F24-433D-BDF7-79CE68D8ABC2}`).
pub(crate) fn create_imaging_factory(riid: *const [u8; 16], ppv: *mut *mut c_void) -> i32 {
    unsafe { create_imaging_factory_guid(riid as *const Guid, ppv) }
}

/// True if `clsid` is a built-in WIC COM class (imaging factory, codec, or format converter).
pub(crate) fn is_wic_clsid(clsid: &Guid) -> bool {
    class_kind_for_clsid(clsid).is_some()
}

/// COM class factory entrypoint wired into `ole32!CoCreateInstance` for all built-in WIC classes.
pub(crate) unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let kind = class_kind_for_clsid(clsid)?;
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    match kind {
        factory::WicClassKind::ImagingFactory => {
            let iid_bytes = iid.to_bytes();
            Some(create_imaging_factory(&iid_bytes, out))
        }
        other => Some(factory::create_instance_for_kind(other, iid, out)),
    }
}

// ============================================================================
// Standard COM DLL Entry Points
// ============================================================================

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(kind) = class_kind_for_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    create_class_factory(kind, &iid, ppv)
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

// ============================================================================
// Top-Level WIC Utility Exports
// ============================================================================

pub unsafe extern "win64" fn WICConvertBitmapSource(
    dst_format: *const Guid,
    p_src: *mut c_void,
    pp_dst: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_dst);
    if dst_format.is_null() || p_src.is_null() || pp_dst.is_null() {
        return E_INVALIDARG;
    }
    let Some(dst_guid) = read_guid(dst_format) else {
        return E_INVALIDARG;
    };
    let src_guid = match source_get_pixel_format(p_src) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if src_guid == dst_guid {
        com_call_add_ref(p_src);
        std::ptr::write_unaligned(pp_dst, p_src);
        return S_OK;
    }
    if pixel_format_desc(&dst_guid).is_none() || pixel_format_desc(&src_guid).is_none() {
        return WINCODEC_ERR_COMPONENTNOTFOUND;
    }
    let conv = new_wic_format_converter();
    let hr = com_call_format_converter_init(
        conv,
        p_src,
        &dst_guid,
        0,
        std::ptr::null_mut(),
        0.0,
        WICBitmapPaletteTypeMedianCut,
    );
    if hr < 0 {
        com_call_release(conv);
        return hr;
    }
    std::ptr::write_unaligned(pp_dst, conv);
    S_OK
}

pub unsafe extern "win64" fn WICCreateBitmapFromSectionEx(
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    section: HANDLE,
    stride: u32,
    offset: u32,
    access_level: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_bitmap);
    if width == 0 || height == 0 || section.is_null() || pp_bitmap.is_null() {
        return E_INVALIDARG;
    }
    let Some(fmt) = read_guid(pixel_format) else {
        return E_INVALIDARG;
    };
    let Some(bpp) = pixel_format_bpp(&fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };

    const FILE_MAP_WRITE: u32 = 0x2;
    const FILE_MAP_READ: u32 = 0x4;
    let map_access = match access_level {
        WICSectionAccessLevelRead => FILE_MAP_READ,
        WICSectionAccessLevelReadWrite => FILE_MAP_READ | FILE_MAP_WRITE,
        _ => return E_INVALIDARG,
    };

    let Some(min_stride) = packed_row_bytes(width, bpp) else {
        return E_INVALIDARG;
    };
    let eff_stride = if stride == 0 {
        match aligned_stride(width, bpp) {
            Some(s) => s,
            None => return E_INVALIDARG,
        }
    } else {
        if stride < min_stride {
            return E_INVALIDARG;
        }
        stride
    };
    let Some(size) = eff_stride.checked_mul(height) else {
        return E_INVALIDARG;
    };

    // Align mapping base to 64 KiB (Windows allocation granularity & multiple of 16 KiB Apple page size).
    const GRANULARITY: u32 = 65536;
    let view_offset = offset - (offset % GRANULARITY);
    let delta = (offset - view_offset) as usize;
    let Some(view_size) = (size as usize).checked_add(delta) else {
        return E_INVALIDARG;
    };

    let view = crate::kernel32::file::MapViewOfFile(section, map_access, 0, view_offset, view_size);
    if view.is_null() {
        return hresult_from_win32(crate::teb::last_error());
    }

    match create_wic_bitmap_from_section_view(width, height, eff_stride, &fmt, view, delta, size as usize) {
        Ok(bmp) => {
            std::ptr::write_unaligned(pp_bitmap, bmp);
            S_OK
        }
        Err(hr) => {
            crate::kernel32::file::UnmapViewOfFile(view as *const c_void);
            hr
        }
    }
}

pub unsafe extern "win64" fn WICCreateBitmapFromSection(
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    section: HANDLE,
    stride: u32,
    offset: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    WICCreateBitmapFromSectionEx(
        width,
        height,
        pixel_format,
        section,
        stride,
        offset,
        WICSectionAccessLevelRead,
        pp_bitmap,
    )
}

// ============================================================================
// Metadata GUID / Short-Name / Schema Mapping & Matching
// ============================================================================

static GUID_SHORT_NAMES: &[(Guid, &str)] = &[
    (GUID_ContainerFormatBmp, "bmp"),
    (GUID_ContainerFormatPng, "png"),
    (GUID_ContainerFormatIco, "ico"),
    (GUID_ContainerFormatJpeg, "jpg"),
    (GUID_ContainerFormatTiff, "tiff"),
    (GUID_ContainerFormatGif, "gif"),
    (GUID_ContainerFormatWmp, "wmphoto"),
    (GUID_ContainerFormatDds, "dds"),
    (GUID_MetadataFormatUnknown, "unknown"),
    (GUID_MetadataFormatIfd, "ifd"),
    (GUID_MetadataFormatSubIfd, "sub"),
    (GUID_MetadataFormatExif, "exif"),
    (GUID_MetadataFormatGps, "gps"),
    (GUID_MetadataFormatInterop, "interop"),
    (GUID_MetadataFormatApp0, "app0"),
    (GUID_MetadataFormatApp1, "app1"),
    (GUID_MetadataFormatApp13, "app13"),
    (GUID_MetadataFormatIPTC, "iptc"),
    (GUID_MetadataFormatIRB, "irb"),
    (GUID_MetadataFormat8BIMIPTC, "8bimiptc"),
    (GUID_MetadataFormat8BIMResolutionInfo, "8bimResInfo"),
    (GUID_MetadataFormat8BIMIPTCDigest, "8bimiptcdigest"),
    (GUID_MetadataFormatXMP, "xmp"),
    (GUID_MetadataFormatThumbnail, "thumb"),
    (GUID_MetadataFormatChunktEXt, "tEXt"),
    (GUID_MetadataFormatXMPStruct, "xmpstruct"),
    (GUID_MetadataFormatXMPBag, "xmpbag"),
    (GUID_MetadataFormatXMPSeq, "xmpseq"),
    (GUID_MetadataFormatXMPAlt, "xmpalt"),
    (GUID_MetadataFormatLSD, "logscrdesc"),
    (GUID_MetadataFormatIMD, "imgdesc"),
    (GUID_MetadataFormatGCE, "grctlext"),
    (GUID_MetadataFormatAPE, "appext"),
    (GUID_MetadataFormatJpegChrominance, "chrominance"),
    (GUID_MetadataFormatJpegLuminance, "luminance"),
    (GUID_MetadataFormatJpegComment, "com"),
    (GUID_MetadataFormatGifComment, "commentext"),
    (GUID_MetadataFormatChunkgAMA, "gAMA"),
    (GUID_MetadataFormatChunkbKGD, "bKGD"),
    (GUID_MetadataFormatChunkiTXt, "iTXt"),
    (GUID_MetadataFormatChunkcHRM, "cHRM"),
    (GUID_MetadataFormatChunkhIST, "hIST"),
    (GUID_MetadataFormatChunkiCCP, "iCCP"),
    (GUID_MetadataFormatChunksRGB, "sRGB"),
    (GUID_MetadataFormatChunktIME, "tIME"),
    (GUID_MetadataFormatDds, "dds"),
];

static XMP_SCHEMAS: &[(&str, &str)] = &[
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("xmp", "http://ns.adobe.com/xap/1.0/"),
    ("xmpidq", "http://ns.adobe.com/xmp/Identifier/qual/1.0/"),
    ("xmpRights", "http://ns.adobe.com/xap/1.0/rights/"),
    ("xmpMM", "http://ns.adobe.com/xap/1.0/mm/"),
    ("xmpBJ", "http://ns.adobe.com/xap/1.0/bj/"),
    ("xmpTPg", "http://ns.adobe.com/xap/1.0/t/pg/"),
    ("pdf", "http://ns.adobe.com/pdf/1.3/"),
    ("photoshop", "http://ns.adobe.com/photoshop/1.0/"),
    ("tiff", "http://ns.adobe.com/tiff/1.0/"),
    ("exif", "http://ns.adobe.com/exif/1.0/"),
    ("stDim", "http://ns.adobe.com/xap/1.0/sType/Dimensions#"),
    ("xapGImg", "http://ns.adobe.com/xap/1.0/g/img/"),
    ("stEvt", "http://ns.adobe.com/xap/1.0/sType/ResourceEvent#"),
    ("stRef", "http://ns.adobe.com/xap/1.0/sType/ResourceRef#"),
    ("stVer", "http://ns.adobe.com/xap/1.0/sType/Version#"),
    ("stJob", "http://ns.adobe.com/xap/1.0/sType/Job#"),
    ("aux", "http://ns.adobe.com/exif/1.0/aux/"),
    ("crs", "http://ns.adobe.com/camera-raw-settings/1.0/"),
    ("xmpDM", "http://ns.adobe.com/xmp/1.0/DynamicMedia/"),
    ("Iptc4xmpCore", "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/"),
    ("MicrosoftPhoto", "http://ns.microsoft.com/photo/1.0/"),
    ("MP", "http://ns.microsoft.com/photo/1.2/"),
    ("MPRI", "http://ns.microsoft.com/photo/1.2/t/RegionInfo#"),
    ("MPReg", "http://ns.microsoft.com/photo/1.2/t/Region#"),
];

pub unsafe extern "win64" fn WICMapGuidToShortName(
    p_guid: *const Guid,
    cch_name: u32,
    wz_name: *mut u16,
    pcch_actual: *mut u32,
) -> HRESULT {
    let Some(g) = read_guid(p_guid) else {
        return E_INVALIDARG;
    };
    let Some((_, short_name)) = GUID_SHORT_NAMES.iter().find(|(id, _)| *id == g) else {
        return WINCODEC_ERR_PROPERTYNOTFOUND;
    };
    let wide: Vec<u16> = short_name.encode_utf16().collect();
    let full_len = (wide.len() + 1) as u32;
    if !wz_name.is_null() {
        if cch_name == 0 {
            return E_INVALIDARG;
        }
        if !pcch_actual.is_null() {
            std::ptr::write_unaligned(pcch_actual, full_len);
        }
        let copy_len = ((cch_name - 1) as usize).min(wide.len());
        if copy_len > 0 {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, wz_name as *mut u8, copy_len * 2);
        }
        std::ptr::write_unaligned(wz_name.add(copy_len), 0);
        if copy_len < wide.len() {
            return hresult_from_win32(crate::types::err::ERROR_INSUFFICIENT_BUFFER);
        }
    } else if !pcch_actual.is_null() {
        std::ptr::write_unaligned(pcch_actual, full_len);
    }
    S_OK
}

pub unsafe extern "win64" fn WICMapShortNameToGuid(
    wz_name: LPCWSTR,
    p_guid: *mut Guid,
) -> HRESULT {
    if wz_name.is_null() || p_guid.is_null() {
        return E_INVALIDARG;
    }
    let query = from_wide(wz_name);
    for &(g, name) in GUID_SHORT_NAMES {
        if name.eq_ignore_ascii_case(&query) {
            write_guid(p_guid, g);
            return S_OK;
        }
    }
    WINCODEC_ERR_PROPERTYNOTFOUND
}

pub unsafe extern "win64" fn WICMapSchemaToName(
    guid_metadata_format: *const Guid,
    pwz_schema: LPCWSTR,
    cch_name: u32,
    wz_name: *mut u16,
    pcch_actual: *mut u32,
) -> HRESULT {
    if guid_metadata_format.is_null() || pwz_schema.is_null() || pcch_actual.is_null() {
        return E_INVALIDARG;
    }
    let Some(fmt) = read_guid(guid_metadata_format) else {
        return E_INVALIDARG;
    };
    if fmt != GUID_MetadataFormatXMP && fmt != GUID_MetadataFormatXMPStruct {
        return WINCODEC_ERR_PROPERTYNOTFOUND;
    }
    let schema = from_wide(pwz_schema);
    let Some((name, _)) = XMP_SCHEMAS.iter().find(|(_, s)| *s == schema) else {
        return WINCODEC_ERR_PROPERTYNOTFOUND;
    };
    let wide: Vec<u16> = name.encode_utf16().collect();
    let full_len = (wide.len() + 1) as u32;
    if !wz_name.is_null() {
        if cch_name == 0 {
            return E_INVALIDARG;
        }
        std::ptr::write_unaligned(pcch_actual, full_len);
        let copy_len = ((cch_name - 1) as usize).min(wide.len());
        if copy_len > 0 {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, wz_name as *mut u8, copy_len * 2);
        }
        std::ptr::write_unaligned(wz_name.add(copy_len), 0);
        if copy_len < wide.len() {
            return hresult_from_win32(crate::types::err::ERROR_INSUFFICIENT_BUFFER);
        }
    } else {
        std::ptr::write_unaligned(pcch_actual, full_len);
    }
    S_OK
}

pub unsafe extern "win64" fn WICMatchMetadataContent(
    guid_container_format: *const Guid,
    _pguid_vendor: *const Guid,
    p_stream: *mut c_void,
    pguid_metadata_format: *mut Guid,
) -> HRESULT {
    if guid_container_format.is_null() || p_stream.is_null() || pguid_metadata_format.is_null() {
        return E_INVALIDARG;
    }
    let mut saved_pos = 0u64;
    let _ = istream_seek(p_stream, 0, STREAM_SEEK_CUR, Some(&mut saved_pos));
    let mut probe = [0u8; 64];
    let n = match istream_read(p_stream, &mut probe) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let _ = istream_seek(p_stream, saved_pos as i64, STREAM_SEEK_SET, None);
    let head = &probe[..n];
    if head.is_empty() {
        return WINCODEC_ERR_BADMETADATAHEADER;
    }
    let matched = if head.starts_with(b"Exif\0\0") {
        GUID_MetadataFormatApp1
    } else if head.starts_with(b"JFIF\0") {
        GUID_MetadataFormatApp0
    } else if head.starts_with(b"Photoshop 3.0\0") {
        GUID_MetadataFormatApp13
    } else if head.starts_with(b"8BIM") {
        GUID_MetadataFormatIRB
    } else if head.starts_with(b"http://ns.adobe.com/xap/1.0/\0")
        || head.starts_with(b"<?xpacket")
    {
        GUID_MetadataFormatXMP
    } else if head.len() >= 4
        && ((head[0] == b'I' && head[1] == b'I' && head[2] == 42 && head[3] == 0)
            || (head[0] == b'M' && head[1] == b'M' && head[2] == 0 && head[3] == 42))
    {
        GUID_MetadataFormatIfd
    } else if head.len() >= 4 {
        match &head[..4] {
            b"tEXt" => GUID_MetadataFormatChunktEXt,
            b"iTXt" => GUID_MetadataFormatChunkiTXt,
            b"gAMA" => GUID_MetadataFormatChunkgAMA,
            b"cHRM" => GUID_MetadataFormatChunkcHRM,
            b"bKGD" => GUID_MetadataFormatChunkbKGD,
            b"hIST" => GUID_MetadataFormatChunkhIST,
            b"iCCP" => GUID_MetadataFormatChunkiCCP,
            b"sRGB" => GUID_MetadataFormatChunksRGB,
            b"tIME" => GUID_MetadataFormatChunktIME,
            _ => GUID_MetadataFormatUnknown,
        }
    } else {
        GUID_MetadataFormatUnknown
    };
    write_guid(pguid_metadata_format, matched);
    S_OK
}

pub unsafe extern "win64" fn WICSerializeMetadataContent(
    guid_container_format: *const Guid,
    p_writer: *mut c_void,
    _dw_persist_options: u32,
    p_stream: *mut c_void,
) -> HRESULT {
    if guid_container_format.is_null() || p_writer.is_null() || p_stream.is_null() {
        return E_INVALIDARG;
    }
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

pub unsafe extern "win64" fn WICGetMetadataContentSize(
    guid_container_format: *const Guid,
    p_writer: *mut c_void,
    pcb_size: *mut u64,
) -> HRESULT {
    if guid_container_format.is_null() || p_writer.is_null() || pcb_size.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcb_size, 0);
    WINCODEC_ERR_UNSUPPORTEDOPERATION
}

// ============================================================================
// WIC Convenience Proxy Exports (windowscodecs.spec)
// ============================================================================

#[inline]
unsafe fn call_slot_n(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_INVALIDARG;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return E_NOTIMPL;
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(method, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6)) as HRESULT
}

pub unsafe extern "win64" fn WICCreateImagingFactory_Proxy(
    _sdk_version: u32,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    create_imaging_factory_guid(&IID_IWICImagingFactory, pp_factory)
}

pub unsafe extern "win64" fn WICCreateColorContext_Proxy(
    iface: *mut c_void,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 15, &[pp_ctx as u64])
}

pub unsafe extern "win64" fn WICSetEncoderFormat_Proxy(
    p_src_in: *mut c_void,
    _p_palette: *mut c_void,
    p_frame_encode: *mut c_void,
    pp_src_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_src_out);
    if p_src_in.is_null() || p_frame_encode.is_null() || pp_src_out.is_null() {
        return E_INVALIDARG;
    }
    let src_fmt = match source_get_pixel_format(p_src_in) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut frame_fmt = src_fmt;
    let hr = call_slot_n(p_frame_encode, 6, &[&mut frame_fmt as *mut Guid as u64]);
    if hr < 0 {
        return hr;
    }
    if src_fmt == frame_fmt {
        com_call_add_ref(p_src_in);
        std::ptr::write_unaligned(pp_src_out, p_src_in);
        S_OK
    } else {
        WICConvertBitmapSource(&frame_fmt, p_src_in, pp_src_out)
    }
}

pub unsafe extern "win64" fn IPropertyBag2_Write_Proxy(
    iface: *mut c_void,
    c_props: u32,
    p_bag: *mut c_void,
    p_val: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 4, &[c_props as u64, p_bag as u64, p_val as u64])
}

pub unsafe extern "win64" fn IEnumString_Next_WIC_Proxy(
    iface: *mut c_void,
    celt: u32,
    rgelt: *mut *mut u16,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 3, &[celt as u64, rgelt as u64, pcelt_fetched as u64])
}

pub unsafe extern "win64" fn IEnumString_Reset_WIC_Proxy(iface: *mut c_void) -> HRESULT {
    call_slot_n(iface, 5, &[])
}

// --- IWICImagingFactory_*_Proxy ---

pub unsafe extern "win64" fn IWICImagingFactory_CreateDecoderFromFilename_Proxy(
    factory: *mut c_void,
    wz_filename: LPCWSTR,
    pguid_vendor: *const Guid,
    dw_desired_access: u32,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        3,
        &[
            wz_filename as u64,
            pguid_vendor as u64,
            dw_desired_access as u64,
            metadata_options as u64,
            pp_decoder as u64,
        ],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateDecoderFromStream_Proxy(
    factory: *mut c_void,
    p_stream: *mut c_void,
    pguid_vendor: *const Guid,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        4,
        &[
            p_stream as u64,
            pguid_vendor as u64,
            metadata_options as u64,
            pp_decoder as u64,
        ],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateDecoderFromFileHandle_Proxy(
    factory: *mut c_void,
    h_file: usize,
    pguid_vendor: *const Guid,
    metadata_options: u32,
    pp_decoder: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        5,
        &[
            h_file as u64,
            pguid_vendor as u64,
            metadata_options as u64,
            pp_decoder as u64,
        ],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateComponentInfo_Proxy(
    factory: *mut c_void,
    clsid: *const Guid,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 6, &[clsid as u64, pp_info as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateEncoder_Proxy(
    factory: *mut c_void,
    guid_container: *const Guid,
    pguid_vendor: *const Guid,
    pp_encoder: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        8,
        &[guid_container as u64, pguid_vendor as u64, pp_encoder as u64],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreatePalette_Proxy(
    factory: *mut c_void,
    pp_palette: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 9, &[pp_palette as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateFormatConverter_Proxy(
    factory: *mut c_void,
    pp_converter: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 10, &[pp_converter as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapScaler_Proxy(
    factory: *mut c_void,
    pp_scaler: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 11, &[pp_scaler as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapClipper_Proxy(
    factory: *mut c_void,
    pp_clipper: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 12, &[pp_clipper as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapFlipRotator_Proxy(
    factory: *mut c_void,
    pp_fr: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 13, &[pp_fr as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateStream_Proxy(
    factory: *mut c_void,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 14, &[pp_stream as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmap_Proxy(
    factory: *mut c_void,
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    option: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        17,
        &[
            width as u64,
            height as u64,
            pixel_format as u64,
            option as u64,
            pp_bitmap as u64,
        ],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapFromSource_Proxy(
    factory: *mut c_void,
    p_source: *mut c_void,
    option: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 18, &[p_source as u64, option as u64, pp_bitmap as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapFromMemory_Proxy(
    factory: *mut c_void,
    width: u32,
    height: u32,
    pixel_format: *const Guid,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *const u8,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        20,
        &[
            width as u64,
            height as u64,
            pixel_format as u64,
            cb_stride as u64,
            cb_buf_size as u64,
            pb_buffer as u64,
            pp_bitmap as u64,
        ],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapFromHBITMAP_Proxy(
    factory: *mut c_void,
    h_bitmap: usize,
    h_palette: usize,
    options: u32,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(
        factory,
        21,
        &[h_bitmap as u64, h_palette as u64, options as u64, pp_bitmap as u64],
    )
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateBitmapFromHICON_Proxy(
    factory: *mut c_void,
    h_icon: usize,
    pp_bitmap: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 22, &[h_icon as u64, pp_bitmap as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateFastMetadataEncoderFromDecoder_Proxy(
    factory: *mut c_void,
    p_decoder: *mut c_void,
    pp_enc: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 24, &[p_decoder as u64, pp_enc as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateFastMetadataEncoderFromFrameDecode_Proxy(
    factory: *mut c_void,
    p_frame: *mut c_void,
    pp_enc: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 25, &[p_frame as u64, pp_enc as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateQueryWriter_Proxy(
    factory: *mut c_void,
    guid_fmt: *const Guid,
    pguid_vendor: *const Guid,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 26, &[guid_fmt as u64, pguid_vendor as u64, pp_writer as u64])
}

pub unsafe extern "win64" fn IWICImagingFactory_CreateQueryWriterFromReader_Proxy(
    factory: *mut c_void,
    p_reader: *mut c_void,
    pguid_vendor: *const Guid,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(factory, 27, &[p_reader as u64, pguid_vendor as u64, pp_writer as u64])
}

// --- IWICBitmapSource / IWICBitmap / IWICBitmapLock / Transform Proxies ---

pub unsafe extern "win64" fn IWICBitmapSource_GetSize_Proxy(
    iface: *mut c_void,
    pw: *mut u32,
    ph: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 3, &[pw as u64, ph as u64])
}

pub unsafe extern "win64" fn IWICBitmapSource_GetPixelFormat_Proxy(
    iface: *mut c_void,
    pfmt: *mut Guid,
) -> HRESULT {
    call_slot_n(iface, 4, &[pfmt as u64])
}

pub unsafe extern "win64" fn IWICBitmapSource_GetResolution_Proxy(
    iface: *mut c_void,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    call_slot_n(iface, 5, &[pdx as u64, pdy as u64])
}

pub unsafe extern "win64" fn IWICBitmapSource_CopyPalette_Proxy(
    iface: *mut c_void,
    p_pal: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 6, &[p_pal as u64])
}

pub unsafe extern "win64" fn IWICBitmapSource_CopyPixels_Proxy(
    iface: *mut c_void,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    call_slot_n(
        iface,
        7,
        &[prc as u64, cb_stride as u64, cb_buf_size as u64, pb_buffer as u64],
    )
}

pub unsafe extern "win64" fn IWICBitmap_Lock_Proxy(
    iface: *mut c_void,
    prc: *const WICRect,
    flags: u32,
    pp_lock: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 8, &[prc as u64, flags as u64, pp_lock as u64])
}

pub unsafe extern "win64" fn IWICBitmap_SetPalette_Proxy(
    iface: *mut c_void,
    p_pal: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 9, &[p_pal as u64])
}

pub unsafe extern "win64" fn IWICBitmapLock_GetStride_Proxy(
    iface: *mut c_void,
    pstride: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[pstride as u64])
}

pub unsafe extern "win64" fn IWICBitmapLock_GetDataPointer_STA_Proxy(
    iface: *mut c_void,
    pcb_size: *mut u32,
    ppb_data: *mut *mut u8,
) -> HRESULT {
    call_slot_n(iface, 5, &[pcb_size as u64, ppb_data as u64])
}

pub unsafe extern "win64" fn IWICBitmapClipper_Initialize_Proxy(
    iface: *mut c_void,
    p_src: *mut c_void,
    prc: *const WICRect,
) -> HRESULT {
    call_slot_n(iface, 8, &[p_src as u64, prc as u64])
}

pub unsafe extern "win64" fn IWICBitmapFlipRotator_Initialize_Proxy(
    iface: *mut c_void,
    p_src: *mut c_void,
    options: u32,
) -> HRESULT {
    call_slot_n(iface, 8, &[p_src as u64, options as u64])
}

pub unsafe extern "win64" fn IWICBitmapScaler_Initialize_Proxy(
    iface: *mut c_void,
    p_src: *mut c_void,
    w: u32,
    h: u32,
    mode: u32,
) -> HRESULT {
    call_slot_n(iface, 8, &[p_src as u64, w as u64, h as u64, mode as u64])
}

// --- Decoder / FrameDecode / Encoder / FrameEncode Proxies ---

pub unsafe extern "win64" fn IWICBitmapDecoder_GetDecoderInfo_Proxy(
    iface: *mut c_void,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 6, &[pp_info as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_CopyPalette_Proxy(
    iface: *mut c_void,
    p_pal: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 7, &[p_pal as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetMetadataQueryReader_Proxy(
    iface: *mut c_void,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 8, &[pp_reader as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetPreview_Proxy(
    iface: *mut c_void,
    pp_src: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 9, &[pp_src as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetColorContexts_Proxy(
    iface: *mut c_void,
    c_count: u32,
    pp_ctx: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 10, &[c_count as u64, pp_ctx as u64, pc_actual as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetThumbnail_Proxy(
    iface: *mut c_void,
    pp_thumb: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 11, &[pp_thumb as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetFrameCount_Proxy(
    iface: *mut c_void,
    p_count: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 12, &[p_count as u64])
}

pub unsafe extern "win64" fn IWICBitmapDecoder_GetFrame_Proxy(
    iface: *mut c_void,
    index: u32,
    pp_frame: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 13, &[index as u64, pp_frame as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameDecode_GetMetadataQueryReader_Proxy(
    iface: *mut c_void,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 8, &[pp_reader as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameDecode_GetColorContexts_Proxy(
    iface: *mut c_void,
    c_count: u32,
    pp_ctx: *mut *mut c_void,
    pc_actual: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 9, &[c_count as u64, pp_ctx as u64, pc_actual as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameDecode_GetThumbnail_Proxy(
    iface: *mut c_void,
    pp_thumb: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 10, &[pp_thumb as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_Initialize_Proxy(
    iface: *mut c_void,
    p_stream: *mut c_void,
    cache_opt: u32,
) -> HRESULT {
    call_slot_n(iface, 3, &[p_stream as u64, cache_opt as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_GetEncoderInfo_Proxy(
    iface: *mut c_void,
    pp_info: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 5, &[pp_info as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_SetPalette_Proxy(
    iface: *mut c_void,
    p_pal: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 7, &[p_pal as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_SetThumbnail_Proxy(
    iface: *mut c_void,
    p_thumb: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 8, &[p_thumb as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_CreateNewFrame_Proxy(
    iface: *mut c_void,
    pp_frame: *mut *mut c_void,
    pp_opts: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 10, &[pp_frame as u64, pp_opts as u64])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_Commit_Proxy(iface: *mut c_void) -> HRESULT {
    call_slot_n(iface, 11, &[])
}

pub unsafe extern "win64" fn IWICBitmapEncoder_GetMetadataQueryWriter_Proxy(
    iface: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 12, &[pp_writer as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_Initialize_Proxy(
    iface: *mut c_void,
    p_opts: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 3, &[p_opts as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_SetSize_Proxy(
    iface: *mut c_void,
    w: u32,
    h: u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[w as u64, h as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_SetColorContexts_Proxy(
    iface: *mut c_void,
    c_count: u32,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 7, &[c_count as u64, pp_ctx as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_SetThumbnail_Proxy(
    iface: *mut c_void,
    p_thumb: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 9, &[p_thumb as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_WriteSource_Proxy(
    iface: *mut c_void,
    p_src: *mut c_void,
    prc: *const WICRect,
) -> HRESULT {
    let eff_rc = if !prc.is_null() {
        let r = std::ptr::read_unaligned(prc);
        if r.Width <= 0 || r.Height <= 0 {
            std::ptr::null()
        } else {
            prc
        }
    } else {
        std::ptr::null()
    };
    call_slot_n(iface, 11, &[p_src as u64, eff_rc as u64])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_Commit_Proxy(iface: *mut c_void) -> HRESULT {
    call_slot_n(iface, 12, &[])
}

pub unsafe extern "win64" fn IWICBitmapFrameEncode_GetMetadataQueryWriter_Proxy(
    iface: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 13, &[pp_writer as u64])
}

// --- ComponentInfo / CodecInfo / PixelFormatInfo / Palette / Stream / Metadata Proxies ---

pub unsafe extern "win64" fn IWICComponentInfo_GetCLSID_Proxy(
    iface: *mut c_void,
    pclsid: *mut Guid,
) -> HRESULT {
    call_slot_n(iface, 4, &[pclsid as u64])
}

pub unsafe extern "win64" fn IWICComponentInfo_GetAuthor_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 6, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICComponentInfo_GetVersion_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 8, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICComponentInfo_GetSpecVersion_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 9, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICComponentInfo_GetFriendlyName_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 10, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_GetContainerFormat_Proxy(
    iface: *mut c_void,
    pguid: *mut Guid,
) -> HRESULT {
    call_slot_n(iface, 11, &[pguid as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_GetDeviceManufacturer_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 14, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_GetDeviceModels_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 15, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_GetMimeTypes_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 16, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_GetFileExtensions_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 17, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_DoesSupportAnimation_Proxy(
    iface: *mut c_void,
    pf: *mut BOOL,
) -> HRESULT {
    call_slot_n(iface, 18, &[pf as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_DoesSupportLossless_Proxy(
    iface: *mut c_void,
    pf: *mut BOOL,
) -> HRESULT {
    call_slot_n(iface, 20, &[pf as u64])
}

pub unsafe extern "win64" fn IWICBitmapCodecInfo_DoesSupportMultiframe_Proxy(
    iface: *mut c_void,
    pf: *mut BOOL,
) -> HRESULT {
    call_slot_n(iface, 21, &[pf as u64])
}

pub unsafe extern "win64" fn IWICPixelFormatInfo_GetBitsPerPixel_Proxy(
    iface: *mut c_void,
    pbpp: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 13, &[pbpp as u64])
}

pub unsafe extern "win64" fn IWICPixelFormatInfo_GetChannelCount_Proxy(
    iface: *mut c_void,
    pcount: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 14, &[pcount as u64])
}

pub unsafe extern "win64" fn IWICPixelFormatInfo_GetChannelMask_Proxy(
    iface: *mut c_void,
    channel: u32,
    cb_buf: u32,
    pb_buf: *mut u8,
    pcb_actual: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 15, &[channel as u64, cb_buf as u64, pb_buf as u64, pcb_actual as u64])
}

pub unsafe extern "win64" fn IWICPalette_InitializePredefined_Proxy(
    iface: *mut c_void,
    ptype: u32,
    add_transparent: BOOL,
) -> HRESULT {
    call_slot_n(iface, 3, &[ptype as u64, add_transparent as u64])
}

pub unsafe extern "win64" fn IWICPalette_InitializeCustom_Proxy(
    iface: *mut c_void,
    p_colors: *const u32,
    count: u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[p_colors as u64, count as u64])
}

pub unsafe extern "win64" fn IWICPalette_InitializeFromBitmap_Proxy(
    iface: *mut c_void,
    p_src: *mut c_void,
    count: u32,
    add_transparent: BOOL,
) -> HRESULT {
    call_slot_n(iface, 5, &[p_src as u64, count as u64, add_transparent as u64])
}

pub unsafe extern "win64" fn IWICPalette_InitializeFromPalette_Proxy(
    iface: *mut c_void,
    p_pal: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 6, &[p_pal as u64])
}

pub unsafe extern "win64" fn IWICPalette_GetType_Proxy(
    iface: *mut c_void,
    ptype: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 7, &[ptype as u64])
}

pub unsafe extern "win64" fn IWICPalette_GetColorCount_Proxy(
    iface: *mut c_void,
    pcount: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 8, &[pcount as u64])
}

pub unsafe extern "win64" fn IWICPalette_GetColors_Proxy(
    iface: *mut c_void,
    count: u32,
    p_colors: *mut u32,
    pc_actual: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 9, &[count as u64, p_colors as u64, pc_actual as u64])
}

pub unsafe extern "win64" fn IWICPalette_HasAlpha_Proxy(
    iface: *mut c_void,
    pf: *mut BOOL,
) -> HRESULT {
    call_slot_n(iface, 12, &[pf as u64])
}

pub unsafe extern "win64" fn IWICStream_InitializeFromIStream_Proxy(
    iface: *mut c_void,
    p_stream: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 14, &[p_stream as u64])
}

pub unsafe extern "win64" fn IWICStream_InitializeFromMemory_Proxy(
    iface: *mut c_void,
    pb_buf: *mut u8,
    cb_size: u32,
) -> HRESULT {
    call_slot_n(iface, 16, &[pb_buf as u64, cb_size as u64])
}

pub unsafe extern "win64" fn IWICColorContext_InitializeFromMemory_Proxy(
    iface: *mut c_void,
    pb_buf: *const u8,
    cb_size: u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[pb_buf as u64, cb_size as u64])
}

pub unsafe extern "win64" fn IWICComponentFactory_CreateMetadataWriterFromReader_Proxy(
    iface: *mut c_void,
    p_reader: *mut c_void,
    pguid_vendor: *const Guid,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 31, &[p_reader as u64, pguid_vendor as u64, pp_writer as u64])
}

pub unsafe extern "win64" fn IWICComponentFactory_CreateQueryWriterFromBlockWriter_Proxy(
    iface: *mut c_void,
    p_block_writer: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 33, &[p_block_writer as u64, pp_writer as u64])
}

pub unsafe extern "win64" fn IWICFastMetadataEncoder_Commit_Proxy(iface: *mut c_void) -> HRESULT {
    call_slot_n(iface, 3, &[])
}

pub unsafe extern "win64" fn IWICFastMetadataEncoder_GetMetadataQueryWriter_Proxy(
    iface: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 4, &[pp_writer as u64])
}

pub unsafe extern "win64" fn IWICMetadataBlockReader_GetCount_Proxy(
    iface: *mut c_void,
    pcount: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[pcount as u64])
}

pub unsafe extern "win64" fn IWICMetadataBlockReader_GetReaderByIndex_Proxy(
    iface: *mut c_void,
    index: u32,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 5, &[index as u64, pp_reader as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryReader_GetContainerFormat_Proxy(
    iface: *mut c_void,
    pguid: *mut Guid,
) -> HRESULT {
    call_slot_n(iface, 3, &[pguid as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryReader_GetLocation_Proxy(
    iface: *mut c_void,
    cch: u32,
    buf: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    call_slot_n(iface, 4, &[cch as u64, buf as u64, pcch as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryReader_GetMetadataByName_Proxy(
    iface: *mut c_void,
    wz_name: LPCWSTR,
    pvar: *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 5, &[wz_name as u64, pvar as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryReader_GetEnumerator_Proxy(
    iface: *mut c_void,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    call_slot_n(iface, 6, &[pp_enum as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryWriter_SetMetadataByName_Proxy(
    iface: *mut c_void,
    wz_name: LPCWSTR,
    pvar: *const c_void,
) -> HRESULT {
    call_slot_n(iface, 7, &[wz_name as u64, pvar as u64])
}

pub unsafe extern "win64" fn IWICMetadataQueryWriter_RemoveMetadataByName_Proxy(
    iface: *mut c_void,
    wz_name: LPCWSTR,
) -> HRESULT {
    call_slot_n(iface, 8, &[wz_name as u64])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_IClassFactory, IID_IUnknown};
    use crate::strings::to_wide_z;

    #[test]
    fn windowscodecs_exports_registered_in_dll_table() {
        let dlls = crate::misc::dlls();
        let wic = dlls
            .iter()
            .find(|d| d.name == "windowscodecs.dll")
            .expect("windowscodecs.dll registered in misc::dlls()");
        let required = [
            "WICConvertBitmapSource",
            "WICCreateBitmapFromSection",
            "WICCreateBitmapFromSectionEx",
            "WICMapGuidToShortName",
            "WICMapShortNameToGuid",
            "WICMapSchemaToName",
            "WICMatchMetadataContent",
            "WICSerializeMetadataContent",
            "IWICImagingFactory_CreateDecoderFromFilename_Proxy",
            "IWICImagingFactory_CreateDecoderFromStream_Proxy",
            "IWICImagingFactory_CreateBitmapFromMemory_Proxy",
            "IWICImagingFactory_CreateFormatConverter_Proxy",
            "IWICImagingFactory_CreateBitmapScaler_Proxy",
            "IWICImagingFactory_CreateBitmapFlipRotator_Proxy",
            "IWICImagingFactory_CreateBitmapClipper_Proxy",
            "IWICImagingFactory_CreateStream_Proxy",
            "IWICImagingFactory_CreateEncoder_Proxy",
            "IWICImagingFactory_CreateComponentInfo_Proxy",
            "IWICBitmap_SetResolution_Proxy",
            "IWICBitmapFrameEncode_SetResolution_Proxy",
            "IWICFormatConverter_Initialize_Proxy",
            "DllGetClassObject",
        ];
        for name in required {
            assert!(
                wic.exports.iter().any(|e| e.name == name && !e.ptr.0.is_null()),
                "missing or null export: {name}"
            );
        }
        assert_eq!(wic.exports.len(), 118);
    }

    fn make_factory() -> *mut c_void {
        let mut fac: *mut c_void = std::ptr::null_mut();
        let iid = IID_IWICImagingFactory.to_bytes();
        assert_eq!(create_imaging_factory(&iid, &mut fac), S_OK);
        assert!(!fac.is_null());
        fac
    }

    #[test]
    fn class_factory_and_imaging_factory_qi_and_refcount() {
        unsafe {
            // DllGetClassObject for CLSID_WICImagingFactory and CLSID_WICImagingFactory2
            for clsid in [CLSID_WICImagingFactory, CLSID_WICImagingFactory2] {
                let c_bytes = clsid.to_bytes();
                let icf_bytes = IID_IClassFactory.to_bytes();
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(c_bytes.as_ptr(), icf_bytes.as_ptr(), &mut cf), S_OK);
                assert!(!cf.is_null());

                let mut fac2: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    com_call_slot(
                        cf,
                        3,
                        0,
                        &IID_IWICImagingFactory2 as *const Guid as u64,
                        &mut fac2 as *mut *mut c_void as u64
                    ),
                    S_OK
                );
                assert!(!fac2.is_null());

                // QI to IWICComponentFactory & canonical IUnknown identity
                let mut comp: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(fac2, &IID_IWICComponentFactory, &mut comp), S_OK);
                assert!(!comp.is_null());
                assert_ne!(comp, fac2);

                let mut u1: *mut c_void = std::ptr::null_mut();
                let mut u2: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(fac2, &IID_IUnknown, &mut u1), S_OK);
                assert_eq!(com_call_qi(comp, &IID_IUnknown, &mut u2), S_OK);
                assert_eq!(u1, u2);

                com_call_release(u2);
                com_call_release(u1);
                com_call_release(comp);
                com_call_release(fac2);
                com_call_release(cf);
            }

            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE
            let bad = Guid::ZERO.to_bytes();
            let icf = IID_IClassFactory.to_bytes();
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(bad.as_ptr(), icf.as_ptr(), &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            // Proxy factory creation
            let mut pfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICCreateImagingFactory_Proxy(0x0236, &mut pfac), S_OK);
            assert!(!pfac.is_null());
            com_call_release(pfac);
        }
    }

    #[test]
    fn bmp_encode_and_decode_roundtrip_plus_rle8() {
        unsafe {
            let fac = make_factory();
            // Create 4x2 32bppBGRA bitmap with distinct pixels
            let src_pixels: Vec<u8> = vec![
                10, 20, 30, 255,  40, 50, 60, 200,  70, 80, 90, 128,  100, 110, 120, 64,
                255, 0, 0, 255,   0, 255, 0, 255,   0, 0, 255, 255,   255, 255, 255, 0,
            ];
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmapFromMemory_Proxy(
                    fac,
                    4,
                    2,
                    &GUID_WICPixelFormat32bppBGRA,
                    16,
                    src_pixels.len() as u32,
                    src_pixels.as_ptr(),
                    &mut bmp
                ),
                S_OK
            );

            // Encode to BMP into an in-memory WIC stream
            let mut mem = vec![0u8; 4096];
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(
                IWICStream_InitializeFromMemory_Proxy(stream, mem.as_mut_ptr(), mem.len() as u32),
                S_OK
            );

            let mut enc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateEncoder_Proxy(fac, &GUID_ContainerFormatBmp, std::ptr::null(), &mut enc),
                S_OK
            );
            assert_eq!(IWICBitmapEncoder_Initialize_Proxy(enc, stream, 2), S_OK);
            let mut frame_enc: *mut c_void = std::ptr::null_mut();
            let mut opts: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapEncoder_CreateNewFrame_Proxy(enc, &mut frame_enc, &mut opts), S_OK);
            assert!(!opts.is_null());
            assert_eq!(IWICBitmapFrameEncode_Initialize_Proxy(frame_enc, opts), S_OK);
            assert_eq!(IWICBitmapFrameEncode_SetSize_Proxy(frame_enc, 4, 2), S_OK);
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            assert_eq!(call_slot_n(frame_enc, 6, &[&mut fmt as *mut Guid as u64]), S_OK);
            assert_eq!(fmt, GUID_WICPixelFormat32bppBGRA);
            assert_eq!(IWICBitmapFrameEncode_WriteSource_Proxy(frame_enc, bmp, std::ptr::null()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Commit_Proxy(frame_enc), S_OK);
            assert_eq!(IWICBitmapEncoder_Commit_Proxy(enc), S_OK);

            // Decode back from stream
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateDecoderFromStream_Proxy(
                    fac,
                    stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnLoad,
                    &mut dec
                ),
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(IWICBitmapDecoder_GetFrameCount_Proxy(dec, &mut count), S_OK);
            assert_eq!(count, 1);
            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut frame), S_OK);

            let (mut w, mut h) = (0u32, 0u32);
            assert_eq!(IWICBitmapSource_GetSize_Proxy(frame, &mut w, &mut h), S_OK);
            assert_eq!((w, h), (4, 2));
            let mut dec_fmt = Guid::ZERO;
            assert_eq!(IWICBitmapSource_GetPixelFormat_Proxy(frame, &mut dec_fmt), S_OK);
            assert_eq!(dec_fmt, GUID_WICPixelFormat32bppBGRA);

            let mut out = vec![0u8; src_pixels.len()];
            assert_eq!(
                IWICBitmapSource_CopyPixels_Proxy(frame, std::ptr::null(), 16, out.len() as u32, out.as_mut_ptr()),
                S_OK
            );
            assert_eq!(out, src_pixels);

            com_call_release(frame);
            com_call_release(dec);
            com_call_release(opts);
            com_call_release(frame_enc);
            com_call_release(enc);
            com_call_release(stream);
            com_call_release(bmp);
            com_call_release(fac);
        }
    }

    #[test]
    fn png_encoder_keeps_rgb48_words_through_wic_stream_and_frame_negotiation() {
        unsafe {
            let fac = make_factory();
            let mut memory = [0u8; 512];
            let mut stream = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, memory.as_mut_ptr(), 512), S_OK);
            let mut encoder = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateEncoder_Proxy(fac, &GUID_ContainerFormatPng, std::ptr::null(), &mut encoder),
                S_OK
            );
            assert_eq!(IWICBitmapEncoder_Initialize_Proxy(encoder, stream, 2), S_OK);
            let mut frame = std::ptr::null_mut();
            assert_eq!(IWICBitmapEncoder_CreateNewFrame_Proxy(encoder, &mut frame, std::ptr::null_mut()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Initialize_Proxy(frame, std::ptr::null_mut()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_SetSize_Proxy(frame, 1, 2), S_OK);
            let mut format = GUID_WICPixelFormat48bppRGB;
            assert_eq!(call_slot_n(frame, 6, &[&mut format as *mut Guid as u64]), S_OK);
            assert_eq!(format, GUID_WICPixelFormat48bppRGB);
            // Two rows with one padding word. The final row needs no padding.
            let raw = [0x01u8, 0x23, 0x45, 0x67, 0x89, 0xab, 0xde, 0xad,
                       0xcd, 0xef, 0xff, 0, 1, 0x80];
            let write = |size| call_slot_n(frame, 10, &[2, 8, size, raw.as_ptr() as u64]);
            assert_eq!(write(13), WINCODEC_ERR_INSUFFICIENTBUFFER);
            assert_eq!(write(14), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Commit_Proxy(frame), S_OK);
            assert_eq!(IWICBitmapEncoder_Commit_Proxy(encoder), S_OK);
            assert_eq!(&memory[24..26], &[16, 2]);

            let mut decoder = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut decoder),
                S_OK
            );
            let mut result = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(decoder, 0, &mut result), S_OK);
            let mut decoded_format = GUID_WICPixelFormat32bppBGRA;
            assert_eq!(IWICBitmapSource_GetPixelFormat_Proxy(result, &mut decoded_format), S_OK);
            assert_eq!(decoded_format, GUID_WICPixelFormat48bppRGB);
            let mut decoded = [0u8; 12];
            assert_eq!(
                IWICBitmapSource_CopyPixels_Proxy(result, std::ptr::null(), 6, 12, decoded.as_mut_ptr()),
                S_OK
            );
            assert_eq!(&decoded[..6], &raw[..6]);
            assert_eq!(&decoded[6..], &raw[8..]);
            for object in [result, decoder, frame, encoder, stream, fac] {
                com_call_release(object);
            }
        }
    }

    #[test]
    fn png_encode_and_decode_roundtrip_rgba_gray_and_indexed() {
        unsafe {
            let fac = make_factory();
            // 1. 3x2 32bppBGRA PNG round-trip with custom DPI via bridged SetResolution
            let bgra: Vec<u8> = vec![
                255, 0, 0, 255,    0, 255, 0, 128,   0, 0, 255, 64,
                12, 34, 56, 200,   90, 80, 70, 255,  1, 2, 3, 0,
            ];
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmapFromMemory_Proxy(
                    fac, 3, 2, &GUID_WICPixelFormat32bppBGRA, 12, bgra.len() as u32, bgra.as_ptr(), &mut bmp
                ),
                S_OK
            );
            // Set resolution via bridged COM slot
            assert_eq!(com_call_slot_f64_f64(bmp, 10, 144.0, 144.0), S_OK);
            let (mut rx, mut ry) = (0.0f64, 0.0f64);
            assert_eq!(IWICBitmapSource_GetResolution_Proxy(bmp, &mut rx, &mut ry), S_OK);
            assert!((rx - 144.0).abs() < 0.01 && (ry - 144.0).abs() < 0.01);

            let mut buf = vec![0u8; 4096];
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, buf.as_mut_ptr(), buf.len() as u32), S_OK);

            let mut enc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateEncoder_Proxy(fac, &GUID_ContainerFormatPng, std::ptr::null(), &mut enc),
                S_OK
            );
            assert_eq!(IWICBitmapEncoder_Initialize_Proxy(enc, stream, 2), S_OK);
            let mut fe: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapEncoder_CreateNewFrame_Proxy(enc, &mut fe, std::ptr::null_mut()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Initialize_Proxy(fe, std::ptr::null_mut()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_WriteSource_Proxy(fe, bmp, std::ptr::null()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Commit_Proxy(fe), S_OK);
            assert_eq!(IWICBitmapEncoder_Commit_Proxy(enc), S_OK);

            // Verify PNG magic signature written to stream
            assert_eq!(&buf[..8], &codecs::PNG_SIGNATURE);

            // Decode back & verify exact pixel match and DPI
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut dec),
                S_OK
            );
            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut frame), S_OK);
            let mut got = vec![0u8; bgra.len()];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(frame, std::ptr::null(), 12, got.len() as u32, got.as_mut_ptr()), S_OK);
            assert_eq!(got, bgra);
            let (mut dx, mut dy) = (0.0f64, 0.0f64);
            assert_eq!(IWICBitmapSource_GetResolution_Proxy(frame, &mut dx, &mut dy), S_OK);
            assert!((dx - 144.0).abs() < 1.0 && (dy - 144.0).abs() < 1.0);

            com_call_release(frame);
            com_call_release(dec);
            com_call_release(fe);
            com_call_release(enc);
            com_call_release(stream);
            com_call_release(bmp);

            // 2. Indexed PNG with PLTE + tRNS round-trip
            let idx_pixels = vec![0u8, 1u8, 1u8, 0u8];
            let pal_colors = [0x00FF_0000u32, 0xFF00_FF00u32]; // transparent red, opaque green
            let png_bytes = codecs::encode_png(
                2, 2, &GUID_WICPixelFormat8bppIndexed, 2, &idx_pixels, &pal_colors, 96.0, 96.0
            ).expect("encode indexed png");
            let decoded = codecs::decode_png(&png_bytes).expect("decode indexed png");
            assert_eq!(decoded.frames[0].pixel_format, GUID_WICPixelFormat8bppIndexed);
            assert_eq!(decoded.frames[0].pixels, idx_pixels);
            assert_eq!(decoded.frames[0].palette, pal_colors);

            com_call_release(fac);
        }
    }

    #[test]
    fn ico_multi_frame_decode_dib_and_png() {
        unsafe {
            // Frame 0: 2x2 24bpp DIB with 1-bit AND mask (top-left transparent, others opaque)
            let mut dib = Vec::new();
            dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
            dib.extend_from_slice(&2i32.to_le_bytes());  // width=2
            dib.extend_from_slice(&4i32.to_le_bytes());  // height=2*2 (XOR+AND)
            dib.extend_from_slice(&1u16.to_le_bytes());  // planes
            dib.extend_from_slice(&24u16.to_le_bytes()); // 24bpp
            dib.extend_from_slice(&0u32.to_le_bytes());  // BI_RGB
            dib.extend_from_slice(&0u32.to_le_bytes());
            dib.extend_from_slice(&0i32.to_le_bytes());
            dib.extend_from_slice(&0i32.to_le_bytes());
            dib.extend_from_slice(&0u32.to_le_bytes());
            dib.extend_from_slice(&0u32.to_le_bytes());
            // XOR rows (bottom-up, 8-byte aligned per row for 2*3=6 bytes -> +2 pad)
            // Bottom row (y=1): blue, green
            dib.extend_from_slice(&[255, 0, 0,  0, 255, 0,  0, 0]);
            // Top row (y=0): red, white
            dib.extend_from_slice(&[0, 0, 255,  255, 255, 255,  0, 0]);
            // AND mask rows (bottom-up, 4 bytes per row):
            // Bottom row (y=1): both opaque (0b00_000000)
            dib.extend_from_slice(&[0x00, 0, 0, 0]);
            // Top row (y=0): x=0 transparent (bit7=1), x=1 opaque (bit6=0) -> 0x80
            dib.extend_from_slice(&[0x80, 0, 0, 0]);

            // Frame 1: 2x2 embedded PNG
            let png_bgra = vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 200];
            let png_blob = codecs::encode_png(2, 2, &GUID_WICPixelFormat32bppBGRA, 8, &png_bgra, &[], 96.0, 96.0).unwrap();

            // Build ICO container with 2 frames
            let mut ico = Vec::new();
            ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
            ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
            ico.extend_from_slice(&2u16.to_le_bytes()); // count = 2
            let off0 = 6 + 2 * 16;
            let off1 = off0 + dib.len();
            // Entry 0
            ico.extend_from_slice(&[2, 2, 0, 0]);
            ico.extend_from_slice(&1u16.to_le_bytes());
            ico.extend_from_slice(&24u16.to_le_bytes());
            ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
            ico.extend_from_slice(&(off0 as u32).to_le_bytes());
            // Entry 1
            ico.extend_from_slice(&[2, 2, 0, 0]);
            ico.extend_from_slice(&1u16.to_le_bytes());
            ico.extend_from_slice(&32u16.to_le_bytes());
            ico.extend_from_slice(&(png_blob.len() as u32).to_le_bytes());
            ico.extend_from_slice(&(off1 as u32).to_le_bytes());
            ico.extend_from_slice(&dib);
            ico.extend_from_slice(&png_blob);

            // Only the requested payload is expanded for GDI+'s frame selection.
            // The WIC container decoder must still reject any invalid frame.
            let (second, count) = codecs::decode_ico_frame(&ico, 1).unwrap();
            assert_eq!((second.width, second.height, count), (2, 2, 2));
            assert_eq!(second.pixels, png_bgra);
            assert!(matches!(codecs::decode_ico_frame(&ico, 2), Err(WINCODEC_ERR_FRAMEMISSING)));
            assert!(matches!(codecs::decode_ico_frame(&ico[..37], 0), Err(WINCODEC_ERR_BADHEADER)));
            for offset in [0, 6, 37, u32::MAX] {
                let mut bad = ico.clone();
                bad[18..22].copy_from_slice(&offset.to_le_bytes());
                assert!(matches!(codecs::decode_ico_frame(&bad, 0), Err(WINCODEC_ERR_BADSTREAMDATA)));
                assert_eq!(codecs::decode_ico_frame(&bad, 1).unwrap().0.pixels, png_bgra);
                assert!(matches!(codecs::decode_ico(&bad), Err(WINCODEC_ERR_BADSTREAMDATA)));
            }

            let fac = make_factory();
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, ico.as_mut_ptr(), ico.len() as u32), S_OK);

            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut dec), S_OK);
            let mut n = 0u32;
            assert_eq!(IWICBitmapDecoder_GetFrameCount_Proxy(dec, &mut n), S_OK);
            assert_eq!(n, 2);

            // Check frame 0 (DIB + AND mask)
            let mut f0: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut f0), S_OK);
            let mut p0 = vec![0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(f0, std::ptr::null(), 8, 16, p0.as_mut_ptr()), S_OK);
            assert_eq!(&p0[0..4], &[0, 0, 0, 0]);       // top-left masked out
            assert_eq!(&p0[4..8], &[255, 255, 255, 255]); // top-right white
            assert_eq!(&p0[8..12], &[255, 0, 0, 255]);   // bottom-left blue
            assert_eq!(&p0[12..16], &[0, 255, 0, 255]);  // bottom-right green

            // Check frame 1 (PNG)
            let mut f1: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 1, &mut f1), S_OK);
            let mut p1 = vec![0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(f1, std::ptr::null(), 8, 16, p1.as_mut_ptr()), S_OK);
            assert_eq!(p1, png_bgra);

            com_call_release(f1);
            com_call_release(f0);
            com_call_release(dec);
            com_call_release(stream);
            com_call_release(fac);
        }
    }

    #[test]
    fn dds_bc1_and_dx10_decode_and_block_interface() {
        unsafe {
            // Build 4x4 DXT1 (BC1) DDS with 2 mip levels (4x4 and 2x2):
            // Block 0: c0 = pure red (0xF800), c1 = pure blue (0x001F), c0 > c1 (4-color mode)
            // Indices: row 0 = all 0 (red), row 1 = all 1 (blue), rows 2-3 = all 0 (red)
            let mut dds = Vec::new();
            dds.extend_from_slice(b"DDS ");
            let mut hdr = [0u8; 124];
            hdr[0..4].copy_from_slice(&124u32.to_le_bytes()); // dwSize
            hdr[4..8].copy_from_slice(&0x0002_1007u32.to_le_bytes()); // dwFlags
            hdr[8..12].copy_from_slice(&4u32.to_le_bytes());  // height
            hdr[12..16].copy_from_slice(&4u32.to_le_bytes()); // width
            hdr[24..28].copy_from_slice(&2u32.to_le_bytes()); // mipMapCount = 2
            // ddspf at offset 72 inside DDS_HEADER
            hdr[72..76].copy_from_slice(&32u32.to_le_bytes()); // size
            hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes()); // DDPF_FOURCC
            hdr[80..84].copy_from_slice(b"DXT1");
            dds.extend_from_slice(&hdr);

            let block0: [u8; 8] = [0x00, 0xF8, 0x1F, 0x00, 0x00, 0x55, 0x00, 0x00];
            let block1: [u8; 8] = [0xE0, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // green (0x07E0)
            dds.extend_from_slice(&block0);
            dds.extend_from_slice(&block1);

            let fac = make_factory();
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, dds.as_mut_ptr(), dds.len() as u32), S_OK);

            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut dec), S_OK);

            let mut fcount = 0u32;
            assert_eq!(IWICBitmapDecoder_GetFrameCount_Proxy(dec, &mut fcount), S_OK);
            assert_eq!(fcount, 2);

            // QI IWICDdsDecoder
            let mut dds_dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dec, &IID_IWICDdsDecoder, &mut dds_dec), S_OK);
            let mut params = WICDdsParameters::default();
            assert_eq!(com_call_slot(dds_dec, 3, &mut params as *mut WICDdsParameters as u64, 0, 0), S_OK);
            assert_eq!((params.Width, params.Height, params.MipLevels), (4, 4, 2));

            // Fetch mip 0 via IWICDdsDecoder::GetFrame(0, 0, 0)
            let mut mip0: *mut c_void = std::ptr::null_mut();
            assert_eq!(call_slot_n(dds_dec, 4, &[0, 0, 0, &mut mip0 as *mut *mut c_void as u64]), S_OK);
            let mut px = vec![0u8; 4 * 4 * 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(mip0, std::ptr::null(), 16, px.len() as u32, px.as_mut_ptr()), S_OK);
            // Row 0 pixel 0 should be BGRA = (0, 0, 255, 255) (red)
            assert_eq!(&px[0..4], &[0, 0, 255, 255]);
            // Row 1 pixel 0 should be BGRA = (255, 0, 0, 255) (blue)
            assert_eq!(&px[16..20], &[255, 0, 0, 255]);

            // QI IWICDdsFrameDecode and copy raw BC1 blocks
            let mut dds_frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mip0, &IID_IWICDdsFrameDecode, &mut dds_frame), S_OK);
            let (mut bw, mut bh) = (0u32, 0u32);
            assert_eq!(com_call_slot(dds_frame, 3, &mut bw as *mut u32 as u64, &mut bh as *mut u32 as u64, 0), S_OK);
            assert_eq!((bw, bh), (1, 1));
            let mut finfo = WICDdsFormatInfo::default();
            assert_eq!(com_call_slot(dds_frame, 4, &mut finfo as *mut WICDdsFormatInfo as u64, 0, 0), S_OK);
            assert_eq!((finfo.BytesPerBlock, finfo.BlockWidth, finfo.BlockHeight), (8, 4, 4));
            let mut raw_blk = [0u8; 8];
            assert_eq!(call_slot_n(dds_frame, 5, &[0, 8, 8, raw_blk.as_mut_ptr() as u64]), S_OK);
            assert_eq!(raw_blk, block0);

            // Fetch mip 1 (2x2 green)
            let mut mip1: *mut c_void = std::ptr::null_mut();
            assert_eq!(call_slot_n(dds_dec, 4, &[0, 1, 0, &mut mip1 as *mut *mut c_void as u64]), S_OK);
            let mut px1 = vec![0u8; 2 * 2 * 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(mip1, std::ptr::null(), 8, px1.len() as u32, px1.as_mut_ptr()), S_OK);
            assert_eq!(&px1[0..4], &[0, 255, 0, 255]);

            com_call_release(mip1);
            com_call_release(dds_frame);
            com_call_release(mip0);
            com_call_release(dds_dec);
            com_call_release(dec);
            com_call_release(stream);
            com_call_release(fac);
        }
    }

    #[test]
    fn jpeg_encode_and_decode_roundtrip_on_apple() {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        unsafe {
            let fac = make_factory();
            // Solid orange 8x8 24bppBGR image
            let mut bgr = Vec::with_capacity(8 * 8 * 3);
            for _ in 0..64 {
                bgr.extend_from_slice(&[20, 140, 240]);
            }
            let jpg = codecs::encode_jpeg(8, 8, &GUID_WICPixelFormat24bppBGR, 24, &bgr).expect("encode jpeg");
            assert_eq!(&jpg[0..3], &[0xFF, 0xD8, 0xFF]);

            let mut jpg_mut = jpg;
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, jpg_mut.as_mut_ptr(), jpg_mut.len() as u32), S_OK);

            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut dec), S_OK);
            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut frame), S_OK);
            let (mut w, mut h) = (0u32, 0u32);
            assert_eq!(IWICBitmapSource_GetSize_Proxy(frame, &mut w, &mut h), S_OK);
            assert_eq!((w, h), (8, 8));
            let mut out = vec![0u8; 8 * 8 * 3];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(frame, std::ptr::null(), 24, out.len() as u32, out.as_mut_ptr()), S_OK);
            // Lossy JPEG should stay close to (20, 140, 240)
            assert!((out[0] as i32 - 20).abs() < 20);
            assert!((out[1] as i32 - 140).abs() < 20);
            assert!((out[2] as i32 - 240).abs() < 20);

            com_call_release(frame);
            com_call_release(dec);
            com_call_release(stream);
            com_call_release(fac);
        }
    }

    #[test]
    fn format_converter_all_core_formats() {
        unsafe {
            let fac = make_factory();
            // 2x1 32bppBGRA: pixel0 = (B=0, G=128, R=255, A=128), pixel1 = (B=255, G=255, R=255, A=255)
            let src_bgra: [u8; 8] = [0, 128, 255, 128, 255, 255, 255, 255];
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmapFromMemory_Proxy(
                    fac, 2, 1, &GUID_WICPixelFormat32bppBGRA, 8, 8, src_bgra.as_ptr(), &mut bmp
                ),
                S_OK
            );

            // 1. 32bppBGRA -> 32bppRGBA
            let mut c_rgba: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, bmp, &mut c_rgba), S_OK);
            let mut rgba = [0u8; 8];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_rgba, std::ptr::null(), 8, 8, rgba.as_mut_ptr()), S_OK);
            assert_eq!(rgba, [255, 128, 0, 128, 255, 255, 255, 255]);

            // 2. 32bppBGRA -> 32bppPBGRA (premultiplied)
            let mut c_pbgra: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, bmp, &mut c_pbgra), S_OK);
            let mut pbgra = [0u8; 8];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_pbgra, std::ptr::null(), 8, 8, pbgra.as_mut_ptr()), S_OK);
            assert_eq!(pbgra[0], 0);
            assert!((pbgra[1] as i32 - 64).abs() <= 1);
            assert_eq!(pbgra[2], 128);
            assert_eq!(pbgra[3], 128);
            assert_eq!(&pbgra[4..8], &[255, 255, 255, 255]);

            // 3. 32bppBGRA -> 32bppPRGBA
            let mut c_prgba: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat32bppPRGBA, bmp, &mut c_prgba), S_OK);
            let mut prgba = [0u8; 8];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_prgba, std::ptr::null(), 8, 8, prgba.as_mut_ptr()), S_OK);
            assert_eq!(prgba[0], 128);
            assert!((prgba[1] as i32 - 64).abs() <= 1);
            assert_eq!(prgba[2], 0);
            assert_eq!(prgba[3], 128);

            // 4. 32bppBGRA -> 24bppRGB & 24bppBGR
            let mut c_rgb: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat24bppRGB, bmp, &mut c_rgb), S_OK);
            let mut rgb = [0u8; 6];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_rgb, std::ptr::null(), 6, 6, rgb.as_mut_ptr()), S_OK);
            assert_eq!(rgb, [255, 128, 0, 255, 255, 255]);

            // 5. 32bppBGRA -> 8bppGray
            let mut c_gray: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat8bppGray, bmp, &mut c_gray), S_OK);
            let mut gray = [0u8; 2];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_gray, std::ptr::null(), 2, 2, gray.as_mut_ptr()), S_OK);
            assert_eq!(gray[1], 255);
            assert!((gray[0] as i32 - 146).abs() <= 2);

            // 6. 32bppBGRA -> 64bppRGBA -> 128bppRGBAFloat
            let mut c_64: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, bmp, &mut c_64), S_OK);
            let mut b64 = [0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_64, std::ptr::null(), 16, 16, b64.as_mut_ptr()), S_OK);
            let r0_16 = u16::from_le_bytes([b64[0], b64[1]]);
            assert_eq!(r0_16, 65535);

            let mut c_128: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICConvertBitmapSource(&GUID_WICPixelFormat128bppRGBAFloat, c_64, &mut c_128), S_OK);
            let mut b128 = [0u8; 32];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(c_128, std::ptr::null(), 32, 32, b128.as_mut_ptr()), S_OK);
            let r0_f = f32::from_le_bytes([b128[0], b128[1], b128[2], b128[3]]);
            let a1_f = f32::from_le_bytes([b128[28], b128[29], b128[30], b128[31]]);
            assert!((r0_f - 1.0).abs() < 1e-4);
            assert!((a1_f - 1.0).abs() < 1e-4);

            // CanConvert check
            let mut conv: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateFormatConverter_Proxy(fac, &mut conv), S_OK);
            let mut can = FALSE;
            assert_eq!(
                com_call_slot(
                    conv,
                    9,
                    &GUID_WICPixelFormat32bppBGRA as *const Guid as u64,
                    &GUID_WICPixelFormat128bppRGBAFloat as *const Guid as u64,
                    &mut can as *mut BOOL as u64
                ),
                S_OK
            );
            assert_eq!(can, TRUE);

            com_call_release(conv);
            com_call_release(c_128);
            com_call_release(c_64);
            com_call_release(c_gray);
            com_call_release(c_rgb);
            com_call_release(c_prgba);
            com_call_release(c_pbgra);
            com_call_release(c_rgba);
            com_call_release(bmp);
            com_call_release(fac);
        }
    }

    #[test]
    fn scaler_flip_rotator_and_clipper_pipeline() {
        unsafe {
            let fac = make_factory();
            // 2x2 32bppBGRA:
            // (0,0)=Red   (1,0)=Green
            // (0,1)=Blue  (1,1)=White
            let pixels: [u8; 16] = [
                0, 0, 255, 255,     0, 255, 0, 255,
                255, 0, 0, 255,     255, 255, 255, 255,
            ];
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmapFromMemory_Proxy(
                    fac, 2, 2, &GUID_WICPixelFormat32bppBGRA, 8, 16, pixels.as_ptr(), &mut bmp
                ),
                S_OK
            );

            // 1. Scaler (NearestNeighbor 2x2 -> 4x4)
            let mut scaler_nn: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateBitmapScaler_Proxy(fac, &mut scaler_nn), S_OK);
            assert_eq!(
                IWICBitmapScaler_Initialize_Proxy(scaler_nn, bmp, 4, 4, WICBitmapInterpolationModeNearestNeighbor),
                S_OK
            );
            let mut scaled = vec![0u8; 4 * 4 * 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(scaler_nn, std::ptr::null(), 16, scaled.len() as u32, scaled.as_mut_ptr()), S_OK);
            assert_eq!(&scaled[0..4], &[0, 0, 255, 255]);
            assert_eq!(&scaled[4..8], &[0, 0, 255, 255]);
            assert_eq!(&scaled[8..12], &[0, 255, 0, 255]);
            assert_eq!(&scaled[60..64], &[255, 255, 255, 255]);

            // 2. Scaler (Fant downscale 2x2 -> 1x1 averages all 4 pixels)
            let mut scaler_fant: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateBitmapScaler_Proxy(fac, &mut scaler_fant), S_OK);
            assert_eq!(
                IWICBitmapScaler_Initialize_Proxy(scaler_fant, bmp, 1, 1, WICBitmapInterpolationModeFant),
                S_OK
            );
            let mut avg = [0u8; 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(scaler_fant, std::ptr::null(), 4, 4, avg.as_mut_ptr()), S_OK);
            // Average of B=(0,0,255,255)=128, G=(0,255,0,255)=128, R=(255,0,0,255)=128, A=255
            assert!((avg[0] as i32 - 128).abs() <= 1);
            assert!((avg[1] as i32 - 128).abs() <= 1);
            assert!((avg[2] as i32 - 128).abs() <= 1);
            assert_eq!(avg[3], 255);

            // 3. Scaler (Linear 2x2 -> 4x4)
            let mut scaler_lin: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateBitmapScaler_Proxy(fac, &mut scaler_lin), S_OK);
            assert_eq!(
                IWICBitmapScaler_Initialize_Proxy(scaler_lin, bmp, 4, 4, WICBitmapInterpolationModeLinear),
                S_OK
            );
            let mut lin = vec![0u8; 64];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(scaler_lin, std::ptr::null(), 16, 64, lin.as_mut_ptr()), S_OK);
            // Center pixels must be blended (neither pure 0 nor pure 255 in both R and G)
            assert!(lin[20 + 1] > 40 && lin[20 + 2] > 40);

            // 4. FlipRotator (Rotate90 clockwise):
            // (0,0)=Blue, (1,0)=Red
            // (0,1)=White, (1,1)=Green
            let mut rot: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateBitmapFlipRotator_Proxy(fac, &mut rot), S_OK);
            assert_eq!(IWICBitmapFlipRotator_Initialize_Proxy(rot, bmp, WICBitmapTransformRotate90), S_OK);
            let mut rot_px = [0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(rot, std::ptr::null(), 8, 16, rot_px.as_mut_ptr()), S_OK);
            assert_eq!(&rot_px[0..4], &[255, 0, 0, 255]);     // Blue
            assert_eq!(&rot_px[4..8], &[0, 0, 255, 255]);     // Red
            assert_eq!(&rot_px[8..12], &[255, 255, 255, 255]); // White
            assert_eq!(&rot_px[12..16], &[0, 255, 0, 255]);   // Green

            // 5. Clipper (bottom-right 1x1 from 2x2 -> White)
            let mut clip: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateBitmapClipper_Proxy(fac, &mut clip), S_OK);
            let rc = WICRect { X: 1, Y: 1, Width: 1, Height: 1 };
            assert_eq!(IWICBitmapClipper_Initialize_Proxy(clip, bmp, &rc), S_OK);
            let (mut cw, mut ch) = (0u32, 0u32);
            assert_eq!(IWICBitmapSource_GetSize_Proxy(clip, &mut cw, &mut ch), S_OK);
            assert_eq!((cw, ch), (1, 1));
            let mut cpx = [0u8; 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(clip, std::ptr::null(), 4, 4, cpx.as_mut_ptr()), S_OK);
            assert_eq!(cpx, [255, 255, 255, 255]);

            com_call_release(clip);
            com_call_release(rot);
            com_call_release(scaler_lin);
            com_call_release(scaler_fant);
            com_call_release(scaler_nn);
            com_call_release(bmp);
            com_call_release(fac);
        }
    }

    #[test]
    fn bitmap_locking_and_section_backed_bitmap() {
        unsafe {
            let fac = make_factory();
            // Create anonymous pagefile mapping (8 KiB) and fill offset 256 with known pixels
            let hmap = crate::kernel32::file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0x04, // PAGE_READWRITE
                0,
                8192,
                std::ptr::null(),
            );
            assert!(!hmap.is_null());

            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                WICCreateBitmapFromSectionEx(
                    2,
                    2,
                    &GUID_WICPixelFormat32bppBGRA,
                    hmap,
                    8,
                    256,
                    WICSectionAccessLevelReadWrite,
                    &mut bmp
                ),
                S_OK
            );
            assert!(!bmp.is_null());

            // Acquire write lock, verify concurrent lock fails with WINCODEC_ERR_ALREADYLOCKED
            let mut wlock: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmap_Lock_Proxy(bmp, std::ptr::null(), WICBitmapLockWrite, &mut wlock), S_OK);
            let mut rlock_fail: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICBitmap_Lock_Proxy(bmp, std::ptr::null(), WICBitmapLockRead, &mut rlock_fail),
                WINCODEC_ERR_ALREADYLOCKED
            );

            let mut sz = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(IWICBitmapLock_GetDataPointer_STA_Proxy(wlock, &mut sz, &mut ptr), S_OK);
            assert_eq!(sz, 16);
            assert!(!ptr.is_null());
            std::ptr::copy_nonoverlapping([1u8, 2, 3, 4].as_ptr(), ptr, 4);
            com_call_release(wlock);

            // Multiple concurrent read locks succeed
            let mut r1: *mut c_void = std::ptr::null_mut();
            let mut r2: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmap_Lock_Proxy(bmp, std::ptr::null(), WICBitmapLockRead, &mut r1), S_OK);
            assert_eq!(IWICBitmap_Lock_Proxy(bmp, std::ptr::null(), WICBitmapLockRead, &mut r2), S_OK);
            com_call_release(r2);
            com_call_release(r1);

            // Verify written data persists via a second read-only WICCreateBitmapFromSection
            let mut bmp_ro: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                WICCreateBitmapFromSection(2, 2, &GUID_WICPixelFormat32bppBGRA, hmap, 8, 256, &mut bmp_ro),
                S_OK
            );
            let mut out = [0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(bmp_ro, std::ptr::null(), 8, 16, out.as_mut_ptr()), S_OK);
            assert_eq!(&out[0..4], &[1, 2, 3, 4]);

            com_call_release(bmp_ro);
            com_call_release(bmp);
            crate::kernel32::threads::CloseHandle(hmap);
            com_call_release(fac);
        }
    }

    #[test]
    fn component_info_pixel_format_info_palette_and_metadata_maps() {
        unsafe {
            let fac = make_factory();

            // 1. IWICComponentInfo / IWICPixelFormatInfo2
            let mut info: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateComponentInfo_Proxy(fac, &GUID_WICPixelFormat32bppBGRA, &mut info),
                S_OK
            );
            let mut pfi2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(info, &IID_IWICPixelFormatInfo2, &mut pfi2), S_OK);
            let (mut bpp, mut ch, mut transp, mut num) = (0u32, 0u32, FALSE, 0u32);
            assert_eq!(IWICPixelFormatInfo_GetBitsPerPixel_Proxy(pfi2, &mut bpp), S_OK);
            assert_eq!(IWICPixelFormatInfo_GetChannelCount_Proxy(pfi2, &mut ch), S_OK);
            assert_eq!(com_call_slot(pfi2, 16, &mut transp as *mut BOOL as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(pfi2, 17, &mut num as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!((bpp, ch, transp, num), (32, 4, TRUE, WICPixelFormatNumericRepresentationUnsignedInteger));

            let mut mask = [0u8; 4];
            let mut actual = 0u32;
            assert_eq!(
                IWICPixelFormatInfo_GetChannelMask_Proxy(pfi2, 2, 4, mask.as_mut_ptr(), &mut actual),
                S_OK
            );
            assert_eq!(actual, 4);
            assert_eq!(mask, [0x00, 0x00, 0xFF, 0x00]);
            com_call_release(pfi2);
            com_call_release(info);

            // 2. IWICPalette predefined + custom + alpha/gray checks
            let mut pal: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreatePalette_Proxy(fac, &mut pal), S_OK);
            assert_eq!(IWICPalette_InitializePredefined_Proxy(pal, WICBitmapPaletteTypeFixedHalftone216, TRUE), S_OK);
            let (mut cnt, mut has_a) = (0u32, FALSE);
            assert_eq!(IWICPalette_GetColorCount_Proxy(pal, &mut cnt), S_OK);
            assert_eq!(IWICPalette_HasAlpha_Proxy(pal, &mut has_a), S_OK);
            assert_eq!((cnt, has_a), (225, TRUE));
            com_call_release(pal);

            // 3. Metadata GUID <-> short name & schema mapping
            let mut name_buf = [0u16; 32];
            let mut name_len = 0u32;
            assert_eq!(
                WICMapGuidToShortName(&GUID_ContainerFormatPng, 32, name_buf.as_mut_ptr(), &mut name_len),
                S_OK
            );
            assert_eq!(name_len, 4);
            assert_eq!(from_wide(name_buf.as_ptr()), "png");

            let png_w = to_wide_z("PNG");
            let mut mapped_g = Guid::ZERO;
            assert_eq!(WICMapShortNameToGuid(png_w.as_ptr(), &mut mapped_g), S_OK);
            assert_eq!(mapped_g, GUID_ContainerFormatPng);

            let dc_schema = to_wide_z("http://purl.org/dc/elements/1.1/");
            let mut s_len = 0u32;
            assert_eq!(
                WICMapSchemaToName(&GUID_MetadataFormatXMP, dc_schema.as_ptr(), 32, name_buf.as_mut_ptr(), &mut s_len),
                S_OK
            );
            assert_eq!(from_wide(name_buf.as_ptr()), "dc");

            // 4. WICMatchMetadataContent
            let mut exif_bytes = b"Exif\0\0II*\0".to_vec();
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(stream, exif_bytes.as_mut_ptr(), exif_bytes.len() as u32), S_OK);
            let mut meta_fmt = Guid::ZERO;
            assert_eq!(
                WICMatchMetadataContent(&GUID_ContainerFormatJpeg, std::ptr::null(), stream, &mut meta_fmt),
                S_OK
            );
            assert_eq!(meta_fmt, GUID_MetadataFormatApp1);
            assert_eq!(
                WICSerializeMetadataContent(std::ptr::null(), std::ptr::null_mut(), 0, std::ptr::null_mut()),
                E_INVALIDARG
            );

            com_call_release(stream);
            com_call_release(fac);
        }
    }

    #[test]
    fn stream_file_substream_and_error_paths() {
        const GENERIC_READ: u32 = 0x8000_0000;
        unsafe {
            let fac = make_factory();
            // Prepare a valid 2x2 BMP on disk under a temporary mounted directory
            let px: [u8; 16] = [
                10, 20, 30, 255,   40, 50, 60, 255,
                70, 80, 90, 255,  100, 110, 120, 255,
            ];
            let bmp_bytes = codecs::encode_bmp(2, 2, &GUID_WICPixelFormat32bppBGRA, 8, &px, &[], 96.0, 96.0).unwrap();

            let tmp_dir = std::env::temp_dir().join(format!("port_factory_wic_test_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let file_path = tmp_dir.join("sample.bmp");
            std::fs::write(&file_path, &bmp_bytes).unwrap();
            crate::path::add_mount("W:\\WicTest", &tmp_dir);

            let win_path = to_wide_z("W:\\WicTest\\sample.bmp");

            // 1. CreateDecoderFromFilename
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateDecoderFromFilename_Proxy(
                    fac,
                    win_path.as_ptr(),
                    std::ptr::null(),
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnLoad,
                    &mut dec,
                ),
                S_OK
            );
            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut frame), S_OK);
            let mut out = [0u8; 16];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(frame, std::ptr::null(), 8, 16, out.as_mut_ptr()), S_OK);
            assert_eq!(out, px);
            com_call_release(frame);
            com_call_release(dec);

            // 2. IWICStream::InitializeFromFilename + Stat + double-init rejection + write-denied
            let mut fstream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut fstream), S_OK);
            assert_eq!(
                call_slot_n(fstream, 15, &[win_path.as_ptr() as u64, GENERIC_READ as u64]),
                S_OK
            );
            // Re-initializing an already initialized stream returns WINCODEC_ERR_WRONGSTATE
            assert_eq!(
                call_slot_n(fstream, 15, &[win_path.as_ptr() as u64, GENERIC_READ as u64]),
                WINCODEC_ERR_WRONGSTATE
            );
            let mut stg = STATSTG::default();
            assert_eq!(call_slot_n(fstream, 12, &[&mut stg as *mut STATSTG as u64, 1]), S_OK);
            assert_eq!(stg.cbSize, bmp_bytes.len() as u64);
            // Writing to a read-only file stream fails
            let dummy = [1u8, 2, 3, 4];
            let mut written = 0u32;
            assert!(
                call_slot_n(
                    fstream,
                    4,
                    &[dummy.as_ptr() as u64, 4, &mut written as *mut u32 as u64]
                ) < 0
            );

            // 3. Sub-stream region wrapping an embedded BMP at a non-zero offset
            let mut container = vec![0xAAu8; 32];
            container.extend_from_slice(&bmp_bytes);
            container.extend_from_slice(&[0xBBu8; 16]);
            let mut base_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut base_s), S_OK);
            assert_eq!(
                IWICStream_InitializeFromMemory_Proxy(base_s, container.as_mut_ptr(), container.len() as u32),
                S_OK
            );
            let mut sub_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut sub_s), S_OK);
            assert_eq!(
                call_slot_n(sub_s, 17, &[base_s as u64, 32u64, bmp_bytes.len() as u64]),
                S_OK
            );
            let mut sub_dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, sub_s, std::ptr::null(), 1, &mut sub_dec),
                S_OK
            );
            let mut sub_frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(sub_dec, 0, &mut sub_frame), S_OK);
            let mut sub_out = [0u8; 16];
            assert_eq!(
                IWICBitmapSource_CopyPixels_Proxy(sub_frame, std::ptr::null(), 8, 16, sub_out.as_mut_ptr()),
                S_OK
            );
            assert_eq!(sub_out, px);

            // 4. CreateDecoderFromFileHandle via Win32 CreateFileW
            let h_file = crate::kernel32::file::CreateFileW(
                win_path.as_ptr(),
                GENERIC_READ,
                1, // FILE_SHARE_READ
                std::ptr::null_mut(),
                3, // OPEN_EXISTING
                0x80, // FILE_ATTRIBUTE_NORMAL
                std::ptr::null_mut(),
            );
            assert_ne!(h_file, INVALID_HANDLE_VALUE);
            let mut hdec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                call_slot_n(
                    fac,
                    5,
                    &[h_file as usize as u64, 0, 1, &mut hdec as *mut *mut c_void as u64]
                ),
                S_OK
            );
            let mut hcnt = 0u32;
            assert_eq!(IWICBitmapDecoder_GetFrameCount_Proxy(hdec, &mut hcnt), S_OK);
            assert_eq!(hcnt, 1);
            crate::kernel32::threads::CloseHandle(h_file);

            com_call_release(hdec);
            com_call_release(sub_frame);
            com_call_release(sub_dec);
            com_call_release(sub_s);
            com_call_release(base_s);
            com_call_release(fstream);
            com_call_release(fac);

            let _ = std::fs::remove_file(&file_path);
            let _ = std::fs::remove_dir(&tmp_dir);
        }
    }

    #[test]
    fn bmp_bitfields_rle8_and_indexed_decode() {
        // 1. 2x2 8bpp BI_RLE8 BMP with 2-entry palette (index 0 = red, index 1 = blue)
        let mut rle = Vec::new();
        let data_off = 14u32 + 40 + 8;
        let rle_payload: &[u8] = &[
            2, 0,       // row y=1 (bottom): two index-0 pixels
            0, 0,       // EOL
            1, 1, 1, 0, // row y=0 (top): index-1, index-0
            0, 1,       // EOB
        ];
        let file_sz = data_off + rle_payload.len() as u32;
        rle.extend_from_slice(b"BM");
        rle.extend_from_slice(&file_sz.to_le_bytes());
        rle.extend_from_slice(&0u32.to_le_bytes());
        rle.extend_from_slice(&data_off.to_le_bytes());
        // BITMAPINFOHEADER
        rle.extend_from_slice(&40u32.to_le_bytes());
        rle.extend_from_slice(&2i32.to_le_bytes());
        rle.extend_from_slice(&2i32.to_le_bytes());
        rle.extend_from_slice(&1u16.to_le_bytes());
        rle.extend_from_slice(&8u16.to_le_bytes());
        rle.extend_from_slice(&1u32.to_le_bytes()); // BI_RLE8
        rle.extend_from_slice(&(rle_payload.len() as u32).to_le_bytes());
        rle.extend_from_slice(&0i32.to_le_bytes());
        rle.extend_from_slice(&0i32.to_le_bytes());
        rle.extend_from_slice(&2u32.to_le_bytes()); // biClrUsed = 2
        rle.extend_from_slice(&0u32.to_le_bytes());
        // Palette (BGRA quads): entry 0 = Red, entry 1 = Blue
        rle.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        rle.extend_from_slice(rle_payload);

        let dec_rle = codecs::decode_bmp(&rle).expect("decode RLE8 BMP");
        assert_eq!(dec_rle.frames[0].pixel_format, GUID_WICPixelFormat8bppIndexed);
        assert_eq!(dec_rle.frames[0].palette, vec![0xFFFF_0000, 0xFF00_00FF]);
        // Top row (y=0) = [1, 0], bottom row (y=1) = [0, 0]
        assert_eq!(dec_rle.frames[0].pixels[0], 1);
        assert_eq!(dec_rle.frames[0].pixels[1], 0);
        let st = dec_rle.frames[0].stride as usize;
        assert_eq!(dec_rle.frames[0].pixels[st], 0);
        assert_eq!(dec_rle.frames[0].pixels[st + 1], 0);

        // 2. 2x1 16bpp BI_BITFIELDS (RGB565) top-down BMP
        let mut bf = Vec::new();
        let bf_off = 14u32 + 40 + 12;
        let bf_sz = bf_off + 4;
        bf.extend_from_slice(b"BM");
        bf.extend_from_slice(&bf_sz.to_le_bytes());
        bf.extend_from_slice(&0u32.to_le_bytes());
        bf.extend_from_slice(&bf_off.to_le_bytes());
        bf.extend_from_slice(&40u32.to_le_bytes());
        bf.extend_from_slice(&2i32.to_le_bytes());
        bf.extend_from_slice(&(-1i32).to_le_bytes()); // top-down
        bf.extend_from_slice(&1u16.to_le_bytes());
        bf.extend_from_slice(&16u16.to_le_bytes());
        bf.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        bf.extend_from_slice(&4u32.to_le_bytes());
        bf.extend_from_slice(&0i32.to_le_bytes());
        bf.extend_from_slice(&0i32.to_le_bytes());
        bf.extend_from_slice(&0u32.to_le_bytes());
        bf.extend_from_slice(&0u32.to_le_bytes());
        // Masks: R=0xF800, G=0x07E0, B=0x001F
        bf.extend_from_slice(&0xF800u32.to_le_bytes());
        bf.extend_from_slice(&0x07E0u32.to_le_bytes());
        bf.extend_from_slice(&0x001Fu32.to_le_bytes());
        // Pixels: pure red (0xF800), pure green (0x07E0)
        bf.extend_from_slice(&0xF800u16.to_le_bytes());
        bf.extend_from_slice(&0x07E0u16.to_le_bytes());

        let dec_bf = codecs::decode_bmp(&bf).expect("decode BI_BITFIELDS 565 BMP");
        assert_eq!(dec_bf.frames[0].pixel_format, GUID_WICPixelFormat16bppBGR565);
        assert_eq!(u16::from_le_bytes([dec_bf.frames[0].pixels[0], dec_bf.frames[0].pixels[1]]), 0xF800);
        assert_eq!(u16::from_le_bytes([dec_bf.frames[0].pixels[2], dec_bf.frames[0].pixels[3]]), 0x07E0);
    }

    #[test]
    fn png_filters_adam7_and_16bit_decode() {
        // 1. 16-bit RGBA (64bppRGBA) round-trip
        let px64: Vec<u8> = vec![
            0x00, 0xFF,  0x00, 0x80,  0x00, 0x00,  0xFF, 0xFF,
            0x34, 0x12,  0x78, 0x56,  0xBC, 0x9A,  0xF0, 0xDE,
        ];
        let png64 = codecs::encode_png(2, 1, &GUID_WICPixelFormat64bppRGBA, 16, &px64, &[], 96.0, 96.0)
            .expect("encode 16-bit png");
        let dec64 = codecs::decode_png(&png64).expect("decode 16-bit png");
        assert_eq!(dec64.frames[0].pixel_format, GUID_WICPixelFormat64bppRGBA);
        assert_eq!(dec64.frames[0].pixels, px64);

        // 2. Construct a 2x5 8-bit grayscale PNG exercising all 5 PNG filter types (0..=4)
        // Expected rows:
        //   y=0: [10, 20]    filter 0 (None):    raw = [10, 20]
        //   y=1: [30, 50]    filter 1 (Sub):     raw = [30, 20]
        //   y=2: [40, 80]    filter 2 (Up):      raw = [10, 30]
        //   y=3: [60, 120]   filter 3 (Average): raw[0]=60-(40/2)=40, raw[1]=120-((60+80)/2)=50
        //   y=4: [70, 150]   filter 4 (Paeth):   p0=paeth(0,60,0)=60 -> raw[0]=10;
        //                                        p1=paeth(70,120,60)=120 -> raw[1]=30
        let raw_filtered: Vec<u8> = vec![
            0, 10, 20,
            1, 30, 20,
            2, 10, 30,
            3, 40, 50,
            4, 10, 30,
        ];
        let make_custom_png = |w: u32, h: u32, color_type: u8, interlace: u8, scanlines: &[u8]| -> Vec<u8> {
            fn crc32(ct: &[u8; 4], data: &[u8]) -> u32 {
                let mut c = 0xFFFF_FFFFu32;
                for &b in ct.iter().chain(data.iter()) {
                    c ^= b as u32;
                    for _ in 0..8 {
                        c = if (c & 1) != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                    }
                }
                !c
            }
            fn chunk(out: &mut Vec<u8>, ct: &[u8; 4], body: &[u8]) {
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(ct);
                out.extend_from_slice(body);
                out.extend_from_slice(&crc32(ct, body).to_be_bytes());
            }
            let zbuf = codecs::zlib_deflate(scanlines).expect("zlib_deflate");

            let mut out = codecs::PNG_SIGNATURE.to_vec();
            let mut ihdr = [0u8; 13];
            ihdr[0..4].copy_from_slice(&w.to_be_bytes());
            ihdr[4..8].copy_from_slice(&h.to_be_bytes());
            ihdr[8] = 8;
            ihdr[9] = color_type;
            ihdr[12] = interlace;
            chunk(&mut out, b"IHDR", &ihdr);
            chunk(&mut out, b"IDAT", &zbuf);
            chunk(&mut out, b"IEND", &[]);
            out
        };

        let f_png = make_custom_png(2, 5, 0, 0, &raw_filtered);
        let f_dec = codecs::decode_png(&f_png).expect("decode 5-filter PNG");
        assert_eq!(f_dec.frames[0].pixel_format, GUID_WICPixelFormat8bppGray);
        assert_eq!(f_dec.frames[0].pixels, vec![10, 20, 30, 50, 40, 80, 60, 120, 70, 150]);

        // 3. Adam7 interlaced 2x2 8-bit grayscale PNG:
        // For 2x2:
        //   Pass 0 (x=0, y=0): 1x1 -> pixel (0,0) = 11
        //   Pass 1..4: empty
        //   Pass 5 (x=1, y=0..2): 1x2 -> (1,0)=22, (1,1)=44
        //   Pass 6 (x=0..2, y=1): 2x1 -> (0,1)=33, (1,1)=44 (wait: pass 5 covers x=1,y=0 and x=1,y=1?
        //     Let's verify Adam7 starts:
        //     Pass 0: x0=0,dx=8,y0=0,dy=8 -> (0,0) [1x1]
        //     Pass 1: x0=4,dx=8,y0=0,dy=8 -> empty
        //     Pass 2: x0=0,dx=4,y0=4,dy=8 -> empty
        //     Pass 3: x0=2,dx=4,y0=0,dy=4 -> empty
        //     Pass 4: x0=0,dx=2,y0=2,dy=4 -> empty
        //     Pass 5: x0=1,dx=2,y0=0,dy=2 -> (1,0) [1x1]
        //     Pass 6: x0=0,dx=1,y0=1,dy=2 -> (0,1),(1,1) [2x1]
        let adam7_raw: Vec<u8> = vec![
            0, 11,      // pass 0: (0,0)
            0, 22,      // pass 5: (1,0)
            0, 33, 44,  // pass 6: (0,1), (1,1)
        ];
        let a_png = make_custom_png(2, 2, 0, 1, &adam7_raw);
        let a_dec = codecs::decode_png(&a_png).expect("decode Adam7 PNG");
        assert_eq!(a_dec.frames[0].pixels, vec![11, 22, 33, 44]);
    }

    #[test]
    fn dds_bc3_bc4_bc5_and_dx10_decode() {
        // Helper to build a DX10 DDS header
        let build_dx10_dds = |w: u32, h: u32, dxgi_fmt: u32, payload: &[u8]| -> Vec<u8> {
            let mut dds = Vec::new();
            dds.extend_from_slice(b"DDS ");
            let mut hdr = [0u8; 124];
            hdr[0..4].copy_from_slice(&124u32.to_le_bytes());
            hdr[4..8].copy_from_slice(&0x0000_1007u32.to_le_bytes());
            hdr[8..12].copy_from_slice(&h.to_le_bytes());
            hdr[12..16].copy_from_slice(&w.to_le_bytes());
            hdr[24..28].copy_from_slice(&1u32.to_le_bytes());
            hdr[72..76].copy_from_slice(&32u32.to_le_bytes());
            hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes());
            hdr[80..84].copy_from_slice(b"DX10");
            dds.extend_from_slice(&hdr);
            // DDS_HEADER_DXT10 (20 bytes)
            dds.extend_from_slice(&dxgi_fmt.to_le_bytes());
            dds.extend_from_slice(&3u32.to_le_bytes()); // D3D10_RESOURCE_DIMENSION_TEXTURE2D
            dds.extend_from_slice(&0u32.to_le_bytes()); // miscFlag
            dds.extend_from_slice(&1u32.to_le_bytes()); // arraySize
            dds.extend_from_slice(&0u32.to_le_bytes()); // miscFlags2
            dds.extend_from_slice(payload);
            dds
        };

        // 1. DX10 R8G8B8A8_UNORM (DXGI_FORMAT = 28) 2x1
        let rgba_raw = [10u8, 20, 30, 255, 200, 150, 100, 128];
        let dds_rgba = build_dx10_dds(2, 1, 28, &rgba_raw);
        let dec_rgba = codecs::decode_dds(&dds_rgba).expect("decode DX10 RGBA8");
        assert_eq!(dec_rgba.frames[0].pixel_format, GUID_WICPixelFormat32bppRGBA);
        assert_eq!(dec_rgba.frames[0].pixels, rgba_raw);

        // 2. DX10 BC3_UNORM (DXGI_FORMAT = 77) 4x4:
        // Alpha block: a0=200, a1=100, indices=0 -> all pixels alpha=200
        // Color block: c0=pure green (0x07E0), c1=0, indices=0 -> all pixels green
        let bc3_blk: [u8; 16] = [
            200, 100, 0, 0, 0, 0, 0, 0,
            0xE0, 0x07, 0x00, 0x00, 0, 0, 0, 0,
        ];
        let dds_bc3 = build_dx10_dds(4, 4, 77, &bc3_blk);
        let dec_bc3 = codecs::decode_dds(&dds_bc3).expect("decode DX10 BC3");
        assert_eq!(&dec_bc3.frames[0].pixels[0..4], &[0, 255, 0, 200]);

        // 3. DX10 BC4_UNORM (DXGI_FORMAT = 80) 4x4: r0=180, r1=60, indices=0 -> R=G=B=180, A=255
        let bc4_blk: [u8; 8] = [180, 60, 0, 0, 0, 0, 0, 0];
        let dds_bc4 = build_dx10_dds(4, 4, 80, &bc4_blk);
        let dec_bc4 = codecs::decode_dds(&dds_bc4).expect("decode DX10 BC4");
        assert_eq!(&dec_bc4.frames[0].pixels[0..4], &[180, 180, 180, 255]);

        // 4. DX10 BC5_UNORM (DXGI_FORMAT = 83) 4x4: red=220, green=110 -> BGRA = (0, 110, 220, 255)
        let bc5_blk: [u8; 16] = [
            220, 0, 0, 0, 0, 0, 0, 0,
            110, 0, 0, 0, 0, 0, 0, 0,
        ];
        let dds_bc5 = build_dx10_dds(4, 4, 83, &bc5_blk);
        let dec_bc5 = codecs::decode_dds(&dds_bc5).expect("decode DX10 BC5");
        assert_eq!(&dec_bc5.frames[0].pixels[0..4], &[0, 110, 220, 255]);
    }

    #[test]
    fn factory_bitmap_sources_gdi_hbitmap_and_enumerator() {
        unsafe {
            let fac = make_factory();

            // 1. CreateBitmap + CreateBitmapFromSource + CreateBitmapFromSourceRect
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmap_Proxy(fac, 4, 4, &GUID_WICPixelFormat32bppBGRA, 2, &mut bmp),
                S_OK
            );
            let mut lock: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmap_Lock_Proxy(bmp, std::ptr::null(), WICBitmapLockWrite, &mut lock), S_OK);
            let mut sz = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(IWICBitmapLock_GetDataPointer_STA_Proxy(lock, &mut sz, &mut ptr), S_OK);
            assert_eq!(sz, 64);
            // Fill pixel (2, 1) with (B=11, G=22, R=33, A=255)
            let off = (1 * 4 + 2) * 4;
            std::ptr::copy_nonoverlapping([11u8, 22, 33, 255].as_ptr(), ptr.add(off), 4);
            com_call_release(lock);

            let mut clone_bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                call_slot_n(fac, 18, &[bmp as u64, 2, &mut clone_bmp as *mut *mut c_void as u64]),
                S_OK
            );
            let mut rect_bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                call_slot_n(
                    fac,
                    19,
                    &[clone_bmp as u64, 2, 1, 1, 1, &mut rect_bmp as *mut *mut c_void as u64]
                ),
                S_OK
            );
            let mut px = [0u8; 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(rect_bmp, std::ptr::null(), 4, 4, px.as_mut_ptr()), S_OK);
            assert_eq!(px, [11, 22, 33, 255]);

            // 2. CreateBitmapFromHBITMAP backed by a real GDI DIB section
            let mut bmi = [0u8; 40];
            bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
            bmi[4..8].copy_from_slice(&2i32.to_le_bytes());
            bmi[8..12].copy_from_slice(&(-2i32).to_le_bytes()); // top-down 2x2
            bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
            bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
            let mut dib_bits: *mut c_void = std::ptr::null_mut();
            let hbm = crate::misc::gdi32::CreateDIBSection(
                0,
                bmi.as_ptr(),
                0,
                &mut dib_bits,
                std::ptr::null_mut(),
                0,
            );
            assert_ne!(hbm, 0);
            assert!(!dib_bits.is_null());
            let dib_px: [u8; 16] = [
                5, 10, 15, 255,   25, 30, 35, 255,
                45, 50, 55, 255,  65, 70, 75, 255,
            ];
            std::ptr::copy_nonoverlapping(dib_px.as_ptr(), dib_bits as *mut u8, 16);

            let mut gdi_wic_bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                call_slot_n(
                    fac,
                    21,
                    &[hbm as u64, 0, WICBitmapUseAlpha as u64, &mut gdi_wic_bmp as *mut *mut c_void as u64]
                ),
                S_OK
            );
            let mut gdi_out = [0u8; 16];
            assert_eq!(
                IWICBitmapSource_CopyPixels_Proxy(gdi_wic_bmp, std::ptr::null(), 8, 16, gdi_out.as_mut_ptr()),
                S_OK
            );
            assert_eq!(gdi_out, dib_px);
            crate::misc::gdi32::DeleteObject(hbm);

            // 3. CreateColorContext, CreateColorTransformer, CreateComponentInfo (decoder/encoder/converter) & Enumerator
            let mut cc: *mut c_void = std::ptr::null_mut();
            assert_eq!(call_slot_n(fac, 15, &[&mut cc as *mut *mut c_void as u64]), S_OK);
            assert_eq!(call_slot_n(cc, 5, &[1u64]), S_OK); // InitializeFromExifColorSpace(sRGB=1)
            let mut ct: *mut c_void = std::ptr::null_mut();
            assert_eq!(call_slot_n(fac, 16, &[&mut ct as *mut *mut c_void as u64]), S_OK);
            assert_eq!(
                call_slot_n(
                    ct,
                    8,
                    &[rect_bmp as u64, cc as u64, cc as u64, &GUID_WICPixelFormat32bppRGBA as *const Guid as u64]
                ),
                S_OK
            );
            let mut ct_px = [0u8; 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(ct, std::ptr::null(), 4, 4, ct_px.as_mut_ptr()), S_OK);
            assert_eq!(ct_px, [33, 22, 11, 255]);

            // Decoder info & encoder info
            let mut dec_info: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateComponentInfo_Proxy(fac, &CLSID_WICPngDecoder, &mut dec_info), S_OK);
            let mut dec_i: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dec_info, &IID_IWICBitmapDecoderInfo, &mut dec_i), S_OK);
            let mut mime = [0u16; 32];
            let mut mime_len = 0u32;
            assert_eq!(
                IWICBitmapCodecInfo_GetMimeTypes_Proxy(dec_i, 32, mime.as_mut_ptr(), &mut mime_len),
                S_OK
            );
            assert_eq!(from_wide(mime.as_ptr()), "image/png");

            let mut enum_unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                call_slot_n(fac, 23, &[WICDecoder as u64, 0, &mut enum_unk as *mut *mut c_void as u64]),
                S_OK
            );
            let mut items = [std::ptr::null_mut::<c_void>(); 16];
            let mut fetched = 0u32;
            assert_eq!(
                call_slot_n(
                    enum_unk,
                    3,
                    &[16, items.as_mut_ptr() as u64, &mut fetched as *mut u32 as u64]
                ),
                S_FALSE
            );
            assert!(fetched >= 4);
            for item in &items[..fetched as usize] {
                com_call_release(*item);
            }

            com_call_release(enum_unk);
            com_call_release(dec_i);
            com_call_release(dec_info);
            com_call_release(ct);
            com_call_release(cc);
            com_call_release(gdi_wic_bmp);
            com_call_release(rect_bmp);
            com_call_release(clone_bmp);
            com_call_release(bmp);
            com_call_release(fac);
        }
    }

    #[test]
    fn error_paths_null_args_and_float_bridge_proxies() {
        unsafe {
            // 1. Null / invalid argument checks on top-level exports
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory as *const Guid as *const u8, std::ptr::null_mut()),
                E_INVALIDARG
            );
            let mut pv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&Guid::ZERO as *const Guid as *const u8, &IID_IClassFactory as *const Guid as *const u8, &mut pv),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(WICConvertBitmapSource(std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(
                WICCreateBitmapFromSectionEx(0, 0, std::ptr::null(), std::ptr::null_mut(), 0, 0, 0, std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(WICMapGuidToShortName(std::ptr::null(), 0, std::ptr::null_mut(), std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WICMapShortNameToGuid(std::ptr::null(), std::ptr::null_mut()), E_INVALIDARG);
            let unknown_w = to_wide_z("definitely_not_a_wic_name");
            let mut out_g = Guid::ZERO;
            assert_eq!(WICMapShortNameToGuid(unknown_w.as_ptr(), &mut out_g), WINCODEC_ERR_PROPERTYNOTFOUND);
            assert_eq!(
                WICMapSchemaToName(std::ptr::null(), std::ptr::null(), 0, std::ptr::null_mut(), std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WICMatchMetadataContent(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()),
                E_INVALIDARG
            );

            // 2. Verify EXTRA_EXPORTS contains all 3 float-bridged proxies and call them via call_guest8_xmm
            let find_extra = |name: &str| -> usize {
                EXTRA_EXPORTS
                    .iter()
                    .find(|e| e.name == name)
                    .map(|e| e.ptr.0 as usize)
                    .expect(name)
            };
            let set_res_bmp_fn = find_extra("IWICBitmap_SetResolution_Proxy");
            let set_res_fe_fn = find_extra("IWICBitmapFrameEncode_SetResolution_Proxy");
            let conv_init_fn = find_extra("IWICFormatConverter_Initialize_Proxy");

            let fac = make_factory();
            let px: [u8; 4] = [0, 128, 255, 255];
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                IWICImagingFactory_CreateBitmapFromMemory_Proxy(
                    fac, 1, 1, &GUID_WICPixelFormat32bppBGRA, 4, 4, px.as_ptr(), &mut bmp
                ),
                S_OK
            );

            // Call IWICBitmap_SetResolution_Proxy(bmp, 300.0, 150.0) through Win64 XMM bridge
            let hr = crate::call_guest8_xmm(
                set_res_bmp_fn,
                bmp as u64,
                300.0f64.to_bits(),
                150.0f64.to_bits(),
                0, 0, 0, 0, 0,
                [0, 300.0f64.to_bits() as u128, 150.0f64.to_bits() as u128, 0],
            ).0 as HRESULT;
            assert_eq!(hr, S_OK);
            let (mut dx, mut dy) = (0.0f64, 0.0f64);
            assert_eq!(IWICBitmapSource_GetResolution_Proxy(bmp, &mut dx, &mut dy), S_OK);
            assert!((dx - 300.0).abs() < 1e-6 && (dy - 150.0).abs() < 1e-6);

            // Call IWICFormatConverter_Initialize_Proxy(conv, bmp, &RGBA, 0, null, 0.5, 0) through Win64 XMM bridge
            let mut conv: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateFormatConverter_Proxy(fac, &mut conv), S_OK);
            let hr2 = crate::call_guest8_xmm(
                conv_init_fn,
                conv as u64,
                bmp as u64,
                &GUID_WICPixelFormat32bppRGBA as *const Guid as u64,
                0,
                0,
                0.5f64.to_bits(),
                0,
                0,
                [0; 4],
            ).0 as HRESULT;
            assert_eq!(hr2, S_OK);
            let mut rgba = [0u8; 4];
            assert_eq!(IWICBitmapSource_CopyPixels_Proxy(conv, std::ptr::null(), 4, 4, rgba.as_mut_ptr()), S_OK);
            assert_eq!(rgba, [255, 128, 0, 255]);

            // Call IWICBitmapFrameEncode_SetResolution_Proxy through Win64 XMM bridge
            let mut enc_buf = vec![0u8; 512];
            let mut s: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut s), S_OK);
            assert_eq!(IWICStream_InitializeFromMemory_Proxy(s, enc_buf.as_mut_ptr(), 512), S_OK);
            let mut enc: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateEncoder_Proxy(fac, &GUID_ContainerFormatPng, std::ptr::null(), &mut enc), S_OK);
            assert_eq!(IWICBitmapEncoder_Initialize_Proxy(enc, s, 2), S_OK);
            let mut fe: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapEncoder_CreateNewFrame_Proxy(enc, &mut fe, std::ptr::null_mut()), S_OK);
            assert_eq!(IWICBitmapFrameEncode_Initialize_Proxy(fe, std::ptr::null_mut()), S_OK);
            let hr3 = crate::call_guest8_xmm(
                set_res_fe_fn,
                fe as u64,
                200.0f64.to_bits(),
                200.0f64.to_bits(),
                0, 0, 0, 0, 0,
                [0, 200.0f64.to_bits() as u128, 200.0f64.to_bits() as u128, 0],
            ).0 as HRESULT;
            assert_eq!(hr3, S_OK);

            com_call_release(fe);
            com_call_release(enc);
            com_call_release(s);
            com_call_release(conv);
            com_call_release(bmp);
            com_call_release(fac);
        }
    }

    #[test]
    fn subbyte_copy_pixels_and_unaligned_utf16_outputs() {
        unsafe {
            // 1. bpp=1, src_width=8, src_stride=1, rc={X:1, Y:0, W:7, H:1}
            // Source byte 0b0101_0111 -> bits [1..8) = 1010111 -> shifted left by 1 = 0b1010_1110.
            let src1 = [0b0101_0111u8];
            let mut dst1 = [0xFFu8; 1];
            let rc1 = WICRect { X: 1, Y: 0, Width: 7, Height: 1 };
            assert_eq!(copy_pixels(1, src1.as_ptr(), 8, 1, 1, &rc1, 1, 1, dst1.as_mut_ptr()), S_OK);
            assert_eq!(dst1[0], 0b1010_1110);

            // 2. bpp=1, src_width=16, src_stride=2, rc={X:7, Y:0, W:2, H:1}
            // Bit 7 (LSB of src[0]) = 1, Bit 8 (MSB of src[1]) = 1 -> top 2 bits of dst = 0b1100_0000.
            let src2 = [0b0000_0001u8, 0b1000_0000u8];
            let mut dst2 = [0u8; 1];
            let rc2 = WICRect { X: 7, Y: 0, Width: 2, Height: 1 };
            assert_eq!(copy_pixels(1, src2.as_ptr(), 16, 1, 2, &rc2, 1, 1, dst2.as_mut_ptr()), S_OK);
            assert_eq!(dst2[0], 0b1100_0000);

            // 3. bpp=4, src_width=4, src_stride=2, rc={X:1, Y:0, W:3, H:1} (no OOB read on src[2])
            let src4 = [0x12u8, 0x34u8];
            let mut dst4 = [0xFFu8; 2];
            let rc4 = WICRect { X: 1, Y: 0, Width: 3, Height: 1 };
            assert_eq!(copy_pixels(4, src4.as_ptr(), 4, 1, 2, &rc4, 2, 2, dst4.as_mut_ptr()), S_OK);
            assert_eq!(dst4, [0x23u8, 0x40u8]);

            // 4. Odd-aligned *mut u16 buffers in write_wic_string, WICMapGuidToShortName, WICMapSchemaToName
            let mut raw_buf = [0u8; 64];
            let odd_u16 = raw_buf.as_mut_ptr().add(1) as *mut u16;
            let mut actual = 0u32;
            assert_eq!(write_wic_string("hello", 16, odd_u16, &mut actual), S_OK);
            assert_eq!(actual, 6);
            assert_eq!(from_wide(odd_u16), "hello");

            // Insufficient buffer on WICMapGuidToShortName must write full_len to *pcch_actual!
            let mut short_actual = 0u32;
            assert_eq!(
                WICMapGuidToShortName(&GUID_ContainerFormatPng, 2, odd_u16, &mut short_actual),
                hresult_from_win32(crate::types::err::ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(short_actual, 4); // "png\0"
            assert_eq!(
                WICMapGuidToShortName(&GUID_ContainerFormatPng, 8, odd_u16, &mut short_actual),
                S_OK
            );
            assert_eq!(short_actual, 4);
            assert_eq!(from_wide(odd_u16), "png");

            // Insufficient buffer on WICMapSchemaToName must write full_len to *pcch_actual!
            let dc_schema = to_wide_z("http://purl.org/dc/elements/1.1/");
            let mut schema_actual = 0u32;
            assert_eq!(
                WICMapSchemaToName(&GUID_MetadataFormatXMP, dc_schema.as_ptr(), 2, odd_u16, &mut schema_actual),
                hresult_from_win32(crate::types::err::ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(schema_actual, 3); // "dc\0"
            assert_eq!(
                WICMapSchemaToName(&GUID_MetadataFormatXMP, dc_schema.as_ptr(), 8, odd_u16, &mut schema_actual),
                S_OK
            );
            assert_eq!(schema_actual, 3);
            assert_eq!(from_wide(odd_u16), "dc");
        }
    }

    #[test]
    fn color_contexts_inplace_init_and_profile_bytes_insufficient_buffer() {
        unsafe {
            // Build a 1x1 PNG containing a valid compressed iCCP chunk.
            let icc_payload = b"TEST_ICC_PROFILE_BYTES";
            let z_icc = codecs::zlib_deflate(icc_payload).unwrap();
            let mut iccp_body = b"TestProf\0\0".to_vec();
            iccp_body.extend_from_slice(&z_icc);

            let base_png = codecs::encode_png(
                1, 1, &GUID_WICPixelFormat32bppBGRA, 4, &[10, 20, 30, 255], &[], 96.0, 96.0
            ).unwrap();
            // Splice iCCP chunk right after IHDR (offset 8 + 25 = 33).
            let mut png_with_icc = Vec::new();
            png_with_icc.extend_from_slice(&base_png[..33]);
            png_with_icc.extend_from_slice(&(iccp_body.len() as u32).to_be_bytes());
            png_with_icc.extend_from_slice(b"iCCP");
            png_with_icc.extend_from_slice(&iccp_body);
            // CRC32 placeholder (decoder accepts chunk payload)
            png_with_icc.extend_from_slice(&0u32.to_be_bytes());
            png_with_icc.extend_from_slice(&base_png[33..]);

            let fac = make_factory();
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut stream), S_OK);
            assert_eq!(
                IWICStream_InitializeFromMemory_Proxy(stream, png_with_icc.as_mut_ptr(), png_with_icc.len() as u32),
                S_OK
            );
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateDecoderFromStream_Proxy(fac, stream, std::ptr::null(), 1, &mut dec), S_OK);
            let mut frame: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICBitmapDecoder_GetFrame_Proxy(dec, 0, &mut frame), S_OK);

            // 1. Query count with null array
            let mut actual = 0u32;
            assert_eq!(
                IWICBitmapFrameDecode_GetColorContexts_Proxy(frame, 0, std::ptr::null_mut(), &mut actual),
                S_OK
            );
            assert_eq!(actual, 1);

            // 2. Non-null array with cCount < actual returns WINCODEC_ERR_INSUFFICIENTBUFFER
            let mut cc: *mut c_void = std::ptr::null_mut();
            assert_eq!(call_slot_n(fac, 15, &[&mut cc as *mut *mut c_void as u64]), S_OK);
            let mut arr = [cc];
            actual = 0;
            assert_eq!(
                IWICBitmapFrameDecode_GetColorContexts_Proxy(frame, 0, arr.as_mut_ptr(), &mut actual),
                WINCODEC_ERR_INSUFFICIENTBUFFER
            );
            assert_eq!(actual, 1);

            // 3. Null element in array returns E_INVALIDARG
            let mut null_arr = [std::ptr::null_mut::<c_void>()];
            assert_eq!(
                IWICBitmapFrameDecode_GetColorContexts_Proxy(frame, 1, null_arr.as_mut_ptr(), &mut actual),
                E_INVALIDARG
            );

            // 4. Valid pre-created IWICColorContext is initialized IN PLACE (pointer unchanged!)
            let orig_cc = cc;
            assert_eq!(
                IWICBitmapFrameDecode_GetColorContexts_Proxy(frame, 1, arr.as_mut_ptr(), &mut actual),
                S_OK
            );
            assert_eq!(actual, 1);
            assert_eq!(arr[0], orig_cc);

            // 5. Verify profile type & GetProfileBytes insufficient buffer contract
            let mut ctype = 0u32;
            assert_eq!(call_slot_n(cc, 6, &[&mut ctype as *mut u32 as u64]), S_OK);
            assert_eq!(ctype, WICColorContextProfile);

            let mut small = [0u8; 4];
            let mut pcb = 0u32;
            assert_eq!(
                call_slot_n(cc, 7, &[4, small.as_mut_ptr() as u64, &mut pcb as *mut u32 as u64]),
                WINCODEC_ERR_INSUFFICIENTBUFFER
            );
            assert_eq!(pcb, icc_payload.len() as u32);

            let mut pcb_q = 0u32;
            assert_eq!(
                call_slot_n(cc, 7, &[0, 0, &mut pcb_q as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(pcb_q, icc_payload.len() as u32);

            let mut full = vec![0u8; icc_payload.len()];
            assert_eq!(
                call_slot_n(cc, 7, &[full.len() as u64, full.as_mut_ptr() as u64, &mut pcb as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(full.as_slice(), icc_payload);

            com_call_release(cc);
            com_call_release(frame);
            com_call_release(dec);
            com_call_release(stream);
            com_call_release(fac);
        }
    }

    #[test]
    fn malformed_png_truncated_zlib_huge_dims_and_null_secondary_com() {
        unsafe {
            // 1. Truncated zlib stream inside PNG fails cleanly with WINCODEC_ERR_BADSTREAMDATA
            let valid_png = codecs::encode_png(
                4, 4, &GUID_WICPixelFormat32bppBGRA, 16, &vec![42u8; 64], &[], 96.0, 96.0
            ).unwrap();
            // Find IDAT and truncate its payload to 2 bytes (valid zlib header, missing body)
            let idat_pos = valid_png.windows(4).position(|w| w == b"IDAT").unwrap();
            let mut trunc_png = Vec::new();
            trunc_png.extend_from_slice(&valid_png[..idat_pos - 4]);
            trunc_png.extend_from_slice(&2u32.to_be_bytes());
            trunc_png.extend_from_slice(b"IDAT");
            trunc_png.extend_from_slice(&valid_png[idat_pos + 4..idat_pos + 6]);
            trunc_png.extend_from_slice(&0u32.to_be_bytes());
            trunc_png.extend_from_slice(&0u32.to_be_bytes());
            trunc_png.extend_from_slice(b"IEND");
            trunc_png.extend_from_slice(&0u32.to_be_bytes());
            assert_eq!(codecs::decode_png(&trunc_png).err(), Some(WINCODEC_ERR_BADSTREAMDATA));

            // 2. Malformed 32768x32768 16-bit RGBA PNG (would be 8 GiB) rejected immediately before inflating
            let mut huge_png = codecs::PNG_SIGNATURE.to_vec();
            let mut ihdr = [0u8; 13];
            ihdr[0..4].copy_from_slice(&32768u32.to_be_bytes());
            ihdr[4..8].copy_from_slice(&32768u32.to_be_bytes());
            ihdr[8] = 16;
            ihdr[9] = 6; // RGBA 16-bit
            huge_png.extend_from_slice(&13u32.to_be_bytes());
            huge_png.extend_from_slice(b"IHDR");
            huge_png.extend_from_slice(&ihdr);
            huge_png.extend_from_slice(&0u32.to_be_bytes());
            let z_tiny = codecs::zlib_deflate(&[0u8; 4]).unwrap();
            huge_png.extend_from_slice(&(z_tiny.len() as u32).to_be_bytes());
            huge_png.extend_from_slice(b"IDAT");
            huge_png.extend_from_slice(&z_tiny);
            huge_png.extend_from_slice(&0u32.to_be_bytes());
            huge_png.extend_from_slice(&0u32.to_be_bytes());
            huge_png.extend_from_slice(b"IEND");
            huge_png.extend_from_slice(&0u32.to_be_bytes());
            assert_eq!(codecs::decode_png(&huge_png).err(), Some(WINCODEC_ERR_IMAGESIZEOUTOFRANGE));

            // 3. DualObj::from_secondary null pointer guard via secondary IWICComponentFactory vtable
            let fac = make_factory();
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IWICComponentFactory, &mut cf), S_OK);
            let cf_vtbl = std::ptr::read_unaligned(cf as *const *const usize);
            let cf_qi_fn = std::ptr::read_unaligned(cf_vtbl.add(0));
            let cf_addref_fn = std::ptr::read_unaligned(cf_vtbl.add(1));
            let cf_release_fn = std::ptr::read_unaligned(cf_vtbl.add(2));
            let mut out_pv: *mut c_void = std::ptr::null_mut();
            let hr_null = crate::call_guest8(
                cf_qi_fn,
                0,
                &IID_IUnknown as *const Guid as u64,
                &mut out_pv as *mut *mut c_void as u64,
                0, 0, 0, 0, 0,
            ) as HRESULT;
            assert_eq!(hr_null, E_INVALIDARG);
            assert_eq!(crate::call_guest8(cf_addref_fn, 0, 0, 0, 0, 0, 0, 0, 0) as u32, 0);
            assert_eq!(crate::call_guest8(cf_release_fn, 0, 0, 0, 0, 0, 0, 0, 0) as u32, 0);

            // 4. Chunked file stream Read with huge cb on a 12-byte file & double sub-stream init rejection
            let tmp_dir = std::env::temp_dir().join(format!("port_factory_wic_chunk_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let fpath = tmp_dir.join("tiny.bin");
            std::fs::write(&fpath, b"HelloWicTest").unwrap();
            crate::path::add_mount("W:\\WicChunk", &tmp_dir);
            let win_p = to_wide_z("W:\\WicChunk\\tiny.bin");

            let mut fs: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut fs), S_OK);
            assert_eq!(call_slot_n(fs, 15, &[win_p.as_ptr() as u64, 0x8000_0000u64]), S_OK);
            let mut small_out = [0u8; 32];
            let mut got = 0u32;
            // Request 16 MiB from a 12-byte file — chunked read stops at 12 bytes without allocating 16 MiB.
            assert_eq!(
                call_slot_n(fs, 3, &[small_out.as_mut_ptr() as u64, 16_000_000, &mut got as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(got, 12);
            assert_eq!(&small_out[..12], b"HelloWicTest");

            // Double InitializeFromIStreamRegion returns WINCODEC_ERR_WRONGSTATE cleanly
            let mut sub: *mut c_void = std::ptr::null_mut();
            assert_eq!(IWICImagingFactory_CreateStream_Proxy(fac, &mut sub), S_OK);
            assert_eq!(call_slot_n(sub, 17, &[fs as u64, 0, 12]), S_OK);
            assert_eq!(call_slot_n(sub, 17, &[fs as u64, 0, 12]), WINCODEC_ERR_WRONGSTATE);

            com_call_release(sub);
            com_call_release(fs);
            com_call_release(cf);
            com_call_release(fac);
            let _ = std::fs::remove_file(&fpath);
            let _ = std::fs::remove_dir(&tmp_dir);
        }
    }
}
