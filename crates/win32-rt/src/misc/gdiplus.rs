//! `gdiplus.dll`: Windows GDI+ flat C API backed by `gdi32` bitmaps and Apple
//! CoreGraphics + ImageIO codecs (macOS and iOS).
//!
//! Implements lifecycle (`GdiplusStartup` / `GdiplusShutdown` / notification hooks),
//! bitmap creation from `HBITMAP` and caller-owned or GDI+-owned `scan0` buffers
//! (including negative bottom-up strides and live external pixel views), codec
//! enumeration (`GdipGetImageEncoders*` / `GdipGetImageDecoders*` with standard
//! Windows CLSIDs and self-contained flat `ImageCodecInfo` packing), and real
//! PNG / JPEG (with `EncoderQuality`) / BMP / GIF / TIFF file save and load via
//! Apple ImageIO.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::types::{BOOL, LPCWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "GdipCreateMatrix2",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_matrix2_impl)),
    },
    crate::Export {
        name: "GdipSetMatrixElements",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_matrix_elements_impl)),
    },
    crate::Export {
        name: "GdipTranslateMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_matrix_impl)),
    },
    crate::Export {
        name: "GdipScaleMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_matrix_impl)),
    },
    crate::Export {
        name: "GdipRotateMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_matrix_impl)),
    },
    crate::Export {
        name: "GdipShearMatrix",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_shear_matrix_impl)),
    },
    crate::Export {
        name: "GdipBitmapSetResolution",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_bitmap_set_resolution_impl)),
    },
    crate::Export {
        name: "GdipCloneBitmapArea",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_clone_bitmap_area_impl)),
    },
    crate::Export {
        name: "GdipTranslateWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_translate_world_transform_impl)),
    },
    crate::Export {
        name: "GdipScaleWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_scale_world_transform_impl)),
    },
    crate::Export {
        name: "GdipRotateWorldTransform",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_rotate_world_transform_impl)),
    },
    crate::Export {
        name: "GdipCreatePen1",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_create_pen1_impl)),
    },
    crate::Export {
        name: "GdipSetPenWidth",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_set_pen_width_impl)),
    },
    crate::Export {
        name: "GdipFillRectangle",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_fill_rectangle_impl)),
    },
    crate::Export {
        name: "GdipDrawLine",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_line_impl)),
    },
    crate::Export {
        name: "GdipDrawImage",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_impl)),
    },
    crate::Export {
        name: "GdipDrawImageRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_rect_impl)),
    },
    crate::Export {
        name: "GdipDrawImageRectRect",
        ptr: crate::Ptr(crate::bridge_entry!(gdip_draw_image_rect_rect_impl)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// GDI+ Status Codes & Geometry/Imaging ABI Types (gdiplustypes.h / gdiplusimaging.h)
// ============================================================================

pub type GpStatus = u32;

const STATUS_OK: GpStatus = 0;
const STATUS_GENERIC_ERROR: GpStatus = 1;
const STATUS_INVALID_PARAMETER: GpStatus = 2;
const STATUS_OUT_OF_MEMORY: GpStatus = 3;
const STATUS_INSUFFICIENT_BUFFER: GpStatus = 5;
const STATUS_NOT_IMPLEMENTED: GpStatus = 6;
const STATUS_WRONG_STATE: GpStatus = 8;
const STATUS_FILE_NOT_FOUND: GpStatus = 10;
const STATUS_ACCESS_DENIED: GpStatus = 12;
const STATUS_UNKNOWN_IMAGE_FORMAT: GpStatus = 13;
const STATUS_UNSUPPORTED_GDIPLUS_VERSION: GpStatus = 17;
const STATUS_GDIPLUS_NOT_INITIALIZED: GpStatus = 18;

const MATRIX_ORDER_PREPEND: u32 = 0;
const MATRIX_ORDER_APPEND: u32 = 1;

const IMAGE_LOCK_MODE_READ: u32 = 0x0001;
const IMAGE_LOCK_MODE_WRITE: u32 = 0x0002;
const IMAGE_LOCK_MODE_USER_INPUT_BUF: u32 = 0x0004;

const IMAGE_TYPE_BITMAP: u32 = 1;
const UNIT_PIXEL: u32 = 2;

const IMAGE_FLAGS_HAS_ALPHA: u32 = 0x0002;
const IMAGE_FLAGS_COLOR_SPACE_RGB: u32 = 0x0010;

const INTERPOLATION_MODE_NEAREST_NEIGHBOR: i32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpPointF {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpPoint {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpRectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Win64 `BitmapData` layout (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BitmapData {
    pub width: u32,
    pub height: u32,
    pub stride: i32,
    pub pixel_format: PixelFormat,
    pub scan0: *mut u8,
    pub reserved: usize,
}

const _: () = assert!(std::mem::size_of::<BitmapData>() == 32);

// ============================================================================
// GDI+ PixelFormat Constants (gdipluspixelformats.h)
// ============================================================================

pub type PixelFormat = i32;

const PIXEL_FORMAT_DONT_CARE: PixelFormat = 0;
const PIXEL_FORMAT_1BPP_INDEXED: PixelFormat = 0x0003_0101;
const PIXEL_FORMAT_8BPP_INDEXED: PixelFormat = 0x0003_0803;
const PIXEL_FORMAT_16BPP_RGB555: PixelFormat = 0x0002_1005;
const PIXEL_FORMAT_16BPP_RGB565: PixelFormat = 0x0002_1006;
const PIXEL_FORMAT_16BPP_ARGB1555: PixelFormat = 0x0006_1007;
const PIXEL_FORMAT_24BPP_RGB: PixelFormat = 0x0002_1808;
const PIXEL_FORMAT_32BPP_RGB: PixelFormat = 0x0002_2009;
const PIXEL_FORMAT_32BPP_ARGB: PixelFormat = 0x0026_200A;
const PIXEL_FORMAT_32BPP_PARGB: PixelFormat = 0x000E_200B;

const MAX_IMAGE_DIM: u32 = 32_768;
const MAX_OWNED_BYTES: usize = 256 * 1024 * 1024;
const MAX_ENCODER_PARAMS: u32 = 64;

fn pixel_format_bpp(fmt: PixelFormat) -> Option<u32> {
    match fmt {
        PIXEL_FORMAT_1BPP_INDEXED => Some(1),
        PIXEL_FORMAT_8BPP_INDEXED => Some(8),
        PIXEL_FORMAT_16BPP_RGB555 | PIXEL_FORMAT_16BPP_RGB565 | PIXEL_FORMAT_16BPP_ARGB1555 => {
            Some(16)
        }
        PIXEL_FORMAT_24BPP_RGB => Some(24),
        PIXEL_FORMAT_32BPP_RGB | PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB => Some(32),
        _ => None,
    }
}

fn min_row_bytes(width: u32, bpp: u32) -> Option<usize> {
    let bits = (width as u64).checked_mul(bpp as u64)?;
    let bytes = bits.checked_add(7)? / 8;
    usize::try_from(bytes).ok()
}

fn aligned_stride(width: u32, bpp: u32) -> Option<usize> {
    let min = min_row_bytes(width, bpp)?;
    min.checked_add(3).map(|n| n & !3)
}

// ============================================================================
// Standard GDI+ GUIDs & Built-in Image Codecs (gdiplusimaging.h)
// ============================================================================

const fn guid_le(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let b1 = d1.to_le_bytes();
    let b2 = d2.to_le_bytes();
    let b3 = d3.to_le_bytes();
    [
        b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b3[0], b3[1], d4[0], d4[1], d4[2], d4[3],
        d4[4], d4[5], d4[6], d4[7],
    ]
}

// Built-in encoder/decoder CLSIDs (Windows GDI+).
const CLSID_BMP_CODEC: [u8; 16] =
    guid_le(0x557C_F400, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_JPEG_CODEC: [u8; 16] =
    guid_le(0x557C_F401, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_GIF_CODEC: [u8; 16] =
    guid_le(0x557C_F402, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_TIFF_CODEC: [u8; 16] =
    guid_le(0x557C_F405, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const CLSID_PNG_CODEC: [u8; 16] =
    guid_le(0x557C_F406, 0x1A04, 0x11D3, [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);

// Standard ImageFormat GUIDs.
const IMAGE_FORMAT_MEMORY_BMP: [u8; 16] =
    guid_le(0xB96B_3CAA, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_BMP: [u8; 16] =
    guid_le(0xB96B_3CAB, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_JPEG: [u8; 16] =
    guid_le(0xB96B_3CAE, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_PNG: [u8; 16] =
    guid_le(0xB96B_3CAF, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_GIF: [u8; 16] =
    guid_le(0xB96B_3CB0, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);
const IMAGE_FORMAT_TIFF: [u8; 16] =
    guid_le(0xB96B_3CB1, 0x0728, 0x11D3, [0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E]);

// EncoderQuality parameter GUID: {1D5BE4B5-FA4A-452D-9CDD-5DB35105E7EB}
const ENCODER_QUALITY_GUID: [u8; 16] =
    guid_le(0x1D5B_E4B5, 0xFA4A, 0x452D, [0x9C, 0xDD, 0x5D, 0xB3, 0x51, 0x05, 0xE7, 0xEB]);
const ENCODER_PARAM_VALUE_TYPE_LONG: u32 = 4;

// ImageCodecFlags: Encoder (1) | Decoder (2) | SupportBitmap (4) | Builtin (0x10000)
const CODEC_FLAGS_BUILTIN_RW: u32 = 0x0001_0007;

struct CodecDesc {
    clsid: [u8; 16],
    format_id: [u8; 16],
    codec_name: &'static str,
    format_desc: &'static str,
    extensions: &'static str,
    mime_type: &'static str,
    uti: &'static std::ffi::CStr,
    supports_alpha: bool,
    sig_count: u32,
    sig_size: u32,
    sig_pattern: &'static [u8],
    sig_mask: &'static [u8],
}

const BUILTIN_CODECS: &[CodecDesc] = &[
    CodecDesc {
        clsid: CLSID_BMP_CODEC,
        format_id: IMAGE_FORMAT_BMP,
        codec_name: "Built-in BMP Codec",
        format_desc: "BMP",
        extensions: "*.BMP;*.DIB;*.RLE",
        mime_type: "image/bmp",
        uti: c"com.microsoft.bmp",
        supports_alpha: false,
        sig_count: 1,
        sig_size: 2,
        sig_pattern: b"BM",
        sig_mask: &[0xFF, 0xFF],
    },
    CodecDesc {
        clsid: CLSID_JPEG_CODEC,
        format_id: IMAGE_FORMAT_JPEG,
        codec_name: "Built-in JPEG Codec",
        format_desc: "JPEG",
        extensions: "*.JPG;*.JPEG;*.JPE;*.JFIF",
        mime_type: "image/jpeg",
        uti: c"public.jpeg",
        supports_alpha: false,
        sig_count: 1,
        sig_size: 2,
        sig_pattern: &[0xFF, 0xD8],
        sig_mask: &[0xFF, 0xFF],
    },
    CodecDesc {
        clsid: CLSID_GIF_CODEC,
        format_id: IMAGE_FORMAT_GIF,
        codec_name: "Built-in GIF Codec",
        format_desc: "GIF",
        extensions: "*.GIF",
        mime_type: "image/gif",
        uti: c"com.compuserve.gif",
        supports_alpha: true,
        sig_count: 2,
        sig_size: 6,
        sig_pattern: b"GIF87aGIF89a",
        sig_mask: &[0xFF; 12],
    },
    CodecDesc {
        clsid: CLSID_TIFF_CODEC,
        format_id: IMAGE_FORMAT_TIFF,
        codec_name: "Built-in TIFF Codec",
        format_desc: "TIFF",
        extensions: "*.TIF;*.TIFF",
        mime_type: "image/tiff",
        uti: c"public.tiff",
        supports_alpha: true,
        sig_count: 2,
        sig_size: 2,
        sig_pattern: b"IIMM",
        sig_mask: &[0xFF; 4],
    },
    CodecDesc {
        clsid: CLSID_PNG_CODEC,
        format_id: IMAGE_FORMAT_PNG,
        codec_name: "Built-in PNG Codec",
        format_desc: "PNG",
        extensions: "*.PNG",
        mime_type: "image/png",
        uti: c"public.png",
        supports_alpha: true,
        sig_count: 1,
        sig_size: 8,
        sig_pattern: &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        sig_mask: &[0xFF; 8],
    },
];

/// Win64 `ImageCodecInfo` layout (104 bytes).
#[repr(C)]
struct ImageCodecInfo {
    clsid: [u8; 16],
    format_id: [u8; 16],
    codec_name: *const u16,
    dll_name: *const u16,
    format_description: *const u16,
    filename_extension: *const u16,
    mime_type: *const u16,
    flags: u32,
    version: u32,
    sig_count: u32,
    sig_size: u32,
    sig_pattern: *const u8,
    sig_mask: *const u8,
}

const _: () = assert!(std::mem::size_of::<ImageCodecInfo>() == 104);

fn codec_list_buffer_size() -> usize {
    let mut total = BUILTIN_CODECS.len() * std::mem::size_of::<ImageCodecInfo>();
    for c in BUILTIN_CODECS {
        // UTF-16LE NUL-terminated strings (2-byte aligned).
        for s in [c.codec_name, c.format_desc, c.extensions, c.mime_type] {
            total = (total + 1) & !1;
            total += (s.encode_utf16().count() + 1) * 2;
        }
        total += c.sig_pattern.len();
        total += c.sig_mask.len();
    }
    total
}

unsafe fn push_wide_into(base: *mut u8, tail: &mut usize, s: &str) -> *const u16 {
    *tail = (*tail + 1) & !1;
    let ptr = base.add(*tail) as *mut u16;
    let mut idx = 0usize;
    for u in s.encode_utf16().chain(std::iter::once(0u16)) {
        ptr.add(idx).write_unaligned(u);
        idx += 1;
    }
    *tail += idx * 2;
    ptr as *const u16
}

unsafe fn push_bytes_into(base: *mut u8, tail: &mut usize, bytes: &[u8]) -> *const u8 {
    let ptr = base.add(*tail);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    *tail += bytes.len();
    ptr as *const u8
}

unsafe fn write_codec_list(num: u32, size: u32, buf: *mut c_void) -> GpStatus {
    if buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let count = BUILTIN_CODECS.len();
    if (num as usize) != count {
        return STATUS_INVALID_PARAMETER;
    }
    let needed = codec_list_buffer_size();
    if (size as usize) < needed {
        return STATUS_INSUFFICIENT_BUFFER;
    }

    let base = buf as *mut u8;
    let mut tail = count * std::mem::size_of::<ImageCodecInfo>();

    for (i, c) in BUILTIN_CODECS.iter().enumerate() {
        let codec_name = push_wide_into(base, &mut tail, c.codec_name);
        let format_description = push_wide_into(base, &mut tail, c.format_desc);
        let filename_extension = push_wide_into(base, &mut tail, c.extensions);
        let mime_type = push_wide_into(base, &mut tail, c.mime_type);
        let sig_pattern = push_bytes_into(base, &mut tail, c.sig_pattern);
        let sig_mask = push_bytes_into(base, &mut tail, c.sig_mask);

        let info = ImageCodecInfo {
            clsid: c.clsid,
            format_id: c.format_id,
            codec_name,
            dll_name: std::ptr::null(),
            format_description,
            filename_extension,
            mime_type,
            flags: CODEC_FLAGS_BUILTIN_RW,
            version: 1,
            sig_count: c.sig_count,
            sig_size: c.sig_size,
            sig_pattern,
            sig_mask,
        };
        let slot = (base as *mut ImageCodecInfo).add(i);
        slot.write_unaligned(info);
    }
    debug_assert_eq!(tail, needed);

    STATUS_OK
}

// ============================================================================
// Global State: Startup Tokens & GpImage Table
// ============================================================================

static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(0x4750_0001);
static NEXT_HOOK_TOKEN: AtomicUsize = AtomicUsize::new(0x4750_8001);
static NEXT_IMAGE: AtomicUsize = AtomicUsize::new(0x4751_0000);
static NEXT_MATRIX: AtomicUsize = AtomicUsize::new(0x4752_0000);
static NEXT_BRUSH: AtomicUsize = AtomicUsize::new(0x4753_0000);
static NEXT_PEN: AtomicUsize = AtomicUsize::new(0x4754_0000);
static NEXT_GRAPHICS: AtomicUsize = AtomicUsize::new(0x4755_0000);

fn startup_tokens() -> &'static Mutex<HashSet<usize>> {
    static TOKENS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    TOKENS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_initialized() -> bool {
    !startup_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

fn default_image_flags(fmt: PixelFormat) -> u32 {
    let mut f = IMAGE_FLAGS_COLOR_SPACE_RGB;
    if matches!(
        fmt,
        PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB | PIXEL_FORMAT_16BPP_ARGB1555
    ) {
        f |= IMAGE_FLAGS_HAS_ALPHA;
    }
    f
}

#[derive(Clone)]
enum PixelBacking {
    /// GDI+-owned top-down pixel buffer in native `pixel_format` with 4-byte-aligned `stride`.
    Owned { bytes: Vec<u8>, stride: usize },
    /// Live caller-owned `scan0` buffer (`stride` may be negative for bottom-up scanlines).
    /// Read via `crate::crash::safe_read` so invalid/freed pointers fail honestly instead of faulting.
    External { scan0: usize, stride: isize },
}

struct BitmapLockState {
    mode: u32,
    rect: GpRect,
    /// Owned staging buffer kept alive at a stable address until `GdipBitmapUnlockBits`.
    staging: Option<Box<[u8]>>,
    direct: bool,
}

struct GpImageObj {
    width: u32,
    height: u32,
    format: PixelFormat,
    raw_format: [u8; 16],
    xres: f32,
    yres: f32,
    flags: u32,
    backing: PixelBacking,
    lock_state: Option<BitmapLockState>,
}

impl GpImageObj {
    fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        raw_format: [u8; 16],
        backing: PixelBacking,
    ) -> Self {
        Self {
            width,
            height,
            format,
            raw_format,
            xres: 96.0,
            yres: 96.0,
            flags: default_image_flags(format),
            backing,
            lock_state: None,
        }
    }

    fn clone_unlocked(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            format: self.format,
            raw_format: self.raw_format,
            xres: self.xres,
            yres: self.yres,
            flags: self.flags,
            backing: self.backing.clone(),
            lock_state: None,
        }
    }
}

fn images() -> &'static Mutex<HashMap<usize, Arc<Mutex<GpImageObj>>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Arc<Mutex<GpImageObj>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_image(img: GpImageObj) -> usize {
    let h = NEXT_IMAGE.fetch_add(8, Ordering::Relaxed);
    images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, Arc::new(Mutex::new(img)));
    h
}

fn get_image(handle: *mut c_void) -> Option<Arc<Mutex<GpImageObj>>> {
    if handle.is_null() {
        return None;
    }
    images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
}

fn matrices() -> &'static Mutex<HashMap<usize, [f32; 6]>> {
    static MAP: OnceLock<Mutex<HashMap<usize, [f32; 6]>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_matrix(m: [f32; 6]) -> usize {
    let h = NEXT_MATRIX.fetch_add(8, Ordering::Relaxed);
    matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, m);
    h
}

#[derive(Clone, Copy)]
struct GpBrushObj {
    color: u32,
}

fn brushes() -> &'static Mutex<HashMap<usize, GpBrushObj>> {
    static MAP: OnceLock<Mutex<HashMap<usize, GpBrushObj>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Copy)]
struct GpPenObj {
    color: u32,
    width: f32,
}

fn pens() -> &'static Mutex<HashMap<usize, GpPenObj>> {
    static MAP: OnceLock<Mutex<HashMap<usize, GpPenObj>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
enum GraphicsTarget {
    Image(Arc<Mutex<GpImageObj>>),
    Hdc(usize),
}

struct GpGraphicsObj {
    target: GraphicsTarget,
    world_transform: [f32; 6],
    smoothing_mode: i32,
    interpolation_mode: i32,
    dpi_x: f32,
    dpi_y: f32,
}

fn graphics_table() -> &'static Mutex<HashMap<usize, Arc<Mutex<GpGraphicsObj>>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Arc<Mutex<GpGraphicsObj>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn insert_graphics(g: GpGraphicsObj) -> usize {
    let h = NEXT_GRAPHICS.fetch_add(8, Ordering::Relaxed);
    graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, Arc::new(Mutex::new(g)));
    h
}

fn get_graphics(handle: *mut c_void) -> Option<Arc<Mutex<GpGraphicsObj>>> {
    if handle.is_null() {
        return None;
    }
    graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
}

// ============================================================================
// Pixel Decoding / Encoding Helpers
// ============================================================================

/// Read a single scanline `y` (`0 <= y < height`) into `out` (`row_bytes` bytes).
fn read_scanline(img: &GpImageObj, y: u32, row_bytes: usize, out: &mut [u8]) -> bool {
    if y >= img.height || out.len() < row_bytes {
        return false;
    }
    match &img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let Some(off) = (y as usize).checked_mul(*stride) else {
                return false;
            };
            let Some(end) = off.checked_add(row_bytes) else {
                return false;
            };
            if end > bytes.len() {
                return false;
            }
            out[..row_bytes].copy_from_slice(&bytes[off..end]);
            true
        }
        PixelBacking::External { scan0, stride } => {
            let delta = (y as i128) * (*stride as i128);
            let addr_i128 = (*scan0 as i128) + delta;
            let Ok(addr) = u64::try_from(addr_i128) else {
                return false;
            };
            crate::crash::safe_read(addr, &mut out[..row_bytes])
        }
    }
}

/// Convert one scanline in `format` into top-down `[R, G, B, A]` pixels.
fn decode_scanline_to_rgba(fmt: PixelFormat, row: &[u8], width: u32, dst: &mut [u8]) -> bool {
    let w = width as usize;
    if dst.len() < w * 4 {
        return false;
    }
    match fmt {
        PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB => {
            if row.len() < w * 4 {
                return false;
            }
            for x in 0..w {
                let s = x * 4;
                dst[s] = row[s + 2]; // R
                dst[s + 1] = row[s + 1]; // G
                dst[s + 2] = row[s]; // B
                dst[s + 3] = row[s + 3]; // A
            }
            true
        }
        PIXEL_FORMAT_32BPP_RGB => {
            if row.len() < w * 4 {
                return false;
            }
            for x in 0..w {
                let s = x * 4;
                dst[s] = row[s + 2]; // R
                dst[s + 1] = row[s + 1]; // G
                dst[s + 2] = row[s]; // B
                dst[s + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_24BPP_RGB => {
            if row.len() < w * 3 {
                return false;
            }
            for x in 0..w {
                let s = x * 3;
                let d = x * 4;
                dst[d] = row[s + 2]; // R
                dst[d + 1] = row[s + 1]; // G
                dst[d + 2] = row[s]; // B
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 11) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x3F) * 255 + 31) / 63) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            if row.len() < w * 2 {
                return false;
            }
            for x in 0..w {
                let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                let d = x * 4;
                dst[d] = ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 1] = ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 2] = (((v & 0x1F) * 255 + 15) / 31) as u8;
                dst[d + 3] = if (v & 0x8000) != 0 { 0xFF } else { 0 };
            }
            true
        }
        PIXEL_FORMAT_8BPP_INDEXED => {
            if row.len() < w {
                return false;
            }
            for x in 0..w {
                let v = row[x];
                let d = x * 4;
                dst[d] = v;
                dst[d + 1] = v;
                dst[d + 2] = v;
                dst[d + 3] = 0xFF;
            }
            true
        }
        PIXEL_FORMAT_1BPP_INDEXED => {
            let need = (w + 7) / 8;
            if row.len() < need {
                return false;
            }
            for x in 0..w {
                let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
                let v = if bit != 0 { 0xFF } else { 0 };
                let d = x * 4;
                dst[d] = v;
                dst[d + 1] = v;
                dst[d + 2] = v;
                dst[d + 3] = 0xFF;
            }
            true
        }
        _ => false,
    }
}

/// Convert `img` into a contiguous top-down RGBA8 buffer for Apple CoreGraphics/ImageIO.
fn materialize_rgba(img: &GpImageObj) -> Option<Vec<u8>> {
    let bpp = pixel_format_bpp(img.format)?;
    let row_bytes = min_row_bytes(img.width, bpp)?;
    let rgba_stride = (img.width as usize).checked_mul(4)?;
    let total = rgba_stride.checked_mul(img.height as usize)?;
    if total > MAX_OWNED_BYTES {
        return None;
    }
    let mut out = vec![0u8; total];
    let mut src_row = vec![0u8; row_bytes];
    for y in 0..img.height {
        if !read_scanline(img, y, row_bytes, &mut src_row) {
            return None;
        }
        let dst_off = (y as usize) * rgba_stride;
        if !decode_scanline_to_rgba(
            img.format,
            &src_row,
            img.width,
            &mut out[dst_off..dst_off + rgba_stride],
        ) {
            return None;
        }
    }
    Some(out)
}

/// Read a single pixel at `(x, y)` in O(1) with zero heap allocations and convert
/// `PixelFormat32bppPARGB` from premultiplied storage back to straight `ARGB`.
fn read_pixel_argb(img: &GpImageObj, x: u32, y: u32) -> Option<u32> {
    if x >= img.width || y >= img.height {
        return None;
    }
    let ux = x as usize;
    let (byte_off, byte_len) = match img.format {
        PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB | PIXEL_FORMAT_32BPP_RGB => {
            (ux.checked_mul(4)?, 4usize)
        }
        PIXEL_FORMAT_24BPP_RGB => (ux.checked_mul(3)?, 3usize),
        PIXEL_FORMAT_16BPP_RGB555 | PIXEL_FORMAT_16BPP_RGB565 | PIXEL_FORMAT_16BPP_ARGB1555 => {
            (ux.checked_mul(2)?, 2usize)
        }
        PIXEL_FORMAT_8BPP_INDEXED => (ux, 1usize),
        PIXEL_FORMAT_1BPP_INDEXED => (ux / 8, 1usize),
        _ => return None,
    };

    let mut raw = [0u8; 4];
    match &img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let off = (y as usize).checked_mul(*stride)?.checked_add(byte_off)?;
            let end = off.checked_add(byte_len)?;
            if end > bytes.len() {
                return None;
            }
            raw[..byte_len].copy_from_slice(&bytes[off..end]);
        }
        PixelBacking::External { scan0, stride } => {
            let delta = (y as i128) * (*stride as i128) + (byte_off as i128);
            let addr = u64::try_from((*scan0 as i128) + delta).ok()?;
            if !crate::crash::safe_read(addr, &mut raw[..byte_len]) {
                return None;
            }
        }
    }

    let (r, g, b, a) = match img.format {
        PIXEL_FORMAT_32BPP_ARGB => (raw[2], raw[1], raw[0], raw[3]),
        PIXEL_FORMAT_32BPP_PARGB => {
            // Per Windows GDI+ Bitmap::GetPixel contract, unpremultiply PARGB -> straight ARGB.
            let a = raw[3];
            if a == 0 {
                (0, 0, 0, 0)
            } else if a == 255 {
                (raw[2], raw[1], raw[0], 255)
            } else {
                let a32 = a as u32;
                let r = (((raw[2] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                let g = (((raw[1] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                let b = (((raw[0] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                (r, g, b, a)
            }
        }
        PIXEL_FORMAT_32BPP_RGB | PIXEL_FORMAT_24BPP_RGB => (raw[2], raw[1], raw[0], 0xFF),
        PIXEL_FORMAT_16BPP_RGB555 => {
            let v = u16::from_le_bytes([raw[0], raw[1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            let v = u16::from_le_bytes([raw[0], raw[1]]);
            (
                ((((v >> 11) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x3F) * 255 + 31) / 63) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            let v = u16::from_le_bytes([raw[0], raw[1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                if (v & 0x8000) != 0 { 0xFF } else { 0 },
            )
        }
        PIXEL_FORMAT_8BPP_INDEXED => (raw[0], raw[0], raw[0], 0xFF),
        PIXEL_FORMAT_1BPP_INDEXED => {
            let bit = (raw[0] >> (7 - (ux % 8))) & 1;
            let v = if bit != 0 { 0xFF } else { 0 };
            (v, v, v, 0xFF)
        }
        _ => return None,
    };
    Some(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

fn write_pixel_argb(img: &mut GpImageObj, x: u32, y: u32, argb: u32) -> bool {
    if x >= img.width || y >= img.height {
        return false;
    }
    let a = ((argb >> 24) & 0xFF) as u8;
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;

    let write_into = |dst: &mut [u8], fmt: PixelFormat, ux: usize| -> bool {
        match fmt {
            PIXEL_FORMAT_32BPP_ARGB => {
                let off = ux * 4;
                if off + 4 > dst.len() {
                    return false;
                }
                dst[off] = b;
                dst[off + 1] = g;
                dst[off + 2] = r;
                dst[off + 3] = a;
                true
            }
            PIXEL_FORMAT_32BPP_PARGB => {
                // Per Windows GDI+ Bitmap::SetPixel contract, premultiply straight ARGB into PARGB storage.
                let off = ux * 4;
                if off + 4 > dst.len() {
                    return false;
                }
                let a32 = a as u32;
                dst[off] = ((b as u32 * a32 + 127) / 255) as u8;
                dst[off + 1] = ((g as u32 * a32 + 127) / 255) as u8;
                dst[off + 2] = ((r as u32 * a32 + 127) / 255) as u8;
                dst[off + 3] = a;
                true
            }
            PIXEL_FORMAT_32BPP_RGB => {
                let off = ux * 4;
                if off + 4 > dst.len() {
                    return false;
                }
                dst[off] = b;
                dst[off + 1] = g;
                dst[off + 2] = r;
                dst[off + 3] = 0xFF;
                true
            }
            PIXEL_FORMAT_24BPP_RGB => {
                let off = ux * 3;
                if off + 3 > dst.len() {
                    return false;
                }
                dst[off] = b;
                dst[off + 1] = g;
                dst[off + 2] = r;
                true
            }
            PIXEL_FORMAT_16BPP_RGB555 => {
                let off = ux * 2;
                if off + 2 > dst.len() {
                    return false;
                }
                let v = (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
                dst[off..off + 2].copy_from_slice(&v.to_le_bytes());
                true
            }
            PIXEL_FORMAT_16BPP_RGB565 => {
                let off = ux * 2;
                if off + 2 > dst.len() {
                    return false;
                }
                let v = (((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3);
                dst[off..off + 2].copy_from_slice(&v.to_le_bytes());
                true
            }
            PIXEL_FORMAT_16BPP_ARGB1555 => {
                let off = ux * 2;
                if off + 2 > dst.len() {
                    return false;
                }
                let a1 = if a >= 128 { 0x8000u16 } else { 0 };
                let v = a1 | (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
                dst[off..off + 2].copy_from_slice(&v.to_le_bytes());
                true
            }
            _ => false,
        }
    };

    match &mut img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let Some(off) = (y as usize).checked_mul(*stride) else {
                return false;
            };
            let Some(end) = off.checked_add(*stride) else {
                return false;
            };
            if end > bytes.len() {
                return false;
            }
            write_into(&mut bytes[off..end], img.format, x as usize)
        }
        PixelBacking::External { scan0, stride } => {
            let Some(bpp) = pixel_format_bpp(img.format) else {
                return false;
            };
            let px_bytes = (bpp / 8) as usize;
            if px_bytes == 0 {
                return false;
            }
            let delta = (y as i128) * (*stride as i128) + ((x as i128) * (px_bytes as i128));
            let Ok(addr) = u64::try_from((*scan0 as i128) + delta) else {
                return false;
            };
            let mut probe = [0u8; 4];
            if !crate::crash::safe_read(addr, &mut probe[..px_bytes]) {
                return false;
            }
            if !write_into(&mut probe[..px_bytes], img.format, 0) {
                return false;
            }
            unsafe {
                crate::kernel32::memory::write_guest_io_bytes(
                    addr as usize as *mut u8,
                    &probe[..px_bytes],
                )
                .is_ok()
            }
        }
    }
}

/// Extract optional JPEG `EncoderQuality` (`0..=100`) from a Win64 `EncoderParameters*`.
fn extract_jpeg_quality(encoder_params: *const c_void) -> Option<f64> {
    if encoder_params.is_null() {
        return None;
    }
    let base = encoder_params as usize as u64;
    let mut count_bytes = [0u8; 4];
    if !crate::crash::safe_read(base, &mut count_bytes) {
        return None;
    }
    let count = u32::from_le_bytes(count_bytes).min(MAX_ENCODER_PARAMS);
    // Win64 EncoderParameters: Count (u32 @0) + 4B pad + Parameter[Count] (each 32B @8).
    for i in 0..count {
        let Some(p_addr) = base.checked_add(8u64.saturating_add((i as u64) * 32)) else {
            break;
        };
        let mut pbuf = [0u8; 32];
        if !crate::crash::safe_read(p_addr, &mut pbuf) {
            break;
        }
        if pbuf[0..16] != ENCODER_QUALITY_GUID {
            continue;
        }
        let num_values = u32::from_le_bytes(pbuf[16..20].try_into().ok()?);
        let value_type = u32::from_le_bytes(pbuf[20..24].try_into().ok()?);
        let value_ptr = u64::from_le_bytes(pbuf[24..32].try_into().ok()?);
        if num_values >= 1 && value_type == ENCODER_PARAM_VALUE_TYPE_LONG && value_ptr != 0 {
            let mut qbytes = [0u8; 4];
            if crate::crash::safe_read(value_ptr, &mut qbytes) {
                let q = u32::from_le_bytes(qbytes).min(100);
                return Some((q as f64) / 100.0);
            }
        }
    }
    None
}

// ============================================================================
// Apple CoreGraphics + ImageIO Codec Backend (macOS & iOS)
// ============================================================================

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_imageio {
    use super::*;

    struct CfGuard(*const c_void);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct CgColorSpaceGuard(*mut c_void);
    impl Drop for CgColorSpaceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGColorSpaceRelease(self.0) };
            }
        }
    }

    struct CgDataProviderGuard(*mut c_void);
    impl Drop for CgDataProviderGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGDataProviderRelease(self.0) };
            }
        }
    }

    struct CgImageGuard(*mut c_void);
    impl Drop for CgImageGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGImageRelease(self.0) };
            }
        }
    }

    struct CgContextGuard(*mut c_void);
    impl Drop for CgContextGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGContextRelease(self.0) };
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        fn CFRelease(cf: *const c_void);
        fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            buf: *const u8,
            len: isize,
            is_dir: bool,
        ) -> *const c_void;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const std::ffi::c_char,
            enc: u32,
        ) -> *const c_void;
        fn CFStringGetCString(
            s: *const c_void,
            buf: *mut u8,
            buf_size: isize,
            enc: u32,
        ) -> u8;
        fn CFNumberCreate(
            alloc: *const c_void,
            ty: isize,
            value_ptr: *const c_void,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            alloc: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> *const c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGDataProviderCreateWithCFData(data: *const c_void) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
            provider: *mut c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> *mut c_void;
        fn CGImageGetWidth(img: *mut c_void) -> usize;
        fn CGImageGetHeight(img: *mut c_void) -> usize;
        fn CGImageGetAlphaInfo(img: *mut c_void) -> u32;
        fn CGImageRelease(img: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: *mut c_void);
        fn CGContextRelease(c: *mut c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageDestinationLossyCompressionQuality: *const c_void;
        fn CGImageDestinationCreateWithURL(
            url: *const c_void,
            ty: *const c_void,
            count: usize,
            opts: *const c_void,
        ) -> *mut c_void;
        fn CGImageDestinationAddImage(dest: *mut c_void, img: *mut c_void, props: *const c_void);
        fn CGImageDestinationFinalize(dest: *mut c_void) -> bool;
        fn CGImageSourceCreateWithData(data: *const c_void, opts: *const c_void) -> *mut c_void;
        fn CGImageSourceGetType(isrc: *mut c_void) -> *const c_void;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *mut c_void,
            index: usize,
            opts: *const c_void,
        ) -> *mut c_void;
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

    // CGImageAlphaInfo values.
    const K_CG_IMAGE_ALPHA_NONE: u32 = 0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
    const K_CG_IMAGE_ALPHA_LAST: u32 = 3;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;
    const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;

    pub fn encode_rgba_to_file(
        host_path: &Path,
        width: u32,
        height: u32,
        rgba: &[u8],
        src_format: PixelFormat,
        codec: &CodecDesc,
        jpeg_quality: Option<f64>,
    ) -> bool {
        let Some(row_bytes) = (width as usize).checked_mul(4) else {
            return false;
        };
        let Some(expected) = row_bytes.checked_mul(height as usize) else {
            return false;
        };
        if rgba.len() < expected {
            return false;
        }
        let path_bytes = host_path.as_os_str().as_bytes();
        if path_bytes.is_empty() {
            return false;
        }

        // Choose the exact CGImageAlphaInfo matching the source pixel format and target codec.
        // When dropping alpha for non-alpha codecs (BMP/JPEG), unpremultiply PARGB so
        // equivalent ARGB and PARGB bitmaps produce identical RGB output.
        let normalized_buf;
        let (pixel_slice, alpha_info) = if !codec.supports_alpha {
            if src_format == PIXEL_FORMAT_32BPP_PARGB {
                let mut unpremul = rgba[..expected].to_vec();
                for px in unpremul.chunks_exact_mut(4) {
                    let a = px[3] as u32;
                    if a == 0 {
                        px[0] = 0;
                        px[1] = 0;
                        px[2] = 0;
                    } else if a < 255 {
                        px[0] = (((px[0] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[1] = (((px[1] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[2] = (((px[2] as u32) * 255 + a / 2) / a).min(255) as u8;
                    }
                    px[3] = 0xFF;
                }
                normalized_buf = unpremul;
                (normalized_buf.as_slice(), K_CG_IMAGE_ALPHA_NONE_SKIP_LAST)
            } else {
                (&rgba[..expected], K_CG_IMAGE_ALPHA_NONE_SKIP_LAST)
            }
        } else {
            let info = match src_format {
                PIXEL_FORMAT_32BPP_PARGB => K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
                PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_16BPP_ARGB1555 => K_CG_IMAGE_ALPHA_LAST,
                _ => K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
            };
            (&rgba[..expected], info)
        };

        unsafe {
            let cf_data = CfGuard(CFDataCreate(
                std::ptr::null(),
                pixel_slice.as_ptr(),
                expected as isize,
            ));
            if cf_data.0.is_null() {
                return false;
            }
            let provider = CgDataProviderGuard(CGDataProviderCreateWithCFData(cf_data.0));
            if provider.0.is_null() {
                return false;
            }
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return false;
            }
            let cg_img = CgImageGuard(CGImageCreate(
                width as usize,
                height as usize,
                8,
                32,
                row_bytes,
                cs.0,
                alpha_info,
                provider.0,
                std::ptr::null(),
                false,
                0,
            ));
            if cg_img.0.is_null() {
                return false;
            }
            let url = CfGuard(CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                path_bytes.as_ptr(),
                path_bytes.len() as isize,
                false,
            ));
            if url.0.is_null() {
                return false;
            }
            let ty = CfGuard(CFStringCreateWithCString(
                std::ptr::null(),
                codec.uti.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ));
            if ty.0.is_null() {
                return false;
            }
            let dest = CfGuard(CGImageDestinationCreateWithURL(
                url.0,
                ty.0,
                1,
                std::ptr::null(),
            ) as *const c_void);
            if dest.0.is_null() {
                return false;
            }

            let mut props_guard = CfGuard(std::ptr::null());
            let mut qnum_guard = CfGuard(std::ptr::null());
            if let Some(q) = jpeg_quality {
                let qnum = CFNumberCreate(
                    std::ptr::null(),
                    K_CF_NUMBER_FLOAT64_TYPE,
                    &q as *const f64 as *const c_void,
                );
                if !qnum.is_null() {
                    qnum_guard = CfGuard(qnum);
                    let keys = [kCGImageDestinationLossyCompressionQuality];
                    let vals = [qnum];
                    let dict = CFDictionaryCreate(
                        std::ptr::null(),
                        keys.as_ptr(),
                        vals.as_ptr(),
                        1,
                        &kCFTypeDictionaryKeyCallBacks as *const u8,
                        &kCFTypeDictionaryValueCallBacks as *const u8,
                    );
                    if !dict.is_null() {
                        props_guard = CfGuard(dict);
                    }
                }
            }

            CGImageDestinationAddImage(dest.0 as *mut c_void, cg_img.0, props_guard.0);
            let _ = &qnum_guard;
            CGImageDestinationFinalize(dest.0 as *mut c_void)
        }
    }

    pub fn decode_file_bytes(bytes: &[u8]) -> Option<(u32, u32, PixelFormat, [u8; 16], Vec<u8>)> {
        if bytes.is_empty() {
            return None;
        }
        unsafe {
            let cf_data = CfGuard(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
            ));
            if cf_data.0.is_null() {
                return None;
            }
            let src = CfGuard(CGImageSourceCreateWithData(cf_data.0, std::ptr::null()) as *const c_void);
            if src.0.is_null() {
                return None;
            }

            // Detect container ImageFormat GUID from ImageIO UTI.
            let mut raw_format = IMAGE_FORMAT_MEMORY_BMP;
            let uti_ref = CGImageSourceGetType(src.0 as *mut c_void);
            if !uti_ref.is_null() {
                let mut uti_buf = [0u8; 64];
                if CFStringGetCString(
                    uti_ref,
                    uti_buf.as_mut_ptr(),
                    uti_buf.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                ) != 0
                {
                    let end = uti_buf.iter().position(|&b| b == 0).unwrap_or(uti_buf.len());
                    if let Ok(uti_str) = std::str::from_utf8(&uti_buf[..end]) {
                        raw_format = match uti_str {
                            "public.png" => IMAGE_FORMAT_PNG,
                            "public.jpeg" => IMAGE_FORMAT_JPEG,
                            "com.microsoft.bmp" => IMAGE_FORMAT_BMP,
                            "com.compuserve.gif" => IMAGE_FORMAT_GIF,
                            "public.tiff" => IMAGE_FORMAT_TIFF,
                            _ => IMAGE_FORMAT_MEMORY_BMP,
                        };
                    }
                }
            }

            let cg_img = CgImageGuard(CGImageSourceCreateImageAtIndex(
                src.0 as *mut c_void,
                0,
                std::ptr::null(),
            ));
            if cg_img.0.is_null() {
                return None;
            }
            let w_sz = CGImageGetWidth(cg_img.0);
            let h_sz = CGImageGetHeight(cg_img.0);
            if w_sz == 0 || h_sz == 0 || w_sz > MAX_IMAGE_DIM as usize || h_sz > MAX_IMAGE_DIM as usize {
                return None;
            }
            let width = w_sz as u32;
            let height = h_sz as u32;
            let stride = w_sz.checked_mul(4)?;
            let total = stride.checked_mul(h_sz)?;
            if total > MAX_OWNED_BYTES {
                return None;
            }

            let alpha_info = CGImageGetAlphaInfo(cg_img.0);
            let has_alpha = !matches!(
                alpha_info,
                K_CG_IMAGE_ALPHA_NONE
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_LAST
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST
            );

            // Render into BGRA32 premultiplied buffer (matches Windows BGRA channel order).
            let mut bgra = vec![0u8; total];
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return None;
            }
            let ctx = CgContextGuard(CGBitmapContextCreate(
                bgra.as_mut_ptr() as *mut c_void,
                w_sz,
                h_sz,
                8,
                stride,
                cs.0,
                K_CG_BITMAP_BYTE_ORDER_32_LITTLE | K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST,
            ));
            if ctx.0.is_null() {
                return None;
            }
            CGContextDrawImage(
                ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w_sz as f64,
                        height: h_sz as f64,
                    },
                },
                cg_img.0,
            );

            let fmt = if has_alpha {
                // Unpremultiply BGRA -> straight PixelFormat32bppARGB.
                for px in bgra.chunks_exact_mut(4) {
                    let a = px[3] as u32;
                    if a == 0 {
                        px[0] = 0;
                        px[1] = 0;
                        px[2] = 0;
                    } else if a < 255 {
                        px[0] = (((px[0] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[1] = (((px[1] as u32) * 255 + a / 2) / a).min(255) as u8;
                        px[2] = (((px[2] as u32) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
                PIXEL_FORMAT_32BPP_ARGB
            } else {
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 0xFF;
                }
                PIXEL_FORMAT_32BPP_RGB
            };

            Some((width, height, fmt, raw_format, bgra))
        }
    }
}

// ============================================================================
// Exported GDI+ Flat API (`gdiplus.dll`)
// ============================================================================

/// `GpStatus GdiplusNotificationHook(ULONG_PTR *token)`.
pub unsafe extern "win64" fn GdiplusNotificationHook(token: *mut usize) -> GpStatus {
    if token.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let id = NEXT_HOOK_TOKEN.fetch_add(1, Ordering::Relaxed);
    token.write_unaligned(id);
    STATUS_OK
}

/// `void GdiplusNotificationUnhook(ULONG_PTR token)`.
pub unsafe extern "win64" fn GdiplusNotificationUnhook(_token: usize) {}

/// `GpStatus GdiplusStartup(ULONG_PTR *token, const GdiplusStartupInput *input, GdiplusStartupOutput *output)`.
pub unsafe extern "win64" fn GdiplusStartup(
    token: *mut usize,
    input: *const c_void,
    output: *mut c_void,
) -> GpStatus {
    if token.is_null() || input.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inp = input as *const u8;
    let version = (inp as *const u32).read_unaligned();
    if version != 1 && version != 2 {
        return STATUS_UNSUPPORTED_GDIPLUS_VERSION;
    }
    let suppress_bg: BOOL = (inp.add(16) as *const BOOL).read_unaligned();
    if suppress_bg != 0 {
        if output.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        // Populate guest-callable NotificationHook / NotificationUnhook pointers when
        // running under the loader, falling back to direct function addresses in unit tests.
        let (hook_addr, unhook_addr) = crate::try_loader()
            .and_then(|l| {
                let h = l.get_module_handle(Some("gdiplus.dll"))?;
                let hook = l.get_proc_address(h, crate::ProcName::Name("GdiplusNotificationHook"))?;
                let unhook =
                    l.get_proc_address(h, crate::ProcName::Name("GdiplusNotificationUnhook"))?;
                Some((hook, unhook))
            })
            .unwrap_or((
                GdiplusNotificationHook as *const () as usize,
                GdiplusNotificationUnhook as *const () as usize,
            ));
        let out_ptr = output as *mut usize;
        out_ptr.write_unaligned(hook_addr);
        out_ptr.add(1).write_unaligned(unhook_addr);
    } else if !output.is_null() {
        let out_ptr = output as *mut usize;
        out_ptr.write_unaligned(0);
        out_ptr.add(1).write_unaligned(0);
    }

    let id = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    startup_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id);
    token.write_unaligned(id);
    STATUS_OK
}

/// `void GdiplusShutdown(ULONG_PTR token)`.
pub unsafe extern "win64" fn GdiplusShutdown(token: usize) {
    if token == 0 {
        return;
    }
    let now_empty = {
        let mut tokens = startup_tokens().lock().unwrap_or_else(|e| e.into_inner());
        tokens.remove(&token) && tokens.is_empty()
    };
    if now_empty {
        images().lock().unwrap_or_else(|e| e.into_inner()).clear();
        matrices().lock().unwrap_or_else(|e| e.into_inner()).clear();
        brushes().lock().unwrap_or_else(|e| e.into_inner()).clear();
        pens().lock().unwrap_or_else(|e| e.into_inner()).clear();
        graphics_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

/// `GpStatus GdipCreateBitmapFromHBITMAP(HBITMAP hbm, HPALETTE hpal, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromHBITMAP(
    hbm: usize,
    _hpal: usize,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    bitmap.write_unaligned(std::ptr::null_mut());
    if hbm == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some((width, height, _bpp, bgra_opaque)) =
        crate::misc::gdi32::copy_bitmap_bgra_opaque(hbm)
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(stride) = (width as usize).checked_mul(4) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let handle = insert_image(GpImageObj::new(
        width,
        height,
        // Per Windows GDI+ contract, Bitmap::FromHBITMAP ignores the HBITMAP alpha channel
        // and produces an opaque 32bppRGB bitmap.
        PIXEL_FORMAT_32BPP_RGB,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned {
            bytes: bgra_opaque,
            stride,
        },
    ));
    bitmap.write_unaligned(handle as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateBitmapFromScan0(INT width, INT height, INT stride, PixelFormat format, BYTE *scan0, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromScan0(
    width: i32,
    height: i32,
    stride: i32,
    format: PixelFormat,
    scan0: *mut u8,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    bitmap.write_unaligned(std::ptr::null_mut());
    if width <= 0 || height <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let w = width as u32;
    let h = height as u32;
    if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return STATUS_OUT_OF_MEMORY;
    }
    let Some(bpp) = pixel_format_bpp(format) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(min_row) = min_row_bytes(w, bpp) else {
        return STATUS_INVALID_PARAMETER;
    };

    let backing = if scan0.is_null() {
        let Some(owned_stride) = aligned_stride(w, bpp) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let Some(total) = owned_stride.checked_mul(h as usize) else {
            return STATUS_OUT_OF_MEMORY;
        };
        if total > MAX_OWNED_BYTES {
            return STATUS_OUT_OF_MEMORY;
        }
        PixelBacking::Owned {
            bytes: vec![0u8; total],
            stride: owned_stride,
        }
    } else {
        // Per Windows GDI+ contract, caller-supplied stride must be a non-zero multiple of 4
        // with |stride| >= min_row_bytes(width, format).
        if stride == 0 || (stride % 4) != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        let abs_stride = stride.unsigned_abs() as usize;
        if abs_stride < min_row {
            return STATUS_INVALID_PARAMETER;
        }
        // Verify last-row address arithmetic does not overflow/underflow.
        let last_delta = ((h - 1) as i128) * (stride as i128);
        let last_addr = (scan0 as usize as i128) + last_delta;
        if u64::try_from(last_addr).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        PixelBacking::External {
            scan0: scan0 as usize,
            stride: stride as isize,
        }
    };

    let handle = insert_image(GpImageObj::new(
        w,
        h,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        backing,
    ));
    bitmap.write_unaligned(handle as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipLoadImageFromFile(GDIPCONST WCHAR *filename, GpImage **image)`.
pub unsafe extern "win64" fn GdipLoadImageFromFile(
    filename: LPCWSTR,
    image: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    image.write_unaligned(std::ptr::null_mut());
    if filename.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let win_path = crate::strings::from_wide(filename);
    if win_path.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return STATUS_FILE_NOT_FOUND;
    };
    if crate::path::is_host_private_keystore_path(&host_path) {
        return STATUS_ACCESS_DENIED;
    }
    let bytes = match std::fs::read(&host_path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return STATUS_FILE_NOT_FOUND,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return STATUS_ACCESS_DENIED,
        Err(_) => return STATUS_GENERIC_ERROR,
    };

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let Some((width, height, format, raw_format, bgra)) =
            apple_imageio::decode_file_bytes(&bytes)
        else {
            return STATUS_UNKNOWN_IMAGE_FORMAT;
        };
        let Some(stride) = (width as usize).checked_mul(4) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let handle = insert_image(GpImageObj::new(
            width,
            height,
            format,
            raw_format,
            PixelBacking::Owned {
                bytes: bgra,
                stride,
            },
        ));
        image.write_unaligned(handle as *mut c_void);
        STATUS_OK
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = bytes;
        STATUS_UNKNOWN_IMAGE_FORMAT
    }
}

/// `GpStatus GdipCreateBitmapFromFile(GDIPCONST WCHAR *filename, GpBitmap **bitmap)`.
pub unsafe extern "win64" fn GdipCreateBitmapFromFile(
    filename: LPCWSTR,
    bitmap: *mut *mut c_void,
) -> GpStatus {
    GdipLoadImageFromFile(filename, bitmap)
}

/// `GpStatus GdipCloneImage(GpImage *image, GpImage **cloneImage)`.
pub unsafe extern "win64" fn GdipCloneImage(
    image: *mut c_void,
    clone_image: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if clone_image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    clone_image.write_unaligned(std::ptr::null_mut());
    if image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    // Clone always produces an owned snapshot so disposing or freeing an external scan0 cannot dangle it.
    let owned_obj = {
        let src = entry.lock().unwrap_or_else(|e| e.into_inner());
        match &src.backing {
            PixelBacking::Owned { .. } => src.clone_unlocked(),
            PixelBacking::External { .. } => {
                let Some(bpp) = pixel_format_bpp(src.format) else {
                    return STATUS_INVALID_PARAMETER;
                };
                let Some(row_bytes) = min_row_bytes(src.width, bpp) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                let Some(owned_stride) = aligned_stride(src.width, bpp) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                let Some(total) = owned_stride.checked_mul(src.height as usize) else {
                    return STATUS_OUT_OF_MEMORY;
                };
                if total > MAX_OWNED_BYTES {
                    return STATUS_OUT_OF_MEMORY;
                }
                let mut copy = vec![0u8; total];
                for y in 0..src.height {
                    let off = (y as usize) * owned_stride;
                    if !read_scanline(&src, y, row_bytes, &mut copy[off..off + row_bytes]) {
                        return STATUS_GENERIC_ERROR;
                    }
                }
                let mut cloned = GpImageObj::new(
                    src.width,
                    src.height,
                    src.format,
                    src.raw_format,
                    PixelBacking::Owned {
                        bytes: copy,
                        stride: owned_stride,
                    },
                );
                cloned.xres = src.xres;
                cloned.yres = src.yres;
                cloned.flags = src.flags;
                cloned
            }
        }
    };
    let h = insert_image(owned_obj);
    clone_image.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDisposeImage(GpImage *image)`.
pub unsafe extern "win64" fn GdipDisposeImage(image: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = images()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(image as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGetImageWidth(GpImage *image, UINT *width)`.
pub unsafe extern "win64" fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || width.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let w = entry.lock().unwrap_or_else(|e| e.into_inner()).width;
    width.write_unaligned(w);
    STATUS_OK
}

/// `GpStatus GdipGetImageHeight(GpImage *image, UINT *height)`.
pub unsafe extern "win64" fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || height.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let h = entry.lock().unwrap_or_else(|e| e.into_inner()).height;
    height.write_unaligned(h);
    STATUS_OK
}

/// `GpStatus GdipGetImagePixelFormat(GpImage *image, PixelFormat *format)`.
pub unsafe extern "win64" fn GdipGetImagePixelFormat(
    image: *mut c_void,
    format: *mut PixelFormat,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || format.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let fmt = entry.lock().unwrap_or_else(|e| e.into_inner()).format;
    format.write_unaligned(fmt);
    STATUS_OK
}

/// `GpStatus GdipGetImageRawFormat(GpImage *image, GUID *format)`.
pub unsafe extern "win64" fn GdipGetImageRawFormat(
    image: *mut c_void,
    format: *mut [u8; 16],
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || format.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let raw = entry.lock().unwrap_or_else(|e| e.into_inner()).raw_format;
    format.write_unaligned(raw);
    STATUS_OK
}

/// `GpStatus GdipBitmapGetPixel(GpBitmap *bitmap, INT x, INT y, ARGB *color)`.
pub unsafe extern "win64" fn GdipBitmapGetPixel(
    bitmap: *mut c_void,
    x: i32,
    y: i32,
    color: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || color.is_null() || x < 0 || y < 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let argb = {
        let img = entry.lock().unwrap_or_else(|e| e.into_inner());
        read_pixel_argb(&img, x as u32, y as u32)
    };
    let Some(argb) = argb else {
        return STATUS_INVALID_PARAMETER;
    };
    color.write_unaligned(argb);
    STATUS_OK
}

/// `GpStatus GdipBitmapSetPixel(GpBitmap *bitmap, INT x, INT y, ARGB color)`.
pub unsafe extern "win64" fn GdipBitmapSetPixel(
    bitmap: *mut c_void,
    x: i32,
    y: i32,
    color: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || x < 0 || y < 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let ok = {
        let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
        write_pixel_argb(&mut obj, x as u32, y as u32, color)
    };
    if ok {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGetImageEncodersSize(UINT *numEncoders, UINT *size)`.
pub unsafe extern "win64" fn GdipGetImageEncodersSize(
    num_encoders: *mut u32,
    size: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if num_encoders.is_null() || size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    num_encoders.write_unaligned(BUILTIN_CODECS.len() as u32);
    size.write_unaligned(codec_list_buffer_size() as u32);
    STATUS_OK
}

/// `GpStatus GdipGetImageEncoders(UINT numEncoders, UINT size, ImageCodecInfo *encoders)`.
pub unsafe extern "win64" fn GdipGetImageEncoders(
    num_encoders: u32,
    size: u32,
    encoders: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    write_codec_list(num_encoders, size, encoders)
}

/// `GpStatus GdipGetImageDecodersSize(UINT *numDecoders, UINT *size)`.
pub unsafe extern "win64" fn GdipGetImageDecodersSize(
    num_decoders: *mut u32,
    size: *mut u32,
) -> GpStatus {
    GdipGetImageEncodersSize(num_decoders, size)
}

/// `GpStatus GdipGetImageDecoders(UINT numDecoders, UINT size, ImageCodecInfo *decoders)`.
pub unsafe extern "win64" fn GdipGetImageDecoders(
    num_decoders: u32,
    size: u32,
    decoders: *mut c_void,
) -> GpStatus {
    GdipGetImageEncoders(num_decoders, size, decoders)
}

/// `GpStatus GdipSaveImageToFile(GpImage *image, GDIPCONST WCHAR *filename, GDIPCONST CLSID *clsidEncoder, GDIPCONST EncoderParameters *encoderParams)`.
pub unsafe extern "win64" fn GdipSaveImageToFile(
    image: *mut c_void,
    filename: LPCWSTR,
    clsid_encoder: *const [u8; 16],
    encoder_params: *const c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || filename.is_null() || clsid_encoder.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let clsid = clsid_encoder.read_unaligned();
    let Some(codec) = BUILTIN_CODECS.iter().find(|c| c.clsid == clsid) else {
        return STATUS_UNKNOWN_IMAGE_FORMAT;
    };
    let win_path = crate::strings::from_wide(filename);
    if win_path.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return STATUS_GENERIC_ERROR;
    };
    if crate::path::is_protected_host_write(&host_path)
        || crate::path::is_host_private_keystore_path(&host_path)
    {
        return STATUS_ACCESS_DENIED;
    }
    if host_path.is_dir() {
        return STATUS_GENERIC_ERROR;
    }
    if let Some(parent) = host_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return STATUS_GENERIC_ERROR;
        }
    }

    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (width, height, format, rgba) = {
        let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rgba) = materialize_rgba(&obj) else {
            return STATUS_GENERIC_ERROR;
        };
        (obj.width, obj.height, obj.format, rgba)
    };
    let jpeg_quality = if codec.clsid == CLSID_JPEG_CODEC {
        extract_jpeg_quality(encoder_params)
    } else {
        None
    };

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if apple_imageio::encode_rgba_to_file(
            &host_path,
            width,
            height,
            &rgba,
            format,
            codec,
            jpeg_quality,
        ) {
            STATUS_OK
        } else {
            STATUS_GENERIC_ERROR
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (width, height, format, rgba, jpeg_quality);
        STATUS_GENERIC_ERROR
    }
}

// ============================================================================
// GpMatrix Math & Exports (Based on Wine 11.23 dlls/gdiplus/matrix.c)
// ============================================================================

const MATRIX_IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
#[inline]
fn matrix_multiply(left: &[f32; 6], right: &[f32; 6]) -> [f32; 6] {
    [
        left[0] * right[0] + left[1] * right[2],
        left[0] * right[1] + left[1] * right[3],
        left[2] * right[0] + left[3] * right[2],
        left[2] * right[1] + left[3] * right[3],
        left[4] * right[0] + left[5] * right[2] + right[4],
        left[4] * right[1] + left[5] * right[3] + right[5],
    ]
}

#[inline]
fn matrix_det(m: &[f32; 6]) -> f32 {
    m[0] * m[3] - m[1] * m[2]
}

#[inline]
fn matrix_is_invertible_arr(m: &[f32; 6]) -> bool {
    if m[1] == 0.0 && m[2] == 0.0 {
        m[0] != 0.0 && m[3] != 0.0
    } else {
        matrix_det(m).abs() >= 1e-5
    }
}

// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
fn matrix_invert_arr(m: &mut [f32; 6]) -> bool {
    if m[1] == 0.0 && m[2] == 0.0 {
        if m[0] != 0.0 && m[3] != 0.0 {
            m[4] = -m[4] / m[0];
            m[5] = -m[5] / m[3];
            m[0] = 1.0 / m[0];
            m[3] = 1.0 / m[3];
            return true;
        }
        return false;
    }
    let det = matrix_det(m);
    if !(det.abs() >= 1e-5) {
        return false;
    }
    let inv = 1.0 / det;
    let c = *m;
    m[0] = c[3] * inv;
    m[1] = -c[1] * inv;
    m[2] = -c[2] * inv;
    m[3] = c[0] * inv;
    m[4] = (c[2] * c[5] - c[3] * c[4]) * inv;
    m[5] = -(c[0] * c[5] - c[1] * c[4]) * inv;
    true
}

#[inline]
fn matrix_apply_order(cur: &mut [f32; 6], op: &[f32; 6], order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            *cur = matrix_multiply(cur, op);
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            *cur = matrix_multiply(op, cur);
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_translate_arr(m: &mut [f32; 6], dx: f32, dy: f32, order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            m[4] += dx;
            m[5] += dy;
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            m[4] = dx * m[0] + dy * m[2] + m[4];
            m[5] = dx * m[1] + dy * m[3] + m[5];
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_scale_arr(m: &mut [f32; 6], sx: f32, sy: f32, order: u32) -> GpStatus {
    match order {
        MATRIX_ORDER_APPEND => {
            m[0] *= sx;
            m[1] *= sy;
            m[2] *= sx;
            m[3] *= sy;
            m[4] *= sx;
            m[5] *= sy;
            STATUS_OK
        }
        MATRIX_ORDER_PREPEND => {
            m[0] *= sx;
            m[1] *= sx;
            m[2] *= sy;
            m[3] *= sy;
            STATUS_OK
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn matrix_rotate_arr(m: &mut [f32; 6], angle_deg: f32, order: u32) -> GpStatus {
    let rad = (angle_deg as f64).to_radians();
    let (s, c) = (rad.sin() as f32, rad.cos() as f32);
    let rot = [c, s, -s, c, 0.0, 0.0];
    matrix_apply_order(m, &rot, order)
}

fn matrix_shear_arr(m: &mut [f32; 6], sx: f32, sy: f32, order: u32) -> GpStatus {
    let shear = [1.0, sy, sx, 1.0, 0.0, 0.0];
    matrix_apply_order(m, &shear, order)
}

#[inline]
fn matrix_transform_pt(m: &[f32; 6], x: f32, y: f32) -> (f32, f32) {
    (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
}

/// `GpStatus GdipCreateMatrix(GpMatrix **matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateMatrix(matrix: *mut *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_matrix(MATRIX_IDENTITY);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

unsafe extern "win64" fn gdip_create_matrix2_impl(
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_matrix([m11, m12, m21, m22, dx, dy]);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_create_matrix2_impl(f32, f32, f32, f32, f32, f32, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCreateMatrix2(
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
    matrix: *mut *mut c_void,
) -> GpStatus {
    gdip_create_matrix2_impl(m11, m12, m21, m22, dx, dy, matrix)
}

/// `GpStatus GdipCreateMatrix3(const GpRectF *rect, const GpPointF *dstplg, GpMatrix **matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateMatrix3(
    rect: *const GpRectF,
    dstplg: *const GpPointF,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if rect.is_null() || dstplg.is_null() || matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let r = rect.read_unaligned();
    if r.width == 0.0 || r.height == 0.0 {
        return STATUS_INVALID_PARAMETER;
    }
    let p0 = dstplg.read_unaligned();
    let p1 = dstplg.add(1).read_unaligned();
    let p2 = dstplg.add(2).read_unaligned();
    let m11 = (p1.x - p0.x) / r.width;
    let m21 = (p2.x - p0.x) / r.height;
    let dx = p0.x - m11 * r.x - m21 * r.y;
    let m12 = (p1.y - p0.y) / r.width;
    let m22 = (p2.y - p0.y) / r.height;
    let dy = p0.y - m12 * r.x - m22 * r.y;
    let h = insert_matrix([m11, m12, m21, m22, dx, dy]);
    matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateMatrix3I(const GpRect *rect, const GpPoint *dstplg, GpMatrix **matrix)`.
pub unsafe extern "win64" fn GdipCreateMatrix3I(
    rect: *const GpRect,
    dstplg: *const GpPoint,
    matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if rect.is_null() || dstplg.is_null() || matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let r = rect.read_unaligned();
    let rf = GpRectF {
        x: r.x as f32,
        y: r.y as f32,
        width: r.width as f32,
        height: r.height as f32,
    };
    let mut pts = [GpPointF::default(); 3];
    for (i, out_p) in pts.iter_mut().enumerate() {
        let p = dstplg.add(i).read_unaligned();
        out_p.x = p.x as f32;
        out_p.y = p.y as f32;
    }
    GdipCreateMatrix3(&rf, pts.as_ptr(), matrix)
}

/// `GpStatus GdipCloneMatrix(GpMatrix *matrix, GpMatrix **cloneMatrix)`.
pub unsafe extern "win64" fn GdipCloneMatrix(
    matrix: *mut c_void,
    clone_matrix: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || clone_matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let h = insert_matrix(m);
    clone_matrix.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDeleteMatrix(GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipDeleteMatrix(matrix: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(matrix as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGetMatrixElements(const GpMatrix *matrix, REAL *matrixOut)`.
pub unsafe extern "win64" fn GdipGetMatrixElements(
    matrix: *const c_void,
    matrix_out: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || matrix_out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for (i, v) in m.iter().enumerate() {
        matrix_out.add(i).write_unaligned(*v);
    }
    STATUS_OK
}

unsafe extern "win64" fn gdip_set_matrix_elements_impl(
    matrix: *mut c_void,
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *m = [m11, m12, m21, m22, dx, dy];
    STATUS_OK
}
crate::win64_bridge!(fn gdip_set_matrix_elements_impl(*mut c_void, f32, f32, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipSetMatrixElements(
    matrix: *mut c_void,
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
) -> GpStatus {
    gdip_set_matrix_elements_impl(matrix, m11, m12, m21, m22, dx, dy)
}

/// `GpStatus GdipMultiplyMatrix(GpMatrix *matrix, const GpMatrix *matrix2, GpMatrixOrder order)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipMultiplyMatrix(
    matrix: *mut c_void,
    matrix2: *const c_void,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || matrix2.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m2) = map.get(&(matrix2 as usize)).copied() else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(m1) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_apply_order(m1, &m2, order)
}

/// `GpStatus GdipInvertMatrix(GpMatrix *matrix)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipInvertMatrix(matrix: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if matrix_invert_arr(m) {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipIsMatrixInvertible(const GpMatrix *matrix, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixInvertible(
    matrix: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if matrix_is_invertible_arr(&m) { 1 } else { 0 });
    STATUS_OK
}

/// `GpStatus GdipIsMatrixEqual(const GpMatrix *matrix, const GpMatrix *matrix2, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixEqual(
    matrix: *const c_void,
    matrix2: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || matrix2.is_null() || result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(m1), Some(m2)) = (map.get(&(matrix as usize)), map.get(&(matrix2 as usize))) else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if m1 == m2 { 1 } else { 0 });
    STATUS_OK
}

/// `GpStatus GdipIsMatrixIdentity(const GpMatrix *matrix, BOOL *result)`.
pub unsafe extern "win64" fn GdipIsMatrixIdentity(
    matrix: *const c_void,
    result: *mut BOOL,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    result.write_unaligned(if m == MATRIX_IDENTITY { 1 } else { 0 });
    STATUS_OK
}

unsafe extern "win64" fn gdip_translate_matrix_impl(
    matrix: *mut c_void,
    offset_x: f32,
    offset_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_translate_arr(m, offset_x, offset_y, order)
}
crate::win64_bridge!(fn gdip_translate_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipTranslateMatrix(
    matrix: *mut c_void,
    offset_x: f32,
    offset_y: f32,
    order: u32,
) -> GpStatus {
    gdip_translate_matrix_impl(matrix, offset_x, offset_y, order)
}

unsafe extern "win64" fn gdip_scale_matrix_impl(
    matrix: *mut c_void,
    scale_x: f32,
    scale_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_scale_arr(m, scale_x, scale_y, order)
}
crate::win64_bridge!(fn gdip_scale_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipScaleMatrix(
    matrix: *mut c_void,
    scale_x: f32,
    scale_y: f32,
    order: u32,
) -> GpStatus {
    gdip_scale_matrix_impl(matrix, scale_x, scale_y, order)
}

unsafe extern "win64" fn gdip_rotate_matrix_impl(
    matrix: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_rotate_arr(m, angle, order)
}
crate::win64_bridge!(fn gdip_rotate_matrix_impl(*mut c_void, f32, u32) -> GpStatus);

pub unsafe fn GdipRotateMatrix(matrix: *mut c_void, angle: f32, order: u32) -> GpStatus {
    gdip_rotate_matrix_impl(matrix, angle, order)
}

unsafe extern "win64" fn gdip_shear_matrix_impl(
    matrix: *mut c_void,
    shear_x: f32,
    shear_y: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    matrix_shear_arr(m, shear_x, shear_y, order)
}
crate::win64_bridge!(fn gdip_shear_matrix_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipShearMatrix(
    matrix: *mut c_void,
    shear_x: f32,
    shear_y: f32,
    order: u32,
) -> GpStatus {
    gdip_shear_matrix_impl(matrix, shear_x, shear_y, order)
}

/// `GpStatus GdipTransformMatrixPoints(GpMatrix *matrix, GpPointF *pts, INT count)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipTransformMatrixPoints(
    matrix: *mut c_void,
    pts: *mut GpPointF,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || pts.is_null() || count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let (nx, ny) = matrix_transform_pt(&m, p.x, p.y);
        pts.add(i).write_unaligned(GpPointF { x: nx, y: ny });
    }
    STATUS_OK
}

/// `GpStatus GdipTransformMatrixPointsI(GpMatrix *matrix, GpPoint *pts, INT count)`.
pub unsafe extern "win64" fn GdipTransformMatrixPointsI(
    matrix: *mut c_void,
    pts: *mut GpPoint,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || pts.is_null() || count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let (nx, ny) = matrix_transform_pt(&m, p.x as f32, p.y as f32);
        pts.add(i).write_unaligned(GpPoint {
            x: nx.round() as i32,
            y: ny.round() as i32,
        });
    }
    STATUS_OK
}

/// `GpStatus GdipVectorTransformMatrixPoints(GpMatrix *matrix, GpPointF *pts, INT count)`.
// Based on Wine 11.23 dlls/gdiplus/matrix.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipVectorTransformMatrixPoints(
    matrix: *mut c_void,
    pts: *mut GpPointF,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || pts.is_null() || count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        pts.add(i).write_unaligned(GpPointF {
            x: p.x * m[0] + p.y * m[2],
            y: p.x * m[1] + p.y * m[3],
        });
    }
    STATUS_OK
}

/// `GpStatus GdipVectorTransformMatrixPointsI(GpMatrix *matrix, GpPoint *pts, INT count)`.
pub unsafe extern "win64" fn GdipVectorTransformMatrixPointsI(
    matrix: *mut c_void,
    pts: *mut GpPoint,
    count: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() || pts.is_null() || count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    for i in 0..count as usize {
        let p = pts.add(i).read_unaligned();
        let x = p.x as f32;
        let y = p.y as f32;
        pts.add(i).write_unaligned(GpPoint {
            x: (x * m[0] + y * m[2]).round() as i32,
            y: (x * m[1] + y * m[3]).round() as i32,
        });
    }
    STATUS_OK
}

// ============================================================================
// Image / Bitmap Queries, LockBits, CreateHBITMAP, RotateFlip, CloneBitmapArea
// (Based on Wine 11.23 dlls/gdiplus/image.c, LGPL-2.1-or-later)
// ============================================================================

fn format_is_writable(fmt: PixelFormat) -> bool {
    matches!(
        fmt,
        PIXEL_FORMAT_32BPP_ARGB
            | PIXEL_FORMAT_32BPP_PARGB
            | PIXEL_FORMAT_32BPP_RGB
            | PIXEL_FORMAT_24BPP_RGB
            | PIXEL_FORMAT_16BPP_RGB555
            | PIXEL_FORMAT_16BPP_RGB565
            | PIXEL_FORMAT_16BPP_ARGB1555
    )
}

fn decode_pixel_from_row(fmt: PixelFormat, row: &[u8], x: usize) -> Option<u32> {
    let (r, g, b, a) = match fmt {
        PIXEL_FORMAT_32BPP_ARGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], row[o + 3])
        }
        PIXEL_FORMAT_32BPP_PARGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            let a = row[o + 3];
            if a == 0 {
                (0, 0, 0, 0)
            } else if a == 255 {
                (row[o + 2], row[o + 1], row[o], 255)
            } else {
                let a32 = a as u32;
                (
                    (((row[o + 2] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    (((row[o + 1] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    (((row[o] as u32) * 255 + a32 / 2) / a32).min(255) as u8,
                    a,
                )
            }
        }
        PIXEL_FORMAT_32BPP_RGB => {
            let o = x.checked_mul(4)?;
            if o + 4 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], 0xFF)
        }
        PIXEL_FORMAT_24BPP_RGB => {
            let o = x.checked_mul(3)?;
            if o + 3 > row.len() {
                return None;
            }
            (row[o + 2], row[o + 1], row[o], 0xFF)
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 11) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x3F) * 255 + 31) / 63) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                0xFF,
            )
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            let o = x.checked_mul(2)?;
            if o + 2 > row.len() {
                return None;
            }
            let v = u16::from_le_bytes([row[o], row[o + 1]]);
            (
                ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8,
                ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8,
                (((v & 0x1F) * 255 + 15) / 31) as u8,
                if (v & 0x8000) != 0 { 0xFF } else { 0 },
            )
        }
        PIXEL_FORMAT_8BPP_INDEXED => {
            if x >= row.len() {
                return None;
            }
            (row[x], row[x], row[x], 0xFF)
        }
        PIXEL_FORMAT_1BPP_INDEXED => {
            if x / 8 >= row.len() {
                return None;
            }
            let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
            let v = if bit != 0 { 0xFF } else { 0 };
            (v, v, v, 0xFF)
        }
        _ => return None,
    };
    Some(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

fn encode_pixel_to_row(fmt: PixelFormat, row: &mut [u8], x: usize, argb: u32) -> bool {
    let a = ((argb >> 24) & 0xFF) as u8;
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    match fmt {
        PIXEL_FORMAT_32BPP_ARGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            row[o + 3] = a;
            true
        }
        PIXEL_FORMAT_32BPP_PARGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            let a32 = a as u32;
            row[o] = ((b as u32 * a32 + 127) / 255) as u8;
            row[o + 1] = ((g as u32 * a32 + 127) / 255) as u8;
            row[o + 2] = ((r as u32 * a32 + 127) / 255) as u8;
            row[o + 3] = a;
            true
        }
        PIXEL_FORMAT_32BPP_RGB => {
            let Some(o) = x.checked_mul(4) else {
                return false;
            };
            if o + 4 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            row[o + 3] = 0xFF;
            true
        }
        PIXEL_FORMAT_24BPP_RGB => {
            let Some(o) = x.checked_mul(3) else {
                return false;
            };
            if o + 3 > row.len() {
                return false;
            }
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
            true
        }
        PIXEL_FORMAT_16BPP_RGB555 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let v = (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        PIXEL_FORMAT_16BPP_RGB565 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let v = (((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        PIXEL_FORMAT_16BPP_ARGB1555 => {
            let Some(o) = x.checked_mul(2) else {
                return false;
            };
            if o + 2 > row.len() {
                return false;
            }
            let a1 = if a >= 128 { 0x8000u16 } else { 0 };
            let v = a1 | (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3);
            row[o..o + 2].copy_from_slice(&v.to_le_bytes());
            true
        }
        _ => false,
    }
}

/// Based on Wine 11.23 dlls/gdiplus/image.c `blend_argb_no_bkgnd_alpha` (LGPL-2.1-or-later).
#[inline]
fn blend_argb_no_bkgnd_alpha(premul_src: u32, bkgnd: u32) -> u32 {
    let b = premul_src & 0xFF;
    let g = (premul_src >> 8) & 0xFF;
    let r = (premul_src >> 16) & 0xFF;
    let alpha = (premul_src >> 24) & 0xFF;
    let inv = 255 - alpha;
    let ob = (b + ((bkgnd & 0xFF) * inv + 127) / 255).min(255);
    let og = (g + (((bkgnd >> 8) & 0xFF) * inv + 127) / 255).min(255);
    let or = (r + (((bkgnd >> 16) & 0xFF) * inv + 127) / 255).min(255);
    (alpha << 24) | (or << 16) | (og << 8) | ob
}

fn copy_image_rect_to_raw_buf(
    img: &GpImageObj,
    rect: GpRect,
    dst_fmt: PixelFormat,
    dst_scan0: usize,
    dst_stride: isize,
    use_guest_io: bool,
) -> bool {
    let Some(dst_bpp) = pixel_format_bpp(dst_fmt) else {
        return false;
    };
    let Some(dst_row_bytes) = min_row_bytes(rect.width as u32, dst_bpp) else {
        return false;
    };
    let Some(src_bpp) = pixel_format_bpp(img.format) else {
        return false;
    };
    let Some(src_full_row_bytes) = min_row_bytes(img.width, src_bpp) else {
        return false;
    };
    let mut src_row = vec![0u8; src_full_row_bytes];
    let mut dst_row = vec![0u8; dst_row_bytes];

    for ry in 0..rect.height as u32 {
        let sy = (rect.y as u32) + ry;
        if !read_scanline(img, sy, src_full_row_bytes, &mut src_row) {
            return false;
        }
        if img.format == dst_fmt && src_bpp >= 8 {
            let bpx = (src_bpp / 8) as usize;
            let src_off = (rect.x as usize) * bpx;
            dst_row.copy_from_slice(&src_row[src_off..src_off + dst_row_bytes]);
        } else {
            for rx in 0..rect.width as usize {
                let sx = (rect.x as usize) + rx;
                let Some(argb) = decode_pixel_from_row(img.format, &src_row, sx) else {
                    return false;
                };
                if !encode_pixel_to_row(dst_fmt, &mut dst_row, rx, argb) {
                    return false;
                }
            }
        }
        let delta = (ry as i128) * (dst_stride as i128);
        let Ok(addr) = u64::try_from((dst_scan0 as i128) + delta) else {
            return false;
        };
        if use_guest_io {
            if unsafe {
                crate::kernel32::memory::write_guest_io_bytes(addr as usize as *mut u8, &dst_row)
            }
            .is_err()
            {
                return false;
            }
        } else {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    dst_row.as_ptr(),
                    addr as usize as *mut u8,
                    dst_row_bytes,
                );
            }
        }
    }
    true
}

fn copy_raw_buf_to_image_rect(
    img: &mut GpImageObj,
    rect: GpRect,
    src_fmt: PixelFormat,
    src_scan0: usize,
    src_stride: isize,
) -> bool {
    let Some(src_bpp) = pixel_format_bpp(src_fmt) else {
        return false;
    };
    let Some(src_row_bytes) = min_row_bytes(rect.width as u32, src_bpp) else {
        return false;
    };
    let mut src_row = vec![0u8; src_row_bytes];
    for ry in 0..rect.height as u32 {
        let delta = (ry as i128) * (src_stride as i128);
        let Ok(addr) = u64::try_from((src_scan0 as i128) + delta) else {
            return false;
        };
        if !crate::crash::safe_read(addr, &mut src_row) {
            return false;
        }
        let dy = (rect.y as u32) + ry;
        for rx in 0..rect.width as u32 {
            let Some(argb) = decode_pixel_from_row(src_fmt, &src_row, rx as usize) else {
                return false;
            };
            if !write_pixel_argb(img, (rect.x as u32) + rx, dy, argb) {
                return false;
            }
        }
    }
    true
}

/// `GpStatus GdipGetImageDimension(GpImage *image, REAL *width, REAL *height)`.
pub unsafe extern "win64" fn GdipGetImageDimension(
    image: *mut c_void,
    width: *mut f32,
    height: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || width.is_null() || height.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    width.write_unaligned(obj.width as f32);
    height.write_unaligned(obj.height as f32);
    STATUS_OK
}

/// `GpStatus GdipGetImageType(GpImage *image, ImageType *type)`.
pub unsafe extern "win64" fn GdipGetImageType(image: *mut c_void, ty: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || ty.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if get_image(image).is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    ty.write_unaligned(IMAGE_TYPE_BITMAP);
    STATUS_OK
}

/// `GpStatus GdipGetImageHorizontalResolution(GpImage *image, REAL *resolution)`.
pub unsafe extern "win64" fn GdipGetImageHorizontalResolution(
    image: *mut c_void,
    resolution: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || resolution.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let res = entry.lock().unwrap_or_else(|e| e.into_inner()).xres;
    resolution.write_unaligned(res);
    STATUS_OK
}

/// `GpStatus GdipGetImageVerticalResolution(GpImage *image, REAL *resolution)`.
pub unsafe extern "win64" fn GdipGetImageVerticalResolution(
    image: *mut c_void,
    resolution: *mut f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || resolution.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let res = entry.lock().unwrap_or_else(|e| e.into_inner()).yres;
    resolution.write_unaligned(res);
    STATUS_OK
}

unsafe extern "win64" fn gdip_bitmap_set_resolution_impl(
    bitmap: *mut c_void,
    xdpi: f32,
    ydpi: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || xdpi <= 0.0 || ydpi <= 0.0 || !xdpi.is_finite() || !ydpi.is_finite() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    obj.xres = xdpi;
    obj.yres = ydpi;
    STATUS_OK
}
crate::win64_bridge!(fn gdip_bitmap_set_resolution_impl(*mut c_void, f32, f32) -> GpStatus);

pub unsafe fn GdipBitmapSetResolution(bitmap: *mut c_void, xdpi: f32, ydpi: f32) -> GpStatus {
    gdip_bitmap_set_resolution_impl(bitmap, xdpi, ydpi)
}

/// `GpStatus GdipGetImageBounds(GpImage *image, GpRectF *srcRect, GpUnit *srcUnit)`.
pub unsafe extern "win64" fn GdipGetImageBounds(
    image: *mut c_void,
    src_rect: *mut GpRectF,
    src_unit: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || src_rect.is_null() || src_unit.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    src_rect.write_unaligned(GpRectF {
        x: 0.0,
        y: 0.0,
        width: obj.width as f32,
        height: obj.height as f32,
    });
    src_unit.write_unaligned(UNIT_PIXEL);
    STATUS_OK
}

/// `GpStatus GdipGetImageFlags(GpImage *image, UINT *flags)`.
pub unsafe extern "win64" fn GdipGetImageFlags(image: *mut c_void, flags: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || flags.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let f = entry.lock().unwrap_or_else(|e| e.into_inner()).flags;
    flags.write_unaligned(f);
    STATUS_OK
}

/// `GpStatus GdipBitmapLockBits(GpBitmap *bitmap, const GpRect *rect, UINT flags, PixelFormat format, BitmapData *lockedBitmapData)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipBitmapLockBits(
    bitmap: *mut c_void,
    rect: *const GpRect,
    flags: u32,
    format: PixelFormat,
    locked_data: *mut BitmapData,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || locked_data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(bpp) = pixel_format_bpp(format) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if obj.lock_state.is_some() {
        return STATUS_WRONG_STATE;
    }
    let act_rect = if !rect.is_null() {
        let r = rect.read_unaligned();
        if r.x < 0
            || r.y < 0
            || r.width <= 0
            || r.height <= 0
            || (r.x as u64) + (r.width as u64) > obj.width as u64
            || (r.y as u64) + (r.height as u64) > obj.height as u64
        {
            return STATUS_INVALID_PARAMETER;
        }
        r
    } else {
        GpRect {
            x: 0,
            y: 0,
            width: obj.width as i32,
            height: obj.height as i32,
        }
    };

    let user_buf = (flags & IMAGE_LOCK_MODE_USER_INPUT_BUF) != 0;

    // Fast direct-reference lock when Owned backing already matches format.
    if !user_buf && obj.format == format && bpp >= 8 {
        if let PixelBacking::Owned {
            ref mut bytes,
            stride,
        } = obj.backing
        {
            let bpx = (bpp / 8) as usize;
            let off = (act_rect.y as usize) * stride + (act_rect.x as usize) * bpx;
            let scan0 = bytes.as_mut_ptr().add(off);
            locked_data.write_unaligned(BitmapData {
                width: act_rect.width as u32,
                height: act_rect.height as u32,
                stride: stride as i32,
                pixel_format: format,
                scan0,
                reserved: flags as usize,
            });
            obj.lock_state = Some(BitmapLockState {
                mode: flags | IMAGE_LOCK_MODE_READ,
                rect: act_rect,
                staging: None,
                direct: true,
            });
            return STATUS_OK;
        }
    }

    // Verify format convertibility when reading or writing.
    if (flags & IMAGE_LOCK_MODE_READ) != 0 && obj.format != format && !format_is_writable(format) {
        return STATUS_NOT_IMPLEMENTED;
    }
    if (flags & IMAGE_LOCK_MODE_WRITE) != 0 && !format_is_writable(obj.format) {
        return STATUS_NOT_IMPLEMENTED;
    }

    let Some(min_row) = min_row_bytes(act_rect.width as u32, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };

    if user_buf {
        let caller = locked_data.read_unaligned();
        if caller.scan0.is_null()
            || caller.stride == 0
            || (caller.stride.unsigned_abs() as usize) < min_row
        {
            return STATUS_INVALID_PARAMETER;
        }
        if (flags & IMAGE_LOCK_MODE_READ) != 0
            && !copy_image_rect_to_raw_buf(
                &obj,
                act_rect,
                format,
                caller.scan0 as usize,
                caller.stride as isize,
                true,
            )
        {
            return STATUS_GENERIC_ERROR;
        }
        locked_data.write_unaligned(BitmapData {
            width: act_rect.width as u32,
            height: act_rect.height as u32,
            stride: caller.stride,
            pixel_format: format,
            scan0: caller.scan0,
            reserved: flags as usize,
        });
        obj.lock_state = Some(BitmapLockState {
            mode: flags | IMAGE_LOCK_MODE_READ,
            rect: act_rect,
            staging: None,
            direct: false,
        });
        return STATUS_OK;
    }

    let Some(lock_stride) = aligned_stride(act_rect.width as u32, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(total) = lock_stride.checked_mul(act_rect.height as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if total > MAX_OWNED_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }
    let mut staging = vec![0u8; total].into_boxed_slice();
    let scan0 = staging.as_mut_ptr();

    if (flags & IMAGE_LOCK_MODE_READ) != 0
        && !copy_image_rect_to_raw_buf(
            &obj,
            act_rect,
            format,
            scan0 as usize,
            lock_stride as isize,
            false,
        )
    {
        return STATUS_GENERIC_ERROR;
    }

    locked_data.write_unaligned(BitmapData {
        width: act_rect.width as u32,
        height: act_rect.height as u32,
        stride: lock_stride as i32,
        pixel_format: format,
        scan0,
        reserved: flags as usize,
    });
    obj.lock_state = Some(BitmapLockState {
        mode: flags | IMAGE_LOCK_MODE_READ,
        rect: act_rect,
        staging: Some(staging),
        direct: false,
    });
    STATUS_OK
}

/// `GpStatus GdipBitmapUnlockBits(GpBitmap *bitmap, BitmapData *lockedBitmapData)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipBitmapUnlockBits(
    bitmap: *mut c_void,
    locked_data: *mut BitmapData,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || locked_data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lock_state) = obj.lock_state.take() else {
        return STATUS_WRONG_STATE;
    };
    let data = locked_data.read_unaligned();
    let write_back =
        ((data.reserved as u32) & IMAGE_LOCK_MODE_WRITE) != 0 || (lock_state.mode & IMAGE_LOCK_MODE_WRITE) != 0;
    if !write_back || lock_state.direct {
        return STATUS_OK;
    }
    if data.scan0.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ok = copy_raw_buf_to_image_rect(
        &mut obj,
        lock_state.rect,
        data.pixel_format,
        data.scan0 as usize,
        data.stride as isize,
    );
    drop(lock_state.staging);
    if ok {
        STATUS_OK
    } else {
        STATUS_GENERIC_ERROR
    }
}

/// `GpStatus GdipCreateHBITMAPFromBitmap(GpBitmap *bitmap, HBITMAP *hbmReturn, ARGB background)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipCreateHBITMAPFromBitmap(
    bitmap: *mut c_void,
    hbm_return: *mut usize,
    background: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if bitmap.is_null() || hbm_return.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    hbm_return.write_unaligned(0);
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    let (w, h) = (obj.width, obj.height);
    if w == 0 || h == 0 {
        return STATUS_GENERIC_ERROR;
    }

    let mut bih = [0u8; 40];
    bih[0..4].copy_from_slice(&40u32.to_le_bytes());
    bih[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    bih[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // bottom-up 32bpp DIB
    bih[12..14].copy_from_slice(&1u16.to_le_bytes());
    bih[14..16].copy_from_slice(&32u16.to_le_bytes());

    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm = crate::misc::gdi32::CreateDIBSection(
        0,
        bih.as_ptr(),
        0,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if hbm == 0 || bits.is_null() {
        return STATUS_GENERIC_ERROR;
    }

    let dst_bytes = bits as *mut u8;
    let row_bytes = (w as usize) * 4;
    let blend_bg = (background & 0x00FF_FFFF) != 0;
    for y in 0..h {
        let dst_row = dst_bytes.add(((h - 1 - y) as usize) * row_bytes);
        for x in 0..w {
            let Some(argb) = read_pixel_argb(&obj, x, y) else {
                crate::misc::gdi32::DeleteObject(hbm);
                return STATUS_GENERIC_ERROR;
            };
            let a = (argb >> 24) & 0xFF;
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
            let rp = (r * a + 127) / 255;
            let gp = (g * a + 127) / 255;
            let bp = (b * a + 127) / 255;
            let mut px = (a << 24) | (rp << 16) | (gp << 8) | bp;
            if blend_bg && a < 255 {
                px = blend_argb_no_bkgnd_alpha(px, background);
            }
            (dst_row.add((x as usize) * 4) as *mut u32).write_unaligned(px);
        }
    }

    hbm_return.write_unaligned(hbm);
    STATUS_OK
}

/// `GpStatus GdipImageRotateFlip(GpImage *image, RotateFlipType rfType)`.
// Based on Wine 11.23 dlls/gdiplus/image.c (LGPL-2.1-or-later)
pub unsafe extern "win64" fn GdipImageRotateFlip(image: *mut c_void, rf_type: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || rf_type > 7 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut obj = entry.lock().unwrap_or_else(|e| e.into_inner());
    if obj.lock_state.is_some() {
        return STATUS_WRONG_STATE;
    }
    let Some(bpp) = pixel_format_bpp(obj.format) else {
        return STATUS_NOT_IMPLEMENTED;
    };
    let rotate_90 = (rf_type & 1) != 0;
    let (src_w, src_h) = (obj.width, obj.height);
    let (dst_w, dst_h) = if rotate_90 {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let Some(src_row_bytes) = min_row_bytes(src_w, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(dst_stride) = aligned_stride(dst_w, bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(total) = dst_stride.checked_mul(dst_h as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if total > MAX_OWNED_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }

    // Snapshot source scanlines once (fault-safe for External scan0).
    let mut src_rows = vec![0u8; src_row_bytes * (src_h as usize)];
    for y in 0..src_h {
        let off = (y as usize) * src_row_bytes;
        if !read_scanline(&obj, y, src_row_bytes, &mut src_rows[off..off + src_row_bytes]) {
            return STATUS_GENERIC_ERROR;
        }
    }

    let mut dst_bytes = vec![0u8; total];
    let bpx = (bpp / 8) as usize;
    for dy in 0..dst_h {
        let dst_row_off = (dy as usize) * dst_stride;
        for dx in 0..dst_w {
            // Rotate clockwise by (rf_type & 3) * 90 deg, then flip horizontally if (rf_type & 4) != 0.
            let (sx, sy) = match rf_type {
                0 => (dx, dy),
                1 => (dy, src_h - 1 - dx),
                2 => (src_w - 1 - dx, src_h - 1 - dy),
                3 => (src_w - 1 - dy, dx),
                4 => (src_w - 1 - dx, dy),
                5 => (dy, dx),
                6 => (dx, src_h - 1 - dy),
                7 => (src_w - 1 - dy, src_h - 1 - dx),
                _ => unreachable!(),
            };
            let src_row_off = (sy as usize) * src_row_bytes;
            if bpp == 1 {
                let bit = (src_rows[src_row_off + (sx as usize) / 8] >> (7 - (sx % 8))) & 1;
                if bit != 0 {
                    dst_bytes[dst_row_off + (dx as usize) / 8] |= 1u8 << (7 - (dx % 8));
                }
            } else {
                let s = src_row_off + (sx as usize) * bpx;
                let d = dst_row_off + (dx as usize) * bpx;
                dst_bytes[d..d + bpx].copy_from_slice(&src_rows[s..s + bpx]);
            }
        }
    }

    obj.width = dst_w;
    obj.height = dst_h;
    obj.raw_format = IMAGE_FORMAT_MEMORY_BMP;
    obj.backing = PixelBacking::Owned {
        bytes: dst_bytes,
        stride: dst_stride,
    };
    STATUS_OK
}

unsafe extern "win64" fn gdip_clone_bitmap_area_impl(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if dst_bitmap.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    dst_bitmap.write_unaligned(std::ptr::null_mut());
    if src_bitmap.is_null()
        || !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(src_bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    let src = entry.lock().unwrap_or_else(|e| e.into_inner());
    if x < 0.0
        || y < 0.0
        || width <= 0.0
        || height <= 0.0
        || x + width > src.width as f32
        || y + height > src.height as f32
    {
        return STATUS_INVALID_PARAMETER;
    }
    let ax = x.round() as i32;
    let ay = y.round() as i32;
    let aw = width.round() as i32;
    let ah = height.round() as i32;
    if aw <= 0
        || ah <= 0
        || ax < 0
        || ay < 0
        || (ax as u32) + (aw as u32) > src.width
        || (ay as u32) + (ah as u32) > src.height
    {
        return STATUS_INVALID_PARAMETER;
    }
    let dst_fmt = if format == PIXEL_FORMAT_DONT_CARE {
        src.format
    } else {
        format
    };
    let Some(dst_bpp) = pixel_format_bpp(dst_fmt) else {
        return STATUS_INVALID_PARAMETER;
    };
    if dst_fmt != src.format && !format_is_writable(dst_fmt) {
        return STATUS_NOT_IMPLEMENTED;
    }
    let Some(dst_stride) = aligned_stride(aw as u32, dst_bpp) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(total) = dst_stride.checked_mul(ah as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if total > MAX_OWNED_BYTES {
        return STATUS_OUT_OF_MEMORY;
    }
    let mut dst_bytes = vec![0u8; total];
    let rect = GpRect {
        x: ax,
        y: ay,
        width: aw,
        height: ah,
    };
    if !copy_image_rect_to_raw_buf(
        &src,
        rect,
        dst_fmt,
        dst_bytes.as_mut_ptr() as usize,
        dst_stride as isize,
        false,
    ) {
        return STATUS_GENERIC_ERROR;
    }
    let mut cloned = GpImageObj::new(
        aw as u32,
        ah as u32,
        dst_fmt,
        src.raw_format,
        PixelBacking::Owned {
            bytes: dst_bytes,
            stride: dst_stride,
        },
    );
    cloned.xres = src.xres;
    cloned.yres = src.yres;
    drop(src);
    let h = insert_image(cloned);
    dst_bitmap.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_clone_bitmap_area_impl(f32, f32, f32, f32, PixelFormat, *mut c_void, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCloneBitmapArea(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    gdip_clone_bitmap_area_impl(x, y, width, height, format, src_bitmap, dst_bitmap)
}

/// `GpStatus GdipCloneBitmapAreaI(INT x, INT y, INT width, INT height, PixelFormat format, GpBitmap *srcBitmap, GpBitmap **dstBitmap)`.
pub unsafe extern "win64" fn GdipCloneBitmapAreaI(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: PixelFormat,
    src_bitmap: *mut c_void,
    dst_bitmap: *mut *mut c_void,
) -> GpStatus {
    gdip_clone_bitmap_area_impl(
        x as f32,
        y as f32,
        width as f32,
        height as f32,
        format,
        src_bitmap,
        dst_bitmap,
    )
}

// ============================================================================
// Graphics, SolidBrush, Pen & 2D Software Rasterizer
// (Based on Wine 11.23 dlls/gdiplus/{graphics.c,brush.c,pen.c}, LGPL-2.1-or-later)
// ============================================================================

#[inline]
fn alpha_blend_argb(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        return 0;
    }
    let denom = out_a * 255;
    let half = denom / 2;
    let or = ((sr * sa * 255 + dr * da * inv_sa + half) / denom).min(255);
    let og = ((sg * sa * 255 + dg * da * inv_sa + half) / denom).min(255);
    let ob = ((sb * sa * 255 + db * da * inv_sa + half) / denom).min(255);
    (out_a << 24) | (or << 16) | (og << 8) | ob
}

fn target_bounds(target: &GraphicsTarget) -> (i32, i32, i32, i32) {
    match target {
        GraphicsTarget::Image(entry) => {
            let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
            (0, 0, obj.width as i32, obj.height as i32)
        }
        GraphicsTarget::Hdc(hdc) => {
            let mut rc = crate::misc::gdi32::GdiRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let res = unsafe { crate::misc::gdi32::GetClipBox(*hdc, &mut rc) };
            if res > 0 {
                (rc.left, rc.top, rc.right, rc.bottom)
            } else {
                (0, 0, 0, 0)
            }
        }
    }
}

#[inline]
fn argb_to_colorref(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xFF;
    let g = (argb >> 8) & 0xFF;
    let b = argb & 0xFF;
    (b << 16) | (g << 8) | r
}

#[inline]
fn colorref_to_opaque_argb(cref: u32) -> u32 {
    let r = cref & 0xFF;
    let g = (cref >> 8) & 0xFF;
    let b = (cref >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn plot_hdc_pixel(hdc: usize, x: i32, y: i32, src: u32, replace: bool) {
    let out = if replace || ((src >> 24) & 0xFF) == 255 {
        src
    } else {
        let existing = unsafe { crate::misc::gdi32::GetPixel(hdc, x, y) };
        let dst = if existing == 0xFFFF_FFFF {
            0xFF00_0000
        } else {
            colorref_to_opaque_argb(existing)
        };
        alpha_blend_argb(dst, src)
    };
    unsafe {
        crate::misc::gdi32::SetPixel(hdc, x, y, argb_to_colorref(out));
    }
}

fn fill_rect_on_graphics(
    g: &GpGraphicsObj,
    color: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    replace: bool,
) {
    if w <= 0.0 || h <= 0.0 || (!replace && ((color >> 24) & 0xFF) == 0) {
        return;
    }
    let (bl, bt, br, bb) = target_bounds(&g.target);
    if bl >= br || bt >= bb {
        return;
    }
    let m = g.world_transform;
    let corners = [
        matrix_transform_pt(&m, x, y),
        matrix_transform_pt(&m, x + w, y),
        matrix_transform_pt(&m, x + w, y + h),
        matrix_transform_pt(&m, x, y + h),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32;
    let x0 = min_x.max(bl);
    let y0 = min_y.max(bt);
    let x1 = max_x.min(br);
    let y1 = max_y.min(bb);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let mut inv = m;
    if !matrix_invert_arr(&mut inv) {
        return;
    }
    let axis_aligned = m[1] == 0.0 && m[2] == 0.0;

    match &g.target {
        GraphicsTarget::Image(entry) => {
            let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
            for py in y0..y1 {
                for px in x0..x1 {
                    let inside = if axis_aligned {
                        true
                    } else {
                        let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                        lx >= x && lx < x + w && ly >= y && ly < y + h
                    };
                    if inside {
                        let out = if replace || ((color >> 24) & 0xFF) == 255 {
                            color
                        } else {
                            let dst = read_pixel_argb(&img, px as u32, py as u32).unwrap_or(0);
                            alpha_blend_argb(dst, color)
                        };
                        write_pixel_argb(&mut img, px as u32, py as u32, out);
                    }
                }
            }
        }
        GraphicsTarget::Hdc(hdc) => {
            for py in y0..y1 {
                for px in x0..x1 {
                    let inside = if axis_aligned {
                        true
                    } else {
                        let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                        lx >= x && lx < x + w && ly >= y && ly < y + h
                    };
                    if inside {
                        plot_hdc_pixel(*hdc, px, py, color, replace);
                    }
                }
            }
        }
    }
}

fn draw_line_on_graphics(
    g: &GpGraphicsObj,
    color: u32,
    pen_width: f32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) {
    if ((color >> 24) & 0xFF) == 0 {
        return;
    }
    let (bl, bt, br, bb) = target_bounds(&g.target);
    if bl >= br || bt >= bb {
        return;
    }
    let m = g.world_transform;
    let (ax, ay) = matrix_transform_pt(&m, x1, y1);
    let (bx, by) = matrix_transform_pt(&m, x2, y2);
    let scale = (((m[0] * m[0] + m[1] * m[1]).sqrt() + (m[2] * m[2] + m[3] * m[3]).sqrt()) * 0.5)
        .max(1e-3);
    let eff_w = (pen_width.max(1.0)) * scale;

    if eff_w <= 1.5 {
        // Bresenham line rasterization (inclusive endpoints).
        let mut ix0 = ax.round() as i32;
        let mut iy0 = ay.round() as i32;
        let ix1 = bx.round() as i32;
        let iy1 = by.round() as i32;
        let dx = (ix1 - ix0).abs();
        let dy = -(iy1 - iy0).abs();
        let sx = if ix0 < ix1 { 1 } else { -1 };
        let sy = if iy0 < iy1 { 1 } else { -1 };
        let mut err = dx + dy;
        let max_steps = (dx - dy).saturating_add(2);
        match &g.target {
            GraphicsTarget::Image(entry) => {
                let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
                for _ in 0..max_steps {
                    if ix0 >= bl && ix0 < br && iy0 >= bt && iy0 < bb {
                        let out = if ((color >> 24) & 0xFF) == 255 {
                            color
                        } else {
                            let dst = read_pixel_argb(&img, ix0 as u32, iy0 as u32).unwrap_or(0);
                            alpha_blend_argb(dst, color)
                        };
                        write_pixel_argb(&mut img, ix0 as u32, iy0 as u32, out);
                    }
                    if ix0 == ix1 && iy0 == iy1 {
                        break;
                    }
                    let e2 = 2 * err;
                    if e2 >= dy {
                        err += dy;
                        ix0 += sx;
                    }
                    if e2 <= dx {
                        err += dx;
                        iy0 += sy;
                    }
                }
            }
            GraphicsTarget::Hdc(hdc) => {
                for _ in 0..max_steps {
                    if ix0 >= bl && ix0 < br && iy0 >= bt && iy0 < bb {
                        plot_hdc_pixel(*hdc, ix0, iy0, color, false);
                    }
                    if ix0 == ix1 && iy0 == iy1 {
                        break;
                    }
                    let e2 = 2 * err;
                    if e2 >= dy {
                        err += dy;
                        ix0 += sx;
                    }
                    if e2 <= dx {
                        err += dx;
                        iy0 += sy;
                    }
                }
            }
        }
    } else {
        // Thick segment capsule rasterization.
        let half = eff_w * 0.5;
        let half_sq = half * half;
        let min_x = (ax.min(bx) - half).floor() as i32;
        let max_x = (ax.max(bx) + half).ceil() as i32;
        let min_y = (ay.min(by) - half).floor() as i32;
        let max_y = (ay.max(by) + half).ceil() as i32;
        let x0 = min_x.max(bl);
        let y0 = min_y.max(bt);
        let x1 = max_x.min(br);
        let y1 = max_y.min(bb);
        let vx = bx - ax;
        let vy = by - ay;
        let len_sq = vx * vx + vy * vy;
        let dist_sq_to_seg = |px: f32, py: f32| -> f32 {
            let t = if len_sq > 1e-6 {
                (((px - ax) * vx + (py - ay) * vy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = ax + t * vx;
            let cy = ay + t * vy;
            (px - cx) * (px - cx) + (py - cy) * (py - cy)
        };
        match &g.target {
            GraphicsTarget::Image(entry) => {
                let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
                for py in y0..y1 {
                    for px in x0..x1 {
                        if dist_sq_to_seg(px as f32 + 0.5, py as f32 + 0.5) <= half_sq {
                            let out = if ((color >> 24) & 0xFF) == 255 {
                                color
                            } else {
                                let dst =
                                    read_pixel_argb(&img, px as u32, py as u32).unwrap_or(0);
                                alpha_blend_argb(dst, color)
                            };
                            write_pixel_argb(&mut img, px as u32, py as u32, out);
                        }
                    }
                }
            }
            GraphicsTarget::Hdc(hdc) => {
                for py in y0..y1 {
                    for px in x0..x1 {
                        if dist_sq_to_seg(px as f32 + 0.5, py as f32 + 0.5) <= half_sq {
                            plot_hdc_pixel(*hdc, px, py, color, false);
                        }
                    }
                }
            }
        }
    }
}

fn sample_argb_snapshot(
    pixels: &[u32],
    sw: u32,
    sh: u32,
    sx: f32,
    sy: f32,
    nearest: bool,
) -> u32 {
    let max_x = (sw - 1) as i32;
    let max_y = (sh - 1) as i32;
    let at = |ix: i32, iy: i32| -> u32 {
        let cx = ix.clamp(0, max_x) as usize;
        let cy = iy.clamp(0, max_y) as usize;
        pixels[cy * (sw as usize) + cx]
    };
    if nearest {
        return at(sx.floor() as i32, sy.floor() as i32);
    }
    let fx = sx - 0.5;
    let fy = sy - 0.5;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = (fx - x0 as f32).clamp(0.0, 1.0);
    let ty = (fy - y0 as f32).clamp(0.0, 1.0);
    let c00 = at(x0, y0);
    let c10 = at(x0 + 1, y0);
    let c01 = at(x0, y0 + 1);
    let c11 = at(x0 + 1, y0 + 1);
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    let lerp = |shift: u32| -> u32 {
        let v = ((c00 >> shift) & 0xFF) as f32 * w00
            + ((c10 >> shift) & 0xFF) as f32 * w10
            + ((c01 >> shift) & 0xFF) as f32 * w01
            + ((c11 >> shift) & 0xFF) as f32 * w11;
        (v.round().clamp(0.0, 255.0)) as u32
    };
    (lerp(24) << 24) | (lerp(16) << 16) | (lerp(8) << 8) | lerp(0)
}

#[allow(clippy::too_many_arguments)]
fn draw_image_rect_rect_on_graphics(
    g: &GpGraphicsObj,
    src_entry: &Arc<Mutex<GpImageObj>>,
    dstx: f32,
    dsty: f32,
    dstw: f32,
    dsth: f32,
    srcx: f32,
    srcy: f32,
    srcw: f32,
    srch: f32,
) -> GpStatus {
    if dstw == 0.0 || dsth == 0.0 || srcw == 0.0 || srch == 0.0 {
        return STATUS_OK;
    }
    // Snapshot source pixels first so drawing an image onto itself never deadlocks.
    let (sw, sh, src_pixels) = {
        let src = src_entry.lock().unwrap_or_else(|e| e.into_inner());
        let (sw, sh) = (src.width, src.height);
        if sw == 0 || sh == 0 {
            return STATUS_OK;
        }
        let mut px = Vec::with_capacity((sw as usize).saturating_mul(sh as usize));
        for y in 0..sh {
            for x in 0..sw {
                let Some(argb) = read_pixel_argb(&src, x, y) else {
                    return STATUS_GENERIC_ERROR;
                };
                px.push(argb);
            }
        }
        (sw, sh, px)
    };

    let (bl, bt, br, bb) = target_bounds(&g.target);
    if bl >= br || bt >= bb {
        return STATUS_OK;
    }
    let m = g.world_transform;
    let corners = [
        matrix_transform_pt(&m, dstx, dsty),
        matrix_transform_pt(&m, dstx + dstw, dsty),
        matrix_transform_pt(&m, dstx + dstw, dsty + dsth),
        matrix_transform_pt(&m, dstx, dsty + dsth),
    ];
    let x0 = (corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32)
        .max(bl);
    let x1 = (corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32)
        .min(br);
    let y0 = (corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32)
        .max(bt);
    let y1 = (corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32)
        .min(bb);
    if x0 >= x1 || y0 >= y1 {
        return STATUS_OK;
    }
    let mut inv = m;
    if !matrix_invert_arr(&mut inv) {
        return STATUS_OK;
    }
    let nearest = g.interpolation_mode == INTERPOLATION_MODE_NEAREST_NEIGHBOR;

    match &g.target {
        GraphicsTarget::Image(entry) => {
            let mut dst = entry.lock().unwrap_or_else(|e| e.into_inner());
            for py in y0..y1 {
                for px in x0..x1 {
                    let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                    let u = (lx - dstx) / dstw;
                    let v = (ly - dsty) / dsth;
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let sx = srcx + u * srcw;
                        let sy = srcy + v * srch;
                        if sx >= 0.0 && sy >= 0.0 && sx < sw as f32 && sy < sh as f32 {
                            let sample = sample_argb_snapshot(&src_pixels, sw, sh, sx, sy, nearest);
                            let out = if ((sample >> 24) & 0xFF) == 255 {
                                sample
                            } else {
                                let cur =
                                    read_pixel_argb(&dst, px as u32, py as u32).unwrap_or(0);
                                alpha_blend_argb(cur, sample)
                            };
                            write_pixel_argb(&mut dst, px as u32, py as u32, out);
                        }
                    }
                }
            }
        }
        GraphicsTarget::Hdc(hdc) => {
            for py in y0..y1 {
                for px in x0..x1 {
                    let (lx, ly) = matrix_transform_pt(&inv, px as f32 + 0.5, py as f32 + 0.5);
                    let u = (lx - dstx) / dstw;
                    let v = (ly - dsty) / dsth;
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let sx = srcx + u * srcw;
                        let sy = srcy + v * srch;
                        if sx >= 0.0 && sy >= 0.0 && sx < sw as f32 && sy < sh as f32 {
                            let sample = sample_argb_snapshot(&src_pixels, sw, sh, sx, sy, nearest);
                            plot_hdc_pixel(*hdc, px, py, sample, false);
                        }
                    }
                }
            }
        }
    }
    STATUS_OK
}

/// `GpStatus GdipGetImageGraphicsContext(GpImage *image, GpGraphics **graphics)`.
pub unsafe extern "win64" fn GdipGetImageGraphicsContext(
    image: *mut c_void,
    graphics: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || graphics.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    graphics.write_unaligned(std::ptr::null_mut());
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (dpi_x, dpi_y) = {
        let obj = entry.lock().unwrap_or_else(|e| e.into_inner());
        (obj.xres, obj.yres)
    };
    let h = insert_graphics(GpGraphicsObj {
        target: GraphicsTarget::Image(entry),
        world_transform: MATRIX_IDENTITY,
        smoothing_mode: 0,
        interpolation_mode: 0,
        dpi_x,
        dpi_y,
    });
    graphics.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipCreateFromHDC(HDC hdc, GpGraphics **graphics)`.
pub unsafe extern "win64" fn GdipCreateFromHDC(
    hdc: usize,
    graphics: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if hdc == 0 || graphics.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_graphics(GpGraphicsObj {
        target: GraphicsTarget::Hdc(hdc),
        world_transform: MATRIX_IDENTITY,
        smoothing_mode: 0,
        interpolation_mode: 0,
        dpi_x: 96.0,
        dpi_y: 96.0,
    });
    graphics.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDeleteGraphics(GpGraphics *graphics)`.
pub unsafe extern "win64" fn GdipDeleteGraphics(graphics: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if graphics.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = graphics_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(graphics as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipGraphicsClear(GpGraphics *graphics, ARGB color)`.
pub unsafe extern "win64" fn GdipGraphicsClear(graphics: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = entry.lock().unwrap_or_else(|e| e.into_inner());
    let (bl, bt, br, bb) = target_bounds(&g.target);
    match &g.target {
        GraphicsTarget::Image(img_entry) => {
            let mut img = img_entry.lock().unwrap_or_else(|e| e.into_inner());
            for y in 0..img.height {
                for x in 0..img.width {
                    write_pixel_argb(&mut img, x, y, color);
                }
            }
        }
        GraphicsTarget::Hdc(hdc) => {
            for y in bt..bb {
                for x in bl..br {
                    plot_hdc_pixel(*hdc, x, y, color, true);
                }
            }
        }
    }
    STATUS_OK
}

/// `GpStatus GdipSetSmoothingMode(GpGraphics *graphics, SmoothingMode smoothingMode)`.
pub unsafe extern "win64" fn GdipSetSmoothingMode(
    graphics: *mut c_void,
    mode: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !(-1..=5).contains(&mode) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .smoothing_mode = mode;
    STATUS_OK
}

/// `GpStatus GdipGetSmoothingMode(GpGraphics *graphics, SmoothingMode *smoothingMode)`.
pub unsafe extern "win64" fn GdipGetSmoothingMode(
    graphics: *mut c_void,
    mode: *mut i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if mode.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let m = entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .smoothing_mode;
    mode.write_unaligned(m);
    STATUS_OK
}

/// `GpStatus GdipSetInterpolationMode(GpGraphics *graphics, InterpolationMode interpolationMode)`.
pub unsafe extern "win64" fn GdipSetInterpolationMode(
    graphics: *mut c_void,
    mode: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !(-1..=7).contains(&mode) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .interpolation_mode = mode;
    STATUS_OK
}

/// `GpStatus GdipGetInterpolationMode(GpGraphics *graphics, InterpolationMode *interpolationMode)`.
pub unsafe extern "win64" fn GdipGetInterpolationMode(
    graphics: *mut c_void,
    mode: *mut i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if mode.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let m = entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .interpolation_mode;
    mode.write_unaligned(m);
    STATUS_OK
}

/// `GpStatus GdipSetWorldTransform(GpGraphics *graphics, GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipSetWorldTransform(
    graphics: *mut c_void,
    matrix: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    if !matrix_is_invertible_arr(&m) {
        return STATUS_INVALID_PARAMETER;
    }
    entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .world_transform = m;
    STATUS_OK
}

/// `GpStatus GdipGetWorldTransform(GpGraphics *graphics, GpMatrix *matrix)`.
pub unsafe extern "win64" fn GdipGetWorldTransform(
    graphics: *mut c_void,
    matrix: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if matrix.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let m = entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .world_transform;
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dst) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *dst = m;
    STATUS_OK
}

/// `GpStatus GdipResetWorldTransform(GpGraphics *graphics)`.
pub unsafe extern "win64" fn GdipResetWorldTransform(graphics: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .world_transform = MATRIX_IDENTITY;
    STATUS_OK
}

unsafe extern "win64" fn gdip_translate_world_transform_impl(
    graphics: *mut c_void,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
    matrix_translate_arr(&mut g.world_transform, dx, dy, order)
}
crate::win64_bridge!(fn gdip_translate_world_transform_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipTranslateWorldTransform(
    graphics: *mut c_void,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    gdip_translate_world_transform_impl(graphics, dx, dy, order)
}

unsafe extern "win64" fn gdip_scale_world_transform_impl(
    graphics: *mut c_void,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if sx == 0.0 || sy == 0.0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
    matrix_scale_arr(&mut g.world_transform, sx, sy, order)
}
crate::win64_bridge!(fn gdip_scale_world_transform_impl(*mut c_void, f32, f32, u32) -> GpStatus);

pub unsafe fn GdipScaleWorldTransform(
    graphics: *mut c_void,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    gdip_scale_world_transform_impl(graphics, sx, sy, order)
}

unsafe extern "win64" fn gdip_rotate_world_transform_impl(
    graphics: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
    matrix_rotate_arr(&mut g.world_transform, angle, order)
}
crate::win64_bridge!(fn gdip_rotate_world_transform_impl(*mut c_void, f32, u32) -> GpStatus);

pub unsafe fn GdipRotateWorldTransform(
    graphics: *mut c_void,
    angle: f32,
    order: u32,
) -> GpStatus {
    gdip_rotate_world_transform_impl(graphics, angle, order)
}

/// `GpStatus GdipGetDpiX(GpGraphics *graphics, REAL *dpi)`.
pub unsafe extern "win64" fn GdipGetDpiX(graphics: *mut c_void, dpi: *mut f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if dpi.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let v = entry.lock().unwrap_or_else(|e| e.into_inner()).dpi_x;
    dpi.write_unaligned(v);
    STATUS_OK
}

/// `GpStatus GdipGetDpiY(GpGraphics *graphics, REAL *dpi)`.
pub unsafe extern "win64" fn GdipGetDpiY(graphics: *mut c_void, dpi: *mut f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if dpi.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let v = entry.lock().unwrap_or_else(|e| e.into_inner()).dpi_y;
    dpi.write_unaligned(v);
    STATUS_OK
}

/// `GpStatus GdipCreateSolidFill(ARGB color, GpSolidFill **brush)`.
pub unsafe extern "win64" fn GdipCreateSolidFill(
    color: u32,
    brush: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h = NEXT_BRUSH.fetch_add(8, Ordering::Relaxed);
    brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, GpBrushObj { color });
    brush.write_unaligned(h as *mut c_void);
    STATUS_OK
}

/// `GpStatus GdipDeleteBrush(GpBrush *brush)`.
pub unsafe extern "win64" fn GdipDeleteBrush(brush: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(brush as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipSetSolidFillColor(GpSolidFill *brush, ARGB color)`.
pub unsafe extern "win64" fn GdipSetSolidFillColor(brush: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(brush as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    b.color = color;
    STATUS_OK
}

/// `GpStatus GdipGetSolidFillColor(GpSolidFill *brush, ARGB *color)`.
pub unsafe extern "win64" fn GdipGetSolidFillColor(
    brush: *mut c_void,
    color: *mut u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if brush.is_null() || color.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(b) = brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(brush as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    color.write_unaligned(b.color);
    STATUS_OK
}

unsafe extern "win64" fn gdip_create_pen1_impl(
    color: u32,
    width: f32,
    _unit: u32,
    pen: *mut *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h = NEXT_PEN.fetch_add(8, Ordering::Relaxed);
    pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, GpPenObj { color, width });
    pen.write_unaligned(h as *mut c_void);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_create_pen1_impl(u32, f32, u32, *mut *mut c_void) -> GpStatus);

pub unsafe fn GdipCreatePen1(
    color: u32,
    width: f32,
    unit: u32,
    pen: *mut *mut c_void,
) -> GpStatus {
    gdip_create_pen1_impl(color, width, unit, pen)
}

/// `GpStatus GdipDeletePen(GpPen *pen)`.
pub unsafe extern "win64" fn GdipDeletePen(pen: *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let removed = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(pen as usize))
        .is_some();
    if removed {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// `GpStatus GdipSetPenColor(GpPen *pen, ARGB color)`.
pub unsafe extern "win64" fn GdipSetPenColor(pen: *mut c_void, color: u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = pens().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = map.get_mut(&(pen as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    p.color = color;
    STATUS_OK
}

/// `GpStatus GdipGetPenColor(GpPen *pen, ARGB *color)`.
pub unsafe extern "win64" fn GdipGetPenColor(pen: *mut c_void, color: *mut u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() || color.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(p) = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pen as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    color.write_unaligned(p.color);
    STATUS_OK
}

unsafe extern "win64" fn gdip_set_pen_width_impl(pen: *mut c_void, width: f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut map = pens().lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = map.get_mut(&(pen as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    p.width = width;
    STATUS_OK
}
crate::win64_bridge!(fn gdip_set_pen_width_impl(*mut c_void, f32) -> GpStatus);

pub unsafe fn GdipSetPenWidth(pen: *mut c_void, width: f32) -> GpStatus {
    gdip_set_pen_width_impl(pen, width)
}

/// `GpStatus GdipGetPenWidth(GpPen *pen, REAL *width)`.
pub unsafe extern "win64" fn GdipGetPenWidth(pen: *mut c_void, width: *mut f32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if pen.is_null() || width.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(p) = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pen as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    width.write_unaligned(p.width);
    STATUS_OK
}

unsafe extern "win64" fn gdip_fill_rectangle_impl(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(g_entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(b) = brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(brush as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = g_entry.lock().unwrap_or_else(|e| e.into_inner());
    fill_rect_on_graphics(&g, b.color, x, y, width, height, false);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_fill_rectangle_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipFillRectangle(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    gdip_fill_rectangle_impl(graphics, brush, x, y, width, height)
}

/// `GpStatus GdipFillRectangleI(GpGraphics *graphics, GpBrush *brush, INT x, INT y, INT width, INT height)`.
pub unsafe extern "win64" fn GdipFillRectangleI(
    graphics: *mut c_void,
    brush: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    gdip_fill_rectangle_impl(
        graphics,
        brush,
        x as f32,
        y as f32,
        width as f32,
        height as f32,
    )
}

unsafe extern "win64" fn gdip_draw_line_impl(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(g_entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(p) = pens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pen as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = g_entry.lock().unwrap_or_else(|e| e.into_inner());
    draw_line_on_graphics(&g, p.color, p.width, x1, y1, x2, y2);
    STATUS_OK
}
crate::win64_bridge!(fn gdip_draw_line_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

pub unsafe fn GdipDrawLine(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> GpStatus {
    gdip_draw_line_impl(graphics, pen, x1, y1, x2, y2)
}

/// `GpStatus GdipDrawLineI(GpGraphics *graphics, GpPen *pen, INT x1, INT y1, INT x2, INT y2)`.
pub unsafe extern "win64" fn GdipDrawLineI(
    graphics: *mut c_void,
    pen: *mut c_void,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
) -> GpStatus {
    gdip_draw_line_impl(graphics, pen, x1 as f32, y1 as f32, x2 as f32, y2 as f32)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn gdip_draw_image_rect_rect_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    dstx: f32,
    dsty: f32,
    dstwidth: f32,
    dstheight: f32,
    srcx: f32,
    srcy: f32,
    srcwidth: f32,
    srcheight: f32,
    _src_unit: u32,
    _image_attributes: *const c_void,
    _callback: *const c_void,
    _callback_data: *mut c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(g_entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(img_entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = g_entry.lock().unwrap_or_else(|e| e.into_inner());
    draw_image_rect_rect_on_graphics(
        &g, &img_entry, dstx, dsty, dstwidth, dstheight, srcx, srcy, srcwidth, srcheight,
    )
}
crate::win64_bridge!(fn gdip_draw_image_rect_rect_impl(*mut c_void, *mut c_void, f32, f32, f32, f32, f32, f32, f32, f32, u32, *const c_void, *const c_void, *mut c_void) -> GpStatus);

/// `GpStatus GdipDrawImageRectRectI(...)`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn GdipDrawImageRectRectI(
    graphics: *mut c_void,
    image: *mut c_void,
    dstx: i32,
    dsty: i32,
    dstwidth: i32,
    dstheight: i32,
    srcx: i32,
    srcy: i32,
    srcwidth: i32,
    srcheight: i32,
    src_unit: u32,
    image_attributes: *const c_void,
    callback: *const c_void,
    callback_data: *mut c_void,
) -> GpStatus {
    gdip_draw_image_rect_rect_impl(
        graphics,
        image,
        dstx as f32,
        dsty as f32,
        dstwidth as f32,
        dstheight as f32,
        srcx as f32,
        srcy as f32,
        srcwidth as f32,
        srcheight as f32,
        src_unit,
        image_attributes,
        callback,
        callback_data,
    )
}

unsafe extern "win64" fn gdip_draw_image_rect_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(img_entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (sw, sh) = {
        let img = img_entry.lock().unwrap_or_else(|e| e.into_inner());
        (img.width as f32, img.height as f32)
    };
    gdip_draw_image_rect_rect_impl(
        graphics,
        image,
        x,
        y,
        width,
        height,
        0.0,
        0.0,
        sw,
        sh,
        UNIT_PIXEL,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}
crate::win64_bridge!(fn gdip_draw_image_rect_impl(*mut c_void, *mut c_void, f32, f32, f32, f32) -> GpStatus);

/// `GpStatus GdipDrawImageRectI(GpGraphics *graphics, GpImage *image, INT x, INT y, INT width, INT height)`.
pub unsafe extern "win64" fn GdipDrawImageRectI(
    graphics: *mut c_void,
    image: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    gdip_draw_image_rect_impl(graphics, image, x as f32, y as f32, width as f32, height as f32)
}

unsafe extern "win64" fn gdip_draw_image_impl(
    graphics: *mut c_void,
    image: *mut c_void,
    x: f32,
    y: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(img_entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (sw, sh) = {
        let img = img_entry.lock().unwrap_or_else(|e| e.into_inner());
        (img.width as f32, img.height as f32)
    };
    gdip_draw_image_rect_impl(graphics, image, x, y, sw, sh)
}
crate::win64_bridge!(fn gdip_draw_image_impl(*mut c_void, *mut c_void, f32, f32) -> GpStatus);

/// `GpStatus GdipDrawImageI(GpGraphics *graphics, GpImage *image, INT x, INT y)`.
pub unsafe extern "win64" fn GdipDrawImageI(
    graphics: *mut c_void,
    image: *mut c_void,
    x: i32,
    y: i32,
) -> GpStatus {
    gdip_draw_image_impl(graphics, image, x as f32, y as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, SetPixel,
    };

    #[repr(C)]
    struct StartupInput {
        version: u32,
        _pad: u32,
        debug_cb: usize,
        suppress_bg: BOOL,
        suppress_ext: BOOL,
    }

    #[repr(C)]
    struct StartupOutput {
        hook: usize,
        unhook: usize,
    }

    fn make_bmi32(w: i32, h: i32) -> [u8; 40] {
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&w.to_le_bytes());
        bmi[8..12].copy_from_slice(&h.to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        bmi
    }

    #[test]
    fn gdiplus_startup_encoders_hbitmap_scan0_and_save_roundtrip() {
        unsafe {
            assert!(crate::lookup("gdiplus.dll", "GdiplusStartup").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdiplusShutdown").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipCreateBitmapFromHBITMAP").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipCreateBitmapFromScan0").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipDisposeImage").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipGetImageEncodersSize").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipGetImageEncoders").is_some());
            assert!(crate::lookup("gdiplus.dll", "GdipSaveImageToFile").is_some());

            // Clear any leftover tokens to verify GdiplusNotInitialized enforcement.
            startup_tokens().lock().unwrap().clear();
            let mut num = 0u32;
            let mut size = 0u32;
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_GDIPLUS_NOT_INITIALIZED);

            // Reject unsupported version and missing StartupOutput when suppress_bg=TRUE.
            let bad_ver = StartupInput { version: 99, _pad: 0, debug_cb: 0, suppress_bg: 0, suppress_ext: 0 };
            let mut tok = 0usize;
            assert_eq!(
                GdiplusStartup(&mut tok, &bad_ver as *const _ as *const c_void, std::ptr::null_mut()),
                STATUS_UNSUPPORTED_GDIPLUS_VERSION
            );
            let sup_in = StartupInput { version: 1, _pad: 0, debug_cb: 0, suppress_bg: 1, suppress_ext: 0 };
            assert_eq!(
                GdiplusStartup(&mut tok, &sup_in as *const _ as *const c_void, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut out = StartupOutput { hook: 0, unhook: 0 };
            assert_eq!(
                GdiplusStartup(
                    &mut tok,
                    &sup_in as *const _ as *const c_void,
                    &mut out as *mut _ as *mut c_void,
                ),
                STATUS_OK
            );
            assert_ne!(tok, 0);
            assert_ne!(out.hook, 0);
            assert_ne!(out.unhook, 0);

            // Enumerate encoders into an unaligned caller buffer (offset +1) and verify MIME/CLSIDs.
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_OK);
            assert_eq!(num, 5);
            assert!(size as usize >= 5 * std::mem::size_of::<ImageCodecInfo>());
            let mut raw_buf = vec![0u8; (size as usize) + 1];
            let unaligned = raw_buf.as_mut_ptr().add(1) as *mut c_void;
            assert_eq!(GdipGetImageEncoders(num, size - 1, unaligned), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(GdipGetImageEncoders(num + 1, size, unaligned), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetImageEncoders(num, size, unaligned), STATUS_OK);

            let mut png_clsid = [0u8; 16];
            let mut jpg_clsid = [0u8; 16];
            let mut bmp_clsid = [0u8; 16];
            for i in 0..num as usize {
                let info = (unaligned as *const ImageCodecInfo).add(i).read_unaligned();
                let mime = crate::strings::from_wide(info.mime_type);
                match mime.as_str() {
                    "image/png" => png_clsid = info.clsid,
                    "image/jpeg" => jpg_clsid = info.clsid,
                    "image/bmp" => bmp_clsid = info.clsid,
                    _ => {}
                }
            }
            assert_eq!(png_clsid, CLSID_PNG_CODEC);
            assert_eq!(jpg_clsid, CLSID_JPEG_CODEC);
            assert_eq!(bmp_clsid, CLSID_BMP_CODEC);

            // Mount a temp directory as G:\ for Windows-path save/load round-trips.
            let uniq = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let tmp_dir = std::env::temp_dir().join(format!("pf_gdiplus_test_{uniq}"));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            crate::path::add_mount("G:\\", &tmp_dir);

            // 1. HBITMAP (bottom-up 32bpp DIB with zeroed alpha byte) -> GdipCreateBitmapFromHBITMAP
            //    must ignore the HBITMAP alpha byte (opaque) and save valid PNG + BMP.
            let dc = CreateCompatibleDC(0);
            let bmi = make_bmi32(4, 3); // positive height = bottom-up DIB
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, hbm);
            SetPixel(dc, 0, 0, 0x0010_20F0); // R=0xF0, G=0x20, B=0x10
            SetPixel(dc, 3, 2, 0x00AA_BBCC); // R=0xCC, G=0xBB, B=0xAA
            // Explicitly zero the alpha byte on pixel (0, 0) in raw DIB memory to confirm opaque handling.
            let top_row = (bits as *mut u8).add(2 * 4 * 4);
            top_row.add(3).write_unaligned(0);

            let mut gp_hbm: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromHBITMAP(hbm, 0, &mut gp_hbm), STATUS_OK);
            assert!(!gp_hbm.is_null());
            let mut w = 0u32;
            let mut h = 0u32;
            let mut fmt = 0i32;
            assert_eq!(GdipGetImageWidth(gp_hbm, &mut w), STATUS_OK);
            assert_eq!(GdipGetImageHeight(gp_hbm, &mut h), STATUS_OK);
            assert_eq!(GdipGetImagePixelFormat(gp_hbm, &mut fmt), STATUS_OK);
            assert_eq!((w, h, fmt), (4, 3, PIXEL_FORMAT_32BPP_RGB));

            let png_w = crate::strings::to_wide_z("G:\\hbm.png");
            assert_eq!(GdipSaveImageToFile(gp_hbm, png_w.as_ptr(), &png_clsid, std::ptr::null()), STATUS_OK);
            let png_bytes = std::fs::read(tmp_dir.join("hbm.png")).unwrap();
            assert_eq!(&png_bytes[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

            // Reload PNG via GdipCreateBitmapFromFile and verify exact top-left and bottom-right pixels.
            let mut reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(png_w.as_ptr(), &mut reloaded), STATUS_OK);
            let mut raw_fmt = [0u8; 16];
            assert_eq!(GdipGetImageRawFormat(reloaded, &mut raw_fmt), STATUS_OK);
            assert_eq!(raw_fmt, IMAGE_FORMAT_PNG);
            let mut px00 = 0u32;
            let mut px32 = 0u32;
            assert_eq!(GdipBitmapGetPixel(reloaded, 0, 0, &mut px00), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(reloaded, 3, 2, &mut px32), STATUS_OK);
            assert_eq!(px00, 0xFFF0_2010, "top-left pixel must survive PNG round-trip opaque");
            assert_eq!(px32, 0xFFCC_BBAA, "bottom-right pixel must survive PNG round-trip");
            assert_eq!(GdipDisposeImage(reloaded), STATUS_OK);
            assert_eq!(GdipDisposeImage(reloaded), STATUS_INVALID_PARAMETER); // double dispose rejected

            // Save BMP too and verify magic "BM".
            let bmp_w = crate::strings::to_wide_z("G:\\hbm.bmp");
            assert_eq!(GdipSaveImageToFile(gp_hbm, bmp_w.as_ptr(), &bmp_clsid, std::ptr::null()), STATUS_OK);
            let bmp_bytes = std::fs::read(tmp_dir.join("hbm.bmp")).unwrap();
            assert_eq!(&bmp_bytes[0..2], b"BM");

            assert_eq!(GdipDisposeImage(gp_hbm), STATUS_OK);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            // 2. GdipCreateBitmapFromScan0 with caller-owned negative stride (bottom-up) and live
            //    post-creation pixel mutation before saving JPEG with EncoderQuality parameter.
            let mut scan_buf = vec![0u8; 2 * 8]; // 2x2 BGRA, stride = -8
            let mut gp_scan: *mut c_void = std::ptr::null_mut();
            // Non-multiple-of-4 stride must fail honestly.
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 6, PIXEL_FORMAT_24BPP_RGB, scan_buf.as_mut_ptr(), &mut gp_scan),
                STATUS_INVALID_PARAMETER
            );
            let scan0_bottom = scan_buf.as_mut_ptr().add(8); // row 0 lives at offset 8, row 1 at offset 0
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, -8, PIXEL_FORMAT_32BPP_ARGB, scan0_bottom, &mut gp_scan),
                STATUS_OK
            );
            // Write pixel (0, 0) (blue=10, green=200, red=50, alpha=180) AFTER creating the bitmap
            // to prove live external scan0 view semantics.
            scan_buf[8..12].copy_from_slice(&[10, 200, 50, 180]);
            scan_buf[0..4].copy_from_slice(&[250, 20, 10, 255]); // pixel (0, 1)
            let mut c00 = 0u32;
            let mut c01 = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_scan, 0, 0, &mut c00), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(gp_scan, 0, 1, &mut c01), STATUS_OK);
            assert_eq!(c00, 0xB432_C80A);
            assert_eq!(c01, 0xFF0A_14FA);

            // Save straight-alpha ARGB scan0 to PNG and verify alpha survives round-trip.
            let alpha_png = crate::strings::to_wide_z("G:\\alpha.png");
            assert_eq!(
                GdipSaveImageToFile(gp_scan, alpha_png.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut alpha_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(alpha_png.as_ptr(), &mut alpha_reloaded), STATUS_OK);
            let mut afmt = 0i32;
            assert_eq!(GdipGetImagePixelFormat(alpha_reloaded, &mut afmt), STATUS_OK);
            assert_eq!(afmt, PIXEL_FORMAT_32BPP_ARGB);
            let mut ac00 = 0u32;
            assert_eq!(GdipBitmapGetPixel(alpha_reloaded, 0, 0, &mut ac00), STATUS_OK);
            assert_eq!((ac00 >> 24) & 0xFF, 180);
            assert_eq!(GdipDisposeImage(alpha_reloaded), STATUS_OK);

            // Save JPEG with EncoderQuality=90 and verify JPEG SOI marker.
            #[repr(C)]
            struct EncParam {
                guid: [u8; 16],
                num_values: u32,
                ty: u32,
                value: *const u32,
            }
            #[repr(C)]
            struct EncParams {
                count: u32,
                _pad: u32,
                param: EncParam,
            }
            let q: u32 = 90;
            let params = EncParams {
                count: 1,
                _pad: 0,
                param: EncParam {
                    guid: ENCODER_QUALITY_GUID,
                    num_values: 1,
                    ty: ENCODER_PARAM_VALUE_TYPE_LONG,
                    value: &q,
                },
            };
            let jpg_w = crate::strings::to_wide_z("G:\\out.jpg");
            assert_eq!(
                GdipSaveImageToFile(
                    gp_scan,
                    jpg_w.as_ptr(),
                    &jpg_clsid,
                    &params as *const _ as *const c_void,
                ),
                STATUS_OK
            );
            let jpg_bytes = std::fs::read(tmp_dir.join("out.jpg")).unwrap();
            assert_eq!(&jpg_bytes[0..2], &[0xFF, 0xD8]);

            // Save GIF and TIFF too and verify headers + GdipCreateBitmapFromFile reload.
            let gif_w = crate::strings::to_wide_z("G:\\out.gif");
            assert_eq!(GdipSaveImageToFile(gp_scan, gif_w.as_ptr(), &CLSID_GIF_CODEC, std::ptr::null()), STATUS_OK);
            let gif_bytes = std::fs::read(tmp_dir.join("out.gif")).unwrap();
            assert!(gif_bytes.starts_with(b"GIF87a") || gif_bytes.starts_with(b"GIF89a"));
            let tif_w = crate::strings::to_wide_z("G:\\out.tif");
            assert_eq!(GdipSaveImageToFile(gp_scan, tif_w.as_ptr(), &CLSID_TIFF_CODEC, std::ptr::null()), STATUS_OK);
            let tif_bytes = std::fs::read(tmp_dir.join("out.tif")).unwrap();
            assert!(tif_bytes.starts_with(b"II*\0") || tif_bytes.starts_with(b"MM\0*"));

            // Decoders enumeration matches the same 5 codecs.
            let mut dec_num = 0u32;
            let mut dec_sz = 0u32;
            assert_eq!(GdipGetImageDecodersSize(&mut dec_num, &mut dec_sz), STATUS_OK);
            assert_eq!((dec_num, dec_sz), (num, size));

            // Fault-safe external scan0: unreadable PROT_NONE guard page fails cleanly without crashing.
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let guard = libc::mmap(
                std::ptr::null_mut(),
                page,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(guard, libc::MAP_FAILED);
            let mut gp_bad: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 8, PIXEL_FORMAT_32BPP_ARGB, guard as *mut u8, &mut gp_bad),
                STATUS_OK
            );
            let mut dummy_px = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_bad, 0, 0, &mut dummy_px), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipBitmapSetPixel(gp_bad, 0, 0, 0xFFFF_FFFF), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipSaveImageToFile(gp_bad, jpg_w.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(GdipDisposeImage(gp_bad), STATUS_OK);
            assert_eq!(libc::munmap(guard, page), 0);

            // Unknown encoder CLSID must fail with UnknownImageFormat.
            let bad_clsid = [0xAAu8; 16];
            assert_eq!(
                GdipSaveImageToFile(gp_scan, jpg_w.as_ptr(), &bad_clsid, std::ptr::null()),
                STATUS_UNKNOWN_IMAGE_FORMAT
            );

            // Clone external scan0 -> independent owned bitmap.
            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneImage(gp_scan, &mut cloned), STATUS_OK);
            scan_buf[8..12].copy_from_slice(&[0, 0, 0, 0]);
            let mut cc00 = 0u32;
            assert_eq!(GdipBitmapGetPixel(cloned, 0, 0, &mut cc00), STATUS_OK);
            assert_eq!(cc00, 0xB432_C80A, "cloned bitmap must be an independent owned snapshot");
            assert_eq!(GdipDisposeImage(cloned), STATUS_OK);
            assert_eq!(GdipDisposeImage(gp_scan), STATUS_OK);

            // Owned NULL scan0 allocation + SetPixel/GetPixel.
            let mut gp_owned: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut gp_owned),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(gp_owned, 2, 1, 0x8012_3456), STATUS_OK);
            let mut got = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_owned, 2, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x8012_3456);
            assert_eq!(GdipDisposeImage(gp_owned), STATUS_OK);

            // PixelFormat32bppPARGB: SetPixel premultiplies into backing storage, GetPixel
            // unpremultiplies back to straight ARGB, and PNG save preserves premultiplied color
            // without over-brightening.
            let mut pargb_buf = [0u8; 8]; // 2x1 PARGB, stride=8
            // Pixel (0, 0): caller-supplied premultiplied red (R_p=64, G_p=0, B_p=0, A=128) -> straight R~128
            pargb_buf[0..4].copy_from_slice(&[0, 0, 64, 128]);
            let mut gp_pargb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    8,
                    PIXEL_FORMAT_32BPP_PARGB,
                    pargb_buf.as_mut_ptr(),
                    &mut gp_pargb,
                ),
                STATUS_OK
            );
            let mut p0 = 0u32;
            assert_eq!(GdipBitmapGetPixel(gp_pargb, 0, 0, &mut p0), STATUS_OK);
            assert_eq!((p0 >> 24) & 0xFF, 128);
            assert!((127..=129).contains(&((p0 >> 16) & 0xFF)), "unpremultiplied R~128, got {p0:#x}");
            assert_eq!(p0 & 0xFFFF, 0);

            // SetPixel(1, 0, 0x80800000) must store premultiplied red (~64) in backing bytes.
            assert_eq!(GdipBitmapSetPixel(gp_pargb, 1, 0, 0x8080_0000), STATUS_OK);
            assert_eq!(pargb_buf[4], 0);
            assert_eq!(pargb_buf[5], 0);
            assert!((63..=65).contains(&pargb_buf[6]), "stored PARGB red must be premultiplied ~64, got {}", pargb_buf[6]);
            assert_eq!(pargb_buf[7], 128);

            // Round-trip PARGB bitmap through PNG and verify straight R~128, A=128 (not over-brightened ~255).
            let pargb_png = crate::strings::to_wide_z("G:\\pargb.png");
            assert_eq!(
                GdipSaveImageToFile(gp_pargb, pargb_png.as_ptr(), &png_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut pargb_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(pargb_png.as_ptr(), &mut pargb_reloaded), STATUS_OK);
            let mut pr1 = 0u32;
            assert_eq!(GdipBitmapGetPixel(pargb_reloaded, 1, 0, &mut pr1), STATUS_OK);
            assert_eq!((pr1 >> 24) & 0xFF, 128);
            assert!((125..=131).contains(&((pr1 >> 16) & 0xFF)), "saved PARGB PNG must round-trip to straight R~128, got {pr1:#x}");
            assert_eq!(GdipDisposeImage(pargb_reloaded), STATUS_OK);

            // Saving PARGB to a non-alpha codec (BMP) must unpremultiply RGB before dropping alpha
            // so output matches straight ARGB (R~128, not darkened ~64).
            let pargb_bmp = crate::strings::to_wide_z("G:\\pargb.bmp");
            assert_eq!(
                GdipSaveImageToFile(gp_pargb, pargb_bmp.as_ptr(), &bmp_clsid, std::ptr::null()),
                STATUS_OK
            );
            let mut pargb_bmp_reloaded: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(pargb_bmp.as_ptr(), &mut pargb_bmp_reloaded), STATUS_OK);
            let mut bmp_p1 = 0u32;
            assert_eq!(GdipBitmapGetPixel(pargb_bmp_reloaded, 1, 0, &mut bmp_p1), STATUS_OK);
            assert_eq!((bmp_p1 >> 24) & 0xFF, 0xFF);
            assert!(
                (126..=130).contains(&((bmp_p1 >> 16) & 0xFF)),
                "PARGB saved to BMP must unpremultiply to straight R~128, got {bmp_p1:#x}"
            );
            assert_eq!(GdipDisposeImage(pargb_bmp_reloaded), STATUS_OK);

            // Zero-alpha SetPixel/GetPixel on PARGB must not divide by zero.
            assert_eq!(GdipBitmapSetPixel(gp_pargb, 1, 0, 0x00FF_8040), STATUS_OK);
            assert_eq!(&pargb_buf[4..8], &[0, 0, 0, 0]);
            let mut pz = 1u32;
            assert_eq!(GdipBitmapGetPixel(gp_pargb, 1, 0, &mut pz), STATUS_OK);
            assert_eq!(pz, 0);
            assert_eq!(GdipDisposeImage(gp_pargb), STATUS_OK);

            GdiplusShutdown(tok);
            assert_eq!(GdipGetImageEncodersSize(&mut num, &mut size), STATUS_GDIPLUS_NOT_INITIALIZED);
            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }

    unsafe fn start_gdiplus() -> usize {
        let inp = StartupInput {
            version: 1,
            _pad: 0,
            debug_cb: 0,
            suppress_bg: 0,
            suppress_ext: 0,
        };
        let mut tok = 0usize;
        assert_eq!(
            GdiplusStartup(&mut tok, &inp as *const _ as *const c_void, std::ptr::null_mut()),
            STATUS_OK
        );
        tok
    }

    #[test]
    fn gdiplus_matrix_wine1123_transforms_inversion_and_points() {
        unsafe {
            for sym in [
                "GdipCreateMatrix",
                "GdipCreateMatrix2",
                "GdipCreateMatrix3",
                "GdipCreateMatrix3I",
                "GdipCloneMatrix",
                "GdipDeleteMatrix",
                "GdipGetMatrixElements",
                "GdipSetMatrixElements",
                "GdipMultiplyMatrix",
                "GdipInvertMatrix",
                "GdipIsMatrixInvertible",
                "GdipIsMatrixIdentity",
                "GdipIsMatrixEqual",
                "GdipTranslateMatrix",
                "GdipScaleMatrix",
                "GdipRotateMatrix",
                "GdipShearMatrix",
                "GdipTransformMatrixPoints",
                "GdipTransformMatrixPointsI",
                "GdipVectorTransformMatrixPoints",
                "GdipVectorTransformMatrixPointsI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // Identity matrix & clone/equal checks.
            let mut m: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            let mut is_id: BOOL = 0;
            assert_eq!(GdipIsMatrixIdentity(m, &mut is_id), STATUS_OK);
            assert_eq!(is_id, 1);

            // Prepend vs Append order: scale(2, 3) then translate(10, 20)
            // Append: (x, y) -> (2x, 3y) -> (2x + 10, 3y + 20)
            assert_eq!(GdipScaleMatrix(m, 2.0, 3.0, MATRIX_ORDER_PREPEND), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(m, 10.0, 20.0, MATRIX_ORDER_APPEND), STATUS_OK);
            let mut el = [0.0f32; 6];
            assert_eq!(GdipGetMatrixElements(m, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [2.0, 0.0, 0.0, 3.0, 10.0, 20.0]);

            // Prepend translate(5, 6) into scale(2, 3)+trans(10, 20): dx = 5*2+10=20, dy = 6*3+20=38.
            let mut m_pre: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m, &mut m_pre), STATUS_OK);
            let mut eq: BOOL = 0;
            assert_eq!(GdipIsMatrixEqual(m, m_pre, &mut eq), STATUS_OK);
            assert_eq!(eq, 1);
            assert_eq!(GdipTranslateMatrix(m_pre, 5.0, 6.0, MATRIX_ORDER_PREPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_pre, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [2.0, 0.0, 0.0, 3.0, 20.0, 38.0]);

            // Points vs Vector transform (vectors ignore dx, dy).
            let mut pts = [GpPointF { x: 1.0, y: 2.0 }];
            assert_eq!(GdipTransformMatrixPoints(m, pts.as_mut_ptr(), 1), STATUS_OK);
            assert!((pts[0].x - 12.0).abs() < 1e-4 && (pts[0].y - 26.0).abs() < 1e-4);

            let mut vecs = [GpPointF { x: 1.0, y: 2.0 }];
            assert_eq!(GdipVectorTransformMatrixPoints(m, vecs.as_mut_ptr(), 1), STATUS_OK);
            assert!((vecs[0].x - 2.0).abs() < 1e-4 && (vecs[0].y - 6.0).abs() < 1e-4);

            let mut ipt = [GpPoint { x: 1, y: 2 }];
            assert_eq!(GdipTransformMatrixPointsI(m, ipt.as_mut_ptr(), 1), STATUS_OK);
            assert_eq!(ipt[0], GpPoint { x: 12, y: 26 });
            let mut ivec = [GpPoint { x: 1, y: 2 }];
            assert_eq!(GdipVectorTransformMatrixPointsI(m, ivec.as_mut_ptr(), 1), STATUS_OK);
            assert_eq!(ivec[0], GpPoint { x: 2, y: 6 });

            // Diagonal inversion round-trip.
            let mut m_inv: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m, &mut m_inv), STATUS_OK);
            assert_eq!(GdipInvertMatrix(m_inv), STATUS_OK);
            assert_eq!(GdipMultiplyMatrix(m_inv, m, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_inv, el.as_mut_ptr()), STATUS_OK);
            assert!((el[0] - 1.0).abs() < 1e-5 && (el[3] - 1.0).abs() < 1e-5);
            assert!(el[4].abs() < 1e-5 && el[5].abs() < 1e-5);

            // Non-diagonal (rotate + shear + translate) inversion round-trip.
            let mut m_rot: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix2(1.0, 0.0, 0.0, 1.0, 5.0, -3.0, &mut m_rot), STATUS_OK);
            assert_eq!(GdipRotateMatrix(m_rot, 90.0, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipShearMatrix(m_rot, 0.5, 0.25, MATRIX_ORDER_PREPEND), STATUS_OK);
            let mut m_rot_copy: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCloneMatrix(m_rot, &mut m_rot_copy), STATUS_OK);
            let mut inv_ok: BOOL = 0;
            assert_eq!(GdipIsMatrixInvertible(m_rot, &mut inv_ok), STATUS_OK);
            assert_eq!(inv_ok, 1);
            assert_eq!(GdipInvertMatrix(m_rot), STATUS_OK);
            assert_eq!(GdipMultiplyMatrix(m_rot, m_rot_copy, MATRIX_ORDER_APPEND), STATUS_OK);
            assert_eq!(GdipGetMatrixElements(m_rot, el.as_mut_ptr()), STATUS_OK);
            assert!((el[0] - 1.0).abs() < 1e-4 && el[1].abs() < 1e-4);
            assert!(el[2].abs() < 1e-4 && (el[3] - 1.0).abs() < 1e-4);
            assert!(el[4].abs() < 1e-4 && el[5].abs() < 1e-4);

            // Singular matrix must not be invertible.
            assert_eq!(GdipSetMatrixElements(m_rot, 1.0, 2.0, 2.0, 4.0, 0.0, 0.0), STATUS_OK);
            assert_eq!(GdipIsMatrixInvertible(m_rot, &mut inv_ok), STATUS_OK);
            assert_eq!(inv_ok, 0);
            assert_eq!(GdipInvertMatrix(m_rot), STATUS_INVALID_PARAMETER);

            // CreateMatrix3I parallelogram mapping: rect(10, 20, 10, 20) -> (100,50), (120,50), (100,110).
            let src_r = GpRect { x: 10, y: 20, width: 10, height: 20 };
            let plg = [
                GpPoint { x: 100, y: 50 },
                GpPoint { x: 120, y: 50 },
                GpPoint { x: 100, y: 110 },
            ];
            let mut m3: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix3I(&src_r, plg.as_ptr(), &mut m3), STATUS_OK);
            let mut corner = [GpPointF { x: 20.0, y: 40.0 }]; // bottom-right of src_r -> (120, 110)
            assert_eq!(GdipTransformMatrixPoints(m3, corner.as_mut_ptr(), 1), STATUS_OK);
            assert!((corner[0].x - 120.0).abs() < 1e-4 && (corner[0].y - 110.0).abs() < 1e-4);

            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_pre), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_inv), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_rot), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m_rot_copy), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m3), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn gdiplus_lockbits_hbitmap_rotateflip_clonearea_and_metadata() {
        unsafe {
            for sym in [
                "GdipGetImageDimension",
                "GdipGetImageType",
                "GdipGetImageHorizontalResolution",
                "GdipGetImageVerticalResolution",
                "GdipBitmapSetResolution",
                "GdipGetImageBounds",
                "GdipGetImageFlags",
                "GdipBitmapLockBits",
                "GdipBitmapUnlockBits",
                "GdipCreateHBITMAPFromBitmap",
                "GdipImageRotateFlip",
                "GdipCloneBitmapArea",
                "GdipCloneBitmapAreaI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // 1. Metadata queries + resolution update.
            let mut bmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(4, 3, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut bmp),
                STATUS_OK
            );
            let (mut dw, mut dh) = (0.0f32, 0.0f32);
            assert_eq!(GdipGetImageDimension(bmp, &mut dw, &mut dh), STATUS_OK);
            assert_eq!((dw, dh), (4.0, 3.0));
            let mut ty = 0u32;
            assert_eq!(GdipGetImageType(bmp, &mut ty), STATUS_OK);
            assert_eq!(ty, IMAGE_TYPE_BITMAP);
            let mut bounds = GpRectF::default();
            let mut unit = 0u32;
            assert_eq!(GdipGetImageBounds(bmp, &mut bounds, &mut unit), STATUS_OK);
            assert_eq!(bounds, GpRectF { x: 0.0, y: 0.0, width: 4.0, height: 3.0 });
            assert_eq!(unit, UNIT_PIXEL);
            let mut flags = 0u32;
            assert_eq!(GdipGetImageFlags(bmp, &mut flags), STATUS_OK);
            assert_ne!(flags & IMAGE_FLAGS_HAS_ALPHA, 0);
            assert_eq!(GdipBitmapSetResolution(bmp, 144.0, 120.0), STATUS_OK);
            let (mut xres, mut yres) = (0.0f32, 0.0f32);
            assert_eq!(GdipGetImageHorizontalResolution(bmp, &mut xres), STATUS_OK);
            assert_eq!(GdipGetImageVerticalResolution(bmp, &mut yres), STATUS_OK);
            assert_eq!((xres, yres), (144.0, 120.0));

            // 2. Direct LockBits + double-lock WrongState + write + UnlockBits.
            assert_eq!(GdipBitmapSetPixel(bmp, 0, 0, 0xFF11_2233), STATUS_OK);
            let mut bd = BitmapData {
                width: 0,
                height: 0,
                stride: 0,
                pixel_format: 0,
                scan0: std::ptr::null_mut(),
                reserved: 0,
            };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    std::ptr::null(),
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE,
                    PIXEL_FORMAT_32BPP_ARGB,
                    &mut bd,
                ),
                STATUS_OK
            );
            assert_eq!((bd.width, bd.height, bd.stride), (4, 3, 16));
            // Second concurrent lock fails with WrongState.
            let mut bd2 = bd;
            assert_eq!(
                GdipBitmapLockBits(bmp, std::ptr::null(), IMAGE_LOCK_MODE_READ, PIXEL_FORMAT_32BPP_ARGB, &mut bd2),
                STATUS_WRONG_STATE
            );
            // Direct edit pixel (1, 1) -> ARGB 0x80FF0000 (BGRA [0, 0, 0xFF, 0x80]).
            let p11 = bd.scan0.add(bd.stride as usize + 4);
            std::ptr::copy_nonoverlapping([0u8, 0, 0xFF, 0x80].as_ptr(), p11, 4);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut bd), STATUS_OK);
            let mut got = 0u32;
            assert_eq!(GdipBitmapGetPixel(bmp, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x80FF_0000);

            // 3. Converting LockBits on sub-rect (2x2 at (1,1)) as 24bppRGB read+write.
            let sub = GpRect { x: 1, y: 1, width: 2, height: 2 };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    &sub,
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE,
                    PIXEL_FORMAT_24BPP_RGB,
                    &mut bd,
                ),
                STATUS_OK
            );
            assert_eq!((bd.width, bd.height, bd.stride), (2, 2, 8)); // 2*3=6 -> 4-byte aligned 8
            // Pixel (0,0) in locked sub-rect came from (1,1): R=0xFF, G=0, B=0 -> BGR [0, 0, 0xFF].
            assert_eq!(*bd.scan0, 0);
            assert_eq!(*bd.scan0.add(1), 0);
            assert_eq!(*bd.scan0.add(2), 0xFF);
            // Mutate (1, 1) in locked sub-rect (image coords (2, 2)) to BGR [0x44, 0x55, 0x66].
            let dst22 = bd.scan0.add(bd.stride as usize + 3);
            std::ptr::copy_nonoverlapping([0x44u8, 0x55, 0x66].as_ptr(), dst22, 3);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut bd), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(bmp, 2, 2, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF66_5544);
            // Pixel outside sub-rect untouched.
            assert_eq!(GdipBitmapGetPixel(bmp, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF11_2233);

            // 4. UserInputBuf LockBits with negative (bottom-up) stride.
            let mut user_mem = vec![0u8; 2 * 8];
            let mut ubd = BitmapData {
                width: 2,
                height: 2,
                stride: -8,
                pixel_format: PIXEL_FORMAT_32BPP_ARGB,
                scan0: user_mem.as_mut_ptr().add(8),
                reserved: 0,
            };
            assert_eq!(
                GdipBitmapLockBits(
                    bmp,
                    &sub,
                    IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE | IMAGE_LOCK_MODE_USER_INPUT_BUF,
                    PIXEL_FORMAT_32BPP_ARGB,
                    &mut ubd,
                ),
                STATUS_OK
            );
            // Row 1 (image y=2, x=2 -> sub (1,1)) lives at user_mem[4..8] because stride=-8.
            assert_eq!(&user_mem[4..8], &[0x44, 0x55, 0x66, 0xFF]);
            // Modify row 0, col 0 (image (1,1)) in user_mem[8..12] to semi-transparent red 0x80FF0000.
            user_mem[8..12].copy_from_slice(&[0x00, 0x00, 0xFF, 0x80]);
            assert_eq!(GdipBitmapUnlockBits(bmp, &mut ubd), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(bmp, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0x80FF_0000);

            // 5. CreateHBITMAPFromBitmap blends semi-transparent pixel (1,1) over blue background.
            let mut hbm: usize = 0;
            assert_eq!(GdipCreateHBITMAPFromBitmap(bmp, &mut hbm, 0xFF00_00FF), STATUS_OK);
            assert_ne!(hbm, 0);
            let dc = CreateCompatibleDC(0);
            let old = SelectObject(dc, hbm);
            let c11 = crate::misc::gdi32::GetPixel(dc, 1, 1); // COLORREF 0x00BBGGRR
            let r11 = c11 & 0xFF;
            let g11 = (c11 >> 8) & 0xFF;
            let b11 = (c11 >> 16) & 0xFF;
            assert!((126..=130).contains(&r11) && g11 == 0 && (125..=129).contains(&b11), "got rgb=({r11},{g11},{b11})");
            let c00 = crate::misc::gdi32::GetPixel(dc, 0, 0);
            assert_eq!(c00, 0x0033_2211);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            // 6. CloneBitmapAreaI sub-rect with format conversion (32bppARGB -> 24bppRGB).
            let mut area: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCloneBitmapAreaI(1, 1, 2, 2, PIXEL_FORMAT_24BPP_RGB, bmp, &mut area),
                STATUS_OK
            );
            let mut afmt = 0i32;
            assert_eq!(GdipGetImagePixelFormat(area, &mut afmt), STATUS_OK);
            assert_eq!(afmt, PIXEL_FORMAT_24BPP_RGB);
            assert_eq!(GdipBitmapGetPixel(area, 1, 1, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF66_5544);
            assert_eq!(GdipDisposeImage(area), STATUS_OK);
            assert_eq!(GdipDisposeImage(bmp), STATUS_OK);

            // 7. ImageRotateFlip on 3x2 external scan0 (verifying all key transforms & immutability of caller scan0).
            let orig_bits: [u8; 24] = [
                0, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0, 0, 0, 0,
                0xFF, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0xFF, 0, 0, 0,
            ];
            let mut ext_bits = orig_bits;
            let mut rf_img: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 12, PIXEL_FORMAT_24BPP_RGB, ext_bits.as_mut_ptr(), &mut rf_img),
                STATUS_OK
            );
            assert_eq!(GdipImageRotateFlip(rf_img, 1), STATUS_OK); // Rotate90FlipNone
            let (mut rw, mut rh) = (0u32, 0u32);
            assert_eq!(GdipGetImageWidth(rf_img, &mut rw), STATUS_OK);
            assert_eq!(GdipGetImageHeight(rf_img, &mut rh), STATUS_OK);
            assert_eq!((rw, rh), (2, 3));
            // (0,0) gets old (0,1) = cyan 0xFF00FFFF; (1,0) gets old (0,0) = red 0xFFFF0000.
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_FFFF);
            assert_eq!(GdipBitmapGetPixel(rf_img, 1, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFFFF_0000);
            // Caller scan0 was not mutated.
            assert_eq!(ext_bits, orig_bits);
            assert_eq!(GdipDisposeImage(rf_img), STATUS_OK);

            // Rotate90FlipX (5): 90 deg CW then FlipX => transpose (sx=dy, sy=dx).
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, 12, PIXEL_FORMAT_24BPP_RGB, ext_bits.as_mut_ptr(), &mut rf_img),
                STATUS_OK
            );
            assert_eq!(GdipImageRotateFlip(rf_img, 5), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFFFF_0000); // old (0,0)
            assert_eq!(GdipBitmapGetPixel(rf_img, 1, 0, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_FFFF); // old (0,1)
            assert_eq!(GdipBitmapGetPixel(rf_img, 0, 2, &mut got), STATUS_OK);
            assert_eq!(got, 0xFF00_00FF); // old (2,0)
            assert_eq!(GdipDisposeImage(rf_img), STATUS_OK);

            GdiplusShutdown(tok);
        }
    }

    #[test]
    fn gdiplus_graphics_clear_rect_line_image_and_world_transform() {
        unsafe {
            for sym in [
                "GdipGetImageGraphicsContext",
                "GdipCreateFromHDC",
                "GdipDeleteGraphics",
                "GdipGraphicsClear",
                "GdipSetSmoothingMode",
                "GdipGetSmoothingMode",
                "GdipSetInterpolationMode",
                "GdipGetInterpolationMode",
                "GdipSetWorldTransform",
                "GdipGetWorldTransform",
                "GdipResetWorldTransform",
                "GdipTranslateWorldTransform",
                "GdipScaleWorldTransform",
                "GdipRotateWorldTransform",
                "GdipGetDpiX",
                "GdipGetDpiY",
                "GdipCreateSolidFill",
                "GdipDeleteBrush",
                "GdipSetSolidFillColor",
                "GdipGetSolidFillColor",
                "GdipCreatePen1",
                "GdipDeletePen",
                "GdipSetPenColor",
                "GdipGetPenColor",
                "GdipSetPenWidth",
                "GdipGetPenWidth",
                "GdipFillRectangle",
                "GdipFillRectangleI",
                "GdipDrawLine",
                "GdipDrawLineI",
                "GdipDrawImage",
                "GdipDrawImageI",
                "GdipDrawImageRect",
                "GdipDrawImageRectI",
                "GdipDrawImageRectRect",
                "GdipDrawImageRectRectI",
            ] {
                assert!(crate::lookup("gdiplus.dll", sym).is_some(), "missing export {sym}");
            }

            let tok = start_gdiplus();

            // 1. Graphics on 8x8 ARGB bitmap: Clear, FillRectangle with alpha, world transform, DrawLine.
            let mut canvas: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(8, 8, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut canvas),
                STATUS_OK
            );
            let mut gfx: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipGetImageGraphicsContext(canvas, &mut gfx), STATUS_OK);

            assert_eq!(GdipSetSmoothingMode(gfx, 4), STATUS_OK);
            let mut sm = 0i32;
            assert_eq!(GdipGetSmoothingMode(gfx, &mut sm), STATUS_OK);
            assert_eq!(sm, 4);
            assert_eq!(GdipSetInterpolationMode(gfx, INTERPOLATION_MODE_NEAREST_NEIGHBOR), STATUS_OK);
            let mut im = 0i32;
            assert_eq!(GdipGetInterpolationMode(gfx, &mut im), STATUS_OK);
            assert_eq!(im, INTERPOLATION_MODE_NEAREST_NEIGHBOR);

            // Clear to opaque blue.
            assert_eq!(GdipGraphicsClear(gfx, 0xFF00_00FF), STATUS_OK);
            let mut px = 0u32;
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_00FF);

            // Semi-transparent red fill over blue at (2, 2, 2, 2) -> purple (~128, 0, ~127).
            let mut brush: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateSolidFill(0x80FF_0000, &mut brush), STATUS_OK);
            let mut bc = 0u32;
            assert_eq!(GdipGetSolidFillColor(brush, &mut bc), STATUS_OK);
            assert_eq!(bc, 0x80FF_0000);
            assert_eq!(GdipFillRectangleI(gfx, brush, 2, 2, 2, 2), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 2, 2, &mut px), STATUS_OK);
            let r = (px >> 16) & 0xFF;
            let b = px & 0xFF;
            assert!((126..=130).contains(&r) && (125..=129).contains(&b), "blended pixel={px:#x}");

            // Translate world transform (+4, +4) and fill opaque green rect (0,0,2,2) -> lands at (4,4)..(5,5).
            assert_eq!(GdipTranslateWorldTransform(gfx, 4.0, 4.0, MATRIX_ORDER_APPEND), STATUS_OK);
            let mut m: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            assert_eq!(GdipGetWorldTransform(gfx, m), STATUS_OK);
            let mut el = [0.0f32; 6];
            assert_eq!(GdipGetMatrixElements(m, el.as_mut_ptr()), STATUS_OK);
            assert_eq!(el, [1.0, 0.0, 0.0, 1.0, 4.0, 4.0]);
            assert_eq!(GdipSetSolidFillColor(brush, 0xFF00_FF00), STATUS_OK);
            assert_eq!(GdipFillRectangle(gfx, brush, 0.0, 0.0, 2.0, 2.0), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 5, 5, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_FF00);
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_00FF);

            assert_eq!(GdipResetWorldTransform(gfx), STATUS_OK);

            // Draw white 1px horizontal line across y=7.
            let mut pen: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreatePen1(0xFFFF_FFFF, 1.0, UNIT_PIXEL, &mut pen), STATUS_OK);
            let mut pw = 0.0f32;
            assert_eq!(GdipGetPenWidth(pen, &mut pw), STATUS_OK);
            assert_eq!(pw, 1.0);
            assert_eq!(GdipDrawLineI(gfx, pen, 0, 7, 7, 7), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 3, 7, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_FFFF);

            // Draw a 2x2 sprite scaled 2x onto (0, 0, 4, 4).
            let mut sprite: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 0, PIXEL_FORMAT_32BPP_ARGB, std::ptr::null_mut(), &mut sprite),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(sprite, 0, 0, 0xFFFF_AA00), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(sprite, 1, 1, 0xFF00_AAFF), STATUS_OK);
            assert_eq!(GdipDrawImageRectI(gfx, sprite, 0, 0, 4, 4), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(canvas, 0, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_AA00);
            assert_eq!(GdipBitmapGetPixel(canvas, 3, 3, &mut px), STATUS_OK);
            assert_eq!(px, 0xFF00_AAFF);

            // Self-blit must not deadlock.
            assert_eq!(
                GdipDrawImageRectRectI(
                    gfx,
                    canvas,
                    4,
                    0,
                    2,
                    2,
                    0,
                    0,
                    2,
                    2,
                    UNIT_PIXEL,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                STATUS_OK
            );
            assert_eq!(GdipBitmapGetPixel(canvas, 4, 0, &mut px), STATUS_OK);
            assert_eq!(px, 0xFFFF_AA00);

            // 2. GdipCreateFromHDC onto a 32bpp GDI DIB section.
            let dc = CreateCompatibleDC(0);
            let bmi = make_bmi32(4, 4);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, hbm);
            let mut hdc_gfx: *mut c_void = std::ptr::null_mut();
            assert_eq!(GdipCreateFromHDC(dc, &mut hdc_gfx), STATUS_OK);
            assert_eq!(GdipGraphicsClear(hdc_gfx, 0xFF10_2030), STATUS_OK);
            assert_eq!(GdipFillRectangleI(hdc_gfx, brush, 1, 1, 2, 2), STATUS_OK);
            assert_eq!(crate::misc::gdi32::GetPixel(dc, 0, 0), 0x0030_2010);
            assert_eq!(crate::misc::gdi32::GetPixel(dc, 2, 2), 0x0000_FF00);
            assert_eq!(GdipDeleteGraphics(hdc_gfx), STATUS_OK);
            SelectObject(dc, old);
            DeleteObject(hbm);
            DeleteDC(dc);

            assert_eq!(GdipDeletePen(pen), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(sprite), STATUS_OK);
            assert_eq!(GdipDisposeImage(canvas), STATUS_OK);
            GdiplusShutdown(tok);
        }
    }
}
