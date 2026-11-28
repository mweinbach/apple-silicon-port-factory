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

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// GDI+ Status Codes (gdiplustypes.h)
// ============================================================================

pub type GpStatus = u32;

const STATUS_OK: GpStatus = 0;
const STATUS_GENERIC_ERROR: GpStatus = 1;
const STATUS_INVALID_PARAMETER: GpStatus = 2;
const STATUS_OUT_OF_MEMORY: GpStatus = 3;
const STATUS_INSUFFICIENT_BUFFER: GpStatus = 5;
const STATUS_FILE_NOT_FOUND: GpStatus = 10;
const STATUS_ACCESS_DENIED: GpStatus = 12;
const STATUS_UNKNOWN_IMAGE_FORMAT: GpStatus = 13;
const STATUS_UNSUPPORTED_GDIPLUS_VERSION: GpStatus = 17;
const STATUS_GDIPLUS_NOT_INITIALIZED: GpStatus = 18;

// ============================================================================
// GDI+ PixelFormat Constants (gdipluspixelformats.h)
// ============================================================================

pub type PixelFormat = i32;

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

#[derive(Clone)]
enum PixelBacking {
    /// GDI+-owned top-down pixel buffer in native `pixel_format` with 4-byte-aligned `stride`.
    Owned { bytes: Vec<u8>, stride: usize },
    /// Live caller-owned `scan0` buffer (`stride` may be negative for bottom-up scanlines).
    /// Read via `crate::crash::safe_read` so invalid/freed pointers fail honestly instead of faulting.
    External { scan0: usize, stride: isize },
}

#[derive(Clone)]
struct GpImageObj {
    width: u32,
    height: u32,
    format: PixelFormat,
    raw_format: [u8; 16],
    backing: PixelBacking,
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
    let handle = insert_image(GpImageObj {
        width,
        height,
        // Per Windows GDI+ contract, Bitmap::FromHBITMAP ignores the HBITMAP alpha channel
        // and produces an opaque 32bppRGB bitmap.
        format: PIXEL_FORMAT_32BPP_RGB,
        raw_format: IMAGE_FORMAT_MEMORY_BMP,
        backing: PixelBacking::Owned {
            bytes: bgra_opaque,
            stride,
        },
    });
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

    let handle = insert_image(GpImageObj {
        width: w,
        height: h,
        format,
        raw_format: IMAGE_FORMAT_MEMORY_BMP,
        backing,
    });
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
        let handle = insert_image(GpImageObj {
            width,
            height,
            format,
            raw_format,
            backing: PixelBacking::Owned {
                bytes: bgra,
                stride,
            },
        });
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
            PixelBacking::Owned { .. } => src.clone(),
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
                GpImageObj {
                    width: src.width,
                    height: src.height,
                    format: src.format,
                    raw_format: src.raw_format,
                    backing: PixelBacking::Owned {
                        bytes: copy,
                        stride: owned_stride,
                    },
                }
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
}
