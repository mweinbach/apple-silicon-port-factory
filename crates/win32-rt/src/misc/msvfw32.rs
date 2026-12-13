// Ported from Wine 11.23 dlls/msvfw32/ (LGPL-2.1-or-later)
//! `msvfw32.dll`: Video for Windows runtime — Installable Compression Manager (VCM),
//! built-in DIB / Microsoft RLE8 / YUY2 / UYVY software codecs, guest `DRIVERPROC`
//! dispatch, DrawDib blitting, `MCIWndCreateA/W`, and preview file dialogs.

#![allow(non_upper_case_globals)]

use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
use crate::misc::comdlg32::{
    GetOpenFileNameA, GetOpenFileNameW, GetSaveFileNameA, GetSaveFileNameW,
};
use crate::misc::gdi32::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, StretchBlt,
};
use crate::misc::quartz::abi::{encode_fixed_wide, write_ansi_z, write_wide_z};
use crate::strings::{from_ansi, from_wide};
use crate::types::*;
use crate::user32::class::{RegisterClassW, CS_DBLCLKS, CS_GLOBALCLASS, CS_HREDRAW, CS_VREDRAW, WNDCLASS};
use crate::user32::defproc::DefWindowProcW;
use crate::user32::window::CreateWindowExW;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, Once};
use std::time::Instant;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "MCIWndCreate",
        ptr: crate::Ptr(MCIWndCreateA as *const ()),
    },
    crate::Export {
        name: "GetOpenFileNamePreview",
        ptr: crate::Ptr(GetOpenFileNamePreviewA as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[(2, "VideoForWindowsVersion")];

// ---------------------------------------------------------------------------
// VFW / ICM / DrawDib Constants (vfw.h)
// ---------------------------------------------------------------------------

pub const ICVERSION: u32 = 0x0104;

pub const ICERR_OK: isize = 0;
pub const ICERR_UNSUPPORTED: isize = -1;
pub const ICERR_BADFORMAT: isize = -2;
pub const ICERR_MEMORY: isize = -3;
pub const ICERR_INTERNAL: isize = -4;
pub const ICERR_BADFLAGS: isize = -5;
pub const ICERR_BADPARAM: isize = -6;
pub const ICERR_BADSIZE: isize = -7;
pub const ICERR_BADHANDLE: isize = -8;
pub const ICERR_ERROR: isize = -100;

pub const DRV_LOAD: u32 = 0x0001;
pub const DRV_ENABLE: u32 = 0x0002;
pub const DRV_OPEN: u32 = 0x0003;
pub const DRV_CLOSE: u32 = 0x0004;
pub const DRV_DISABLE: u32 = 0x0005;
pub const DRV_FREE: u32 = 0x0006;
pub const DRV_USER: u32 = 0x4000;

pub const ICM_USER: u32 = DRV_USER;
pub const ICM_RESERVED: u32 = DRV_USER + 0x1000;
pub const ICM_GETSTATE: u32 = ICM_RESERVED;
pub const ICM_SETSTATE: u32 = ICM_RESERVED + 1;
pub const ICM_GETINFO: u32 = ICM_RESERVED + 2;
pub const ICM_CONFIGURE: u32 = ICM_RESERVED + 10;
pub const ICM_ABOUT: u32 = ICM_RESERVED + 11;
pub const ICM_GETDEFAULTQUALITY: u32 = ICM_RESERVED + 30;
pub const ICM_GETQUALITY: u32 = ICM_RESERVED + 31;
pub const ICM_SETQUALITY: u32 = ICM_RESERVED + 32;

pub const ICM_COMPRESS_GET_FORMAT: u32 = ICM_USER + 4;
pub const ICM_COMPRESS_GET_SIZE: u32 = ICM_USER + 5;
pub const ICM_COMPRESS_QUERY: u32 = ICM_USER + 6;
pub const ICM_COMPRESS_BEGIN: u32 = ICM_USER + 7;
pub const ICM_COMPRESS: u32 = ICM_USER + 8;
pub const ICM_COMPRESS_END: u32 = ICM_USER + 9;
pub const ICM_DECOMPRESS_GET_FORMAT: u32 = ICM_USER + 10;
pub const ICM_DECOMPRESS_QUERY: u32 = ICM_USER + 11;
pub const ICM_DECOMPRESS_BEGIN: u32 = ICM_USER + 12;
pub const ICM_DECOMPRESS: u32 = ICM_USER + 13;
pub const ICM_DECOMPRESS_END: u32 = ICM_USER + 14;
pub const ICM_DRAW_BEGIN: u32 = ICM_USER + 15;
pub const ICM_DRAW_GET_PALETTE: u32 = ICM_USER + 16;
pub const ICM_DRAW_START: u32 = ICM_USER + 18;
pub const ICM_DRAW_STOP: u32 = ICM_USER + 19;
pub const ICM_DRAW_END: u32 = ICM_USER + 21;
pub const ICM_DECOMPRESS_SET_PALETTE: u32 = ICM_USER + 29;
pub const ICM_DECOMPRESS_GET_PALETTE: u32 = ICM_USER + 30;
pub const ICM_DRAW_QUERY: u32 = ICM_USER + 31;
pub const ICM_DRAW: u32 = ICM_USER + 33;
pub const ICM_GETDEFAULTKEYFRAMERATE: u32 = ICM_USER + 42;
pub const ICM_COMPRESS_FRAMES_INFO: u32 = ICM_USER + 70;

pub const ICMODE_COMPRESS: u32 = 1;
pub const ICMODE_DECOMPRESS: u32 = 2;
pub const ICMODE_FASTDECOMPRESS: u32 = 3;
pub const ICMODE_QUERY: u32 = 4;
pub const ICMODE_FASTCOMPRESS: u32 = 5;
pub const ICMODE_DRAW: u32 = 8;

pub const ICINSTALL_FUNCTION: u32 = 0x0001;
pub const ICINSTALL_DRIVER: u32 = 0x0002;
pub const ICINSTALL_DRIVERW: u32 = 0x8002;

pub const ICCOMPRESS_KEYFRAME: u32 = 0x0000_0001;
pub const AVIIF_KEYFRAME: u32 = 0x0000_0010;
pub const ICMF_COMPVARS_VALID: u32 = 0x0000_0001;
pub const VIDCF_QUALITY: u32 = 0x0001;

pub const BI_RGB: u32 = 0;
pub const BI_RLE8: u32 = 1;
pub const BI_BITFIELDS: u32 = 3;

pub const DDF_UPDATE: u32 = 0x0002;
pub const DDF_SAME_HDC: u32 = 0x0004;
pub const DDF_SAME_DRAW: u32 = 0x0008;
pub const DDF_DONTDRAW: u32 = 0x0010;
pub const DDF_NOTKEYFRAME: u32 = 0x0400;

pub const PD_CAN_DRAW_DIB: u32 = 0x0001;
pub const PD_STRETCHDIB_1_1_OK: u32 = 0x0010;
pub const PD_STRETCHDIB_1_2_OK: u32 = 0x0020;
pub const PD_STRETCHDIB_1_N_OK: u32 = 0x0040;

const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;
const SRCCOPY: u32 = 0x00CC_0020;

pub const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    u32::from_le_bytes([a, b, c, d])
}

pub const ICTYPE_VIDEO: u32 = fourcc(b'v', b'i', b'd', b'c');
pub const FCC_DIB: u32 = fourcc(b'D', b'I', b'B', b' ');
pub const FCC_MRLE: u32 = fourcc(b'm', b'r', b'l', b'e');
pub const FCC_YUY2: u32 = fourcc(b'Y', b'U', b'Y', b'2');
pub const FCC_UYVY: u32 = fourcc(b'U', b'Y', b'V', b'Y');

fn fourcc_eq_ci(a: u32, b: u32) -> bool {
    let ba = a.to_le_bytes();
    let bb = b.to_le_bytes();
    ba.iter()
        .zip(bb.iter())
        .all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// ABI Structs (vfw.h, standard x86-64 C alignment)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BitmapInfoHeader {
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
#[derive(Clone, Copy)]
pub struct IcInfo {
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
const _: () = assert!(std::mem::size_of::<IcInfo>() == 0x238);

impl Default for IcInfo {
    fn default() -> Self {
        Self {
            dw_size: std::mem::size_of::<IcInfo>() as u32,
            fcc_type: 0,
            fcc_handler: 0,
            dw_flags: 0,
            dw_version: 0,
            dw_version_icm: ICVERSION,
            sz_name: [0; 16],
            sz_description: [0; 128],
            sz_driver: [0; 128],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IcOpen {
    pub dw_size: u32,
    pub fcc_type: u32,
    pub fcc_handler: u32,
    pub dw_version: u32,
    pub dw_flags: u32,
    pub dw_error: isize,
    pub p_v1_reserved: *mut c_void,
    pub p_v2_reserved: *mut c_void,
    pub dn_dev_node: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IcCompress {
    pub dw_flags: u32,
    pub lpbi_output: *mut BitmapInfoHeader,
    pub lp_output: *mut c_void,
    pub lpbi_input: *mut BitmapInfoHeader,
    pub lp_input: *mut c_void,
    pub lpckid: *mut u32,
    pub lpdw_flags: *mut u32,
    pub l_frame_num: i32,
    pub dw_frame_size: u32,
    pub dw_quality: u32,
    pub lpbi_prev: *mut BitmapInfoHeader,
    pub lp_prev: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IcDecompress {
    pub dw_flags: u32,
    pub lpbi_input: *mut BitmapInfoHeader,
    pub lp_input: *mut c_void,
    pub lpbi_output: *mut BitmapInfoHeader,
    pub lp_output: *mut c_void,
    pub ckid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IcDrawBegin {
    pub dw_flags: u32,
    pub hpal: usize,
    pub hwnd: HWND,
    pub hdc: usize,
    pub x_dst: i32,
    pub y_dst: i32,
    pub dx_dst: i32,
    pub dy_dst: i32,
    pub lpbi: *mut BitmapInfoHeader,
    pub x_src: i32,
    pub y_src: i32,
    pub dx_src: i32,
    pub dy_src: i32,
    pub dw_rate: u32,
    pub dw_scale: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IcDraw {
    pub dw_flags: u32,
    pub lp_format: *mut c_void,
    pub lp_data: *mut c_void,
    pub cb_data: u32,
    pub l_time: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CompVars {
    pub cb_size: i32,
    pub dw_flags: u32,
    pub hic: usize,
    pub fcc_type: u32,
    pub fcc_handler: u32,
    pub lpbi_in: *mut u8,
    pub lpbi_out: *mut u8,
    pub lp_bits_out: *mut c_void,
    pub lp_bits_prev: *mut c_void,
    pub l_frame: i32,
    pub l_key: i32,
    pub l_data_rate: i32,
    pub l_q: i32,
    pub l_key_count: i32,
    pub lp_state: *mut c_void,
    pub cb_state: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawDibTimeStruct {
    pub time_count: i32,
    pub time_draw: i32,
    pub time_decompress: i32,
    pub time_dither: i32,
    pub time_stretch: i32,
    pub time_blt: i32,
    pub time_set_dibits: i32,
}
const _: () = assert!(std::mem::size_of::<DrawDibTimeStruct>() == 28);

fn dib_stride(width: i32, bpp: u16) -> usize {
    let w = width.unsigned_abs() as usize;
    let bits = w.saturating_mul(bpp as usize);
    ((bits + 31) / 32) * 4
}

fn dib_image_size(width: i32, height: i32, bpp: u16) -> u32 {
    dib_stride(width, bpp)
        .saturating_mul(height.unsigned_abs() as usize)
        .min(u32::MAX as usize) as u32
}

fn bmi_header_size(hdr: &BitmapInfoHeader) -> usize {
    let base = (hdr.bi_size as usize).max(40);
    if hdr.bi_compression == BI_BITFIELDS && base == 40 {
        40 + 12
    } else if hdr.bi_bit_count <= 8 {
        let colors = if hdr.bi_clr_used == 0 {
            1usize << hdr.bi_bit_count
        } else {
            hdr.bi_clr_used as usize
        };
        base + colors * 4
    } else {
        base
    }
}

// ---------------------------------------------------------------------------
// Built-in Software VCM Codecs (DIB passthrough, Microsoft RLE8, YUY2, UYVY)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltinCodec {
    Dib,
    Mrle,
    Yuy2,
    Uyvy,
}

impl BuiltinCodec {
    fn all() -> &'static [BuiltinCodec] {
        &[
            BuiltinCodec::Dib,
            BuiltinCodec::Mrle,
            BuiltinCodec::Yuy2,
            BuiltinCodec::Uyvy,
        ]
    }

    fn fcc_handler(self) -> u32 {
        match self {
            BuiltinCodec::Dib => FCC_DIB,
            BuiltinCodec::Mrle => FCC_MRLE,
            BuiltinCodec::Yuy2 => FCC_YUY2,
            BuiltinCodec::Uyvy => FCC_UYVY,
        }
    }

    fn fill_info(self, info: &mut IcInfo) {
        info.dw_size = std::mem::size_of::<IcInfo>() as u32;
        info.fcc_type = ICTYPE_VIDEO;
        info.fcc_handler = self.fcc_handler();
        info.dw_flags = VIDCF_QUALITY;
        info.dw_version = 0x0001_0000;
        info.dw_version_icm = ICVERSION;
        let (name, desc, drv) = match self {
            BuiltinCodec::Dib => ("DIB ", "Full Frames (Uncompressed)", "msvfw32.dll"),
            BuiltinCodec::Mrle => ("MS-RLE", "Microsoft RLE", "msrle32.dll"),
            BuiltinCodec::Yuy2 => ("YUY2", "YUY2 Video Codec", "msyuv.dll"),
            BuiltinCodec::Uyvy => ("UYVY", "UYVY Video Codec", "msyuv.dll"),
        };
        info.sz_name = encode_fixed_wide::<16>(name);
        info.sz_description = encode_fixed_wide::<128>(desc);
        info.sz_driver = encode_fixed_wide::<128>(drv);
    }

    fn accepts_input(self, bi: &BitmapInfoHeader) -> bool {
        match self {
            BuiltinCodec::Dib => bi.bi_compression == BI_RGB && matches!(bi.bi_bit_count, 8 | 16 | 24 | 32),
            BuiltinCodec::Mrle => matches!(bi.bi_compression, BI_RLE8 | BI_RGB) && bi.bi_bit_count == 8,
            BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => {
                bi.bi_bit_count == 16 && bi.bi_width & 1 == 0 && fourcc_eq_ci(bi.bi_compression, self.fcc_handler())
            }
        }
    }
}

fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn yuv_to_bgr(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = y as i32 - 16;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let r = clamp_u8((298 * c + 409 * e + 128) >> 8);
    let g = clamp_u8((298 * c - 100 * d - 208 * e + 128) >> 8);
    let b = clamp_u8((298 * c + 516 * d + 128) >> 8);
    (b, g, r)
}

/// Real Microsoft RLE8 decoder (`BI_RLE8` -> 8-bpp uncompressed DIB).
fn decode_rle8(src: &[u8], dst: &mut [u8], width: usize, height: usize) -> bool {
    let stride = (width + 3) & !3;
    if dst.len() < stride.saturating_mul(height) {
        return false;
    }
    dst[..stride * height].fill(0);
    let mut i = 0usize;
    let mut x = 0usize;
    let mut y = 0usize;
    while i + 1 < src.len() {
        let count = src[i] as usize;
        let val = src[i + 1];
        i += 2;
        if count > 0 {
            for _ in 0..count {
                if x < width && y < height {
                    dst[y * stride + x] = val;
                }
                x += 1;
            }
        } else {
            match val {
                0 => {
                    // End of line
                    x = 0;
                    y += 1;
                }
                1 => {
                    // End of bitmap
                    return true;
                }
                2 => {
                    // Delta
                    if i + 1 >= src.len() {
                        break;
                    }
                    x = x.saturating_add(src[i] as usize);
                    y = y.saturating_add(src[i + 1] as usize);
                    i += 2;
                }
                n => {
                    let abs_n = n as usize;
                    for _ in 0..abs_n {
                        if i >= src.len() {
                            return true;
                        }
                        if x < width && y < height {
                            dst[y * stride + x] = src[i];
                        }
                        x += 1;
                        i += 1;
                    }
                    if (abs_n & 1) == 1 && i < src.len() {
                        i += 1; // word-align padding byte
                    }
                }
            }
        }
    }
    true
}

/// Real Microsoft RLE8 encoder (8-bpp uncompressed DIB -> `BI_RLE8`).
fn encode_rle8(src: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = (width + 3) & !3;
    let mut out = Vec::with_capacity(width.saturating_mul(height) + height * 2 + 2);
    for y in 0..height {
        let row_start = y * stride;
        if row_start + width > src.len() {
            break;
        }
        let row = &src[row_start..row_start + width];
        let mut x = 0usize;
        while x < width {
            let val = row[x];
            let mut run = 1usize;
            while x + run < width && run < 255 && row[x + run] == val {
                run += 1;
            }
            out.push(run as u8);
            out.push(val);
            x += run;
        }
        out.push(0);
        out.push(0); // EOL
    }
    out.push(0);
    out.push(1); // EOB
    out
}

/// Decode one complete, independently coded AVI picture with the same
/// native VCM implementation as ICDecompress. Validate byte ranges before
/// crossing the raw-pointer ABI. No external driver runs under an AVI lock.
pub(super) fn decode_avi_frame(
    mut input: BitmapInfoHeader,
    src: &[u8],
    mut output: BitmapInfoHeader,
    dst: &mut [u8],
) -> bool {
    let Some(codec) = BuiltinCodec::all().iter().copied()
        .find(|c| *c != BuiltinCodec::Mrle && c.accepts_input(&input)) else {
        return false;
    };
    let fits = |header: &BitmapInfoHeader, len: usize| {
        header.bi_width > 0 && header.bi_height != 0
            && dib_stride(header.bi_width, header.bi_bit_count)
                .checked_mul(header.bi_height.unsigned_abs() as usize)
                .is_some_and(|size| size <= len)
    };
    if !fits(&input, src.len()) || !fits(&output, dst.len()) {
        return false;
    }
    let request = IcDecompress {
        dw_flags: 0,
        lpbi_input: &mut input,
        lp_input: src.as_ptr() as *mut c_void,
        lpbi_output: &mut output,
        lp_output: dst.as_mut_ptr().cast(),
        ckid: 0,
    };
    unsafe {
        builtin_handle_message(codec, ICM_DECOMPRESS_QUERY, request.lpbi_input as usize,
            request.lpbi_output as usize) == ICERR_OK
            && builtin_handle_message(codec, ICM_DECOMPRESS, (&request as *const IcDecompress) as usize,
                std::mem::size_of::<IcDecompress>()) == ICERR_OK
    }
}

unsafe fn builtin_handle_message(
    codec: BuiltinCodec,
    msg: u32,
    lparam1: usize,
    lparam2: usize,
) -> isize {
    match msg {
        DRV_LOAD | DRV_ENABLE | DRV_OPEN | DRV_CLOSE | DRV_DISABLE | DRV_FREE => 1,
        ICM_GETDEFAULTQUALITY => {
            if lparam1 != 0 {
                std::ptr::write_unaligned(lparam1 as *mut u32, 7500);
            }
            ICERR_OK
        }
        ICM_GETDEFAULTKEYFRAMERATE => {
            if lparam1 != 0 {
                std::ptr::write_unaligned(lparam1 as *mut u32, 15);
            }
            ICERR_OK
        }
        ICM_GETINFO => {
            let mut info = IcInfo::default();
            codec.fill_info(&mut info);
            let total = std::mem::size_of::<IcInfo>();
            if lparam1 != 0 && lparam2 > 0 {
                let copy_len = lparam2.min(total);
                std::ptr::copy_nonoverlapping(
                    &info as *const IcInfo as *const u8,
                    lparam1 as *mut u8,
                    copy_len,
                );
                copy_len as isize
            } else {
                total as isize
            }
        }
        ICM_DECOMPRESS_QUERY | ICM_DECOMPRESS_BEGIN => {
            if lparam1 == 0 {
                return ICERR_BADFORMAT;
            }
            let bi_in = std::ptr::read_unaligned(lparam1 as *const BitmapInfoHeader);
            if !codec.accepts_input(&bi_in) {
                return ICERR_BADFORMAT;
            }
            if lparam2 != 0 {
                let bi_out = std::ptr::read_unaligned(lparam2 as *const BitmapInfoHeader);
                if bi_out.bi_compression != BI_RGB {
                    return ICERR_BADFORMAT;
                }
                if bi_out.bi_width != bi_in.bi_width
                    || bi_out.bi_height.unsigned_abs() != bi_in.bi_height.unsigned_abs()
                {
                    return ICERR_BADFORMAT;
                }
                match codec {
                    BuiltinCodec::Mrle => {
                        if bi_out.bi_bit_count != 8 {
                            return ICERR_BADFORMAT;
                        }
                    }
                    BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => {
                        if bi_out.bi_bit_count != 24 && bi_out.bi_bit_count != 32 {
                            return ICERR_BADFORMAT;
                        }
                    }
                    BuiltinCodec::Dib => {
                        // DIB can copy like depths and convert BGR24/BGRA32.
                        // Advertising other pairs makes graph negotiation pick
                        // an output that ICM_DECOMPRESS cannot deliver.
                        if bi_out.bi_bit_count != bi_in.bi_bit_count
                            && !matches!((bi_in.bi_bit_count, bi_out.bi_bit_count), (24, 32) | (32, 24))
                        {
                            return ICERR_BADFORMAT;
                        }
                    }
                }
            }
            ICERR_OK
        }
        ICM_DECOMPRESS_GET_FORMAT => {
            if lparam1 == 0 {
                return ICERR_BADFORMAT;
            }
            let bi_in = std::ptr::read_unaligned(lparam1 as *const BitmapInfoHeader);
            if !codec.accepts_input(&bi_in) {
                return ICERR_BADFORMAT;
            }
            let out_bpp = match codec {
                BuiltinCodec::Mrle => 8,
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => 24,
                BuiltinCodec::Dib => bi_in.bi_bit_count,
            };
            let hdr_sz = if out_bpp <= 8 {
                40 + 256 * 4
            } else {
                std::mem::size_of::<BitmapInfoHeader>()
            };
            if lparam2 == 0 {
                return hdr_sz as isize;
            }
            let mut out = bi_in;
            out.bi_size = 40;
            out.bi_compression = BI_RGB;
            out.bi_bit_count = out_bpp;
            out.bi_size_image = dib_image_size(out.bi_width, out.bi_height, out_bpp);
            std::ptr::write_unaligned(lparam2 as *mut BitmapInfoHeader, out);
            ICERR_OK
        }
        ICM_DECOMPRESS => {
            if lparam1 == 0 {
                return ICERR_BADPARAM;
            }
            let icd = std::ptr::read_unaligned(lparam1 as *const IcDecompress);
            if icd.lpbi_input.is_null()
                || icd.lp_input.is_null()
                || icd.lpbi_output.is_null()
                || icd.lp_output.is_null()
            {
                return ICERR_BADPARAM;
            }
            let bi_in = std::ptr::read_unaligned(icd.lpbi_input);
            let bi_out = std::ptr::read_unaligned(icd.lpbi_output);
            let w = bi_in.bi_width.unsigned_abs() as usize;
            let h = bi_in.bi_height.unsigned_abs() as usize;
            let out_w = bi_out.bi_width.unsigned_abs() as usize;
            let out_h = bi_out.bi_height.unsigned_abs() as usize;
            if w == 0 || h == 0 || out_w != w || out_h != h {
                return ICERR_BADFORMAT;
            }
            match codec {
                BuiltinCodec::Dib => {
                    let src_stride = dib_stride(bi_in.bi_width, bi_in.bi_bit_count);
                    let dst_stride = dib_stride(bi_out.bi_width, bi_out.bi_bit_count);
                    let src = std::slice::from_raw_parts(
                        icd.lp_input as *const u8,
                        src_stride.saturating_mul(h),
                    );
                    let dst = std::slice::from_raw_parts_mut(
                        icd.lp_output as *mut u8,
                        dst_stride.saturating_mul(h),
                    );
                    let flip = (bi_in.bi_height < 0) != (bi_out.bi_height < 0);
                    if bi_in.bi_bit_count == bi_out.bi_bit_count {
                        for row in 0..h {
                            let dst_row = if flip { h - 1 - row } else { row };
                            let s0 = row * src_stride;
                            let d0 = dst_row * dst_stride;
                            let n = src_stride.min(dst_stride);
                            dst[d0..d0 + n].copy_from_slice(&src[s0..s0 + n]);
                        }
                        ICERR_OK
                    } else if bi_in.bi_bit_count == 24 && bi_out.bi_bit_count == 32 {
                        for row in 0..h {
                            let dst_row = if flip { h - 1 - row } else { row };
                            for x in 0..w {
                                let si = row * src_stride + x * 3;
                                let di = dst_row * dst_stride + x * 4;
                                dst[di] = src[si];
                                dst[di + 1] = src[si + 1];
                                dst[di + 2] = src[si + 2];
                                dst[di + 3] = 255;
                            }
                        }
                        ICERR_OK
                    } else if bi_in.bi_bit_count == 32 && bi_out.bi_bit_count == 24 {
                        for row in 0..h {
                            let dst_row = if flip { h - 1 - row } else { row };
                            for x in 0..w {
                                let si = row * src_stride + x * 4;
                                let di = dst_row * dst_stride + x * 3;
                                dst[di] = src[si];
                                dst[di + 1] = src[si + 1];
                                dst[di + 2] = src[si + 2];
                            }
                        }
                        ICERR_OK
                    } else {
                        ICERR_BADFORMAT
                    }
                }
                BuiltinCodec::Mrle => {
                    let src_len = if bi_in.bi_size_image > 0 {
                        bi_in.bi_size_image as usize
                    } else {
                        dib_image_size(bi_in.bi_width, bi_in.bi_height, 8) as usize
                    };
                    let src = std::slice::from_raw_parts(icd.lp_input as *const u8, src_len);
                    let dst_len = dib_image_size(bi_out.bi_width, bi_out.bi_height, 8) as usize;
                    let dst = std::slice::from_raw_parts_mut(icd.lp_output as *mut u8, dst_len);
                    if bi_in.bi_compression == BI_RLE8 {
                        if decode_rle8(src, dst, w, h) {
                            ICERR_OK
                        } else {
                            ICERR_BADFORMAT
                        }
                    } else {
                        let copy = src.len().min(dst.len());
                        dst[..copy].copy_from_slice(&src[..copy]);
                        ICERR_OK
                    }
                }
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => {
                    let src_stride = w.saturating_mul(2);
                    let dst_stride = dib_stride(bi_out.bi_width, bi_out.bi_bit_count);
                    let src = std::slice::from_raw_parts(
                        icd.lp_input as *const u8,
                        src_stride.saturating_mul(h),
                    );
                    let dst = std::slice::from_raw_parts_mut(
                        icd.lp_output as *mut u8,
                        dst_stride.saturating_mul(h),
                    );
                    let bpp_bytes = (bi_out.bi_bit_count / 8) as usize;
                    if bpp_bytes != 3 && bpp_bytes != 4 {
                        return ICERR_BADFORMAT;
                    }
                    let flip = bi_out.bi_height > 0; // YUV is top-down; positive DIB is bottom-up
                    for row in 0..h {
                        let dst_row = if flip { h - 1 - row } else { row };
                        let mut x = 0usize;
                        while x + 1 < w {
                            let si = row * src_stride + x * 2;
                            let (y0, u, y1, v) = if codec == BuiltinCodec::Yuy2 {
                                (src[si], src[si + 1], src[si + 2], src[si + 3])
                            } else {
                                (src[si + 1], src[si], src[si + 3], src[si + 2])
                            };
                            let (b0, g0, r0) = yuv_to_bgr(y0, u, v);
                            let (b1, g1, r1) = yuv_to_bgr(y1, u, v);
                            let d0 = dst_row * dst_stride + x * bpp_bytes;
                            dst[d0] = b0;
                            dst[d0 + 1] = g0;
                            dst[d0 + 2] = r0;
                            if bpp_bytes == 4 {
                                dst[d0 + 3] = 255;
                            }
                            let d1 = dst_row * dst_stride + (x + 1) * bpp_bytes;
                            dst[d1] = b1;
                            dst[d1 + 1] = g1;
                            dst[d1 + 2] = r1;
                            if bpp_bytes == 4 {
                                dst[d1 + 3] = 255;
                            }
                            x += 2;
                        }
                    }
                    ICERR_OK
                }
            }
        }
        ICM_DECOMPRESS_END => ICERR_OK,
        ICM_COMPRESS_QUERY | ICM_COMPRESS_BEGIN => {
            if lparam1 == 0 {
                return ICERR_BADFORMAT;
            }
            let bi_in = std::ptr::read_unaligned(lparam1 as *const BitmapInfoHeader);
            if bi_in.bi_compression != BI_RGB {
                return ICERR_BADFORMAT;
            }
            match codec {
                BuiltinCodec::Dib => ICERR_OK,
                BuiltinCodec::Mrle => {
                    if bi_in.bi_bit_count == 8 {
                        ICERR_OK
                    } else {
                        ICERR_BADFORMAT
                    }
                }
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => ICERR_UNSUPPORTED,
            }
        }
        ICM_COMPRESS_GET_FORMAT => {
            if lparam1 == 0 {
                return ICERR_BADFORMAT;
            }
            let bi_in = std::ptr::read_unaligned(lparam1 as *const BitmapInfoHeader);
            let hdr_sz = bmi_header_size(&bi_in);
            if lparam2 == 0 {
                return hdr_sz as isize;
            }
            let mut out = bi_in;
            match codec {
                BuiltinCodec::Dib => {
                    out.bi_compression = BI_RGB;
                    out.bi_size_image = dib_image_size(out.bi_width, out.bi_height, out.bi_bit_count);
                }
                BuiltinCodec::Mrle => {
                    out.bi_compression = BI_RLE8;
                    out.bi_bit_count = 8;
                    out.bi_size_image =
                        dib_image_size(out.bi_width, out.bi_height, 8).saturating_mul(2) + 64;
                }
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => return ICERR_UNSUPPORTED,
            }
            std::ptr::write_unaligned(lparam2 as *mut BitmapInfoHeader, out);
            ICERR_OK
        }
        ICM_COMPRESS_GET_SIZE => {
            if lparam1 == 0 {
                return 0;
            }
            let bi_in = std::ptr::read_unaligned(lparam1 as *const BitmapInfoHeader);
            let raw = dib_image_size(bi_in.bi_width, bi_in.bi_height, bi_in.bi_bit_count);
            match codec {
                BuiltinCodec::Dib => raw as isize,
                BuiltinCodec::Mrle => (raw.saturating_mul(2).saturating_add(256)) as isize,
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => 0,
            }
        }
        ICM_COMPRESS => {
            if lparam1 == 0 {
                return ICERR_BADPARAM;
            }
            let icc = std::ptr::read_unaligned(lparam1 as *const IcCompress);
            if icc.lpbi_input.is_null()
                || icc.lp_input.is_null()
                || icc.lpbi_output.is_null()
                || icc.lp_output.is_null()
            {
                return ICERR_BADPARAM;
            }
            let bi_in = std::ptr::read_unaligned(icc.lpbi_input);
            let mut bi_out = std::ptr::read_unaligned(icc.lpbi_output);
            let w = bi_in.bi_width.unsigned_abs() as usize;
            let h = bi_in.bi_height.unsigned_abs() as usize;
            let raw_len = dib_image_size(bi_in.bi_width, bi_in.bi_height, bi_in.bi_bit_count) as usize;
            match codec {
                BuiltinCodec::Dib => {
                    std::ptr::copy_nonoverlapping(
                        icc.lp_input as *const u8,
                        icc.lp_output as *mut u8,
                        raw_len,
                    );
                    bi_out.bi_size_image = raw_len as u32;
                    std::ptr::write_unaligned(icc.lpbi_output, bi_out);
                    if !icc.lpdw_flags.is_null() {
                        std::ptr::write_unaligned(icc.lpdw_flags, AVIIF_KEYFRAME);
                    }
                    ICERR_OK
                }
                BuiltinCodec::Mrle => {
                    let src = std::slice::from_raw_parts(icc.lp_input as *const u8, raw_len);
                    let encoded = encode_rle8(src, w, h);
                    std::ptr::copy_nonoverlapping(
                        encoded.as_ptr(),
                        icc.lp_output as *mut u8,
                        encoded.len(),
                    );
                    bi_out.bi_compression = BI_RLE8;
                    bi_out.bi_size_image = encoded.len() as u32;
                    std::ptr::write_unaligned(icc.lpbi_output, bi_out);
                    if !icc.lpdw_flags.is_null() {
                        std::ptr::write_unaligned(icc.lpdw_flags, AVIIF_KEYFRAME);
                    }
                    ICERR_OK
                }
                BuiltinCodec::Yuy2 | BuiltinCodec::Uyvy => ICERR_UNSUPPORTED,
            }
        }
        ICM_COMPRESS_END | ICM_COMPRESS_FRAMES_INFO => ICERR_OK,
        ICM_DRAW_QUERY | ICM_DRAW_BEGIN | ICM_DRAW | ICM_DRAW_START | ICM_DRAW_STOP | ICM_DRAW_END => {
            ICERR_UNSUPPORTED
        }
        ICM_CONFIGURE | ICM_ABOUT => ICERR_UNSUPPORTED,
        _ => ICERR_UNSUPPORTED,
    }
}

// ---------------------------------------------------------------------------
// VCM Handle & Driver Registry
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DriverDispatch {
    Builtin(BuiltinCodec),
    Guest(usize),
}

struct RegisteredDriver {
    fcc_type: u32,
    fcc_handler: u32,
    dispatch: DriverDispatch,
    driver_name: String,
}

#[derive(Clone, Copy)]
struct HicEntry {
    fcc_type: u32,
    fcc_handler: u32,
    driver_id: usize,
    dispatch: DriverDispatch,
}

static NEXT_HIC: AtomicUsize = AtomicUsize::new(0x4943_0001);
static REG_DRIVERS: LazyLock<Mutex<Vec<RegisteredDriver>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static HIC_TABLE: LazyLock<Mutex<HashMap<usize, HicEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn dispatch_driver_msg(
    dispatch: DriverDispatch,
    driver_id: usize,
    hic: usize,
    msg: u32,
    lparam1: usize,
    lparam2: usize,
) -> isize {
    match dispatch {
        DriverDispatch::Builtin(codec) => builtin_handle_message(codec, msg, lparam1, lparam2),
        DriverDispatch::Guest(proc_va) => {
            if proc_va == 0 {
                return ICERR_BADHANDLE;
            }
            crate::call_guest8(
                proc_va,
                driver_id as u64,
                hic as u64,
                msg as u64,
                lparam1 as u64,
                lparam2 as u64,
                0,
                0,
                0,
            ) as isize
        }
    }
}

// ---------------------------------------------------------------------------
// Exported VCM Functions (msvfw32.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn VideoForWindowsVersion() -> u32 {
    0x0400_03B6 // 4.950 (Win95/NT VFW standard)
}

pub unsafe extern "win64" fn ICInfo(
    fcc_type: u32,
    fcc_handler: u32,
    lpicinfo: *mut IcInfo,
) -> BOOL {
    if lpicinfo.is_null() {
        return FALSE;
    }
    let mut info = IcInfo::default();
    let mut index_count = 0u32;

    // 1. Check dynamically installed drivers first.
    let installed: Vec<(u32, u32, DriverDispatch, String)> = REG_DRIVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|d| (d.fcc_type, d.fcc_handler, d.dispatch, d.driver_name.clone()))
        .collect();

    for (dt, dh, disp, dname) in installed {
        if fcc_type != 0 && !fourcc_eq_ci(fcc_type, dt) {
            continue;
        }
        let matched = fourcc_eq_ci(fcc_handler, dh) || fcc_handler == index_count;
        index_count += 1;
        if !matched {
            continue;
        }
        info.fcc_type = dt;
        info.fcc_handler = dh;
        if !dname.is_empty() {
            info.sz_driver = encode_fixed_wide::<128>(&dname);
        }
        if let DriverDispatch::Guest(_) = disp {
            let sz = dispatch_driver_msg(
                disp,
                0,
                0,
                ICM_GETINFO,
                (&mut info as *mut IcInfo) as usize,
                std::mem::size_of::<IcInfo>(),
            );
            if sz > 0 {
                std::ptr::write_unaligned(lpicinfo, info);
                return TRUE;
            }
        }
        std::ptr::write_unaligned(lpicinfo, info);
        return TRUE;
    }

    // 2. Check built-in software codecs.
    for &codec in BuiltinCodec::all() {
        if fcc_type != 0 && !fourcc_eq_ci(fcc_type, ICTYPE_VIDEO) {
            continue;
        }
        let dh = codec.fcc_handler();
        let matched = fourcc_eq_ci(fcc_handler, dh) || fcc_handler == index_count;
        index_count += 1;
        if !matched {
            continue;
        }
        codec.fill_info(&mut info);
        std::ptr::write_unaligned(lpicinfo, info);
        return TRUE;
    }

    info.fcc_type = fcc_type;
    info.fcc_handler = fcc_handler;
    std::ptr::write_unaligned(lpicinfo, info);
    FALSE
}

pub unsafe extern "win64" fn ICInstall(
    fcc_type: u32,
    fcc_handler: u32,
    lparam: isize,
    _sz_desc: LPCSTR,
    w_flags: u32,
) -> BOOL {
    let mut drivers = REG_DRIVERS.lock().unwrap_or_else(|e| e.into_inner());
    if drivers
        .iter()
        .any(|d| fourcc_eq_ci(d.fcc_type, fcc_type) && fourcc_eq_ci(d.fcc_handler, fcc_handler))
    {
        return FALSE;
    }
    match w_flags {
        ICINSTALL_FUNCTION => {
            if lparam == 0 {
                return FALSE;
            }
            drivers.push(RegisteredDriver {
                fcc_type,
                fcc_handler,
                dispatch: DriverDispatch::Guest(lparam as usize),
                driver_name: String::new(),
            });
            TRUE
        }
        ICINSTALL_DRIVER | ICINSTALL_DRIVERW => {
            if lparam == 0 {
                return FALSE;
            }
            let name = if w_flags == ICINSTALL_DRIVERW {
                from_wide(lparam as LPCWSTR)
            } else {
                from_ansi(lparam as LPCSTR)
            };
            drivers.push(RegisteredDriver {
                fcc_type,
                fcc_handler,
                dispatch: DriverDispatch::Builtin(BuiltinCodec::Dib),
                driver_name: name,
            });
            TRUE
        }
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn ICRemove(
    fcc_type: u32,
    fcc_handler: u32,
    _w_flags: u32,
) -> BOOL {
    let mut drivers = REG_DRIVERS.lock().unwrap_or_else(|e| e.into_inner());
    let before = drivers.len();
    drivers.retain(|d| !(fourcc_eq_ci(d.fcc_type, fcc_type) && fourcc_eq_ci(d.fcc_handler, fcc_handler)));
    if drivers.len() != before { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn ICOpenFunction(
    fcc_type: u32,
    fcc_handler: u32,
    w_mode: u32,
    lpfn_handler: usize,
) -> usize {
    if lpfn_handler == 0 {
        return 0;
    }
    open_with_dispatch(fcc_type, fcc_handler, w_mode, DriverDispatch::Guest(lpfn_handler))
}

unsafe fn open_with_dispatch(
    fcc_type: u32,
    fcc_handler: u32,
    w_mode: u32,
    dispatch: DriverDispatch,
) -> usize {
    let mut icopen = IcOpen {
        dw_size: std::mem::size_of::<IcOpen>() as u32,
        fcc_type,
        fcc_handler,
        dw_version: ICVERSION,
        dw_flags: w_mode,
        dw_error: 0,
        p_v1_reserved: std::ptr::null_mut(),
        p_v2_reserved: std::ptr::null_mut(),
        dn_dev_node: 0,
    };
    let hic = NEXT_HIC.fetch_add(1, Ordering::Relaxed);
    let _ = dispatch_driver_msg(dispatch, 0, hic, DRV_LOAD, 0, 0);
    let _ = dispatch_driver_msg(dispatch, 0, hic, DRV_ENABLE, 0, 0);
    let drv_id = dispatch_driver_msg(
        dispatch,
        0,
        hic,
        DRV_OPEN,
        0,
        (&mut icopen as *mut IcOpen) as usize,
    );
    if drv_id == 0 {
        let _ = dispatch_driver_msg(dispatch, 0, hic, DRV_DISABLE, 0, 0);
        let _ = dispatch_driver_msg(dispatch, 0, hic, DRV_FREE, 0, 0);
        return 0;
    }
    HIC_TABLE.lock().unwrap_or_else(|e| e.into_inner()).insert(
        hic,
        HicEntry {
            fcc_type,
            fcc_handler,
            driver_id: drv_id as usize,
            dispatch,
        },
    );
    hic
}

pub unsafe extern "win64" fn ICOpen(fcc_type: u32, fcc_handler: u32, w_mode: u32) -> usize {
    if fcc_handler == 0 {
        let mut info = IcInfo::default();
        let mut idx = 0u32;
        while ICInfo(fcc_type, idx, &mut info) != 0 {
            idx += 1;
            if info.fcc_handler == 0 {
                continue;
            }
            let h = ICOpen(info.fcc_type, info.fcc_handler, w_mode);
            if h != 0 {
                return h;
            }
        }
        return 0;
    }

    // 1. Registered drivers
    let reg_match = {
        let drivers = REG_DRIVERS.lock().unwrap_or_else(|e| e.into_inner());
        drivers
            .iter()
            .find(|d| {
                (fcc_type == 0 || fourcc_eq_ci(d.fcc_type, fcc_type))
                    && fourcc_eq_ci(d.fcc_handler, fcc_handler)
            })
            .map(|d| (d.fcc_type, d.fcc_handler, d.dispatch))
    };
    if let Some((dt, dh, disp)) = reg_match {
        return open_with_dispatch(dt, dh, w_mode, disp);
    }

    // 2. Built-in software codecs
    if fcc_type == 0 || fourcc_eq_ci(fcc_type, ICTYPE_VIDEO) {
        for &codec in BuiltinCodec::all() {
            if fourcc_eq_ci(codec.fcc_handler(), fcc_handler) {
                return open_with_dispatch(
                    ICTYPE_VIDEO,
                    codec.fcc_handler(),
                    w_mode,
                    DriverDispatch::Builtin(codec),
                );
            }
        }
    }
    0
}

pub unsafe extern "win64" fn ICClose(hic: usize) -> isize {
    let entry = HIC_TABLE.lock().unwrap_or_else(|e| e.into_inner()).remove(&hic);
    let Some(e) = entry else {
        return ICERR_BADHANDLE;
    };
    let _ = dispatch_driver_msg(e.dispatch, e.driver_id, hic, DRV_CLOSE, 0, 0);
    let _ = dispatch_driver_msg(e.dispatch, 0, hic, DRV_DISABLE, 0, 0);
    let _ = dispatch_driver_msg(e.dispatch, 0, hic, DRV_FREE, 0, 0);
    ICERR_OK
}

pub unsafe extern "win64" fn ICSendMessage(
    hic: usize,
    msg: u32,
    dw1: usize,
    dw2: usize,
) -> isize {
    let entry = HIC_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hic)
        .copied();
    let Some(e) = entry else {
        return ICERR_BADHANDLE;
    };
    dispatch_driver_msg(e.dispatch, e.driver_id, hic, msg, dw1, dw2)
}

pub unsafe extern "win64" fn ICGetInfo(hic: usize, picinfo: *mut IcInfo, cb: u32) -> isize {
    if picinfo.is_null() {
        return 0;
    }
    let entry = HIC_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hic)
        .copied();
    let Some(e) = entry else {
        return 0;
    };
    let mut info = IcInfo::default();
    let ret = dispatch_driver_msg(
        e.dispatch,
        e.driver_id,
        hic,
        ICM_GETINFO,
        (&mut info as *mut IcInfo) as usize,
        std::mem::size_of::<IcInfo>(),
    );
    if info.fcc_type == 0 {
        info.fcc_type = e.fcc_type;
    }
    if info.fcc_handler == 0 {
        info.fcc_handler = e.fcc_handler;
    }
    let copy_len = (cb as usize).min(std::mem::size_of::<IcInfo>());
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(
            &info as *const IcInfo as *const u8,
            picinfo as *mut u8,
            copy_len,
        );
    }
    if ret > 0 { ret.min(copy_len as isize) } else { 0 }
}

pub unsafe extern "win64" fn ICLocate(
    fcc_type: u32,
    fcc_handler: u32,
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
    w_flags: u16,
) -> usize {
    let query_msg = match w_flags as u32 {
        ICMODE_FASTCOMPRESS | ICMODE_COMPRESS => ICM_COMPRESS_QUERY,
        ICMODE_FASTDECOMPRESS | ICMODE_DECOMPRESS => ICM_DECOMPRESS_QUERY,
        ICMODE_DRAW => ICM_DRAW_QUERY,
        _ => return 0,
    };

    if fcc_handler != 0 {
        let hic = ICOpen(fcc_type, fcc_handler, w_flags as u32);
        if hic != 0 {
            if ICSendMessage(hic, query_msg, lpbi_in as usize, lpbi_out as usize) == ICERR_OK {
                return hic;
            }
            ICClose(hic);
        }
    }

    // Try biCompression as handler for decompression.
    if !lpbi_in.is_null() && matches!(w_flags as u32, ICMODE_DECOMPRESS | ICMODE_FASTDECOMPRESS) {
        let comp = std::ptr::read_unaligned(lpbi_in).bi_compression;
        let candidate = match comp {
            BI_RGB => FCC_DIB,
            BI_RLE8 => FCC_MRLE,
            other => other,
        };
        if candidate != 0 && candidate != fcc_handler {
            let hic = ICOpen(fcc_type, candidate, w_flags as u32);
            if hic != 0 {
                if ICSendMessage(hic, query_msg, lpbi_in as usize, lpbi_out as usize) == ICERR_OK {
                    return hic;
                }
                ICClose(hic);
            }
        }
    }

    // Enumerate all codecs matching fcc_type.
    let mut idx = 0u32;
    let mut info = IcInfo::default();
    while ICInfo(fcc_type, idx, &mut info) != 0 {
        idx += 1;
        let hic = ICOpen(info.fcc_type, info.fcc_handler, w_flags as u32);
        if hic != 0 {
            if ICSendMessage(hic, query_msg, lpbi_in as usize, lpbi_out as usize) == ICERR_OK {
                return hic;
            }
            ICClose(hic);
        }
    }
    0
}

pub unsafe extern "win64" fn ICGetDisplayFormat(
    hic: usize,
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *mut BitmapInfoHeader,
    bit_depth: i32,
    dx: i32,
    dy: i32,
) -> usize {
    if lpbi_in.is_null() || lpbi_out.is_null() {
        return 0;
    }
    let bi_in = std::ptr::read_unaligned(lpbi_in);
    let owned = hic == 0;
    let tmphic = if owned {
        ICLocate(ICTYPE_VIDEO, 0, lpbi_in, std::ptr::null(), ICMODE_DECOMPRESS as u16)
    } else {
        hic
    };
    if tmphic == 0 {
        return 0;
    }
    let width = if dx > 0 { dx } else { bi_in.bi_width };
    let height = if dy > 0 { dy } else { bi_in.bi_height };
    let depth = if bit_depth > 0 { bit_depth as u16 } else { 32 };

    let mut out = BitmapInfoHeader {
        bi_size: 40,
        bi_width: width,
        bi_height: height,
        bi_planes: 1,
        bi_bit_count: depth,
        bi_compression: BI_RGB,
        bi_size_image: dib_image_size(width, height, depth),
        ..Default::default()
    };

    for &try_bpp in &[depth, 24, 32, 16, 8] {
        out.bi_bit_count = try_bpp;
        out.bi_size_image = dib_image_size(width, height, try_bpp);
        if ICSendMessage(
            tmphic,
            ICM_DECOMPRESS_QUERY,
            lpbi_in as usize,
            (&out as *const BitmapInfoHeader) as usize,
        ) == ICERR_OK
        {
            std::ptr::write_unaligned(lpbi_out, out);
            return tmphic;
        }
    }
    if ICSendMessage(
        tmphic,
        ICM_DECOMPRESS_GET_FORMAT,
        lpbi_in as usize,
        lpbi_out as usize,
    ) == ICERR_OK
    {
        return tmphic;
    }
    if owned {
        ICClose(tmphic);
    }
    0
}

pub unsafe extern "win64" fn ICCompress(
    hic: usize,
    dw_flags: u32,
    lpbi_output: *mut BitmapInfoHeader,
    lp_data: *mut c_void,
    lpbi_input: *mut BitmapInfoHeader,
    lp_bits: *mut c_void,
    lpckid: *mut u32,
    lpdw_flags: *mut u32,
    l_frame_num: i32,
    dw_frame_size: u32,
    dw_quality: u32,
    lpbi_prev: *mut BitmapInfoHeader,
    lp_prev: *mut c_void,
) -> u32 {
    let icc = IcCompress {
        dw_flags,
        lpbi_output,
        lp_output: lp_data,
        lpbi_input,
        lp_input: lp_bits,
        lpckid,
        lpdw_flags,
        l_frame_num,
        dw_frame_size,
        dw_quality,
        lpbi_prev,
        lp_prev,
    };
    ICSendMessage(
        hic,
        ICM_COMPRESS,
        (&icc as *const IcCompress) as usize,
        std::mem::size_of::<IcCompress>(),
    ) as u32
}

pub unsafe extern "win64" fn ICDecompress(
    hic: usize,
    dw_flags: u32,
    lpbi_format: *mut BitmapInfoHeader,
    lp_data: *mut c_void,
    lpbi: *mut BitmapInfoHeader,
    lp_bits: *mut c_void,
) -> u32 {
    let icd = IcDecompress {
        dw_flags,
        lpbi_input: lpbi_format,
        lp_input: lp_data,
        lpbi_output: lpbi,
        lp_output: lp_bits,
        ckid: 0,
    };
    ICSendMessage(
        hic,
        ICM_DECOMPRESS,
        (&icd as *const IcDecompress) as usize,
        std::mem::size_of::<IcDecompress>(),
    ) as u32
}

pub unsafe extern "win64" fn ICDrawBegin(
    hic: usize,
    dw_flags: u32,
    hpal: usize,
    hwnd: HWND,
    hdc: usize,
    x_dst: i32,
    y_dst: i32,
    dx_dst: i32,
    dy_dst: i32,
    lpbi: *mut BitmapInfoHeader,
    x_src: i32,
    y_src: i32,
    dx_src: i32,
    dy_src: i32,
    dw_rate: u32,
    dw_scale: u32,
) -> u32 {
    let icdb = IcDrawBegin {
        dw_flags,
        hpal,
        hwnd,
        hdc,
        x_dst,
        y_dst,
        dx_dst,
        dy_dst,
        lpbi,
        x_src,
        y_src,
        dx_src,
        dy_src,
        dw_rate,
        dw_scale,
    };
    ICSendMessage(
        hic,
        ICM_DRAW_BEGIN,
        (&icdb as *const IcDrawBegin) as usize,
        std::mem::size_of::<IcDrawBegin>(),
    ) as u32
}

pub unsafe extern "win64" fn ICDraw(
    hic: usize,
    dw_flags: u32,
    lp_format: *mut c_void,
    lp_data: *mut c_void,
    cb_data: u32,
    l_time: i32,
) -> u32 {
    let icd = IcDraw {
        dw_flags,
        lp_format,
        lp_data,
        cb_data,
        l_time,
    };
    ICSendMessage(
        hic,
        ICM_DRAW,
        (&icd as *const IcDraw) as usize,
        std::mem::size_of::<IcDraw>(),
    ) as u32
}

pub unsafe extern "win64" fn ICSeqCompressFrameStart(
    pc: *mut CompVars,
    lpbi_in: *const u8,
) -> BOOL {
    if pc.is_null() || lpbi_in.is_null() {
        return FALSE;
    }
    let mut cv = std::ptr::read_unaligned(pc);
    if cv.hic == 0 {
        return FALSE;
    }
    let bi_in = std::ptr::read_unaligned(lpbi_in as *const BitmapInfoHeader);
    let in_hdr_sz = bmi_header_size(&bi_in);
    let in_copy = GlobalAlloc(GMEM_ZEROINIT, in_hdr_sz) as *mut u8;
    if in_copy.is_null() {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(lpbi_in, in_copy, in_hdr_sz);
    cv.lpbi_in = in_copy;

    let out_hdr_sz = ICSendMessage(cv.hic, ICM_COMPRESS_GET_FORMAT, lpbi_in as usize, 0);
    if out_hdr_sz < 40 {
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }
    let out_hdr = GlobalAlloc(GMEM_ZEROINIT, out_hdr_sz as usize) as *mut u8;
    if out_hdr.is_null() {
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }
    if ICSendMessage(
        cv.hic,
        ICM_COMPRESS_GET_FORMAT,
        lpbi_in as usize,
        out_hdr as usize,
    ) != ICERR_OK
    {
        GlobalFree(out_hdr as *mut c_void);
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }
    cv.lpbi_out = out_hdr;

    let max_out = ICSendMessage(
        cv.hic,
        ICM_COMPRESS_GET_SIZE,
        cv.lpbi_in as usize,
        cv.lpbi_out as usize,
    )
    .max(64) as usize;
    let bits_out = GlobalAlloc(GMEM_ZEROINIT, max_out);
    if bits_out.is_null() {
        GlobalFree(out_hdr as *mut c_void);
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }
    cv.lp_bits_out = bits_out;
    cv.lp_bits_prev = std::ptr::null_mut();

    if ICSendMessage(
        cv.hic,
        ICM_COMPRESS_BEGIN,
        cv.lpbi_in as usize,
        cv.lpbi_out as usize,
    ) != ICERR_OK
    {
        GlobalFree(bits_out);
        GlobalFree(out_hdr as *mut c_void);
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }

    let state = GlobalAlloc(GMEM_ZEROINIT, std::mem::size_of::<IcCompress>()) as *mut IcCompress;
    if state.is_null() {
        let _ = ICSendMessage(cv.hic, ICM_COMPRESS_END, 0, 0);
        GlobalFree(bits_out);
        GlobalFree(out_hdr as *mut c_void);
        GlobalFree(in_copy as *mut c_void);
        return FALSE;
    }
    let icc = IcCompress {
        dw_flags: 0,
        lpbi_output: cv.lpbi_out as *mut BitmapInfoHeader,
        lp_output: cv.lp_bits_out,
        lpbi_input: cv.lpbi_in as *mut BitmapInfoHeader,
        lp_input: std::ptr::null_mut(),
        lpckid: std::ptr::null_mut(),
        lpdw_flags: std::ptr::null_mut(),
        l_frame_num: 0,
        dw_frame_size: max_out as u32,
        dw_quality: cv.l_q as u32,
        lpbi_prev: std::ptr::null_mut(),
        lp_prev: std::ptr::null_mut(),
    };
    std::ptr::write_unaligned(state, icc);
    cv.lp_state = state as *mut c_void;
    cv.cb_state = std::mem::size_of::<IcCompress>() as i32;
    cv.l_frame = 0;
    cv.l_key_count = 0;
    std::ptr::write_unaligned(pc, cv);
    TRUE
}

pub unsafe extern "win64" fn ICSeqCompressFrame(
    pc: *mut CompVars,
    _ui_flags: u32,
    lp_bits: *mut c_void,
    pf_key: *mut BOOL,
    pl_size: *mut i32,
) -> *mut c_void {
    if pc.is_null() || lp_bits.is_null() {
        return std::ptr::null_mut();
    }
    let mut cv = std::ptr::read_unaligned(pc);
    if cv.lp_state.is_null() || cv.cb_state != std::mem::size_of::<IcCompress>() as i32 {
        return std::ptr::null_mut();
    }
    let state_ptr = cv.lp_state as *mut IcCompress;
    let mut icc = std::ptr::read_unaligned(state_ptr);
    let mut out_flags = 0u32;

    if cv.l_key_count == 0 {
        icc.dw_flags = ICCOMPRESS_KEYFRAME;
        cv.l_key_count = 1;
    } else {
        cv.l_key_count += 1;
        if cv.l_key > 0 && cv.l_key_count >= cv.l_key {
            cv.l_key_count = 0;
        }
        icc.dw_flags = 0;
    }

    icc.lp_input = lp_bits;
    icc.lp_output = cv.lp_bits_out;
    icc.l_frame_num = cv.l_frame;
    cv.l_frame += 1;
    icc.lpdw_flags = &mut out_flags;
    std::ptr::write_unaligned(state_ptr, icc);

    let ret = ICSendMessage(
        cv.hic,
        ICM_COMPRESS,
        state_ptr as usize,
        std::mem::size_of::<IcCompress>(),
    );
    std::ptr::write_unaligned(pc, cv);
    if ret != ICERR_OK {
        return std::ptr::null_mut();
    }
    if !pf_key.is_null() {
        std::ptr::write_unaligned(pf_key, if (out_flags & AVIIF_KEYFRAME) != 0 { TRUE } else { FALSE });
    }
    if !pl_size.is_null() && !cv.lpbi_out.is_null() {
        let out_bi = std::ptr::read_unaligned(cv.lpbi_out as *const BitmapInfoHeader);
        std::ptr::write_unaligned(pl_size, out_bi.bi_size_image as i32);
    }
    cv.lp_bits_out
}

pub unsafe extern "win64" fn ICSeqCompressFrameEnd(pc: *mut CompVars) {
    if pc.is_null() {
        return;
    }
    let mut cv = std::ptr::read_unaligned(pc);
    if cv.hic != 0 {
        let _ = ICSendMessage(cv.hic, ICM_COMPRESS_END, 0, 0);
    }
    if !cv.lp_bits_out.is_null() {
        GlobalFree(cv.lp_bits_out);
        cv.lp_bits_out = std::ptr::null_mut();
    }
    if !cv.lp_bits_prev.is_null() {
        GlobalFree(cv.lp_bits_prev);
        cv.lp_bits_prev = std::ptr::null_mut();
    }
    if !cv.lp_state.is_null() {
        GlobalFree(cv.lp_state);
        cv.lp_state = std::ptr::null_mut();
    }
    if !cv.lpbi_in.is_null() {
        GlobalFree(cv.lpbi_in as *mut c_void);
        cv.lpbi_in = std::ptr::null_mut();
    }
    if !cv.lpbi_out.is_null() {
        GlobalFree(cv.lpbi_out as *mut c_void);
        cv.lpbi_out = std::ptr::null_mut();
    }
    cv.cb_state = 0;
    std::ptr::write_unaligned(pc, cv);
}

pub unsafe extern "win64" fn ICImageCompress(
    hic: usize,
    _ui_flags: u32,
    lpbi_in: *const u8,
    lp_bits: *mut c_void,
    lpbi_out: *mut u8,
    l_quality: i32,
    pl_size: *mut i32,
) -> HANDLE {
    if lpbi_in.is_null() || lp_bits.is_null() {
        return std::ptr::null_mut();
    }
    let owned = hic == 0;
    let use_hic = if owned {
        ICLocate(
            ICTYPE_VIDEO,
            0,
            lpbi_in as *const BitmapInfoHeader,
            lpbi_out as *const BitmapInfoHeader,
            ICMODE_COMPRESS as u16,
        )
    } else {
        hic
    };
    if use_hic == 0 {
        return std::ptr::null_mut();
    }

    let mut hdr_buf = vec![0u8; 40 + 256 * 4];
    let caller_specified_out = if !lpbi_out.is_null() {
        let out_hdr = std::ptr::read_unaligned(lpbi_out as *const BitmapInfoHeader);
        out_hdr.bi_size >= 40 && out_hdr.bi_width != 0 && out_hdr.bi_height != 0
    } else {
        false
    };
    let out_hdr_ptr = if caller_specified_out {
        lpbi_out
    } else {
        if ICSendMessage(
            use_hic,
            ICM_COMPRESS_GET_FORMAT,
            lpbi_in as usize,
            hdr_buf.as_mut_ptr() as usize,
        ) != ICERR_OK
        {
            if owned {
                ICClose(use_hic);
            }
            return std::ptr::null_mut();
        }
        hdr_buf.as_mut_ptr()
    };

    let out_bi = std::ptr::read_unaligned(out_hdr_ptr as *const BitmapInfoHeader);
    let cb_hdr = bmi_header_size(&out_bi);
    let max_size = ICSendMessage(
        use_hic,
        ICM_COMPRESS_GET_SIZE,
        lpbi_in as usize,
        out_hdr_ptr as usize,
    )
    .max(64) as usize;

    let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, cb_hdr + max_size);
    if hmem.is_null() {
        if owned {
            ICClose(use_hic);
        }
        return std::ptr::null_mut();
    }
    let pmem = GlobalLock(hmem) as *mut u8;
    std::ptr::copy_nonoverlapping(out_hdr_ptr, pmem, cb_hdr);

    let mut flags = 0u32;
    let ok = ICSendMessage(use_hic, ICM_COMPRESS_BEGIN, lpbi_in as usize, pmem as usize) == ICERR_OK
        && ICCompress(
            use_hic,
            ICCOMPRESS_KEYFRAME,
            pmem as *mut BitmapInfoHeader,
            pmem.add(cb_hdr) as *mut c_void,
            lpbi_in as *mut BitmapInfoHeader,
            lp_bits,
            std::ptr::null_mut(),
            &mut flags,
            0,
            0,
            l_quality as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == ICERR_OK as u32;
    let _ = ICSendMessage(use_hic, ICM_COMPRESS_END, 0, 0);

    if ok {
        let final_bi = std::ptr::read_unaligned(pmem as *const BitmapInfoHeader);
        if !pl_size.is_null() {
            std::ptr::write_unaligned(pl_size, final_bi.bi_size_image as i32);
        }
        if !lpbi_out.is_null() {
            std::ptr::copy_nonoverlapping(pmem, lpbi_out, std::mem::size_of::<BitmapInfoHeader>());
        }
        GlobalUnlock(hmem);
        if owned {
            ICClose(use_hic);
        }
        hmem
    } else {
        GlobalUnlock(hmem);
        GlobalFree(hmem);
        if owned {
            ICClose(use_hic);
        }
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn ICImageDecompress(
    hic: usize,
    ui_flags: u32,
    lpbi_in: *const u8,
    lp_bits: *mut c_void,
    lpbi_out: *const u8,
) -> HANDLE {
    if ui_flags != 0 || lpbi_in.is_null() || lp_bits.is_null() {
        return std::ptr::null_mut();
    }
    let owned = hic == 0;
    let use_hic = if owned {
        ICLocate(
            ICTYPE_VIDEO,
            0,
            lpbi_in as *const BitmapInfoHeader,
            lpbi_out as *const BitmapInfoHeader,
            ICMODE_DECOMPRESS as u16,
        )
    } else {
        hic
    };
    if use_hic == 0 {
        return std::ptr::null_mut();
    }

    let mut hdr_buf = vec![0u8; 40 + 256 * 4];
    let out_hdr_ptr = if !lpbi_out.is_null() {
        lpbi_out
    } else {
        if ICSendMessage(
            use_hic,
            ICM_DECOMPRESS_GET_FORMAT,
            lpbi_in as usize,
            hdr_buf.as_mut_ptr() as usize,
        ) != ICERR_OK
        {
            if owned {
                ICClose(use_hic);
            }
            return std::ptr::null_mut();
        }
        hdr_buf.as_ptr()
    };

    let out_bi = std::ptr::read_unaligned(out_hdr_ptr as *const BitmapInfoHeader);
    let cb_hdr = bmi_header_size(&out_bi);
    let img_sz = if out_bi.bi_size_image > 0 {
        out_bi.bi_size_image as usize
    } else {
        dib_image_size(out_bi.bi_width, out_bi.bi_height, out_bi.bi_bit_count) as usize
    };
    let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, cb_hdr + img_sz);
    if hmem.is_null() {
        if owned {
            ICClose(use_hic);
        }
        return std::ptr::null_mut();
    }
    let pmem = GlobalLock(hmem) as *mut u8;
    std::ptr::copy_nonoverlapping(out_hdr_ptr, pmem, cb_hdr);

    let ok = ICSendMessage(use_hic, ICM_DECOMPRESS_BEGIN, lpbi_in as usize, pmem as usize)
        == ICERR_OK
        && ICDecompress(
            use_hic,
            0,
            lpbi_in as *mut BitmapInfoHeader,
            lp_bits,
            pmem as *mut BitmapInfoHeader,
            pmem.add(cb_hdr) as *mut c_void,
        ) == ICERR_OK as u32;
    let _ = ICSendMessage(use_hic, ICM_DECOMPRESS_END, 0, 0);

    GlobalUnlock(hmem);
    if owned {
        ICClose(use_hic);
    }
    if ok {
        hmem
    } else {
        GlobalFree(hmem);
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn ICCompressorChoose(
    _hwnd: HWND,
    _ui_flags: u32,
    _pv_in: *mut c_void,
    _lp_data: *mut c_void,
    pc: *mut CompVars,
    _lpsz_title: LPCSTR,
) -> BOOL {
    // Headless / non-modal dialog: cannot prompt user interactively, return FALSE honestly.
    let _ = pc;
    FALSE
}

pub unsafe extern "win64" fn ICCompressorFree(pc: *mut CompVars) {
    if pc.is_null() {
        return;
    }
    let mut cv = std::ptr::read_unaligned(pc);
    if cv.hic != 0 {
        ICClose(cv.hic);
        cv.hic = 0;
    }
    if !cv.lpbi_in.is_null() {
        GlobalFree(cv.lpbi_in as *mut c_void);
        cv.lpbi_in = std::ptr::null_mut();
    }
    if !cv.lpbi_out.is_null() {
        GlobalFree(cv.lpbi_out as *mut c_void);
        cv.lpbi_out = std::ptr::null_mut();
    }
    if !cv.lp_bits_out.is_null() {
        GlobalFree(cv.lp_bits_out);
        cv.lp_bits_out = std::ptr::null_mut();
    }
    if !cv.lp_bits_prev.is_null() {
        GlobalFree(cv.lp_bits_prev);
        cv.lp_bits_prev = std::ptr::null_mut();
    }
    if !cv.lp_state.is_null() {
        GlobalFree(cv.lp_state);
        cv.lp_state = std::ptr::null_mut();
    }
    cv.dw_flags &= !ICMF_COMPVARS_VALID;
    std::ptr::write_unaligned(pc, cv);
}

// ---------------------------------------------------------------------------
// DrawDib API
// ---------------------------------------------------------------------------

struct DrawDibState {
    hdc: usize,
    dx_dst: i32,
    dy_dst: i32,
    dx_src: i32,
    dy_src: i32,
    hpal: usize,
    begun: bool,
    bi_in: BitmapInfoHeader,
    bi_out: BitmapInfoHeader,
    hic: usize,
    h_mem_dc: usize,
    h_old_dib: usize,
    h_dib: usize,
    lpv_bits: usize,
    backing_buf: Vec<u8>,
    rate: u32,
    started: bool,
    timing: DrawDibTimeStruct,
}

static NEXT_HDD: AtomicUsize = AtomicUsize::new(0x4444_0001);
static HDD_TABLE: LazyLock<Mutex<HashMap<usize, DrawDibState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub unsafe extern "win64" fn DrawDibOpen() -> usize {
    let h = NEXT_HDD.fetch_add(1, Ordering::Relaxed);
    HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner()).insert(
        h,
        DrawDibState {
            hdc: 0,
            dx_dst: 0,
            dy_dst: 0,
            dx_src: 0,
            dy_src: 0,
            hpal: 0,
            begun: false,
            bi_in: BitmapInfoHeader::default(),
            bi_out: BitmapInfoHeader::default(),
            hic: 0,
            h_mem_dc: 0,
            h_old_dib: 0,
            h_dib: 0,
            lpv_bits: 0,
            backing_buf: Vec::new(),
            rate: 0,
            started: false,
            timing: DrawDibTimeStruct::default(),
        },
    );
    h
}

pub unsafe extern "win64" fn DrawDibEnd(hdd: usize) -> BOOL {
    let cleanup = {
        let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = tbl.get_mut(&hdd) else {
            return FALSE;
        };
        st.begun = false;
        st.hdc = 0;
        st.lpv_bits = 0;
        st.backing_buf.clear();
        let res = (st.h_mem_dc, st.h_old_dib, st.h_dib, st.hic);
        st.h_mem_dc = 0;
        st.h_old_dib = 0;
        st.h_dib = 0;
        st.hic = 0;
        res
    };
    let (h_mem_dc, h_old_dib, h_dib, hic) = cleanup;
    if h_mem_dc != 0 {
        if h_old_dib != 0 {
            SelectObject(h_mem_dc, h_old_dib);
        }
        DeleteDC(h_mem_dc);
    }
    if h_dib != 0 {
        DeleteObject(h_dib);
    }
    if hic != 0 {
        let _ = ICSendMessage(hic, ICM_DECOMPRESS_END, 0, 0);
        ICClose(hic);
    }
    TRUE
}

pub unsafe extern "win64" fn DrawDibClose(hdd: usize) -> BOOL {
    let exists = HDD_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&hdd);
    if !exists {
        return FALSE;
    }
    DrawDibEnd(hdd);
    HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner()).remove(&hdd);
    TRUE
}

pub unsafe extern "win64" fn DrawDibBegin(
    hdd: usize,
    hdc: usize,
    dx_dst: i32,
    dy_dst: i32,
    lpbi: *const BitmapInfoHeader,
    dx_src: i32,
    dy_src: i32,
    _w_flags: u32,
) -> BOOL {
    if lpbi.is_null() {
        return FALSE;
    }
    let exists = HDD_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&hdd);
    if !exists {
        return FALSE;
    }
    DrawDibEnd(hdd);

    let bi_in = std::ptr::read_unaligned(lpbi);
    if bi_in.bi_width == 0 || bi_in.bi_height == 0 {
        return FALSE;
    }
    let src_w = if dx_src == -1 { bi_in.bi_width.abs() } else { dx_src };
    let src_h = if dy_src == -1 { bi_in.bi_height.abs() } else { dy_src };
    let dst_w = if dx_dst == -1 { src_w } else { dx_dst };
    let dst_h = if dy_dst == -1 { src_h } else { dy_dst };

    let mut hic = 0usize;
    let mut bi_out = bi_in;
    if bi_in.bi_compression != BI_RGB {
        hic = ICGetDisplayFormat(0, lpbi, &mut bi_out, 32, 0, 0);
        if hic == 0 {
            return FALSE;
        }
        if ICSendMessage(
            hic,
            ICM_DECOMPRESS_BEGIN,
            lpbi as usize,
            (&bi_out as *const BitmapInfoHeader) as usize,
        ) != ICERR_OK
        {
            ICClose(hic);
            return FALSE;
        }
    } else {
        bi_out.bi_size_image = dib_image_size(bi_out.bi_width, bi_out.bi_height, bi_out.bi_bit_count);
    }

    let h_mem_dc = CreateCompatibleDC(hdc);
    let mut dib_bits: *mut c_void = std::ptr::null_mut();
    let h_dib = if h_mem_dc != 0 {
        CreateDIBSection(
            h_mem_dc,
            &bi_out as *const BitmapInfoHeader as *const u8,
            0, // DIB_RGB_COLORS
            &mut dib_bits,
            std::ptr::null_mut(),
            0,
        )
    } else {
        0
    };
    let h_old_dib = if h_mem_dc != 0 && h_dib != 0 {
        SelectObject(h_mem_dc, h_dib)
    } else {
        0
    };
    let img_len = dib_image_size(bi_out.bi_width, bi_out.bi_height, bi_out.bi_bit_count) as usize;
    let (backing_buf, lpv_bits) = if !dib_bits.is_null() {
        (Vec::new(), dib_bits as usize)
    } else {
        let mut v = vec![0u8; img_len.max(1)];
        let ptr = v.as_mut_ptr() as usize;
        (v, ptr)
    };

    let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = tbl.get_mut(&hdd) {
        st.hdc = hdc;
        st.dx_dst = dst_w;
        st.dy_dst = dst_h;
        st.dx_src = src_w;
        st.dy_src = src_h;
        st.begun = true;
        st.bi_in = bi_in;
        st.bi_out = bi_out;
        st.hic = hic;
        st.h_mem_dc = h_mem_dc;
        st.h_old_dib = h_old_dib;
        st.h_dib = h_dib;
        st.lpv_bits = lpv_bits;
        st.backing_buf = backing_buf;
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn DrawDibDraw(
    hdd: usize,
    hdc: usize,
    x_dst: i32,
    y_dst: i32,
    dx_dst: i32,
    dy_dst: i32,
    lpbi: *const BitmapInfoHeader,
    lp_bits: *mut c_void,
    x_src: i32,
    y_src: i32,
    dx_src: i32,
    dy_src: i32,
    w_flags: u32,
) -> BOOL {
    let t0 = Instant::now();
    let needs_begin = {
        let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = tbl.get(&hdd) else {
            return FALSE;
        };
        if !st.begun {
            true
        } else if (w_flags & DDF_SAME_DRAW) == 0 && !lpbi.is_null() {
            let bi = std::ptr::read_unaligned(lpbi);
            bi.bi_width != st.bi_in.bi_width
                || bi.bi_height != st.bi_in.bi_height
                || bi.bi_bit_count != st.bi_in.bi_bit_count
                || bi.bi_compression != st.bi_in.bi_compression
        } else {
            false
        }
    };

    if needs_begin {
        if lpbi.is_null() {
            return FALSE;
        }
        if DrawDibBegin(hdd, hdc, dx_dst, dy_dst, lpbi, dx_src, dy_src, 0) == FALSE {
            return FALSE;
        }
    }

    let (bi_in, mut bi_out, hic, lpv_bits, h_mem_dc, saved_hdc) = {
        let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = tbl.get(&hdd) else {
            return FALSE;
        };
        (
            if lpbi.is_null() { st.bi_in } else { std::ptr::read_unaligned(lpbi) },
            st.bi_out,
            st.hic,
            st.lpv_bits,
            st.h_mem_dc,
            st.hdc,
        )
    };

    let src_w = if dx_src == -1 { bi_in.bi_width.abs() } else { dx_src };
    let src_h = if dy_src == -1 { bi_in.bi_height.abs() } else { dy_src };
    let dst_w = if dx_dst == -1 { src_w } else { dx_dst };
    let dst_h = if dy_dst == -1 { src_h } else { dy_dst };

    let t_dec0 = Instant::now();
    if (w_flags & DDF_UPDATE) == 0 && !lp_bits.is_null() && lpv_bits != 0 {
        if bi_in.bi_compression != BI_RGB && hic != 0 {
            let mut bi_in_mut = bi_in;
            let flags = if (w_flags & DDF_NOTKEYFRAME) != 0 { 0x0800_0000 } else { 0 };
            let r = ICDecompress(
                hic,
                flags,
                &mut bi_in_mut,
                lp_bits,
                &mut bi_out,
                lpv_bits as *mut c_void,
            );
            if r != ICERR_OK as u32 {
                return FALSE;
            }
        } else {
            let img_bytes =
                dib_image_size(bi_in.bi_width, bi_in.bi_height, bi_in.bi_bit_count) as usize;
            if img_bytes > 0 {
                std::ptr::copy_nonoverlapping(lp_bits as *const u8, lpv_bits as *mut u8, img_bytes);
            }
        }
    }
    let dec_ms = t_dec0.elapsed().as_millis() as i32;

    let mut blt_ok = TRUE;
    let target_dc = if (w_flags & DDF_SAME_HDC) != 0 && saved_hdc != 0 {
        saved_hdc
    } else {
        hdc
    };
    let t_blt0 = Instant::now();
    if (w_flags & DDF_DONTDRAW) == 0 && target_dc != 0 && h_mem_dc != 0 {
        blt_ok = StretchBlt(
            target_dc,
            x_dst,
            y_dst,
            dst_w,
            dst_h,
            h_mem_dc,
            x_src,
            y_src,
            src_w,
            src_h,
            SRCCOPY,
        );
    }
    let blt_ms = t_blt0.elapsed().as_millis() as i32;
    let total_ms = t0.elapsed().as_millis() as i32;

    if let Some(st) = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&hdd) {
        st.timing.time_count += 1;
        st.timing.time_draw += total_ms;
        st.timing.time_decompress += dec_ms;
        st.timing.time_blt += blt_ms;
    }

    blt_ok
}

pub unsafe extern "win64" fn DrawDibGetBuffer(
    hdd: usize,
    lpbi: *mut BitmapInfoHeader,
    dw_size: u32,
    _dw_flags: u32,
) -> *mut c_void {
    let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = tbl.get(&hdd) else {
        return std::ptr::null_mut();
    };
    if !st.begun || st.lpv_bits == 0 {
        return std::ptr::null_mut();
    }
    if !lpbi.is_null() && dw_size >= std::mem::size_of::<BitmapInfoHeader>() as u32 {
        std::ptr::write_unaligned(lpbi, st.bi_out);
    }
    st.lpv_bits as *mut c_void
}

pub unsafe extern "win64" fn DrawDibStart(hdd: usize, rate: u32) -> BOOL {
    let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = tbl.get_mut(&hdd) else {
        return FALSE;
    };
    st.rate = rate;
    st.started = true;
    TRUE
}

pub unsafe extern "win64" fn DrawDibStop(hdd: usize) -> BOOL {
    let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = tbl.get_mut(&hdd) else {
        return FALSE;
    };
    st.started = false;
    TRUE
}

pub unsafe extern "win64" fn DrawDibSetPalette(hdd: usize, hpal: usize) -> BOOL {
    let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = tbl.get_mut(&hdd) else {
        return FALSE;
    };
    st.hpal = hpal;
    TRUE
}

pub unsafe extern "win64" fn DrawDibGetPalette(hdd: usize) -> usize {
    let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    tbl.get(&hdd).map(|st| st.hpal).unwrap_or(0)
}

pub unsafe extern "win64" fn DrawDibChangePalette(
    hdd: usize,
    _i_start: i32,
    _i_len: i32,
    _lppe: *const u8,
) -> BOOL {
    let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if tbl.contains_key(&hdd) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn DrawDibRealize(
    hdd: usize,
    _hdc: usize,
    _f_background: BOOL,
) -> u32 {
    let tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if tbl.get(&hdd).is_some_and(|st| st.begun) {
        0
    } else {
        0
    }
}

pub unsafe extern "win64" fn DrawDibProfileDisplay(_lpbi: *const BitmapInfoHeader) -> u32 {
    PD_CAN_DRAW_DIB | PD_STRETCHDIB_1_1_OK | PD_STRETCHDIB_1_2_OK | PD_STRETCHDIB_1_N_OK
}

pub unsafe extern "win64" fn DrawDibTime(hdd: usize, lpddtime: *mut DrawDibTimeStruct) -> BOOL {
    if lpddtime.is_null() {
        return FALSE;
    }
    let mut tbl = HDD_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = tbl.get_mut(&hdd) else {
        return FALSE;
    };
    std::ptr::write_unaligned(lpddtime, st.timing);
    st.timing = DrawDibTimeStruct::default();
    TRUE
}

pub unsafe extern "win64" fn StretchDIB(
    bi_dst: *const BitmapInfoHeader,
    lpv_dst: *mut u8,
    dst_x: i32,
    dst_y: i32,
    dst_xe: i32,
    dst_ye: i32,
    bi_src: *const BitmapInfoHeader,
    lpv_src: *const u8,
    src_x: i32,
    src_y: i32,
    src_xe: i32,
    src_ye: i32,
) {
    if bi_dst.is_null()
        || lpv_dst.is_null()
        || bi_src.is_null()
        || lpv_src.is_null()
        || dst_xe <= 0
        || dst_ye <= 0
        || src_xe <= 0
        || src_ye <= 0
    {
        return;
    }
    let bd = std::ptr::read_unaligned(bi_dst);
    let bs = std::ptr::read_unaligned(bi_src);
    if bd.bi_bit_count != bs.bi_bit_count || !matches!(bd.bi_bit_count, 8 | 16 | 24 | 32) {
        return;
    }
    let bpp = (bd.bi_bit_count / 8) as usize;
    let s_stride = dib_stride(bs.bi_width, bs.bi_bit_count);
    let d_stride = dib_stride(bd.bi_width, bd.bi_bit_count);
    let sw = bs.bi_width.unsigned_abs() as i32;
    let sh = bs.bi_height.unsigned_abs() as i32;
    let dw = bd.bi_width.unsigned_abs() as i32;
    let dh = bd.bi_height.unsigned_abs() as i32;

    for dy in 0..dst_ye {
        let ty = dst_y + dy;
        if ty < 0 || ty >= dh {
            continue;
        }
        let sy = src_y + ((dy as i64 * src_ye as i64) / dst_ye as i64) as i32;
        if sy < 0 || sy >= sh {
            continue;
        }
        for dx in 0..dst_xe {
            let tx = dst_x + dx;
            if tx < 0 || tx >= dw {
                continue;
            }
            let sx = src_x + ((dx as i64 * src_xe as i64) / dst_xe as i64) as i32;
            if sx < 0 || sx >= sw {
                continue;
            }
            let s_off = (sy as usize) * s_stride + (sx as usize) * bpp;
            let d_off = (ty as usize) * d_stride + (tx as usize) * bpp;
            std::ptr::copy_nonoverlapping(lpv_src.add(s_off), lpv_dst.add(d_off), bpp);
        }
    }
}

// ---------------------------------------------------------------------------
// MCIWnd Window Class & Creation
// ---------------------------------------------------------------------------

const WM_USER: u32 = 0x0400;
const MCIWNDM_GETMODEA: u32 = WM_USER + 200;
const MCIWNDM_GETMODEW: u32 = WM_USER + 206;
const MCIWNDM_GETPOSITIONA: u32 = WM_USER + 102;
const MCIWNDM_GETLENGTH: u32 = WM_USER + 104;
const MCIWNDM_GETFILENAMEA: u32 = WM_USER + 124;
const MCIWNDM_GETFILENAMEW: u32 = WM_USER + 212;
const MCI_MODE_STOP: usize = 525;

static MCIWND_FILES: LazyLock<Mutex<HashMap<usize, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe extern "win64" fn mciwnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        MCIWNDM_GETMODEA => {
            if lparam != 0 && wparam > 0 {
                write_ansi_z(lparam as *mut u8, wparam, "stopped");
            }
            MCI_MODE_STOP as isize
        }
        MCIWNDM_GETMODEW => {
            if lparam != 0 && wparam > 0 {
                write_wide_z(lparam as *mut u16, wparam, "stopped");
            }
            MCI_MODE_STOP as isize
        }
        MCIWNDM_GETPOSITIONA | MCIWNDM_GETLENGTH => 0,
        MCIWNDM_GETFILENAMEA => {
            let name = MCIWND_FILES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(hwnd as usize))
                .cloned()
                .unwrap_or_default();
            if lparam != 0 && wparam > 0 {
                write_ansi_z(lparam as *mut u8, wparam, &name);
            }
            0
        }
        MCIWNDM_GETFILENAMEW => {
            let name = MCIWND_FILES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(hwnd as usize))
                .cloned()
                .unwrap_or_default();
            if lparam != 0 && wparam > 0 {
                write_wide_z(lparam as *mut u16, wparam, &name);
            }
            0
        }
        0x0082 /* WM_NCDESTROY */ => {
            MCIWND_FILES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(hwnd as usize));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe extern "win64" fn MCIWndRegisterClass() -> BOOL {
    static REG_ONCE: Once = Once::new();
    REG_ONCE.call_once(|| {
        let wp = mciwnd_proc as *const () as usize;
        crate::register_native_va(wp as u64, wp);
    });
    let class_name: Vec<u16> = "MCIWndClass\0".encode_utf16().collect();
    let wc = WNDCLASS {
        style: CS_VREDRAW | CS_HREDRAW | CS_DBLCLKS | CS_GLOBALCLASS,
        wndproc: mciwnd_proc as *const () as usize,
        cls_extra: 0,
        wnd_extra: 8,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 6,
        menu_name: 0,
        class_name: class_name.as_ptr() as usize,
    };
    if RegisterClassW(&wc) != 0 {
        return TRUE;
    }
    if crate::teb::last_error() == crate::types::err::ERROR_CLASS_ALREADY_EXISTS {
        return TRUE;
    }
    FALSE
}

pub unsafe extern "win64" fn MCIWndCreateW(
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    mut dw_style: u32,
    sz_file: LPCWSTR,
) -> HWND {
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_BORDER: u32 = 0x0080_0000;
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
    const WS_CLIPCHILDREN: u32 = 0x0200_0000;

    MCIWndRegisterClass();
    if (dw_style & (WS_POPUP | WS_CHILD)) == 0 {
        if !hwnd_parent.is_null() {
            dw_style |= WS_VISIBLE | WS_BORDER | WS_CHILD;
        } else {
            dw_style |= WS_VISIBLE | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME;
        }
    }
    let class_w: Vec<u16> = "MCIWndClass\0".encode_utf16().collect();
    let title_w: Vec<u16> = "MCIWnd\0".encode_utf16().collect();
    let hwnd = CreateWindowExW(
        0,
        class_w.as_ptr(),
        title_w.as_ptr(),
        dw_style | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
        0,
        0,
        300,
        240,
        hwnd_parent,
        0,
        h_instance,
        sz_file as *mut c_void,
    );
    if !hwnd.is_null() && !sz_file.is_null() {
        MCIWND_FILES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hwnd as usize, from_wide(sz_file));
    }
    hwnd
}

pub unsafe extern "win64" fn MCIWndCreateA(
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    dw_style: u32,
    sz_file: LPCSTR,
) -> HWND {
    if sz_file.is_null() {
        MCIWndCreateW(hwnd_parent, h_instance, dw_style, std::ptr::null())
    } else {
        let s = from_ansi(sz_file);
        let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        MCIWndCreateW(hwnd_parent, h_instance, dw_style, w.as_ptr())
    }
}

// ---------------------------------------------------------------------------
// File Preview Dialogs (delegate to comdlg32)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetOpenFileNamePreviewA(lpofn: *mut u8) -> BOOL {
    GetOpenFileNameA(lpofn)
}

pub unsafe extern "win64" fn GetOpenFileNamePreviewW(lpofn: *mut u8) -> BOOL {
    GetOpenFileNameW(lpofn)
}

pub unsafe extern "win64" fn GetSaveFileNamePreviewA(lpofn: *mut u8) -> BOOL {
    GetSaveFileNameA(lpofn)
}

pub unsafe extern "win64" fn GetSaveFileNamePreviewW(lpofn: *mut u8) -> BOOL {
    GetSaveFileNameW(lpofn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vfw_version_and_builtin_codecs_roundtrip() {
        unsafe {
            assert_eq!(VideoForWindowsVersion(), 0x0400_03B6);

            let mut info = IcInfo::default();
            assert_eq!(ICInfo(ICTYPE_VIDEO, FCC_MRLE, &mut info), TRUE);
            assert_eq!(info.fcc_handler, FCC_MRLE);
            assert_eq!(info.dw_version_icm, ICVERSION);

            // Compress + decompress 8-bpp 4x2 DIB via MRLE
            let hic_c = ICOpen(ICTYPE_VIDEO, FCC_MRLE, ICMODE_COMPRESS);
            assert_ne!(hic_c, 0);
            let mut bi_in = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 4,
                bi_height: 2,
                bi_planes: 1,
                bi_bit_count: 8,
                bi_compression: BI_RGB,
                bi_size_image: 8,
                ..Default::default()
            };
            let mut bi_comp = bi_in;
            bi_comp.bi_compression = BI_RLE8;
            let raw_pixels = [7u8, 7, 7, 7, 3, 3, 9, 9];
            let mut comp_buf = [0u8; 64];
            let mut flags = 0u32;
            assert_eq!(
                ICCompress(
                    hic_c,
                    ICCOMPRESS_KEYFRAME,
                    &mut bi_comp,
                    comp_buf.as_mut_ptr() as *mut c_void,
                    &mut bi_in,
                    raw_pixels.as_ptr() as *mut c_void,
                    std::ptr::null_mut(),
                    &mut flags,
                    0,
                    0,
                    7500,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ICERR_OK as u32
            );
            assert!(bi_comp.bi_size_image > 0);
            assert_ne!(flags & AVIIF_KEYFRAME, 0);
            assert_eq!(ICClose(hic_c), ICERR_OK);

            // Locate & decompress back to 8-bpp RGB
            let hic_d = ICLocate(
                ICTYPE_VIDEO,
                0,
                &bi_comp,
                &bi_in,
                ICMODE_DECOMPRESS as u16,
            );
            assert_ne!(hic_d, 0);
            let mut out_pixels = [0u8; 8];
            assert_eq!(
                ICDecompress(
                    hic_d,
                    0,
                    &mut bi_comp,
                    comp_buf.as_mut_ptr() as *mut c_void,
                    &mut bi_in,
                    out_pixels.as_mut_ptr() as *mut c_void,
                ),
                ICERR_OK as u32
            );
            assert_eq!(out_pixels, raw_pixels);
            assert_eq!(ICClose(hic_d), ICERR_OK);
        }
    }

    #[test]
    fn seq_compress_and_image_decompress_and_drawdib() {
        unsafe {
            // ICSeqCompressFrameStart / Frame / End on DIB codec
            let hic = ICOpen(ICTYPE_VIDEO, FCC_DIB, ICMODE_COMPRESS);
            assert_ne!(hic, 0);
            let bi_in = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 2,
                bi_height: 2,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                bi_size_image: 16,
                ..Default::default()
            };
            let mut cv = CompVars {
                cb_size: std::mem::size_of::<CompVars>() as i32,
                dw_flags: ICMF_COMPVARS_VALID,
                hic,
                fcc_type: ICTYPE_VIDEO,
                fcc_handler: FCC_DIB,
                lpbi_in: std::ptr::null_mut(),
                lpbi_out: std::ptr::null_mut(),
                lp_bits_out: std::ptr::null_mut(),
                lp_bits_prev: std::ptr::null_mut(),
                l_frame: 0,
                l_key: 1,
                l_data_rate: 0,
                l_q: 7500,
                l_key_count: 0,
                lp_state: std::ptr::null_mut(),
                cb_state: 0,
            };
            assert_eq!(
                ICSeqCompressFrameStart(&mut cv, &bi_in as *const BitmapInfoHeader as *const u8),
                TRUE
            );
            let mut src_bits = [0x5Au8; 16];
            let mut is_key = 0;
            let mut out_sz = 0;
            let out_ptr = ICSeqCompressFrame(
                &mut cv,
                0,
                src_bits.as_mut_ptr() as *mut c_void,
                &mut is_key,
                &mut out_sz,
            );
            assert!(!out_ptr.is_null());
            assert_eq!(is_key, TRUE);
            assert_eq!(out_sz, 16);
            ICSeqCompressFrameEnd(&mut cv);
            ICCompressorFree(&mut cv);

            // DrawDib lifecycle + StretchDIB + DrawDibProfileDisplay
            assert_ne!(DrawDibProfileDisplay(&bi_in) & PD_CAN_DRAW_DIB, 0);
            let hdd = DrawDibOpen();
            assert_ne!(hdd, 0);
            assert_eq!(DrawDibBegin(hdd, 0, 2, 2, &bi_in, 2, 2, 0), TRUE);
            assert_eq!(
                DrawDibDraw(
                    hdd,
                    0,
                    0,
                    0,
                    2,
                    2,
                    &bi_in,
                    src_bits.as_mut_ptr() as *mut c_void,
                    0,
                    0,
                    2,
                    2,
                    DDF_DONTDRAW,
                ),
                TRUE
            );
            let buf = DrawDibGetBuffer(hdd, std::ptr::null_mut(), 0, 0);
            assert!(!buf.is_null());
            assert_eq!(DrawDibStart(hdd, 33), TRUE);
            assert_eq!(DrawDibStop(hdd), TRUE);
            let mut dt = DrawDibTimeStruct::default();
            assert_eq!(DrawDibTime(hdd, &mut dt), TRUE);
            assert_eq!(dt.time_count, 1);
            assert_eq!(DrawDibClose(hdd), TRUE);
        }
    }

    #[test]
    fn yuy2_decompress_and_install_remove() {
        unsafe {
            // 2x1 YUY2 (pure white-ish Y=235, U=128, V=128 -> BGR=(255,255,255))
            let mut bi_in = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 2,
                bi_height: 1,
                bi_planes: 1,
                bi_bit_count: 16,
                bi_compression: FCC_YUY2,
                bi_size_image: 4,
                ..Default::default()
            };
            let mut bi_out = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 2,
                bi_height: 1,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                bi_size_image: 8,
                ..Default::default()
            };
            let mut yuy2 = [235u8, 128, 235, 128];
            let mut rgb = [0u8; 8];
            let hic = ICOpen(ICTYPE_VIDEO, FCC_YUY2, ICMODE_DECOMPRESS);
            assert_ne!(hic, 0);
            assert_eq!(
                ICDecompress(
                    hic,
                    0,
                    &mut bi_in,
                    yuy2.as_mut_ptr() as *mut c_void,
                    &mut bi_out,
                    rgb.as_mut_ptr() as *mut c_void,
                ),
                ICERR_OK as u32
            );
            assert!(rgb[0] >= 250 && rgb[1] >= 250 && rgb[2] >= 250);
            assert_eq!(ICClose(hic), ICERR_OK);

            // ICInstall + ICRemove driver entry
            let custom_fcc = fourcc(b'T', b'S', b'T', b'1');
            let drv = b"testdrv.dll\0";
            assert_eq!(
                ICInstall(
                    ICTYPE_VIDEO,
                    custom_fcc,
                    drv.as_ptr() as isize,
                    std::ptr::null(),
                    ICINSTALL_DRIVER,
                ),
                TRUE
            );
            assert_eq!(ICRemove(ICTYPE_VIDEO, custom_fcc, 0), TRUE);
            assert_eq!(ICRemove(ICTYPE_VIDEO, custom_fcc, 0), FALSE);
        }
    }

    #[test]
    fn exports_and_ordinals_and_image_compress_and_stretchdib() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "msvfw32.dll").expect("msvfw32.dll missing");
        assert!(dll.ordinals.contains(&(2, "VideoForWindowsVersion")));
        for name in [
            "VideoForWindowsVersion",
            "ICInfo",
            "ICInstall",
            "ICRemove",
            "ICOpen",
            "ICOpenFunction",
            "ICClose",
            "ICSendMessage",
            "ICGetInfo",
            "ICLocate",
            "ICGetDisplayFormat",
            "ICCompress",
            "ICDecompress",
            "ICDrawBegin",
            "ICDraw",
            "ICSeqCompressFrameStart",
            "ICSeqCompressFrame",
            "ICSeqCompressFrameEnd",
            "ICImageCompress",
            "ICImageDecompress",
            "ICCompressorChoose",
            "ICCompressorFree",
            "DrawDibOpen",
            "DrawDibClose",
            "DrawDibBegin",
            "DrawDibDraw",
            "DrawDibEnd",
            "DrawDibGetBuffer",
            "DrawDibStart",
            "DrawDibStop",
            "DrawDibRealize",
            "DrawDibSetPalette",
            "DrawDibGetPalette",
            "DrawDibChangePalette",
            "DrawDibProfileDisplay",
            "DrawDibTime",
            "StretchDIB",
            "MCIWndRegisterClass",
            "MCIWndCreate",
            "MCIWndCreateA",
            "MCIWndCreateW",
            "GetOpenFileNamePreview",
            "GetOpenFileNamePreviewA",
            "GetOpenFileNamePreviewW",
            "GetSaveFileNamePreviewA",
            "GetSaveFileNamePreviewW",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing msvfw32 export {name}");
        }

        unsafe {
            // ICImageCompress + ICImageDecompress roundtrip on 8-bpp RLE8
            let hic = ICOpen(ICTYPE_VIDEO, FCC_MRLE, ICMODE_COMPRESS);
            assert_ne!(hic, 0);
            let bi_in = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 4,
                bi_height: 2,
                bi_planes: 1,
                bi_bit_count: 8,
                bi_compression: BI_RGB,
                bi_size_image: 8,
                ..Default::default()
            };
            let pixels = [11u8, 11, 22, 22, 33, 33, 44, 44];
            let mut bi_out = BitmapInfoHeader::default();
            let mut out_sz = 0i32;
            let h_comp = ICImageCompress(
                hic,
                0,
                &bi_in as *const BitmapInfoHeader as *const u8,
                pixels.as_ptr() as *mut c_void,
                &mut bi_out as *mut BitmapInfoHeader as *mut u8,
                7500,
                &mut out_sz,
            );
            assert!(!h_comp.is_null());
            assert!(out_sz > 0);
            assert_eq!(bi_out.bi_compression, BI_RLE8);
            let p_comp = GlobalLock(h_comp) as *const u8;
            let comp_hdr_sz = bmi_header_size(&bi_out);
            let h_dec = ICImageDecompress(
                0,
                0,
                p_comp,
                p_comp.add(comp_hdr_sz) as *mut c_void,
                std::ptr::null(),
            );
            GlobalUnlock(h_comp);
            GlobalFree(h_comp);
            assert!(!h_dec.is_null());
            let p_dec = GlobalLock(h_dec) as *const u8;
            let dec_bi = std::ptr::read_unaligned(p_dec as *const BitmapInfoHeader);
            let dec_pixels = std::slice::from_raw_parts(p_dec.add(bmi_header_size(&dec_bi)), 8);
            assert_eq!(dec_pixels, &pixels);
            GlobalUnlock(h_dec);
            GlobalFree(h_dec);
            assert_eq!(ICClose(hic), ICERR_OK);

            // StretchDIB 2x2 24bpp -> 4x4 24bpp
            let src_bi = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 2,
                bi_height: 2,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            let dst_bi = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 4,
                bi_height: 4,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            let mut src_px = [0u8; 16]; // stride=8, 2 rows
            src_px[0..3].copy_from_slice(&[10, 20, 30]);
            let mut dst_px = [0u8; 48]; // stride=12, 4 rows
            StretchDIB(
                &dst_bi as *const BitmapInfoHeader,
                dst_px.as_mut_ptr(),
                0,
                0,
                4,
                4,
                &src_bi as *const BitmapInfoHeader,
                src_px.as_ptr(),
                0,
                0,
                2,
                2,
            );
            assert_eq!(&dst_px[0..3], &[10, 20, 30]);
            assert_eq!(&dst_px[3..6], &[10, 20, 30]);
        }
    }

    #[test]
    fn ic_decompress_rejects_mismatched_dimensions() {
        unsafe {
            // DIB 24->32 with smaller output dimensions must return ICERR_BADFORMAT, not panic
            let hic_dib = ICOpen(ICTYPE_VIDEO, FCC_DIB, ICMODE_DECOMPRESS);
            assert_ne!(hic_dib, 0);
            let mut bi_in = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 8,
                bi_height: 4,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            let mut bi_out = BitmapInfoHeader {
                bi_size: 40,
                bi_width: 2,
                bi_height: 2,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                ..Default::default()
            };
            let mut src = [0u8; 8 * 4 * 3];
            let mut dst = [0u8; 2 * 2 * 4];
            assert_eq!(
                ICDecompress(
                    hic_dib,
                    0,
                    &mut bi_in,
                    src.as_mut_ptr() as *mut c_void,
                    &mut bi_out,
                    dst.as_mut_ptr() as *mut c_void,
                ),
                ICERR_BADFORMAT as u32
            );
            assert_eq!(ICClose(hic_dib), ICERR_OK);

            // YUY2 with mismatched output height/width must return ICERR_BADFORMAT
            let hic_yuy2 = ICOpen(ICTYPE_VIDEO, FCC_YUY2, ICMODE_DECOMPRESS);
            assert_ne!(hic_yuy2, 0);
            bi_in.bi_bit_count = 16;
            bi_in.bi_compression = FCC_YUY2;
            bi_out.bi_bit_count = 24;
            let mut yuy2_src = [0u8; 8 * 4 * 2];
            let mut rgb_dst = [0u8; 2 * 2 * 3];
            assert_eq!(
                ICDecompress(
                    hic_yuy2,
                    0,
                    &mut bi_in,
                    yuy2_src.as_mut_ptr() as *mut c_void,
                    &mut bi_out,
                    rgb_dst.as_mut_ptr() as *mut c_void,
                ),
                ICERR_BADFORMAT as u32
            );
            assert_eq!(ICClose(hic_yuy2), ICERR_OK);
        }
    }
}
