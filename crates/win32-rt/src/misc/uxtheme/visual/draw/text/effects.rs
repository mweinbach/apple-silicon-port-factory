//! Build text outlines, glow and continuous shadows from actual glyph
//! coverage in a private, top-down 32-bit DIB. The filters approximate
//! Windows' rasterization. They are independent of the guest's encoding.

use super::*;
use std::collections::VecDeque;

pub(super) struct Effects {
    pub(super) border: i32,
    pub(super) border_color: u32,
    pub(super) glow: i32,
    pub(super) glow_color: u32,
    pub(super) shadow: i32,
    pub(super) shadow_color: u32,
    pub(super) offset: [i32; 2],
}

impl Effects {
    pub(super) unsafe fn paint(
        self,
        dc: usize,
        bounds: RECT,
        draw: &mut impl FnMut(usize, &mut RECT) -> bool,
    ) -> Result<(), HRESULT> {
        if self.border < 0 || self.glow < 0 || !(0..=2).contains(&self.shadow) {
            return Err(E_INVALIDARG);
        }
        let padding = self.border.max(self.glow).max(i32::from(self.shadow == 2));
        let mask = if padding > 0 {
            Some(Mask::capture(dc, bounds, padding, self.border, draw)?)
        } else {
            None
        };
        if let Some(mask) = &mask {
            if self.glow > 0 {
                let glow = mask.blur(self.glow as usize);
                mask.blend(dc, &glow, self.glow_color, [0, 0])?;
            }
        }
        if self.shadow == 1 {
            let mut shifted = shift(bounds, self.offset)?;
            gdi::SetTextColor(dc, self.shadow_color);
            if !draw(dc, &mut shifted) {
                return Err(E_FAIL);
            }
        }
        if let Some(mask) = &mask {
            if self.shadow == 2 {
                let shadow = mask.blur(1);
                mask.blend(dc, &shadow, self.shadow_color, self.offset)?;
            }
            if self.border > 0 {
                let border = mask.outline(self.border as usize);
                mask.blend(dc, &border, self.border_color, [0, 0])?;
            }
        }
        Ok(())
    }
}

fn shift(rect: RECT, [x, y]: [i32; 2]) -> Result<RECT, HRESULT> {
    let add = |n: i32, offset| n.checked_add(offset).ok_or(E_INVALIDARG);
    Ok(RECT::new(
        add(rect.left, x)?,
        add(rect.top, y)?,
        add(rect.right, x)?,
        add(rect.bottom, y)?,
    ))
}

struct Mask {
    rect: RECT,
    w: usize,
    h: usize,
    coverage: Vec<u8>,
}

impl Mask {
    unsafe fn capture(
        target: usize,
        bounds: RECT,
        padding: i32,
        border: i32,
        draw: &mut impl FnMut(usize, &mut RECT) -> bool,
    ) -> Result<Self, HRESULT> {
        let [cx, cy] = rect_size(bounds)?;
        let rect = adjusted(bounds, [padding; 4], true)?;
        let [w, h] = rect_size(rect)?;
        let pixels = i64::from(w) * i64::from(h);
        // Bound temporary surface sizes and the work done by thick outlines
        // independently. Each vertical offset takes one pass over the mask.
        if pixels > 1 << 24 || pixels * (2 * i64::from(border) + 1) > 1 << 27 {
            return Err(E_OUTOFMEMORY);
        }
        let bitmap = image::dib(target, w, h, |_, _| Ok([0; 4]))?;
        let dc = gdi::CreateCompatibleDC(target);
        if dc == 0 {
            return Err(E_FAIL);
        }
        let mut local = RECT::new(padding, padding, padding + cx, padding + cy);
        let ok = gdi::SelectObject(dc, bitmap.0) != 0
            && gdi::SelectObject(dc, gdi::GetCurrentObject(target, 6)) != 0
            && gdi::SetBkMode(dc, 1) != 0
            && gdi::SetTextColor(dc, 0xffffff) != u32::MAX
            && draw(dc, &mut local);
        gdi::DeleteDC(dc);
        if !ok {
            return Err(E_FAIL);
        }
        let (w, h) = (w as usize, h as usize);
        let coverage = gdi::with_bitmap_bits(bitmap.0, |bits, stride, len| {
            if stride < 4 * w || h.checked_mul(stride)? > len {
                return None;
            }
            let mut coverage = Vec::new();
            coverage.try_reserve_exact(w * h).ok()?;
            for y in 0..h {
                let row = bits.add(y * stride);
                for x in 0..w {
                    coverage.push(row.add(x * 4 + 3).read_unaligned());
                }
            }
            Some(coverage)
        })
        .flatten()
        .ok_or(E_FAIL)?;
        Ok(Self {
            rect,
            w,
            h,
            coverage,
        })
    }

    unsafe fn blend(
        &self,
        dc: usize,
        alpha: &[u8],
        color: u32,
        offset: [i32; 2],
    ) -> Result<(), HRESULT> {
        let [r, g, b, _] = color.to_le_bytes();
        image::overlay(dc, shift(self.rect, offset)?, |x, y| {
            let a = alpha[y as usize * self.w + x as usize];
            let scale = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
            Ok([scale(b), scale(g), scale(r), a])
        })
    }

    // A disk of radius r has a horizontal chord of width
    // 2*floor(sqrt(r*r-y*y))+1 at vertical displacement y. A decreasing
    // deque computes each chord's maximum coverage in one scanline pass.
    fn outline(&self, radius: usize) -> Vec<u8> {
        let mut output = vec![0u8; self.coverage.len()];
        let mut active = VecDeque::<usize>::new();
        for dy in 0..=radius {
            let chord = ((radius * radius - dy * dy) as f64).sqrt() as usize;
            for y in 0..self.h {
                let row = &self.coverage[y * self.w..(y + 1) * self.w];
                active.clear();
                let mut next = 0;
                for x in 0..self.w {
                    while active.front().is_some_and(|i| i + chord < x) {
                        active.pop_front();
                    }
                    while next < self.w && next <= x + chord {
                        while active.back().is_some_and(|&i| row[i] <= row[next]) {
                            active.pop_back();
                        }
                        active.push_back(next);
                        next += 1;
                    }
                    let value = row[active[0]];
                    if y >= dy {
                        let i = (y - dy) * self.w + x;
                        output[i] = output[i].max(value);
                    }
                    if dy != 0 && y + dy < self.h {
                        let i = (y + dy) * self.w + x;
                        output[i] = output[i].max(value);
                    }
                }
            }
        }
        for (v, &inside) in output.iter_mut().zip(&self.coverage) {
            *v = v.saturating_sub(inside);
        }
        output
    }

    // A separable triangular kernel is the convolution of two boxes.
    // Splitting the requested radius conserves the full footprint.
    fn blur(&self, radius: usize) -> Vec<u8> {
        let mut values = self.coverage.clone();
        let mut scratch = vec![0; values.len()];
        for r in [radius.div_ceil(2), radius / 2] {
            if r == 0 {
                continue;
            }
            blur_rows(&values, &mut scratch, self.w, self.h, r);
            blur_rows(&scratch, &mut values, self.h, self.w, r);
        }
        values
    }
}

// Write the transpose so both passes operate on contiguous source rows.
fn blur_rows(input: &[u8], output: &mut [u8], width: usize, height: usize, r: usize) {
    for (y, row) in input.chunks_exact(width).enumerate() {
        let mut sum: usize = row[..r.min(width)].iter().map(|&v| v as usize).sum();
        for x in 0..width {
            if x + r < width {
                sum += usize::from(row[x + r]);
            }
            if x > r {
                sum -= usize::from(row[x - r - 1]);
            }
            output[x * height + y] = ((sum + r) / (2 * r + 1)) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_effect_masks_respect_disk_radius_and_blur_symmetry() {
        let mut m = Mask {
            rect: RECT::new(0, 0, 7, 5),
            w: 7,
            h: 5,
            coverage: vec![0; 35],
        };
        m.coverage[17] = 255;
        let outline = m.outline(2);
        assert_eq!(outline.iter().filter(|&&a| a != 0).count(), 12);
        assert_eq!(outline[17], 0);
        assert_eq!(outline[15], 255);
        assert_eq!(outline[9], 255);
        assert_eq!(outline[1], 0);
        let blur = m.blur(2);
        assert!(blur[17] > blur[18] && blur[18] > blur[19] && blur[19] > 0);
        assert_eq!(blur[18], blur[10]);
        assert_eq!(blur[16], blur[24]);
        assert_eq!(blur[14], 0);
        assert_eq!(
            shift(RECT::new(0, 0, i32::MAX, 2), [1, 0]),
            Err(E_INVALIDARG)
        );
    }
}
