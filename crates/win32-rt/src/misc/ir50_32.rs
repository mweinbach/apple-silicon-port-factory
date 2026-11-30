//! `ir50_32.dll` — Intel Indeo 5 (`IV50`) Video for Windows codec driver.
//!
//! Ported from Wine 11.23 `dlls/ir50_32/` (LGPL-2.1-or-later).

use std::ffi::c_void;
use std::ptr;

use crate::misc::msrle32::{
    dib_row_bytes, fourcc_eq_ci, make_fourcc, write_icinfo, BitmapInfoHeader, IcDecompress,
    IcDecompressEx, IcInfo, IcOpen, LPARAM, LRESULT, BI_RGB, DRVCNF_OK, DRV_CLOSE, DRV_CONFIGURE,
    DRV_DISABLE, DRV_ENABLE, DRV_FREE, DRV_INSTALL, DRV_LOAD, DRV_OPEN, DRV_QUERYCONFIGURE,
    DRV_REMOVE, ICDECOMPRESS_HURRYUP, ICDECOMPRESS_NULLFRAME, ICERR_BADFORMAT, ICERR_BADHANDLE,
    ICERR_BADPARAM, ICERR_OK, ICERR_UNSUPPORTED, ICM_ABOUT, ICM_COMPRESS_QUERY, ICM_CONFIGURE,
    ICM_DECOMPRESS, ICM_DECOMPRESSEX, ICM_DECOMPRESSEX_BEGIN, ICM_DECOMPRESSEX_END,
    ICM_DECOMPRESSEX_QUERY, ICM_DECOMPRESS_BEGIN, ICM_DECOMPRESS_END, ICM_DECOMPRESS_GET_FORMAT,
    ICM_DECOMPRESS_QUERY, ICM_GETINFO, ICM_GETSTATE, ICM_SETSTATE, ICTYPE_VIDEO,
};
use crate::types::{HRESULT, S_OK, UINT};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const FOURCC_IV50: u32 = make_fourcc(b'I', b'V', b'5', b'0');

struct Ir50Codec {
    fcc_handler: u32,
}

impl Ir50Codec {
    fn new(fcc_handler: u32) -> Self {
        Self { fcc_handler }
    }
}

unsafe fn decompress_query(
    lpbi_in: *const BitmapInfoHeader,
    lpbi_out: *const BitmapInfoHeader,
) -> LRESULT {
    if lpbi_in.is_null() {
        return ICERR_BADPARAM;
    }
    let bi_in = ptr::read_unaligned(lpbi_in);
    if bi_in.bi_size < std::mem::size_of::<BitmapInfoHeader>() as u32
        || !fourcc_eq_ci(bi_in.bi_compression, FOURCC_IV50)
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
    let Some(stride) = dib_row_bytes(bi_in.bi_width, 24) else {
        return ICERR_BADFORMAT;
    };
    let out = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: bi_in.bi_width,
        bi_height: bi_in.bi_height,
        bi_planes: 1,
        bi_bit_count: 24,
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

// ============================================================================
// Exported Win64 Entry Points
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
            let mut fcc = FOURCC_IV50;
            if !icopen_ptr.is_null() {
                let mut icopen = ptr::read_unaligned(icopen_ptr);
                if icopen.fcc_type != 0 && !fourcc_eq_ci(icopen.fcc_type, ICTYPE_VIDEO) {
                    return 0;
                }
                if icopen.fcc_handler != 0 && !fourcc_eq_ci(icopen.fcc_handler, FOURCC_IV50) {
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
            Box::into_raw(Box::new(Ir50Codec::new(fcc))) as LRESULT
        }

        DRV_CLOSE => {
            if dw_driver_id != 0 {
                let _ = Box::from_raw(dw_driver_id as *mut Ir50Codec);
            }
            1
        }

        ICM_GETINFO => {
            let fcc = if dw_driver_id != 0 {
                (&*(dw_driver_id as *const Ir50Codec)).fcc_handler
            } else {
                FOURCC_IV50
            };
            write_icinfo(
                lparam1 as *mut IcInfo,
                lparam2 as usize,
                fcc,
                0,
                0x0005_0000,
                "Indeo 5.0",
                "Intel Indeo(R) Video R5.0",
                "ir50_32.dll",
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
            if ic.lpbi_input.is_null() || ic.lpbi_output.is_null() {
                return ICERR_BADPARAM;
            }
            if (ic.dw_flags & (ICDECOMPRESS_HURRYUP | ICDECOMPRESS_NULLFRAME)) != 0 {
                return ICERR_OK;
            }
            if decompress_query(ic.lpbi_input, ic.lpbi_output) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            log::warn!(target: "ir50_32", "Indeo 5 compressed frame decoding is not implemented");
            ICERR_UNSUPPORTED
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
            if decompress_query(ex.lpbi_src, ex.lpbi_dst) != ICERR_OK {
                return ICERR_BADFORMAT;
            }
            log::warn!(target: "ir50_32", "Indeo 5 compressed frame decoding (EX) is not implemented");
            ICERR_UNSUPPORTED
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

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ir50_lifecycle_info_and_honest_unsupported() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            assert_eq!(DriverProc(0, ptr::null_mut(), DRV_LOAD, 0, 0), 1);

            let mut open = IcOpen {
                dw_size: std::mem::size_of::<IcOpen>() as u32,
                fcc_type: ICTYPE_VIDEO,
                fcc_handler: FOURCC_IV50,
                dw_version: 0x0104,
                dw_flags: 2,
                dw_error: 0,
                p_v1_reserved: ptr::null_mut(),
                p_v2_reserved: ptr::null_mut(),
                dn_dev_node: 0,
            };
            let h = DriverProc(
                0,
                ptr::null_mut(),
                DRV_OPEN,
                0,
                &mut open as *mut IcOpen as LPARAM,
            ) as usize;
            assert_ne!(h, 0);

            let mut info: IcInfo = std::mem::zeroed();
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_GETINFO,
                    &mut info as *mut IcInfo as LPARAM,
                    std::mem::size_of::<IcInfo>() as LPARAM,
                ),
                std::mem::size_of::<IcInfo>() as LRESULT
            );
            assert_eq!(info.fcc_handler, FOURCC_IV50);

            let bi_in = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 320,
                bi_height: 240,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: FOURCC_IV50,
                ..Default::default()
            };
            let mut bi_out = BitmapInfoHeader::default();
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS_GET_FORMAT,
                    &bi_in as *const BitmapInfoHeader as LPARAM,
                    &mut bi_out as *mut BitmapInfoHeader as LPARAM,
                ),
                ICERR_OK
            );
            assert_eq!(bi_out.bi_compression, BI_RGB);
            assert_eq!(bi_out.bi_bit_count, 24);

            // Nullframe succeeds; actual IV50 bitstream honestly returns ICERR_UNSUPPORTED
            let ic_null = IcDecompress {
                dw_flags: ICDECOMPRESS_NULLFRAME,
                lpbi_input: &bi_in,
                lp_input: ptr::null(),
                lpbi_output: &mut bi_out,
                lp_output: ptr::null_mut(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &ic_null as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_OK
            );

            let dummy_in = [0u8; 16];
            let mut dummy_out = [0u8; 16];
            let ic_real = IcDecompress {
                dw_flags: 0,
                lpbi_input: &bi_in,
                lp_input: dummy_in.as_ptr(),
                lpbi_output: &mut bi_out,
                lp_output: dummy_out.as_mut_ptr(),
                ckid: 0,
            };
            assert_eq!(
                DriverProc(
                    h,
                    ptr::null_mut(),
                    ICM_DECOMPRESS,
                    &ic_real as *const IcDecompress as LPARAM,
                    std::mem::size_of::<IcDecompress>() as LPARAM,
                ),
                ICERR_UNSUPPORTED
            );

            assert_eq!(DriverProc(h, ptr::null_mut(), DRV_CLOSE, 0, 0), 1);
        }
    }

    #[test]
    fn ir50_rejects_i32_min_height() {
        unsafe {
            let bi_in = BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 8,
                bi_height: i32::MIN,
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: FOURCC_IV50,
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
