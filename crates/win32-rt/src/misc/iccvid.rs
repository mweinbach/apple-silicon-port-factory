//! `iccvid.dll` — Radius Cinepak (`cvid`) Video for Windows codec driver.
//!
//! Ported from Wine 11.23 `dlls/iccvid/` (LGPL-2.1-or-later).
//!
//! Implements full per-instance Cinepak vector-quantization decompression
//! (`0x2000..0x2700` color & grayscale V4/V1 codebooks, `0x3000`/`0x3100`/`0x3200`
//! intra & inter strips, 15/16/24/32-bit DIB outputs).

use std::ffi::c_void;
use std::ptr;

use crate::misc::msrle32::{
    dib_row_bytes, fourcc_eq_ci, make_fourcc, write_icinfo, BitmapInfoHeader, IcDecompress,
    IcDecompressEx, IcInfo, IcOpen, LPARAM, LRESULT, BI_RGB, DRVCNF_OK, DRV_CLOSE, DRV_CONFIGURE,
    DRV_DISABLE, DRV_ENABLE, DRV_FREE, DRV_INSTALL, DRV_LOAD, DRV_OPEN, DRV_QUERYCONFIGURE,
    DRV_REMOVE, ICDECOMPRESS_HURRYUP, ICDECOMPRESS_NULLFRAME, ICERR_BADFORMAT, ICERR_BADHANDLE,
    ICERR_BADPARAM, ICERR_ERROR, ICERR_OK, ICERR_UNSUPPORTED, ICM_ABOUT, ICM_COMPRESS_QUERY,
    ICM_CONFIGURE, ICM_DECOMPRESS, ICM_DECOMPRESSEX, ICM_DECOMPRESSEX_BEGIN, ICM_DECOMPRESSEX_END,
    ICM_DECOMPRESSEX_QUERY, ICM_DECOMPRESS_BEGIN, ICM_DECOMPRESS_END, ICM_DECOMPRESS_GET_FORMAT,
    ICM_DECOMPRESS_QUERY, ICM_GETINFO, ICM_GETSTATE, ICM_SETSTATE, ICTYPE_VIDEO,
};
use crate::types::UINT;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const FOURCC_CVID: u32 = make_fourcc(b'c', b'v', b'i', b'd');
const MAX_STRIPS: usize = 32;

/// One 2x2 BGR quad entry inside a Cinepak V1 or V4 codebook.
#[derive(Clone, Copy, Default)]
struct CodebookEntry {
    /// Four pixels in `[B, G, R]` order: `[TL, TR, BL, BR]`.
    bgr: [[u8; 3]; 4],
}

#[derive(Clone)]
struct CinepakStrip {
    v4_codebook: Vec<CodebookEntry>,
    v1_codebook: Vec<CodebookEntry>,
}

impl CinepakStrip {
    fn new() -> Self {
        Self {
            v4_codebook: vec![CodebookEntry::default(); 256],
            v1_codebook: vec![CodebookEntry::default(); 256],
        }
    }
}

struct IccvidCodec {
    strips: Vec<CinepakStrip>,
    width: usize,
    height: usize,
}

impl IccvidCodec {
    fn new() -> Self {
        Self {
            strips: Vec::new(),
            width: 0,
            height: 0,
        }
    }

    fn ensure_strips(&mut self, count: usize) {
        let clamped = count.min(MAX_STRIPS);
        if self.strips.len() < clamped {
            self.strips.resize_with(clamped, CinepakStrip::new);
        }
    }
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

#[inline]
fn yuv_to_bgr(y: u8, u: i8, v: i8) -> [u8; 3] {
    let yi = y as i32;
    let ui = u as i32;
    let vi = v as i32;
    let r = clamp_u8(yi + (vi << 1));
    let g = clamp_u8(yi - (ui >> 1) - vi);
    let b = clamp_u8(yi + (ui << 1));
    [b, g, r]
}

fn decode_codebook_entry_color(chunk: &[u8]) -> CodebookEntry {
    let u = chunk[4] as i8;
    let v = chunk[5] as i8;
    CodebookEntry {
        bgr: [
            yuv_to_bgr(chunk[0], u, v),
            yuv_to_bgr(chunk[1], u, v),
            yuv_to_bgr(chunk[2], u, v),
            yuv_to_bgr(chunk[3], u, v),
        ],
    }
}

fn decode_codebook_entry_gray(chunk: &[u8]) -> CodebookEntry {
    CodebookEntry {
        bgr: [
            [chunk[0], chunk[0], chunk[0]],
            [chunk[1], chunk[1], chunk[1]],
            [chunk[2], chunk[2], chunk[2]],
            [chunk[3], chunk[3], chunk[3]],
        ],
    }
}

fn load_codebook(book: &mut [CodebookEntry], data: &[u8], is_partial: bool, is_gray: bool) {
    let entry_size = if is_gray { 4 } else { 6 };
    let mut pos = 0usize;

    if !is_partial {
        let count = (data.len() / entry_size).min(256);
        for slot in book.iter_mut().take(count) {
            *slot = if is_gray {
                decode_codebook_entry_gray(&data[pos..pos + 4])
            } else {
                decode_codebook_entry_color(&data[pos..pos + 6])
            };
            pos += entry_size;
        }
    } else {
        let mut idx = 0usize;
        while idx < 256 && pos + 4 <= data.len() {
            let mask = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
            pos += 4;
            for bit in 0..32 {
                if idx >= 256 {
                    break;
                }
                if (mask & (0x8000_0000u32 >> bit)) != 0 {
                    if pos + entry_size > data.len() {
                        return;
                    }
                    book[idx] = if is_gray {
                        decode_codebook_entry_gray(&data[pos..pos + 4])
                    } else {
                        decode_codebook_entry_color(&data[pos..pos + 6])
                    };
                    pos += entry_size;
                }
                idx += 1;
            }
        }
    }
}

struct FlagBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bits: u32,
    remaining: u8,
}

impl<'a> FlagBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bits: 0,
            remaining: 0,
        }
    }

    fn next_bit(&mut self) -> Option<bool> {
        if self.remaining == 0 {
            if self.pos + 4 > self.data.len() {
                return None;
            }
            self.bits = u32::from_be_bytes([
                self.data[self.pos],
                self.data[self.pos + 1],
                self.data[self.pos + 2],
                self.data[self.pos + 3],
            ]);
            self.pos += 4;
            self.remaining = 32;
        }
        let bit = (self.bits & 0x8000_0000) != 0;
        self.bits <<= 1;
        self.remaining -= 1;
        Some(bit)
    }

    fn next_byte(&mut self) -> Option<u8> {
        if self.pos >= self.data.len() {
            return None;
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Some(b)
    }
}

unsafe fn write_bgr_pixel(
    dst: *mut u8,
    stride: usize,
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    bpp: u16,
    top_down: bool,
    bgr: [u8; 3],
) {
    if x >= width || y >= height {
        return;
    }
    let row = if top_down { y } else { height - 1 - y };
    let row_ptr = dst.add(row * stride);
    match bpp {
        15 | 16 => {
            let b5 = (bgr[0] >> 3) as u16;
            let g5 = (bgr[1] >> 3) as u16;
            let r5 = (bgr[2] >> 3) as u16;
            let packed = (r5 << 10) | (g5 << 5) | b5;
            let bytes = packed.to_le_bytes();
            ptr::write_unaligned(row_ptr.add(x * 2), bytes[0]);
            ptr::write_unaligned(row_ptr.add(x * 2 + 1), bytes[1]);
        }
        24 => {
            ptr::write_unaligned(row_ptr.add(x * 3), bgr[0]);
            ptr::write_unaligned(row_ptr.add(x * 3 + 1), bgr[1]);
            ptr::write_unaligned(row_ptr.add(x * 3 + 2), bgr[2]);
        }
        32 => {
            ptr::write_unaligned(row_ptr.add(x * 4), bgr[0]);
            ptr::write_unaligned(row_ptr.add(x * 4 + 1), bgr[1]);
            ptr::write_unaligned(row_ptr.add(x * 4 + 2), bgr[2]);
            ptr::write_unaligned(row_ptr.add(x * 4 + 3), 0xFF);
        }
        _ => {}
    }
}

unsafe fn draw_v1_block(
    dst: *mut u8,
    stride: usize,
    width: usize,
    height: usize,
    bx: usize,
    by: usize,
    bpp: u16,
    top_down: bool,
    entry: &CodebookEntry,
) {
    // Expand 2x2 codebook quad into a 4x4 pixel block.
    for py in 0..4 {
        for px in 0..4 {
            let quad_idx = ((py >> 1) << 1) | (px >> 1);
            write_bgr_pixel(
                dst,
                stride,
                width,
                height,
                bx + px,
                by + py,
                bpp,
                top_down,
                entry.bgr[quad_idx],
            );
        }
    }
}

unsafe fn draw_v4_block(
    dst: *mut u8,
    stride: usize,
    width: usize,
    height: usize,
    bx: usize,
    by: usize,
    bpp: u16,
    top_down: bool,
    entries: [&CodebookEntry; 4],
) {
    // 4 quadrants of 2x2 each: TL (0), TR (1), BL (2), BR (3).
    for qy in 0..2 {
        for qx in 0..2 {
            let entry = entries[qy * 2 + qx];
            for sy in 0..2 {
                for sx in 0..2 {
                    write_bgr_pixel(
                        dst,
                        stride,
                        width,
                        height,
                        bx + qx * 2 + sx,
                        by + qy * 2 + sy,
                        bpp,
                        top_down,
                        entry.bgr[sy * 2 + sx],
                    );
                }
            }
        }
    }
}

unsafe fn decode_cinepak_frame(
    codec: &mut IccvidCodec,
    src_bytes: &[u8],
    dst: *mut u8,
    dst_stride: usize,
    width: usize,
    height: usize,
    bpp: u16,
    top_down: bool,
) -> LRESULT {
    if src_bytes.len() < 10 {
        return ICERR_ERROR;
    }
    let flags = src_bytes[0];
    let frame_len =
        ((src_bytes[1] as usize) << 16) | ((src_bytes[2] as usize) << 8) | (src_bytes[3] as usize);
    let _coded_w = u16::from_be_bytes([src_bytes[4], src_bytes[5]]) as usize;
    let _coded_h = u16::from_be_bytes([src_bytes[6], src_bytes[7]]) as usize;
    let mut strip_count = u16::from_be_bytes([src_bytes[8], src_bytes[9]]) as usize;

    let effective_len = if frame_len > 0 && frame_len <= src_bytes.len() {
        frame_len
    } else {
        src_bytes.len()
    };
    if strip_count == 0 {
        return ICERR_OK;
    }
    if strip_count > MAX_STRIPS {
        strip_count = MAX_STRIPS;
    }
    codec.ensure_strips(strip_count);
    codec.width = width;
    codec.height = height;

    let mut pos = 10usize;
    let mut y_cursor = 0usize;

    for s_idx in 0..strip_count {
        if pos + 12 > effective_len {
            break;
        }
        let strip_id = u16::from_be_bytes([src_bytes[pos], src_bytes[pos + 1]]);
        let strip_size = u16::from_be_bytes([src_bytes[pos + 2], src_bytes[pos + 3]]) as usize;
        let top = u16::from_be_bytes([src_bytes[pos + 4], src_bytes[pos + 5]]) as usize;
        let left = u16::from_be_bytes([src_bytes[pos + 6], src_bytes[pos + 7]]) as usize;
        let bottom = u16::from_be_bytes([src_bytes[pos + 8], src_bytes[pos + 9]]) as usize;
        let right = u16::from_be_bytes([src_bytes[pos + 10], src_bytes[pos + 11]]) as usize;

        if strip_size < 12 || pos + strip_size > effective_len {
            break;
        }
        let strip_end = pos + strip_size;
        pos += 12;

        // If this is not an inter-frame and strip > 0 with strip_id == 0x1100,
        // Cinepak inherits the previous strip's codebooks.
        if s_idx > 0 && (flags & 1) == 0 && strip_id == 0x1100 {
            let prev = codec.strips[s_idx - 1].clone();
            codec.strips[s_idx] = prev;
        }

        let y0 = if top == 0 && s_idx > 0 { y_cursor } else { top };
        let y1 = if bottom > y0 {
            bottom
        } else {
            y0.saturating_add(bottom)
        }
        .min(height);
        let x0 = left.min(width);
        let x1 = right.min(width);
        y_cursor = y1;

        while pos + 4 <= strip_end {
            let chunk_id = u16::from_be_bytes([src_bytes[pos], src_bytes[pos + 1]]);
            let chunk_size = u16::from_be_bytes([src_bytes[pos + 2], src_bytes[pos + 3]]) as usize;
            if chunk_size < 4 || pos + chunk_size > strip_end {
                break;
            }
            let payload = &src_bytes[pos + 4..pos + chunk_size];
            pos += chunk_size;

            let strip = &mut codec.strips[s_idx];
            match chunk_id {
                0x2000 => load_codebook(&mut strip.v4_codebook, payload, false, false),
                0x2100 => load_codebook(&mut strip.v4_codebook, payload, true, false),
                0x2200 => load_codebook(&mut strip.v1_codebook, payload, false, false),
                0x2300 => load_codebook(&mut strip.v1_codebook, payload, true, false),
                0x2400 => load_codebook(&mut strip.v4_codebook, payload, false, true),
                0x2500 => load_codebook(&mut strip.v4_codebook, payload, true, true),
                0x2600 => load_codebook(&mut strip.v1_codebook, payload, false, true),
                0x2700 => load_codebook(&mut strip.v1_codebook, payload, true, true),
                0x3000 => {
                    // Intra V1/V4 blocks
                    let mut br = FlagBitReader::new(payload);
                    let mut y = y0;
                    'outer30: while y < y1 {
                        let mut x = x0;
                        while x < x1 {
                            let Some(is_v4) = br.next_bit() else {
                                break 'outer30;
                            };
                            if is_v4 {
                                let (Some(i0), Some(i1), Some(i2), Some(i3)) =
                                    (br.next_byte(), br.next_byte(), br.next_byte(), br.next_byte())
                                else {
                                    break 'outer30;
                                };
                                draw_v4_block(
                                    dst,
                                    dst_stride,
                                    width,
                                    height,
                                    x,
                                    y,
                                    bpp,
                                    top_down,
                                    [
                                        &strip.v4_codebook[i0 as usize],
                                        &strip.v4_codebook[i1 as usize],
                                        &strip.v4_codebook[i2 as usize],
                                        &strip.v4_codebook[i3 as usize],
                                    ],
                                );
                            } else {
                                let Some(idx) = br.next_byte() else {
                                    break 'outer30;
                                };
                                draw_v1_block(
                                    dst,
                                    dst_stride,
                                    width,
                                    height,
                                    x,
                                    y,
                                    bpp,
                                    top_down,
                                    &strip.v1_codebook[idx as usize],
                                );
                            }
                            x += 4;
                        }
                        y += 4;
                    }
                }
                0x3100 => {
                    // Inter V1/V4/skip blocks
                    let mut br = FlagBitReader::new(payload);
                    let mut y = y0;
                    'outer31: while y < y1 {
                        let mut x = x0;
                        while x < x1 {
                            let Some(coded) = br.next_bit() else {
                                break 'outer31;
                            };
                            if coded {
                                let Some(is_v4) = br.next_bit() else {
                                    break 'outer31;
                                };
                                if is_v4 {
                                    let (Some(i0), Some(i1), Some(i2), Some(i3)) = (
                                        br.next_byte(),
                                        br.next_byte(),
                                        br.next_byte(),
                                        br.next_byte(),
                                    ) else {
                                        break 'outer31;
                                    };
                                    draw_v4_block(
                                        dst,
                                        dst_stride,
                                        width,
                                        height,
                                        x,
                                        y,
                                        bpp,
                                        top_down,
                                        [
                                            &strip.v4_codebook[i0 as usize],
                                            &strip.v4_codebook[i1 as usize],
                                            &strip.v4_codebook[i2 as usize],
                                            &strip.v4_codebook[i3 as usize],
                                        ],
                                    );
                                } else {
                                    let Some(idx) = br.next_byte() else {
                                        break 'outer31;
                                    };
                                    draw_v1_block(
                                        dst,
                                        dst_stride,
                                        width,
                                        height,
                                        x,
                                        y,
                                        bpp,
                                        top_down,
                                        &strip.v1_codebook[idx as usize],
                                    );
                                }
                            }
                            x += 4;
                        }
                        y += 4;
                    }
                }
                0x3200 => {
                    // Intra V1-only blocks
                    let mut idx_pos = 0usize;
                    let mut y = y0;
                    'outer32: while y < y1 {
                        let mut x = x0;
                        while x < x1 {
                            if idx_pos >= payload.len() {
                                break 'outer32;
                            }
                            let idx = payload[idx_pos] as usize;
                            idx_pos += 1;
                            draw_v1_block(
                                dst,
                                dst_stride,
                                width,
                                height,
                                x,
                                y,
                                bpp,
                                top_down,
                                &strip.v1_codebook[idx],
                            );
                            x += 4;
                        }
                        y += 4;
                    }
                }
                _ => {}
            }
        }
        pos = strip_end;
    }

    ICERR_OK
}

// ============================================================================
// VFW Message Handlers
// ============================================================================

unsafe fn decompress_query(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    if bi_in.bi_size < std::mem::size_of::<BitmapInfoHeader>() as u32
        || !fourcc_eq_ci(bi_in.bi_compression, FOURCC_CVID)
        || bi_in.bi_width <= 0
        || bi_in.bi_height == 0
        || bi_in.bi_height == i32::MIN
    {
        return ICERR_BADFORMAT;
    }
    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if bi_out.bi_compression != BI_RGB
            || !matches!(bi_out.bi_bit_count, 15 | 16 | 24 | 32)
            || bi_out.bi_width != bi_in.bi_width
            || bi_out.bi_height == i32::MIN
            || bi_out.bi_height.unsigned_abs() != bi_in.bi_height.unsigned_abs()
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
    if lpbi_out.is_null() {
        return std::mem::size_of::<BitmapInfoHeader>() as LRESULT;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    let out_bpp = if matches!(bi_in.bi_bit_count, 15 | 16 | 24 | 32) {
        bi_in.bi_bit_count
    } else {
        24
    };
    let Some(stride) = dib_row_bytes(bi_in.bi_width, out_bpp) else {
        return ICERR_BADFORMAT;
    };
    let out = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: bi_in.bi_width,
        bi_height: bi_in.bi_height,
        bi_planes: 1,
        bi_bit_count: out_bpp,
        bi_compression: BI_RGB,
        bi_size_image: (stride * bi_in.bi_height.unsigned_abs() as usize) as u32,
        bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
        bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    ptr::write_unaligned(lpbi_out, out);
    ICERR_OK
}

unsafe fn decompress_common(
    codec: &mut IccvidCodec,
    dw_flags: u32,
    lpbi_in: *const BitmapInfoHeader,
    lp_in: *const u8,
    lpbi_out: *const BitmapInfoHeader,
    lp_out: *mut u8,
) -> LRESULT {
    if lpbi_in.is_null() || lpbi_out.is_null() {
        return ICERR_BADPARAM;
    }
    if (dw_flags & (ICDECOMPRESS_HURRYUP | ICDECOMPRESS_NULLFRAME)) != 0 {
        return ICERR_OK;
    }
    if lp_in.is_null() || lp_out.is_null() {
        return ICERR_BADPARAM;
    }
    if decompress_query(lpbi_in, lpbi_out) != ICERR_OK {
        return ICERR_BADFORMAT;
    }

    let bi_in = ptr::read_unaligned(lpbi_in);
    let bi_out = ptr::read_unaligned(lpbi_out);
    let src_len = bi_in.bi_size_image as usize;
    if src_len < 10 {
        return ICERR_ERROR;
    }
    let mut src_buf = vec![0u8; src_len];
    ptr::copy_nonoverlapping(lp_in, src_buf.as_mut_ptr(), src_len);

    let Some(dst_stride) = dib_row_bytes(bi_out.bi_width, bi_out.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    decode_cinepak_frame(
        codec,
        &src_buf,
        lp_out,
        dst_stride,
        bi_out.bi_width as usize,
        bi_out.bi_height.unsigned_abs() as usize,
        bi_out.bi_bit_count,
        bi_out.bi_height < 0,
    )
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
            if !icopen_ptr.is_null() {
                let mut icopen = ptr::read_unaligned(icopen_ptr);
                if icopen.fcc_type != 0 && !fourcc_eq_ci(icopen.fcc_type, ICTYPE_VIDEO) {
                    return 0;
                }
                if icopen.fcc_handler != 0 && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_CVID) {
                    icopen.dw_error = ICERR_BADFORMAT;
                    ptr::write_unaligned(icopen_ptr, icopen);
                    return 0;
                }
                icopen.dw_error = ICERR_OK;
                ptr::write_unaligned(icopen_ptr, icopen);
            }
            Box::into_raw(Box::new(IccvidCodec::new())) as LRESULT
        }

        DRV_CLOSE => {
            if dw_driver_id != 0 {
                let _ = Box::from_raw(dw_driver_id as *mut IccvidCodec);
            }
            1
        }

        ICM_GETINFO => write_icinfo(
            lparam1 as *mut IcInfo,
            lparam2 as usize,
            FOURCC_CVID,
            0,
            0x0001_0000,
            "Cinepak",
            "Cinepak Codec by Radius",
            "iccvid.dll",
        ),

        ICM_GETSTATE | ICM_SETSTATE => 0,
        ICM_ABOUT | ICM_CONFIGURE => ICERR_UNSUPPORTED,
        ICM_COMPRESS_QUERY => ICERR_BADFORMAT,

        ICM_DECOMPRESS_QUERY => decompress_query(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *const BitmapInfoHeader,
        ),

        ICM_DECOMPRESSEX_QUERY => {
            let ex_ptr = lparam1 as *const IcDecompressEx;
            if ex_ptr.is_null() {
                return ICERR_BADPARAM;
            }
            let ex = ptr::read_unaligned(ex_ptr);
            decompress_query(ex.lpbi_src, ex.lpbi_dst)
        }

        ICM_DECOMPRESS_GET_FORMAT => decompress_get_format(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *mut BitmapInfoHeader,
        ),

        ICM_DECOMPRESS_BEGIN => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            decompress_query(
                lparam1 as *const BitmapInfoHeader,
                lparam2 as *const BitmapInfoHeader,
            )
        }

        ICM_DECOMPRESSEX_BEGIN => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let ex_ptr = lparam1 as *const IcDecompressEx;
            if ex_ptr.is_null() {
                return ICERR_BADPARAM;
            }
            let ex = ptr::read_unaligned(ex_ptr);
            decompress_query(ex.lpbi_src, ex.lpbi_dst)
        }

        ICM_DECOMPRESS => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let ic_ptr = lparam1 as *const IcDecompress;
            if ic_ptr.is_null() || (lparam2 as usize) < std::mem::size_of::<IcDecompress>() {
                return ICERR_BADPARAM;
            }
            let ic = ptr::read_unaligned(ic_ptr);
            let codec = &mut *(dw_driver_id as *mut IccvidCodec);
            decompress_common(
                codec,
                ic.dw_flags,
                ic.lpbi_input,
                ic.lp_input,
                ic.lpbi_output,
                ic.lp_output,
            )
        }

        ICM_DECOMPRESSEX => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let ex_ptr = lparam1 as *const IcDecompressEx;
            if ex_ptr.is_null() || (lparam2 as usize) < std::mem::size_of::<IcDecompressEx>() {
                return ICERR_BADPARAM;
            }
            let ex = ptr::read_unaligned(ex_ptr);
            let codec = &mut *(dw_driver_id as *mut IccvidCodec);
            decompress_common(
                codec,
                ex.dw_flags,
                ex.lpbi_src,
                ex.lp_src,
                ex.lpbi_dst,
                ex.lp_dst,
            )
        }

        ICM_DECOMPRESS_END | ICM_DECOMPRESSEX_END => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let codec = &mut *(dw_driver_id as *mut IccvidCodec);
            codec.strips.clear();
            ICERR_OK
        }

        _ => ICERR_UNSUPPORTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iccvid_decode_v1_color_and_inter_skip() {
        unsafe {
            let h = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            assert_ne!(h, 0);

            // Build a minimal valid 8x4 Cinepak intra frame with 1 strip:
            // - Chunk 0x2200 (12-bit V1 codebook): 2 entries (12 bytes + 4 header = 16 bytes)
            //     entry 0: Y=[100,100,100,100], U=0, V=50  => R=200, G=50, B=100
            //     entry 1: Y=[200,200,200,200], U=0, V=0   => R=200, G=200, B=200
            // - Chunk 0x3200 (V1-only blocks): 2 blocks ([0, 1]) (2 bytes + 4 header = 6 bytes)
            let strip_size: u16 = 12 + 16 + 6;
            let total_len: usize = 10 + strip_size as usize;
            let mut frame0 = Vec::with_capacity(total_len);
            // Frame header (10 bytes)
            frame0.push(0x00); // intra
            frame0.push(((total_len >> 16) & 0xFF) as u8);
            frame0.push(((total_len >> 8) & 0xFF) as u8);
            frame0.push((total_len & 0xFF) as u8);
            frame0.extend_from_slice(&8u16.to_be_bytes());
            frame0.extend_from_slice(&4u16.to_be_bytes());
            frame0.extend_from_slice(&1u16.to_be_bytes());
            // Strip header (12 bytes)
            frame0.extend_from_slice(&0x1000u16.to_be_bytes());
            frame0.extend_from_slice(&strip_size.to_be_bytes());
            frame0.extend_from_slice(&0u16.to_be_bytes()); // top
            frame0.extend_from_slice(&0u16.to_be_bytes()); // left
            frame0.extend_from_slice(&4u16.to_be_bytes()); // bottom
            frame0.extend_from_slice(&8u16.to_be_bytes()); // right
            // Chunk 0x2200 (V1 codebook, 2 entries)
            frame0.extend_from_slice(&0x2200u16.to_be_bytes());
            frame0.extend_from_slice(&16u16.to_be_bytes());
            frame0.extend_from_slice(&[100, 100, 100, 100, 0, 50]);
            frame0.extend_from_slice(&[200, 200, 200, 200, 0, 0]);
            // Chunk 0x3200 (V1-only: block 0 = entry 0, block 1 = entry 1)
            frame0.extend_from_slice(&0x3200u16.to_be_bytes());
            frame0.extend_from_slice(&6u16.to_be_bytes());
            frame0.extend_from_slice(&[0, 1]);

            let bi_in = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: 4,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: FOURCC_CVID,
                bi_size_image: frame0.len() as u32,
                ..Default::default()
            };
            let mut bi_out = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: -4, // top-down
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                bi_size_image: 8 * 4 * 3,
                ..Default::default()
            };
            let mut dst = vec![0u8; 8 * 4 * 3];
            let ic = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_in,
                lp_input: frame0.as_ptr(),
                lpbi_output: &mut bi_out,
                lp_output: dst.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &ic as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            // Left 4x4 block: BGR = [100, 50, 200]
            assert_eq!(&dst[0..3], &[100, 50, 200]);
            // Right 4x4 block: BGR = [200, 200, 200]
            assert_eq!(&dst[4 * 3..4 * 3 + 3], &[200, 200, 200]);

            // Inter-frame (flags=1) reusing strip 0 codebook with 0x3100:
            // bit0=0 (skip block 0), bit1=1 (coded block 1), bit2=0 (V1 -> entry 0)
            // => flags = 0x4000_0000, index = 0
            let strip2_sz: u16 = 12 + 4 + 4 + 1;
            let total2: usize = 10 + strip2_sz as usize;
            let mut frame1 = Vec::with_capacity(total2);
            frame1.push(0x01); // inter
            frame1.push(((total2 >> 16) & 0xFF) as u8);
            frame1.push(((total2 >> 8) & 0xFF) as u8);
            frame1.push((total2 & 0xFF) as u8);
            frame1.extend_from_slice(&8u16.to_be_bytes());
            frame1.extend_from_slice(&4u16.to_be_bytes());
            frame1.extend_from_slice(&1u16.to_be_bytes());
            frame1.extend_from_slice(&0x1100u16.to_be_bytes());
            frame1.extend_from_slice(&strip2_sz.to_be_bytes());
            frame1.extend_from_slice(&0u16.to_be_bytes());
            frame1.extend_from_slice(&0u16.to_be_bytes());
            frame1.extend_from_slice(&4u16.to_be_bytes());
            frame1.extend_from_slice(&8u16.to_be_bytes());
            frame1.extend_from_slice(&0x3100u16.to_be_bytes());
            frame1.extend_from_slice(&9u16.to_be_bytes());
            frame1.extend_from_slice(&0x4000_0000u32.to_be_bytes());
            frame1.push(0);

            let bi_in2 = BitmapInfoHeader {
                bi_size_image: frame1.len() as u32,
                ..bi_in
            };
            let ic2 = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_in2,
                lp_input: frame1.as_ptr(),
                lpbi_output: &mut bi_out,
                lp_output: dst.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &ic2 as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            // Both blocks should now be [100, 50, 200]
            assert_eq!(&dst[0..3], &[100, 50, 200]);
            assert_eq!(&dst[4 * 3..4 * 3 + 3], &[100, 50, 200]);

            DriverProc(h, ptr::null_mut(), ICM_DECOMPRESS_END, 0, 0);
            assert_eq!(DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn iccvid_rejects_i32_min_height() {
        unsafe {
            let bi_in = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: FOURCC_CVID,
                ..Default::default()
            };
            let bi_out = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ICM_DECOMPRESS_QUERY, &bi_in as *const _ as LPARAM, &bi_out as *const _ as LPARAM),
                ICERR_BADFORMAT
            );
        }
    }
}
