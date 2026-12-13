//! Single-frame PNG and BMP output using the runtime's WIC storage formats.
//! See Wine 12.0-rc2 dlls/gdiplus/image.c and dlls/windowscodecs/libpng.c,
//! copyright (C) 2007 Google (Evan Stade), 2016 Dmitry Timoshkov,
//! 2020 Esme Povirk and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::windowscodecs as wic;

pub(super) fn encode(image: Handle, codec: &CodecDesc) -> ResultOf<Option<Vec<u8>>> {
    if !matches!(codec.format_id, IMAGE_FORMAT_PNG | IMAGE_FORMAT_BMP) {
        return Ok(None);
    }
    let Some(entry) = get_image(image) else {
        // Vector images are rasterized by the regular bitmap encoder.
        return Ok(None);
    };
    let img = entry.lock().unwrap_or_else(|e| e.into_inner());
    if img.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let png = codec.format_id == IMAGE_FORMAT_PNG;
    let (format, output_bytes) = match (png, img.format) {
        (false, PIXEL_FORMAT_16BPP_RGB555) => (wic::GUID_WICPixelFormat16bppBGR555, 2),
        (false, PIXEL_FORMAT_32BPP_RGB) => (wic::GUID_WICPixelFormat32bppBGR, 4),
        (_, PIXEL_FORMAT_24BPP_RGB) => (wic::GUID_WICPixelFormat24bppBGR, 3),
        (true, PIXEL_FORMAT_32BPP_RGB | PIXEL_FORMAT_16BPP_RGB555 | PIXEL_FORMAT_16BPP_RGB565) => {
            (wic::GUID_WICPixelFormat24bppBGR, 3)
        }
        (
            true,
            PIXEL_FORMAT_32BPP_ARGB | PIXEL_FORMAT_32BPP_PARGB | PIXEL_FORMAT_16BPP_ARGB1555,
        ) => (wic::GUID_WICPixelFormat32bppBGRA, 4),
        (true, PIXEL_FORMAT_48BPP_RGB) => (wic::GUID_WICPixelFormat48bppRGB, 6),
        (true, PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB) => {
            (wic::GUID_WICPixelFormat64bppRGBA, 8)
        }
        _ => return Ok(None),
    };
    let (width, height) = (img.width, img.height);
    let (xres, yres) = (f64::from(img.xres), f64::from(img.yres));
    let properties = img.properties.clone();
    let stride = width as usize * output_bytes;
    let size = stride
        .checked_mul(height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let bpp = pixel_format_bpp(img.format).ok_or(STATUS_INVALID_PARAMETER)?;
    let packed = min_row_bytes(width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut source = vec![0u8; packed];
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    pixels.resize(size, 0);
    for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
        if !read_scanline(&img, y as u32, packed, &mut source) {
            return Err(STATUS_GENERIC_ERROR);
        }
        match img.format {
            PIXEL_FORMAT_48BPP_RGB | PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => {
                // GDI+ stores BGRA words. WIC expects straight RGBA words
                // even if the source used premultiplied alpha.
                for (x, output) in row.chunks_exact_mut(output_bytes).enumerate() {
                    let [b, g, r, a] =
                        convert::read_wide(img.format, &source, x).ok_or(STATUS_GENERIC_ERROR)?;
                    for (dst, channel) in output.chunks_exact_mut(2).zip([r, g, b, a]) {
                        dst.copy_from_slice(&channel.to_le_bytes());
                    }
                }
            }
            PIXEL_FORMAT_24BPP_RGB | PIXEL_FORMAT_32BPP_ARGB => row.copy_from_slice(&source),
            PIXEL_FORMAT_16BPP_RGB555 | PIXEL_FORMAT_32BPP_RGB if !png => {
                row.copy_from_slice(&source)
            }
            _ => {
                for (x, output) in row.chunks_exact_mut(output_bytes).enumerate() {
                    let color = decode_pixel_from_row(img.format, &source, x)
                        .ok_or(STATUS_GENERIC_ERROR)?;
                    output.copy_from_slice(&color.to_le_bytes()[..output_bytes]);
                }
            }
        }
    }
    drop(img);

    let encoder = if png {
        wic::encode_png
    } else {
        wic::encode_bmp
    };
    let mut bytes = encoder(
        width,
        height,
        &format,
        stride as u32,
        &pixels,
        &[],
        xres,
        yres,
    )
    .map_err(|_| STATUS_GENERIC_ERROR)?;
    if png {
        properties::postencode_png(&mut bytes, &properties)?;
    }
    if bytes.len() > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_png_stream_keeps_rgb_and_alpha_words_from_negative_scan0() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let null: Handle = std::ptr::null_mut();
            for format in [
                PIXEL_FORMAT_48BPP_RGB,
                PIXEL_FORMAT_64BPP_ARGB,
                PIXEL_FORMAT_64BPP_PARGB,
            ] {
                let mut raw = [0xa5u8; 18];
                let scan0 = raw.as_mut_ptr().add(9);
                let first = [0x0003u16, 0x1233, 0xffff, 0x5555];
                let last = [0x7654u16, 0xfffe, 0x0102, 0xffff];
                assert!(convert::write_wide(format, &mut raw[9..17], 0, first));
                assert!(convert::write_wide(format, &mut raw[1..9], 0, last));
                let before = raw;
                let (mut image, mut stream) = (null, null);
                assert_eq!(
                    GdipCreateBitmapFromScan0(1, 2, -8, format, scan0, &mut image),
                    STATUS_OK
                );
                assert_eq!(
                    crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                    0
                );
                assert_eq!(
                    GdipSaveImageToStream(image, stream, &CLSID_PNG_CODEC, null),
                    STATUS_OK
                );
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                assert_eq!(raw, before);
                let bytes = streams::read_stream(stream).unwrap();
                assert_eq!(crate::com::com_call_release(stream), 0);
                let alpha = format != PIXEL_FORMAT_48BPP_RGB;
                assert_eq!(&bytes[24..26], &[16, if alpha { 6 } else { 2 }]);
                let frame = wic::decode_png(&bytes).unwrap().frames.pop().unwrap();
                let channels = if alpha { 4 } else { 3 };
                let mut expected = Vec::new();
                for [b, g, r, a] in [first, last] {
                    for word in [r, g, b, a].into_iter().take(channels) {
                        expected.extend_from_slice(&word.to_le_bytes());
                    }
                }
                assert_eq!(frame.pixels, expected);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn transparent_png_save_preserves_rgb_and_rejects_a_locked_bitmap() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let null: Handle = std::ptr::null_mut();
            let (mut image, mut stream) = (null, null);
            let format = PIXEL_FORMAT_32BPP_ARGB;
            let mut colors = [0x0011_2233u32, 0x017f_a620];
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 1, 8, format, colors.as_mut_ptr().cast(), &mut image),
                STATUS_OK
            );
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                0
            );
            let mut data: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(image, std::ptr::null(), 1, format, &mut data),
                STATUS_OK
            );
            assert_eq!(
                GdipSaveImageToStream(image, stream, &CLSID_PNG_CODEC, null),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(GdipBitmapUnlockBits(image, &mut data), STATUS_OK);
            assert_eq!(
                GdipSaveImageToStream(image, stream, &CLSID_PNG_CODEC, null),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            let mut loaded = null;
            assert_eq!(GdipLoadImageFromStream(stream, &mut loaded), STATUS_OK);
            assert_eq!(crate::com::com_call_release(stream), 0);
            for (x, expected) in colors.into_iter().enumerate() {
                let mut actual = 0;
                assert_eq!(
                    GdipBitmapGetPixel(loaded, x as i32, 0, &mut actual),
                    STATUS_OK
                );
                assert_eq!(actual, expected);
            }
            assert_eq!(GdipDisposeImage(loaded), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
