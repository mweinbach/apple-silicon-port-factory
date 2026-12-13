//! TIFF palette semantics follow Wine 12.0-rc2 dlls/windowscodecs/libtiff.c
//! and dlls/gdiplus/image.c, copyright (C) 2007 Google (Evan Stade), 2010
//! Vincent Povirk for CodeWeavers, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetColorSpace(img: *mut c_void) -> *const c_void;
    fn CGColorSpaceGetModel(space: *const c_void) -> i32;
    fn CGColorSpaceGetColorTableCount(space: *const c_void) -> usize;
    fn CGImageGetBitsPerComponent(img: *mut c_void) -> usize;
    fn CGImageGetBitsPerPixel(img: *mut c_void) -> usize;
    fn CGImageGetBytesPerRow(img: *mut c_void) -> usize;
    fn CGImageGetDataProvider(img: *mut c_void) -> *mut c_void;
    fn CGDataProviderCopyData(provider: *mut c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
}

struct Data(*const c_void);

impl Drop for Data {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

// Called with a live CGImage and its validated dimensions. ImageIO can
// expand packed TIFF indices to one byte per sample. Read them before RGB
// conversion, which would make equal or nearly equal entries ambiguous.
pub(in super::super) unsafe fn tiff_indices(
    raw: *mut c_void,
    width: usize,
    height: usize,
) -> Option<Vec<u8>> {
    const MONOCHROME: i32 = 0; // kCGColorSpaceModelMonochrome
    const INDEXED: i32 = 5; // kCGColorSpaceModelIndexed
    if raw.is_null() || width == 0 || height == 0 {
        return None;
    }
    let space = CGImageGetColorSpace(raw);
    if space.is_null() {
        return None;
    }
    let depth = CGImageGetBitsPerPixel(raw);
    let model = CGColorSpaceGetModel(space);
    if CGImageGetBitsPerComponent(raw) != depth || !matches!(depth, 1 | 2 | 4 | 8) {
        return None;
    }
    match model {
        INDEXED if matches!(CGColorSpaceGetColorTableCount(space), 2 | 4 | 16 | 256) => {}
        MONOCHROME if matches!(depth, 1 | 8) => {}
        _ => return None,
    }
    let stride = CGImageGetBytesPerRow(raw);
    let packed = width.checked_mul(depth)?.div_ceil(8);
    if stride < packed || stride.checked_mul(height)? > MAX_OWNED_BYTES {
        return None;
    }
    let count = width.checked_mul(height)?;
    if count > MAX_OWNED_BYTES {
        return None;
    }
    let provider = CGImageGetDataProvider(raw);
    if provider.is_null() {
        return None;
    }
    let data = CGDataProviderCopyData(provider);
    if data.is_null() {
        return None;
    }
    let data = Data(data);
    let src = CFDataGetBytePtr(data.0);
    let required = (height - 1) * stride + packed;
    if src.is_null() || usize::try_from(CFDataGetLength(data.0)).ok()? < required {
        return None;
    }

    let bytes = std::slice::from_raw_parts(src, required);
    let mut indices = Vec::new();
    indices.try_reserve_exact(count).ok()?;
    for row in bytes.chunks(stride) {
        if depth == 8 {
            indices.extend_from_slice(&row[..width]);
        } else {
            let mask = ((1u16 << depth) - 1) as u8;
            for x in 0..width {
                let bit = x * depth;
                let index = (row[bit / 8] >> (8 - depth - bit % 8)) & mask;
                indices.push(if model == MONOCHROME {
                    index * 255
                } else {
                    index
                });
            }
        }
    }
    Some(indices)
}

pub(in super::super) fn restore_tiff(
    img: &mut GpImageObj,
    indices: Option<Vec<u8>>,
) -> Result<(), GpStatus> {
    use properties::TiffSamples;
    let (Some(mut indices), Some(samples)) = (indices, img.properties.tiff_samples()) else {
        return Ok(());
    };
    let width = img.width as usize;
    let height = img.height as usize;
    if width == 0 || height == 0 || width.checked_mul(height) != Some(indices.len()) {
        return Ok(());
    }
    let (bits, palette) = match samples {
        TiffSamples::Indexed { bits, map } => {
            // ColorMap stores R[], G[], B[] as 16-bit samples. The property
            // reader normalized the selected page to little endian.
            let entries = 1usize << bits;
            if indices.iter().any(|&v| usize::from(v) >= entries) {
                return Ok(());
            }
            let colors = (0..entries)
                .map(|i| {
                    let channel = |c: usize| map[(c * entries + i) * 2 + 1];
                    u32::from_be_bytes([255, channel(0), channel(1), channel(2)])
                })
                .collect();
            (bits, Palette::new(0, colors))
        }
        TiffSamples::Gray { bits, white_zero } => {
            // Providers expose raw intensity, before applying WhiteIsZero.
            // WIC indexes BlackWhite and 8bppGray by brightness.
            for v in &mut indices {
                if white_zero {
                    *v = !*v;
                }
                if bits == 1 {
                    if !matches!(*v, 0 | 255) {
                        return Ok(());
                    }
                    *v /= 255;
                }
            }
            let palette = if bits == 1 {
                Palette::new(0, BW.to_vec())
            } else {
                Palette::grayscale256()
            };
            (bits, palette)
        }
    };
    let (format, bpp) = match bits {
        1 => (PIXEL_FORMAT_1BPP_INDEXED, 1),
        // WIC has a 2bpp index format. GDI+ converts this to straight ARGB.
        2 => (PIXEL_FORMAT_32BPP_ARGB, 32),
        4 => (PIXEL_FORMAT_4BPP_INDEXED, 4),
        8 => (PIXEL_FORMAT_8BPP_INDEXED, 8),
        _ => return Ok(()),
    };
    let stride = aligned_stride(img.width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(height)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(size, 0);
    for (src, dst) in indices
        .chunks_exact(width)
        .zip(bytes.chunks_exact_mut(stride))
    {
        if bpp == 8 {
            dst[..width].copy_from_slice(src);
        } else if bpp == 32 {
            for (&index, px) in src.iter().zip(dst.chunks_exact_mut(4)) {
                px.copy_from_slice(&palette.entries[usize::from(index)].to_le_bytes());
            }
        } else {
            for (x, &index) in src.iter().enumerate() {
                if !indexed::put(format, dst, x, index) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            }
        }
    }
    img.format = format;
    img.flags = default_image_flags(format);
    img.palette = palette;
    img.backing = PixelBacking::Owned { bytes, stride };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Single PackBits strip of five samples, big-endian TIFF directory.
    fn strip(bits: u32, photometric: u32, table: &[u8], packed: &[u8]) -> Vec<u8> {
        let mut bytes = b"MM\0\x2a\0\0\0\x08".to_vec();
        let fields = if table.is_empty() { 9u16 } else { 10 };
        bytes.extend_from_slice(&fields.to_be_bytes());
        let offset = 14 + 12 * u32::from(fields);
        for (tag, kind, count, value) in [
            (256u16, 4u16, 1u32, 5u32),
            (257, 4, 1, 1),
            (258, 3, 1, bits << 16),
            (259, 3, 1, 32773 << 16),
            (262, 3, 1, photometric << 16),
            (273, 4, 1, offset + table.len() as u32),
            (277, 3, 1, 1 << 16),
            (278, 4, 1, 1),
            (279, 4, 1, packed.len() as u32 + 1),
            (320, 3, table.len() as u32 / 2, offset),
        ]
        .into_iter()
        .take(usize::from(fields))
        {
            bytes.extend_from_slice(&tag.to_be_bytes());
            bytes.extend_from_slice(&kind.to_be_bytes());
            bytes.extend_from_slice(&count.to_be_bytes());
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(table);
        bytes.push(packed.len() as u8 - 1);
        bytes.extend_from_slice(packed);
        bytes
    }

    #[test]
    fn monochrome_tiff_inverts_white_zero_before_indexing_by_brightness() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for photometric in 0..=1 {
                for (bits, packed, levels, fmt, flags, space) in [
                    (
                        1,
                        &[0x58][..],
                        [0u8, 255, 0, 255, 255],
                        PIXEL_FORMAT_1BPP_INDEXED,
                        0,
                        IMAGE_FLAGS_COLOR_SPACE_RGB,
                    ),
                    (
                        8,
                        &[0, 1, 127, 254, 255][..],
                        [0, 1, 127, 254, 255],
                        PIXEL_FORMAT_8BPP_INDEXED,
                        GRAYSCALE,
                        IMAGE_FLAGS_COLOR_SPACE_GRAY,
                    ),
                ] {
                    let bytes = strip(bits, photometric, &[], packed);
                    let mut image = std::ptr::null_mut();
                    assert_eq!(frames::load(bytes, &mut image), STATUS_OK);
                    let entry = get_image(image).unwrap();
                    let lock = entry.lock().unwrap();
                    assert_eq!((lock.format, lock.palette.flags), (fmt, flags));
                    assert_eq!(lock.palette.entries.len(), 1 << bits);
                    assert_eq!(
                        lock.flags & (IMAGE_FLAGS_COLOR_SPACE_GRAY | IMAGE_FLAGS_COLOR_SPACE_RGB),
                        space
                    );
                    drop(lock);
                    for (x, v) in levels.into_iter().enumerate() {
                        let gray = if photometric == 0 { !v } else { v };
                        let mut pixel = 0;
                        assert_eq!(
                            GdipBitmapGetPixel(image, x as i32, 0, &mut pixel),
                            STATUS_OK
                        );
                        assert_eq!(pixel, u32::from_be_bytes([255, gray, gray, gray]));
                    }
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                }
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn big_endian_packbits_tiff_converts_two_bit_indices_through_source_color_map() {
        // Indices [0, 1, 2, 3, 2]. The color table has intentionally
        // different low bytes, discarded by WIC.
        let table = (0u8..12).flat_map(|high| [high, 0xfe]).collect::<Vec<_>>();
        let bytes = strip(2, 3, &table, &[0x1b, 0x80]);
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let mut image = std::ptr::null_mut();
            assert_eq!(frames::load(bytes, &mut image), STATUS_OK);
            let mut format = 0;
            assert_eq!(GdipGetImagePixelFormat(image, &mut format), STATUS_OK);
            assert_eq!(format, PIXEL_FORMAT_32BPP_ARGB);
            let mut colors = [0u32; 6];
            assert_eq!(
                GdipGetImagePalette(image, colors.as_mut_ptr(), 24),
                STATUS_OK
            );
            assert_eq!(
                colors,
                [0, 4, 0xff00_0408, 0xff01_0509, 0xff02_060a, 0xff03_070b]
            );
            for (x, index) in [0, 1, 2, 3, 2].into_iter().enumerate() {
                let mut pixel = 0;
                assert_eq!(
                    GdipBitmapGetPixel(image, x as i32, 0, &mut pixel),
                    STATUS_OK
                );
                assert_eq!(pixel, colors[2 + index]);
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
