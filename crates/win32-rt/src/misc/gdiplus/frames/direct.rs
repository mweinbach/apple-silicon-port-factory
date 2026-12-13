//! Preserve WIC pixel layout when decoding BMP and PNG, including colors
//! whose alpha is zero. A premultiplied graphics context loses those bytes.
//! Adapted from Wine 12.0-rc2 dlls/gdiplus/{image,tests/image}.c and
//! dlls/windowscodecs/converter.c. Copyright (C) 2007 Google (Evan Stade),
//! 2009 Vincent Povirk, 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::windowscodecs as wic;
use properties::take;

// Leave profile conversion, animation and packed palettes on the ImageIO
// path. The WIC decoder handles filters, compression and Adam7 but does not
// check chunk CRCs, so validate the complete stream before using it alone.
fn direct_png(mut bytes: &[u8]) -> Option<bool> {
    let head = take(&mut bytes, 33)?;
    if head[..8] != *b"\x89PNG\r\n\x1a\n"
        || head[8..16] != *b"\0\0\0\rIHDR"
        || head[29..33] != properties::crc32(&head[12..29]).to_be_bytes()
        || !matches!(
            (head[25], head[24]),
            (0, 2 | 4 | 8 | 16) | (2 | 4 | 6, 8 | 16)
        )
    {
        return None;
    }
    let width = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(head[20..24].try_into().ok()?);
    if !(1..=MAX_IMAGE_DIM).contains(&width)
        || !(1..=MAX_IMAGE_DIM).contains(&height)
        || width as usize * height as usize > MAX_OWNED_BYTES / 4
    {
        return None;
    }
    let mut gray = head[25] == 0;
    let mut idat = false;
    loop {
        let len = u32::from_be_bytes(take(&mut bytes, 4)?.try_into().ok()?) as usize;
        let chunk = take(&mut bytes, 4 + len)?;
        if take(&mut bytes, 4)? != properties::crc32(chunk).to_be_bytes() {
            return None;
        }
        match &chunk[..4] {
            b"iCCP" | b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"tRNS" if gray && head[24] < 16 => return None, // indexed WIC palette
            b"tRNS" => gray = false,
            b"IDAT" => idat = true,
            b"IEND" => return (idat && len == 0 && bytes.is_empty()).then_some(gray),
            b"PLTE" if !idat => (),
            _ if chunk[0] & 0x20 == 0 => return None, // unknown critical chunk
            _ => (),
        }
    }
}

fn direct_bmp(bytes: &[u8]) -> Option<()> {
    if bytes.get(..2)? != b"BM" {
        return None;
    }
    let dib = bytes.get(14..)?;
    let size = u32::from_le_bytes(dib.get(..4)?.try_into().ok()?) as usize;
    let pixel_offset = u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?) as usize;
    let (planes, bpp) = match size {
        12 => (8, 10),
        40 | 52 | 56 | 108 | 124 => (12, 14),
        _ => return None,
    };
    if pixel_offset < 14 + size
        || pixel_offset >= bytes.len()
        || dib.get(planes..planes + 2)? != [1, 0]
        || !matches!(
            u16::from_le_bytes(dib.get(bpp..bpp + 2)?.try_into().ok()?),
            16 | 24 | 32
        )
        || (size == 124 && dib.get(116..120)? != [0; 4])
    {
        return None;
    }
    Some(())
}

enum Conversion {
    Direct(PixelFormat),
    Gray,
    Rgb48,
    Rgba64,
}

pub(super) fn decode(bytes: &[u8]) -> Result<Option<GpImageObj>, GpStatus> {
    let (raw, gray, result) = if let Some(gray) = direct_png(bytes) {
        (IMAGE_FORMAT_PNG, gray, wic::decode_png(bytes))
    } else if direct_bmp(bytes).is_some() {
        (IMAGE_FORMAT_BMP, false, wic::decode_bmp(bytes))
    } else {
        return Ok(None);
    };
    let Some(frame) = result.ok().and_then(|mut decoded| decoded.frames.pop()) else {
        return Ok(None);
    };
    let (width, height) = (frame.width, frame.height);
    let (w, h) = (width as usize, height as usize);
    let stride = frame.stride as usize;
    let bpp = frame.bpp;
    let packed = min_row_bytes(width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    if !(1..=MAX_IMAGE_DIM).contains(&width)
        || !(1..=MAX_IMAGE_DIM).contains(&height)
        || stride < packed
        || stride.checked_mul(h) != Some(frame.pixels.len())
        || frame.icc_profile.is_some()
    {
        return Ok(None);
    }

    let conversion = match frame.pixel_format {
        _ if gray && matches!(bpp, 2 | 4 | 8 | 16) => Conversion::Gray,
        f if bpp == 16 && f == wic::GUID_WICPixelFormat16bppBGR555 => {
            Conversion::Direct(PIXEL_FORMAT_16BPP_RGB555)
        }
        f if bpp == 24 && f == wic::GUID_WICPixelFormat24bppBGR => {
            Conversion::Direct(PIXEL_FORMAT_24BPP_RGB)
        }
        f if bpp == 32 && f == wic::GUID_WICPixelFormat32bppBGR => {
            Conversion::Direct(PIXEL_FORMAT_32BPP_RGB)
        }
        f if bpp == 32 && f == wic::GUID_WICPixelFormat32bppBGRA => {
            Conversion::Direct(PIXEL_FORMAT_32BPP_ARGB)
        }
        f if bpp == 48 && f == wic::GUID_WICPixelFormat48bppRGB => Conversion::Rgb48,
        f if bpp == 64 && f == wic::GUID_WICPixelFormat64bppRGBA => Conversion::Rgba64,
        _ => return Ok(None),
    };
    let format = match conversion {
        Conversion::Direct(fmt) => fmt,
        _ => PIXEL_FORMAT_32BPP_ARGB,
    };
    let row =
        aligned_stride(width, pixel_format_bpp(format).unwrap()).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = row
        .checked_mul(h)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut pixels = frame.pixels;
    if pixels.len() < size {
        pixels
            .try_reserve_exact(size - pixels.len())
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        pixels.resize(size, 0);
    }
    match conversion {
        Conversion::Direct(_) if stride < row => {
            // WIC PNG rows are packed, whereas GDI+ exposes DWORD padding.
            for y in (0..h).rev() {
                pixels.copy_within(y * stride..y * stride + packed, y * row);
                pixels[y * row + packed..(y + 1) * row].fill(0);
            }
        }
        Conversion::Direct(_) if stride != row => return Ok(None),
        Conversion::Direct(_) => (),
        Conversion::Gray => {
            if stride > row {
                return Ok(None);
            }
            for y in (0..h).rev() {
                for x in (0..w).rev() {
                    let bit = x * bpp as usize;
                    let offset = y * stride + bit / 8;
                    let level = if bpp == 16 {
                        pixels[offset + 1]
                    } else {
                        let mask = ((1u16 << bpp) - 1) as u8;
                        let shift = 8 - bpp as usize - bit % 8;
                        ((pixels[offset] >> shift) & mask) * (255 / mask)
                    };
                    let dst = y * row + x * 4;
                    pixels[dst..dst + 4].copy_from_slice(&[level, level, level, 255]);
                }
            }
        }
        Conversion::Rgb48 | Conversion::Rgba64 => {
            // WIC uses high bytes for RGB48 and rounds RGBA64 to UNORM8.
            for y in 0..h {
                for x in 0..w {
                    let offset = y * stride + x * (bpp as usize / 8);
                    let channel = |i: usize| {
                        let pos = offset + i * 2;
                        if bpp == 48 {
                            return pixels[pos + 1];
                        }
                        let v = u16::from_le_bytes([pixels[pos], pixels[pos + 1]]);
                        ((u32::from(v) + 127) / 257) as u8
                    };
                    let pixel = [
                        channel(2),
                        channel(1),
                        channel(0),
                        if bpp == 48 { 255 } else { channel(3) },
                    ];
                    let dst = y * row + x * 4;
                    pixels[dst..dst + 4].copy_from_slice(&pixel);
                }
            }
        }
    }
    pixels.truncate(size);
    let mut img = GpImageObj::new(
        width,
        height,
        format,
        raw,
        PixelBacking::Owned {
            bytes: pixels,
            stride: row,
        },
    );
    img.xres = frame.dpi_x as f32;
    img.yres = frame.dpi_y as f32;
    img.flags |= if gray {
        IMAGE_FLAGS_COLOR_SPACE_GRAY
    } else {
        IMAGE_FLAGS_COLOR_SPACE_RGB
    };
    Ok(Some(img))
}

// Color JPEGs use GDI+ BGR24 storage. Eight-bit monochrome JPEGs carry a
// fixed 256-color gray palette. Repack the decoded scanlines in place.
pub(super) fn jpeg(img: &mut GpImageObj, gray: bool) -> Result<(), GpStatus> {
    if img.raw_format != IMAGE_FORMAT_JPEG || img.format != PIXEL_FORMAT_32BPP_RGB {
        return Ok(());
    }
    let PixelBacking::Owned { bytes, stride } = &mut img.backing else {
        return Err(STATUS_INVALID_PARAMETER);
    };
    let (format, channels) = if gray {
        (PIXEL_FORMAT_8BPP_INDEXED, 1)
    } else {
        (PIXEL_FORMAT_24BPP_RGB, 3)
    };
    let row = aligned_stride(img.width, channels * 8).ok_or(STATUS_OUT_OF_MEMORY)?;
    let (w, h, channels) = (img.width as usize, img.height as usize, channels as usize);
    if *stride < 4 * w || stride.checked_mul(h) != Some(bytes.len()) {
        return Err(STATUS_GENERIC_ERROR);
    }
    for y in 0..h {
        for x in 0..w {
            let src = y * *stride + x * 4;
            bytes.copy_within(src..src + channels, y * row + x * channels);
        }
        bytes[y * row + w * channels..(y + 1) * row].fill(0);
    }
    bytes.truncate(row * h);
    *stride = row;
    img.format = format;
    img.flags = default_image_flags(format);
    if gray {
        img.palette = palette::Palette::grayscale256();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_unpack_preserves_zero_and_low_alpha_rgb() {
        let src = [31, 27, 11, 0, 52, 102, 247, 1];
        let mut png = wic::encode_png(
            2,
            1,
            &wic::GUID_WICPixelFormat32bppBGRA,
            8,
            &src,
            &[],
            120.,
            144.,
        )
        .unwrap();
        let img = decode(&png).unwrap().unwrap();
        assert_eq!(img.format, PIXEL_FORMAT_32BPP_ARGB);
        assert_eq!(read_pixel_argb(&img, 0, 0), Some(0x000b_1b1f));
        assert_eq!(read_pixel_argb(&img, 1, 0), Some(0x01f7_6634));
        assert!((img.xres - 120.).abs() < 0.1 && (img.yres - 144.).abs() < 0.1);
        let end = png.len();
        assert!(decode(&png[..end - 1]).unwrap().is_none());
        png[end - 1] ^= 1;
        assert!(decode(&png).unwrap().is_none());
    }

    #[test]
    fn png_packed_bgr_rows_gain_padding_and_bmp_retains_rgb555() {
        let src = [3, 2, 1, 0x55, 0x33, 0x22];
        let png = wic::encode_png(
            1,
            2,
            &wic::GUID_WICPixelFormat24bppBGR,
            3,
            &src,
            &[],
            96.,
            96.,
        )
        .unwrap();
        let img = decode(&png).unwrap().unwrap();
        assert_eq!(img.format, PIXEL_FORMAT_24BPP_RGB);
        assert_eq!(read_pixel_argb(&img, 0, 0), Some(0xff01_0203));
        assert_eq!(read_pixel_argb(&img, 0, 1), Some(0xff22_3355));
        let PixelBacking::Owned { bytes, stride } = img.backing else {
            panic!()
        };
        assert_eq!(stride, 4);
        assert_eq!(bytes.as_slice(), [3, 2, 1, 0, 0x55, 0x33, 0x22, 0]);
        let bmp = wic::encode_bmp(
            2,
            1,
            &wic::GUID_WICPixelFormat16bppBGR555,
            4,
            &[0, 0x7c, 31, 0],
            &[],
            96.,
            96.,
        )
        .unwrap();
        let img = decode(&bmp).unwrap().unwrap();
        assert_eq!(img.format, PIXEL_FORMAT_16BPP_RGB555);
        assert_eq!(read_pixel_argb(&img, 0, 0), Some(0xffff_0000));
        assert_eq!(read_pixel_argb(&img, 1, 0), Some(0xff00_00ff));
    }

    #[test]
    fn png_gray_and_high_depth_repack_use_wic_channel_rules() {
        // A 4x2 grayscale PNG with all four gray levels in opposite scanline order.
        let gray: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 2,
            2, 0, 0, 0, 0, 16, 115, 58, 30, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 144, 102,
            120, 2, 0, 1, 57, 1, 0, 69, 100, 145, 155, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
            130,
        ];
        let img = decode(gray).unwrap().unwrap();
        assert_eq!(img.format, PIXEL_FORMAT_32BPP_ARGB);
        assert_ne!(img.flags & IMAGE_FLAGS_COLOR_SPACE_GRAY, 0);
        for y in 0..2 {
            for x in 0..4 {
                let level = if y == 0 { x } else { 3 - x };
                assert_eq!(
                    read_pixel_argb(&img, x, y),
                    Some(0xff00_0000 | 0x55_5555 * level)
                );
            }
        }
        let words = [0x00ffu16, 0x8080, 0xffff, 0, 0x4040, 0x5555, 0x6666, 0x7777];
        let pixels: Vec<u8> = words.into_iter().flat_map(u16::to_le_bytes).collect();
        let png = wic::encode_png(
            2,
            1,
            &wic::GUID_WICPixelFormat64bppRGBA,
            16,
            &pixels,
            &[],
            96.,
            96.,
        )
        .unwrap();
        let img = decode(&png).unwrap().unwrap();
        assert_eq!(img.format, PIXEL_FORMAT_32BPP_ARGB);
        assert_eq!(read_pixel_argb(&img, 0, 0), Some(0x0001_80ff));
        assert_eq!(read_pixel_argb(&img, 1, 0), Some(0x7740_5566));
    }

    #[test]
    fn jpeg_rows_compact_to_bgr_or_fixed_grayscale_with_padding() {
        for gray in [false, true] {
            let mut img = GpImageObj::new(
                2,
                2,
                PIXEL_FORMAT_32BPP_RGB,
                IMAGE_FORMAT_JPEG,
                PixelBacking::Owned {
                    bytes: vec![
                        0, 0, 0, 255, 10, 10, 10, 255, 127, 127, 127, 255, 255, 255, 255, 255,
                    ],
                    stride: 8,
                },
            );
            jpeg(&mut img, gray).unwrap();
            assert_eq!(
                img.format,
                if gray {
                    PIXEL_FORMAT_8BPP_INDEXED
                } else {
                    PIXEL_FORMAT_24BPP_RGB
                }
            );
            for (x, y, rgb) in [(0, 0, 0), (1, 0, 10), (0, 1, 127), (1, 1, 255)] {
                assert_eq!(
                    read_pixel_argb(&img, x, y),
                    Some(0xff00_0000 | 0x01_0101 * rgb)
                );
            }
            let PixelBacking::Owned { bytes, stride } = img.backing else {
                panic!()
            };
            assert_eq!(stride, if gray { 4 } else { 8 });
            assert_eq!(bytes.len(), 2 * stride);
            assert_eq!(bytes[stride - 2..stride], [0, 0]);
        }
    }
}
