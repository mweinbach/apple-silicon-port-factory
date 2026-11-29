//! `msvidc32.dll` — Microsoft Video 1 (CRAM / MSVC / WHAM) VFW codec driver.
//!
//! Ported from Wine 11.23 `dlls/msvidc32/` (LGPL-2.1-or-later).
//!
//! Implements real 8-bit palettized and 16-bit RGB555 (with optional 24/32-bit
//! output expansion) Microsoft Video 1 4x4 block decompression via `DriverProc`.

use std::ffi::c_void;
use std::ptr;

use crate::misc::msrle32::{
    dib_row_bytes, fourcc_eq_ci, make_fourcc, write_icinfo, BitmapInfoHeader, IcDecompress,
    IcDecompressEx, IcInfo, IcOpen, LPARAM, LRESULT, RgbQuad, BI_RGB, DRVCNF_OK, DRV_CLOSE,
    DRV_CONFIGURE, DRV_DISABLE, DRV_ENABLE, DRV_FREE, DRV_INSTALL, DRV_LOAD, DRV_OPEN,
    DRV_QUERYCONFIGURE, DRV_REMOVE, ICDECOMPRESS_HURRYUP, ICDECOMPRESS_NULLFRAME, ICERR_BADFORMAT,
    ICERR_BADHANDLE, ICERR_BADPARAM, ICERR_ERROR, ICERR_OK, ICERR_UNSUPPORTED, ICM_ABOUT,
    ICM_COMPRESS_QUERY, ICM_CONFIGURE, ICM_DECOMPRESS, ICM_DECOMPRESSEX, ICM_DECOMPRESSEX_BEGIN,
    ICM_DECOMPRESSEX_END, ICM_DECOMPRESSEX_QUERY, ICM_DECOMPRESS_BEGIN, ICM_DECOMPRESS_END,
    ICM_DECOMPRESS_GET_FORMAT, ICM_DECOMPRESS_QUERY, ICM_GETINFO, ICM_GETSTATE, ICM_SETSTATE,
    ICTYPE_VIDEO,
};
use crate::types::UINT;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const FOURCC_CRAM: u32 = make_fourcc(b'C', b'R', b'A', b'M');
const FOURCC_MSVC: u32 = make_fourcc(b'M', b'S', b'V', b'C');
const FOURCC_WHAM: u32 = make_fourcc(b'W', b'H', b'A', b'M');

struct MsvidcCodec {
    fcc_handler: u32,
}

impl MsvidcCodec {
    fn new(fcc_handler: u32) -> Self {
        Self { fcc_handler }
    }
}

fn is_supported_cram_fourcc(fcc: u32) -> bool {
    fourcc_eq_ci(fcc, FOURCC_CRAM)
        || fourcc_eq_ci(fcc, FOURCC_MSVC)
        || fourcc_eq_ci(fcc, FOURCC_WHAM)
}

#[inline]
fn rgb555_to_bgr24(c: u16) -> (u8, u8, u8) {
    let b5 = (c & 0x1F) as u8;
    let g5 = ((c >> 5) & 0x1F) as u8;
    let r5 = ((c >> 10) & 0x1F) as u8;
    (
        (b5 << 3) | (b5 >> 2),
        (g5 << 3) | (g5 >> 2),
        (r5 << 3) | (r5 >> 2),
    )
}

/// Decode 8-bit palettized Microsoft Video 1 bitstream into an 8bpp DIB buffer.
unsafe fn decode_cram_8bit(
    width: usize,
    height: usize,
    src: *const u8,
    src_len: usize,
    dst: *mut u8,
    dst_stride: usize,
    top_down: bool,
) -> LRESULT {
    let blocks_wide = width / 4;
    let blocks_high = height / 4;
    let mut total_blocks = blocks_wide * blocks_high;
    let mut stream_ptr = 0usize;
    let mut skip_blocks = 0usize;

    let write_pixel = |x: usize, y: usize, val: u8| {
        if x < width && y < height {
            let row = if top_down { height - 1 - y } else { y };
            ptr::write_unaligned(dst.add(row * dst_stride + x), val);
        }
    };

    for by in 0..blocks_high {
        let base_y = by * 4;
        for bx in 0..blocks_wide {
            if skip_blocks > 0 {
                skip_blocks -= 1;
                total_blocks = total_blocks.saturating_sub(1);
                continue;
            }
            if stream_ptr + 2 > src_len {
                return ICERR_OK;
            }
            let byte_a = ptr::read_unaligned(src.add(stream_ptr));
            let byte_b = ptr::read_unaligned(src.add(stream_ptr + 1));
            stream_ptr += 2;

            if byte_a == 0 && byte_b == 0 && total_blocks == 0 {
                return ICERR_OK;
            }

            let base_x = bx * 4;
            if (byte_b & 0xFC) == 0x84 {
                let count = (((byte_b - 0x84) as usize) << 8) + (byte_a as usize);
                skip_blocks = count.saturating_sub(1);
            } else if byte_b < 0x80 {
                // 2-color 4x4 block
                if stream_ptr + 2 > src_len {
                    return ICERR_ERROR;
                }
                let colors = [
                    ptr::read_unaligned(src.add(stream_ptr)),
                    ptr::read_unaligned(src.add(stream_ptr + 1)),
                ];
                stream_ptr += 2;
                let mut flags = ((byte_b as u16) << 8) | (byte_a as u16);
                for py in 0..4 {
                    for px in 0..4 {
                        let idx = ((flags & 1) ^ 1) as usize;
                        write_pixel(base_x + px, base_y + py, colors[idx]);
                        flags >>= 1;
                    }
                }
            } else if byte_b >= 0x90 {
                // 8-color 4x4 block (4 quadrants of 2x2)
                if stream_ptr + 8 > src_len {
                    return ICERR_ERROR;
                }
                let mut colors = [0u8; 8];
                for (i, slot) in colors.iter_mut().enumerate() {
                    *slot = ptr::read_unaligned(src.add(stream_ptr + i));
                }
                stream_ptr += 8;
                let mut flags = ((byte_b as u16) << 8) | (byte_a as u16);
                for py in 0..4 {
                    for px in 0..4 {
                        let idx = (((py & 2) << 1) + (px & 2) + ((flags & 1) as usize ^ 1)) & 7;
                        write_pixel(base_x + px, base_y + py, colors[idx]);
                        flags >>= 1;
                    }
                }
            } else {
                // 1-color solid 4x4 block
                for py in 0..4 {
                    for px in 0..4 {
                        write_pixel(base_x + px, base_y + py, byte_a);
                    }
                }
            }
            total_blocks = total_blocks.saturating_sub(1);
        }
    }

    ICERR_OK
}

/// Decode 16-bit RGB555 Microsoft Video 1 bitstream into 16bpp, 24bpp, or 32bpp DIB output.
unsafe fn decode_cram_16bit(
    width: usize,
    height: usize,
    src: *const u8,
    src_len: usize,
    dst: *mut u8,
    dst_stride: usize,
    out_bpp: u16,
    top_down: bool,
) -> LRESULT {
    let blocks_wide = width / 4;
    let blocks_high = height / 4;
    let mut total_blocks = blocks_wide * blocks_high;
    let mut stream_ptr = 0usize;
    let mut skip_blocks = 0usize;

    let read_u16_le = |off: usize| -> u16 {
        let lo = ptr::read_unaligned(src.add(off));
        let hi = ptr::read_unaligned(src.add(off + 1));
        u16::from_le_bytes([lo, hi])
    };

    let write_rgb555 = |x: usize, y: usize, color: u16| {
        if x >= width || y >= height {
            return;
        }
        let row = if top_down { height - 1 - y } else { y };
        let row_ptr = dst.add(row * dst_stride);
        match out_bpp {
            16 => {
                let bytes = color.to_le_bytes();
                ptr::write_unaligned(row_ptr.add(x * 2), bytes[0]);
                ptr::write_unaligned(row_ptr.add(x * 2 + 1), bytes[1]);
            }
            24 => {
                let (b, g, r) = rgb555_to_bgr24(color);
                ptr::write_unaligned(row_ptr.add(x * 3), b);
                ptr::write_unaligned(row_ptr.add(x * 3 + 1), g);
                ptr::write_unaligned(row_ptr.add(x * 3 + 2), r);
            }
            32 => {
                let (b, g, r) = rgb555_to_bgr24(color);
                ptr::write_unaligned(row_ptr.add(x * 4), b);
                ptr::write_unaligned(row_ptr.add(x * 4 + 1), g);
                ptr::write_unaligned(row_ptr.add(x * 4 + 2), r);
                ptr::write_unaligned(row_ptr.add(x * 4 + 3), 0xFF);
            }
            _ => {}
        }
    };

    for by in 0..blocks_high {
        let base_y = by * 4;
        for bx in 0..blocks_wide {
            if skip_blocks > 0 {
                skip_blocks -= 1;
                total_blocks = total_blocks.saturating_sub(1);
                continue;
            }
            if stream_ptr + 2 > src_len {
                return ICERR_OK;
            }
            let byte_a = ptr::read_unaligned(src.add(stream_ptr));
            let byte_b = ptr::read_unaligned(src.add(stream_ptr + 1));
            stream_ptr += 2;

            if byte_a == 0 && byte_b == 0 && total_blocks == 0 {
                return ICERR_OK;
            }

            let base_x = bx * 4;
            if (byte_b & 0xFC) == 0x84 {
                let count = (((byte_b - 0x84) as usize) << 8) + (byte_a as usize);
                skip_blocks = count.saturating_sub(1);
            } else if byte_b < 0x80 {
                let mut flags = ((byte_b as u16) << 8) | (byte_a as u16);
                if stream_ptr + 4 > src_len {
                    return ICERR_ERROR;
                }
                let mut colors = [0u16; 8];
                colors[0] = read_u16_le(stream_ptr);
                colors[1] = read_u16_le(stream_ptr + 2);
                stream_ptr += 4;

                if (colors[0] & 0x8000) != 0 {
                    // 8-color 4x4 block
                    if stream_ptr + 12 > src_len {
                        return ICERR_ERROR;
                    }
                    for i in 2..8 {
                        colors[i] = read_u16_le(stream_ptr + (i - 2) * 2);
                    }
                    stream_ptr += 12;

                    for py in 0..4 {
                        for px in 0..4 {
                            let idx = (((py & 2) << 1) + (px & 2) + ((flags & 1) as usize ^ 1)) & 7;
                            write_rgb555(base_x + px, base_y + py, colors[idx] & 0x7FFF);
                            flags >>= 1;
                        }
                    }
                } else {
                    // 2-color 4x4 block
                    for py in 0..4 {
                        for px in 0..4 {
                            let idx = ((flags & 1) ^ 1) as usize;
                            write_rgb555(base_x + px, base_y + py, colors[idx] & 0x7FFF);
                            flags >>= 1;
                        }
                    }
                }
            } else {
                // 1-color solid 4x4 block
                let color = (((byte_b as u16) << 8) | (byte_a as u16)) & 0x7FFF;
                for py in 0..4 {
                    for px in 0..4 {
                        write_rgb555(base_x + px, base_y + py, color);
                    }
                }
            }
            total_blocks = total_blocks.saturating_sub(1);
        }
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
        || !is_supported_cram_fourcc(bi_in.bi_compression)
        || !matches!(bi_in.bi_bit_count, 8 | 16)
        || bi_in.bi_width < 4
        || bi_in.bi_height == i32::MIN
        || bi_in.bi_height.unsigned_abs() < 4
    {
        return ICERR_BADFORMAT;
    }

    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if bi_out.bi_compression != BI_RGB {
            return ICERR_BADFORMAT;
        }
        if bi_out.bi_width != bi_in.bi_width
            || bi_out.bi_height == i32::MIN
            || bi_out.bi_height.unsigned_abs() != bi_in.bi_height.unsigned_abs()
        {
            return ICERR_BADFORMAT;
        }
        match bi_in.bi_bit_count {
            8 if bi_out.bi_bit_count == 8 => {}
            16 if matches!(bi_out.bi_bit_count, 16 | 24 | 32) => {}
            _ => return ICERR_BADFORMAT,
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
    let pal_bytes = if bi_in.bi_bit_count == 8 {
        let count = if bi_in.bi_clr_used == 0 {
            256usize
        } else {
            (bi_in.bi_clr_used as usize).min(256)
        };
        count * std::mem::size_of::<RgbQuad>()
    } else {
        0
    };
    let total = std::mem::size_of::<BitmapInfoHeader>() + pal_bytes;
    if lpbi_out.is_null() {
        return total as LRESULT;
    }
    let Some(stride) = dib_row_bytes(bi_in.bi_width, bi_in.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    let out = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: bi_in.bi_width,
        bi_height: bi_in.bi_height,
        bi_planes: 1,
        bi_bit_count: bi_in.bi_bit_count,
        bi_compression: BI_RGB,
        bi_size_image: (stride * bi_in.bi_height.unsigned_abs() as usize) as u32,
        bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
        bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
        bi_clr_used: bi_in.bi_clr_used,
        bi_clr_important: bi_in.bi_clr_important,
    };
    ptr::write_unaligned(lpbi_out, out);
    if pal_bytes > 0 {
        let src_pal = (lpbi_in as *const u8).add(bi_in.bi_size as usize);
        let dst_pal = (lpbi_out as *mut u8).add(out.bi_size as usize);
        ptr::copy_nonoverlapping(src_pal, dst_pal, pal_bytes);
    }
    ICERR_OK
}

unsafe fn decompress_common(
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
    let w = bi_in.bi_width as usize;
    let h = bi_in.bi_height.unsigned_abs() as usize;
    let Some(dst_stride) = dib_row_bytes(bi_out.bi_width, bi_out.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    let top_down = bi_out.bi_height < 0;
    let src_len = bi_in.bi_size_image as usize;

    match bi_in.bi_bit_count {
        8 => decode_cram_8bit(w, h, lp_in, src_len, lp_out, dst_stride, top_down),
        16 => decode_cram_16bit(
            w,
            h,
            lp_in,
            src_len,
            lp_out,
            dst_stride,
            bi_out.bi_bit_count,
            top_down,
        ),
        _ => ICERR_BADFORMAT,
    }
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
            let mut fcc = FOURCC_MSVC;
            if !icopen_ptr.is_null() {
                let mut icopen = ptr::read_unaligned(icopen_ptr);
                if icopen.fcc_type != 0 && !fourcc_eq_ci(icopen.fcc_type, ICTYPE_VIDEO) {
                    return 0;
                }
                if icopen.fcc_handler != 0 && !is_supported_cram_fourcc(icopen.fcc_handler) {
                    icopen.dw_error = ICERR_BADFORMAT;
                    ptr::write_unaligned(icopen_ptr, icopen);
                    return 0;
                }
                if icopen.fcc_handler != 0 {
                    fcc = icopen.fcc_handler;
                }
                icopen.dw_error = ICERR_OK;
                ptr::write_unaligned(icopen_ptr, icopen);
            }
            Box::into_raw(Box::new(MsvidcCodec::new(fcc))) as LRESULT
        }

        DRV_CLOSE => {
            if dw_driver_id != 0 {
                let _ = Box::from_raw(dw_driver_id as *mut MsvidcCodec);
            }
            1
        }

        ICM_GETINFO => {
            let fcc = if dw_driver_id != 0 {
                (&*(dw_driver_id as *const MsvidcCodec)).fcc_handler
            } else {
                FOURCC_MSVC
            };
            write_icinfo(
                lparam1 as *mut IcInfo,
                lparam2 as usize,
                fcc,
                0,
                0x0001_0000,
                "MS-CRAM",
                "Microsoft Video 1",
                "msvidc32.dll",
            )
        }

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
            decompress_common(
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
            decompress_common(ex.dw_flags, ex.lpbi_src, ex.lp_src, ex.lpbi_dst, ex.lp_dst)
        }

        ICM_DECOMPRESS_END | ICM_DECOMPRESSEX_END => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            ICERR_OK
        }

        _ => ICERR_UNSUPPORTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bih(w: i32, h: i32, bpp: u16, comp: u32, sz: u32) -> BitmapInfoHeader {
        BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: w,
            bi_height: h,
            bi_planes: 1,
            bi_bit_count: bpp,
            bi_compression: comp,
            bi_size_image: sz,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        }
    }

    #[test]
    fn msvidc32_decode_8bit_all_block_types() {
        unsafe {
            let h = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            assert_ne!(h, 0);

            // 16x4 image => 4 blocks horizontally:
            // Block 0: 1-color (0x80 <= byte_b < 0x90, not 0x84..0x87): fill with 0x33
            // Block 1: skip 1 block (byte_b = 0x84, byte_a = 1): leaves prefilled 0xEE untouched
            // Block 2: 2-color: flags = 0x5555 (alternating bits 1,0,1,0 => colors[0], colors[1], ...)
            // Block 3: 8-color: flags = 0xAAAA (byte_b = 0xAA >= 0x90)
            let stream: [u8; 18] = [
                0x33, 0x80, // block 0: solid 0x33
                0x01, 0x84, // block 1: skip 1 block
                0x55, 0x55, 0x10, 0x20, // block 2: 2-color
                0xAA, 0xAA, 1, 2, 3, 4, 5, 6, 7, 8, // block 3: 8-color
            ];

            let bi_in = bih(16, 4, 8, FOURCC_CRAM, stream.len() as u32);
            let mut bi_out = bih(16, 4, 8, BI_RGB, 64);
            let mut dst = [0xEEu8; 64];

            let ic = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_in,
                lp_input: stream.as_ptr(),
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

            // Block 0 (x=0..4, y=0..4) == 0x33
            for y in 0..4 {
                for x in 0..4 {
                    assert_eq!(dst[y * 16 + x], 0x33);
                }
            }
            // Block 1 (x=4..8) untouched == 0xEE
            for y in 0..4 {
                for x in 4..8 {
                    assert_eq!(dst[y * 16 + x], 0xEE);
                }
            }
            // Block 2 (x=8..12): flags = 0x5555 => bit 0 is 1 (colors[0]=0x10), bit 1 is 0 (colors[1]=0x20)
            assert_eq!(dst[8], 0x10);
            assert_eq!(dst[9], 0x20);
            assert_eq!(dst[10], 0x10);
            assert_eq!(dst[11], 0x20);
            // Block 3 (x=12..16): flags = 0xAAAA => bit 0 is 0 (quadrant 0 => colors[0+0+1]=2), bit 1 is 1 (colors[0]=1)
            assert_eq!(dst[12], 2);
            assert_eq!(dst[13], 1);
            assert_eq!(dst[14], 4);
            assert_eq!(dst[15], 3);
            assert_eq!(dst[2 * 16 + 12], 6);
            assert_eq!(dst[2 * 16 + 14], 8);

            assert_eq!(DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn msvidc32_decode_16bit_to_24bit() {
        unsafe {
            let h = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            // Pure red in RGB555: r=31, g=0, b=0 => 0x7C00; set high bit 0x8000 so byte_b=0xFC => 1-color block!
            let stream: [u8; 2] = [0x00, 0xFC];
            let bi_in = bih(4, 4, 16, FOURCC_MSVC, stream.len() as u32);
            let mut bi_out = bih(4, 4, 24, BI_RGB, 48);
            let mut dst = [0u8; 48];

            let ic = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_in,
                lp_input: stream.as_ptr(),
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
            // Every BGR24 pixel should be (B=0, G=0, R=255)
            for px in dst.chunks_exact(3) {
                assert_eq!(px, &[0, 0, 255]);
            }
            assert_eq!(DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn msvidc_rejects_i32_min_height() {
        unsafe {
            let bi_in = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 16,
                bi_compression: FOURCC_CRAM,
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
