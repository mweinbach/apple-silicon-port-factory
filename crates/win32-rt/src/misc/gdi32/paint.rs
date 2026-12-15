// Drawing rules adapted from Wine 12.0-rc2 dlls/win32u/painting.c and
// dlls/win32u/dibdrv/{bitblt,primitives}.c. Copyright 1993-1994 Alexandre
// Julliard, 1997 Bertho A. Stultiens, 1999 Huw D M Davies and 2011 Huw Davies.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

// Bound aggregate expansion independently of each individual polygon or
// curve. A contour may generate multiple distinct rectangles per scanline,
// and the active-edge, hit, vertex and band arrays coexist during a fill.
const MAX_POINTS: usize = 1 << 20;
const MAX_RECTANGLES: usize = 1 << 20;
const MAX_EDGE_VISITS: usize = 1 << 26;

#[derive(Clone, Copy)]
#[repr(C)]
struct Vertex {
    point: POINT,
    color: [u16; 4],
}
const _: () = assert!(std::mem::size_of::<Vertex>() == 16);

// The gradient interpolation uses full 16-bit components. Conversion to an
// 8-bit DIB channel happens only after interpolation, including for alpha.
unsafe fn gradient_rect(dc: &DcState, bm: &BitmapData, a: Vertex, b: Vertex, vertical: bool) {
    let (p, q) = (a.point, b.point);
    let (start, end) = if vertical { (p.y, q.y) } else { (p.x, q.x) };
    let len = end as i64 - start as i64;
    if len == 0 {
        return;
    }
    for y in p.y.min(q.y).max(0)..p.y.max(q.y).min(bm.height as i32) {
        for x in p.x.min(q.x).max(0)..p.x.max(q.x).min(bm.width as i32) {
            if !dc.accepts(x, y) {
                continue;
            }
            let t = (if vertical { y } else { x }) as i64 - start as i64;
            let color = std::array::from_fn(|i| {
                ((i64::from(a.color[i]) * (len - t) + i64::from(b.color[i]) * t) / len / 256) as u8
            });
            dc.bounds.write_pixel(bm, x, y, dc.icm_pixel(color));
        }
    }
}

fn determinant(a: POINT, b: POINT, p: POINT) -> i128 {
    let (dx, dy) = (a.x as i128 - p.x as i128, a.y as i128 - p.y as i128);
    dx * (b.y as i128 - p.y as i128) - dy * (b.x as i128 - p.x as i128)
}

fn edge(a: POINT, b: POINT, y: i32) -> i32 {
    // Integer division truncates towards zero, so measure from the right
    // endpoint for both increasing and decreasing edges.
    let (p, q) = if a.x >= b.x { (a, b) } else { (b, a) };
    (p.x as i128
        + (y as i128 - p.y as i128) * (q.x as i128 - p.x as i128) / (q.y as i128 - p.y as i128))
        as i32
}

unsafe fn gradient_triangle(dc: &DcState, bm: &BitmapData, mut v: [Vertex; 3]) {
    v.sort_unstable_by_key(|vert| vert.point.y);
    let [a, b, c] = v.map(|vert| vert.point);
    let area = determinant(a, b, c);
    if area == 0 {
        return;
    }
    for y in a.y.max(0)..c.y.min(bm.height as i32) {
        let x0 = edge(a, c, y);
        let x1 = if y < b.y {
            edge(a, b, y)
        } else {
            edge(b, c, y)
        };
        for x in x0.min(x1).max(0)..x0.max(x1).min(bm.width as i32) {
            if !dc.accepts(x, y) {
                continue;
            }
            let p = POINT { x, y };
            let wa = determinant(b, c, p);
            let wb = determinant(c, a, p);
            let wc = area - wa - wb;
            let color = std::array::from_fn(|i| {
                ((i128::from(v[0].color[i]) * wa
                    + i128::from(v[1].color[i]) * wb
                    + i128::from(v[2].color[i]) * wc)
                    / area
                    / 256)
                    .clamp(0, 255) as u8
            });
            dc.bounds.write_pixel(bm, x, y, dc.icm_pixel(color));
        }
    }
}

pub unsafe extern "win64" fn GdiGradientFill(
    hdc: usize,
    vertices: *const u8,
    vertex_count: u32,
    mesh: *const u32,
    primitive_count: u32,
    mode: u32,
) -> BOOL {
    if vertices.is_null() || mesh.is_null() || vertex_count == 0 || primitive_count == 0 || mode > 2
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let stride = if mode == 2 { 3 } else { 2 };
    let Some(count) = primitive_count.checked_mul(stride) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if count as usize > MAX_POINTS
        || !guest_buffer(vertices.cast::<Vertex>(), vertex_count as usize, false)
        || !guest_buffer(mesh, count as usize, false)
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Some(rec) = &dc.meta {
        if vertex_count as usize > MAX_POINTS {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        return rec.gradient(
            dc,
            std::slice::from_raw_parts(vertices, vertex_count as usize * 16),
            std::slice::from_raw_parts(mesh.cast(), count as usize * 4),
            primitive_count,
            mode,
        ) as BOOL;
    }
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    };
    if !bm.valid_pixels(true) {
        return FALSE;
    }
    // Validate the entire mesh before touching the destination. This also
    // protects a later primitive if the caller stores its data in the DIB.
    let mut transformed = Vec::new();
    if transformed.try_reserve_exact(count as usize).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    for i in 0..count as usize {
        let index = mesh.add(i).read_unaligned();
        if index >= vertex_count {
            return FALSE;
        }
        let mut v = vertices
            .cast::<Vertex>()
            .add(index as usize)
            .read_unaligned();
        v.point = dc.device_point(v.point);
        transformed.push(v);
    }
    for primitive in transformed.chunks_exact(stride as usize) {
        if mode == 2 {
            gradient_triangle(dc, bm, [primitive[0], primitive[1], primitive[2]]);
        } else {
            gradient_rect(dc, bm, primitive[0], primitive[1], mode == 1);
        }
    }
    TRUE
}

// GDI regions are ordered bands of non-overlapping horizontal rectangles.
// Edge crossings use the integer grid and exclude the bottom endpoint.
// This representation is also used when a GDI+ region is converted to HRGN.
impl RegionData {
    pub(in crate::misc) fn contours(
        figures: &[Vec<POINT>],
        winding: bool,
        clip: Option<GdiRect>,
    ) -> Option<Self> {
        let mut edges = Vec::new();
        let mut reg = Self::empty();
        let mut remaining = MAX_POINTS;
        for f in figures.iter().filter(|f| f.len() >= 3) {
            remaining = remaining.checked_sub(f.len())?;
            edges.try_reserve(f.len()).ok()?;
            for (&a, &b) in f.iter().zip(f.iter().cycle().skip(1)) {
                if a.y != b.y {
                    edges.push((a, b));
                }
            }
        }
        let Some(mut y0) = edges.iter().map(|(a, b)| a.y.min(b.y)).min() else {
            return Some(reg);
        };
        let mut y1 = edges.iter().map(|(a, b)| a.y.max(b.y)).max()?;
        if let Some(r) = clip {
            y0 = y0.max(r.top);
            y1 = y1.min(r.bottom);
        }
        if y0 >= y1 {
            return Some(reg);
        }
        // A pathological unclipped polygon must not require billions of
        // scanlines. Axis-aligned rectangles need just one band.
        if edges.len() == 2
            && edges
                .iter()
                .all(|(a, b)| a.x == b.x && a.y.min(b.y) <= y0 && a.y.max(b.y) >= y1)
        {
            let mut left = edges[0].0.x.min(edges[1].0.x);
            let mut right = edges[0].0.x.max(edges[1].0.x);
            if let Some(r) = clip {
                left = left.max(r.left);
                right = right.min(r.right);
            }
            return Some(if left < right {
                Self::from_rect(left, y0, right, y1)
            } else {
                reg
            });
        }
        if (y1 as i64 - y0 as i64) > 1 << 22 {
            return None;
        }
        edges.sort_unstable_by_key(|(a, b)| a.y.min(b.y));
        let mut visits = MAX_EDGE_VISITS;
        let mut active = Vec::<(POINT, POINT)>::new();
        let mut hits = Vec::new();
        active.try_reserve_exact(edges.len()).ok()?;
        hits.try_reserve_exact(edges.len()).ok()?;
        let (mut next, mut previous) = (0, 0);
        for y in y0..y1 {
            active.retain(|(a, b)| a.y.max(b.y) > y);
            while next < edges.len() {
                let (a, b) = edges[next];
                if a.y.min(b.y) > y {
                    break;
                }
                if a.y.max(b.y) > y {
                    active.push((a, b));
                }
                next += 1;
            }
            visits = visits.checked_sub(active.len())?;
            hits.clear();
            for &(a, b) in &active {
                hits.push((edge(a, b, y), if a.y < b.y { 1i32 } else { -1 }));
            }
            hits.sort_unstable();
            let cur = reg.rects.len();
            let mut level = 0;
            let mut start = 0;
            for &(x, dir) in &hits {
                let inside = if winding { level != 0 } else { level & 1 != 0 };
                if inside && x > start {
                    let (l, r) =
                        clip.map_or((start, x), |rc| (start.max(rc.left), x.min(rc.right)));
                    if l < r {
                        if reg.rects.len() > cur && reg.rects.last()?.right == l {
                            reg.rects.last_mut()?.right = r;
                        } else {
                            if reg.rects.len() >= MAX_RECTANGLES {
                                return None;
                            }
                            reg.rects.try_reserve(1).ok()?;
                            reg.rects.push(GdiRect {
                                left: l,
                                top: y,
                                right: r,
                                bottom: y + 1,
                            });
                        }
                    }
                }
                level += dir;
                start = x;
            }
            if reg.rects.len() > cur {
                previous = Self::coalesce(&mut reg.rects, previous, cur);
            }
        }
        reg.recompute_extents();
        Some(reg)
    }
}

unsafe fn guest_figures(
    points: *const POINT,
    counts: *const u32,
    n: u32,
) -> Option<Vec<Vec<POINT>>> {
    if n == 0 || n as usize > MAX_POINTS / 2 || !guest_buffer(counts, n as usize, false) {
        return None;
    }
    let mut sizes = Vec::new();
    sizes.try_reserve_exact(n as usize).ok()?;
    let mut total = 0usize;
    for i in 0..n as usize {
        let count = counts.add(i).read_unaligned() as usize;
        if count < 2 || count > i32::MAX as usize {
            return None;
        }
        total = total.checked_add(count).filter(|&v| v <= MAX_POINTS)?;
        sizes.push(count);
    }
    if !guest_buffer(points, total, false) {
        return None;
    }
    let mut result = Vec::new();
    result.try_reserve_exact(n as usize).ok()?;
    let mut at = 0;
    for count in sizes {
        let mut f = Vec::new();
        f.try_reserve_exact(count).ok()?;
        for i in 0..count {
            f.push(points.add(at + i).read_unaligned());
        }
        at += count;
        result.push(f);
    }
    Some(result)
}

pub unsafe extern "win64" fn CreatePolygonRgn(
    points: *const POINT,
    count: i32,
    mode: i32,
) -> usize {
    CreatePolyPolygonRgn(points, &count, 1, mode)
}
pub unsafe extern "win64" fn CreatePolyPolygonRgn(
    points: *const POINT,
    counts: *const i32,
    polygons: i32,
    mode: i32,
) -> usize {
    if !(1..=2).contains(&mode) || polygons <= 0 {
        return 0;
    }
    let Some(f) = guest_figures(points, counts.cast(), polygons as u32) else {
        return 0;
    };
    RegionData::contours(&f, mode == 2, None).map_or(0, alloc_region)
}
pub unsafe extern "win64" fn GetPolyFillMode(hdc: usize) -> i32 {
    dc_attr(hdc, 0, |dc| dc.poly_fill)
}
pub unsafe extern "win64" fn SetPolyFillMode(hdc: usize, mode: i32) -> i32 {
    if !(1..=2).contains(&mode) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    change_device_attr(hdc, 0, |dc| {
        if !dc.emf_attr(19, &[mode as u32]) { return 0; }
        std::mem::replace(&mut dc.poly_fill, mode)
    })
}

// Binary ROP2 is a four-bit truth table indexed by the pen and destination bits.
pub(super) unsafe fn plot(bm: &BitmapData, dc: &DcState, x: i32, y: i32, src: [u8; 4]) {
    if !dc.accepts(x, y) || dc.rop2 == 11 {
        return;
    }
    if dc.rop2 == 13 {
        dc.bounds.write_pixel(bm, x, y, src);
        return;
    }
    let Some(mut d) = bm.get_rgba(x, y) else {
        return;
    };
    let truth = dc.rop2 - 1;
    for i in 0..3 {
        let (a, b) = (src[i], d[i]);
        let mut color = 0;
        if truth & 1 != 0 {
            color |= !a & !b;
        }
        if truth & 2 != 0 {
            color |= !a & b;
        }
        if truth & 4 != 0 {
            color |= a & !b;
        }
        if truth & 8 != 0 {
            color |= a & b;
        }
        d[i] = color;
    }
    dc.bounds.write_pixel(bm, x, y, d);
}

pub(super) fn brush_at(dc: &DcState, brush: &BrushData, x: i32, y: i32) -> Option<[u8; 4]> {
    if let Some(pattern) = &brush.pattern {
        let value = pattern.pixel(dc, x, y)?;
        return Some(
            if matches!(
                brush.style,
                pattern::BS_DIBPATTERN | pattern::BS_DIBPATTERNPT
            ) {
                dc.icm_pixel(value)
            } else {
                value
            },
        );
    }
    if brush.style == BS_NULL {
        return None;
    }
    if brush.style == BS_HATCHED && !dc.hatch_on(brush.hatch, x, y) {
        if dc.bk_mode == 1 {
            return None;
        }
        return Some(colorref_to_rgba(dc.icm_color(dc.bk_color)));
    }
    Some(colorref_to_rgba(brush.color))
}

pub(super) unsafe fn fill_region(
    dc: &DcState,
    bm: &BitmapData,
    r: &RegionData,
    brush: &BrushData,
    invert: bool,
) {
    for rc in &r.rects {
        for y in rc.top.max(0)..rc.bottom.min(bm.height as i32) {
            for x in rc.left.max(0)..rc.right.min(bm.width as i32) {
                if invert {
                    if dc.accepts(x, y) {
                        if let Some([r, g, b, a]) = bm.get_rgba(x, y) {
                            dc.bounds.write_pixel(bm, x, y, [!r, !g, !b, a]);
                        }
                    }
                } else if let Some(color) = brush_at(dc, brush, x, y) {
                    plot(bm, dc, x, y, color);
                }
            }
        }
    }
}

unsafe fn region_blt(hdc: usize, hrgn: usize, hbrush: Option<usize>, invert: bool) -> BOOL {
    let mut m = objs().lock().unwrap();
    if !sync_region(m.get_mut(&hrgn)) {
        return FALSE;
    }
    let (Some(Obj::Dc(dc)), Some(Obj::Region(r))) = (m.get(&hdc), m.get(&hrgn)) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true) {
        return FALSE;
    }
    let handle = hbrush.unwrap_or(dc.brush);
    if !matches!(m.get(&handle), Some(Obj::Brush(_)))
        && stock_index(handle).and_then(stock_brush).is_none()
    {
        return FALSE;
    }
    let brush = dc.brush(&m, handle);
    fill_logical_region(dc, bm, r.synced_data(), &brush, invert)
}

pub(super) unsafe fn fill_logical_region(
    dc: &DcState,
    bm: &BitmapData,
    r: &RegionData,
    brush: &BrushData,
    invert: bool,
) -> BOOL {
    if dc.world_to_vport.is_identity() {
        fill_region(dc, bm, r, brush, invert);
    } else {
        let figures: Vec<_> = r
            .rects
            .iter()
            .map(|r| {
                [
                    (r.left, r.top),
                    (r.right, r.top),
                    (r.right, r.bottom),
                    (r.left, r.bottom),
                ]
                .map(|(x, y)| dc.device_point(POINT { x, y }))
                .to_vec()
            })
            .collect();
        let Some(mapped) = RegionData::contours(&figures, true, Some(bounds(bm))) else {
            return FALSE;
        };
        fill_region(dc, bm, &mapped, brush, invert);
    }
    TRUE
}
pub unsafe extern "win64" fn FillRgn(hdc: usize, hrgn: usize, hbrush: usize) -> BOOL {
    region_blt(hdc, hrgn, Some(hbrush), false)
}
pub unsafe extern "win64" fn PaintRgn(hdc: usize, hrgn: usize) -> BOOL {
    region_blt(hdc, hrgn, None, false)
}
pub unsafe extern "win64" fn InvertRgn(hdc: usize, hrgn: usize) -> BOOL {
    region_blt(hdc, hrgn, None, true)
}

pub(super) fn bounds(bm: &BitmapData) -> GdiRect {
    GdiRect {
        left: 0,
        top: 0,
        right: bm.width as i32,
        bottom: bm.height as i32,
    }
}

// Rasterize one segment, excluding its final pixel. Parametrizing by
// the major axis clips extreme guest coordinates without iterating over
// off-screen points and retains the original dash phase after clipping.
pub(super) unsafe fn line(
    dc: &DcState,
    bm: &BitmapData,
    pen: &PenData,
    a: POINT,
    b: POINT,
    phase: &mut i64,
) {
    if pen.style == PS_NULL {
        return;
    }
    let (dx, dy) = (b.x as i64 - a.x as i64, b.y as i64 - a.y as i64);
    let steep = dy.abs() > dx.abs();
    let (major, minor, start, base, limit) = if steep {
        (dy, dx, a.y as i64, a.x as i64, bm.height as i64)
    } else {
        (dx, dy, a.x as i64, a.y as i64, bm.width as i64)
    };
    let len = major.abs();
    if len == 0 {
        return;
    }
    let (first, end) = if major > 0 {
        ((-start).max(0), (limit - start).min(len))
    } else {
        ((start - limit + 1).max(0), (start + 1).min(len))
    };
    let width = (pen.width as i64).abs().max(1);
    let extent = if steep { bm.width } else { bm.height } as i64;
    for i in first..end {
        let u = start + major.signum() * i;
        let off = (i as i128 * minor.abs() as i128 + len as i128 / 2) / len as i128;
        let v = base + minor.signum() * off as i64;
        let on = pen.ink(*phase + i);
        let lo = v - width / 2;
        for t in lo.max(0)..(lo + width).min(extent) {
            let (x, y) = if steep { (t, u) } else { (u, t) };
            if let Some(c) = pen.sample(dc, x as i32, y as i32, on) {
                plot(bm, dc, x as i32, y as i32, c);
            }
        }
    }
    dc.bounds.line_end(dc, bm, b);
    *phase = phase.wrapping_add(len);
}

/// Prepare the stroke before committing any fill. A geometric pen covers a
/// region, so subtract its footprint to avoid applying XOR twice at joints.
pub(super) unsafe fn paint_figures(
    dc: &DcState,
    bm: &BitmapData,
    pen: Option<&PenData>,
    figures: &[Vec<POINT>],
    closed: impl Fn(usize) -> bool,
    fill: Option<(&BrushData, RegionData)>,
) -> BOOL {
    if let Some(pen) = pen.filter(|p| p.geometric()) {
        let Some(stroke) = path::stroke_region(dc, bm, pen, figures, closed) else {
            return FALSE;
        };
        if let Some((brush, region)) = fill {
            let Some(interior) = RegionData::subtract(&region, &stroke) else {
                return FALSE;
            };
            fill_region(dc, bm, &interior, brush, false);
        }
        let Some(ext) = &pen.extended else {
            return FALSE;
        };
        fill_region(dc, bm, &stroke, &ext.brush, false);
        return TRUE;
    }
    if let Some((brush, region)) = fill {
        fill_region(dc, bm, &region, brush, false);
    }
    if let Some(pen) = pen.filter(|p| p.style != PS_NULL) {
        for (i, figure) in figures.iter().enumerate() {
            let mut phase = 0;
            for pts in figure.windows(2) {
                line(dc, bm, pen, pts[0], pts[1], &mut phase);
            }
            if closed(i) && figure.len() > 1 {
                line(dc, bm, pen, figure[figure.len() - 1], figure[0], &mut phase);
            }
        }
    }
    TRUE
}

unsafe fn draw_figures(
    hdc: usize,
    mut figures: Vec<Vec<POINT>>,
    closed: bool,
    from_current: bool,
    update: bool,
) -> BOOL {
    let mut m = objs().lock().unwrap();
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        if let Some(rec) = &dc.meta {
            let Some(last) = figures.last().and_then(|p| p.last()).copied() else {
                return FALSE;
            };
            let ok = rec.figures(dc, &figures, closed, from_current, false);
            if ok == FALSE || !dc.recording() {
                if ok != FALSE && update {
                    dc.current_pos = last;
                }
                return ok;
            }
        }
        if dc.recording() {
            return dc.path_figures(&figures, closed, from_current, false);
        }
    }
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true) {
        return FALSE;
    }
    let pen = dc.pen(&m);
    let Some(last) = figures.last().and_then(|p| p.last()).copied() else {
        return FALSE;
    };
    if from_current {
        figures[0].insert(0, dc.current_pos);
    }
    for f in &mut figures {
        for p in f {
            *p = dc.device_point(*p);
        }
    }
    let brush = dc.brush(&m, dc.brush);
    let fill = if closed && brush.style != BS_NULL {
        let Some(region) = RegionData::contours(&figures, dc.poly_fill == 2, Some(bounds(bm)))
        else {
            return FALSE;
        };
        Some((&brush, region))
    } else {
        None
    };
    if paint_figures(dc, bm, Some(&pen), &figures, |_| closed, fill) == FALSE {
        return FALSE;
    }
    if update {
        if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
            dc.current_pos = last;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn LineTo(hdc: usize, x: i32, y: i32) -> BOOL {
    draw_figures(hdc, vec![vec![POINT { x, y }]], false, true, true)
}
pub unsafe extern "win64" fn Polyline(hdc: usize, points: *const POINT, count: i32) -> BOOL {
    if count < 2 {
        return FALSE;
    }
    PolyPolyline(hdc, points, &(count as u32), 1)
}
pub unsafe extern "win64" fn PolylineTo(hdc: usize, points: *const POINT, count: u32) -> BOOL {
    if count == 0 || count as usize >= MAX_POINTS || !guest_buffer(points, count as usize, false) {
        return FALSE;
    }
    let mut f = Vec::new();
    if f.try_reserve_exact(count as usize + 1).is_err() {
        return FALSE;
    }
    for i in 0..count as usize {
        f.push(points.add(i).read_unaligned());
    }
    draw_figures(hdc, vec![f], false, true, true)
}
pub unsafe extern "win64" fn PolyPolyline(
    hdc: usize,
    points: *const POINT,
    counts: *const u32,
    lines: u32,
) -> BOOL {
    let Some(figures) = guest_figures(points, counts, lines) else {
        return FALSE;
    };
    draw_figures(hdc, figures, false, false, false)
}
pub unsafe extern "win64" fn Polygon(hdc: usize, points: *const POINT, count: i32) -> BOOL {
    PolyPolygon(hdc, points, &count, 1)
}
pub unsafe extern "win64" fn PolyPolygon(
    hdc: usize,
    points: *const POINT,
    counts: *const i32,
    n: i32,
) -> BOOL {
    if n <= 0 {
        return FALSE;
    }
    let Some(figures) = guest_figures(points, counts.cast(), n as u32) else {
        return FALSE;
    };
    draw_figures(hdc, figures, true, false, false)
}

pub(super) fn cubic(points: &mut Vec<POINT>, v: [[f64; 2]; 4], depth: u32) -> bool {
    let [a, b, c, d] = v;
    let bend = |u: [f64; 2], v: [f64; 2], w: [f64; 2]| {
        (u[0] - 2.0 * v[0] + w[0])
            .abs()
            .max((u[1] - 2.0 * v[1] + w[1]).abs())
    };
    if depth == 0 || (bend(a, b, c).max(bend(b, c, d)) <= 0.75) {
        if points.len() >= MAX_POINTS || points.try_reserve(1).is_err() {
            return false;
        }
        points.push(POINT {
            x: gdi_round(d[0]),
            y: gdi_round(d[1]),
        });
        return true;
    }
    let mid = |p: [f64; 2], q: [f64; 2]| [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let split = mid(abc, bcd);
    cubic(points, [a, ab, abc, split], depth - 1) && cubic(points, [split, bcd, cd, d], depth - 1)
}

unsafe fn bezier(hdc: usize, points: *const POINT, count: u32, from_current: bool) -> BOOL {
    let offset = usize::from(!from_current);
    let n = count as usize;
    if n < 3 + offset || n > MAX_POINTS || (n - offset) % 3 != 0 || !guest_buffer(points, n, false)
    {
        return FALSE;
    }
    {
        let mut m = objs().lock().unwrap();
        if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
            let recorder = dc.meta.as_ref().filter(|rec| rec.kind != 4);
            if dc.recording() || recorder.is_some() {
                let mut control = Vec::new();
                if control.try_reserve_exact(n).is_err() {
                    return FALSE;
                }
                for i in 0..n {
                    control.push(points.add(i).read_unaligned());
                }
                if let Some(rec) = recorder {
                    let ok = rec.figures(dc, std::slice::from_ref(&control), false, from_current, true);
                    if ok == FALSE || !dc.recording() {
                        if ok != FALSE {
                            dc.current_pos = control[n - 1];
                        }
                        return ok;
                    }
                }
                return dc.path_figures(&[control], false, from_current, true);
            }
        }
    }
    let mut first = POINT::default();
    if GetCurrentPositionEx(hdc, &mut first) == FALSE {
        return FALSE;
    }
    if !from_current {
        first = points.read_unaligned();
    }
    let mut f = vec![first];
    let coords = |p: POINT| [p.x as f64, p.y as f64];
    for i in (offset..n).step_by(3) {
        let p = points.add(i);
        let v = [
            coords(*f.last().unwrap()),
            coords(p.read_unaligned()),
            coords(p.add(1).read_unaligned()),
            coords(p.add(2).read_unaligned()),
        ];
        if !cubic(&mut f, v, 12) {
            return FALSE;
        }
    }
    draw_figures(hdc, vec![f], false, false, true)
}

pub unsafe extern "win64" fn PolyBezier(hdc: usize, points: *const POINT, count: u32) -> BOOL {
    bezier(hdc, points, count, false)
}
pub unsafe extern "win64" fn PolyBezierTo(hdc: usize, points: *const POINT, count: u32) -> BOOL {
    bezier(hdc, points, count, true)
}
