//! Guest scanlines and high-precision lock transfers. The GDI+ pixel layouts
//! follow Wine 12.0-rc2 include/gdipluspixelformats.h and dlls/gdiplus/image.c.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

// Scan0 is a live view. Its storage need not be readable until the
// application actually reads, writes or locks pixel data.
pub(super) fn bounds(
    scan0: usize,
    stride: isize,
    height: u32,
    row: usize,
) -> Option<(usize, usize)> {
    if scan0 == 0 || height == 0 || row == 0 || stride == 0 {
        return None;
    }
    let last = usize::try_from(scan0 as i128 + i128::from(height - 1) * stride as i128).ok()?;
    let start = scan0.min(last);
    let end = scan0.max(last).checked_add(row)?;
    Some((start, end - start))
}

// A user-supplied lock buffer or a DirectDraw surface must have room
// for a complete row. Only an existing live Scan0 view can alias rows.
pub(super) fn rows(scan0: usize, stride: isize, height: u32, row: usize, write: bool) -> bool {
    stride.unsigned_abs() >= row && external_rows(scan0, stride, height, row, write)
}

pub(super) fn external_rows(
    scan0: usize,
    stride: isize,
    height: u32,
    row: usize,
    write: bool,
) -> bool {
    let Some((start, span)) = bounds(scan0, stride, height, row) else {
        return false;
    };
    if guest_buffer(start as *const u8, span, write) {
        return true;
    }
    // Padding may span unmapped pages. Only the active bytes of each row
    // are read or written, including when scan0 points to the bottom row.
    stride.unsigned_abs() > row
        && (0..height).all(|y| {
            let addr = scan0 as i128 + i128::from(y) * stride as i128;
            guest_buffer(addr as *const u8, row, write)
        })
}

pub(super) fn write_span(img: &mut GpImageObj, y: u32, offset: usize, src: &[u8]) -> bool {
    if y >= img.height {
        return false;
    }
    let Some(end) = offset.checked_add(src.len()) else {
        return false;
    };
    match &mut img.backing {
        PixelBacking::Owned { bytes, stride } => {
            if end > *stride {
                return false;
            }
            let Some(start) = (y as usize).checked_mul(*stride) else {
                return false;
            };
            let Some(dst) = bytes
                .get_mut(start..)
                .and_then(|row| row.get_mut(offset..end))
            else {
                return false;
            };
            dst.copy_from_slice(src);
            true
        }
        PixelBacking::External { scan0, stride } => {
            let limit = if img.format == PIXEL_FORMAT_16BPP_GRAYSCALE {
                img.width as usize * 2
            } else {
                stride.unsigned_abs()
            };
            if end > limit {
                return false;
            }
            let addr = *scan0 as i128 + i128::from(y) * *stride as i128 + offset as i128;
            let Ok(addr) = usize::try_from(addr) else {
                return false;
            };
            guest_buffer(addr as *const u8, src.len(), true)
                && unsafe {
                    crate::kernel32::memory::write_guest_io_bytes(addr as *mut u8, src).is_ok()
                }
        }
    }
}

// Standard device CMYK without a color profile. Scale the remaining
// chromatic inks after removing the shared black component, like WIC.
pub(super) fn device_cmyk(r: u8, g: u8, b: u8) -> [u8; 4] {
    let peak = r.max(g).max(b);
    if peak == 0 {
        return [0, 0, 0, 255];
    }
    let denom = u32::from(peak);
    let ink = |v: u8| ((u32::from(peak - v) * 255 + denom / 2) / denom) as u8;
    [ink(r), ink(g), ink(b), 255 - peak]
}

pub(super) fn convert_wide_row(
    source: PixelFormat,
    src: &[u8],
    first: usize,
    destination: PixelFormat,
    dst: &mut [u8],
    width: usize,
) -> bool {
    (0..width).all(|x| {
        convert::read_wide(source, src, first + x)
            .is_some_and(|pixel| convert::write_wide(destination, dst, x, pixel))
    })
}

pub(super) fn writable_rect(img: &GpImageObj, rect: GpRect) -> bool {
    let PixelBacking::External { scan0, stride } = &img.backing else {
        return true;
    };
    let Some(bits) = pixel_format_bpp(img.format) else {
        return false;
    };
    let first_bit = rect.x as usize * bits as usize;
    let end_bit = first_bit + rect.width as usize * bits as usize;
    let first_byte = first_bit / 8;
    let addr = *scan0 as i128 + rect.y as i128 * *stride as i128 + first_byte as i128;
    let Ok(addr) = usize::try_from(addr) else {
        return false;
    };
    external_rows(
        addr,
        *stride,
        rect.height as u32,
        end_bit.div_ceil(8) - first_byte,
        true,
    )
}

// A rotation creates a new memory bitmap with a single frame and no stale
// metadata from the decoder. Keep palette entries and native pixel payloads,
// including invisible color channels and duplicate indexed colors. Only the
// output plus one source row needs to be resident during the operation.
pub(super) fn rotated(src: &GpImageObj, operation: u32) -> Result<GpImageObj, GpStatus> {
    let bpp = pixel_format_bpp(src.format).ok_or(STATUS_INVALID_PARAMETER)?;
    let (w, h) = (src.width, src.height);
    let (width, height) = if operation & 1 == 0 { (w, h) } else { (h, w) };
    let stride = aligned_stride(width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(height as usize)
        .filter(|&len| len <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(size, 0u8);
    let packed = min_row_bytes(w, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut row = vec![0u8; packed];
    let pixel_bytes = (bpp / 8) as usize;
    for sy in 0..h {
        if !read_scanline(src, sy, packed, &mut row) {
            return Err(STATUS_GENERIC_ERROR);
        }
        for sx in 0..w {
            let (x, y) = match operation {
                0 => (sx, sy),
                1 => (h - 1 - sy, sx),
                2 => (w - 1 - sx, h - 1 - sy),
                3 => (sy, w - 1 - sx),
                4 => (w - 1 - sx, sy),
                5 => (sy, sx),
                6 => (sx, h - 1 - sy),
                7 => (h - 1 - sy, w - 1 - sx),
                _ => return Err(STATUS_INVALID_PARAMETER),
            };
            let dst = &mut bytes[y as usize * stride..][..stride];
            if bpp < 8 {
                let index =
                    indexed::get(src.format, &row, sx as usize).ok_or(STATUS_GENERIC_ERROR)?;
                if !indexed::put(src.format, dst, x as usize, index) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            } else {
                let from = sx as usize * pixel_bytes;
                let to = x as usize * pixel_bytes;
                dst[to..to + pixel_bytes].copy_from_slice(&row[from..from + pixel_bytes]);
            }
        }
    }
    let mut rotated = GpImageObj::new(
        width,
        height,
        src.format,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    );
    rotated.palette = src.palette.clone();
    rotated.flags = src.flags;
    Ok(rotated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_flip_retains_native_pixels_for_all_eight_orientations() {
        let expected = [
            [0usize, 1, 2, 3, 4, 5],
            [3, 0, 4, 1, 5, 2],
            [5, 4, 3, 2, 1, 0],
            [2, 5, 1, 4, 0, 3],
            [2, 1, 0, 5, 4, 3],
            [0, 3, 1, 4, 2, 5],
            [3, 4, 5, 0, 1, 2],
            [5, 2, 4, 1, 3, 0],
        ];
        for format in [
            PIXEL_FORMAT_1BPP_INDEXED,
            PIXEL_FORMAT_4BPP_INDEXED,
            PIXEL_FORMAT_8BPP_INDEXED,
            PIXEL_FORMAT_16BPP_GRAYSCALE,
            PIXEL_FORMAT_32BPP_CMYK,
            PIXEL_FORMAT_24BPP_RGB,
            PIXEL_FORMAT_48BPP_RGB,
            PIXEL_FORMAT_64BPP_ARGB,
        ] {
            let bpp = pixel_format_bpp(format).unwrap();
            let stride = aligned_stride(3, bpp).unwrap();
            let mut raw = vec![0xa5; 2 * stride + 2];
            for (i, index) in [0u8, 1, 1, 0, 1, 0].into_iter().enumerate() {
                let row = &mut raw[1 + (1 - i / 3) * stride..][..stride];
                if bpp < 8 {
                    assert!(indexed::put(
                        format,
                        row,
                        i % 3,
                        if bpp == 1 { index } else { i as u8 }
                    ));
                } else {
                    let n = bpp as usize / 8;
                    for j in 0..n {
                        row[(i % 3) * n + j] = (i * 13 + j) as u8;
                    }
                }
            }
            let unchanged = raw.clone();
            let src = GpImageObj::new(
                3,
                2,
                format,
                IMAGE_FORMAT_MEMORY_BMP,
                PixelBacking::External {
                    scan0: raw.as_mut_ptr().wrapping_add(1 + stride) as usize,
                    stride: -(stride as isize),
                },
            );
            for (operation, map) in expected.iter().enumerate() {
                let result = rotated(&src, operation as u32).unwrap();
                let (w, h) = if operation % 2 == 0 { (3, 2) } else { (2, 3) };
                assert_eq!((result.width, result.height), (w as u32, h as u32));
                let PixelBacking::Owned {
                    bytes,
                    stride: step,
                } = &result.backing
                else {
                    panic!("rotation retained a live view")
                };
                assert_eq!(src.palette.entries, result.palette.entries);
                for (i, &from) in map.iter().enumerate() {
                    let row = &bytes[(i / w) * step..][..*step];
                    let old = &raw[1 + (1 - from / 3) * stride..][..stride];
                    if bpp < 8 {
                        assert_eq!(
                            indexed::get(format, row, i % w),
                            indexed::get(format, old, from % 3)
                        );
                    } else {
                        let n = bpp as usize / 8;
                        assert_eq!(&row[(i % w) * n..][..n], &old[(from % 3) * n..][..n]);
                    }
                }
                assert_eq!(raw, unchanged);
            }
        }
    }

    #[test]
    fn rows_validate_whole_byte_ranges_and_signed_strides() {
        let mut bytes = [0; 18];
        let addr = bytes.as_mut_ptr() as usize + 1;
        assert!(rows(addr, 8, 2, 8, true));
        assert!(rows(addr + 8, -8, 2, 8, false));
        assert!(!rows(addr, 8, 2, 9, true));
        assert!(!rows(addr, 8, 0, 8, true));
        assert!(!rows(0, 8, 2, 8, true));
        assert!(!rows(4, -8, 2, 8, false));
        assert!(!rows(usize::MAX - 7, 8, 2, 8, true));
    }

    #[test]
    fn raw_grayscale_locks_keep_low_bits_and_allow_overlapping_live_rows() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            for pitch in [12, -12, 20, -32] {
                let mut raw = [0xa5u8; 54];
                let mut image = std::ptr::null_mut();
                let first = raw
                    .as_mut_ptr()
                    .add(if pitch < 0 { 1 - pitch } else { 1 } as usize);
                let second = first.offset(pitch as isize);
                let fmt = PIXEL_FORMAT_16BPP_GRAYSCALE;
                assert_eq!(
                    GdipCreateBitmapFromScan0(10, 2, pitch, fmt, first, &mut image),
                    STATUS_OK
                );
                second.add(18).cast::<u16>().write_unaligned(0x7123);
                let mut color = 0;
                assert_eq!(GdipBitmapGetPixel(image, 9, 1, &mut color), STATUS_OK);
                assert_eq!(color, 0xff71_7171);
                let mut data: BitmapData = std::mem::zeroed();
                assert_eq!(
                    GdipBitmapLockBits(
                        image,
                        std::ptr::null(),
                        1,
                        PIXEL_FORMAT_32BPP_PARGB,
                        &mut data
                    ),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    GdipBitmapLockBits(image, std::ptr::null(), 1, fmt, &mut data),
                    STATUS_OK
                );
                assert_eq!(data.scan0, first);
                assert_eq!(data.stride, pitch);
                assert_eq!(second.add(18).cast::<u16>().read_unaligned(), 0x7123);
                assert_eq!(GdipBitmapUnlockBits(image, &mut data), STATUS_OK);
                assert_eq!(GdipBitmapSetPixel(image, 9, 1, 0x01ff_0000), STATUS_OK);
                assert_eq!(second.add(18).cast::<u16>().read_unaligned(), 255 * 85);
                assert_eq!(raw[0], 0xa5);
                assert_eq!(raw[53], 0xa5);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn process_inks_roundtrip_every_channel_for_every_black_level() {
        for peak in 0u8..=255 {
            for value in 0..=peak {
                let code = u32::from_be_bytes([255, peak, value, peak - value]);
                let inks = device_cmyk(peak, value, peak - value);
                assert_eq!(inks[3], 255 - peak);
                assert_eq!(
                    decode_pixel_from_row(PIXEL_FORMAT_32BPP_CMYK, &inks, 0),
                    Some(code)
                );
            }
        }
        for fmt in [PIXEL_FORMAT_16BPP_GRAYSCALE, PIXEL_FORMAT_32BPP_CMYK] {
            let mut short = [0xabu8];
            for index in [0, usize::MAX / 2, usize::MAX] {
                assert!(decode_pixel_from_row(fmt, &short, index).is_none());
                assert!(!encode_pixel_to_row(fmt, &mut short, index, 0));
            }
            assert_eq!(short, [0xab]);
        }
    }

    #[test]
    fn wide_lock_copies_complete_channels_across_signed_and_misaligned_rows() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut raw = [0x5au8; 50];
            let first = raw.as_mut_ptr().add(25);
            let pixels = [
                [0x12abu16, 0x3401, 0x5602, 0x789a],
                [0x00ff, 0x0102, 0xfedc, 0xafb0],
                [0x2201, 0x7766, 0x0099, 0xff01],
                [0x0908, 0x0706, 0x0504, 0x0302],
            ];
            for (i, pixel) in pixels.iter().enumerate() {
                first
                    .offset((i % 2 + 1) as isize * 8 - (i / 2) as isize * 24)
                    .cast::<[u16; 4]>()
                    .write_unaligned(*pixel);
            }
            let mut image = std::ptr::null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 2, -24, PIXEL_FORMAT_64BPP_ARGB, first, &mut image),
                STATUS_OK
            );
            let rect = GpRect {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            };
            let mut slot = [0x77u8; 34];
            let lock = slot.as_mut_ptr().add(1).cast::<BitmapData>();
            assert_eq!(
                GdipBitmapLockBits(
                    image,
                    &rect,
                    IMAGE_LOCK_MODE_READ,
                    PIXEL_FORMAT_64BPP_ARGB,
                    lock
                ),
                STATUS_OK
            );
            let native = lock.read_unaligned();
            assert_eq!(native.scan0, first.add(8));
            assert_eq!(native.stride, -24);
            assert_eq!(GdipBitmapUnlockBits(image, lock), STATUS_OK);
            let mut compact = [0x66u8; 26];
            let dst = compact.as_mut_ptr().add(13);
            lock.write_unaligned(BitmapData {
                stride: -12,
                scan0: dst,
                ..native
            });
            let flags =
                IMAGE_LOCK_MODE_READ | IMAGE_LOCK_MODE_WRITE | IMAGE_LOCK_MODE_USER_INPUT_BUF;
            assert_eq!(
                GdipBitmapLockBits(image, &rect, flags, PIXEL_FORMAT_48BPP_RGB, lock),
                STATUS_OK
            );
            for (i, pixel) in pixels.iter().enumerate() {
                let p = dst
                    .offset((i % 2) as isize * 6 - (i / 2) as isize * 12)
                    .cast::<[u16; 3]>();
                assert_eq!(p.read_unaligned(), pixel[..3]);
                p.write_unaligned([pixel[2], pixel[1], pixel[0]]);
            }
            assert_eq!(GdipBitmapUnlockBits(image, lock), STATUS_OK);
            for (i, pixel) in pixels.iter().enumerate() {
                let p = first.offset((i % 2 + 1) as isize * 8 - (i / 2) as isize * 24);
                assert_eq!(
                    p.cast::<[u16; 4]>().read_unaligned(),
                    [pixel[2], pixel[1], pixel[0], u16::MAX]
                );
            }
            assert_eq!(
                (&raw[1..9], &raw[25..33]),
                (&[0x5au8; 8][..], &[0x5au8; 8][..])
            );
            assert_eq!((raw[0], raw[49]), (0x5a, 0x5a));
            assert_eq!((compact[0], compact[25]), (0x66, 0x66));
            assert_eq!((slot[0], slot[33]), (0x77, 0x77));
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn overflowing_scanline_and_unreadable_lock_addresses_fail_before_publication() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut image = 1usize as *mut c_void;
            let bad = usize::MAX as *mut u8;
            assert_eq!(
                GdipCreateBitmapFromScan0(1, 1, 4, PIXEL_FORMAT_32BPP_ARGB, bad, &mut image),
                STATUS_INVALID_PARAMETER
            );
            assert!(image.is_null());
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    1,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(),
                    &mut image
                ),
                STATUS_OK
            );
            let mut data: BitmapData = std::mem::zeroed();
            let null = std::ptr::null();
            let fmt = PIXEL_FORMAT_32BPP_ARGB;
            assert_eq!(
                GdipBitmapGetPixel(image, 0, 0, bad.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipBitmapLockBits(image, bad.cast(), 1, fmt, &mut data),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipBitmapLockBits(image, null, 1, fmt, bad.cast()),
                STATUS_INVALID_PARAMETER
            );
            data.scan0 = bad;
            data.stride = 4;
            assert_eq!(
                GdipBitmapLockBits(image, null, 5, fmt, &mut data),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(data.scan0, bad);
            assert_eq!(
                GdipBitmapLockBits(image, null, 1, fmt, &mut data),
                STATUS_OK
            );
            assert_eq!(
                GdipBitmapUnlockBits(image, bad.cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipBitmapUnlockBits(image, &mut data), STATUS_OK);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
