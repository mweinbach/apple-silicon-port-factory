//! Indexed scanline access. Adapted from Wine 12.0-rc2 dlls/gdiplus/image.c,
//! copyright (C) 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

pub(super) fn is_indexed(fmt: PixelFormat) -> bool {
    matches!(
        fmt,
        PIXEL_FORMAT_1BPP_INDEXED | PIXEL_FORMAT_4BPP_INDEXED | PIXEL_FORMAT_8BPP_INDEXED
    )
}

// A palette explicitly attached to a direct-color image participates in
// lock conversions (Wine tests/image.c test_bitmapbits). Use the same table
// when converting back. Without a representable table use the target's
// standard Scan0 colors, as for a newly allocated CloneBitmapArea.
pub(super) fn transfer_palette(img: &GpImageObj, format: PixelFormat) -> palette::Palette {
    let capacity = match format {
        PIXEL_FORMAT_1BPP_INDEXED => 2,
        PIXEL_FORMAT_4BPP_INDEXED => 16,
        PIXEL_FORMAT_8BPP_INDEXED => 256,
        _ => return img.palette.clone(),
    };
    if img.format == format || (1..=capacity).contains(&img.palette.entries.len()) {
        img.palette.clone()
    } else {
        palette::Palette::for_format(format)
    }
}

// Indices occupy the high bits first. Keep them as indices for same-format
// locks and copies, since two palette entries may have identical colors.
fn location(fmt: PixelFormat, x: usize) -> Option<(usize, usize, u8)> {
    match fmt {
        PIXEL_FORMAT_1BPP_INDEXED => Some((x / 8, 7 - x % 8, 1)),
        PIXEL_FORMAT_4BPP_INDEXED => Some((x / 2, 4 - (x % 2) * 4, 15)),
        PIXEL_FORMAT_8BPP_INDEXED => Some((x, 0, 255)),
        _ => None,
    }
}

pub(super) fn get(fmt: PixelFormat, row: &[u8], x: usize) -> Option<u8> {
    let (offset, shift, mask) = location(fmt, x)?;
    Some((row.get(offset)? >> shift) & mask)
}

pub(super) fn put(fmt: PixelFormat, row: &mut [u8], x: usize, index: u8) -> bool {
    let Some((offset, shift, mask)) = location(fmt, x) else {
        return false;
    };
    let Some(dst) = row.get_mut(offset) else {
        return false;
    };
    *dst = (*dst & !(mask << shift)) | ((index & mask) << shift);
    true
}

pub(super) fn write_index(img: &mut GpImageObj, x: usize, y: usize, index: u8) -> bool {
    let Some((offset, shift, mask)) = location(img.format, x) else {
        return false;
    };
    if x >= img.width as usize || y >= img.height as usize {
        return false;
    }
    match &mut img.backing {
        PixelBacking::Owned { bytes, stride } => {
            let start = y * *stride;
            put(img.format, &mut bytes[start..start + *stride], x, index)
        }
        PixelBacking::External { scan0, stride } => {
            let Ok(addr) =
                u64::try_from(*scan0 as i128 + y as i128 * *stride as i128 + offset as i128)
            else {
                return false;
            };
            let mut packed = [0];
            if !crate::misc::gdi32::guest_buffer(addr as *const u8, 1, true)
                || !crate::crash::safe_read(addr, &mut packed)
            {
                return false;
            }
            packed[0] = (packed[0] & !(mask << shift)) | ((index & mask) << shift);
            unsafe {
                crate::kernel32::memory::write_guest_io_bytes(addr as *mut u8, &packed).is_ok()
            }
        }
    }
}

pub(super) fn decode_image_pixel(img: &GpImageObj, row: &[u8], x: usize) -> Option<u32> {
    if !is_indexed(img.format) {
        return decode_pixel_from_row(img.format, row, x);
    }
    let index = get(img.format, row, x)?;
    img.palette.entries.get(index as usize).copied()
}

pub(super) fn encode_image_pixel(
    fmt: PixelFormat,
    palette: &palette::Palette,
    row: &mut [u8],
    x: usize,
    argb: u32,
) -> bool {
    if !is_indexed(fmt) {
        return encode_pixel_to_row(fmt, row, x, argb);
    }
    !palette.entries.is_empty() && put(fmt, row, x, palette.nearest(argb) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_four_bit_crop_and_lock_preserve_sibling_nibbles_and_duplicate_indices() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut img = std::ptr::null_mut();
            let mut raw = [0x55, 0x12, 0x30, 0x77, 0x99];
            let fmt = PIXEL_FORMAT_4BPP_INDEXED;
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 1, 4, fmt, raw.as_mut_ptr().add(1), &mut img),
                STATUS_OK
            );
            let palette = [0, 4, 0xff000000, 0xff00ff00, 0xff00ff00, 0xffff0000];
            assert_eq!(GdipSetImagePalette(img, palette.as_ptr()), STATUS_OK);
            let rect = GpRect {
                x: 1,
                y: 0,
                width: 2,
                height: 1,
            };
            let mut lock: BitmapData = std::mem::zeroed();
            assert_eq!(GdipBitmapLockBits(img, &rect, 3, fmt, &mut lock), STATUS_OK);
            assert_eq!(lock.scan0.read(), 0x23);
            lock.scan0.write(0x32);
            assert_eq!(GdipBitmapUnlockBits(img, &mut lock), STATUS_OK);
            assert_eq!(raw, [0x55, 0x13, 0x20, 0x77, 0x99]);
            let mut clone = std::ptr::null_mut();
            assert_eq!(
                GdipCloneBitmapAreaI(1, 0, 2, 1, fmt, img, &mut clone),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(img, 1, 0, 0xff00ff00), STATUS_OK);
            assert_eq!(raw[1], 0x11);
            let mut c = 0;
            assert_eq!(GdipBitmapGetPixel(clone, 0, 0, &mut c), STATUS_OK);
            assert_eq!(c, 0xffff0000);
            assert_eq!(GdipImageRotateFlip(clone, 1), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(clone, 0, 1, &mut c), STATUS_OK);
            assert_eq!(c, 0xff00ff00);
            assert_eq!(GdipDisposeImage(clone), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn standard_cube_nearest_matches_full_search_including_transparency_and_ties() {
        let colors = palette::Palette::for_format(PIXEL_FORMAT_8BPP_INDEXED);
        // A byte-identical caller palette cannot rely on the static layout.
        let exhaustive = palette::Palette {
            flags: colors.flags,
            entries: Arc::new(colors.entries.as_ref().clone()),
        };
        let mut value = 0x5eafaaaau32;
        for &color in colors.entries.iter() {
            assert_eq!(colors.nearest(color), exhaustive.nearest(color));
        }
        for _ in 0..8192 {
            value = value.wrapping_mul(1664525).wrapping_add(1013904223);
            assert_eq!(colors.nearest(value), exhaustive.nearest(value));
        }
    }

    #[test]
    fn clone_converts_direct_colors_to_standard_packed_tables_while_source_locked() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let colors = [
                0xffff0000, 0xff00ff00, 0xff0000ff, 0xffffff00, 0xff00ffff, 0xffff00ff, 0xff000000,
                0xff808080, 0xffffffff,
            ];
            for source in [
                PIXEL_FORMAT_24BPP_RGB,
                PIXEL_FORMAT_32BPP_RGB,
                PIXEL_FORMAT_32BPP_ARGB,
            ] {
                let mut image = std::ptr::null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(3, 3, 0, source, std::ptr::null_mut(), &mut image),
                    STATUS_OK
                );
                for (i, &color) in colors.iter().enumerate() {
                    assert_eq!(
                        GdipBitmapSetPixel(image, (i % 3) as i32, (i / 3) as i32, color),
                        STATUS_OK
                    );
                }
                let mut lock: BitmapData = std::mem::zeroed();
                assert_eq!(
                    GdipBitmapLockBits(image, std::ptr::null(), 3, source, &mut lock),
                    STATUS_OK
                );
                for fmt in [
                    PIXEL_FORMAT_1BPP_INDEXED,
                    PIXEL_FORMAT_4BPP_INDEXED,
                    PIXEL_FORMAT_8BPP_INDEXED,
                ] {
                    let mut out = std::ptr::null_mut();
                    assert_eq!(
                        GdipCloneBitmapAreaI(0, 0, 3, 3, fmt, image, &mut out),
                        STATUS_OK
                    );
                    for (i, &color) in colors.iter().enumerate() {
                        let mut argb = 0;
                        assert_eq!(
                            GdipBitmapGetPixel(out, (i % 3) as i32, (i / 3) as i32, &mut argb),
                            STATUS_OK
                        );
                        let expected = if fmt == PIXEL_FORMAT_1BPP_INDEXED {
                            if i < 3 || i == 6 {
                                0xff000000
                            } else {
                                0xffffffff
                            }
                        } else {
                            color
                        };
                        assert_eq!(
                            argb, expected,
                            "source {source:x} destination {fmt:x} index {i}"
                        );
                    }
                    assert_eq!(GdipDisposeImage(out), STATUS_OK);
                }
                assert_eq!(GdipBitmapUnlockBits(image, &mut lock), STATUS_OK);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn packed_full_rows_retain_unused_low_bits_during_clone() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            for fmt in [PIXEL_FORMAT_1BPP_INDEXED, PIXEL_FORMAT_4BPP_INDEXED] {
                for width in 1..=16 {
                    let mut image = std::ptr::null_mut();
                    assert_eq!(
                        GdipCreateBitmapFromScan0(
                            width,
                            2,
                            0,
                            fmt,
                            std::ptr::null_mut(),
                            &mut image
                        ),
                        STATUS_OK
                    );
                    let mut data: BitmapData = std::mem::zeroed();
                    assert_eq!(
                        GdipBitmapLockBits(image, std::ptr::null(), 2, fmt, &mut data),
                        STATUS_OK
                    );
                    std::ptr::write_bytes(data.scan0, 0xaa, data.stride as usize * 2);
                    assert_eq!(GdipBitmapUnlockBits(image, &mut data), STATUS_OK);
                    let mut out = std::ptr::null_mut();
                    assert_eq!(
                        GdipCloneBitmapAreaI(0, 0, width, 2, fmt, image, &mut out),
                        STATUS_OK
                    );
                    assert_eq!(
                        GdipBitmapLockBits(out, std::ptr::null(), 1, fmt, &mut data),
                        STATUS_OK
                    );
                    let used = min_row_bytes(width as u32, pixel_format_bpp(fmt).unwrap()).unwrap();
                    for row in 0..2 {
                        let start = data.scan0.add(row * data.stride as usize);
                        assert!(std::slice::from_raw_parts(start, used)
                            .iter()
                            .all(|&v| v == 0xaa));
                    }
                    assert_eq!(GdipBitmapUnlockBits(out, &mut data), STATUS_OK);
                    assert_eq!(GdipDisposeImage(out), STATUS_OK);
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                }
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn indexed_locks_use_attached_palette_and_preserve_user_padding() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut image = std::ptr::null_mut();
            let mut raw = [0u8; 48];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    8,
                    2,
                    24,
                    PIXEL_FORMAT_24BPP_RGB,
                    raw.as_mut_ptr(),
                    &mut image
                ),
                STATUS_OK
            );
            let colors = [2, 2, 0xff000000, 0xffffffff];
            assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
            for fmt in [
                PIXEL_FORMAT_1BPP_INDEXED,
                PIXEL_FORMAT_4BPP_INDEXED,
                PIXEL_FORMAT_8BPP_INDEXED,
            ] {
                for (i, px) in raw.chunks_exact_mut(3).enumerate() {
                    px.fill(if i % 2 == 0 { 255 } else { 0 });
                }
                let mut user = [0x77u8; 66];
                let mut data: BitmapData = std::mem::zeroed();
                data.scan0 = user.as_mut_ptr().add(33);
                data.stride = -32;
                assert_eq!(
                    GdipBitmapLockBits(image, std::ptr::null(), 7, fmt, &mut data),
                    STATUS_OK
                );
                let used = pixel_format_bpp(fmt).unwrap() as usize;
                for start in [1, 33] {
                    let row = &mut user[start..start + 32];
                    for x in 0..8 {
                        assert_eq!(get(fmt, row, x), Some((x % 2 == 0) as u8));
                        assert!(put(fmt, row, x, (x % 2 != 0) as u8));
                    }
                    assert!(row[used..].iter().all(|&v| v == 0x77));
                }
                assert_eq!(GdipBitmapUnlockBits(image, &mut data), STATUS_OK);
                assert_eq!((user[0], user[65]), (0x77, 0x77));
                for (i, px) in raw.chunks_exact(3).enumerate() {
                    assert_eq!(px, &[if i % 2 == 0 { 0 } else { 255 }; 3]);
                }
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
