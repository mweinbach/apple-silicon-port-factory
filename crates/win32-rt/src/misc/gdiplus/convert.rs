//! GDI+ 1.1 bitmap conversion. Wine 12.0-rc2 dlls/gdiplus/image.c stubs
//! GdipBitmapConvertFormat. This implements Bitmap::ConvertFormat and
//! DitherType as documented in gdiplusheaders.h and gdipluspixelformats.h.
//! Bayer orientation follows Wine dlls/win32u/dibdrv/primitives.c.
//! Extended BGR(A) layout follows Wine dlls/gdiplus/image.c. Premultiplied
//! components use the full 16-bit range before conversion to 8-bit samples.
//! Copyright (C) 2007 Google (Evan Stade), 2011 Huw Davies,
//! 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use palette::Palette;

type Handle = *mut c_void;
const VALUE_OVERFLOW: GpStatus = 11;
const ERROR_DIFFUSION: u32 = 9;

// The extended GDI+ formats store 16-bit little-endian components in
// blue, green, red, alpha order. Keep straight colors at this precision when
// converting between them, including pixels whose low bytes carry detail.
fn wide_offset(fmt: PixelFormat, x: usize) -> Option<std::ops::Range<usize>> {
    let bytes = match fmt {
        PIXEL_FORMAT_48BPP_RGB => 6,
        PIXEL_FORMAT_64BPP_ARGB | PIXEL_FORMAT_64BPP_PARGB => 8,
        _ => return None,
    };
    let start = x.checked_mul(bytes)?;
    Some(start..start.checked_add(bytes)?)
}

pub(super) fn read_wide(fmt: PixelFormat, row: &[u8], x: usize) -> Option<[u16; 4]> {
    let pixel = row.get(wide_offset(fmt, x)?)?;
    let mut bgra = [u16::MAX; 4];
    for (dst, src) in bgra.iter_mut().zip(pixel.chunks_exact(2)) {
        *dst = u16::from_le_bytes([src[0], src[1]]);
    }
    if fmt == PIXEL_FORMAT_64BPP_PARGB {
        let alpha = u32::from(bgra[3]);
        for component in &mut bgra[..3] {
            let value = u32::from(*component) * 65535 + alpha / 2;
            *component = value.checked_div(alpha).unwrap_or(0).min(65535) as u16;
        }
    }
    Some(bgra)
}

pub(super) fn write_wide(fmt: PixelFormat, row: &mut [u8], x: usize, mut bgra: [u16; 4]) -> bool {
    let Some(pixel) = wide_offset(fmt, x).and_then(|range| row.get_mut(range)) else {
        return false;
    };
    if fmt == PIXEL_FORMAT_64BPP_PARGB {
        let alpha = u32::from(bgra[3]);
        for component in &mut bgra[..3] {
            *component = ((u32::from(*component) * alpha + 32767) / 65535) as u16;
        }
    }
    for (dst, value) in pixel.chunks_exact_mut(2).zip(bgra) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    true
}

// Source alpha is thresholded before quantization. Only pixels below the
// threshold may select the transparent entry, even if a transparent color
// would otherwise be closer to the incoming RGB.
struct Lookup {
    visible: Palette,
    original: [u8; 256],
    transparent: u8,
}

impl Lookup {
    fn new(palette: &Palette) -> Self {
        let mut entries = Vec::with_capacity(palette.entries.len());
        let mut original = [0; 256];
        let mut transparent = None;
        for (i, &color) in palette.entries.iter().enumerate() {
            if color >> 24 == 0 {
                transparent.get_or_insert(i as u8);
            } else {
                original[entries.len()] = i as u8;
                entries.push(color);
            }
        }
        Self {
            visible: Palette {
                flags: palette.flags,
                entries: Arc::new(entries),
            },
            original,
            // Without a transparent entry the documented fallback is the
            // nearest match for ARGB(0,0,0,0), regardless of source RGB.
            transparent: transparent.unwrap_or_else(|| palette.nearest(0) as u8),
        }
    }

    fn nearest(&self, argb: u32) -> u8 {
        self.original[self.visible.nearest(argb | 0xff00_0000)]
    }
}

// Ordered dithering quantizes into a *standard* color cube, then maps that
// cube into the caller's actual palette. The two need not have the same size.
struct Ordered {
    side: usize,
    ranks: [u8; 256],
    levels: [u32; 3],
    remap: [u8; 256],
}

impl Ordered {
    // One threshold per cell. GDI+ specifies the pattern family and size,
    // but not its orientation. Use the clockwise clustered-dot construction.
    // For dual spirals, alternate two centers displaced by half a tile on
    // both axes (Basics for Tone Reproduction, discussion of Fig. 3.15).
    fn thresholds(dither: u32) -> Result<(usize, [u8; 256]), GpStatus> {
        let bits = match dither {
            2 | 5 | 7 => 2,
            3 | 6 | 8 => 3,
            4 => 4,
            _ => return Err(STATUS_INVALID_PARAMETER),
        };
        let side = 1usize << bits;
        let mut ranks = [u8::MAX; 256];
        if dither <= 4 {
            // Recursive Bayer quadrant order, shared across all three sizes.
            for (i, rank) in ranks[..side * side].iter_mut().enumerate() {
                let (x, y) = (i % side, i / side);
                let mut value = 0;
                for bit in 0..bits {
                    value = 4 * value + 2 * (((x ^ y) >> bit) & 1) + ((y >> bit) & 1);
                }
                *rank = value as u8;
            }
        } else {
            let center = (side / 2 - 1) as isize;
            let (mut x, mut y) = (center, center);
            let (mut dx, mut dy) = (1isize, 0isize);
            let mut rank = 0u8;
            let mut length = 1;
            let mut remaining = 1;
            for _ in 0..side * side {
                let index = y as usize * side + x as usize;
                if ranks[index] == u8::MAX {
                    ranks[index] = rank;
                    rank += 1;
                    if dither >= 7 {
                        let paired_x = (x as usize + side / 2) % side;
                        let paired_y = (y as usize + side / 2) % side;
                        ranks[paired_y * side + paired_x] = rank;
                        rank += 1;
                    }
                }
                x += dx;
                y += dy;
                remaining -= 1;
                if remaining == 0 {
                    (dx, dy) = (-dy, dx);
                    if dy == 0 {
                        length += 1;
                    }
                    remaining = length;
                }
            }
        }
        Ok((side, ranks))
    }

    fn new(
        dither: u32,
        format: PixelFormat,
        kind: u32,
        lookup: Option<&Lookup>,
    ) -> Result<Self, GpStatus> {
        let mut remap = [0; 256];
        let levels = if let Some(lookup) = lookup {
            let fixed = palette::fixed(kind, false)?;
            for (index, color) in fixed.entries.iter().enumerate() {
                remap[index] = lookup.nearest(*color);
            }
            match kind {
                2 => [1, 1, 2],
                3..=7 => [kind - 1; 3],
                8 => [6, 7, 6],
                9 => [8, 8, 4],
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
        } else if format == PIXEL_FORMAT_16BPP_RGB565 {
            [32, 64, 32]
        } else {
            [32; 3]
        };
        let (side, ranks) = Self::thresholds(dither)?;
        Ok(Self {
            side,
            ranks,
            levels,
            remap,
        })
    }

    fn quantize(&self, x: usize, y: usize, color: u32) -> [u32; 3] {
        // Compare at the center of each threshold bin.
        let rank = self.ranks[(y % self.side) * self.side + x % self.side];
        let limit = 255 * (2 * u32::from(rank) + 1);
        let area = (self.side * self.side) as u32;
        let [_, r, g, b] = color.to_be_bytes().map(u32::from);
        let channels = if self.levels[0] == 1 {
            [0, 0, (299 * r + 587 * g + 114 * b + 500) / 1000]
        } else {
            [r, g, b]
        };
        std::array::from_fn(|c| {
            let scaled = channels[c] * (self.levels[c] - 1);
            scaled / 255 + u32::from((scaled % 255) * 2 * area > limit)
        })
    }

    fn index(&self, x: usize, y: usize, color: u32) -> u8 {
        let [r, g, b] = self.quantize(x, y, color);
        self.remap[((r * self.levels[1] + g) * self.levels[2] + b) as usize]
    }

    fn direct(&self, x: usize, y: usize, color: u32) -> u32 {
        let [r, g, b] = self.quantize(x, y, color);
        let green_shift = if self.levels[1] == 64 { 10 } else { 11 };
        (color & 0xff00_0000) | (r << 19) | (g << green_shift) | (b << 3)
    }
}

// Two rows of Floyd–Steinberg error, padded so out-of-image contributions
// land in unused columns and cannot carry over to the next scanline.
struct Diffusion {
    current: Vec<[f32; 3]>,
    next: Vec<[f32; 3]>,
}

impl Diffusion {
    fn new(width: usize) -> Result<Self, GpStatus> {
        let len = width.checked_add(2).ok_or(STATUS_OUT_OF_MEMORY)?;
        Ok(Self {
            current: buffer(len)?,
            next: buffer(len)?,
        })
    }

    fn adjust(&self, x: usize, color: u32) -> u32 {
        let mut bytes = color.to_be_bytes();
        for (v, error) in bytes[1..].iter_mut().zip(self.current[x + 1]) {
            *v = (f32::from(*v) + error).round().clamp(0., 255.) as u8;
        }
        u32::from_be_bytes(bytes)
    }

    fn propagate(&mut self, x: usize, adjusted: u32, result: u32) {
        let a = adjusted.to_be_bytes();
        let b = result.to_be_bytes();
        for c in 0..3 {
            let error = (f32::from(a[1 + c]) - f32::from(b[1 + c])) / 16.;
            self.current[x + 2][c] += 7. * error;
            self.next[x][c] += 3. * error;
            self.next[x + 1][c] += 5. * error;
            self.next[x + 2][c] += error;
        }
    }

    fn advance(&mut self) {
        std::mem::swap(&mut self.current, &mut self.next);
        self.next.fill([0.; 3]);
    }
}

fn buffer<T: Clone + Default>(len: usize) -> Result<Vec<T>, GpStatus> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(len, T::default());
    Ok(bytes)
}

fn convert(
    image: &GpImageObj,
    format: PixelFormat,
    bpp: u32,
    dither: u32,
    kind: u32,
    palette: Palette,
    threshold: f32,
) -> Result<GpImageObj, GpStatus> {
    let lookup = indexed::is_indexed(format).then(|| Lookup::new(&palette));
    // Direct 24bpp and wider formats store at least eight bits per RGB channel.
    // Only targets with fewer color levels need a spatial dither.
    let dither = if bpp < 24 { dither } else { 0 };
    let ordered = match dither {
        2..=8 => Some(Ordered::new(dither, format, kind, lookup.as_ref())?),
        _ => None,
    };
    let mut diffusion = (dither == ERROR_DIFFUSION)
        .then(|| Diffusion::new(image.width as usize))
        .transpose()?;

    let src_bpp = pixel_format_bpp(image.format).ok_or(STATUS_INVALID_PARAMETER)?;
    let src_bytes = min_row_bytes(image.width, src_bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let stride = aligned_stride(image.width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let len = stride
        .checked_mul(image.height as usize)
        .filter(|&len| len <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut bytes = buffer(len)?;
    let mut source = buffer(src_bytes)?;
    for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
        if !read_scanline(image, y as u32, src_bytes, &mut source) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // Matching direct formats can preserve every byte, including low
        // bits of wide components, without an unpremultiply round trip.
        if image.format == format && bpp >= 24 {
            row[..src_bytes].copy_from_slice(&source);
            continue;
        }
        if src_bpp >= 48 && bpp >= 48 {
            if !pixels::convert_wide_row(
                image.format,
                &source,
                0,
                format,
                row,
                image.width as usize,
            ) {
                return Err(STATUS_GENERIC_ERROR);
            }
            continue;
        }
        for x in 0..image.width as usize {
            let color = decode_image_pixel(image, &source, x).ok_or(STATUS_INVALID_PARAMETER)?;
            let adjusted = diffusion.as_ref().map_or(color, |d| d.adjust(x, color));
            if let Some(lut) = &lookup {
                // An almost-opaque 16-bit alpha can round to 255. The
                // threshold compares against the original alpha precision.
                let alpha = if src_bpp == 64 {
                    let offset = x * 8 + 6;
                    u16::from_le_bytes([source[offset], source[offset + 1]])
                } else {
                    (color >> 24) as u16 * 257
                };
                let transparent = f64::from(alpha) * 100. < f64::from(threshold) * 65535.;
                let index = if transparent {
                    lut.transparent
                } else if let Some(order) = &ordered {
                    order.index(x, y, adjusted)
                } else {
                    lut.nearest(adjusted)
                };
                if !indexed::put(format, row, x, index) {
                    return Err(STATUS_GENERIC_ERROR);
                }
                if !transparent {
                    if let Some(d) = &mut diffusion {
                        d.propagate(x, adjusted, palette.entries[index as usize]);
                    }
                }
            } else {
                let argb = ordered
                    .as_ref()
                    .map_or(adjusted, |o| o.direct(x, y, adjusted));
                if !encode_image_pixel(format, &palette, row, x, argb) {
                    return Err(STATUS_GENERIC_ERROR);
                }
                if let Some(d) = &mut diffusion {
                    let result =
                        decode_pixel_from_row(format, row, x).ok_or(STATUS_GENERIC_ERROR)?;
                    d.propagate(x, adjusted, result);
                }
            }
        }
        if let Some(d) = &mut diffusion {
            d.advance();
        }
    }
    let mut output = GpImageObj::new(
        image.width,
        image.height,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    );
    output.xres = image.xres;
    output.yres = image.yres;
    output.palette = palette;
    Ok(output)
}

pub(super) unsafe extern "win64" fn gdip_bitmap_convert_format(
    bitmap: Handle,
    format: PixelFormat,
    dither: u32,
    palette_type: u32,
    actual: *const u32,
    alpha_threshold_percent: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_image(bitmap) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !(0.0..=100.0).contains(&alpha_threshold_percent) || dither > ERROR_DIFFUSION {
        if !alpha_threshold_percent.is_finite() {
            crate::report_boundary_nan(
                "GdipBitmapConvertFormat",
                0,
                0,
                "non-finite alpha threshold",
            );
        }
        return STATUS_INVALID_PARAMETER;
    }
    // Raw Gray16 bitmaps are lockable, but Gray16 is not an accepted
    // destination for Bitmap::ConvertFormat.
    if format == PIXEL_FORMAT_16BPP_GRAYSCALE {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(bpp) = pixel_format_bpp(format) else {
        return if format == PIXEL_FORMAT_DONT_CARE {
            VALUE_OVERFLOW
        } else {
            STATUS_INVALID_PARAMETER
        };
    };
    let mut image = entry.lock().unwrap_or_else(|e| e.into_inner());
    if image.lock_state.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    // Indexed conversion always requires the actual palette. PaletteType is
    // only a hint for ordered dithering and is ignored for direct formats.
    let palette = if actual.is_null() {
        Palette::for_format(format)
    } else {
        match Palette::read(actual) {
            Ok(palette) => palette,
            Err(status) => return status,
        }
    };
    if indexed::is_indexed(format)
        && (actual.is_null()
            || palette.entries.is_empty()
            || palette.entries.len() > 1 << bpp
            || palette_type > 9
            || ((2..=8).contains(&dither) && palette_type < 2))
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Commit only after every row was decoded successfully. This also detaches
    // caller-owned Scan0 data without writing to the caller's old buffer.
    match convert(
        &image,
        format,
        bpp,
        dither,
        palette_type,
        palette,
        alpha_threshold_percent,
    ) {
        Ok(output) => {
            *image = output;
            STATUS_OK
        }
        Err(status) => status,
    }
}
crate::win64_bridge!(fn gdip_bitmap_convert_format(Handle, PixelFormat, u32, u32, *const u32, f32) -> GpStatus);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const ARGB: PixelFormat = PIXEL_FORMAT_32BPP_ARGB;
    const ONE: PixelFormat = PIXEL_FORMAT_1BPP_INDEXED;
    const FOUR: PixelFormat = PIXEL_FORMAT_4BPP_INDEXED;
    const EIGHT: PixelFormat = PIXEL_FORMAT_8BPP_INDEXED;
    const BW: [u32; 4] = [2, 2, 0xff00_0000, 0xffff_ffff];

    unsafe fn pixel(bitmap: Handle, x: i32, y: i32) -> u32 {
        let mut value = 0;
        assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut value), STATUS_OK);
        value
    }

    #[test]
    fn process_inks_keep_raw_noncanonical_values_and_convert_without_alpha() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut bitmap = null_mut();
            let mut raw = [0xa5, 0u8, 128, 255, 127, 255, 70, 5, 255, 0x5a];
            let original = raw;
            let format = PIXEL_FORMAT_32BPP_CMYK;
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 1, 8, format, raw.as_mut_ptr().add(1), &mut bitmap),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0), 0xff80_4000);
            assert_eq!(pixel(bitmap, 1, 0), 0xff00_0000);
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, format, 0, 0, null(), 0.),
                STATUS_OK
            );
            let mut data: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(bitmap, null(), 1, format, &mut data),
                STATUS_OK
            );
            assert_eq!(std::slice::from_raw_parts(data.scan0, 8), &original[1..9]);
            assert_eq!(GdipBitmapUnlockBits(bitmap, &mut data), STATUS_OK);
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, ARGB, 0, 0, null(), 0.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0), 0xff80_4000);
            assert_eq!(GdipBitmapSetPixel(bitmap, 0, 0, 0x1180_0040), STATUS_OK);
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, format, 0, 0, null(), 0.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0), 0xff80_0040);
            assert_eq!(
                GdipBitmapLockBits(bitmap, null(), 1, format, &mut data),
                STATUS_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(data.scan0, 8),
                &[0, 255, 128, 127, 0, 0, 0, 255]
            );
            assert_eq!(GdipBitmapUnlockBits(bitmap, &mut data), STATUS_OK);
            assert_eq!(raw, original);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn mixed_stack_threshold_detaches_signed_scan0_and_packs_palette_indices() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut bitmap = null_mut();
            let mut raw = [0xadu8; 18];
            raw[1..9].copy_from_slice(&[0x99, 0xbb, 0xaa, 255, 0x11, 0x22, 0x33, 0]);
            raw[9..17].copy_from_slice(&[0x11, 0x22, 0x33, 127, 0x11, 0x22, 0x33, 128]);
            let original = raw;
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, -8, ARGB, raw.as_mut_ptr().add(9), &mut bitmap),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetResolution(bitmap, 72., 144.), STATUS_OK);

            let mut storage = [0xa5u8; 22];
            let palette = storage.as_mut_ptr().add(1).cast::<u32>();
            let colors = [1, 3, 0xff33_2211u32, 0, 0xffaa_bb99];
            palette.cast::<[u32; 5]>().write_unaligned(colors);
            #[cfg(target_arch = "aarch64")]
            let status = gdip_bitmap_convert_format::bridge(
                bitmap as u64,
                0xfeed_beef_0000_0000 | FOUR as u64,
                1,
                0,
                palette as u64,
                0xdead_beef_0000_0000 | u64::from(50f32.to_bits()),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0.,
                0.,
                0.,
                0.,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let status = gdip_bitmap_convert_format(bitmap, FOUR, 1, 0, palette, 50.);
            assert_eq!(status, STATUS_OK);
            assert_eq!(raw, original);
            assert_eq!((storage[0], storage[21]), (0xa5, 0xa5));
            raw.fill(0);
            storage.fill(0);
            let mut actual = [0u32; 5];
            assert_eq!(
                GdipGetImagePalette(bitmap, actual.as_mut_ptr(), 20),
                STATUS_OK
            );
            assert_eq!(actual, colors);
            let mut format = 0;
            assert_eq!(GdipGetImagePixelFormat(bitmap, &mut format), STATUS_OK);
            assert_eq!(format, FOUR);
            let (mut dx, mut dy) = (0., 0.);
            assert_eq!(GdipGetImageHorizontalResolution(bitmap, &mut dx), STATUS_OK);
            assert_eq!(GdipGetImageVerticalResolution(bitmap, &mut dy), STATUS_OK);
            assert_eq!((dx, dy), (72., 144.));
            let mut bits: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(bitmap, null(), 1, FOUR, &mut bits),
                STATUS_OK
            );
            assert_eq!(bits.stride, 4);
            assert_eq!((bits.scan0.read(), bits.scan0.add(4).read()), (0x10, 0x21));
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, ARGB, 0, 0, null(), 0.),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(GdipBitmapUnlockBits(bitmap, &mut bits), STATUS_OK);

            assert_eq!(
                gdip_bitmap_convert_format(bitmap, ARGB, 0, u32::MAX, null(), 0.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0), 0);
            assert_eq!(pixel(bitmap, 1, 0), colors[2]);
            assert_eq!(pixel(bitmap, 0, 1), colors[4]);
            assert_eq!(pixel(bitmap, 1, 1), 0);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn alpha_threshold_endpoints_black_fallback_and_failure_atomicity() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(3, 1, 0, ARGB, null_mut(), &mut bitmap),
                STATUS_OK
            );
            let transparent = [1, 3, 0x00ff_ffffu32, 0xff00_0000, 0xffff_ffff];
            let empty = [0u32, 0];
            assert_eq!(GdipBitmapSetPixel(bitmap, 1, 0, 0x7f33_4411), STATUS_OK);
            for (format, dither, kind, palette, threshold, expected) in [
                (ONE, 0, 2, null(), 0., STATUS_INVALID_PARAMETER),
                (FOUR, 0, 3, null(), 0., STATUS_INVALID_PARAMETER),
                (
                    ONE,
                    1,
                    0,
                    transparent.as_ptr(),
                    50.,
                    STATUS_INVALID_PARAMETER,
                ),
                (EIGHT, 1, 0, empty.as_ptr(), 50., STATUS_INVALID_PARAMETER),
                (EIGHT, 2, 0, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (EIGHT, 10, 0, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (EIGHT, 1, 10, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (EIGHT, 1, 0, BW.as_ptr(), f32::NAN, STATUS_INVALID_PARAMETER),
                (EIGHT, 1, 0, BW.as_ptr(), 100.1, STATUS_INVALID_PARAMETER),
                (ONE, 5, 0, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (ONE, 6, 1, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (ONE, 7, 0, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (ONE, 8, 1, BW.as_ptr(), 0., STATUS_INVALID_PARAMETER),
                (0, 0, 0, null(), 0., VALUE_OVERFLOW),
                (
                    PIXEL_FORMAT_16BPP_GRAYSCALE,
                    0,
                    0,
                    null(),
                    0.,
                    STATUS_INVALID_PARAMETER,
                ),
                (0x0000_20ff, 0, 0, null(), 0., STATUS_INVALID_PARAMETER),
            ] {
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, format, dither, kind, palette, threshold),
                    expected
                );
                let mut actual = 0;
                assert_eq!(GdipGetImagePixelFormat(bitmap, &mut actual), STATUS_OK);
                assert_eq!(actual, ARGB);
                assert_eq!(pixel(bitmap, 1, 0), 0x7f33_4411);
            }
            for (threshold, palette, expected) in [
                (0., transparent.as_ptr(), 0xffff_ffff),
                (100., transparent.as_ptr(), 0x00ff_ffff),
                (100., BW.as_ptr(), 0xff00_0000),
            ] {
                for (x, alpha) in [0u32, 254, 255].into_iter().enumerate() {
                    assert_eq!(
                        GdipBitmapSetPixel(bitmap, x as i32, 0, alpha << 24 | 0x00ff_ffff),
                        STATUS_OK
                    );
                }
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, EIGHT, 1, 0, palette, threshold),
                    STATUS_OK
                );
                assert_eq!(pixel(bitmap, 0, 0), expected);
                assert_eq!(pixel(bitmap, 1, 0), expected);
                assert_eq!(pixel(bitmap, 2, 0), 0xffff_ffff);
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, ARGB, 0, 0, null(), 0.),
                    STATUS_OK
                );
            }
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn ordered_maps_standard_colors_to_actual_palette_and_diffusion_reaches_next_row() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut raw = [0xff80_8080u32; 16];
            let reverse = [2, 2, BW[3], BW[2]];
            for (dither, rows) in [
                (0, [0x00, 0x00, 0x00, 0x00]),
                (2, [0x50, 0xa0, 0x50, 0xa0]),
                (3, [0x50, 0xa0, 0x50, 0xa0]),
                // At (1,0), 128/255 lies just above bin 128.5/256.
                (4, [0x10, 0xa0, 0x50, 0xa0]),
                (5, [0x30, 0x10, 0x10, 0xf0]),
                (6, [0xf0, 0x80, 0x80, 0x80]),
                (7, [0x60, 0x90, 0x90, 0x60]),
                (8, [0x30, 0x30, 0xc0, 0xc0]),
                (9, [0x50, 0xa0, 0x50, 0xa0]),
            ] {
                let mut bitmap = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(4, 4, 16, ARGB, raw.as_mut_ptr().cast(), &mut bitmap),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, ONE, dither, 2, reverse.as_ptr(), 0.),
                    STATUS_OK
                );
                let mut data: BitmapData = std::mem::zeroed();
                assert_eq!(
                    GdipBitmapLockBits(bitmap, null(), 1, ONE, &mut data),
                    STATUS_OK
                );
                for (y, expected) in rows.into_iter().enumerate() {
                    assert_eq!(
                        data.scan0.add(y * 4).read(),
                        expected,
                        "dither {dither}, y {y}"
                    );
                }
                assert_eq!(GdipBitmapUnlockBits(bitmap, &mut data), STATUS_OK);
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn ordered_and_spiral_thresholds_cover_every_level_and_repeat_per_tile() {
        let palette = palette::fixed(2, false).unwrap();
        let lookup = Lookup::new(&palette);
        for (dither, side) in [(2, 4), (3, 8), (4, 16), (5, 4), (6, 8), (7, 4), (8, 8)] {
            let ordered = Ordered::new(dither, ONE, 2, Some(&lookup)).unwrap();
            assert_eq!(ordered.side, side);
            let area = side * side;
            let mut ranks = ordered.ranks[..area].to_vec();
            ranks.sort_unstable();
            assert!(ranks.into_iter().eq((0..area).map(|i| i as u8)));
            let mut last = 0;
            for v in 0..=255 {
                let color = 0xff00_0000 | v * 0x010101;
                let mut lit = 0;
                for y in 0..side {
                    for x in 0..side {
                        let index = ordered.index(x, y, color);
                        assert_eq!(index, ordered.index(x + side, y + 2 * side, color));
                        lit += index as usize;
                    }
                }
                assert_eq!(lit, (v as usize * area + 127) / 255);
                assert!(lit >= last);
                last = lit;
            }
            if dither >= 7 {
                for y in 0..side {
                    for x in 0..side {
                        let other = ((y + side / 2) % side) * side + (x + side / 2) % side;
                        assert_eq!(ordered.ranks[y * side + x] ^ 1, ordered.ranks[other]);
                    }
                }
            }
        }
    }

    #[test]
    fn spiral_dithering_respects_transparent_indices_and_sixteen_bit_channel_widths() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            for dither in 5..=8 {
                let mut raw = [0xff80_8080u32; 64];
                raw[0] = 0x7fff_ffff;
                let mut bitmap = null_mut();
                let palette = [1, 3, BW[2], BW[3], 0];
                assert_eq!(
                    GdipCreateBitmapFromScan0(8, 8, 32, ARGB, raw.as_mut_ptr().cast(), &mut bitmap),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, FOUR, dither, 2, palette.as_ptr(), 50.),
                    STATUS_OK
                );
                assert_eq!(pixel(bitmap, 0, 0), 0);
                assert_eq!(pixel(bitmap, 1, 1) >> 24, 255);
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
                raw.fill(0xff80_8080);
                for fmt in [PIXEL_FORMAT_16BPP_RGB565, PIXEL_FORMAT_16BPP_RGB555] {
                    assert_eq!(
                        GdipCreateBitmapFromScan0(
                            8,
                            8,
                            32,
                            ARGB,
                            raw.as_mut_ptr().cast(),
                            &mut bitmap
                        ),
                        STATUS_OK
                    );
                    assert_eq!(
                        gdip_bitmap_convert_format(bitmap, fmt, dither, 3, null(), 0.),
                        STATUS_OK
                    );
                    let mut lock: BitmapData = std::mem::zeroed();
                    assert_eq!(
                        GdipBitmapLockBits(bitmap, null(), IMAGE_LOCK_MODE_READ, fmt, &mut lock),
                        STATUS_OK
                    );
                    let mut red_high = 0;
                    let mut green_high = 0;
                    let green_bits = if fmt == PIXEL_FORMAT_16BPP_RGB565 {
                        6
                    } else {
                        5
                    };
                    for y in 0..8 {
                        let row = lock.scan0.offset(y * lock.stride as isize).cast::<u16>();
                        for x in 0..8 {
                            let data = row.add(x).read_unaligned();
                            let red = data >> (5 + green_bits);
                            let green = (data >> 5) & ((1 << green_bits) - 1);
                            assert!(matches!(red, 15 | 16));
                            assert_eq!(red, data & 31);
                            red_high += i32::from(red == 16);
                            green_high += i32::from(green == (1 << (green_bits - 1)));
                        }
                    }
                    assert_eq!(red_high, 36);
                    assert_eq!(green_high, if green_bits == 6 { 40 } else { 36 });
                    assert_eq!(GdipBitmapUnlockBits(bitmap, &mut lock), STATUS_OK);
                    assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
                }
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn wide_helpers_validate_pixel_spans_and_alpha_limits() {
        const P: PixelFormat = PIXEL_FORMAT_64BPP_PARGB;
        let mut raw = [0xa5; 18];
        assert!(!write_wide(P, &mut raw[..7], 0, [1; 4]));
        assert!(!write_wide(ARGB, &mut raw, 0, [1; 4]));
        assert!(!write_wide(P, &mut raw, usize::MAX, [1; 4]));
        assert_eq!(read_wide(P, &raw, usize::MAX), None);
        assert_eq!(read_wide(P, &raw[..15], 1), None);
        assert_eq!(raw, [0xa5; 18]);
        assert!(write_wide(
            P,
            &mut raw[1..17],
            1,
            [3, 0x1233, 0xffff, 0x5555]
        ));
        assert_eq!(&raw[9..17], &[1, 0, 0x11, 6, 0x55, 0x55, 0x55, 0x55]);
        assert_eq!(
            read_wide(P, &raw[1..17], 1),
            Some([3, 0x1233, 0xffff, 0x5555])
        );
        assert_eq!(&raw[..9], &[0xa5; 9]);
        assert_eq!(raw[17], 0xa5);
        raw[15..17].fill(0);
        assert_eq!(read_wide(P, &raw[1..17], 1), Some([0; 4]));
        // An over-saturated premultiplied input must clamp, never wrap.
        raw[15] = 1;
        assert_eq!(read_wide(P, &raw[1..17], 1), Some([65535, 65535, 65535, 1]));
    }

    unsafe fn locked_words(bitmap: Handle, format: PixelFormat) -> Vec<u16> {
        let mut lock: BitmapData = std::mem::zeroed();
        assert_eq!(
            GdipBitmapLockBits(bitmap, null(), IMAGE_LOCK_MODE_READ, format, &mut lock),
            STATUS_OK
        );
        let channels = if format == PIXEL_FORMAT_48BPP_RGB {
            3
        } else {
            4
        };
        let mut values = Vec::new();
        for y in 0..lock.height {
            let row = lock
                .scan0
                .offset(lock.stride as isize * y as isize)
                .cast::<u16>();
            for x in 0..lock.width as usize * channels {
                values.push(row.add(x).read_unaligned());
            }
        }
        assert_eq!(GdipBitmapUnlockBits(bitmap, &mut lock), STATUS_OK);
        values
    }

    #[test]
    fn extended_conversion_preserves_original_sixteen_bit_samples_across_signed_rows() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            const RGB: PixelFormat = PIXEL_FORMAT_48BPP_RGB;
            const A: PixelFormat = PIXEL_FORMAT_64BPP_ARGB;
            const P: PixelFormat = PIXEL_FORMAT_64BPP_PARGB;
            let input: [[u16; 4]; 4] = [
                [3, 0x1233, 0xffff, 0x5555],
                [0x0001, 0x8001, 0xfffe, 0xffff],
                [0x1111, 0x5678, 0x9abc, 0],
                [0x3333, 0x4444, 0x5555, 0xffff],
            ];
            let mut raw = [0xa5u8; 34];
            for (i, bgra) in input.into_iter().enumerate() {
                let offset = 17 - (i / 2) * 16 + (i % 2) * 8;
                raw.as_mut_ptr()
                    .add(offset)
                    .cast::<[u16; 4]>()
                    .write_unaligned(bgra);
            }
            let original = raw;
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, -16, A, raw.as_mut_ptr().add(17), &mut bitmap),
                STATUS_OK
            );
            let convert = |format| {
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, format, 0, 0, null(), 0.),
                    STATUS_OK
                );
                let mut actual = 0;
                assert_eq!(GdipGetImagePixelFormat(bitmap, &mut actual), STATUS_OK);
                assert_eq!(actual, format);
                locked_words(bitmap, format)
            };
            assert_eq!(convert(A), input.as_flattened());
            assert_eq!(raw, original);
            raw.fill(0);
            let mut expected = input;
            expected[0] = [1, 0x0611, 0x5555, 0x5555];
            expected[2] = [0; 4];
            assert_eq!(convert(P), expected.as_flattened());
            assert_eq!(convert(P), expected.as_flattened());
            expected[0] = input[0];
            assert_eq!(convert(A), expected.as_flattened());
            let rgb = expected.map(|[b, g, r, _]| [b, g, r]);
            assert_eq!(convert(RGB), rgb.as_flattened());
            let opaque = rgb.map(|[b, g, r]| [b, g, r, 65535]);
            assert_eq!(convert(P), opaque.as_flattened());
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn extended_formats_round_trip_argb_and_threshold_full_precision_alpha() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut bitmap = null_mut();
            let mut pixels = [0x8011_2233u32, 0xff44_5566, 0xff00_0000, 0xffff_ffff];
            for format in [
                PIXEL_FORMAT_48BPP_RGB,
                PIXEL_FORMAT_64BPP_ARGB,
                PIXEL_FORMAT_64BPP_PARGB,
            ] {
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        4,
                        1,
                        16,
                        ARGB,
                        pixels.as_mut_ptr().cast(),
                        &mut bitmap
                    ),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_bitmap_convert_format(bitmap, format, 0, 0, null(), 0.),
                    STATUS_OK
                );
                for fmt in [format, ARGB] {
                    assert_eq!(
                        gdip_bitmap_convert_format(bitmap, fmt, 0, 0, null(), 0.),
                        STATUS_OK
                    );
                    for (i, value) in pixels.iter().copied().enumerate() {
                        let expected = if format == PIXEL_FORMAT_48BPP_RGB {
                            value | 0xff00_0000
                        } else {
                            value
                        };
                        assert_eq!(pixel(bitmap, i as i32, 0), expected);
                    }
                }
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            }

            let mut wide = [0xffffu16; 8];
            wide[3] = 0xfffe;
            let palette = [1, 2, 0u32, 0xffff_ffff];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    16,
                    PIXEL_FORMAT_64BPP_ARGB,
                    wide.as_mut_ptr().cast(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, ONE, 1, 0, palette.as_ptr(), 100.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0), 0);
            assert_eq!(pixel(bitmap, 1, 0), 0xffff_ffff);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn premultiplied_and_sixteen_bit_targets_have_distinct_storage() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut raw = [0x55ff_9933u32, 0xff00_ff00];
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 1, 8, ARGB, raw.as_mut_ptr().cast(), &mut bitmap),
                STATUS_OK
            );
            let pargb = PIXEL_FORMAT_32BPP_PARGB;
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, pargb, 9, 0, null(), 0.),
                STATUS_OK
            );
            let mut data: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(bitmap, null(), 1, pargb, &mut data),
                STATUS_OK
            );
            assert_eq!(data.scan0.cast::<u32>().read_unaligned(), 0x5555_3311);
            assert_eq!(GdipBitmapUnlockBits(bitmap, &mut data), STATUS_OK);
            assert_eq!(pixel(bitmap, 0, 0), raw[0]);
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, PIXEL_FORMAT_16BPP_ARGB1555, 1, 0, null(), 0.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0) >> 24, 0);
            assert_eq!(pixel(bitmap, 1, 0), raw[1]);
            assert_eq!(
                gdip_bitmap_convert_format(bitmap, PIXEL_FORMAT_16BPP_RGB565, 2, 0, null(), 0.),
                STATUS_OK
            );
            assert_eq!(pixel(bitmap, 0, 0) >> 24, 255);
            assert_eq!(pixel(bitmap, 1, 0), raw[1]);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn convert_format_name_and_ordinal() {
        let _: unsafe extern "win64" fn(
            Handle,
            PixelFormat,
            u32,
            u32,
            *const u32,
            f32,
        ) -> GpStatus = gdip_bitmap_convert_format;
        let ptr = crate::bridge_entry!(gdip_bitmap_convert_format);
        assert_eq!(
            crate::lookup("gdiplus.dll", "GdipBitmapConvertFormat"),
            Some(ptr)
        );
        assert_eq!(crate::lookup_ordinal("gdiplus.dll", 623), Some(ptr));
    }
}
