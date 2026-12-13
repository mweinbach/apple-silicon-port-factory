//! Preserve packed indices on BMP, PNG, GIF and TIFF saves. See Wine 12.0-rc2
//! dlls/gdiplus/image.c, encode_frame_wic, copyright (C) 2007 Google
//! (Evan Stade) and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::windowscodecs as wic;

pub(in super::super) fn encode_indexed(
    image: Handle,
    codec: &CodecDesc,
) -> Result<Option<Vec<u8>>, GpStatus> {
    encode_with_compression(image, codec, 1)
}

pub(in super::super) fn encode_with_compression(
    image: Handle,
    codec: &CodecDesc,
    compression: u16,
) -> Result<Option<Vec<u8>>, GpStatus> {
    if !matches!(
        codec.format_id,
        IMAGE_FORMAT_BMP | IMAGE_FORMAT_PNG | IMAGE_FORMAT_GIF | IMAGE_FORMAT_TIFF
    ) {
        return Ok(None);
    }
    let gif = codec.format_id == IMAGE_FORMAT_GIF;
    let Some(entry) = get_image(image) else {
        // Vector handles go through the normal rasterization path.
        return Ok(None);
    };
    let img = entry.lock().unwrap_or_else(|e| e.into_inner());
    let (format, depth) = match img.format {
        PIXEL_FORMAT_1BPP_INDEXED => (wic::GUID_WICPixelFormat1bppIndexed, 1),
        PIXEL_FORMAT_4BPP_INDEXED => (wic::GUID_WICPixelFormat4bppIndexed, 4),
        PIXEL_FORMAT_8BPP_INDEXED => (wic::GUID_WICPixelFormat8bppIndexed, 8),
        _ => return Ok(None),
    };
    if img.lock_state.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let colors = img.palette.entries.clone();
    if colors.is_empty() {
        return Err(STATUS_GENERIC_ERROR);
    }
    let tiff = codec.format_id == IMAGE_FORMAT_TIFF;
    // TIFF ColorMap cannot carry alpha. Keep ImageIO's RGBA path if the
    // source palette has transparency.
    if tiff
        && colors
            .iter()
            .take(1 << depth)
            .any(|argb| *argb >> 24 != 255)
    {
        return Ok(None);
    }
    let (width, height) = (img.width, img.height);
    let (xres, yres) = (f64::from(img.xres), f64::from(img.yres));
    let props = img.properties.clone();
    let mut histogram =
        (codec.format_id == IMAGE_FORMAT_PNG && props.has_png_histogram()).then(|| [0u32; 256]);
    let packed = min_row_bytes(width, depth).ok_or(STATUS_OUT_OF_MEMORY)?;
    let stride = if gif { width as usize } else { packed };
    if stride == 0 || height == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let size = stride
        .checked_mul(height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    pixels.resize(size, 0);
    // Take one snapshot while holding the bitmap lock, even on external
    // bottom-up scan0 buffers. Padding between rows belongs to the caller.
    for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
        if !read_scanline(&img, y as u32, packed, row) {
            return Err(STATUS_GENERIC_ERROR);
        }
        if gif {
            // GIF raster codes are complete indices, including for packed
            // source images. Expand without color matching or a second read.
            if depth != 8 {
                for x in (0..width as usize).rev() {
                    row[x] = indexed::get(img.format, row, x).ok_or(STATUS_GENERIC_ERROR)?;
                }
            }
        } else if colors.len() < (1 << depth) || histogram.is_some() {
            for x in 0..width as usize {
                let index =
                    usize::from(indexed::get(img.format, row, x).ok_or(STATUS_GENERIC_ERROR)?);
                if index >= colors.len() {
                    return Err(STATUS_GENERIC_ERROR);
                }
                if let Some(counts) = &mut histogram {
                    counts[index] = counts[index].checked_add(1).ok_or(STATUS_OUT_OF_MEMORY)?;
                }
            }
        }
    }
    drop(img);

    if gif {
        return gif::encode(width, height, &pixels, &colors, yres / xres, &props);
    }
    if tiff {
        return properties::encode_indexed_tiff(
            [width, height],
            depth,
            pixels,
            &colors,
            [xres, yres],
            &props,
            compression,
        )
        .map(Some);
    }
    let encode = if codec.format_id == IMAGE_FORMAT_BMP {
        wic::encode_bmp
    } else {
        wic::encode_png
    };
    let mut data = encode(
        width,
        height,
        &format,
        stride as u32,
        &pixels,
        &colors,
        xres,
        yres,
    )
    .map_err(|_| STATUS_GENERIC_ERROR)?;
    if data.len() > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if let Some(counts) = &histogram {
        let count = colors.len().min(1 << depth);
        properties::postencode_indexed_png(&mut data, &props, Some(&counts[..count]))?;
    } else if codec.format_id == IMAGE_FORMAT_PNG {
        properties::postencode_png(&mut data, &props)?;
    }
    Ok(Some(data))
}

#[cfg(test)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod tests {
    use super::*;

    fn codec(id: [u8; 16]) -> &'static CodecDesc {
        BUILTIN_CODECS.iter().find(|c| c.format_id == id).unwrap()
    }

    #[test]
    fn png_histogram_matches_packed_indices_and_refreshes_after_edits() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let mut image = std::ptr::null_mut();
            let mut raw = [0x01u8, 0x00, 0xff, 0xff];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    1,
                    4,
                    PIXEL_FORMAT_4BPP_INDEXED,
                    raw.as_mut_ptr(),
                    &mut image
                ),
                STATUS_OK
            );
            let colors = [0u32, 2, 0xff00_0000, 0xffff_ffff];
            assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
            let save = |h| encode_indexed(h, codec(IMAGE_FORMAT_PNG));
            let set = |data: &[u8]| {
                let mut item = [0u8; 24];
                item[..4].copy_from_slice(&0x5113u32.to_le_bytes());
                item[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
                item[8] = 3; // SHORT
                item[16..].copy_from_slice(&(data.as_ptr() as usize).to_le_bytes());
                assert_eq!(GdipSetPropertyItem(image, item.as_ptr()), STATUS_OK);
            };
            set(&[2, 0]); // PLTE has two entries
            assert_eq!(save(image), Err(STATUS_INVALID_PARAMETER));
            set(&[2, 0, 0, 0]); // second index is in use
            assert_eq!(save(image), Err(STATUS_INVALID_PARAMETER));
            set(&[100, 0, 200, 0]); // frequencies reversed
            assert_eq!(save(image), Err(STATUS_INVALID_PARAMETER));
            set(&[200, 0, 100, 0]);
            let data = save(image).unwrap().unwrap();
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            let pos = |id| data.windows(4).position(|x| x == id).unwrap();
            let hist = pos(b"hIST");
            assert!(pos(b"PLTE") < hist && hist < pos(b"IDAT"));
            assert_eq!(&data[hist + 4..hist + 8], &[0, 200, 0, 100]);
            assert_eq!(frames::load(data, &mut image), STATUS_OK);
            let mut prop = [0u8; 28];
            assert_eq!(
                GdipGetPropertyItem(image, 0x5113, 28, prop.as_mut_ptr()),
                STATUS_OK
            );
            assert_eq!(&prop[24..], &[200, 0, 100, 0]);
            assert_eq!(GdipBitmapSetPixel(image, 1, 0, colors[2]), STATUS_OK);
            let data = save(image).unwrap().unwrap();
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(frames::load(data, &mut image), STATUS_OK);
            assert_eq!(
                GdipGetPropertyItem(image, 0x5113, 28, prop.as_mut_ptr()),
                STATUS_OK
            );
            assert_eq!(&prop[24..], &[3, 0, 0, 0]);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn indexed_tiff_preserves_duplicate_indices_dpi_and_safe_tags() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for (format, depth, top) in [
                (PIXEL_FORMAT_1BPP_INDEXED, 1, [0xa0, 0, 0]),
                (PIXEL_FORMAT_4BPP_INDEXED, 4, [0x10, 0x10, 0]),
                (PIXEL_FORMAT_8BPP_INDEXED, 8, [1, 0, 1]),
            ] {
                let mut scan = [0u8; 8];
                scan[4..7].copy_from_slice(&top);
                scan[7] = 0xaa;
                let mut image = std::ptr::null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        3,
                        2,
                        -4,
                        format,
                        scan.as_mut_ptr().add(4),
                        &mut image
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipBitmapSetResolution(image, 150.5, 125.25), STATUS_OK);
                let mut colors = [0, 2, 0xff12_3456, 0xff12_3456];
                assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
                let title = b"indexed\0";
                let mut item = [0u8; 24];
                item[0..4].copy_from_slice(&0x010eu32.to_le_bytes());
                item[4..8].copy_from_slice(&(title.len() as u32).to_le_bytes());
                item[8] = 2;
                item[16..].copy_from_slice(&(title.as_ptr() as usize).to_le_bytes());
                assert_eq!(GdipSetPropertyItem(image, item.as_ptr()), STATUS_OK);
                let data = encode_indexed(image, codec(IMAGE_FORMAT_TIFF))
                    .unwrap()
                    .unwrap();
                colors[3] = 0x8000_0000;
                assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
                assert!(encode_indexed(image, codec(IMAGE_FORMAT_TIFF))
                    .unwrap()
                    .is_none());
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                let native = apple_imageio::decode_frame(&data, 0).unwrap();
                assert_eq!(native.indices.unwrap(), [1, 0, 1, 0, 0, 0]);
                assert_eq!(native.pixels, [0x56, 0x34, 0x12, 255].repeat(6));
                assert_eq!(frames::load(data, &mut image), STATUS_OK);
                let entry = get_image(image).unwrap();
                let lock = entry.lock().unwrap();
                assert_eq!(lock.format, format);
                assert_eq!(lock.palette.entries.len(), 1 << depth);
                assert!((lock.xres - 150.5).abs() < 0.01 && (lock.yres - 125.25).abs() < 0.01);
                drop(lock);
                let mut tag = [0; 32];
                assert_eq!(
                    GdipGetPropertyItem(image, 0x010e, 32, tag.as_mut_ptr()),
                    STATUS_OK
                );
                assert_eq!(&tag[24..], title);
                colors[3] = 0xffab_cdef;
                assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
                for (x, y, index) in [(0, 0, 1), (2, 0, 1), (1, 0, 0), (0, 1, 0)] {
                    let mut color = 0;
                    assert_eq!(GdipBitmapGetPixel(image, x, y, &mut color), STATUS_OK);
                    assert_eq!(color, colors[2 + index]);
                }
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn saves_duplicate_palette_indices_and_negative_stride_without_expansion() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for (format, top, bottom) in [
                (PIXEL_FORMAT_1BPP_INDEXED, [0xa0, 0, 0], [0x40, 0, 0]),
                (PIXEL_FORMAT_4BPP_INDEXED, [0x10, 0x10, 0], [1, 0, 0]),
                (PIXEL_FORMAT_8BPP_INDEXED, [1, 0, 1], [0, 1, 0]),
            ] {
                let mut scan = [0u8; 8];
                scan[..3].copy_from_slice(&bottom);
                scan[3] = 0xad;
                scan[4..7].copy_from_slice(&top);
                let mut bitmap = std::ptr::null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        3,
                        2,
                        -4,
                        format,
                        scan.as_mut_ptr().add(4),
                        &mut bitmap
                    ),
                    STATUS_OK
                );
                let mut words = [0, 2, 0xff12_3456, 0xff12_3456];
                assert_eq!(GdipSetImagePalette(bitmap, words.as_ptr()), STATUS_OK);
                assert_eq!(GdipBitmapSetResolution(bitmap, 150.0, 125.0), STATUS_OK);
                for id in [IMAGE_FORMAT_PNG, IMAGE_FORMAT_BMP] {
                    let data = encode_indexed(bitmap, codec(id)).unwrap().unwrap();
                    let mut image = std::ptr::null_mut();
                    assert_eq!(frames::load(data, &mut image), STATUS_OK);
                    let mut actual = 0;
                    assert_eq!(GdipGetImagePixelFormat(image, &mut actual), STATUS_OK);
                    assert_eq!(actual, format);
                    let mut result = [0; 4];
                    assert_eq!(
                        GdipGetImagePalette(image, result.as_mut_ptr(), 16),
                        STATUS_OK
                    );
                    assert_eq!(result, words);
                    let entry = get_image(image).unwrap();
                    let lock = entry.lock().unwrap();
                    assert!((lock.xres - 150.0).abs() < 0.02 && (lock.yres - 125.0).abs() < 0.02);
                    drop(lock);
                    words[3] = 0xffab_cdef;
                    assert_eq!(GdipSetImagePalette(image, words.as_ptr()), STATUS_OK);
                    for (x, y, index) in [(0, 0, 1), (2, 0, 1), (1, 0, 0), (0, 1, 0), (1, 1, 1)] {
                        let mut color = 0;
                        assert_eq!(GdipBitmapGetPixel(image, x, y, &mut color), STATUS_OK);
                        assert_eq!(color, words[2 + index]);
                    }
                    words[3] = words[2];
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                }
                assert!(encode_indexed(bitmap, codec(IMAGE_FORMAT_JPEG))
                    .unwrap()
                    .is_none());
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn png_save_preserves_explicit_text_and_replaces_imported_dpi() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let src = wic::encode_png(
                2,
                1,
                &wic::GUID_WICPixelFormat8bppIndexed,
                2,
                &[1, 0],
                &BW,
                144.0,
                72.0,
            )
            .unwrap();
            let mut image = std::ptr::null_mut();
            assert_eq!(frames::load(src, &mut image), STATUS_OK);
            let label = b"Palette sample\0";
            let mut item = [0u8; 24];
            item[..4].copy_from_slice(&0x320u32.to_le_bytes());
            item[4..8].copy_from_slice(&(label.len() as u32).to_le_bytes());
            item[8] = 2;
            item[16..].copy_from_slice(&(label.as_ptr() as usize).to_le_bytes());
            assert_eq!(GdipSetPropertyItem(image, item.as_ptr()), STATUS_OK);
            assert_eq!(GdipBitmapSetResolution(image, 120.0, 150.0), STATUS_OK);
            let data = encode_indexed(image, codec(IMAGE_FORMAT_PNG))
                .unwrap()
                .unwrap();
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(frames::load(data, &mut image), STATUS_OK);
            let entry = get_image(image).unwrap();
            let lock = entry.lock().unwrap();
            assert!((lock.xres - 120.0).abs() < 0.02 && (lock.yres - 150.0).abs() < 0.02);
            drop(lock);
            let mut prop = [0u8; 24 + 15];
            assert_eq!(
                GdipGetPropertyItem(image, 0x320, prop.len() as u32, prop.as_mut_ptr()),
                STATUS_OK
            );
            assert_eq!(&prop[24..], label);
            let empty = [0, 0];
            assert_eq!(GdipSetImagePalette(image, empty.as_ptr()), STATUS_OK);
            assert_eq!(
                encode_indexed(image, codec(IMAGE_FORMAT_PNG)),
                Err(STATUS_GENERIC_ERROR)
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
