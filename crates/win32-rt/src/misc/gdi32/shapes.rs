// Region framing, ellipse and arc construction, line enumeration and flood
// filling adapted from Wine 12.0-rc2 dlls/gdi32/objects.c and
// dlls/win32u/{painting,region,dibdrv/graphics}.c. Copyright 1993-1995
// Alexandre Julliard, 1997 Bertho A. Stultiens, 1998-1999 Huw D M Davies,
// 1999 Alex Korobka, 2011 Huw Davies, 2021 Jacek Caban for CodeWeavers.
// The midpoint ellipse algorithm in Wine is based on work by Alois Zingl.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

fn enumerate_line(start: POINT, end: POINT, mut callback: impl FnMut(i32, i32)) {
    let (dx, dy) = (end.x as i64 - start.x as i64, end.y as i64 - start.y as i64);
    let (sx, sy) = (dx.signum() as i32, dy.signum() as i32);
    let (mut x, mut y) = (start.x, start.y);
    let vertical = dy.abs() >= dx.abs();
    let (major, minor) = if vertical {
        (dy.abs(), dx.abs())
    } else {
        (dx.abs(), dy.abs())
    };
    let mut error = 2 * minor - major;
    for _ in 0..major {
        callback(x, y);
        // LineDDA breaks exact half-pixel ties toward the starting side.
        if error > 0 {
            if vertical {
                x += sx;
            } else {
                y += sy;
            }
            error -= 2 * major;
        }
        if vertical {
            y += sy;
        } else {
            x += sx;
        }
        error += 2 * minor;
    }
}

pub unsafe extern "win64" fn LineDDA(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    callback: usize,
    param: isize,
) -> BOOL {
    if callback == 0 {
        return FALSE;
    }
    // No GDI lock is held across guest callback execution.
    enumerate_line(POINT { x: x0, y: y0 }, POINT { x: x1, y: y1 }, |x, y| {
        crate::call_guest8(
            callback,
            x as u32 as u64,
            y as u32 as u64,
            param as u64,
            0,
            0,
            0,
            0,
            0,
        );
    });
    TRUE
}

fn framed_region(region: &RegionData, width: i32, height: i32) -> Option<RegionData> {
    if region.rects.is_empty() {
        return None;
    }
    let (w, h) = (width.checked_abs()?, height.checked_abs()?);
    let ext = region.extents;
    if w as i64 * 2 >= ext.right as i64 - ext.left as i64
        || h as i64 * 2 >= ext.bottom as i64 - ext.top as i64
    {
        return region.try_clone_bands();
    }
    let mut inside = region.try_clone_bands()?;
    for (dx, dy) in [(w, 0), (-w, 0), (0, h), (0, -h)] {
        if dx == 0 && dy == 0 {
            continue;
        }
        let mut moved = region.try_clone_bands()?;
        ext.left.checked_add(dx)?;
        ext.right.checked_add(dx)?;
        ext.top.checked_add(dy)?;
        ext.bottom.checked_add(dy)?;
        moved.offset(dx, dy);
        inside = RegionData::intersect(&inside, &moved)?;
        if inside.rects.is_empty() {
            break;
        }
    }
    RegionData::subtract(region, &inside)
}

pub unsafe extern "win64" fn FrameRgn(
    hdc: usize,
    hrgn: usize,
    brush: usize,
    width: i32,
    height: i32,
) -> BOOL {
    let mut m = objs().lock().unwrap();
    if !sync_region(m.get_mut(&hrgn)) {
        return FALSE;
    }
    let (Some(Obj::Dc(dc)), Some(Obj::Region(src))) = (m.get(&hdc), m.get(&hrgn)) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true)
        || (!matches!(m.get(&brush), Some(Obj::Brush(_)))
            && stock_index(brush).and_then(stock_brush).is_none())
    {
        return FALSE;
    }
    let Some(frame) = framed_region(src.synced_data(), width, height) else {
        return FALSE;
    };
    paint::fill_logical_region(dc, bm, &frame, &dc.brush(&m, brush), false)
}

#[derive(Clone, Copy)]
struct Run {
    left: i32,
    right: i32,
    y: i32,
}

struct Flood<'a> {
    dc: &'a DcState,
    bitmap: &'a BitmapData,
    color: u32,
    surface: bool,
    seen: Vec<u64>,
    pending: Vec<Run>,
}

impl Flood<'_> {
    fn index(&self, x: i32, y: i32) -> usize {
        y as usize * self.bitmap.width + x as usize
    }

    unsafe fn interior(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x as usize >= self.bitmap.width || y as usize >= self.bitmap.height {
            return false;
        }
        let i = self.index(x, y);
        if self.seen[i / 64] & (1u64 << (i % 64)) != 0 || !self.dc.accepts(x, y) {
            return false;
        }
        let actual = if self.bitmap.bpp <= 8 {
            self.bitmap.index_at(x as usize, y as usize).map(u32::from)
        } else {
            self.bitmap.get_rgba(x, y).map(rgba_to_colorref)
        };
        actual.is_some_and(|rgb| (rgb == self.color) == self.surface)
    }

    unsafe fn enqueue(&mut self, x: i32, y: i32) -> Option<i32> {
        if !self.interior(x, y) {
            return Some(x + 1);
        }
        let (mut left, mut right) = (x, x + 1);
        while self.interior(left - 1, y) {
            left -= 1;
        }
        while self.interior(right, y) {
            right += 1;
        }
        if self.pending.len() >= RegionData::MAX_RECTS {
            return None;
        }
        self.pending.try_reserve(1).ok()?;
        for x in left..right {
            let i = self.index(x, y);
            self.seen[i / 64] |= 1 << (i % 64);
        }
        self.pending.push(Run { left, right, y });
        Some(right)
    }

    unsafe fn collect(&mut self, seed: POINT) -> Option<()> {
        self.enqueue(seed.x, seed.y)?;
        let mut i = 0;
        while i < self.pending.len() {
            let run = self.pending[i];
            for y in [run.y - 1, run.y + 1] {
                if y < 0 || y as usize >= self.bitmap.height {
                    continue;
                }
                let mut x = run.left;
                while x < run.right {
                    x = self.enqueue(x, y)?;
                }
            }
            i += 1;
        }
        Some(())
    }
}

pub unsafe extern "win64" fn ExtFloodFill(
    hdc: usize,
    x: i32,
    y: i32,
    color: u32,
    fill_type: u32,
) -> BOOL {
    if fill_type > 1 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    let seed = dc.device_point(POINT { x, y });
    if seed.x < 0
        || seed.y < 0
        || seed.x as usize >= bm.width
        || seed.y as usize >= bm.height
        || !bm.valid_pixels(true)
        || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return FALSE;
    }
    let Some(area) = bm.width.checked_mul(bm.height).filter(|&n| n <= 1 << 28) else {
        return FALSE;
    };
    let mut seen = Vec::new();
    if seen.try_reserve_exact(area.div_ceil(64)).is_err() {
        return FALSE;
    }
    seen.resize(area.div_ceil(64), 0);
    let rgb = dc.resolve_color(&m, color);
    // Compare physical indices for paletted images, including duplicated RGB
    // entries. DIBINDEX explicitly specifies the source index.
    let target = match bm.bpp {
        1 | 4 | 8 if color >> 16 == 0x10ff => {
            let i = color & 0xffff;
            if (i as usize) < bm.colors.len() {
                i
            } else {
                0
            }
        }
        1 | 4 | 8 => palette::nearest_index(&bm.colors, rgb) as u32,
        16 | 32 if bm.masks.is_some() => {
            let masks = bm.masks.unwrap();
            rgba_to_colorref(masks.unpack(masks.pack(colorref_to_rgba(rgb))))
        }
        16 => {
            let [r, g, b, _] = rgb.to_le_bytes();
            let project = |x: u8| ((x as u16 >> 3) * 255 / 31) as u8;
            u32::from_le_bytes([project(r), project(g), project(b), 0])
        }
        _ => rgb,
    };
    let mut flood = Flood {
        dc,
        bitmap: bm,
        color: target,
        surface: fill_type == 1,
        seen,
        pending: Vec::new(),
    };
    // Discover the complete connected component before painting. This also
    // works for XOR, transparent hatch, and same-color replacement brushes.
    if flood.collect(seed).is_none() || flood.pending.is_empty() {
        return FALSE;
    }
    let brush = dc.brush(&m, dc.brush);
    for run in &flood.pending {
        for x in run.left..run.right {
            if let Some(src) = paint::brush_at(dc, &brush, x, run.y) {
                paint::plot(bm, dc, x, run.y, src);
            }
        }
    }
    TRUE
}

pub unsafe extern "win64" fn FloodFill(hdc: usize, x: i32, y: i32, color: u32) -> BOOL {
    ExtFloodFill(hdc, x, y, color, 0)
}

// Quadrant points are relative to the bounding box, starting at its right
// edge. Use wide intermediates for the cubic products in the error term.
fn quadrant(w: i32, h: i32) -> Option<Vec<POINT>> {
    if w <= 0 || h <= 0 || w as i64 + h as i64 > 1 << 19 {
        return None;
    }
    let (a, b) = (w as i128 - 1, h as i128 - 1);
    let (aa, bb) = (8 * a * a, 8 * b * b);
    let (mut dx, mut dy) = (4 * b * b * (1 - a), 4 * a * a * (1 + b % 2));
    let mut err = dx + dy + a * a * (b % 2);
    let (mut x, mut y) = (w - 1, h / 2);
    let mut out = Vec::new();
    out.try_reserve_exact(((w + h) / 2 + 1) as usize).ok()?;
    while x >= w / 2 {
        if y >= h {
            break;
        }
        out.push(POINT { x, y });
        let error = 2 * err;
        if error >= dx {
            x -= 1;
            dx += bb;
            err += dx;
        }
        if error <= dy {
            y += 1;
            dy += aa;
            err += dy;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn device_bounds(dc: &DcState, rect: GdiRect) -> Option<GdiRect> {
    if dc.world_to_vport.eM12 != 0. || dc.world_to_vport.eM21 != 0. {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return None;
    }
    let a = dc.device_edge(POINT {
        x: rect.left,
        y: rect.top,
    });
    let b = dc.device_edge(POINT {
        x: rect.right,
        y: rect.bottom,
    });
    let rect = GdiRect {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    };
    rect.right.checked_sub(rect.left)?;
    rect.bottom.checked_sub(rect.top)?;
    Some(rect)
}

fn corner_point(
    rect: GdiRect,
    corner: (i32, i32),
    p: POINT,
    side: usize,
    clockwise: bool,
) -> POINT {
    let (w, h) = corner;
    let (dx, dy) = (w - 1 - p.x, h - 1 - p.y);
    POINT {
        x: if matches!(side, 0 | 3) {
            rect.right - 1 - dx
        } else {
            rect.left + dx
        },
        y: if (side < 2) == clockwise {
            rect.bottom - 1 - dy
        } else {
            rect.top + dy
        },
    }
}

unsafe fn round_rect(hdc: usize, rect: GdiRect, corner: Option<(i32, i32)>) -> BOOL {
    let mut m = objs().lock().unwrap();
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        if let Some(rec) = &dc.meta {
            let GdiRect { left, top, right, bottom } = rect;
            let result = match corner {
                Some((w,h)) => rec.shape(dc, 44, &[left, top, right, bottom, w, h]),
                None => rec.shape(dc, 42, &[left, top, right, bottom]),
            };
            if result == FALSE || !dc.recording() { return result; }
        }
        if dc.recording() {
            return dc.path_box(rect, corner);
        }
    }
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true) || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return FALSE;
    }
    let Some(r) = device_bounds(dc, rect) else {
        return FALSE;
    };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w == 0 || h == 0 {
        return TRUE;
    }
    let (ew, eh) = if let Some((cx, cy)) = corner {
        let a = dc.device_point(POINT::default());
        let b = dc.device_point(POINT { x: cx, y: cy });
        (
            (a.x.abs_diff(b.x)).min(w as u32) as i32,
            (a.y.abs_diff(b.y)).min(h as u32) as i32,
        )
    } else {
        (w, h)
    };
    if ew <= 2 || eh <= 2 {
        drop(m);
        return Rectangle(hdc, rect.left, rect.top, rect.right, rect.bottom);
    }
    let pen = dc.pen(&m);
    let brush = dc.brush(&m, dc.brush);
    let mut outline = Vec::new();
    if pen.style != PS_NULL {
        let Some(quad) = quadrant(ew, eh) else {
            return FALSE;
        };
        if outline.try_reserve_exact(quad.len() * 4).is_err() {
            return FALSE;
        }
        for side in 0..4 {
            for i in 0..quad.len() {
                let index = if side % 2 == 0 { i } else { quad.len() - 1 - i };
                let p = corner_point(r, (ew, eh), quad[index], side, dc.arc_direction == 2);
                if outline.last() != Some(&p) {
                    outline.push(p);
                }
            }
        }
    }
    let fill = if brush.style != BS_NULL {
        let (Some(right), Some(bottom)) = (r.right.checked_add(1), r.bottom.checked_add(1)) else {
            return FALSE;
        };
        let Some(region) = RegionData::from_round_rect(r.left, r.top, right, bottom, ew, eh) else {
            return FALSE;
        };
        Some((&brush, region))
    } else {
        None
    };
    paint::paint_figures(dc, bm, Some(&pen), &[outline], |_| true, fill)
}

pub unsafe extern "win64" fn Ellipse(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> BOOL {
    round_rect(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        None,
    )
}

pub unsafe extern "win64" fn RoundRect(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    width: i32,
    height: i32,
) -> BOOL {
    round_rect(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        Some((width, height)),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArcKind {
    Arc,
    ArcTo,
    Chord,
    Pie,
}

fn projected_end(r: GdiRect, pt: POINT) -> POINT {
    let (rx, ry) = (
        r.right.abs_diff(r.left) as f64 * 0.5,
        r.bottom.abs_diff(r.top) as f64 * 0.5,
    );
    let (cx, cy) = (
        r.left.min(r.right) as f64 + rx,
        r.top.min(r.bottom) as f64 + ry,
    );
    let angle = ((pt.y as f64 - cy) / ry).atan2((pt.x as f64 - cx) / rx);
    POINT {
        x: gdi_round(cx + angle.cos() * rx),
        y: gdi_round(cy + angle.sin() * ry),
    }
}

// Locate a ray on the integer ellipse. Quadrants 1 and 3 run backwards
// along the reflected point list. Their strict comparison keeps tie
// handling symmetric at the four axes.
fn ray_index(quad: &[POINT], w: i32, h: i32, x: i64, y: i64) -> usize {
    let reverse = (x < 0) != (y < 0);
    let i = quad
        .iter()
        .position(|p| {
            let lhs = (p.x - w / 2) as i64 * y.abs();
            let rhs = (p.y - h / 2) as i64 * x.abs();
            if reverse {
                lhs < rhs
            } else {
                lhs <= rhs
            }
        })
        .unwrap_or(quad.len());
    match (x < 0, y < 0) {
        (false, false) => i,
        (true, false) => 2 * quad.len() - i,
        (true, true) => 2 * quad.len() + i,
        (false, true) => 4 * quad.len() - i,
    }
}

unsafe fn arc(
    hdc: usize,
    rect: GdiRect,
    start: POINT,
    end: POINT,
    kind: ArcKind,
    angle_direction: Option<bool>,
) -> BOOL {
    let mut m = objs().lock().unwrap();
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        if let Some(rec) = dc.meta.as_ref().filter(|_| angle_direction.is_none()) {
            let tag = match kind {
                ArcKind::Arc => 45,
                ArcKind::Chord => 46,
                ArcKind::Pie => 47,
                ArcKind::ArcTo => 55,
            };
            let result = rec.shape(dc, tag, &[
                rect.left, rect.top, rect.right, rect.bottom, start.x, start.y, end.x, end.y,
            ]);
            if result == FALSE || !dc.recording() {
                if result == TRUE && kind == ArcKind::ArcTo {
                    dc.current_pos = projected_end(rect, end);
                }
                return result;
            }
        }
        if dc.recording() {
            let clockwise = angle_direction.unwrap_or(dc.arc_direction == 2);
            let connect = kind == ArcKind::ArcTo;
            let result = dc.path_arc(rect, start, end, clockwise, kind);
            if result == TRUE && connect {
                dc.current_pos = if angle_direction.is_some() {
                    end
                } else {
                    projected_end(rect, end)
                };
            }
            return result;
        }
    }
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true) || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return FALSE;
    }
    let Some(r) = device_bounds(dc, rect) else {
        return FALSE;
    };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w == 0 || h == 0 {
        return TRUE;
    }
    let clockwise = angle_direction.unwrap_or(dc.arc_direction == 2);
    let Some(quad) = quadrant(w, h) else {
        return FALSE;
    };
    let ray = |p| {
        let point = dc.device_point(p);
        let x = point.x as i64 - (r.left + w / 2) as i64;
        let y = point.y as i64 - (r.top + h / 2) as i64;
        ray_index(&quad, w, h, x, if clockwise { y } else { -y })
    };
    let (first, mut last) = (ray(start), ray(end));
    if last <= first {
        last += 4 * quad.len();
    }
    let mut points = Vec::new();
    if points.try_reserve_exact(last - first + 1).is_err() {
        return FALSE;
    }
    if kind == ArcKind::ArcTo {
        points.push(dc.device_point(dc.current_pos));
    }
    for i in first..last {
        let side = (i / quad.len()) % 4;
        let index = if side % 2 == 0 {
            i % quad.len()
        } else {
            quad.len() - 1 - i % quad.len()
        };
        let pt = corner_point(r, (w, h), quad[index], side, clockwise);
        if points.last() != Some(&pt) {
            points.push(pt);
        }
    }
    if kind == ArcKind::Pie {
        points.push(POINT { x: r.left + w / 2, y: r.top + h / 2 });
    }
    let closed = matches!(kind, ArcKind::Chord | ArcKind::Pie);
    let brush = dc.brush(&m, dc.brush);
    let fill = if closed && brush.style != BS_NULL {
        let Some(region) =
            RegionData::contours(std::slice::from_ref(&points), true, Some(paint::bounds(bm)))
        else {
            return FALSE;
        };
        Some((&brush, region))
    } else {
        None
    };
    if paint::paint_figures(
        dc,
        bm,
        Some(&dc.pen(&m)),
        &[points],
        |_| closed,
        fill,
    ) == FALSE
    {
        return FALSE;
    }
    if kind == ArcKind::ArcTo {
        let next = if angle_direction.is_some() {
            end
        } else {
            projected_end(rect, end)
        };
        if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
            dc.current_pos = next;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn Arc(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    sx: i32,
    sy: i32,
    ex: i32,
    ey: i32,
) -> BOOL {
    arc(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        POINT { x: sx, y: sy },
        POINT { x: ex, y: ey },
        ArcKind::Arc,
        None,
    )
}

pub unsafe extern "win64" fn ArcTo(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    sx: i32,
    sy: i32,
    ex: i32,
    ey: i32,
) -> BOOL {
    arc(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        POINT { x: sx, y: sy },
        POINT { x: ex, y: ey },
        ArcKind::ArcTo,
        None,
    )
}

pub unsafe extern "win64" fn Chord(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    sx: i32,
    sy: i32,
    ex: i32,
    ey: i32,
) -> BOOL {
    arc(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        POINT { x: sx, y: sy },
        POINT { x: ex, y: ey },
        ArcKind::Chord,
        None,
    )
}

pub unsafe extern "win64" fn Pie(
    hdc: usize,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    sx: i32,
    sy: i32,
    ex: i32,
    ey: i32,
) -> BOOL {
    arc(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        POINT { x: sx, y: sy },
        POINT { x: ex, y: ey },
        ArcKind::Pie,
        None,
    )
}

pub unsafe extern "win64" fn AngleArc(
    hdc: usize,
    x: i32,
    y: i32,
    radius: u32,
    start: f32,
    sweep: f32,
) -> BOOL {
    if radius > i32::MAX as u32 || !start.is_finite() || !sweep.is_finite() {
        return FALSE;
    }
    let r = radius as i32;
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        x.checked_sub(r),
        y.checked_sub(r),
        x.checked_add(r),
        y.checked_add(r),
    ) else {
        return FALSE;
    };
    let point = |angle: f64| {
        let (sin, cos) = angle.to_radians().sin_cos();
        POINT {
            x: gdi_round(x as f64 + cos * r as f64),
            y: gdi_round(y as f64 - sin * r as f64),
        }
    };
    {
        let mut objects = objs().lock().unwrap();
        if let Some(Obj::Dc(dc)) = objects.get_mut(&hdc) {
            if let Some(rec) = &dc.meta {
                let a = dc.device_edge(POINT { x: left, y: top });
                let b = dc.device_edge(POINT { x: right, y: bottom });
                let bounds = if dc.recording() { [0, 0, -1, -1] } else {
                    [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)]
                };
                if !rec.write(41, &[x as u32, y as u32, radius, start.to_bits(), sweep.to_bits()], &[], bounds) {
                    return FALSE;
                }
                if !dc.recording() {
                    dc.current_pos = point(start as f64 + sweep as f64);
                    return TRUE;
                }
            }
        }
    }
    arc(
        hdc,
        GdiRect {
            left,
            top,
            right,
            bottom,
        },
        point(start as f64),
        point(start as f64 + sweep as f64),
        ArcKind::ArcTo,
        Some(sweep < 0.),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn dda_excludes_endpoint_and_breaks_ties_at_the_start_side() {
        let mut points = Vec::new();
        enumerate_line(POINT { x: 10, y: 20 }, POINT { x: 13, y: 26 }, |x, y| {
            points.push((x, y))
        });
        assert_eq!(
            points,
            [(10, 20), (10, 21), (11, 22), (11, 23), (12, 24), (12, 25)]
        );
        points.clear();
        enumerate_line(POINT { x: 1, y: 0 }, POINT { x: -3, y: -2 }, |x, y| {
            points.push((x, y))
        });
        assert_eq!(points, [(1, 0), (0, 0), (-1, -1), (-2, -1)]);
        enumerate_line(POINT::default(), POINT::default(), |_, _| {
            panic!("empty line")
        });
        unsafe {
            assert_eq!(LineDDA(1, 2, 3, 4, 0, 0), FALSE);
        }
    }

    #[test]
    fn framed_region_and_clipped_flood_fill_do_not_cross_barriers() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 16, 14);
            let original = SelectObject(dc, bitmap);
            let border = CreateSolidBrush(0x123456);
            let fill = CreateSolidBrush(0x987654);
            let old_brush = SelectObject(dc, fill);
            let outer = CreateRectRgn(2, 2, 14, 12);
            assert_eq!(FrameRgn(dc, outer, 0, 2, 1), FALSE);
            assert_eq!(FrameRgn(dc, outer, border, 2, 1), TRUE);
            assert_eq!(GetPixel(dc, 3, 6), 0x123456);
            assert_eq!(GetPixel(dc, 4, 6), 0);
            assert_eq!(GetPixel(dc, 8, 2), 0x123456);
            assert_eq!(GetPixel(dc, 8, 3), 0);
            assert_eq!(FloodFill(dc, 3, 5, 0x123456), FALSE);
            assert_eq!(FloodFill(dc, 5, 5, 0x123456), TRUE);
            assert_eq!(GetPixel(dc, 10, 10), 0x987654);
            assert_eq!(GetPixel(dc, 1, 1), 0);
            assert_eq!(ExtFloodFill(dc, 5, 5, 1, 1), FALSE);
            assert_eq!(ExtFloodFill(dc, 5, 5, 0x987654, 2), FALSE);
            assert_eq!(ExtFloodFill(dc, i32::MAX, 0, 0, 1), FALSE);
            assert_eq!(SetROP2(dc, 7), 13);
            assert_eq!(ExcludeClipRect(dc, 8, 0, 9, 14), COMPLEXREGION);
            assert_eq!(ExtFloodFill(dc, 4, 4, 0x987654, 1), TRUE);
            assert_eq!(SelectClipRgn(dc, 0), SIMPLEREGION);
            assert_eq!(GetPixel(dc, 7, 4), 0);
            assert_eq!(GetPixel(dc, 8, 4), 0x987654);
            assert_eq!(GetPixel(dc, 9, 4), 0x987654);
            assert_eq!(GetPixel(dc, 3, 4), 0x123456);
            SelectObject(dc, old_brush);
            SelectObject(dc, original);
            for obj in [outer, border, fill, bitmap] {
                assert_eq!(DeleteObject(obj), TRUE);
            }
            DeleteDC(dc);
        }
    }

    #[test]
    fn pie_closes_through_center_and_preserves_current_position() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 24, 24);
            let old = SelectObject(dc, bitmap);
            let pen = SelectObject(dc, GetStockObject(NULL_PEN as i32));
            let mut pos = POINT::default();
            MoveToEx(dc, 1, 1, null_mut());
            assert_eq!(Pie(dc, 2, 2, 22, 22, 22, 12, 12, 2), TRUE);
            assert_eq!(GetPixel(dc, 14, 9), 0xffffff);
            assert_eq!(GetPixel(dc, 9, 9), 0);
            assert_eq!(GetPixel(dc, 14, 14), 0);
            assert_eq!(GetCurrentPositionEx(dc, &mut pos), TRUE);
            assert_eq!(pos, POINT { x: 1, y: 1 });
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(Pie(dc, 2, 2, 22, 22, 22, 12, 12, 2), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            let mut flags = [0u8; 24];
            let mut points = [POINT::default(); 24];
            let n = GetPath(dc, points.as_mut_ptr(), flags.as_mut_ptr(), 24);
            assert!(n >= 5);
            assert_eq!(flags[n as usize - 1], 3); // PT_LINETO | PT_CLOSEFIGURE
            assert_eq!(points[n as usize - 1], POINT { x: 11, y: 11 });
            SelectObject(dc, pen);
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }

    #[test]
    fn ellipse_roundrect_and_arc_respect_brush_pen_and_current_position() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(Ellipse(dc, 0, 0, 20, 20), FALSE);
            let bitmap = CreateCompatibleBitmap(dc, 40, 30);
            let original = SelectObject(dc, bitmap);
            let old_pen = SelectObject(dc, GetStockObject(DC_PEN as i32));
            let old_brush = SelectObject(dc, GetStockObject(DC_BRUSH as i32));
            SetDCPenColor(dc, 0xabcdef);
            SetDCBrushColor(dc, 0x123456);
            assert_eq!(Ellipse(dc, 2, 2, 18, 18), TRUE);
            assert_eq!(GetPixel(dc, 10, 10), 0x123456);
            assert_eq!(GetPixel(dc, 2, 2), 0);
            assert_eq!(GetPixel(dc, 17, 10), 0xabcdef);
            assert_eq!(GetPixel(dc, 18, 10), 0);
            assert_eq!(RoundRect(dc, 38, 20, 20, 2, 8, 8), TRUE);
            assert_eq!(GetPixel(dc, 20, 2), 0);
            assert_eq!(GetPixel(dc, 20, 10), 0xabcdef);
            assert_eq!(GetPixel(dc, 21, 5), 0x123456);
            assert_eq!(PatBlt(dc, 0, 0, 40, 30, BLACKNESS), TRUE);
            MoveToEx(dc, 1, 1, null_mut());
            assert_eq!(Arc(dc, 2, 2, 18, 18, 18, 10, 10, 2), TRUE);
            let mut pt = POINT::default();
            assert_eq!(GetCurrentPositionEx(dc, &mut pt), TRUE);
            assert_eq!(pt, POINT { x: 1, y: 1 });
            assert_eq!(GetPixel(dc, 17, 9), 0xabcdef);
            assert_eq!(GetPixel(dc, 10, 10), 0);
            assert_eq!(ArcTo(dc, 2, 2, 18, 18, 18, 10, 10, -30), TRUE);
            GetCurrentPositionEx(dc, &mut pt);
            assert_eq!(pt, POINT { x: 10, y: 2 });
            assert_eq!(GetPixel(dc, 1, 1), 0xabcdef);
            assert_eq!(Chord(dc, 20, 2, 38, 20, 38, 11, 20, 11), TRUE);
            assert_eq!(GetPixel(dc, 29, 6), 0x123456);
            assert_eq!(GetPixel(dc, 29, 16), 0);
            assert_eq!(SetArcDirection(dc, 2), 1);
            assert_eq!(AngleArc(dc, 12, 12, 6, 90., 90.), TRUE);
            assert_eq!(GetArcDirection(dc), 2);
            GetCurrentPositionEx(dc, &mut pt);
            assert_eq!(pt, POINT { x: 6, y: 12 });
            assert_eq!(AngleArc(dc, 2, 3, u32::MAX, 1., 1.), FALSE);
            assert_eq!(AngleArc(dc, 2, 3, 1, f32::INFINITY, 1.), FALSE);
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            SelectObject(dc, original);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn arc_high_arity_bridges_read_stack_and_float_slots() {
        type Entry = unsafe extern "C" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            f64,
            f64,
            f64,
            f64,
        ) -> BOOL;
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 20, 20);
            let orig = SelectObject(dc, bitmap);
            let mut pt = POINT::default();
            let arc: Entry = std::mem::transmute(crate::lookup("gdi32.dll", "ArcTo").unwrap());
            assert_eq!(
                arc(
                    dc as u64,
                    2,
                    2,
                    18,
                    18,
                    18,
                    10,
                    10,
                    0x1234_0000_0000_0002,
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
                    0.
                ),
                TRUE
            );
            GetCurrentPositionEx(dc, &mut pt);
            assert_eq!(pt, POINT { x: 10, y: 2 });
            let angle: Entry = std::mem::transmute(crate::lookup("gdi32.dll", "AngleArc").unwrap());
            assert_eq!(
                angle(
                    dc as u64,
                    10,
                    10,
                    5,
                    90f32.to_bits() as u64,
                    180f32.to_bits() as u64,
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
                    0.
                ),
                TRUE
            );
            GetCurrentPositionEx(dc, &mut pt);
            assert_eq!(pt, POINT { x: 10, y: 15 });
            SelectObject(dc, orig);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}
