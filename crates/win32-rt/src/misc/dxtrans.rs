// Ported from Wine 11.23 dlls/dxtrans/ (LGPL-2.1-or-later)
//! `dxtrans.dll`: DirectX Media Transforms premultiplied-alpha pixel compositing
//! helpers (`DXConstOverArray`, `DXConstUnderArray`, `DXOverArray`,
//! `DXOverArrayMMX`, `DXDitherArray`, `DXLinearInterpolateArray`) and COM server
//! entry points (`DllGetClassObject`, `DllCanUnloadNow`, `DllEnumClassObjects`,
//! `DllRegisterServer`, `DllUnregisterServer`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{write_null_out, Guid};
use crate::types::{DWORD, E_POINTER, HRESULT, S_FALSE, S_OK};
use std::ffi::c_void;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// Pixel format flags matching DirectX Media Transforms DXSAMPLEFORMATENUM
pub const DXPF_ARGB32: DWORD = 0x0003_0001;
pub const DXPF_RGB32: DWORD = 0x0002_0002;
pub const DXPF_RGB24: DWORD = 0x0002_0003;
pub const DXPF_RGB555: DWORD = 0x0002_0004;
pub const DXPF_RGB565: DWORD = 0x0002_0005;
pub const DXPF_ARGB1555: DWORD = 0x0003_0006;

/// Premultiplied 32-bit BGRA pixel (`DXPMSAMPLE` / `DXBASESAMPLE` in `<dxtrans.h>`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXPMSAMPLE {
    pub Blue: u8,
    pub Green: u8,
    pub Red: u8,
    pub Alpha: u8,
}
const _: () = assert!(std::mem::size_of::<DXPMSAMPLE>() == 4);

/// Ordered-dither descriptor (`DXDITHERDESC` in `<dxtrans.h>` / `<dxhelper.h>`):
/// 24 bytes on Win64; `DXDitherArray` dithers `pSamples` in place.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DXDITHERDESC {
    pub pSamples: *mut DXPMSAMPLE,
    pub cSamples: DWORD,
    pub x: DWORD,
    pub y: DWORD,
    pub DestSurfaceFmt: DWORD,
}
const _: () = assert!(std::mem::size_of::<DXDITHERDESC>() == 24);

/// Per-sample linear interpolation descriptor (`DXLIMAPINFO` in `<dxtrans.h>`):
/// 8 bytes per sample in the `pInfo` array passed to `DXLinearInterpolateArray`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DXLIMAPINFO {
    pub IndexFrac: f32,
    pub Index: u16,
    pub Weight: u8,
    pub _pad: u8,
}
const _: () = assert!(std::mem::size_of::<DXLIMAPINFO>() == 8);

/// 4x4 Bayer ordered dithering threshold table (scaled 0..15).
const BAYER_4X4: [[u8; 4]; 4] = [
    [0, 8, 2, 10],
    [12, 4, 14, 6],
    [3, 11, 1, 9],
    [15, 7, 13, 5],
];

#[inline]
fn pm_over(src: DXPMSAMPLE, dst: DXPMSAMPLE) -> DXPMSAMPLE {
    if src.Alpha == 0 {
        return dst;
    }
    if src.Alpha == 255 {
        return src;
    }
    let inv = (255 - src.Alpha) as u32;
    let blend = |s: u8, d: u8| -> u8 {
        let v = (s as u32) + ((d as u32 * inv + 127) / 255);
        v.min(255) as u8
    };
    DXPMSAMPLE {
        Blue: blend(src.Blue, dst.Blue),
        Green: blend(src.Green, dst.Green),
        Red: blend(src.Red, dst.Red),
        Alpha: blend(src.Alpha, dst.Alpha),
    }
}

#[inline]
fn pm_under(src: DXPMSAMPLE, dst: DXPMSAMPLE) -> DXPMSAMPLE {
    // Source-under-destination is equivalent to destination-over-source.
    pm_over(dst, src)
}

#[inline]
fn read_sample(ptr: *const DXPMSAMPLE, idx: usize) -> DXPMSAMPLE {
    let mut b = [0u8; 4];
    unsafe {
        std::ptr::copy_nonoverlapping((ptr as *const u8).add(idx * 4), b.as_mut_ptr(), 4);
    }
    DXPMSAMPLE {
        Blue: b[0],
        Green: b[1],
        Red: b[2],
        Alpha: b[3],
    }
}

#[inline]
fn write_sample(ptr: *mut DXPMSAMPLE, idx: usize, s: DXPMSAMPLE) {
    let b = [s.Blue, s.Green, s.Red, s.Alpha];
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr(), (ptr as *mut u8).add(idx * 4), 4);
    }
}

unsafe extern "win64" fn dx_const_over_array(
    p_dest: *mut DXPMSAMPLE,
    val: *const DXPMSAMPLE,
    count: DWORD,
) {
    if p_dest.is_null() || val.is_null() || count == 0 {
        return;
    }
    let src = read_sample(val, 0);
    if src.Alpha == 0 {
        return;
    }
    for i in 0..(count as usize) {
        let dst = read_sample(p_dest, i);
        write_sample(p_dest, i, pm_over(src, dst));
    }
}

unsafe extern "win64" fn dx_const_under_array(
    p_dest: *mut DXPMSAMPLE,
    val: *const DXPMSAMPLE,
    count: DWORD,
) {
    if p_dest.is_null() || val.is_null() || count == 0 {
        return;
    }
    let src = read_sample(val, 0);
    for i in 0..(count as usize) {
        let dst = read_sample(p_dest, i);
        write_sample(p_dest, i, pm_under(src, dst));
    }
}

unsafe extern "win64" fn dx_over_array(
    p_dest: *mut DXPMSAMPLE,
    p_src: *const DXPMSAMPLE,
    count: DWORD,
) {
    if p_dest.is_null() || p_src.is_null() || count == 0 {
        return;
    }
    for i in 0..(count as usize) {
        let src = read_sample(p_src, i);
        let dst = read_sample(p_dest, i);
        write_sample(p_dest, i, pm_over(src, dst));
    }
}

unsafe extern "win64" fn dx_dither_array(p_desc: *const DXDITHERDESC) {
    if p_desc.is_null() {
        return;
    }
    let desc = p_desc.read_unaligned();
    if desc.pSamples.is_null() || desc.cSamples == 0 {
        return;
    }
    let row = (desc.y as usize) & 3;
    for i in 0..(desc.cSamples as usize) {
        let s = read_sample(desc.pSamples, i);
        let col = ((desc.x as usize).wrapping_add(i)) & 3;
        let threshold = BAYER_4X4[row][col] as u16;
        let dithered = match desc.DestSurfaceFmt {
            DXPF_RGB565 => {
                let r = (((s.Red as u16) + (threshold >> 1)).min(255) & 0xF8) as u8;
                let g = (((s.Green as u16) + (threshold >> 2)).min(255) & 0xFC) as u8;
                let b = (((s.Blue as u16) + (threshold >> 1)).min(255) & 0xF8) as u8;
                DXPMSAMPLE { Blue: b, Green: g, Red: r, Alpha: s.Alpha }
            }
            DXPF_RGB555 | DXPF_ARGB1555 => {
                let r = (((s.Red as u16) + (threshold >> 1)).min(255) & 0xF8) as u8;
                let g = (((s.Green as u16) + (threshold >> 1)).min(255) & 0xF8) as u8;
                let b = (((s.Blue as u16) + (threshold >> 1)).min(255) & 0xF8) as u8;
                let a = if desc.DestSurfaceFmt == DXPF_ARGB1555 {
                    if s.Alpha >= 128 { 0xFF } else { 0x00 }
                } else {
                    s.Alpha
                };
                DXPMSAMPLE { Blue: b, Green: g, Red: r, Alpha: a }
            }
            DXPF_RGB32 => DXPMSAMPLE {
                Blue: s.Blue,
                Green: s.Green,
                Red: s.Red,
                Alpha: 0xFF,
            },
            _ => s,
        };
        write_sample(desc.pSamples, i, dithered);
    }
}

unsafe extern "win64" fn dx_linear_interpolate_array(
    p_src: *const DXPMSAMPLE,
    p_info: *const DXLIMAPINFO,
    p_dest: *mut DXPMSAMPLE,
    count: DWORD,
) {
    if p_src.is_null() || p_info.is_null() || p_dest.is_null() || count == 0 {
        return;
    }
    for i in 0..(count as usize) {
        let info = p_info.add(i).read_unaligned();
        let idx = info.Index as usize;
        let w = info.Weight as u32;
        let s0 = read_sample(p_src, idx);
        let out = if w == 0 {
            s0
        } else {
            let s1 = read_sample(p_src, idx + 1);
            let inv = 255 - w;
            let lerp = |a: u8, b: u8| -> u8 {
                (((a as u32) * inv + (b as u32) * w + 127) / 255).min(255) as u8
            };
            DXPMSAMPLE {
                Blue: lerp(s0.Blue, s1.Blue),
                Green: lerp(s0.Green, s1.Green),
                Red: lerp(s0.Red, s1.Red),
                Alpha: lerp(s0.Alpha, s1.Alpha),
            }
        };
        write_sample(p_dest, i, out);
    }
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "?DXConstOverArray@@YAXPEAVDXPMSAMPLE@@AEBV1@K@Z",
        ptr: crate::Ptr(dx_const_over_array as *const ()),
    },
    crate::Export {
        name: "?DXConstUnderArray@@YAXPEAVDXPMSAMPLE@@AEBV1@K@Z",
        ptr: crate::Ptr(dx_const_under_array as *const ()),
    },
    crate::Export {
        name: "?DXDitherArray@@YAXPEBUDXDITHERDESC@@@Z",
        ptr: crate::Ptr(dx_dither_array as *const ()),
    },
    crate::Export {
        name: "?DXLinearInterpolateArray@@YAXPEBVDXBASESAMPLE@@PEAUDXLIMAPINFO@@PEAV1@K@Z",
        ptr: crate::Ptr(dx_linear_interpolate_array as *const ()),
    },
    crate::Export {
        name: "?DXOverArray@@YAXPEAVDXPMSAMPLE@@PEBV1@K@Z",
        ptr: crate::Ptr(dx_over_array as *const ()),
    },
    crate::Export {
        name: "?DXOverArrayMMX@@YAXPEAVDXPMSAMPLE@@PEBV1@K@Z",
        ptr: crate::Ptr(dx_over_array as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllEnumClassObjects(
    _index: DWORD,
    pclsid: *mut Guid,
    ppunk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppunk);
    if pclsid.is_null() || ppunk.is_null() {
        return E_POINTER;
    }
    S_FALSE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if ppv.is_null() {
        return E_POINTER;
    }
    CLASS_E_CLASSNOTAVAILABLE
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
    fn exports_present_in_dxtrans_table() {
        for sym in [
            "?DXConstOverArray@@YAXPEAVDXPMSAMPLE@@AEBV1@K@Z",
            "?DXConstUnderArray@@YAXPEAVDXPMSAMPLE@@AEBV1@K@Z",
            "?DXDitherArray@@YAXPEBUDXDITHERDESC@@@Z",
            "?DXLinearInterpolateArray@@YAXPEBVDXBASESAMPLE@@PEAUDXLIMAPINFO@@PEAV1@K@Z",
            "?DXOverArray@@YAXPEAVDXPMSAMPLE@@PEBV1@K@Z",
            "?DXOverArrayMMX@@YAXPEAVDXPMSAMPLE@@PEBV1@K@Z",
            "DllCanUnloadNow",
            "DllEnumClassObjects",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("dxtrans.dll", sym).is_some(),
                "missing dxtrans.dll!{sym}"
            );
        }
    }

    #[test]
    fn premultiplied_compositing_dither_and_interpolate() {
        unsafe {
            // 50% red premultiplied over opaque blue
            let src = DXPMSAMPLE { Blue: 0, Green: 0, Red: 128, Alpha: 128 };
            let mut dst = [DXPMSAMPLE { Blue: 255, Green: 0, Red: 0, Alpha: 255 }; 2];
            dx_const_over_array(dst.as_mut_ptr(), &src, 2);
            assert_eq!(dst[0].Red, 128);
            assert_eq!(dst[0].Blue, 127);
            assert_eq!(dst[0].Alpha, 255);

            // ConstUnder opaque dest leaves dest unchanged, transparent dest takes src
            let mut dst2 = [
                DXPMSAMPLE { Blue: 10, Green: 20, Red: 30, Alpha: 255 },
                DXPMSAMPLE { Blue: 0, Green: 0, Red: 0, Alpha: 0 },
            ];
            dx_const_under_array(dst2.as_mut_ptr(), &src, 2);
            assert_eq!(dst2[0], DXPMSAMPLE { Blue: 10, Green: 20, Red: 30, Alpha: 255 });
            assert_eq!(dst2[1], src);

            // In-place dither to RGB565 (24-byte DXDITHERDESC)
            let mut sample = [
                DXPMSAMPLE { Blue: 3, Green: 255, Red: 255, Alpha: 200 },
                DXPMSAMPLE { Blue: 4, Green: 129, Red: 201, Alpha: 255 },
            ];
            let desc = DXDITHERDESC {
                pSamples: sample.as_mut_ptr(),
                cSamples: 2,
                x: 0,
                y: 0,
                DestSurfaceFmt: DXPF_RGB565,
            };
            assert_eq!(std::mem::size_of_val(&desc), 24);
            dx_dither_array(&desc);
            // At (0,0): threshold=0 -> B=3&0xF8=0, G=255&0xFC=252, R=255&0xF8=248, Alpha preserved
            assert_eq!(sample[0], DXPMSAMPLE { Blue: 0, Green: 252, Red: 248, Alpha: 200 });
            // At (1,0): threshold=8 -> threshold>>1=4: B=(4+4)&0xF8=8, R=(201+4)&0xF8=200
            assert_eq!(sample[1].Blue, 8);
            assert_eq!(sample[1].Red, 200);

            // Per-sample 8-byte DXLIMAPINFO array interpolation (must not overwrite pInfo)
            let line = [
                DXPMSAMPLE { Blue: 0, Green: 0, Red: 0, Alpha: 0 },
                DXPMSAMPLE { Blue: 200, Green: 100, Red: 50, Alpha: 254 },
            ];
            let info = [
                DXLIMAPINFO { IndexFrac: 0.5, Index: 0, Weight: 128, _pad: 0 },
                DXLIMAPINFO { IndexFrac: 1.0, Index: 1, Weight: 0, _pad: 0 },
            ];
            let info_snapshot = info;
            assert_eq!(std::mem::size_of::<DXLIMAPINFO>(), 8);
            let mut interp_out = [DXPMSAMPLE::default(); 2];
            dx_linear_interpolate_array(line.as_ptr(), info.as_ptr(), interp_out.as_mut_ptr(), 2);
            assert_eq!(interp_out[0], DXPMSAMPLE { Blue: 100, Green: 50, Red: 25, Alpha: 127 });
            // Weight == 0 at last element reads only line[1] without OOB read
            assert_eq!(interp_out[1], line[1]);
            // Caller DXLIMAPINFO array must remain untouched
            assert_eq!(info, info_snapshot);

            // COM server checks
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            let mut ppv: *mut c_void = std::ptr::null_mut();
            let g = Guid::from_bytes([0u8; 16]);
            assert_eq!(DllGetClassObject(&g, &g, &mut ppv), CLASS_E_CLASSNOTAVAILABLE);
            assert!(ppv.is_null());
        }
    }
}
