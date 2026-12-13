//! Image resampling for Graphics::DrawImage and transformed texture brushes.
//! The Windows SDK gdiplusenums.h InterpolationMode contract distinguishes
//! ordinary interpolation from prefiltered high-quality modes. A box filter
//! integrates source texel areas on shrinking axes. Cubic reconstruction
//! uses Catmull-Rom weights. Both work with premultiplied color so invisible
//! components never bleed through an edge. Windows does not specify its
//! kernel coefficients, so these filters do not promise bit-exact parity.

use super::*;
use std::borrow::Cow;

const BICUBIC: i32 = 4;
const HQ_BILINEAR: i32 = 6;
const HQ_BICUBIC: i32 = 7;

pub(super) struct Filter<'a> {
    pixels: Cow<'a, [u32]>,
    width: u32,
    height: u32,
    origin: [f32; 2],
    factor: [f32; 2],
    mode: i32,
    effects: Option<&'a attributes::Effects>,
}

#[derive(Clone, Copy)]
struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Region {
    fn bounded(rect: GpRectF, w: u32, h: u32) -> Option<Self> {
        let x = rect.x.min(rect.x + rect.width);
        let y = rect.y.min(rect.y + rect.height);
        let width = rect.width.abs();
        let height = rect.height.abs();
        if [x, y, width, height].iter().any(|v| v.fract() != 0.0)
            || x < 0.0
            || y < 0.0
            || width < 1.0
            || height < 1.0
            || x + width > w as f32
            || y + height > h as f32
        {
            return None;
        }
        Some(Self {
            x: x as u32,
            y: y as u32,
            width: width as u32,
            height: height as u32,
        })
    }
}

// Pick a prefiltered grid in source space. The inverse-transform derivatives
// estimate the number of source pixels per destination pixel, including 90°
// rotations and unequal scale on the two axes. No prefilter is built when
// both dimensions are enlarged, or for the normal interpolation modes.
pub(super) fn footprint(inverse: &[f32; 6], x: f32, y: f32) -> [f32; 2] {
    [
        inverse[0].hypot(inverse[2]) * x.abs(),
        inverse[1].hypot(inverse[3]) * y.abs(),
    ]
}

impl<'a> Filter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        pixels: &'a [u32],
        width: u32,
        height: u32,
        mode: i32,
        effects: Option<&'a attributes::Effects>,
        crop: Option<GpRectF>,
        step: [f32; 2],
        poll: &mut abort::Poll,
    ) -> Result<Self, GpStatus> {
        if width == 0
            || height == 0
            || width > MAX_IMAGE_DIM
            || height > MAX_IMAGE_DIM
            || (width as usize).checked_mul(height as usize) != Some(pixels.len())
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut result = Self {
            pixels: Cow::Borrowed(pixels),
            width,
            height,
            origin: [0.0; 2],
            factor: [1.0; 2],
            mode,
            effects,
        };
        if !matches!(mode, HQ_BILINEAR | HQ_BICUBIC) || (step[0] <= 1.0 && step[1] <= 1.0) {
            return Ok(result);
        }
        if step.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // With tiling or a custom border, keep one complete period. For
        // an ordinary integer crop, align box boundaries to the crop itself.
        let area = crop
            .filter(|_| effects.is_none())
            .and_then(|rect| Region::bounded(rect, width, height))
            .unwrap_or(Region {
                x: 0,
                y: 0,
                width,
                height,
            });
        let size = |n: u32, span: f32| ((n as f32 / span.max(1.0)).round() as u32).clamp(1, n);
        let w = size(area.width, step[0]);
        let h = size(area.height, step[1]);
        if (w, h) == (area.width, area.height) {
            return Ok(result);
        }
        let reduced = reduce(pixels, width, area, w, h, poll)?;
        result.pixels = Cow::Owned(reduced);
        result.width = w;
        result.height = h;
        result.origin = [area.x as f32, area.y as f32];
        result.factor = [w as f32 / area.width as f32, h as f32 / area.height as f32];
        Ok(result)
    }

    pub(super) fn at(&self, x: f32, y: f32) -> u32 {
        let sx = (x - self.origin[0]) * self.factor[0];
        let sy = (y - self.origin[1]) * self.factor[1];
        if matches!(self.mode, BICUBIC | HQ_BICUBIC) {
            self.cubic(sx - 0.5, sy - 0.5)
        } else {
            sample_argb_snapshot(
                &self.pixels,
                self.width,
                self.height,
                sx,
                sy,
                self.mode == INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                self.effects,
            )
        }
    }

    fn texel(&self, x: i32, y: i32) -> u32 {
        if let Some(effects) = self.effects {
            return effects.sample(&self.pixels, self.width, self.height, x, y);
        }
        let x = x.clamp(0, self.width as i32 - 1) as usize;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        self.pixels[y * self.width as usize + x]
    }

    fn cubic(&self, x: f32, y: f32) -> u32 {
        let (ix, iy) = (x.floor(), y.floor());
        let (cx, cy) = (ix as i32, iy as i32);
        let (tx, ty) = (x - ix, y - iy);
        if tx == 0.0 && ty == 0.0 {
            return self.texel(cx, cy);
        }
        let wx = cubic_weights(tx);
        let wy = cubic_weights(ty);
        let mut alpha = 0.0;
        let mut rgb = [0.0; 3];
        for (j, vertical) in wy.into_iter().enumerate() {
            if vertical == 0.0 {
                continue;
            }
            for (i, horizontal) in wx.into_iter().enumerate() {
                if horizontal == 0.0 {
                    continue;
                }
                let pixel = self.texel(
                    cx.saturating_add(i as i32 - 1),
                    cy.saturating_add(j as i32 - 1),
                );
                let [a, r, g, b] = pixel.to_be_bytes();
                let weight = f32::from(a) * vertical * horizontal;
                alpha += weight;
                for (v, c) in rgb.iter_mut().zip([r, g, b]) {
                    *v += f32::from(c) * weight;
                }
            }
        }
        if alpha < 0.5 {
            return 0;
        }
        // Negative outer taps may overshoot the destination gamut.
        let [r, g, b] = rgb.map(|v| (v / alpha).round().clamp(0.0, 255.0) as u8);
        u32::from_be_bytes([alpha.round().min(255.0) as u8, r, g, b])
    }
}

fn cubic_weights(t: f32) -> [f32; 4] {
    let q = 1.0 - t;
    [
        -0.5 * t * q * q,
        1.0 + t * t * (1.5 * t - 2.5),
        1.0 + q * q * (1.5 * q - 2.5),
        -0.5 * q * t * t,
    ]
}

// Express overlap in integer units of 1/w by 1/h of a source texel.
// Each output pixel then covers exactly area.width * area.height units.
// GDI+ image dimensions and the existing buffer bound keep all weighted
// 8-bit color sums within u64, even for a reduction to one pixel.
fn reduce(
    pixels: &[u32],
    stride: u32,
    area: Region,
    w: u32,
    h: u32,
    poll: &mut abort::Poll,
) -> Result<Vec<u32>, GpStatus> {
    let len = (w as usize)
        .checked_mul(h as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES / 4)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut dst = Vec::new();
    dst.try_reserve_exact(len)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let units = u64::from(area.width) * u64::from(area.height);
    for y in 0..h {
        let top = y * area.height;
        let bottom = top + area.height;
        for x in 0..w {
            let left = x * area.width;
            let right = left + area.width;
            let begin = left / w;
            let end = right.div_ceil(w);
            let mut alpha = 0u64;
            let mut rgb = [0u64; 3];
            for j in top / h..bottom.div_ceil(h) {
                if poll.due((end - begin) as usize) {
                    poll.check()?;
                }
                let wy = bottom.min((j + 1) * h) - top.max(j * h);
                let row = (area.y + j) as usize * stride as usize + area.x as usize;
                for i in begin..end {
                    let wx = right.min((i + 1) * w) - left.max(i * w);
                    let [a, r, g, b] = pixels[row + i as usize].to_be_bytes();
                    let weight = u64::from(a) * u64::from(wx) * u64::from(wy);
                    alpha += weight;
                    for (v, c) in rgb.iter_mut().zip([r, g, b]) {
                        *v += u64::from(c) * weight;
                    }
                }
            }
            let out_alpha = ((alpha + units / 2) / units) as u8;
            if out_alpha == 0 {
                dst.push(0);
                continue;
            }
            let [r, g, b] = rgb.map(|v| ((v + alpha / 2) / alpha) as u8);
            dst.push(u32::from_be_bytes([out_alpha, r, g, b]));
        }
    }
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_reconstruction_keeps_transparent_chroma_out_of_edges() {
        let pixels = [0x00ff0000, 0xff00ff00, 0x000000ff, 0x00ffffff];
        let mut poll = abort::Poll::default();
        for (mode, expected) in [
            (3, 0x8000ff00),
            (4, 0x8f00ff00),
            (6, 0x8000ff00),
            (7, 0x8f00ff00),
        ] {
            let filter =
                Filter::new(&pixels, 4, 1, mode, None, None, [1.0, 1.0], &mut poll).unwrap();
            assert_eq!(filter.at(2.0, 0.5), expected);
            assert_eq!(filter.at(1.5, 0.5), 0xff00ff00);
        }
        let reduced = Filter::new(&pixels, 4, 1, 7, None, None, [4.0, 1.0], &mut poll).unwrap();
        assert_eq!(reduced.at(2.0, 0.5), 0x4000ff00);
    }

    #[test]
    fn area_reduction_aligns_crops_and_prefilters_both_affine_axes() {
        let mut poll = abort::Poll::default();
        let pixels = [0xffff0000, 0xff0000ff, 0xff0000ff, 0xffff0000];
        let crop = GpRectF {
            x: 1.0,
            y: 0.0,
            width: 2.0,
            height: 1.0,
        };
        let filter =
            Filter::new(&pixels, 4, 1, 6, None, Some(crop), [2.0, 1.0], &mut poll).unwrap();
        assert_eq!(filter.at(2.0, 0.5), 0xff0000ff);
        let flip = GpRectF {
            x: 3.0,
            width: -2.0,
            ..crop
        };
        let reversed =
            Filter::new(&pixels, 4, 1, 7, None, Some(flip), [2.0, 1.0], &mut poll).unwrap();
        assert_eq!(reversed.at(2.0, 0.5), 0xff0000ff);
        let inv = [0.0, 2.0, -4.0, 0.0, 11.0, 8.0];
        assert_eq!(footprint(&inv, 1.0, -3.0), [4.0, 6.0]);
        let tile = attributes::Effects::default();
        let wrapped =
            Filter::new(&pixels, 4, 1, 4, Some(&tile), None, [1.0, 1.0], &mut poll).unwrap();
        assert_eq!(wrapped.at(-1.5, 0.5), pixels[2]);
        assert_eq!(wrapped.at(1.75, 0.5), wrapped.at(5.75, 0.5));
    }

    #[test]
    fn fractional_box_weights_match_exact_replicated_texel_averages() {
        let mut poll = abort::Poll::default();
        // Independent reference raster. Each source texel occupies w*h
        // subpixels, each output pixel covers exactly sw*sh subpixels.
        for sw in 1..=7u32 {
            for sh in 1..=6u32 {
                let pixels: Vec<u32> = (0..sw * sh).map(|i| i.wrapping_mul(0x59993d87)).collect();
                for w in 1..=sw {
                    for h in 1..=sh {
                        let area = Region {
                            x: 0,
                            y: 0,
                            width: sw,
                            height: sh,
                        };
                        let reduced = reduce(&pixels, sw, area, w, h, &mut poll).unwrap();
                        for y in 0..h {
                            for x in 0..w {
                                let mut rgb = [0u32; 3];
                                let mut alpha = 0u32;
                                for j in 0..sh {
                                    for i in 0..sw {
                                        let index = ((y * sh + j) / h) * sw + (x * sw + i) / w;
                                        let [a, r, g, b] =
                                            pixels[index as usize].to_be_bytes().map(u32::from);
                                        alpha += a;
                                        for (channel, v) in rgb.iter_mut().zip([r, g, b]) {
                                            *channel += v * a;
                                        }
                                    }
                                }
                                let a = ((alpha + (sw * sh) / 2) / (sw * sh)) as u8;
                                let expected = if a == 0 {
                                    0
                                } else {
                                    let [r, g, b] = rgb.map(|v| ((v + alpha / 2) / alpha) as u8);
                                    u32::from_be_bytes([a, r, g, b])
                                };
                                assert_eq!(reduced[(y * w + x) as usize], expected);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn draw_image_and_texture_fills_observe_interpolation_mode() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null: *mut c_void = std::ptr::null_mut();
            let (mut src, mut dst, mut graphics, mut brush) = (null, null, null, null);
            let mut data = [0xff000000u32, 0xffffffff, 0xff000000, 0xff000000];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    4,
                    1,
                    16,
                    PIXEL_FORMAT_32BPP_ARGB,
                    data.as_mut_ptr().cast(),
                    &mut src
                ),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateBitmapFromScan0(1, 1, 0, PIXEL_FORMAT_32BPP_ARGB, null.cast(), &mut dst),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut graphics), STATUS_OK);
            for (mode, expected) in [
                (3, 0xff808080),
                (4, 0xff8f8f8f),
                (5, 0xff000000),
                (6, 0xff404040),
                (7, 0xff404040),
            ] {
                assert_eq!(GdipSetInterpolationMode(graphics, mode), STATUS_OK);
                assert_eq!(GdipDrawImageRectI(graphics, src, 0, 0, 1, 1), STATUS_OK);
                let mut color = 0;
                assert_eq!(GdipBitmapGetPixel(dst, 0, 0, &mut color), STATUS_OK);
                assert_eq!(color, expected, "mode {mode}");
            }
            assert_eq!(GdipCreateTexture(src, 0, &mut brush), STATUS_OK);
            assert_eq!(
                texture::gdip_scale_texture_transform(brush, 0.25, 1.0, 0),
                STATUS_OK
            );
            assert_eq!(GdipGraphicsClear(graphics, 0xff000000), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, brush, 0, 0, 1, 1), STATUS_OK);
            let mut color = 0;
            assert_eq!(GdipBitmapGetPixel(dst, 0, 0, &mut color), STATUS_OK);
            assert_eq!(color, 0xff404040);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
