// Ported from Wine 11.23 dlls/wing32/ (LGPL-2.1-or-later)
//! `wing32.dll`: Microsoft WinG 1.0 fast DIB / offscreen DC graphics library
//! backed by `crate::misc::gdi32`.

#![allow(non_camel_case_types, non_snake_case)]

use crate::misc::gdi32;
use crate::types::{BOOL, DWORD, FALSE, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;
const COLORONCOLOR: i32 = 3;
const SRCCOPY: u32 = 0x00CC_0020;
const DEFAULT_PALETTE: i32 = 15;
const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;

/// 4-byte Win32 `RGBQUAD` entry (`[B, G, R, Reserved]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RgbQuad([u8; 4]);

struct WinGState {
    /// Per-DC 256-entry DIB color tables (for `WinGGetDIBColorTable` / `WinGSetDIBColorTable`).
    dc_palettes: HashMap<usize, [RgbQuad; 256]>,
    /// Per-HBITMAP initial color table captured on `WinGCreateBitmap`.
    bmp_palettes: HashMap<usize, ([RgbQuad; 256], usize)>,
}

fn state() -> &'static Mutex<WinGState> {
    static STATE: OnceLock<Mutex<WinGState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(WinGState {
            dc_palettes: HashMap::new(),
            bmp_palettes: HashMap::new(),
        })
    })
}

/// Build the standard 256-entry Windows halftone palette (`[B, G, R, 0]`):
/// 20 static system colors (indices 0..10 and 246..256) + 6x6x6 RGB color cube
/// + grayscale ramp.
fn default_halftone_entries() -> [RgbQuad; 256] {
    let mut pal = [RgbQuad([0, 0, 0, 0]); 256];
    // Lower 10 system colors (RGB -> BGR0)
    const SYS_LO: [[u8; 3]; 10] = [
        [0x00, 0x00, 0x00],
        [0x80, 0x00, 0x00],
        [0x00, 0x80, 0x00],
        [0x80, 0x80, 0x00],
        [0x00, 0x00, 0x80],
        [0x80, 0x00, 0x80],
        [0x00, 0x80, 0x80],
        [0xC0, 0xC0, 0xC0],
        [0xC0, 0xDC, 0xC0],
        [0xA6, 0xCA, 0xF0],
    ];
    for (i, rgb) in SYS_LO.iter().enumerate() {
        pal[i] = RgbQuad([rgb[2], rgb[1], rgb[0], 0]);
    }
    // 6x6x6 halftone color cube at indices 10..226
    const LEVELS: [u8; 6] = [0x00, 0x33, 0x66, 0x99, 0xCC, 0xFF];
    let mut idx = 10;
    for &r in &LEVELS {
        for &g in &LEVELS {
            for &b in &LEVELS {
                if idx < 246 {
                    pal[idx] = RgbQuad([b, g, r, 0]);
                    idx += 1;
                }
            }
        }
    }
    // Grayscale ramp at indices 226..246
    for i in 0..20usize {
        let v = ((i + 1) * 255 / 21) as u8;
        pal[226 + i] = RgbQuad([v, v, v, 0]);
    }
    // Upper 10 system colors (246..256)
    const SYS_HI: [[u8; 3]; 10] = [
        [0xFF, 0xFB, 0xF0],
        [0xA0, 0xA0, 0xA4],
        [0x80, 0x80, 0x80],
        [0xFF, 0x00, 0x00],
        [0x00, 0xFF, 0x00],
        [0xFF, 0xFF, 0x00],
        [0x00, 0x00, 0xFF],
        [0xFF, 0x00, 0xFF],
        [0x00, 0xFF, 0xFF],
        [0xFF, 0xFF, 0xFF],
    ];
    for (i, rgb) in SYS_HI.iter().enumerate() {
        pal[246 + i] = RgbQuad([rgb[2], rgb[1], rgb[0], 0]);
    }
    pal
}

fn is_valid_dc(hdc: usize) -> bool {
    if hdc == 0 {
        return false;
    }
    let ty = unsafe { gdi32::GetObjectType(hdc) };
    ty == OBJ_DC || ty == OBJ_MEMDC
}

pub unsafe extern "win64" fn WinGCreateDC() -> usize {
    let hdc = gdi32::CreateCompatibleDC(0);
    if hdc != 0 {
        if let Ok(mut st) = state().lock() {
            st.dc_palettes.insert(hdc, default_halftone_entries());
        }
    }
    hdc
}

pub unsafe extern "win64" fn WinGRecommendDIBFormat(bmi: *mut u8) -> BOOL {
    if bmi.is_null() {
        return FALSE;
    }
    // Write a 40-byte BITMAPINFOHEADER matching Wine's recommended 320x1 8bpp BI_RGB format.
    let mut hdr = [0u8; 40];
    hdr[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    hdr[4..8].copy_from_slice(&320i32.to_le_bytes()); // biWidth
    hdr[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight
    hdr[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    hdr[14..16].copy_from_slice(&8u16.to_le_bytes()); // biBitCount
    hdr[16..20].copy_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    // biSizeImage, biXPelsPerMeter, biYPelsPerMeter, biClrUsed, biClrImportant = 0
    std::ptr::copy_nonoverlapping(hdr.as_ptr(), bmi, 40);
    TRUE
}

pub unsafe extern "win64" fn WinGCreateBitmap(
    hdc: usize,
    bmi: *const u8,
    bits: *mut *mut c_void,
) -> usize {
    let hbmp = gdi32::CreateDIBSection(hdc, bmi, DIB_RGB_COLORS, bits, std::ptr::null_mut(), 0);
    if hbmp == 0 || bmi.is_null() {
        return hbmp;
    }

    // Capture the color table for palettized DIBs (1/4/8 bpp) if present in BITMAPINFO.
    let bi_size = (bmi as *const u32).read_unaligned() as usize;
    if bi_size >= 40 {
        let bpp = (bmi.add(14) as *const u16).read_unaligned();
        let clr_used = (bmi.add(32) as *const u32).read_unaligned() as usize;
        if matches!(bpp, 1 | 4 | 8) {
            let max_entries = 1usize << bpp;
            let count = if clr_used == 0 {
                max_entries
            } else {
                clr_used.min(max_entries)
            };
            let mut entries = default_halftone_entries();
            let colors_ptr = bmi.add(bi_size);
            for (i, slot) in entries.iter_mut().enumerate().take(count) {
                let mut quad = [0u8; 4];
                std::ptr::copy_nonoverlapping(colors_ptr.add(i * 4), quad.as_mut_ptr(), 4);
                *slot = RgbQuad(quad);
            }
            if let Ok(mut st) = state().lock() {
                st.bmp_palettes.insert(hbmp, (entries, count));
                if hdc != 0 {
                    st.dc_palettes.insert(hdc, entries);
                }
            }
        }
    }
    hbmp
}

pub unsafe extern "win64" fn WinGGetDIBPointer(hbmp: usize, bmi: *mut u8) -> *mut c_void {
    if hbmp == 0 {
        return std::ptr::null_mut();
    }
    // DIBSECTION on x64 is 104 bytes: BITMAP (32 bytes, bmBits @ offset 24) + BITMAPINFOHEADER (40 bytes @ offset 32) + ...
    let mut ds = [0u8; 104];
    let got = gdi32::GetObjectW(hbmp, ds.len() as i32, ds.as_mut_ptr());
    if got != ds.len() as i32 {
        return std::ptr::null_mut();
    }
    if !bmi.is_null() {
        std::ptr::copy_nonoverlapping(ds.as_ptr().add(32), bmi, 40);
    }
    let bits_addr = usize::from_le_bytes(ds[24..32].try_into().unwrap());
    bits_addr as *mut c_void
}

pub unsafe extern "win64" fn WinGSetDIBColorTable(
    hdc: usize,
    start: u32,
    count: u32,
    colors: *const u8,
) -> u32 {
    if !is_valid_dc(hdc) || colors.is_null() || start >= 256 || count == 0 {
        return 0;
    }
    let avail = (256 - start) as usize;
    let n = (count as usize).min(avail);
    let mut st = state().lock().unwrap();
    let table = st
        .dc_palettes
        .entry(hdc)
        .or_insert_with(default_halftone_entries);
    for i in 0..n {
        let mut quad = [0u8; 4];
        std::ptr::copy_nonoverlapping(colors.add(i * 4), quad.as_mut_ptr(), 4);
        table[start as usize + i] = RgbQuad(quad);
    }
    n as u32
}

pub unsafe extern "win64" fn WinGGetDIBColorTable(
    hdc: usize,
    start: u32,
    count: u32,
    colors: *mut u8,
) -> u32 {
    if !is_valid_dc(hdc) || colors.is_null() || start >= 256 || count == 0 {
        return 0;
    }
    let avail = (256 - start) as usize;
    let n = (count as usize).min(avail);
    let mut st = state().lock().unwrap();
    let table = st
        .dc_palettes
        .entry(hdc)
        .or_insert_with(default_halftone_entries);
    for i in 0..n {
        let quad = table[start as usize + i].0;
        std::ptr::copy_nonoverlapping(quad.as_ptr(), colors.add(i * 4), 4);
    }
    n as u32
}

pub unsafe extern "win64" fn WinGCreateHalftonePalette() -> usize {
    // Return a valid GDI palette handle recognized by gdi32::GetObjectType (OBJ_PAL)
    // and safely accepted by gdi32::DeleteObject.
    gdi32::GetStockObject(DEFAULT_PALETTE)
}

pub unsafe extern "win64" fn WinGCreateHalftoneBrush(
    _hdc: usize,
    color: DWORD,
    _dither_type: i32,
) -> usize {
    gdi32::CreateSolidBrush(color)
}

pub unsafe extern "win64" fn WinGStretchBlt(
    hdc_dst: usize,
    x_dst: i32,
    y_dst: i32,
    width_dst: i32,
    height_dst: i32,
    hdc_src: usize,
    x_src: i32,
    y_src: i32,
    width_src: i32,
    height_src: i32,
) -> BOOL {
    let old_mode = gdi32::SetStretchBltMode(hdc_dst, COLORONCOLOR);
    let ret = gdi32::StretchBlt(
        hdc_dst, x_dst, y_dst, width_dst, height_dst, hdc_src, x_src, y_src, width_src, height_src,
        SRCCOPY,
    );
    if old_mode != 0 {
        gdi32::SetStretchBltMode(hdc_dst, old_mode);
    }
    ret
}

pub unsafe extern "win64" fn WinGBitBlt(
    hdc_dst: usize,
    x_dst: i32,
    y_dst: i32,
    width: i32,
    height: i32,
    hdc_src: usize,
    x_src: i32,
    y_src: i32,
) -> BOOL {
    gdi32::BitBlt(
        hdc_dst, x_dst, y_dst, width, height, hdc_src, x_src, y_src, SRCCOPY,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_wing32_table() {
        for sym in [
            "WinGBitBlt",
            "WinGCreateBitmap",
            "WinGCreateDC",
            "WinGCreateHalftoneBrush",
            "WinGCreateHalftonePalette",
            "WinGGetDIBColorTable",
            "WinGGetDIBPointer",
            "WinGRecommendDIBFormat",
            "WinGSetDIBColorTable",
            "WinGStretchBlt",
        ] {
            assert!(
                crate::lookup("wing32.dll", sym).is_some(),
                "missing wing32.dll!{sym}"
            );
        }
    }

    #[test]
    fn recommend_format_and_dib_pointer_roundtrip() {
        unsafe {
            assert_eq!(WinGRecommendDIBFormat(std::ptr::null_mut()), FALSE);

            // Use unaligned buffer offset +1 to verify unaligned safety.
            let mut raw = [0u8; 64];
            let bmi = raw.as_mut_ptr().add(1);
            assert_eq!(WinGRecommendDIBFormat(bmi), TRUE);
            assert_eq!((bmi as *const u32).read_unaligned(), 40);
            assert_eq!((bmi.add(4) as *const i32).read_unaligned(), 320);
            assert_eq!((bmi.add(8) as *const i32).read_unaligned(), 1);
            assert_eq!((bmi.add(12) as *const u16).read_unaligned(), 1);
            assert_eq!((bmi.add(14) as *const u16).read_unaligned(), 8);
            assert_eq!((bmi.add(16) as *const u32).read_unaligned(), BI_RGB);

            let dc = WinGCreateDC();
            assert_ne!(dc, 0);

            // Mirror Wine's wing32 test: 1x1 24bpp DIB.
            let mut bmi24 = [0u8; 40];
            bmi24[0..4].copy_from_slice(&40u32.to_le_bytes());
            bmi24[4..8].copy_from_slice(&1i32.to_le_bytes());
            bmi24[8..12].copy_from_slice(&1i32.to_le_bytes());
            bmi24[12..14].copy_from_slice(&1u16.to_le_bytes());
            bmi24[14..16].copy_from_slice(&24u16.to_le_bytes());
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = WinGCreateBitmap(dc, bmi24.as_ptr(), &mut bits);
            assert_ne!(bmp, 0);
            assert!(!bits.is_null());

            assert!(WinGGetDIBPointer(0, std::ptr::null_mut()).is_null());
            assert_eq!(WinGGetDIBPointer(bmp, std::ptr::null_mut()), bits);

            let mut out_bmi = [0u8; 40];
            assert_eq!(WinGGetDIBPointer(bmp, out_bmi.as_mut_ptr()), bits);
            assert_eq!(u32::from_le_bytes(out_bmi[0..4].try_into().unwrap()), 40);
            assert_eq!(i32::from_le_bytes(out_bmi[4..8].try_into().unwrap()), 1);
            assert_eq!(u16::from_le_bytes(out_bmi[14..16].try_into().unwrap()), 24);

            assert_eq!(gdi32::DeleteObject(bmp), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn color_table_palette_brush_and_blts() {
        unsafe {
            let src_dc = WinGCreateDC();
            let dst_dc = WinGCreateDC();
            assert_ne!(src_dc, 0);
            assert_ne!(dst_dc, 0);

            // Color table set & get
            let input: [u8; 8] = [0x11, 0x22, 0x33, 0x00, 0x44, 0x55, 0x66, 0x00];
            assert_eq!(WinGSetDIBColorTable(src_dc, 4, 2, input.as_ptr()), 2);
            let mut output = [0u8; 8];
            assert_eq!(WinGGetDIBColorTable(src_dc, 4, 2, output.as_mut_ptr()), 2);
            assert_eq!(output, input);
            assert_eq!(WinGGetDIBColorTable(0, 0, 1, output.as_mut_ptr()), 0);

            // Halftone palette & brush
            let hpal = WinGCreateHalftonePalette();
            assert_ne!(hpal, 0);
            assert_eq!(gdi32::GetObjectType(hpal), 5 /* OBJ_PAL */);
            assert_eq!(gdi32::DeleteObject(hpal), TRUE);

            let hbr = WinGCreateHalftoneBrush(dst_dc, 0x0012_3456, 0);
            assert_ne!(hbr, 0);
            assert_eq!(gdi32::DeleteObject(hbr), TRUE);

            // Create two 2x2 32bpp DIBs, write a pixel in src, blit to dst.
            let mut bmi = [0u8; 40];
            bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
            bmi[4..8].copy_from_slice(&2i32.to_le_bytes());
            bmi[8..12].copy_from_slice(&(-2i32).to_le_bytes()); // top-down
            bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
            bmi[14..16].copy_from_slice(&32u16.to_le_bytes());

            let mut src_bits: *mut c_void = std::ptr::null_mut();
            let mut dst_bits: *mut c_void = std::ptr::null_mut();
            let src_bmp = WinGCreateBitmap(src_dc, bmi.as_ptr(), &mut src_bits);
            let dst_bmp = WinGCreateBitmap(dst_dc, bmi.as_ptr(), &mut dst_bits);
            assert_ne!(src_bmp, 0);
            assert_ne!(dst_bmp, 0);

            let old_src = gdi32::SelectObject(src_dc, src_bmp);
            let old_dst = gdi32::SelectObject(dst_dc, dst_bmp);

            // Fill pixel (0,0) with BGRA = [0xAA, 0xBB, 0xCC, 0xFF]
            let px: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xFF];
            std::ptr::copy_nonoverlapping(px.as_ptr(), src_bits as *mut u8, 4);

            assert_eq!(WinGBitBlt(dst_dc, 0, 0, 2, 2, src_dc, 0, 0), TRUE);
            let mut got = [0u8; 4];
            std::ptr::copy_nonoverlapping(dst_bits as *const u8, got.as_mut_ptr(), 4);
            assert_eq!(&got[0..3], &[0xAA, 0xBB, 0xCC]);

            assert_eq!(WinGStretchBlt(dst_dc, 0, 0, 2, 2, src_dc, 0, 0, 1, 1), TRUE);
            std::ptr::copy_nonoverlapping((dst_bits as *const u8).add(4), got.as_mut_ptr(), 4);
            assert_eq!(&got[0..3], &[0xAA, 0xBB, 0xCC]);

            gdi32::SelectObject(src_dc, old_src);
            gdi32::SelectObject(dst_dc, old_dst);
            gdi32::DeleteObject(src_bmp);
            gdi32::DeleteObject(dst_bmp);
            gdi32::DeleteDC(src_dc);
            gdi32::DeleteDC(dst_dc);
        }
    }
}
