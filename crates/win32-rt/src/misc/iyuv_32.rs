//! `iyuv_32.dll` — Intel IYUV / I420 Video for Windows codec driver.
//!
//! Ported from Wine 11.23 `dlls/iyuv_32/` (LGPL-2.1-or-later).
//!
//! Implements full `IYUV`/`I420` (planar 4:2:0) <-> `RGB24`/`RGB32`/`RGB555`/`RGB565`
//! and `YUY2`/`UYVY` conversion via `DriverProc` using BT.601 studio-swing math.

use std::ffi::c_void;
use std::ptr;

use crate::misc::msrle32::{
    dib_row_bytes, fourcc_eq_ci, make_fourcc, write_icinfo, BitmapInfoHeader, IcCompress,
    IcDecompress, IcDecompressEx, IcInfo, IcOpen, LPARAM, LRESULT, AVIIF_KEYFRAME, BI_RGB,
    DRVCNF_OK, DRV_CLOSE, DRV_CONFIGURE, DRV_DISABLE, DRV_ENABLE, DRV_FREE, DRV_INSTALL, DRV_LOAD,
    DRV_OPEN, DRV_QUERYCONFIGURE, DRV_REMOVE, ICDECOMPRESS_HURRYUP, ICDECOMPRESS_NULLFRAME,
    ICERR_BADFORMAT, ICERR_BADHANDLE, ICERR_BADPARAM, ICERR_OK, ICERR_UNSUPPORTED, ICM_ABOUT,
    ICM_COMPRESS, ICM_COMPRESS_BEGIN, ICM_COMPRESS_END, ICM_COMPRESS_GET_FORMAT,
    ICM_COMPRESS_GET_SIZE, ICM_COMPRESS_QUERY, ICM_CONFIGURE, ICM_DECOMPRESS, ICM_DECOMPRESSEX,
    ICM_DECOMPRESSEX_BEGIN, ICM_DECOMPRESSEX_END, ICM_DECOMPRESSEX_QUERY, ICM_DECOMPRESS_BEGIN,
    ICM_DECOMPRESS_END, ICM_DECOMPRESS_GET_FORMAT, ICM_DECOMPRESS_QUERY, ICM_GETINFO, ICM_GETSTATE,
    ICM_SETSTATE, ICTYPE_VIDEO,
};
use crate::types::UINT;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub(crate) const FOURCC_IYUV: u32 = make_fourcc(b'I', b'Y', b'U', b'V');
pub(crate) const FOURCC_I420: u32 = make_fourcc(b'I', b'4', b'2', b'0');
pub(crate) const FOURCC_YUY2: u32 = make_fourcc(b'Y', b'U', b'Y', b'2');
pub(crate) const FOURCC_UYVY: u32 = make_fourcc(b'U', b'Y', b'V', b'Y');

struct IyuvCodec {
    fcc_handler: u32,
}

impl IyuvCodec {
    fn new(fcc_handler: u32) -> Self {
        Self { fcc_handler }
    }
}

fn is_iyuv_fourcc(fcc: u32) -> bool {
    fourcc_eq_ci(fcc, FOURCC_IYUV) || fourcc_eq_ci(fcc, FOURCC_I420)
}

#[inline]
pub(crate) fn rgb_to_yuv_bt601(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let ri = r as i32;
    let gi = g as i32;
    let bi = b as i32;
    let y = (((66 * ri + 129 * gi + 25 * bi + 128) >> 8) + 16).clamp(16, 235) as u8;
    let u = (((-38 * ri - 74 * gi + 112 * bi + 128) >> 8) + 128).clamp(16, 240) as u8;
    let v = (((112 * ri - 94 * gi - 18 * bi + 128) >> 8) + 128).clamp(16, 240) as u8;
    (y, u, v)
}

#[inline]
pub(crate) fn yuv_to_rgb_bt601(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = y as i32 - 16;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
    let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
    let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
    (r, g, b)
}

fn is_valid_iyuv_bi(bi: &BitmapInfoHeader) -> bool {
    bi.bi_size >= std::mem::size_of::<BitmapInfoHeader>() as u32
        && is_iyuv_fourcc(bi.bi_compression)
        && bi.bi_width > 0
        && bi.bi_height != 0
        && bi.bi_height != i32::MIN
        && (bi.bi_width & 1) == 0
        && (bi.bi_height.unsigned_abs() & 1) == 0
}

fn is_valid_rgb_or_packed_bi(bi: &BitmapInfoHeader) -> bool {
    if bi.bi_size < std::mem::size_of::<BitmapInfoHeader>() as u32
        || bi.bi_width <= 0
        || bi.bi_height == 0
        || bi.bi_height == i32::MIN
    {
        return false;
    }
    if bi.bi_compression == BI_RGB {
        matches!(bi.bi_bit_count, 15 | 16 | 24 | 32)
    } else if fourcc_eq_ci(bi.bi_compression, FOURCC_YUY2)
        || fourcc_eq_ci(bi.bi_compression, FOURCC_UYVY)
    {
        (bi.bi_width & 1) == 0
    } else {
        is_valid_iyuv_bi(bi)
    }
}

/// Convert planar IYUV/I420 (`w * h * 3 / 2` bytes, top-down) into RGB/packed YUV DIB output.
unsafe fn iyuv_to_output(
    w: usize,
    h: usize,
    src: *const u8,
    bi_out: &BitmapInfoHeader,
    dst: *mut u8,
) -> LRESULT {
    let y_plane = src;
    let u_plane = src.add(w * h);
    let v_plane = src.add(w * h + (w / 2) * (h / 2));

    if is_iyuv_fourcc(bi_out.bi_compression) {
        let total = w * h * 3 / 2;
        ptr::copy_nonoverlapping(src, dst, total);
        return ICERR_OK;
    }

    if fourcc_eq_ci(bi_out.bi_compression, FOURCC_YUY2)
        || fourcc_eq_ci(bi_out.bi_compression, FOURCC_UYVY)
    {
        let is_yuy2 = fourcc_eq_ci(bi_out.bi_compression, FOURCC_YUY2);
        let dst_stride = w * 2;
        for y in 0..h {
            let cy = y / 2;
            let row_ptr = dst.add(y * dst_stride);
            for pair in 0..(w / 2) {
                let y0 = ptr::read_unaligned(y_plane.add(y * w + pair * 2));
                let y1 = ptr::read_unaligned(y_plane.add(y * w + pair * 2 + 1));
                let u = ptr::read_unaligned(u_plane.add(cy * (w / 2) + pair));
                let v = ptr::read_unaligned(v_plane.add(cy * (w / 2) + pair));
                let bytes = if is_yuy2 {
                    [y0, u, y1, v]
                } else {
                    [u, y0, v, y1]
                };
                for (i, &b) in bytes.iter().enumerate() {
                    ptr::write_unaligned(row_ptr.add(pair * 4 + i), b);
                }
            }
        }
        return ICERR_OK;
    }

    let Some(dst_stride) = dib_row_bytes(bi_out.bi_width, bi_out.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    let top_down = bi_out.bi_height < 0;

    for y in 0..h {
        let dst_row = if top_down { y } else { h - 1 - y };
        let row_ptr = dst.add(dst_row * dst_stride);
        let cy = y / 2;
        for x in 0..w {
            let yv = ptr::read_unaligned(y_plane.add(y * w + x));
            let uv = ptr::read_unaligned(u_plane.add(cy * (w / 2) + (x / 2)));
            let vv = ptr::read_unaligned(v_plane.add(cy * (w / 2) + (x / 2)));
            let (r, g, b) = yuv_to_rgb_bt601(yv, uv, vv);
            match bi_out.bi_bit_count {
                15 => {
                    let packed = (((r >> 3) as u16) << 10)
                        | (((g >> 3) as u16) << 5)
                        | ((b >> 3) as u16);
                    let le = packed.to_le_bytes();
                    ptr::write_unaligned(row_ptr.add(x * 2), le[0]);
                    ptr::write_unaligned(row_ptr.add(x * 2 + 1), le[1]);
                }
                16 => {
                    let packed = (((r >> 3) as u16) << 11)
                        | (((g >> 2) as u16) << 5)
                        | ((b >> 3) as u16);
                    let le = packed.to_le_bytes();
                    ptr::write_unaligned(row_ptr.add(x * 2), le[0]);
                    ptr::write_unaligned(row_ptr.add(x * 2 + 1), le[1]);
                }
                24 => {
                    ptr::write_unaligned(row_ptr.add(x * 3), b);
                    ptr::write_unaligned(row_ptr.add(x * 3 + 1), g);
                    ptr::write_unaligned(row_ptr.add(x * 3 + 2), r);
                }
                32 => {
                    ptr::write_unaligned(row_ptr.add(x * 4), b);
                    ptr::write_unaligned(row_ptr.add(x * 4 + 1), g);
                    ptr::write_unaligned(row_ptr.add(x * 4 + 2), r);
                    ptr::write_unaligned(row_ptr.add(x * 4 + 3), 0xFF);
                }
                _ => return ICERR_BADFORMAT,
            }
        }
    }

    ICERR_OK
}

/// Convert RGB / packed YUV DIB input into planar IYUV/I420 (`w * h * 3 / 2` bytes, top-down).
unsafe fn input_to_iyuv(
    w: usize,
    h: usize,
    bi_in: &BitmapInfoHeader,
    src: *const u8,
    dst: *mut u8,
) -> LRESULT {
    if is_iyuv_fourcc(bi_in.bi_compression) {
        ptr::copy_nonoverlapping(src, dst, w * h * 3 / 2);
        return ICERR_OK;
    }

    let y_plane = dst;
    let u_plane = dst.add(w * h);
    let v_plane = dst.add(w * h + (w / 2) * (h / 2));

    if fourcc_eq_ci(bi_in.bi_compression, FOURCC_YUY2)
        || fourcc_eq_ci(bi_in.bi_compression, FOURCC_UYVY)
    {
        let is_yuy2 = fourcc_eq_ci(bi_in.bi_compression, FOURCC_YUY2);
        let src_stride = w * 2;
        for by in 0..(h / 2) {
            let r0 = src.add((by * 2) * src_stride);
            let r1 = src.add((by * 2 + 1) * src_stride);
            for bx in 0..(w / 2) {
                let read_pair = |row: *const u8| -> (u8, u8, u8, u8) {
                    let b0 = ptr::read_unaligned(row.add(bx * 4));
                    let b1 = ptr::read_unaligned(row.add(bx * 4 + 1));
                    let b2 = ptr::read_unaligned(row.add(bx * 4 + 2));
                    let b3 = ptr::read_unaligned(row.add(bx * 4 + 3));
                    if is_yuy2 {
                        (b0, b2, b1, b3)
                    } else {
                        (b1, b3, b0, b2)
                    }
                };
                let (y00, y01, u0, v0) = read_pair(r0);
                let (y10, y11, u1, v1) = read_pair(r1);
                ptr::write_unaligned(y_plane.add((by * 2) * w + bx * 2), y00);
                ptr::write_unaligned(y_plane.add((by * 2) * w + bx * 2 + 1), y01);
                ptr::write_unaligned(y_plane.add((by * 2 + 1) * w + bx * 2), y10);
                ptr::write_unaligned(y_plane.add((by * 2 + 1) * w + bx * 2 + 1), y11);
                let u_avg = ((u0 as u16 + u1 as u16 + 1) / 2) as u8;
                let v_avg = ((v0 as u16 + v1 as u16 + 1) / 2) as u8;
                ptr::write_unaligned(u_plane.add(by * (w / 2) + bx), u_avg);
                ptr::write_unaligned(v_plane.add(by * (w / 2) + bx), v_avg);
            }
        }
        return ICERR_OK;
    }

    let Some(src_stride) = dib_row_bytes(bi_in.bi_width, bi_in.bi_bit_count) else {
        return ICERR_BADFORMAT;
    };
    let top_down = bi_in.bi_height < 0;

    let read_rgb = |x: usize, y: usize| -> (u8, u8, u8) {
        let src_row = if top_down { y } else { h - 1 - y };
        let row_ptr = src.add(src_row * src_stride);
        match bi_in.bi_bit_count {
            15 => {
                let lo = ptr::read_unaligned(row_ptr.add(x * 2));
                let hi = ptr::read_unaligned(row_ptr.add(x * 2 + 1));
                let c = u16::from_le_bytes([lo, hi]);
                let b5 = (c & 0x1F) as u8;
                let g5 = ((c >> 5) & 0x1F) as u8;
                let r5 = ((c >> 10) & 0x1F) as u8;
                (
                    (r5 << 3) | (r5 >> 2),
                    (g5 << 3) | (g5 >> 2),
                    (b5 << 3) | (b5 >> 2),
                )
            }
            16 => {
                let lo = ptr::read_unaligned(row_ptr.add(x * 2));
                let hi = ptr::read_unaligned(row_ptr.add(x * 2 + 1));
                let c = u16::from_le_bytes([lo, hi]);
                let b5 = (c & 0x1F) as u8;
                let g6 = ((c >> 5) & 0x3F) as u8;
                let r5 = ((c >> 11) & 0x1F) as u8;
                (
                    (r5 << 3) | (r5 >> 2),
                    (g6 << 2) | (g6 >> 4),
                    (b5 << 3) | (b5 >> 2),
                )
            }
            24 => {
                let b = ptr::read_unaligned(row_ptr.add(x * 3));
                let g = ptr::read_unaligned(row_ptr.add(x * 3 + 1));
                let r = ptr::read_unaligned(row_ptr.add(x * 3 + 2));
                (r, g, b)
            }
            32 => {
                let b = ptr::read_unaligned(row_ptr.add(x * 4));
                let g = ptr::read_unaligned(row_ptr.add(x * 4 + 1));
                let r = ptr::read_unaligned(row_ptr.add(x * 4 + 2));
                (r, g, b)
            }
            _ => (0, 0, 0),
        }
    };

    for by in 0..(h / 2) {
        for bx in 0..(w / 2) {
            let mut u_sum = 0u32;
            let mut v_sum = 0u32;
            for sy in 0..2 {
                for sx in 0..2 {
                    let px = bx * 2 + sx;
                    let py = by * 2 + sy;
                    let (r, g, b) = read_rgb(px, py);
                    let (yv, uv, vv) = rgb_to_yuv_bt601(r, g, b);
                    ptr::write_unaligned(y_plane.add(py * w + px), yv);
                    u_sum += uv as u32;
                    v_sum += vv as u32;
                }
            }
            ptr::write_unaligned(u_plane.add(by * (w / 2) + bx), ((u_sum + 2) / 4) as u8);
            ptr::write_unaligned(v_plane.add(by * (w / 2) + bx), ((v_sum + 2) / 4) as u8);
        }
    }

    ICERR_OK
}

// ============================================================================
// VFW Message Handlers
// ============================================================================

unsafe fn compress_query(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    if !is_valid_rgb_or_packed_bi(&bi_in)
        || (bi_in.bi_width & 1) != 0
        || (bi_in.bi_height.unsigned_abs() & 1) != 0
    {
        return ICERR_BADFORMAT;
    }
    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if !is_valid_iyuv_bi(&bi_out)
            || bi_out.bi_width != bi_in.bi_width
            || bi_out.bi_height.unsigned_abs() != bi_in.bi_height.unsigned_abs()
        {
            return ICERR_BADFORMAT;
        }
    }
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
    if !is_valid_iyuv_bi(&bi_in) {
        return ICERR_BADFORMAT;
    }
    if !lpbi_out.is_null() {
        let bi_out = ptr::read_unaligned(lpbi_out);
        if !is_valid_rgb_or_packed_bi(&bi_out)
            || bi_out.bi_width != bi_in.bi_width
            || bi_out.bi_height.unsigned_abs() != bi_in.bi_height.unsigned_abs()
        {
            return ICERR_BADFORMAT;
        }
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
            let mut fcc = FOURCC_IYUV;
            if !icopen_ptr.is_null() {
                let mut icopen = ptr::read_unaligned(icopen_ptr);
                if icopen.fcc_type != 0 && !fourcc_eq_ci(icopen.fcc_type, ICTYPE_VIDEO) {
                    return 0;
                }
                if icopen.fcc_handler != 0 && !is_iyuv_fourcc(icopen.fcc_handler) {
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
            Box::into_raw(Box::new(IyuvCodec::new(fcc))) as LRESULT
        }

        DRV_CLOSE => {
            if dw_driver_id != 0 {
                let _ = Box::from_raw(dw_driver_id as *mut IyuvCodec);
            }
            1
        }

        ICM_GETINFO => {
            let fcc = if dw_driver_id != 0 {
                (&*(dw_driver_id as *const IyuvCodec)).fcc_handler
            } else {
                FOURCC_IYUV
            };
            write_icinfo(
                lparam1 as *mut IcInfo,
                lparam2 as usize,
                fcc,
                0,
                0x0001_0000,
                "Intel IYUV",
                "Intel IYUV codec",
                "iyuv_32.dll",
            )
        }

        ICM_GETSTATE | ICM_SETSTATE => 0,
        ICM_ABOUT | ICM_CONFIGURE => ICERR_UNSUPPORTED,

        ICM_COMPRESS_QUERY => compress_query(
            lparam1 as *const BitmapInfoHeader,
            lparam2 as *const BitmapInfoHeader,
        ),

        ICM_COMPRESS_GET_FORMAT => {
            let lpbi_in = lparam1 as *const BitmapInfoHeader;
            let lpbi_out = lparam2 as *mut BitmapInfoHeader;
            if lpbi_in.is_null() {
                return ICERR_BADPARAM;
            }
            if compress_query(lpbi_in, ptr::null()) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            if lpbi_out.is_null() {
                return std::mem::size_of::<BitmapInfoHeader>() as LRESULT;
            }
            let bi_in = ptr::read_unaligned(lpbi_in);
            let Some(out_h) = bi_in.bi_height.checked_abs() else {
                return ICERR_BADFORMAT;
            };
            let w = bi_in.bi_width as usize;
            let h = out_h as usize;
            let out = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: bi_in.bi_width,
                bi_height: out_h,
                bi_planes: 1,
                bi_bit_count: 12,
                bi_compression: FOURCC_IYUV,
                bi_size_image: (w * h * 3 / 2) as u32,
                bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
                bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
                bi_clr_used: 0,
                bi_clr_important: 0,
            };
            ptr::write_unaligned(lpbi_out, out);
            ICERR_OK
        }

        ICM_COMPRESS_GET_SIZE => {
            let lpbi_in = lparam1 as *const BitmapInfoHeader;
            if lpbi_in.is_null() {
                return 0;
            }
            let bi_in = ptr::read_unaligned(lpbi_in);
            if bi_in.bi_width <= 0 || bi_in.bi_height == 0 || bi_in.bi_height == i32::MIN {
                return 0;
            }
            let w = bi_in.bi_width as usize;
            let h = bi_in.bi_height.unsigned_abs() as usize;
            (w * h * 3 / 2) as LRESULT
        }

        ICM_COMPRESS_BEGIN => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            compress_query(
                lparam1 as *const BitmapInfoHeader,
                lparam2 as *const BitmapInfoHeader,
            )
        }

        ICM_COMPRESS => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            let ic_ptr = lparam1 as *mut IcCompress;
            if ic_ptr.is_null() || (lparam2 as usize) < std::mem::size_of::<IcCompress>() {
                return ICERR_BADPARAM;
            }
            let ic = ptr::read_unaligned(ic_ptr);
            if ic.lpbi_input.is_null()
                || ic.lp_input.is_null()
                || ic.lpbi_output.is_null()
                || ic.lp_output.is_null()
            {
                return ICERR_BADPARAM;
            }
            if compress_query(ic.lpbi_input, ic.lpbi_output) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            let bi_in = ptr::read_unaligned(ic.lpbi_input);
            let mut bi_out = ptr::read_unaligned(ic.lpbi_output);
            let w = bi_in.bi_width as usize;
            let h = bi_in.bi_height.unsigned_abs() as usize;
            let res = input_to_iyuv(w, h, &bi_in, ic.lp_input, ic.lp_output);
            if res == ICERR_OK {
                bi_out.bi_size_image = (w * h * 3 / 2) as u32;
                ptr::write_unaligned(ic.lpbi_output, bi_out);
                if !ic.lpckid.is_null() {
                    ptr::write_unaligned(ic.lpckid, make_fourcc(b'0', b'0', b'd', b'c'));
                }
                if !ic.lpdw_flags.is_null() {
                    ptr::write_unaligned(ic.lpdw_flags, AVIIF_KEYFRAME);
                }
            }
            res
        }

        ICM_COMPRESS_END => {
            if dw_driver_id == 0 {
                return ICERR_BADHANDLE;
            }
            ICERR_OK
        }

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

        ICM_DECOMPRESS_GET_FORMAT => {
            let lpbi_in = lparam1 as *const BitmapInfoHeader;
            let lpbi_out = lparam2 as *mut BitmapInfoHeader;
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
            let Some(out_h) = bi_in.bi_height.checked_abs() else {
                return ICERR_BADFORMAT;
            };
            let Some(stride) = dib_row_bytes(bi_in.bi_width, 24) else {
                return ICERR_BADFORMAT;
            };
            let out = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: bi_in.bi_width,
                bi_height: out_h,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                bi_size_image: (stride * out_h as usize) as u32,
                bi_x_pels_per_meter: bi_in.bi_x_pels_per_meter,
                bi_y_pels_per_meter: bi_in.bi_y_pels_per_meter,
                bi_clr_used: 0,
                bi_clr_important: 0,
            };
            ptr::write_unaligned(lpbi_out, out);
            ICERR_OK
        }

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
            let bi_in = ptr::read_unaligned(ic.lpbi_input);
            let bi_out = ptr::read_unaligned(ic.lpbi_output);
            iyuv_to_output(
                bi_in.bi_width as usize,
                bi_in.bi_height.unsigned_abs() as usize,
                ic.lp_input,
                &bi_out,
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
            if ex.lpbi_src.is_null() || ex.lpbi_dst.is_null() {
                return ICERR_BADPARAM;
            }
            if (ex.dw_flags & (ICDECOMPRESS_HURRYUP | ICDECOMPRESS_NULLFRAME)) != 0 {
                return ICERR_OK;
            }
            if ex.lp_src.is_null() || ex.lp_dst.is_null() {
                return ICERR_BADPARAM;
            }
            if decompress_query(ex.lpbi_src, ex.lpbi_dst) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            let bi_in = ptr::read_unaligned(ex.lpbi_src);
            let bi_out = ptr::read_unaligned(ex.lpbi_dst);
            iyuv_to_output(
                bi_in.bi_width as usize,
                bi_in.bi_height.unsigned_abs() as usize,
                ex.lp_src,
                &bi_out,
                ex.lp_dst,
            )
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

    #[test]
    fn iyuv_rgb32_roundtrip_and_rgb24_decode() {
        unsafe {
            let h = DriverProc(0, ptr::null_mut(), DRV_OPEN, 0, 0) as usize;
            assert_ne!(h, 0);

            // 4x4 top-down RGB32 solid orange (B=30, G=140, R=220, A=255)
            let w = 4usize;
            let h_px = 4usize;
            let mut rgb32 = vec![0u8; w * h_px * 4];
            for px in rgb32.chunks_exact_mut(4) {
                px.copy_from_slice(&[30, 140, 220, 255]);
            }

            let bi_rgb32 = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w as i32,
                bi_height: -(h_px as i32), // top-down
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: (w * h_px * 4) as u32,
                ..Default::default()
            };
            let mut bi_iyuv = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w as i32,
                bi_height: h_px as i32,
                bi_planes: 1,
                bi_bit_count: 12,
                bi_compression: FOURCC_IYUV,
                bi_size_image: (w * h_px * 3 / 2) as u32,
                ..Default::default()
            };

            let mut iyuv_buf = vec![0u8; w * h_px * 3 / 2];
            let mut flags = 0u32;
            let mut icc = IcCompress {
                dw_flags: 0,
                lpbi_output: &mut bi_iyuv,
                lp_output: iyuv_buf.as_mut_ptr(),
                lpbi_input: &bi_rgb32,
                lp_input: rgb32.as_ptr(),
                lpckid: ptr::null_mut(),
                lpdw_flags: &mut flags,
                l_frame_num: 0,
                dw_frame_size: 0,
                dw_quality: 0,
                lpbi_prev: ptr::null(),
                lp_prev: ptr::null(),
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_COMPRESS,
                    &mut icc as *mut IcCompress as LPARAM,
                    std::mem::size_of::<IcCompress>() as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(bi_iyuv.bi_size_image, (w * h_px * 3 / 2) as u32);

            // Now decompress IYUV -> RGB24 bottom-up
            let mut bi_rgb24 = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w as i32,
                bi_height: h_px as i32,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                bi_size_image: (w * h_px * 3) as u32,
                ..Default::default()
            };
            let mut rgb24 = vec![0u8; w * h_px * 3];
            let icd = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_iyuv,
                lp_input: iyuv_buf.as_ptr(),
                lpbi_output: &mut bi_rgb24,
                lp_output: rgb24.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &icd as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );
            for px in rgb24.chunks_exact(3) {
                assert!((px[0] as i32 - 30).abs() <= 3, "B mismatch: {}", px[0]);
                assert!((px[1] as i32 - 140).abs() <= 3, "G mismatch: {}", px[1]);
                assert!((px[2] as i32 - 220).abs() <= 3, "R mismatch: {}", px[2]);
            }

            assert_eq!(DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn iyuv_rejects_i32_min_height() {
        unsafe {
            let bi_min = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 16,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 12,
                bi_compression: FOURCC_IYUV,
                ..Default::default()
            };
            let bi_rgb_min = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 16,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            let mut bi_out = BitmapInfoHeader::default();
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ICM_DECOMPRESS_QUERY, &bi_min as *const _ as LPARAM, 0),
                ICERR_BADFORMAT
            );
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ICM_DECOMPRESS_GET_FORMAT, &bi_min as *const _ as LPARAM, &mut bi_out as *mut _ as LPARAM),
                ICERR_BADFORMAT
            );
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ICM_COMPRESS_QUERY, &bi_rgb_min as *const _ as LPARAM, 0),
                ICERR_BADFORMAT
            );
            assert_eq!(
                DriverProc(0, ptr::null_mut(), ICM_COMPRESS_GET_FORMAT, &bi_rgb_min as *const _ as LPARAM, &mut bi_out as *mut _ as LPARAM),
                ICERR_BADFORMAT
            );
        }
    }
}
