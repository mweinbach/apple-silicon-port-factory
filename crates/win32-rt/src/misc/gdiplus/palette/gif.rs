//! Single-frame indexed GIF output. LZW code-width transitions and block
//! handling adapted from Wine 12.0-rc2 dlls/windowscodecs/gifformat.c,
//! copyright (C) 2009 Vincent Povirk for CodeWeavers, 2012, 2016 Dmitry
//! Timoshkov and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// Emit variable-width, low-bit-first codes into GIF's 255-byte sub-blocks.
struct Codes<'a> {
    data: &'a mut Vec<u8>,
    block: [u8; 256],
    bits: u32,
    used: u8,
}

impl Codes<'_> {
    fn flush(&mut self) -> Result<(), GpStatus> {
        let len = usize::from(self.block[0]);
        if len != 0 {
            if self.data.len() + len + 1 > MAX_OWNED_BYTES - 2 {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            self.data
                .try_reserve(len + 1)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            self.data.extend_from_slice(&self.block[..=len]);
            self.block[0] = 0;
        }
        Ok(())
    }

    fn byte(&mut self) -> Result<(), GpStatus> {
        self.block[0] += 1;
        self.block[usize::from(self.block[0])] = self.bits as u8;
        self.bits >>= 8;
        if self.block[0] == 255 {
            self.flush()?;
        }
        Ok(())
    }

    fn emit(&mut self, code: u16, width: u8) -> Result<(), GpStatus> {
        self.bits |= u32::from(code) << self.used;
        self.used += width;
        while self.used >= 8 {
            self.byte()?;
            self.used -= 8;
        }
        Ok(())
    }
}

fn compress(out: &mut Vec<u8>, pixels: &[u8], depth: u8) -> Result<(), GpStatus> {
    let (&first, rest) = pixels.split_first().ok_or(STATUS_INVALID_PARAMETER)?;
    let mut dict = HashMap::<(u16, u8), u16>::new();
    dict.try_reserve(pixels.len().min(4096))
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let min = depth.max(2);
    let clear = 1u16 << min;
    let mut width = min + 1;
    let mut next = clear + 2;
    out.push(min);
    let mut codes = Codes {
        data: out,
        block: [0; 256],
        bits: 0,
        used: 0,
    };
    codes.emit(clear, width)?;
    let mut prefix = u16::from(first);
    for &suffix in rest {
        if let Some(&code) = dict.get(&(prefix, suffix)) {
            prefix = code;
            continue;
        }
        codes.emit(prefix, width)?;
        if next < 4096 {
            dict.insert((prefix, suffix), next);
            if next == 1 << width {
                width += 1;
            }
            next += 1;
        } else {
            codes.emit(clear, width)?;
            dict.clear();
            width = min + 1;
            next = clear + 2;
        }
        prefix = u16::from(suffix);
    }
    codes.emit(prefix, width)?;
    // Decoding the last prefix can itself fill the current code width.
    if width < 12 && next == 1 << width {
        width += 1;
    }
    codes.emit(clear + 1, width)?;
    if codes.used > 0 {
        codes.byte()?;
    }
    codes.flush()?;
    out.try_reserve(2).map_err(|_| STATUS_OUT_OF_MEMORY)?;
    out.extend_from_slice(&[0, 0x3b]); // block terminator, trailer
    Ok(())
}

// GIF supports only one fully transparent index. Use ImageIO's conversion
// path if the used colors cannot be preserved by a single control extension.
pub(super) fn encode(
    width: u32,
    height: u32,
    indices: &[u8],
    colors: &[u32],
    aspect: f64,
    props: &properties::Properties,
) -> Result<Option<Vec<u8>>, GpStatus> {
    if colors.is_empty()
        || colors.len() > 256
        || width == 0
        || height == 0
        || width > u16::MAX as u32
        || height > u16::MAX as u32
        || indices.len() != width as usize * height as usize
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut used = [false; 256];
    for &index in indices {
        if usize::from(index) >= colors.len() {
            return Err(STATUS_GENERIC_ERROR);
        }
        used[usize::from(index)] = true;
    }

    let (background, mut transparent) = props.gif_palette_indices();
    if transparent.is_some_and(|i| usize::from(i) >= colors.len()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if transparent.is_none() {
        let mut zeroes = colors
            .iter()
            .enumerate()
            .filter(|(_, color)| *color >> 24 == 0);
        let first = zeroes.next();
        if zeroes.next().is_none() {
            transparent = first.map(|(i, _)| i as u8);
        }
        for (i, &argb) in colors.iter().enumerate() {
            if !used[i] {
                continue;
            }
            match argb >> 24 {
                255 => {}
                0 if transparent.is_none_or(|index| usize::from(index) == i) => {
                    transparent = Some(i as u8);
                }
                _ => return Ok(None),
            }
        }
    }

    // A global palette keeps both the color order and the background index.
    // GIF requires a power of two entries, so only pad the final partial table.
    let count = colors.len().max(2).next_power_of_two();
    let depth = count.trailing_zeros() as u8;
    let width = (width as u16).to_le_bytes();
    let height = (height as u16).to_le_bytes();
    let aspect = if aspect.is_finite() && (aspect - 1.0).abs() >= 1.0 / 128.0 {
        (aspect * 64.0 - 15.0).round().clamp(1.0, 255.0) as u8
    } else {
        0
    };
    let mut out = Vec::new();
    out.try_reserve(32 + count * 3)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&width);
    out.extend_from_slice(&height);
    out.extend_from_slice(&[
        0xf0 | (depth - 1),
        background
            .filter(|&i| usize::from(i) < colors.len())
            .unwrap_or(0),
        aspect,
    ]);
    for argb in colors {
        out.extend_from_slice(&argb.to_be_bytes()[1..]);
    }
    out.resize(13 + count * 3, 0);
    if let Some(index) = transparent {
        out.extend_from_slice(&[0x21, 0xf9, 4, 1, 0, 0, index, 0]);
    }
    out.extend_from_slice(&[0x2c, 0, 0, 0, 0]);
    out.extend_from_slice(&width);
    out.extend_from_slice(&height);
    out.push(0);
    compress(&mut out, indices, depth)?;
    properties::postencode_gif(&mut out, props)?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_alpha_uses_conversion_and_bad_indices_fail() {
        let props = properties::Properties::default();
        let save = |pixels: &[u8], colors: &[u32]| encode(2, 1, pixels, colors, 1.0, &props);
        assert!(save(&[0, 1], &[0x8012_3456, 0xffff_ffff])
            .unwrap()
            .is_none());
        assert!(save(&[0, 1], &[0x0012_3456, 0x0078_9abc])
            .unwrap()
            .is_none());
        assert_eq!(save(&[0, 2], &BW), Err(STATUS_GENERIC_ERROR));
        assert_eq!(save(&[0], &BW), Err(STATUS_INVALID_PARAMETER));
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn gif_width_changes_and_dictionary_reset_match_native_decoder() {
        let mut seed = 0x3456_12feu32;
        let mut byte = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let props = properties::Properties::default();
        for (width, height, count) in [(3, 1, 4), (17, 5, 7), (131, 101, 256)] {
            let colors = (0..count)
                .map(|i| u32::from_be_bytes([255, i as u8, byte(), byte()]))
                .collect::<Vec<_>>();
            let pixels = (0..width * height)
                .map(|_| (usize::from(byte()) % count) as u8)
                .collect::<Vec<_>>();
            let data = encode(width, height, &pixels, &colors, 1.0, &props)
                .unwrap()
                .unwrap();
            let decoded = apple_imageio::decode_frame(&data, 0).unwrap();
            assert_eq!((decoded.width, decoded.height), (width, height));
            for (px, index) in decoded.pixels.chunks_exact(4).zip(pixels) {
                assert_eq!(
                    u32::from_le_bytes(px.try_into().unwrap()),
                    colors[usize::from(index)]
                );
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn static_gif_retains_packed_indices_and_one_transparent_color() {
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let codec = BUILTIN_CODECS
                .iter()
                .find(|c| c.format_id == IMAGE_FORMAT_GIF)
                .unwrap();
            for (format, mut raw) in [
                (PIXEL_FORMAT_1BPP_INDEXED, [0xa0, 0, 0, 0]),
                (PIXEL_FORMAT_4BPP_INDEXED, [0x10, 0x10, 0, 0]),
                (PIXEL_FORMAT_8BPP_INDEXED, [1, 0, 1, 0]),
            ] {
                let mut image = std::ptr::null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(3, 1, 4, format, raw.as_mut_ptr(), &mut image),
                    STATUS_OK
                );
                // Same RGB, two distinct pixel indices with a different alpha.
                let colors = [1, 2, 0xff12_3456, 0x0012_3456];
                assert_eq!(GdipSetImagePalette(image, colors.as_ptr()), STATUS_OK);
                let data = encode_indexed(image, codec).unwrap().unwrap();
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                let native = apple_imageio::decode_frame(&data, 0).unwrap();
                assert_eq!(
                    native.pixels,
                    [0, 0, 0, 0, 0x56, 0x34, 0x12, 255, 0, 0, 0, 0]
                );
                assert_eq!(frames::load(data, &mut image), STATUS_OK);
                let mut table = [0; 4];
                assert_eq!(
                    GdipGetImagePalette(image, table.as_mut_ptr(), 16),
                    STATUS_OK
                );
                assert_eq!(table, colors);
                let mut tags = [0; 25];
                assert_eq!(
                    GdipGetPropertyItem(image, 0x5104, 25, tags.as_mut_ptr()),
                    STATUS_OK
                );
                assert_eq!(tags[24], 1);
                let mut pixel = 0;
                for (x, index) in [(0, 1), (1, 0), (2, 1)] {
                    assert_eq!(GdipBitmapGetPixel(image, x, 0, &mut pixel), STATUS_OK);
                    assert_eq!(pixel, colors[2 + index]);
                }
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn gif_loop_delay_comment_and_background_survive_indexed_resave() {
        let src = b"GIF89a\x01\0\x01\0\x80\x01\0\xff\0\0\0\xff\0\x21\xff\x0bNETSCAPE2.0\x03\x01\x07\0\0\x21\xfe\x02ok\0\x21\xf9\x04\x01\x0a\0\x01\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
        unsafe {
            let token = super::super::super::tests::start_gdiplus();
            let codec = BUILTIN_CODECS
                .iter()
                .find(|c| c.format_id == IMAGE_FORMAT_GIF)
                .unwrap();
            let mut image = std::ptr::null_mut();
            assert_eq!(frames::load(src.to_vec(), &mut image), STATUS_OK);
            let data = encode_indexed(image, codec).unwrap().unwrap();
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(frames::load(data, &mut image), STATUS_OK);
            for (id, value) in [
                (0x5100, &[10, 0, 0, 0][..]),
                (0x5101, &[7, 0]),
                (0x5103, &[1]),
                (0x5104, &[1]),
                (0x9286, b"ok\0"),
            ] {
                let mut item = [0; 28];
                assert_eq!(
                    GdipGetPropertyItem(image, id, 24 + value.len() as u32, item.as_mut_ptr()),
                    STATUS_OK
                );
                assert_eq!(&item[24..24 + value.len()], value);
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
