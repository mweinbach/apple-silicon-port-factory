// MaskBlt and PlgBlt, based on the argument and ROP4 conventions in
// Wine 12.0-rc2 dlls/win32u/bitblt.c, copyright 1993, 1994 Alexandre
// Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

const DSTCOPY: u32 = 0x00aa_0029;

fn canonical_rop(code: u8) -> u32 {
    match code {
        0x00 => BLACKNESS,
        0xff => WHITENESS,
        0x55 => DSTINVERT,
        0xaa => DSTCOPY,
        0xf0 => PATCOPY,
        0x5a => PATINVERT,
        0xcc => SRCCOPY,
        0x66 => SRCINVERT,
        0xee => SRCPAINT,
        0x88 => SRCAND,
        0x33 => NOTSRCCOPY,
        _ => (code as u32) << 16,
    }
}

struct Target {
    origin: POINT,
    horizontal: (i64, i64),
    vertical: (i64, i64),
}

impl Target {
    fn bounds(&self, bm: &BitmapData) -> Option<GdiRect> {
        let x = self.origin.x as i64;
        let y = self.origin.y as i64;
        let (ax, ay) = self.horizontal;
        let (bx, by) = self.vertical;
        let xs = [x, x + ax, x + bx, x + ax + bx];
        let ys = [y, y + ay, y + by, y + ay + by];
        let left = (*xs.iter().min()?).max(0);
        let top = (*ys.iter().min()?).max(0);
        let right = (*xs.iter().max()?).min(bm.width as i64);
        let bottom = (*ys.iter().max()?).min(bm.height as i64);
        if left >= right || top >= bottom {
            return Some(GdiRect::default());
        }
        Some(GdiRect {
            left: left as i32,
            top: top as i32,
            right: right as i32,
            bottom: bottom as i32,
        })
    }
}

struct Source {
    bitmap: BitmapData,
    x: i32,
    y: i32,
    width: i64,
    height: i64,
    flip_x: bool,
    flip_y: bool,
    background: u32,
}

impl Source {
    fn new(
        m: &HashMap<usize, Obj>,
        hdc: usize,
        (x, y, w, h): (i32, i32, i32, i32),
        dest: &DcState,
    ) -> Option<Self> {
        let Obj::Dc(dc) = m.get(&hdc)? else {
            return None;
        };
        let Obj::Bitmap(bm) = m.get(&dc.bitmap)? else {
            return None;
        };
        if !bm.valid_pixels(false) || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) {
            return None;
        }
        let (x, y, w, h) = dc.device_transfer(x, y, w, h)?;
        let width = w.unsigned_abs() as i64;
        let height = h.unsigned_abs() as i64;
        if width == 0 || height == 0 {
            return None;
        }
        let x = if w < 0 { x.checked_add(w)? } else { x };
        let y = if h < 0 { y.checked_add(h)? } else { y };
        let mut bitmap = bm.clone();
        if bitmap.bpp == 1 && !bitmap.is_dib {
            bitmap.colors = Arc::from([
                dest.resolve_color(m, dest.text_color),
                dest.resolve_color(m, dest.bk_color),
            ]);
        }
        Some(Self {
            bitmap,
            x,
            y,
            width,
            height,
            flip_x: w < 0,
            flip_y: h < 0,
            background: dc.resolve_color(m, dc.bk_color),
        })
    }

    unsafe fn at(
        &self,
        u: i128,
        v: i128,
        det: i128,
        extent: (i64, i64),
        mode: i32,
    ) -> Option<[u8; 4]> {
        let (dw, dh) = extent;
        // In the point-sampling modes use the inverse map directly.
        // Quantizing twice via the lengths of the target axes displaces
        // the edge of a sheared or rotated source pixel.
        if mode == COLORONCOLOR || (mode != HALFTONE && dw >= self.width && dh >= self.height) {
            let x = (u * self.width as i128 / det) as i64;
            let y = (v * self.height as i128 / det) as i64;
            let x = if self.flip_x { self.width - 1 - x } else { x };
            let y = if self.flip_y { self.height - 1 - y } else { y };
            return self
                .bitmap
                .get_rgba(self.x.checked_add(x as i32)?, self.y.checked_add(y as i32)?);
        }
        let px = ((u * dw as i128) / det) as i64;
        let py = ((v * dh as i128) / det) as i64;
        let px = if self.flip_x { dw - 1 - px } else { px };
        let py = if self.flip_y { dh - 1 - py } else { py };
        sample_stretch_pixel(
            &self.bitmap,
            self.x,
            self.y,
            self.width,
            self.height,
            dw,
            dh,
            px,
            py,
            mode,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn affine_transfer(
    m: &HashMap<usize, Obj>,
    dc: &DcState,
    target: Target,
    source: Option<Source>,
    mask: usize,
    x_mask: i32,
    y_mask: i32,
    size: (i64, i64),
    repeat: bool,
    foreground: u32,
    background: u32,
) -> BOOL {
    let Some(Obj::Bitmap(dest)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !matches!(dest.bpp, 1 | 4 | 8 | 16 | 24 | 32) || !dest.valid_pixels(true) || dc.recording() {
        return FALSE;
    }
    let mask = if mask == 0 {
        None
    } else {
        let Some(Obj::Bitmap(mask)) = m.get(&mask) else {
            return FALSE;
        };
        if mask.bpp != 1 || mask.planes != 1 || !mask.valid_pixels(false) {
            return FALSE;
        }
        if !repeat
            && (x_mask < 0
                || y_mask < 0
                || x_mask as i64 + size.0 > mask.width as i64
                || y_mask as i64 + size.1 > mask.height as i64)
        {
            return FALSE;
        }
        Some(mask)
    };
    let (ax, ay) = target.horizontal;
    let (bx, by) = target.vertical;
    // Cramer's rule at pixel centers in doubled coordinates. For mirrored
    // axes, keep exactly the same half-open test after negating all terms.
    let det = 2 * (ax as i128 * by as i128 - ay as i128 * bx as i128);
    if det == 0 {
        return FALSE;
    }
    let sign = det.signum();
    let det = det.abs();
    let length = |(x, y): (i64, i64)| {
        (x as f64)
            .hypot(y as f64)
            .round()
            .clamp(1., i32::MAX as f64) as i64
    };
    let extent = (length(target.horizontal), length(target.vertical));
    let Some(bounds) = target.bounds(dest) else {
        return FALSE;
    };
    let cols = (bounds.right - bounds.left) as usize;
    let rows = (bounds.bottom - bounds.top) as usize;
    if cols == 0 || rows == 0 {
        return TRUE;
    }
    let Some(area) = cols.checked_mul(rows).filter(|&n| n <= 1 << 25) else {
        return FALSE;
    };
    let mut output = Vec::new();
    if output.try_reserve_exact(area).is_err() {
        return FALSE;
    }
    let brush = dc.brush(m, dc.brush);
    let sample = |x: i32, y: i32| -> Option<[u8; 4]> {
        if !dc.accepts(x, y) {
            return None;
        }
        let rx = (x as i128 - target.origin.x as i128) * 2 + 1;
        let ry = (y as i128 - target.origin.y as i128) * 2 + 1;
        let u = sign * (rx * by as i128 - ry * bx as i128);
        let v = sign * (ry * ax as i128 - rx * ay as i128);
        if !(0..det).contains(&u) || !(0..det).contains(&v) {
            return None;
        }
        let rop = if let Some(mask) = mask {
            let mx =
                (x_mask as i64 + (u * size.0 as i128 / det) as i64).rem_euclid(mask.width as i64);
            let my =
                (y_mask as i64 + (v * size.1 as i128 / det) as i64).rem_euclid(mask.height as i64);
            if mask.index_at(mx as usize, my as usize)? == 0 {
                background
            } else {
                foreground
            }
        } else {
            foreground
        };
        if rop == DSTCOPY {
            return None;
        }
        let rgba = if is_pattern_only_rop(rop) {
            [0u8; 4]
        } else {
            let src = source.as_ref()?;
            let pixel = src.at(u, v, det, extent, dc.stretch_blt_mode)?;
            if !dest.is_dib && dest.bpp == 1 && src.bitmap.bpp != 1 {
                let value = if rgba_to_colorref(pixel) == src.background {
                    255
                } else {
                    0
                };
                [value, value, value, 255]
            } else {
                pixel
            }
        };
        let old = dest.get_rgba(x, y)?;
        raster_pixel(dc, &brush, x, y, old, rgba, rop)
    };
    // No change to the source or mask is observable until all samples
    // are ready. Either one can be the selected destination itself.
    for y in bounds.top..bounds.bottom {
        for x in bounds.left..bounds.right {
            output.push(sample(x, y));
        }
    }
    for (row, pixels) in output.chunks_exact(cols).enumerate() {
        for (col, &pixel) in pixels.iter().enumerate() {
            if let Some(rgba) = pixel {
                dc.bounds.write_pixel(
                    dest,
                    bounds.left + col as i32,
                    bounds.top + row as i32,
                    rgba,
                );
            }
        }
    }
    TRUE
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn MaskBlt(
    dst: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: usize,
    sx: i32,
    sy: i32,
    mask: usize,
    mx: i32,
    my: i32,
    rop4: u32,
) -> BOOL {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&dst) else {
        return FALSE;
    };
    let Some((x, y, dw, dh)) = dc.device_transfer(x, y, w, h) else {
        return FALSE;
    };
    let foreground = canonical_rop((rop4 >> 16) as u8);
    let background = canonical_rop((rop4 >> 24) as u8);
    let source =
        if !is_pattern_only_rop(foreground) || (mask != 0 && !is_pattern_only_rop(background)) {
            let Some(source) = Source::new(&m, src, (sx, sy, w, h), dc) else {
                return FALSE;
            };
            Some(source)
        } else {
            None
        };
    let target = Target {
        origin: POINT { x, y },
        horizontal: (dw as i64, 0),
        vertical: (0, dh as i64),
    };
    affine_transfer(
        &m,
        dc,
        target,
        source,
        mask,
        mx,
        my,
        (w.unsigned_abs() as i64, h.unsigned_abs() as i64),
        false,
        foreground,
        background,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn PlgBlt(
    dst: usize,
    points: *const POINT,
    src: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mask: usize,
    mx: i32,
    my: i32,
) -> BOOL {
    if !guest_buffer(points, 3, false) {
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&dst) else {
        return FALSE;
    };
    let Some(source) = Source::new(&m, src, (x, y, w, h), dc) else {
        return FALSE;
    };
    let [a, b, c] = points
        .cast::<[POINT; 3]>()
        .read_unaligned()
        .map(|p| dc.device_point(p));
    let vector = |p: POINT| (p.x as i64 - a.x as i64, p.y as i64 - a.y as i64);
    let target = Target {
        origin: a,
        horizontal: vector(b),
        vertical: vector(c),
    };
    affine_transfer(
        &m,
        dc,
        target,
        Some(source),
        mask,
        mx,
        my,
        (w.unsigned_abs() as i64, h.unsigned_abs() as i64),
        true,
        SRCCOPY,
        DSTCOPY,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    const MASK_COPY: u32 = 0xaacc_0020;

    #[test]
    fn masked_transfer_copies_overlap_and_uses_both_rop3_tables() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 8, 2);
            let old = SelectObject(dc, bm);
            let mask = CreateBitmap(6, 1, 1, 1, [0x58u8, 0].as_ptr());
            for i in 0..8 {
                SetPixel(dc, i, 0, (i + 1) as u32);
            }
            assert_eq!(
                MaskBlt(dc, 2, 0, 4, 1, dc, 0, 0, mask, 1, 0, MASK_COPY),
                TRUE
            );
            assert_eq!(
                (2..6).map(|x| GetPixel(dc, x, 0)).collect::<Vec<_>>(),
                [1, 4, 3, 4]
            );
            assert_eq!(
                MaskBlt(dc, 0, 1, 4, 1, 0, 0, 0, mask, 1, 0, 0x00ff_0062),
                TRUE
            );
            assert_eq!(
                (0..4).map(|x| GetPixel(dc, x, 1)).collect::<Vec<_>>(),
                [0xffffff, 0, 0xffffff, 0xffffff]
            );
            assert_eq!(
                MaskBlt(dc, 0, 1, 4, 1, dc, 0, 0, bm, 0, 0, MASK_COPY),
                FALSE
            );
            assert_eq!(
                MaskBlt(dc, 0, 1, 4, 1, dc, 0, 0, mask, 3, 0, MASK_COPY),
                FALSE
            );
            assert_eq!(
                MaskBlt(dc, 0, 1, 4, 1, 0, 0, 0, mask, 0, 0, MASK_COPY),
                FALSE
            );
            assert_eq!(GetPixel(dc, 0, 1), 0xffffff);
            assert_eq!(MaskBlt(dc, 0, 1, 4, 1, dc, 0, 0, 0, 0, 0, MASK_COPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 1), 1);
            assert_eq!(DeleteObject(mask), TRUE);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn parallelogram_clips_shears_repeats_mask_and_preserves_dc_state() {
        unsafe {
            let src = CreateCompatibleDC(0);
            let src_bm = CreateCompatibleBitmap(src, 2, 2);
            let prev_src = SelectObject(src, src_bm);
            let dst = CreateCompatibleDC(0);
            let dst_bm = CreateCompatibleBitmap(dst, 12, 10);
            let prev_dst = SelectObject(dst, dst_bm);
            SetPixel(src, 0, 0, 1);
            SetPixel(src, 1, 0, 2);
            SetPixel(src, 0, 1, 3);
            SetPixel(src, 1, 1, 4);
            let mut buf = [0u8; 25];
            let pts = buf.as_mut_ptr().add(1).cast::<POINT>();
            pts.cast::<[POINT; 3]>().write_unaligned([
                POINT { x: 1, y: 1 },
                POINT { x: 5, y: 1 },
                POINT { x: 3, y: 5 },
            ]);
            assert_eq!(SetViewportOrgEx(dst, 1, 2, null_mut()), TRUE);
            assert_eq!(PlgBlt(dst, pts, src, 0, 0, 2, 2, 0, 0, 0), TRUE);
            assert_eq!(GetPixel(dst, 1, 1), 1);
            assert_eq!(GetPixel(dst, 4, 1), 2);
            assert_eq!(GetPixel(dst, 2, 4), 0);
            assert_eq!(GetPixel(dst, 3, 4), 3);
            assert_eq!(GetPixel(dst, 6, 4), 4);
            assert_eq!(GetPixel(dst, 7, 4), 0);
            assert_eq!(GetGraphicsMode(dst), GM_COMPATIBLE);
            assert_eq!(PatBlt(dst, 0, 0, 8, 6, BLACKNESS), TRUE);
            let mask = CreateBitmap(2, 1, 1, 1, [0x80u8, 0].as_ptr());
            assert_eq!(PlgBlt(dst, pts, src, 0, 0, 2, 2, mask, 0, 0), TRUE);
            assert_eq!(GetPixel(dst, 1, 1), 1);
            assert_eq!(GetPixel(dst, 4, 1), 0);
            assert_eq!(GetPixel(dst, 3, 4), 3);
            assert_eq!(GetPixel(dst, 6, 4), 0);
            pts.add(2).write_unaligned(POINT { x: 3, y: 1 });
            assert_eq!(PlgBlt(dst, pts, src, 0, 0, 2, 2, 0, 0, 0), FALSE);
            assert_eq!(GetPixel(dst, 1, 1), 1);
            assert_eq!(DeleteObject(mask), TRUE);
            assert_eq!(SelectObject(dst, prev_dst), dst_bm);
            assert_eq!(SelectObject(src, prev_src), src_bm);
            assert_eq!(DeleteObject(dst_bm), TRUE);
            assert_eq!(DeleteObject(src_bm), TRUE);
            assert_eq!(DeleteDC(dst), TRUE);
            assert_eq!(DeleteDC(src), TRUE);
        }
    }

    #[test]
    fn ternary_rop_truth_tables_are_indexed_by_pattern_source_destination() {
        let dc = DcState::default();
        let mut brush = stock_brush(BLACK_BRUSH).unwrap();
        for code in 0u32..=255 {
            for line in 0..8 {
                let value = |n| if line & n != 0 { 255u8 } else { 0u8 };
                brush.color = value(4) as u32;
                let rgba = raster_pixel(
                    &dc,
                    &brush,
                    0,
                    0,
                    [value(1); 4],
                    [value(2); 4],
                    canonical_rop(code as u8),
                )
                .unwrap();
                assert_eq!(
                    rgba[0],
                    if code & (1 << line) != 0 { 255 } else { 0 },
                    "code {code:#x} input {line}"
                );
            }
        }
    }
}
