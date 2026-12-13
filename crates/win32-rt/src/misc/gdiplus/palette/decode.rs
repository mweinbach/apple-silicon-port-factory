//! Preserve source indices when ImageIO has expanded the decoded frame into
//! RGB. GDI+ format selection and palette behavior follow Wine 12.0-rc2
//! dlls/gdiplus/{image,tests/image}.c and dlls/windowscodecs/gifformat.c.
//! Copyright (C) 2007 Google (Evan Stade), 2009 Vincent Povirk for CodeWeavers,
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::windowscodecs::{decode_bmp, decode_png};
use properties::{gif_block, gif_table_size, take};

struct Raster {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    stride: usize,
    bpp: u32,
    colors: Vec<u32>,
    dpi: [f32; 2],
    expand: bool,
}

pub(in super::super) fn restore_indexed(
    bytes: &[u8],
    img: &mut GpImageObj,
) -> Result<(), GpStatus> {
    // Animated GIF frames are composed as true color. A frame-local palette
    // cannot represent pixels retained from previous frames.
    if img.frames.count != 1 || img.width == 0 || img.height == 0 {
        return Ok(());
    }

    let raster = match img.raw_format {
        IMAGE_FORMAT_GIF => gif(bytes, img)?,
        IMAGE_FORMAT_PNG | IMAGE_FORMAT_BMP => wic(bytes, img),
        _ => None,
    };
    let Some(mut raster) = raster else {
        // Keep ImageIO's actual decoded pixels for non-indexed files and
        // formats or layouts unsupported by the packed-index decoder.
        return Ok(());
    };
    let format = match (raster.expand, raster.bpp) {
        (true, _) => PIXEL_FORMAT_32BPP_ARGB,
        (false, 1) => PIXEL_FORMAT_1BPP_INDEXED,
        (false, 4) => PIXEL_FORMAT_4BPP_INDEXED,
        (false, 8) => PIXEL_FORMAT_8BPP_INDEXED,
        _ => return Ok(()),
    };
    let stride = aligned_stride(raster.width, if raster.expand { 32 } else { raster.bpp })
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(raster.height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let packed = min_row_bytes(raster.width, raster.bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    if raster.stride < packed
        || raster.stride > stride
        || raster.colors.is_empty()
        || raster.colors.len() > 256
        || raster.stride.checked_mul(raster.height as usize) != Some(raster.pixels.len())
    {
        return Ok(());
    }
    let width = raster.width as usize;
    let depth = raster.bpp as usize;
    let mask = (1usize << depth) - 1;
    let index = |row: &[u8], x: usize| {
        let bit = x * depth;
        usize::from(row[bit / 8] >> (8 - depth - bit % 8)) & mask
    };
    // Reject a damaged color table before replacing the working RGB image.
    if raster.colors.len() <= mask
        && raster
            .pixels
            .chunks_exact(raster.stride)
            .any(|row| (0..width).any(|x| index(row, x) >= raster.colors.len()))
    {
        return Ok(());
    }

    // PNG rows are packed. Repack bottom to top in the same allocation, so
    // padding the destination to DWORDs never overwrites an unread row.
    raster
        .pixels
        .try_reserve_exact(size - raster.pixels.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    raster.pixels.resize(size, 0);
    if stride != raster.stride || raster.expand {
        for y in (0..raster.height as usize).rev() {
            let src = y * raster.stride;
            let dst = y * stride;
            if raster.expand {
                // GDI+ expands two-bit PNGs and PNGs containing tRNS. Read
                // exact RGB even for zero alpha, which premultiplication loses.
                for x in (0..width).rev() {
                    let argb = raster.colors[index(&raster.pixels[src..], x)];
                    let pos = dst + 4 * x;
                    raster.pixels[pos..pos + 4].copy_from_slice(&argb.to_le_bytes());
                }
            } else {
                raster.pixels.copy_within(src..src + packed, dst);
                raster.pixels[dst + packed..dst + stride].fill(0);
            }
        }
    }

    img.width = raster.width;
    img.height = raster.height;
    img.format = format;
    img.flags = default_image_flags(format);
    img.xres = raster.dpi[0];
    img.yres = raster.dpi[1];
    let alpha = raster.colors.iter().any(|argb| *argb >> 24 != 255);
    img.palette = Palette::new(u32::from(alpha), raster.colors);
    img.backing = PixelBacking::Owned {
        bytes: raster.pixels,
        stride,
    };
    Ok(())
}

fn wic(bytes: &[u8], img: &GpImageObj) -> Option<Raster> {
    let (mut decoded, expand) = if img.raw_format == IMAGE_FORMAT_PNG {
        let expand = png_indexed(bytes, img)?;
        (decode_png(bytes).ok()?, expand)
    } else {
        let dib = bytes.get(14..)?;
        let header = u32::from_le_bytes(dib.get(..4)?.try_into().ok()?);
        let offset = if header == 12 { 10 } else { 14 };
        let bpp = u16::from_le_bytes(dib.get(offset..offset + 2)?.try_into().ok()?);
        if !matches!(bpp, 1 | 4 | 8) {
            return None;
        }
        (decode_bmp(bytes).ok()?, false)
    };
    let mut frame = decoded.frames.pop()?;
    if frame.width != img.width || frame.height != img.height || !matches!(frame.bpp, 1 | 2 | 4 | 8)
    {
        return None;
    }
    if frame.bpp == 1 && frame.palette.is_empty() {
        frame.palette.extend(BW);
    }
    Some(Raster {
        width: frame.width,
        height: frame.height,
        pixels: frame.pixels,
        stride: frame.stride as usize,
        bpp: frame.bpp,
        colors: frame.palette,
        dpi: [frame.dpi_x as f32, frame.dpi_y as f32],
        expand,
    })
}

fn png_indexed(mut src: &[u8], img: &GpImageObj) -> Option<bool> {
    let head = take(&mut src, 33)?;
    if head[..8] != *b"\x89PNG\r\n\x1a\n"
        || head[8..16] != *b"\0\0\0\rIHDR"
        || head[16..20] != img.width.to_be_bytes()
        || head[20..24] != img.height.to_be_bytes()
        || !matches!((head[25], head[24]), (3 | 0, 1 | 2 | 4 | 8))
    {
        return None;
    }
    let mut transparent = false;
    loop {
        let chunk = take(&mut src, 8)?;
        let len = u32::from_be_bytes(chunk[..4].try_into().ok()?) as usize;
        match &chunk[4..] {
            b"tRNS" => transparent = true,
            b"IHDR" | b"IEND" => return None,
            b"IDAT" => {
                if head[25] == 0 && head[24] != 1 && !transparent {
                    return None;
                }
                return Some(head[24] == 2 || transparent);
            }
            _ => {}
        }
        take(&mut src, len.checked_add(4)?)?;
    }
}

struct GifFrame<'a> {
    width: u32,
    height: u32,
    table: &'a [u8],
    table_len: usize,
    transparent: Option<u8>,
    interlaced: bool,
    dpi_x: f32,
    min_code: u8,
    src: &'a [u8],
}

fn gif_frame<'a>(mut src: &'a [u8], img: &GpImageObj) -> Option<GifFrame<'a>> {
    let header = take(&mut src, 13)?;
    if !matches!(&header[..6], b"GIF87a" | b"GIF89a") {
        return None;
    }
    let global = take(&mut src, gif_table_size(header[10]))?;
    let mut transparent = None;
    loop {
        match take(&mut src, 1)?[0] {
            0x21 => {
                let tag = take(&mut src, 1)?[0];
                while let Some(block) = gif_block(&mut src)? {
                    if tag == 0xf9 && block.len() == 4 {
                        transparent = (block[0] & 1 != 0).then_some(block[3]);
                    }
                }
                if tag == 1 {
                    // A plain text rendering consumes the pending control.
                    transparent = None;
                }
            }
            0x2c => break,
            _ => return None,
        }
    }

    let desc = take(&mut src, 9)?;
    let width = u32::from(u16::from_le_bytes([desc[4], desc[5]]));
    let height = u32::from(u16::from_le_bytes([desc[6], desc[7]]));
    if width == 0 || height == 0 {
        return None;
    }
    if (width, height) != (img.width, img.height) {
        // ImageIO may return a logical-screen canvas for an offset frame.
        // WIC exposes the descriptor's own dimensions and source pixels.
        let left = u32::from(u16::from_le_bytes([desc[0], desc[1]]));
        let top = u32::from(u16::from_le_bytes([desc[2], desc[3]]));
        let screen_w = u32::from(u16::from_le_bytes([header[6], header[7]]));
        let screen_h = u32::from(u16::from_le_bytes([header[8], header[9]]));
        if (screen_w, screen_h) != (img.width, img.height)
            || left + width > screen_w
            || top + height > screen_h
        {
            return None;
        }
    }
    let local = take(&mut src, gif_table_size(desc[8]))?;
    let table = if local.is_empty() { global } else { local };
    let table_len = if table.is_empty() {
        2 << (header[10] & 7)
    } else {
        table.len() / 3
    };
    let aspect = if header[12] == 0 {
        1.0
    } else {
        (f32::from(header[12]) + 15.0) / 64.0
    };
    let min_code = take(&mut src, 1)?[0];
    if !(2..=8).contains(&min_code) {
        return None;
    }
    Some(GifFrame {
        width,
        height,
        table,
        table_len,
        transparent,
        interlaced: desc[8] & 0x40 != 0,
        dpi_x: 96.0 / aspect,
        min_code,
        src,
    })
}

fn gif(src: &[u8], img: &GpImageObj) -> Result<Option<Raster>, GpStatus> {
    let Some(frame) = gif_frame(src, img) else {
        return Ok(None);
    };
    let stride = aligned_stride(frame.width, 8).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = stride
        .checked_mul(frame.height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    pixels.resize(size, 0);
    if gif_indices(&frame, stride, &mut pixels).is_none() {
        return Ok(None);
    }
    let mut colors: Vec<u32> = frame
        .table
        .chunks_exact(3)
        .map(|rgb| u32::from_be_bytes([255, rgb[0], rgb[1], rgb[2]]))
        .collect();
    if colors.is_empty() {
        colors.extend(BW);
        colors.resize(frame.table_len, BW[0]);
    }
    if let Some(color) = frame
        .transparent
        .and_then(|i| colors.get_mut(usize::from(i)))
    {
        *color &= 0x00ff_ffff;
    }
    Ok(Some(Raster {
        width: frame.width,
        height: frame.height,
        pixels,
        stride,
        bpp: 8,
        colors,
        dpi: [frame.dpi_x, 96.0],
        expand: false,
    }))
}

// GIF89a appendices E and F. Decode directly into DWORD-aligned rows, with
// a fixed 12-bit dictionary and no allocation per code or per data sub-block.
fn gif_indices(frame: &GifFrame<'_>, stride: usize, out: &mut [u8]) -> Option<()> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    if width == 0 || width > stride || stride.checked_mul(height)? != out.len() {
        return None;
    }
    let mut src = frame.src;
    let mut block: &[u8] = &[];
    let (mut bits, mut count) = (0u32, 0u8);
    let mut read = |size: u8| -> Option<usize> {
        while count < size {
            if block.is_empty() {
                block = gif_block(&mut src)??;
            }
            bits |= u32::from(block[0]) << count;
            block = &block[1..];
            count += 8;
        }
        let code = bits & ((1 << size) - 1);
        bits >>= size;
        count -= size;
        Some(code as usize)
    };
    let passes = if frame.interlaced {
        &[(0, 8), (4, 8), (2, 4), (1, 2)][..]
    } else {
        &[(0, 1)][..]
    };
    let mut rows = passes
        .iter()
        .flat_map(|&(start, step)| (start..height).step_by(step));
    let mut pos = 0;
    let mut end = 0;

    let clear = 1usize << frame.min_code;
    let mut size = frame.min_code + 1;
    let mut next = clear + 2;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut reversed = [0u8; 4096];
    let mut prev = None;
    let mut first = 0;
    loop {
        let code = read(size)?;
        if code == clear {
            next = clear + 2;
            size = frame.min_code + 1;
            prev = None;
            continue;
        }
        if code == clear + 1 {
            return (pos == end && rows.next().is_none()).then_some(());
        }
        if code > next {
            return None;
        }
        let mut chain = code;
        let mut n = 0;
        if code == next {
            // The next dictionary entry is previous + first(previous).
            reversed[0] = first;
            n = 1;
            chain = prev?;
        }
        while chain >= clear + 2 {
            *reversed.get_mut(n)? = suffix[chain];
            n += 1;
            chain = usize::from(prefix[chain]);
        }
        first = chain as u8;
        *reversed.get_mut(n)? = first;
        for &pixel in reversed[..=n].iter().rev() {
            if pos == end {
                pos = rows.next()? * stride;
                end = pos + width;
            }
            out[pos] = pixel;
            pos += 1;
        }
        if let Some(previous) = prev {
            if next < prefix.len() {
                prefix[next] = previous as u16;
                suffix[next] = first;
                next += 1;
                if next == 1 << size && size < 12 {
                    size += 1;
                }
            }
        }
        prev = Some(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::windowscodecs::{encode_png, GUID_WICPixelFormat8bppIndexed};

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unsafe fn load(data: Vec<u8>, expected: PixelFormat, colors: &[u32]) -> Handle {
        let mut image = std::ptr::null_mut();
        assert_eq!(frames::load(data, &mut image), STATUS_OK);
        let mut format = 0;
        assert_eq!(GdipGetImagePixelFormat(image, &mut format), STATUS_OK);
        assert_eq!(format, expected);
        let mut size = 0;
        assert_eq!(GdipGetImagePaletteSize(image, &mut size), STATUS_OK);
        assert_eq!(size as usize, 8 + 4 * colors.len());
        let mut palette = vec![0; 2 + colors.len()];
        assert_eq!(
            GdipGetImagePalette(image, palette.as_mut_ptr(), size),
            STATUS_OK
        );
        assert_eq!(palette[0], u32::from(colors.iter().any(|c| c >> 24 != 255)));
        assert_eq!(palette[1] as usize, colors.len());
        assert_eq!(&palette[2..], colors);
        image
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn png_retains_duplicate_indices_and_expands_trns_without_losing_rgb() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for alpha in [0xff, 0] {
                let mut colors = [0xff12_3456, 0xff12_3456, (alpha << 24) | 0xabcdef];
                let data = encode_png(
                    3,
                    2,
                    &GUID_WICPixelFormat8bppIndexed,
                    3,
                    &[0, 1, 2, 2, 1, 0],
                    &colors,
                    150.0,
                    120.0,
                )
                .unwrap();
                let format = if alpha == 0xff {
                    PIXEL_FORMAT_8BPP_INDEXED
                } else {
                    PIXEL_FORMAT_32BPP_ARGB
                };
                let h = load(data, format, &colors);
                let obj = get_image(h).unwrap();
                let img = obj.lock().unwrap();
                assert!((img.xres - 150.0).abs() < 0.02 && (img.yres - 120.0).abs() < 0.02);
                drop(img);
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(h, 0, 1, &mut pixel), STATUS_OK);
                assert_eq!(pixel, colors[2]);
                colors[1] = 0xffde_adbe;
                let updated = [0, 3, colors[0], colors[1], colors[2]];
                assert_eq!(GdipSetImagePalette(h, updated.as_ptr()), STATUS_OK);
                assert_eq!(GdipBitmapGetPixel(h, 1, 1, &mut pixel), STATUS_OK);
                assert_eq!(pixel, if alpha == 0xff { colors[1] } else { colors[0] });
                assert_eq!(GdipBitmapGetPixel(h, 0, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, colors[0]);
                assert_eq!(GdipDisposeImage(h), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn grayscale_trns_expands_as_rgb_and_preserves_invisible_white() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for depth in [1u8, 2, 4, 8] {
                let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
                let mut chunk = |id: &[u8; 4], data: &[u8]| {
                    bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
                    let start = bytes.len();
                    bytes.extend_from_slice(id);
                    bytes.extend_from_slice(data);
                    let crc = properties::crc32(&bytes[start..]);
                    bytes.extend_from_slice(&crc.to_be_bytes());
                };
                chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, depth, 0, 0, 0, 0]);
                chunk(b"tRNS", &((1u16 << depth) - 1).to_be_bytes());
                // zlib stream containing the filter byte 0 and row byte 0xff.
                chunk(b"IDAT", &[120, 156, 99, 248, 15, 0, 1, 1, 1, 0]);
                chunk(b"IEND", &[]);
                let mut image = std::ptr::null_mut();
                assert_eq!(frames::load(bytes, &mut image), STATUS_OK);
                let obj = get_image(image).unwrap();
                let lock = obj.lock().unwrap();
                assert_eq!(lock.format, PIXEL_FORMAT_32BPP_ARGB);
                assert_eq!(
                    lock.flags & (IMAGE_FLAGS_COLOR_SPACE_GRAY | IMAGE_FLAGS_COLOR_SPACE_RGB),
                    IMAGE_FLAGS_COLOR_SPACE_RGB
                );
                assert_eq!(lock.palette.entries.len(), 1 << depth);
                drop(lock);
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, 0x00ff_ffff);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn bmp_reads_bottom_up_packed_bits_and_uses_declared_palette_size() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            for (bits, format, packed) in [
                (1, PIXEL_FORMAT_1BPP_INDEXED, 0x80),
                (4, PIXEL_FORMAT_4BPP_INDEXED, 0x10),
            ] {
                let mut bytes = vec![0u8; 70];
                bytes[..2].copy_from_slice(b"BM");
                bytes[2] = 70;
                bytes[10] = 62;
                bytes[14] = 40;
                bytes[18] = 2;
                bytes[22] = 2;
                bytes[26] = 1;
                bytes[28] = bits;
                bytes[34] = 8;
                bytes[46] = 2;
                bytes[54..62].copy_from_slice(&[0x56, 0x34, 0x12, 0, 0xef, 0xcd, 0xab, 0]);
                bytes[62] = packed;
                let colors = [0xff12_3456, 0xffab_cdef];
                let h = load(bytes, format, &colors);
                let mut pixel = 0;
                for (x, y, index) in [(0, 0, 0), (0, 1, 1), (1, 1, 0)] {
                    assert_eq!(GdipBitmapGetPixel(h, x, y, &mut pixel), STATUS_OK);
                    assert_eq!(pixel, colors[index]);
                }
                assert_eq!(GdipDisposeImage(h), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn gif_uses_local_table_transparency_and_interlaced_row_order() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let mut bytes = b"GIF89a\x02\0\x05\0\x80\0\0".to_vec();
            bytes.extend_from_slice(&[0, 0, 0, 255, 255, 255]); // global colors
            bytes.extend_from_slice(&[0x21, 0xf9, 4, 1, 0, 0, 2, 0]);
            bytes.extend_from_slice(&[0x2c, 0, 0, 0, 0, 2, 0, 5, 0, 0xc1]);
            bytes.extend_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
            // LZW codes cross the boundary between the two sub-blocks.
            bytes.extend_from_slice(&[2, 1, 4, 7, 67, 80, 12, 69, 17, 12, 81, 0, 0x3b]);
            let colors = [0xff00_0102, 0xff03_0405, 0x0006_0708, 0xff09_0a0b];
            let image = load(bytes, PIXEL_FORMAT_8BPP_INDEXED, &colors);
            let mut pixel = 0;
            for (i, index) in [0, 1, 2, 0, 1, 2, 1, 0, 0, 2].into_iter().enumerate() {
                assert_eq!(
                    GdipBitmapGetPixel(image, i as i32 % 2, i as i32 / 2, &mut pixel),
                    STATUS_OK
                );
                assert_eq!(pixel, colors[index]);
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn gif_offset_frame_exposes_its_descriptor_without_canvas_padding() {
        // A 1x1 red frame at (2, 1) on a 5x6 logical screen, green background.
        let bytes = b"GIF89a\x05\0\x06\0\x80\x01\0\xff\0\0\0\xff\0\x2c\x02\0\x01\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let colors = [0xffff_0000, 0xff00_ff00];
            let image = load(bytes.to_vec(), PIXEL_FORMAT_8BPP_INDEXED, &colors);
            let entry = get_image(image).unwrap();
            let obj = entry.lock().unwrap();
            assert_eq!((obj.width, obj.height), (1, 1));
            drop(obj);
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(image, 0, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, colors[0]);
            assert_eq!(
                GdipBitmapGetPixel(image, 1, 0, &mut pixel),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn gif_grows_code_width_and_rejects_incomplete_or_oversized_rasters() {
        // clear, 1, 1, dictionary[6], next entry[8], end. Width changes
        // from three to four bits, with the entry being defined by itself.
        let bytes = [3, 76, 140, 5, 0];
        let decode = |src: &[u8], width: usize| {
            let frame = GifFrame {
                width: width as u32,
                height: 1,
                table: &[],
                table_len: 2,
                transparent: None,
                interlaced: false,
                dpi_x: 96.0,
                min_code: 2,
                src,
            };
            let mut out = [9u8; 8];
            gif_indices(&frame, 8, &mut out).map(|()| out)
        };
        assert_eq!(decode(&bytes, 7), Some([1, 1, 1, 1, 1, 1, 1, 9]));
        assert_eq!(decode(&bytes, 6), None);
        assert_eq!(decode(&bytes, 8), None);
        for n in 0..4 {
            assert_eq!(decode(&bytes[..n], 7), None);
        }
    }
}
