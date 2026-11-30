//! `msrle32.dll` — Microsoft RLE (BI_RLE8 / BI_RLE4) Video for Windows codec driver.
//!
//! Ported from Wine 11.23 `dlls/msrle32/` (LGPL-2.1-or-later).
//!
//! Also provides shared `pub(crate)` Video for Windows (`vfw.h`) wire structures,
//! constants, and DIB helpers reused by `msvidc32`, `iccvid`, `iyuv_32`, and `ir50_32`.

use std::ffi::c_void;
use std::ptr;

use crate::types::{DWORD, LONG_PTR, UINT};

pub(crate) type LPARAM = LONG_PTR;
pub(crate) type LRESULT = LONG_PTR;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Shared Video for Windows (vfw.h / mmddk.h) Constants & Wire Structures
// ============================================================================

pub(crate) const DRV_LOAD: UINT = 0x0001;
pub(crate) const DRV_ENABLE: UINT = 0x0002;
pub(crate) const DRV_OPEN: UINT = 0x0003;
pub(crate) const DRV_CLOSE: UINT = 0x0004;
pub(crate) const DRV_DISABLE: UINT = 0x0005;
pub(crate) const DRV_FREE: UINT = 0x0006;
pub(crate) const DRV_CONFIGURE: UINT = 0x0007;
pub(crate) const DRV_QUERYCONFIGURE: UINT = 0x0008;
pub(crate) const DRV_INSTALL: UINT = 0x0009;
pub(crate) const DRV_REMOVE: UINT = 0x000A;
pub(crate) const DRV_USER: UINT = 0x4000;

pub(crate) const DRVCNF_OK: LRESULT = 1;

pub(crate) const ICERR_OK: LRESULT = 0;
pub(crate) const ICERR_UNSUPPORTED: LRESULT = -1;
pub(crate) const ICERR_BADFORMAT: LRESULT = -2;
pub(crate) const ICERR_MEMORY: LRESULT = -3;
pub(crate) const ICERR_BADPARAM: LRESULT = -6;
pub(crate) const ICERR_BADHANDLE: LRESULT = -8;
pub(crate) const ICERR_ERROR: LRESULT = -100;
pub(crate) const ICERR_GOTOKEYFRAME: LRESULT = 3;

pub(crate) const ICM_USER: UINT = DRV_USER;
pub(crate) const ICM_RESERVED: UINT = DRV_USER + 0x1000;

pub(crate) const ICM_GETSTATE: UINT = ICM_RESERVED;
pub(crate) const ICM_SETSTATE: UINT = ICM_RESERVED + 1;
pub(crate) const ICM_GETINFO: UINT = ICM_RESERVED + 2;
pub(crate) const ICM_CONFIGURE: UINT = ICM_RESERVED + 10;
pub(crate) const ICM_ABOUT: UINT = ICM_RESERVED + 11;
pub(crate) const ICM_GETDEFAULTQUALITY: UINT = ICM_RESERVED + 30;
pub(crate) const ICM_GETQUALITY: UINT = ICM_RESERVED + 31;
pub(crate) const ICM_SETQUALITY: UINT = ICM_RESERVED + 32;

pub(crate) const ICM_COMPRESS_GET_FORMAT: UINT = ICM_USER + 4;
pub(crate) const ICM_COMPRESS_GET_SIZE: UINT = ICM_USER + 5;
pub(crate) const ICM_COMPRESS_QUERY: UINT = ICM_USER + 6;
pub(crate) const ICM_COMPRESS_BEGIN: UINT = ICM_USER + 7;
pub(crate) const ICM_COMPRESS: UINT = ICM_USER + 8;
pub(crate) const ICM_COMPRESS_END: UINT = ICM_USER + 9;
pub(crate) const ICM_DECOMPRESS_GET_FORMAT: UINT = ICM_USER + 10;
pub(crate) const ICM_DECOMPRESS_QUERY: UINT = ICM_USER + 11;
pub(crate) const ICM_DECOMPRESS_BEGIN: UINT = ICM_USER + 12;
pub(crate) const ICM_DECOMPRESS: UINT = ICM_USER + 13;
pub(crate) const ICM_DECOMPRESS_END: UINT = ICM_USER + 14;
pub(crate) const ICM_DECOMPRESS_SET_PALETTE: UINT = ICM_USER + 29;
pub(crate) const ICM_DECOMPRESS_GET_PALETTE: UINT = ICM_USER + 30;
pub(crate) const ICM_GETDEFAULTKEYFRAMERATE: UINT = ICM_USER + 42;
pub(crate) const ICM_DECOMPRESSEX_BEGIN: UINT = ICM_USER + 60;
pub(crate) const ICM_DECOMPRESSEX_QUERY: UINT = ICM_USER + 61;
pub(crate) const ICM_DECOMPRESSEX: UINT = ICM_USER + 62;
pub(crate) const ICM_DECOMPRESSEX_END: UINT = ICM_USER + 63;

pub(crate) const VIDCF_QUALITY: u32 = 0x0001;
pub(crate) const VIDCF_CRUNCH: u32 = 0x0002;
pub(crate) const VIDCF_TEMPORAL: u32 = 0x0004;
pub(crate) const VIDCF_FASTTEMPORALC: u32 = 0x0020;

pub(crate) const ICCOMPRESS_KEYFRAME: u32 = 0x0000_0001;
pub(crate) const AVIIF_KEYFRAME: u32 = 0x0000_0010;
pub(crate) const ICDECOMPRESS_HURRYUP: u32 = 0x8000_0000;
pub(crate) const ICDECOMPRESS_NULLFRAME: u32 = 0x1000_0000;

pub(crate) const BI_RGB: u32 = 0;
pub(crate) const BI_RLE8: u32 = 1;
pub(crate) const BI_RLE4: u32 = 2;
pub(crate) const BI_BITFIELDS: u32 = 3;

pub(crate) const ICVERSION: u32 = 0x0104;

#[inline]
pub(crate) const fn make_fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    u32::from_le_bytes([a, b, c, d])
}

#[inline]
pub(crate) const fn fourcc_eq_ci(a: u32, b: u32) -> bool {
    ((a ^ b) & !0x2020_2020) == 0
}

pub(crate) const ICTYPE_VIDEO: u32 = make_fourcc(b'v', b'i', b'd', b'c');
const FOURCC_MRLE: u32 = make_fourcc(b'm', b'r', b'l', b'e');
const FOURCC_RLE: u32 = make_fourcc(b'r', b'l', b'e', b' ');
const FOURCC_RLE4: u32 = make_fourcc(b'r', b'l', b'e', b'4');
const FOURCC_RLE8: u32 = make_fourcc(b'r', b'l', b'e', b'8');
const FOURCC_DIB: u32 = make_fourcc(b'D', b'I', b'B', b' ');

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct BitmapInfoHeader {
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
const _: () = assert!(std::mem::size_of::<BitmapInfoHeader>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct RgbQuad {
    pub rgb_blue: u8,
    pub rgb_green: u8,
    pub rgb_red: u8,
    pub rgb_reserved: u8,
}
const _: () = assert!(std::mem::size_of::<RgbQuad>() == 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IcOpen {
    pub dw_size: u32,
    pub fcc_type: u32,
    pub fcc_handler: u32,
    pub dw_version: u32,
    pub dw_flags: u32,
    pub dw_error: LRESULT,
    pub p_v1_reserved: *mut c_void,
    pub p_v2_reserved: *mut c_void,
    pub dn_dev_node: u32,
}
const _: () = assert!(std::mem::size_of::<IcOpen>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IcInfo {
    pub dw_size: u32,
    pub fcc_type: u32,
    pub fcc_handler: u32,
    pub dw_flags: u32,
    pub dw_version: u32,
    pub dw_version_icm: u32,
    pub sz_name: [u16; 16],
    pub sz_description: [u16; 128],
    pub sz_driver: [u16; 128],
}
const _: () = assert!(std::mem::size_of::<IcInfo>() == 568);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IcCompress {
    pub dw_flags: u32,
    pub lpbi_output: *mut BitmapInfoHeader,
    pub lp_output: *mut u8,
    pub lpbi_input: *const BitmapInfoHeader,
    pub lp_input: *const u8,
    pub lpckid: *mut u32,
    pub lpdw_flags: *mut u32,
    pub l_frame_num: i32,
    pub dw_frame_size: u32,
    pub dw_quality: u32,
    pub lpbi_prev: *const BitmapInfoHeader,
    pub lp_prev: *const u8,
}
const _: () = assert!(std::mem::size_of::<IcCompress>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IcDecompress {
    pub dw_flags: u32,
    pub lpbi_input: *const BitmapInfoHeader,
    pub lp_input: *const u8,
    pub lpbi_output: *mut BitmapInfoHeader,
    pub lp_output: *mut u8,
    pub ckid: u32,
}
const _: () = assert!(std::mem::size_of::<IcDecompress>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IcDecompressEx {
    pub dw_flags: u32,
    pub lpbi_src: *const BitmapInfoHeader,
    pub lp_src: *const u8,
    pub lpbi_dst: *mut BitmapInfoHeader,
    pub lp_dst: *mut u8,
    pub x_dst: i32,
    pub y_dst: i32,
    pub dx_dst: i32,
    pub dy_dst: i32,
    pub x_src: i32,
    pub y_src: i32,
    pub dx_src: i32,
    pub dy_src: i32,
}
const _: () = assert!(std::mem::size_of::<IcDecompressEx>() == 72);

#[inline]
pub(crate) fn dib_row_bytes(width: i32, bpp: u16) -> Option<usize> {
    if width <= 0 || bpp == 0 {
        return None;
    }
    let bits = (width as u64).checked_mul(bpp as u64)?;
    let bytes = bits.checked_add(31)? / 32 * 4;
    usize::try_from(bytes).ok()
}

#[inline]
pub(crate) fn write_wide_array<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    for (slot, ch) in dst.iter_mut().take(N.saturating_sub(1)).zip(s.encode_utf16()) {
        *slot = ch;
    }
}

pub(crate) unsafe fn write_icinfo(
    out_ptr: *mut IcInfo,
    out_size: usize,
    fcc_handler: u32,
    dw_flags: u32,
    dw_version: u32,
    name: &str,
    description: &str,
    driver: &str,
) -> LRESULT {
    if out_ptr.is_null() {
        return std::mem::size_of::<IcInfo>() as LRESULT;
    }
    if out_size < std::mem::size_of::<IcInfo>() {
        return 0;
    }
    let mut info = IcInfo {
        dw_size: std::mem::size_of::<IcInfo>() as u32,
        fcc_type: ICTYPE_VIDEO,
        fcc_handler,
        dw_flags,
        dw_version,
        dw_version_icm: ICVERSION,
        sz_name: [0; 16],
        sz_description: [0; 128],
        sz_driver: [0; 128],
    };
    write_wide_array(&mut info.sz_name, name);
    write_wide_array(&mut info.sz_description, description);
    write_wide_array(&mut info.sz_driver, driver);
    ptr::write_unaligned(out_ptr, info);
    std::mem::size_of::<IcInfo>() as LRESULT
}

// ============================================================================
// MSRLE32 Codec Instance State
// ============================================================================

struct MsrleCodec {
    fcc_handler: u32,
    quality: u32,
    compress_active: bool,
    decompress_active: bool,
    palette_map: Vec<u8>,
    prev_pixels: Vec<u8>,
    prev_width: usize,
    prev_height: usize,
    prev_frame_num: i32,
}

impl MsrleCodec {
    fn new(fcc_handler: u32) -> Self {
        Self {
            fcc_handler,
            quality: 8500,
            compress_active: false,
            decompress_active: false,
            palette_map: Vec::new(),
            prev_pixels: Vec::new(),
            prev_width: 0,
            prev_height: 0,
            prev_frame_num: -1,
        }
    }
}

fn is_supported_mrle(bi: &BitmapInfoHeader) -> bool {
    if bi.bi_size < std::mem::size_of::<BitmapInfoHeader>() as u32 || bi.bi_planes != 1 {
        return false;
    }
    if bi.bi_width <= 0 || bi.bi_height == 0 || bi.bi_height == i32::MIN {
        return false;
    }
    match bi.bi_compression {
        BI_RLE4 => bi.bi_bit_count == 4 && (bi.bi_width % 2) == 0,
        BI_RLE8 => bi.bi_bit_count == 8,
        _ => false,
    }
}

fn is_supported_dib(bi: &BitmapInfoHeader) -> bool {
    if bi.bi_size < std::mem::size_of::<BitmapInfoHeader>() as u32 || bi.bi_planes != 1 {
        return false;
    }
    if bi.bi_compression != BI_RGB && bi.bi_compression != BI_BITFIELDS {
        return false;
    }
    if !matches!(bi.bi_bit_count, 1 | 4 | 8 | 15 | 16 | 24 | 32) {
        return false;
    }
    if bi.bi_width <= 0 || bi.bi_height == 0 || bi.bi_height == i32::MIN {
        return false;
    }
    let abs_h = bi.bi_height.unsigned_abs() as u64;
    let Some(stride) = dib_row_bytes(bi.bi_width, bi.bi_bit_count) else {
        return false;
    };
    if (stride as u64).saturating_mul(abs_h) >= (1u64 << 31) - 1 {
        return false;
    }
    if bi.bi_bit_count >= 15 && bi.bi_clr_used > 0 {
        return false;
    }
    true
}

fn palette_count(bi: &BitmapInfoHeader) -> usize {
    if bi.bi_bit_count > 8 {
        return 0;
    }
    let max_entries = 1usize << (bi.bi_bit_count as usize);
    if bi.bi_clr_used == 0 {
        max_entries
    } else {
        (bi.bi_clr_used as usize).min(max_entries)
    }
}

unsafe fn read_palette(bi_ptr: *const BitmapInfoHeader, bi: &BitmapInfoHeader) -> Vec<RgbQuad> {
    let count = palette_count(bi);
    if count == 0 {
        return Vec::new();
    }
    let pal_base = (bi_ptr as *const u8).add(bi.bi_size as usize) as *const RgbQuad;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(ptr::read_unaligned(pal_base.add(i)));
    }
    out
}

fn nearest_palette_index(palette: &[RgbQuad], target: RgbQuad) -> u8 {
    if palette.is_empty() {
        return 0;
    }
    let mut best_idx = 0usize;
    let mut best_dist = i64::MAX;
    for (i, c) in palette.iter().enumerate() {
        let dr = c.rgb_red as i64 - target.rgb_red as i64;
        let dg = c.rgb_green as i64 - target.rgb_green as i64;
        let db = c.rgb_blue as i64 - target.rgb_blue as i64;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_dist {
            best_dist = dist;
            best_idx = i;
            if dist == 0 {
                break;
            }
        }
    }
    best_idx as u8
}

fn max_compressed_size(bi: &BitmapInfoHeader) -> usize {
    let w = bi.bi_width.unsigned_abs() as usize;
    let h = bi.bi_height.unsigned_abs() as usize;
    let a = w / 255;
    let b = w % 255;
    let per_line = if bi.bi_bit_count <= 4 {
        let mut s = a * (2 + 128) + 2;
        if b > 0 {
            s += 2 + ((b + 1) / 2) + (((b + 1) / 2) & 1);
        }
        s
    } else {
        let mut s = a * (2 + 256) + 2;
        if b > 0 {
            s += 2 + b + (b & 1);
        }
        s
    };
    per_line.saturating_mul(h).saturating_add(4)
}

// ============================================================================
// Core BI_RLE8 / BI_RLE4 Encoder & Decoder
// ============================================================================

/// Read unpacked palette indices (1 byte per pixel, bottom-up scanlines matching DIB storage).
unsafe fn unpack_dib_indices(
    bi: &BitmapInfoHeader,
    src: *const u8,
    palette_map: &[u8],
) -> Option<Vec<u8>> {
    let w = bi.bi_width as usize;
    let h = bi.bi_height.unsigned_abs() as usize;
    let stride = dib_row_bytes(bi.bi_width, bi.bi_bit_count)?;
    let mut pixels = vec![0u8; w.checked_mul(h)?];

    for y in 0..h {
        let row_ptr = src.add(y * stride);
        let dst_row = &mut pixels[y * w..(y + 1) * w];
        match bi.bi_bit_count {
            8 => {
                for (x, slot) in dst_row.iter_mut().enumerate() {
                    let raw = ptr::read_unaligned(row_ptr.add(x));
                    *slot = palette_map.get(raw as usize).copied().unwrap_or(raw);
                }
            }
            4 => {
                for x in 0..w {
                    let byte = ptr::read_unaligned(row_ptr.add(x / 2));
                    let raw = if (x & 1) == 0 {
                        (byte >> 4) & 0x0F
                    } else {
                        byte & 0x0F
                    };
                    dst_row[x] = palette_map.get(raw as usize).copied().unwrap_or(raw) & 0x0F;
                }
            }
            1 => {
                for x in 0..w {
                    let byte = ptr::read_unaligned(row_ptr.add(x / 8));
                    let raw = (byte >> (7 - (x & 7))) & 1;
                    dst_row[x] = palette_map.get(raw as usize).copied().unwrap_or(raw);
                }
            }
            _ => return None,
        }
    }
    Some(pixels)
}

/// Encode unpacked 8-bit palette indices (`w * h`) into `BI_RLE8` bitstream.
pub(crate) fn encode_rle8(
    pixels: &[u8],
    prev_pixels: Option<&[u8]>,
    w: usize,
    h: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h).min(65536) + 16);
    let mut cur_x: usize = 0;
    let mut cur_y: usize = 0;

    let emit_delta = |out: &mut Vec<u8>, from_x: &mut usize, from_y: &mut usize, to_x: usize, to_y: usize| {
        if to_x < *from_x {
            // Move to start of next line so dx is non-negative.
            out.push(0);
            out.push(0); // EOL
            *from_x = 0;
            *from_y += 1;
        }
        while *from_x < to_x || *from_y < to_y {
            let dx = (to_x - *from_x).min(255);
            let dy = (to_y - *from_y).min(255);
            out.push(0);
            out.push(2);
            out.push(dx as u8);
            out.push(dy as u8);
            *from_x += dx;
            *from_y += dy;
        }
    };

    for y in 0..h {
        let row = &pixels[y * w..(y + 1) * w];
        let prev_row = prev_pixels.map(|p| &p[y * w..(y + 1) * w]);
        let mut x = 0usize;

        while x < w {
            // In delta mode, skip runs of unchanged pixels.
            if let Some(pr) = prev_row {
                if row[x] == pr[x] {
                    let mut skip = 1usize;
                    while x + skip < w && row[x + skip] == pr[x + skip] {
                        skip += 1;
                    }
                    // If the entire rest of the row is unchanged, stop encoding this row.
                    if x + skip == w {
                        break;
                    }
                    // Skip only if jumping is at least as cheap as encoding (delta = 4 bytes).
                    if skip >= 4 || (cur_y < y) {
                        x += skip;
                        continue;
                    }
                }
            }

            if cur_y != y || cur_x != x {
                emit_delta(&mut out, &mut cur_x, &mut cur_y, x, y);
            }

            // Measure identical-pixel run.
            let val = row[x];
            let mut run = 1usize;
            while x + run < w && run < 255 && row[x + run] == val {
                run += 1;
            }

            if run >= 2 {
                out.push(run as u8);
                out.push(val);
                x += run;
                cur_x += run;
            } else {
                // Collect literal run up to 255 until we hit a repeated run of >= 3
                // or (in delta mode) an unchanged stretch of >= 4.
                let start = x;
                let mut lit = 1usize;
                while start + lit < w && lit < 255 {
                    let pos = start + lit;
                    if pos + 2 < w && row[pos] == row[pos + 1] && row[pos] == row[pos + 2] {
                        break;
                    }
                    if let Some(pr) = prev_row {
                        if pos + 3 < w
                            && row[pos] == pr[pos]
                            && row[pos + 1] == pr[pos + 1]
                            && row[pos + 2] == pr[pos + 2]
                            && row[pos + 3] == pr[pos + 3]
                        {
                            break;
                        }
                    }
                    lit += 1;
                }

                if lit >= 3 {
                    out.push(0);
                    out.push(lit as u8);
                    out.extend_from_slice(&row[start..start + lit]);
                    if (lit & 1) != 0 {
                        out.push(0); // word alignment padding
                    }
                } else {
                    for &px in &row[start..start + lit] {
                        out.push(1);
                        out.push(px);
                    }
                }
                x += lit;
                cur_x += lit;
            }
        }

        if prev_row.is_none() && y + 1 < h {
            out.push(0);
            out.push(0); // EOL
            cur_x = 0;
            cur_y = y + 1;
        }
    }

    // End of bitmap
    out.push(0);
    out.push(1);
    out
}

/// Encode unpacked 4-bit palette indices (`w * h`, values 0..=15) into `BI_RLE4` bitstream.
pub(crate) fn encode_rle4(
    pixels: &[u8],
    prev_pixels: Option<&[u8]>,
    w: usize,
    h: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h / 2).min(65536) + 16);
    let mut cur_x: usize = 0;
    let mut cur_y: usize = 0;

    let emit_delta = |out: &mut Vec<u8>, from_x: &mut usize, from_y: &mut usize, to_x: usize, to_y: usize| {
        if to_x < *from_x {
            out.push(0);
            out.push(0);
            *from_x = 0;
            *from_y += 1;
        }
        while *from_x < to_x || *from_y < to_y {
            let dx = (to_x - *from_x).min(255);
            let dy = (to_y - *from_y).min(255);
            out.push(0);
            out.push(2);
            out.push(dx as u8);
            out.push(dy as u8);
            *from_x += dx;
            *from_y += dy;
        }
    };

    for y in 0..h {
        let row = &pixels[y * w..(y + 1) * w];
        let prev_row = prev_pixels.map(|p| &p[y * w..(y + 1) * w]);
        let mut x = 0usize;

        while x < w {
            if let Some(pr) = prev_row {
                if (row[x] & 0x0F) == (pr[x] & 0x0F) {
                    let mut skip = 1usize;
                    while x + skip < w && (row[x + skip] & 0x0F) == (pr[x + skip] & 0x0F) {
                        skip += 1;
                    }
                    if x + skip == w {
                        break;
                    }
                    if skip >= 6 || (cur_y < y) {
                        x += skip;
                        continue;
                    }
                }
            }

            if cur_y != y || cur_x != x {
                emit_delta(&mut out, &mut cur_x, &mut cur_y, x, y);
            }

            // RLE4 encoded runs repeat a 2-pixel pattern (hi, lo, hi, lo, ...).
            let hi = row[x] & 0x0F;
            let lo = if x + 1 < w { row[x + 1] & 0x0F } else { hi };
            let mut run = 1usize;
            while x + run < w && run < 255 {
                let expected = if (run & 1) == 0 { hi } else { lo };
                if (row[x + run] & 0x0F) != expected {
                    break;
                }
                run += 1;
            }

            if run >= 3 || (run == 2 && (x + 2 == w || hi == lo)) {
                out.push(run as u8);
                out.push((hi << 4) | lo);
                x += run;
                cur_x += run;
            } else {
                // Collect absolute run up to 255 pixels.
                let start = x;
                let mut lit = 1usize;
                while start + lit < w && lit < 255 {
                    let pos = start + lit;
                    if pos + 3 < w {
                        let a = row[pos] & 0x0F;
                        let b = row[pos + 1] & 0x0F;
                        if (row[pos + 2] & 0x0F) == a && (row[pos + 3] & 0x0F) == b {
                            break;
                        }
                    }
                    if let Some(pr) = prev_row {
                        if pos + 5 < w
                            && (0..6).all(|k| (row[pos + k] & 0x0F) == (pr[pos + k] & 0x0F))
                        {
                            break;
                        }
                    }
                    lit += 1;
                }

                if lit >= 3 {
                    out.push(0);
                    out.push(lit as u8);
                    let mut i = 0usize;
                    let mut packed_bytes = 0usize;
                    while i < lit {
                        let p0 = row[start + i] & 0x0F;
                        let p1 = if i + 1 < lit {
                            row[start + i + 1] & 0x0F
                        } else {
                            0
                        };
                        out.push((p0 << 4) | p1);
                        packed_bytes += 1;
                        i += 2;
                    }
                    if (packed_bytes & 1) != 0 {
                        out.push(0); // word alignment padding
                    }
                } else {
                    let p0 = row[start] & 0x0F;
                    let p1 = if lit == 2 { row[start + 1] & 0x0F } else { 0 };
                    out.push(lit as u8);
                    out.push((p0 << 4) | p1);
                }
                x += lit;
                cur_x += lit;
            }
        }

        if prev_row.is_none() && y + 1 < h {
            out.push(0);
            out.push(0);
            cur_x = 0;
            cur_y = y + 1;
        }
    }

    out.push(0);
    out.push(1);
    out
}

/// Decode a `BI_RLE8` bitstream into an 8bpp DIB output buffer.
unsafe fn decode_rle8(
    bi_in: &BitmapInfoHeader,
    src: *const u8,
    bi_out: &BitmapInfoHeader,
    dst: *mut u8,
) -> LRESULT {
    let w = bi_out.bi_width as usize;
    let h = bi_out.bi_height.unsigned_abs() as usize;
    let Some(stride) = dib_row_bytes(bi_out.bi_width, 8) else {
        return ICERR_BADFORMAT;
    };
    let max_in = if bi_in.bi_size_image > 0 {
        bi_in.bi_size_image as usize
    } else {
        max_compressed_size(bi_in)
    };
    let top_down = bi_out.bi_height < 0;

    let mut pos = 0usize;
    let mut x = 0usize;
    let mut y = 0usize;

    let write_px = |px_x: usize, px_y: usize, val: u8| {
        if px_x < w && px_y < h {
            let row = if top_down { h - 1 - px_y } else { px_y };
            ptr::write_unaligned(dst.add(row * stride + px_x), val);
        }
    };

    while pos + 2 <= max_in {
        let count = ptr::read_unaligned(src.add(pos));
        let second = ptr::read_unaligned(src.add(pos + 1));
        pos += 2;

        if count > 0 {
            let n = count as usize;
            for _ in 0..n {
                write_px(x, y, second);
                x = x.saturating_add(1);
            }
        } else {
            match second {
                0 => {
                    // End of line
                    x = 0;
                    y = y.saturating_add(1);
                }
                1 => {
                    // End of bitmap
                    break;
                }
                2 => {
                    // Delta
                    if pos + 2 > max_in {
                        break;
                    }
                    let dx = ptr::read_unaligned(src.add(pos)) as usize;
                    let dy = ptr::read_unaligned(src.add(pos + 1)) as usize;
                    pos += 2;
                    x = x.saturating_add(dx);
                    y = y.saturating_add(dy);
                }
                n_byte => {
                    // Absolute mode
                    let n = n_byte as usize;
                    if pos + n > max_in {
                        return ICERR_ERROR;
                    }
                    for i in 0..n {
                        let val = ptr::read_unaligned(src.add(pos + i));
                        write_px(x, y, val);
                        x = x.saturating_add(1);
                    }
                    pos += n;
                    if (n & 1) != 0 && pos < max_in {
                        pos += 1;
                    }
                }
            }
        }
    }

    ICERR_OK
}

/// Decode a `BI_RLE4` bitstream into a 4bpp DIB output buffer.
unsafe fn decode_rle4(
    bi_in: &BitmapInfoHeader,
    src: *const u8,
    bi_out: &BitmapInfoHeader,
    dst: *mut u8,
) -> LRESULT {
    let w = bi_out.bi_width as usize;
    let h = bi_out.bi_height.unsigned_abs() as usize;
    let Some(stride) = dib_row_bytes(bi_out.bi_width, 4) else {
        return ICERR_BADFORMAT;
    };
    let max_in = if bi_in.bi_size_image > 0 {
        bi_in.bi_size_image as usize
    } else {
        max_compressed_size(bi_in)
    };
    let top_down = bi_out.bi_height < 0;

    let mut pos = 0usize;
    let mut x = 0usize;
    let mut y = 0usize;

    let write_nibble = |px_x: usize, px_y: usize, nib: u8| {
        if px_x < w && px_y < h {
            let row = if top_down { h - 1 - px_y } else { px_y };
            let ptr_byte = dst.add(row * stride + (px_x / 2));
            let cur = ptr::read_unaligned(ptr_byte);
            let updated = if (px_x & 1) == 0 {
                (cur & 0x0F) | ((nib & 0x0F) << 4)
            } else {
                (cur & 0xF0) | (nib & 0x0F)
            };
            ptr::write_unaligned(ptr_byte, updated);
        }
    };

    while pos + 2 <= max_in {
        let count = ptr::read_unaligned(src.add(pos));
        let second = ptr::read_unaligned(src.add(pos + 1));
        pos += 2;

        if count > 0 {
            let hi = (second >> 4) & 0x0F;
            let lo = second & 0x0F;
            for i in 0..(count as usize) {
                write_nibble(x, y, if (i & 1) == 0 { hi } else { lo });
                x = x.saturating_add(1);
            }
        } else {
            match second {
                0 => {
                    x = 0;
                    y = y.saturating_add(1);
                }
                1 => {
                    break;
                }
                2 => {
                    if pos + 2 > max_in {
                        break;
                    }
                    let dx = ptr::read_unaligned(src.add(pos)) as usize;
                    let dy = ptr::read_unaligned(src.add(pos + 1)) as usize;
                    pos += 2;
                    x = x.saturating_add(dx);
                    y = y.saturating_add(dy);
                }
                n_byte => {
                    let n = n_byte as usize;
                    let byte_len = n.div_ceil(2);
                    if pos + byte_len > max_in {
                        return ICERR_ERROR;
                    }
                    for i in 0..n {
                        let b = ptr::read_unaligned(src.add(pos + (i / 2)));
                        let nib = if (i & 1) == 0 { (b >> 4) & 0x0F } else { b & 0x0F };
                        write_nibble(x, y, nib);
                        x = x.saturating_add(1);
                    }
                    pos += byte_len;
                    if (byte_len & 1) != 0 && pos < max_in {
                        pos += 1;
                    }
                }
            }
        }
    }

    ICERR_OK
}

// ============================================================================
// VFW Message Handlers
// ============================================================================

unsafe fn compress_query(
    codec: &MsrleCodec,
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() && lpbi_out.is_null() {
        return ICERR_BADPARAM;
    }
    let bi_in = if !lpbi_in.is_null() {
        let bi = ptr::read_unaligned(lpbi_in);
        if !is_supported_dib(&bi) {
            return ICERR_BADFORMAT;
        }
        if bi.bi_bit_count <= 4 && (bi.bi_width % 2) != 0 {
            return ICERR_BADFORMAT;
        }
        if fourcc_eq_ci(codec.fcc_handler, FOURCC_RLE4) && bi.bi_bit_count > 4 {
            return ICERR_UNSUPPORTED;
        }
        if bi.bi_bit_count > 8 {
            return ICERR_UNSUPPORTED;
        }
        Some(bi)
    } else {
        None
    };

    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if !is_supported_mrle(&bi_out) {
            return ICERR_BADFORMAT;
        }
        if let Some(ref bi_i) = bi_in {
            if bi_i.bi_width != bi_out.bi_width
                || bi_i.bi_height.unsigned_abs() != bi_out.bi_height.unsigned_abs()
                || bi_i.bi_bit_count > bi_out.bi_bit_count
            {
                return ICERR_UNSUPPORTED;
            }
        }
    }
    ICERR_OK
}

unsafe fn compress_get_format(
    codec: &MsrleCodec,
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *mut BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    if compress_query(codec, lpbi_in, ptr::null()) != ICERR_OK {
        return ICERR_BADFORMAT;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    let out_bpp: u16 = if bi_in.bi_bit_count <= 4 { 4 } else { 8 };
    let clr_count = palette_count(&bi_in).min(1usize << out_bpp);
    let total_size = std::mem::size_of::<BitmapInfoHeader>() + clr_count * std::mem::size_of::<RgbQuad>();
    if lpbi_out.is_null() {
        return total_size as LRESULT;
    }

    let out = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: bi_in.bi_width,
        bi_height: bi_in.bi_height,
        bi_planes: 1,
        bi_bit_count: out_bpp,
        bi_compression: if out_bpp == 4 { BI_RLE4 } else { BI_RLE8 },
        bi_size_image: max_compressed_size(&bi_in) as u32,
        bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
        bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
        bi_clr_used: clr_count as u32,
        bi_clr_important: 0,
    };
    ptr::write_unaligned(lpbi_out, out);
    if clr_count > 0 {
        let src_pal = (lpbi_in as *const u8).add(bi_in.bi_size as usize);
        let dst_pal = (lpbi_out as *mut u8).add(out.bi_size as usize);
        ptr::copy_nonoverlapping(src_pal, dst_pal, clr_count * std::mem::size_of::<RgbQuad>());
    }
    ICERR_OK
}

unsafe fn compress_begin(
    codec: &mut MsrleCodec,
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() || lpbi_out.is_null() {
        return ICERR_BADPARAM;
    }
    if compress_query(codec, lpbi_in, lpbi_out) != ICERR_OK {
        return ICERR_BADFORMAT;
    }
    if codec.decompress_active {
        return ICERR_ERROR;
    }

    let bi_in = ptr::read_unaligned(lpbi_in);
    let bi_out = ptr::read_unaligned(lpbi_out);
    let pal_in = read_palette(lpbi_in, &bi_in);
    let pal_out = read_palette(lpbi_out, &bi_out);

    codec.palette_map.clear();
    if !pal_in.is_empty() && !pal_out.is_empty() {
        codec.palette_map.reserve(pal_in.len());
        for c in &pal_in {
            codec.palette_map.push(nearest_palette_index(&pal_out, *c));
        }
    }

    codec.prev_pixels.clear();
    codec.prev_width = bi_in.bi_width as usize;
    codec.prev_height = bi_in.bi_height.unsigned_abs() as usize;
    codec.prev_frame_num = -1;
    codec.compress_active = true;
    ICERR_OK
}

unsafe fn compress_frame(codec: &mut MsrleCodec, lpic: *mut IcCompress, dw_size: usize) -> LRESULT {
    if lpic.is_null() || dw_size < std::mem::size_of::<IcCompress>() {
        return ICERR_BADPARAM;
    }
    let ic = ptr::read_unaligned(lpic);
    if ic.lpbi_output.is_null()
        || ic.lp_output.is_null()
        || ic.lpbi_input.is_null()
        || ic.lp_input.is_null()
    {
        return ICERR_BADPARAM;
    }

    if !codec.compress_active {
        let r = compress_begin(codec, ic.lpbi_input, ic.lpbi_output);
        if r != ICERR_OK {
            return r;
        }
    } else if compress_query(codec, ic.lpbi_input, ic.lpbi_output) != ICERR_OK {
        return ICERR_BADFORMAT;
    }

    let bi_in = ptr::read_unaligned(ic.lpbi_input);
    let mut bi_out = ptr::read_unaligned(ic.lpbi_output);
    let w = bi_in.bi_width as usize;
    let h = bi_in.bi_height.unsigned_abs() as usize;

    let Some(cur_pixels) = unpack_dib_indices(&bi_in, ic.lp_input, &codec.palette_map) else {
        return ICERR_MEMORY;
    };

    let want_key = (ic.dw_flags & ICCOMPRESS_KEYFRAME) != 0
        || codec.prev_pixels.len() != cur_pixels.len()
        || codec.prev_width != w
        || codec.prev_height != h
        || ic.l_frame_num == 0;

    let prev_ref: Option<Vec<u8>> = if want_key {
        None
    } else if ic.l_frame_num < codec.prev_frame_num {
        if ic.lpbi_prev.is_null() || ic.lp_prev.is_null() {
            return ICERR_GOTOKEYFRAME;
        }
        let bi_prev = ptr::read_unaligned(ic.lpbi_prev);
        unpack_dib_indices(&bi_prev, ic.lp_prev, &codec.palette_map)
    } else {
        Some(codec.prev_pixels.clone())
    };

    let encoded = if bi_out.bi_bit_count == 4 {
        encode_rle4(&cur_pixels, prev_ref.as_deref(), w, h)
    } else {
        encode_rle8(&cur_pixels, prev_ref.as_deref(), w, h)
    };

    let is_key = prev_ref.is_none();
    ptr::copy_nonoverlapping(encoded.as_ptr(), ic.lp_output, encoded.len());
    bi_out.bi_size_image = encoded.len() as u32;
    ptr::write_unaligned(ic.lpbi_output, bi_out);

    if !ic.lpckid.is_null() {
        ptr::write_unaligned(ic.lpckid, make_fourcc(b'0', b'0', b'd', b'c'));
    }
    if !ic.lpdw_flags.is_null() {
        ptr::write_unaligned(ic.lpdw_flags, if is_key { AVIIF_KEYFRAME } else { 0 });
    }

    codec.prev_pixels = cur_pixels;
    codec.prev_width = w;
    codec.prev_height = h;
    codec.prev_frame_num = ic.l_frame_num;
    ICERR_OK
}

unsafe fn decompress_query(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    if !is_supported_mrle(&bi_in) {
        return ICERR_BADFORMAT;
    }
    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if !is_supported_dib(&bi_out) {
            return ICERR_BADFORMAT;
        }
        if bi_in.bi_width != bi_out.bi_width
            || bi_in.bi_height.unsigned_abs() != bi_out.bi_height.unsigned_abs()
            || bi_in.bi_bit_count != bi_out.bi_bit_count
        {
            return ICERR_BADFORMAT;
        }
    }
    ICERR_OK
}

unsafe fn decompress_get_format(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *mut BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    if decompress_query(lpbi_in, ptr::null()) != ICERR_OK {
        return ICERR_BADFORMAT;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    let clr_count = palette_count(&bi_in);
    let total_size = std::mem::size_of::<BitmapInfoHeader>() + clr_count * std::mem::size_of::<RgbQuad>();
    if lpbi_out.is_null() {
        return total_size as LRESULT;
    }
    let Some(stride) = dib_row_bytes(bi_in.bi_width, bi_in.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    let abs_h = bi_in.bi_height.unsigned_abs() as usize;
    let out = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: bi_in.bi_width,
        bi_height: bi_in.bi_height,
        bi_planes: 1,
        bi_bit_count: bi_in.bi_bit_count,
        bi_compression: BI_RGB,
        bi_size_image: (stride * abs_h) as u32,
        bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
        bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
        bi_clr_used: clr_count as u32,
        bi_clr_important: bi_in.bi_clr_important,
    };
    ptr::write_unaligned(lpbi_out, out);
    if clr_count > 0 {
        let src_pal = (lpbi_in as *const u8).add(bi_in.bi_size as usize);
        let dst_pal = (lpbi_out as *mut u8).add(out.bi_size as usize);
        ptr::copy_nonoverlapping(src_pal, dst_pal, clr_count * std::mem::size_of::<RgbQuad>());
    }
    ICERR_OK
}

unsafe fn decompress_frame(codec: &mut MsrleCodec, lpic: *const IcDecompress, dw_size: usize) -> LRESULT {
    if lpic.is_null() || dw_size < std::mem::size_of::<IcDecompress>() {
        return ICERR_BADPARAM;
    }
    let ic = ptr::read_unaligned(lpic);
    if ic.lpbi_input.is_null() || ic.lpbi_output.is_null() {
        return ICERR_BADPARAM;
    }
    if (ic.dw_flags & (ICDECOMPRESS_HURRYUP | ICDECOMPRESS_NULLFRAME)) != 0 {
        return ICERR_OK;
    }
    if ic.lp_input.is_null() || ic.lp_output.is_null() {
        return ICERR_BADPARAM;
    }
    if decompress_query(ic.lpbi_input, ic.lpbi_output) != ICERR_OK {
        return ICERR_BADFORMAT;
    }
    codec.decompress_active = true;

    let bi_in = ptr::read_unaligned(ic.lpbi_input);
    let bi_out = ptr::read_unaligned(ic.lpbi_output);

    match bi_in.bi_compression {
        BI_RLE8 => decode_rle8(&bi_in, ic.lp_input, &bi_out, ic.lp_output),
        BI_RLE4 => decode_rle4(&bi_in, ic.lp_input, &bi_out, ic.lp_output),
        _ => ICERR_BADFORMAT,
    }
}

unsafe fn decompress_get_palette(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *mut BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() || lpbi_out.is_null() {
        return ICERR_BADPARAM;
    }
    if decompress_query(lpbi_in, lpbi_out) != ICERR_OK {
        return ICERR_BADFORMAT;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    let mut bi_out = ptr::read_unaligned(lpbi_out);
    if bi_out.bi_bit_count > 8 {
        return ICERR_ERROR;
    }
    let clr_count = palette_count(&bi_in).min(1usize << (bi_out.bi_bit_count as usize));
    bi_out.bi_clr_used = clr_count as u32;
    ptr::write_unaligned(lpbi_out, bi_out);
    if clr_count > 0 {
        let src_pal = (lpbi_in as *const u8).add(bi_in.bi_size as usize);
        let dst_pal = (lpbi_out as *mut u8).add(bi_out.bi_size as usize);
        ptr::copy_nonoverlapping(src_pal, dst_pal, clr_count * std::mem::size_of::<RgbQuad>());
    }
    ICERR_OK
}

// ============================================================================
// Exported Win64 Entry Point
// ============================================================================

pub unsafe extern "win64" fn DriverProc(
    dw_driver_id: usize,
    _hdrvr: *mut c_void,
    msg: UINT,
    lparam1: LPARAM,
    lparam2: LPARAM,
) -> LRESULT {
    match msg {
        DRV_LOAD | DRV_FREE | DRV_ENABLE | DRV_DISABLE => 1,
        DRV_INSTALL | DRV_REMOVE => DRVCNF_OK,
        DRV_QUERYCONFIGURE => 0,
        DRV_CONFIGURE => DRVCNF_OK,

        DRV_OPEN => {
            let icopen_ptr = lparam2 as *mut IcOpen;
            let mut fcc_handler = FOURCC_MRLE;
            if !icopen_ptr.is_null() {
                let mut icopen = ptr::read_unaligned(icopen_ptr);
                if icopen.fcc_type != 0 && !fourcc_eq_ci(icopen.fcc_type, ICTYPE_VIDEO) {
                    return 0;
                }
                if icopen.fcc_handler != 0
                    && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_MRLE)
                    && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_RLE)
                    && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_RLE4)
                    && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_RLE8)
                    && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_DIB)
                {
                    icopen.dw_error = ICERR_BADFORMAT;
                    ptr::write_unaligned(icopen_ptr, icopen);
                    return 0;
                }
                if icopen.fcc_handler != 0 {
                    fcc_handler = icopen.fcc_handler;
                }
                icopen.dw_error = ICERR_OK;
                ptr::write_unaligned(icopen_ptr, icopen);
            }
            let boxed = Box::new(MsrleCodec::new(fcc_handler));
            Box::into_raw(boxed) as LRESULT
        }

        DRV_CLOSE => {
            if dw_driver_id != 0 {
                let _ = Box::from_raw(dw_driver_id as *mut MsrleCodec);
            }
            1
        }

        ICM_GETINFO => write_icinfo(
            lparam1 as *mut IcInfo,
            lparam2 as usize,
            FOURCC_MRLE,
            VIDCF_QUALITY | VIDCF_TEMPORAL | VIDCF_CRUNCH | VIDCF_FASTTEMPORALC,
            0x0001_0000,
            "MS-RLE",
            "Microsoft RLE",
            "msrle32.dll",
        ),

        ICM_GETDEFAULTQUALITY => {
            let out = lparam1 as *mut DWORD;
            if out.is_null() {
                return ICERR_BADPARAM;
            }
            ptr::write_unaligned(out, 8500);
            ICERR_OK
        }

        ICM_GETDEFAULTKEYFRAMERATE => {
            let out = lparam1 as *mut DWORD;
            if out.is_null() {
                return ICERR_BADPARAM;
            }
            ptr::write_unaligned(out, 15);
            ICERR_OK
        }

        ICM_GETQUALITY => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let out = lparam1 as *mut DWORD;
            if out.is_null() {
                return ICERR_BADPARAM;
            }
            let codec = &*(dw_driver_id as *const MsrleCodec);
            ptr::write_unaligned(out, codec.quality);
            ICERR_OK
        }

        ICM_SETQUALITY => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let inp = lparam1 as *const DWORD;
            if inp.is_null() {
                return ICERR_BADPARAM;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            let q: DWORD = ptr::read_unaligned(inp);
            codec.quality = if q == u32::MAX { 8500 } else { q.min(10_000) };
            ICERR_OK
        }

        ICM_GETSTATE => 0,
        ICM_SETSTATE => 0,
        ICM_ABOUT | ICM_CONFIGURE => ICERR_UNSUPPORTED,

        ICM_COMPRESS_QUERY => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &*(dw_driver_id as *const MsrleCodec);
            compress_query(
                codec,
                lparam1 as *const BitmapInfoHeader,
                lparam2 as *const BitmapInfoHeader,
            )
        }

        ICM_COMPRESS_GET_FORMAT => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &*(dw_driver_id as *const MsrleCodec);
            compress_get_format(
                codec,
                lparam1 as *const BitmapInfoHeader,
                lparam2 as *mut BitmapInfoHeader,
            )
        }

        ICM_COMPRESS_GET_SIZE => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &*(dw_driver_id as *const MsrleCodec);
            let lpbi_in = lparam1 as *const BitmapInfoHeader;
            let lpbi_out = lparam2 as *const BitmapInfoHeader;
            if compress_query(codec, lpbi_in, lpbi_out) != ICERR_OK {
                return 0;
            }
            let bi = if !lpbi_in.is_null() {
                ptr::read_unaligned(lpbi_in)
            } else {
                ptr::read_unaligned(lpbi_out)
            };
            max_compressed_size(&bi) as LRESULT
        }

        ICM_COMPRESS_BEGIN => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            compress_begin(
                codec,
                lparam1 as *const BitmapInfoHeader,
                lparam2 as *const BitmapInfoHeader,
            )
        }

        ICM_COMPRESS => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            compress_frame(codec, lparam1 as *mut IcCompress, lparam2 as usize)
        }

        ICM_COMPRESS_END => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            codec.compress_active = false;
            codec.prev_pixels.clear();
            codec.palette_map.clear();
            ICERR_OK
        }

        ICM_DECOMPRESS_QUERY => decompress_query(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *const BitmapInfoHeader,
        ),

        ICM_DECOMPRESS_GET_FORMAT => decompress_get_format(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *mut BitmapInfoHeader,
        ),

        ICM_DECOMPRESS_BEGIN => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            let lpbi_in = lparam1 as *const BitmapInfoHeader;
            let lpbi_out = lparam2 as *const BitmapInfoHeader;
            if lpbi_in.is_null() || lpbi_out.is_null() {
                return ICERR_BADPARAM;
            }
            if decompress_query(lpbi_in, lpbi_out) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            if codec.compress_active {
                return ICERR_ERROR;
            }
            codec.decompress_active = true;
            ICERR_OK
        }

        ICM_DECOMPRESS => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            decompress_frame(codec, lparam1 as *const IcDecompress, lparam2 as usize)
        }

        ICM_DECOMPRESS_END => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut MsrleCodec);
            codec.decompress_active = false;
            ICERR_OK
        }

        ICM_DECOMPRESS_GET_PALETTE => decompress_get_palette(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *mut BitmapInfoHeader,
        ),

        ICM_DECOMPRESS_SET_PALETTE => ICERR_UNSUPPORTED,
        _ => ICERR_UNSUPPORTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICMODE_COMPRESS: u32 = 1;

    #[repr(C)]
    struct BitmapInfo256 {
        hdr: BitmapInfoHeader,
        pal: [RgbQuad; 256],
    }

    fn make_bi(w: i32, h: i32, bpp: u16, comp: u32) -> BitmapInfo256 {
        let mut bi = BitmapInfo256 {
            hdr: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w,
                bi_height: h,
                bi_planes: 1,
                bi_bit_count: bpp,
                bi_compression: comp,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: if bpp <= 8 { 1 << bpp } else { 0 },
                bi_clr_important: 0,
            },
            pal: [RgbQuad::default(); 256],
        };
        for i in 0..256 {
            bi.pal[i] = RgbQuad {
                rgb_blue: i as u8,
                rgb_green: i as u8,
                rgb_red: i as u8,
                rgb_reserved: 0,
            };
        }
        bi
    }

    #[test]
    fn msrle32_rle8_key_and_delta_roundtrip() {
        unsafe {
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_LOAD, 0, 0), 1);

            let mut icopen = IcOpen {
                dw_size: std::mem::size_of::<IcOpen>() as u32,
                fcc_type: ICTYPE_VIDEO,
                fcc_handler: FOURCC_MRLE,
                dw_version: ICVERSION,
                dw_flags: ICMODE_COMPRESS,
                dw_error: 0,
                p_v1_reserved: ptr::null_mut(),
                p_v2_reserved: ptr::null_mut(),
                dn_dev_node: 0,
            };
            let h_enc = DriverProc(
                0,
                ptr::null_mut(),
                DRV_OPEN,
                0,
                &mut icopen as *mut IcOpen as LPARAM,
            ) as usize;
            assert_ne!(h_enc, 0);

            // Check ICINFO
            let mut info: IcInfo = std::mem::zeroed();
            let n = DriverProc(
                h_enc,
                ptr::null_mut(),
                ICM_GETINFO,
                &mut info as *mut IcInfo as LPARAM,
                std::mem::size_of::<IcInfo>() as LPARAM,
            );
            assert_eq!(n, std::mem::size_of::<IcInfo>() as LRESULT);
            assert_eq!(info.fcc_handler, FOURCC_MRLE);

            // Frame 0 (8x4 8bpp): repeated runs + literals
            let w = 8;
            let h = 4;
            let mut frame0 = vec![0u8; w * h];
            for y in 0..h {
                for x in 0..w {
                    frame0[y * w + x] = match y {
                        0 => 42,                  // full solid run
                        1 => (x as u8) * 10 + 1,  // literal run
                        2 => if x < 5 { 7 } else { (x as u8) + 20 },
                        _ => (y as u8) * 30 + (x as u8),
                    };
                }
            }

            let bi_in = make_bi(w as i32, h as i32, 8, BI_RGB);
            let mut bi_comp = make_bi(w as i32, h as i32, 8, BI_RLE8);
            let max_sz = DriverProc(
                h_enc,
                ptr::null_mut(),
                ICM_COMPRESS_GET_SIZE,
                &bi_in.hdr as *const BitmapInfoHeader as LPARAM,
                &bi_comp.hdr as *const BitmapInfoHeader as LPARAM,
            ) as usize;
            assert!(max_sz > 0);

            assert_eq!(
                DriverProc(
                    h_enc,
                    ptr::null_mut(),
                    ICM_COMPRESS_BEGIN,
                    &bi_in.hdr as *const BitmapInfoHeader as LPARAM,
                    &bi_comp.hdr as *const BitmapInfoHeader as LPARAM,
                ),
                ICERR_OK
            );

            let mut comp_buf = vec![0u8; max_sz];
            let mut ckid = 0u32;
            let mut flags = 0u32;
            let mut icc = IcCompress {
                dw_flags: ICCOMPRESS_KEYFRAME,
                lpbi_output: &mut bi_comp.hdr,
                lp_output: comp_buf.as_mut_ptr(),
                lpbi_input: &bi_in.hdr,
                lp_input: frame0.as_ptr(),
                lpckid: &mut ckid,
                lpdw_flags: &mut flags,
                l_frame_num: 0,
                dw_frame_size: 0,
                dw_quality: 8500,
                lpbi_prev: ptr::null(),
                lp_prev: ptr::null(),
            };
            assert_eq!(
                DriverProc(
                    h_enc,
                    ptr::null_mut(),
                    ICM_COMPRESS,
                    &mut icc as *mut IcCompress as LPARAM,
                    std::mem::size_of::<IcCompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(flags & AVIIF_KEYFRAME, AVIIF_KEYFRAME);
            assert!(bi_comp.hdr.bi_size_image > 2);

            // Decompress keyframe in a second codec handle
            let h_dec = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            assert_ne!(h_dec, 0);
            let mut bi_out = make_bi(w as i32, h as i32, 8, BI_RGB);
            let mut decoded = vec![0xFFu8; w * h];
            let icd = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_comp.hdr,
                lp_input: comp_buf.as_ptr(),
                lpbi_output: &mut bi_out.hdr,
                lp_output: decoded.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h_dec,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &icd as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(decoded, frame0);

            // Frame 1: change only a single pixel at (6, 2) -> delta encoded!
            let mut frame1 = frame0.clone();
            frame1[2 * w + 6] = 99;
            icc.dw_flags = 0;
            icc.lp_input = frame1.as_ptr();
            icc.l_frame_num = 1;
            assert_eq!(
                DriverProc(
                    h_enc,
                    ptr::null_mut(),
                    ICM_COMPRESS,
                    &mut icc as *mut IcCompress as LPARAM,
                    std::mem::size_of::<IcCompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(flags & AVIIF_KEYFRAME, 0);
            assert!(bi_comp.hdr.bi_size_image < 16);

            // Decompress delta onto `decoded` (which still holds frame0)
            let icd2 = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_comp.hdr,
                lp_input: comp_buf.as_ptr(),
                lpbi_output: &mut bi_out.hdr,
                lp_output: decoded.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h_dec,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &icd2 as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(decoded, frame1);

            DriverProc(h_enc, ptr::null_mut(), ICM_COMPRESS_END, 0, 0);
            DriverProc(h_dec, ptr::null_mut(), ICM_DECOMPRESS_END, 0, 0);
            assert_eq!(DriverProc(h_enc, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
            assert_eq!(DriverProc(h_dec, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn msrle32_rle4_roundtrip() {
        unsafe {
            let h_enc = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            let h_dec = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;

            let w = 8i32; // 4 bytes per scanline (DWORD-aligned)
            let h = 3i32;
            let frame4: [u8; 12] = [
                0x12, 0x12, 0x12, 0x12, // alternating nibbles
                0x01, 0x23, 0x45, 0x67, // literal nibbles
                0xAA, 0xBB, 0xCC, 0xDD,
            ];
            let bi_in = make_bi(w, h, 4, BI_RGB);
            let mut bi_comp = make_bi(w, h, 4, BI_RLE4);
            let mut comp_buf = vec![0u8; 256];
            let mut flags = 0u32;
            let mut icc = IcCompress {
                dw_flags: ICCOMPRESS_KEYFRAME,
                lpbi_output: &mut bi_comp.hdr,
                lp_output: comp_buf.as_mut_ptr(),
                lpbi_input: &bi_in.hdr,
                lp_input: frame4.as_ptr(),
                lpckid: ptr::null_mut(),
                lpdw_flags: &mut flags,
                l_frame_num: 0,
                dw_frame_size: 0,
                dw_quality: 8500,
                lpbi_prev: ptr::null(),
                lp_prev: ptr::null(),
            };
            assert_eq!(
                DriverProc(
                    h_enc,
                    ptr::null_mut(),
                    ICM_COMPRESS,
                    &mut icc as *mut IcCompress as LPARAM,
                    std::mem::size_of::<IcCompress>() as LPARAM,
                ),
                ICERR_OK
            );

            let mut bi_out = make_bi(w, h, 4, BI_RGB);
            let mut decoded = [0u8; 12];
            let icd = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_comp.hdr,
                lp_input: comp_buf.as_ptr(),
                lpbi_output: &mut bi_out.hdr,
                lp_output: decoded.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h_dec,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &icd as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(decoded, frame4);

            DriverProc(h_enc, ptr::null_mut(), DRV_CLOSE, 0, 0);
            DriverProc(h_dec, ptr::null_mut(), DRV_CLOSE, 0, 0);
        }
    }

    #[test]
    fn msrle_rejects_i32_min_height() {
        unsafe {
            let h = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            let bi_dib = make_bi(8, i32::MIN, 8, BI_RGB);
            let bi_rle = make_bi(8, i32::MIN, 8, BI_RLE8);
            assert_eq!(
                DriverProc(h, ptr::null_mut(), ICM_COMPRESS_QUERY, &bi_dib.hdr as *const _ as LPARAM, &bi_rle.hdr as *const _ as LPARAM),
                ICERR_BADFORMAT
            );
            assert_eq!(
                DriverProc(h, ptr::null_mut(), ICM_DECOMPRESS_QUERY, &bi_rle.hdr as *const _ as LPARAM, &bi_dib.hdr as *const _ as LPARAM),
                ICERR_BADFORMAT
            );
            DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0);
        }
    }
}
