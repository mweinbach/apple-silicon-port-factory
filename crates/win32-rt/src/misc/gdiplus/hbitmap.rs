//! Snapshot a GDI bitmap at its native depth. See Wine 12.0-rc2
//! dlls/gdiplus/{image,tests/image}.c, GdipCreateBitmapFromHBITMAP.
//! Copyright (C) 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32;

// A BITMAPINFOHEADER and enough room for the largest RGBQUAD table. GDI
// returns DDBs and DIB sections in the same top-down, DWORD-aligned layout.
// The source's color table wins over the API's optional logical HPALETTE.
pub(super) unsafe fn snapshot(hbm: usize) -> Result<GpImageObj, GpStatus> {
    let mut info = [0u32; 10 + 256];
    info[0] = 40;
    let header = info.as_mut_ptr().cast::<u8>();
    if gdi32::GetDIBits(0, hbm, 0, 0, std::ptr::null_mut(), header, 0) == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let (width, height, bpp) = (info[1], (info[2] as i32).unsigned_abs(), info[3] >> 16);
    if width == 0 || height == 0 || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let stride = aligned_stride(width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(height as usize)
        .filter(|&len| len <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(size, 0);
    info[2] = (-(height as i32)) as u32;
    // Ask for the native 16-bit masks. Other depths use conventional RGB.
    info[4] = if bpp == 16 { 3 } else { 0 };
    if gdi32::GetDIBits(0, hbm, 0, height, bytes.as_mut_ptr(), header, 0) != height as i32 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let format = match bpp {
        1 => PIXEL_FORMAT_1BPP_INDEXED,
        4 => PIXEL_FORMAT_4BPP_INDEXED,
        8 => PIXEL_FORMAT_8BPP_INDEXED,
        16 => match &info[10..13] {
            [0x7c00, 0x03e0, 0x001f] => PIXEL_FORMAT_16BPP_RGB555,
            [0xf800, 0x07e0, 0x001f] => PIXEL_FORMAT_16BPP_RGB565,
            _ => return Err(STATUS_INVALID_PARAMETER),
        },
        24 => PIXEL_FORMAT_24BPP_RGB,
        32 => {
            // An HBITMAP has no GDI+ alpha plane, even when the backing
            // DIB's high bytes happen to contain nonzero values.
            for pixel in bytes.chunks_exact_mut(4) {
                pixel[3] = 0xff;
            }
            PIXEL_FORMAT_32BPP_RGB
        }
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    let mut img = GpImageObj::new(
        width,
        height,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    );
    if bpp <= 8 {
        let colors = &info[10..10 + (1usize << bpp)];
        img.palette = palette::Palette {
            flags: 0,
            entries: Arc::new(colors.iter().map(|&v| v | 0xff00_0000).collect()),
        };
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    unsafe fn section(header: &[u32], pixels: &[u8]) -> (usize, *mut u8) {
        let mut raw = ptr::null_mut();
        let hbm =
            gdi32::CreateDIBSection(0, header.as_ptr().cast(), 0, &mut raw, ptr::null_mut(), 0);
        assert_ne!(hbm, 0);
        assert!(!raw.is_null());
        ptr::copy_nonoverlapping(pixels.as_ptr(), raw.cast(), pixels.len());
        (hbm, raw.cast())
    }

    #[test]
    fn hbitmap_retains_dib_palette_indices_and_is_independent_of_the_source() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            // Only four colors are declared. Entries 1 and 2 are aliases
            // so a conversion to BGRA and back would lose the second index.
            let header = [
                40,
                2,
                2,
                0x0008_0001,
                0,
                0,
                0,
                0,
                4,
                0,
                0,
                0x0033_2211,
                0x0033_2211,
                0x00f0_0102,
            ];
            let (hbm, bits) = section(&header, &[1, 0, 0, 0, 2, 3, 0, 0]);
            let pal = [0x0002_0300u32, 0x00123456, 0x00654321];
            let hpal = gdi32::CreatePalette(pal.as_ptr().cast());
            assert_ne!(hpal, 0);
            let mut image = ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromHBITMAP(hbm, hpal, &mut image),
                STATUS_OK
            );
            assert_ne!(gdi32::DeleteObject(hpal), 0);
            let mut fmt = 0;
            assert_eq!(GdipGetImagePixelFormat(image, &mut fmt), STATUS_OK);
            assert_eq!(fmt, PIXEL_FORMAT_8BPP_INDEXED);
            let mut table = [0u32; 258];
            assert_eq!(
                GdipGetImagePalette(
                    image,
                    table.as_mut_ptr(),
                    std::mem::size_of_val(&table) as i32
                ),
                STATUS_OK
            );
            assert_eq!(
                &table[..6],
                &[0, 256, 0xff000000, 0xff332211, 0xff332211, 0xfff00102]
            );
            let mut output = 0;
            assert_eq!(GdipBitmapGetPixel(image, 1, 0, &mut output), STATUS_OK);
            assert_eq!(output, 0xfff00102);
            let entry = get_image(image).unwrap();
            let img = entry.lock().unwrap();
            let PixelBacking::Owned { bytes, stride } = &img.backing else {
                panic!("bitmap must own pixels")
            };
            assert_eq!(*stride, 4);
            assert_eq!(&bytes[..2], &[2, 3]);
            assert_eq!(&bytes[4..6], &[1, 0]);
            drop(img);
            bits.add(4).write(3);
            assert_ne!(gdi32::DeleteObject(hbm), 0);
            assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut output), STATUS_OK);
            assert_eq!(output, 0xff332211);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromHBITMAP(hbm, 0, &mut image),
                STATUS_INVALID_PARAMETER
            );
            assert!(image.is_null());
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn hbitmap_preserves_monochrome_ddbs_rgb_bitfields_and_bgr24() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hbm = gdi32::CreateBitmap(3, 1, 1, 1, [0xa0u8, 0].as_ptr());
            assert_ne!(hbm, 0);
            let mut image = ptr::null_mut();
            let mut color = 0;
            let mut format = 0;
            assert_eq!(GdipCreateBitmapFromHBITMAP(hbm, 0, &mut image), STATUS_OK);
            assert_ne!(gdi32::DeleteObject(hbm), 0);
            assert_eq!(GdipGetImagePixelFormat(image, &mut format), STATUS_OK);
            assert_eq!(format, PIXEL_FORMAT_1BPP_INDEXED);
            for (x, expected) in [(0, 0xffffffff), (1, 0xff000000), (2, 0xffffffff)] {
                assert_eq!(GdipBitmapGetPixel(image, x, 0, &mut color), STATUS_OK);
                assert_eq!(color, expected);
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);

            for (depth, masks, fmt, data, expected) in [
                (
                    16,
                    [0, 0, 0],
                    PIXEL_FORMAT_16BPP_RGB555,
                    [0, 0x7c, 0, 0],
                    0xffff0000,
                ),
                (
                    16,
                    [0xf800, 0x7e0, 0x1f],
                    PIXEL_FORMAT_16BPP_RGB565,
                    [0xe0, 7, 0, 0],
                    0xff00ff00,
                ),
                (
                    24,
                    [0, 0, 0],
                    PIXEL_FORMAT_24BPP_RGB,
                    [0x33, 0x22, 0x11, 0],
                    0xff112233,
                ),
                (
                    32,
                    [0, 0, 0],
                    PIXEL_FORMAT_32BPP_RGB,
                    [0x33, 0x22, 0x11, 1],
                    0xff112233,
                ),
            ] {
                let compression = if masks[0] != 0 { 3 } else { 0 };
                let mut header = [
                    40,
                    1,
                    u32::MAX,
                    (depth << 16) | 1,
                    compression,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ];
                header[10..].copy_from_slice(&masks);
                let (hbm, _) = section(&header, &data);
                assert_eq!(GdipCreateBitmapFromHBITMAP(hbm, 0, &mut image), STATUS_OK);
                assert_ne!(gdi32::DeleteObject(hbm), 0);
                assert_eq!(GdipGetImagePixelFormat(image, &mut format), STATUS_OK);
                assert_eq!(format, fmt);
                assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut color), STATUS_OK);
                assert_eq!(color, expected);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }
}
