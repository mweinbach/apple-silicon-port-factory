//! GDI+ software path filling, stroke expansion and hit testing. The drawing
//! rules follow Wine 12.0-rc2 dlls/gdiplus/{graphicspath,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

type Status<T> = Result<T, GpStatus>;
type Point = GpPointF;

impl Point {
    fn offset(self, dir: Point, distance: f32) -> Point {
        Point {
            x: self.x + dir.x * distance,
            y: self.y + dir.y * distance,
        }
    }
    fn normal(self) -> Point {
        Point {
            x: -self.y,
            y: self.x,
        }
    }
    fn reverse(self) -> Point {
        Point {
            x: -self.x,
            y: -self.y,
        }
    }
    fn direction(self, to: Point) -> Option<(Point, f32)> {
        let dx = to.x - self.x;
        let dy = to.y - self.y;
        let len = dx.hypot(dy);
        (len.is_finite() && len > 0.0).then(|| {
            (
                Point {
                    x: dx / len,
                    y: dy / len,
                },
                len,
            )
        })
    }
}

// All independent stroke polygons wind in the same direction. Filling them
// together blends each covered pixel exactly once even at acute joins.
fn polygon(p: &mut PathData, pts: &[Point]) -> Status<()> {
    if pts.len() < 3 {
        return Ok(());
    }
    let area = pts
        .iter()
        .zip(pts.iter().cycle().skip(1))
        .map(|(a, b)| (a.x as f64) * (b.y as f64) - (a.y as f64) * (b.x as f64))
        .sum::<f64>();
    if !area.is_finite() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let n = pts.len();
    p.reserve(n)?;
    for i in 0..n {
        let point = pts[if area < 0.0 { n - i - 1 } else { i }];
        p.entries.push(Vertex {
            point,
            kind: if i == 0 {
                START
            } else if i + 1 == n {
                LINE | CLOSE
            } else {
                LINE
            },
        });
    }
    Ok(())
}

fn disk(p: &mut PathData, center: Point, r: f32) -> Status<()> {
    let mut poly = [Point::default(); 64];
    let n = ((std::f32::consts::PI * (r * 2.0).sqrt()).ceil() as usize).clamp(12, 64);
    for (i, v) in poly[..n].iter_mut().enumerate() {
        let (y, x) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
        *v = center.offset(Point { x, y }, r);
    }
    polygon(p, &poly[..n])
}

fn join(
    p: &mut PathData,
    pen: &GpPenObj,
    a: Point,
    pivot: Point,
    b: Point,
    radius: f32,
) -> Status<()> {
    let (Some((u, _)), Some((v, _))) = (a.direction(pivot), pivot.direction(b)) else {
        return Ok(());
    };
    let cross = u.x * v.y - u.y * v.x;
    if cross.abs() < 1e-6 {
        return Ok(());
    }
    if pen.join == 2 {
        return disk(p, pivot, radius);
    }
    let side = -cross.signum() * radius;
    let s = pivot.offset(u.normal(), side);
    let t = pivot.offset(v.normal(), side);
    if matches!(pen.join, 0 | 3) {
        let den = 1.0 + u.x * v.x + u.y * v.y;
        if den > 1e-6 && 2.0 <= den * pen.miter * pen.miter {
            let tip = pivot.offset(
                Point {
                    x: -u.y - v.y,
                    y: u.x + v.x,
                },
                side / den,
            );
            return polygon(p, &[pivot, s, tip, t]);
        }
    }
    polygon(p, &[pivot, s, t])
}

fn cap(
    p: &mut PathData,
    pen: &GpPenObj,
    kind: u32,
    custom: Option<&LineCap>,
    tip: Point,
    dir: Point,
    width: f32,
) -> Status<()> {
    let n = dir.normal();
    let r = width * 0.5;
    let at = |x: f32, y: f32| tip.offset(dir, x).offset(n, y);
    match kind {
        1 => polygon(p, &[at(0.0, -r), at(r, -r), at(r, r), at(0.0, r)]),
        2 => disk(p, tip, r),
        3 => polygon(p, &[at(0.0, -r), at(r, 0.0), at(0.0, r)]),
        0x11 => polygon(
            p,
            &[
                at(-width, -width),
                at(width, -width),
                at(width, width),
                at(-width, width),
            ],
        ),
        0x12 => disk(p, tip, width),
        0x13 => polygon(
            p,
            &[
                at(-width, 0.0),
                at(0.0, -width),
                at(width, 0.0),
                at(0.0, width),
            ],
        ),
        0x14 => {
            let half = 2.0 * width / 3.0f32.sqrt();
            polygon(p, &[tip, at(-2.0 * width, half), at(-2.0 * width, -half)])
        }
        CUSTOM => {
            let Some(c) = custom else { return Ok(()) };
            if c.fill != 0 && c.arrow.is_some_and(|a| a.height <= 0.0) {
                return Ok(());
            }
            let size = width * c.scale;
            // Local +Y points along the line towards this endpoint.
            let m = [
                dir.y * size,
                -dir.x * size,
                dir.x * size,
                dir.y * size,
                tip.x,
                tip.y,
            ];
            let flat = c.path.flattened(&m, 0.25)?;
            if c.fill != 0 {
                let mut vertices = Vec::new();
                for f in flat.figures() {
                    vertices.clear();
                    vertices
                        .try_reserve(f.len())
                        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                    vertices.extend(f.iter().map(|v| v.point));
                    polygon(p, &vertices)?;
                }
            } else {
                let mut outline = pen.clone();
                outline.join = c.join;
                outline.line_caps = c.stroke;
                outline.custom = [None, None];
                outline.compound.clear();
                outline.dashes.clear();
                outline.dash_style = 0;
                outline.alignment = 0;
                for f in flat.figures() {
                    stroke_figure(p, &outline, f, width)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn add_strip(
    out: &mut PathData,
    start: Point,
    end: Point,
    normal: Point,
    lo: f32,
    hi: f32,
) -> Status<()> {
    polygon(
        out,
        &[
            start.offset(normal, lo),
            end.offset(normal, lo),
            end.offset(normal, hi),
            start.offset(normal, hi),
        ],
    )
}

fn stroke_part(
    out: &mut PathData,
    pen: &GpPenObj,
    points: &[Point],
    closed: bool,
    width: f32,
    caps: [u32; 2],
) -> Status<()> {
    let n = points.len();
    if n < 2 {
        return Ok(());
    }
    let mut lo = -0.5 * width;
    if closed && pen.alignment == 1 {
        let area = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| a.x as f64 * b.y as f64 - a.y as f64 * b.x as f64)
            .sum::<f64>();
        lo = if area >= 0.0 { 0.0 } else { -width };
    }
    let inset = |index: usize| match caps[index] {
        CUSTOM => pen.custom[index].as_ref().map_or(0.0, |c| c.inset * width),
        0x14 => width,
        _ => 0.0,
    };
    for i in 0..if closed { n } else { n - 1 } {
        let mut a = points[i];
        let mut b = points[(i + 1) % n];
        let Some((dir, len)) = a.direction(b) else {
            continue;
        };
        let mut start_inset = 0.0;
        let mut end_inset = 0.0;
        if !closed && i == 0 {
            start_inset = inset(0).min(len);
            cap(
                out,
                pen,
                caps[0],
                pen.custom[0].as_ref(),
                a,
                dir.reverse(),
                width,
            )?;
            a = a.offset(dir, start_inset);
            if let Some(c) = pen.custom[0].as_ref().filter(|_| caps[0] == CUSTOM) {
                cap(out, pen, c.base, None, a, dir.reverse(), width)?;
            }
        }
        if !closed && i + 2 == n {
            end_inset = inset(1).min(len);
            cap(out, pen, caps[1], pen.custom[1].as_ref(), b, dir, width)?;
            b = b.offset(dir, -end_inset);
            if let Some(c) = pen.custom[1].as_ref().filter(|_| caps[1] == CUSTOM) {
                cap(out, pen, c.base, None, b, dir, width)?;
            }
        }
        if start_inset + end_inset >= len {
            continue;
        }
        if pen.compound.is_empty() {
            add_strip(out, a, b, dir.normal(), lo, lo + width)?;
        } else {
            for pair in pen.compound.chunks_exact(2) {
                add_strip(
                    out,
                    a,
                    b,
                    dir.normal(),
                    lo + pair[0] * width,
                    lo + pair[1] * width,
                )?;
            }
        }
        if (closed || i > 0) && pen.compound.is_empty() && lo != 0.0 && lo != -width {
            join(
                out,
                pen,
                points[(i + n - 1) % n],
                points[i],
                points[(i + 1) % n],
                width * 0.5,
            )?;
        }
    }
    Ok(())
}

fn stroke_figure(out: &mut PathData, pen: &GpPenObj, fig: &[Vertex], width: f32) -> Status<()> {
    let mut points = Vec::new();
    points
        .try_reserve_exact(fig.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    points.extend(fig.iter().map(|v| v.point));
    points.dedup();
    let closed = fig.last().is_some_and(|v| v.kind & CLOSE != 0);
    if closed && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 2 {
        return Ok(());
    }
    let pattern: &[f32] = match pen.dash_style {
        1 => &[3.0, 1.0],
        2 => &[1.0, 1.0],
        3 => &[3.0, 1.0, 1.0, 1.0],
        4 => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        5 => &pen.dashes,
        _ => &[],
    };
    if pattern.is_empty() {
        return stroke_part(out, pen, &points, closed, width, pen.line_caps);
    }
    let scale = width.max(1.0) as f64;
    let pattern_len = pattern.len() * (1 + pattern.len() % 2);
    let dash = |i: usize| pattern[i % pattern.len()] as f64 * scale;
    let period = (0..pattern_len).map(dash).sum::<f64>();
    if !pen.dash_offset.is_finite() || !period.is_finite() || period <= 0.0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut offset = (pen.dash_offset as f64 * scale).rem_euclid(period);
    let mut index = 0;
    while index + 1 < pattern_len && offset >= dash(index) {
        offset -= dash(index);
        index += 1;
    }
    let mut remaining = dash(index) - offset;
    let mut run = Vec::new();
    run.try_reserve_exact(points.len() + 1)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let n = points.len();
    let mut first_cap = if closed {
        pen.dash_cap
    } else {
        pen.line_caps[0]
    };
    for i in 0..if closed { n } else { n - 1 } {
        let a = points[i];
        let b = points[(i + 1) % n];
        let Some((dir, len)) = a.direction(b) else {
            continue;
        };
        let len = len as f64;
        if len / period * pattern_len as f64 > MAX_POINTS as f64 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mut at = 0.0;
        while at < len {
            let end = (at + remaining).min(len);
            if end <= at {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            if index % 2 == 0 {
                if run.is_empty() {
                    run.push(a.offset(dir, at as f32));
                }
                run.push(if end == len {
                    b
                } else {
                    a.offset(dir, end as f32)
                });
            }
            remaining -= end - at;
            at = end;
            if remaining <= f64::EPSILON * len {
                if !run.is_empty() {
                    let end_cap = if !closed && i + 2 == n && at == len {
                        pen.line_caps[1]
                    } else {
                        pen.dash_cap
                    };
                    stroke_part(out, pen, &run, false, width, [first_cap, end_cap])?;
                    run.clear();
                }
                first_cap = pen.dash_cap;
                index = (index + 1) % pattern_len;
                remaining = dash(index);
            }
        }
    }
    if !run.is_empty() {
        stroke_part(
            out,
            pen,
            &run,
            false,
            width,
            [
                first_cap,
                if closed {
                    pen.dash_cap
                } else {
                    pen.line_caps[1]
                },
            ],
        )?;
    }
    Ok(())
}

pub(super) fn widen(
    path: &PathData,
    pen: &GpPenObj,
    m: &[f32; 6],
    dpi: f32,
    flatness: f32,
) -> Status<PathData> {
    let mut result = PathData::new(1);
    if pen.unit == UNIT_PIXEL && pen.width <= 0.0 {
        return Ok(result);
    }
    let factor = match pen.unit {
        3 => dpi / 72.0,
        4 => dpi,
        5 => dpi / 300.0,
        6 => dpi / 25.4,
        _ => 1.0,
    };
    let width = if pen.unit == 0 {
        pen.width.max(1.0)
    } else {
        pen.width * factor
    };
    if !width.is_finite() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // Pixel pens retain device width. Other pens expand in world coordinates
    // before transforming the completed outline into device space.
    let mut inverse = pen.transform;
    if !matrix_invert_arr(&mut inverse) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let pre = if pen.unit == UNIT_PIXEL {
        matrix_multiply(m, &inverse)
    } else {
        inverse
    };
    let flat = path.flattened(&pre, flatness)?;
    for f in flat.figures() {
        stroke_figure(&mut result, pen, f, width)?;
    }
    let post = if pen.unit == UNIT_PIXEL {
        pen.transform
    } else {
        matrix_multiply(&pen.transform, m)
    };
    result.transform(&post);
    Ok(result)
}

// Each crossing contributes to the winding number. Horizontal edges do not
// cross a scan line. Counting only the lower endpoint prevents double hits
// when the sample passes exactly through a shared vertex.
fn intersections(p: &PathData, y: f64, hits: &mut Vec<(f64, i32)>) {
    hits.clear();
    for f in p.figures().filter(|f| f.len() >= 3) {
        for (a, b) in f.iter().zip(f.iter().cycle().skip(1)) {
            let (x0, y0) = (a.point.x as f64, a.point.y as f64);
            let (x1, y1) = (b.point.x as f64, b.point.y as f64);
            if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
                let x = x0 + (x1 - x0) * ((y - y0) / (y1 - y0));
                hits.push((x, if y0 < y1 { 1 } else { -1 }));
            }
        }
    }
}

pub(super) fn contains(path: &PathData, x: f32, y: f32) -> Status<bool> {
    let mut hits = Vec::new();
    hits.try_reserve(path.entries.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    intersections(path, rounded(y) as f64, &mut hits);
    let x = rounded(x) as f64;
    let winding = hits
        .iter()
        .filter(|(cx, _)| *cx <= x)
        .map(|&(_, n)| n)
        .sum::<i32>();
    Ok(if path.fill == 0 {
        winding & 1 != 0
    } else {
        winding != 0
    })
}

pub(super) fn fill(g: &GpGraphicsObj, p: &PathData, brush: &GpBrushObj) -> Status<()> {
    if p.entries.len() < 3
        || (g.compositing_mode == 0 && matches!(brush, GpBrushObj::Solid(c) if c >> 24 == 0))
    {
        return Ok(());
    }
    let Some(target) = g.target.raster() else {
        return recording::fill_path(g, brush, p);
    };
    let sampler = brush.sampler(g)?;
    let (left, top, right, bottom) = target_bounds(&g.target);
    let mut xmin = f32::INFINITY;
    let mut xmax = f32::NEG_INFINITY;
    let mut ymin = f32::INFINITY;
    let mut ymax = f32::NEG_INFINITY;
    for v in &p.entries {
        let Point { x, y } = v.point;
        if !x.is_finite() || !y.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        xmin = xmin.min(x);
        xmax = xmax.max(x);
        ymin = ymin.min(y);
        ymax = ymax.max(y);
    }
    let (x0, x1) = (
        (xmin.floor() as i32).max(left),
        (xmax.ceil() as i32).saturating_add(1).min(right),
    );
    let (y0, y1) = (
        (ymin.floor() as i32).max(top),
        (ymax.ceil() as i32).saturating_add(1).min(bottom),
    );
    if x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    let len = (x1 as i64 - x0 as i64) as usize;
    if len > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut coverage = Vec::new();
    coverage
        .try_reserve_exact(len)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    coverage.resize(len, 0u8);
    let mut hits = Vec::new();
    hits.try_reserve(p.entries.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let (nx, ny) = match g.smoothing_mode {
        2 | 4 => (8, 4),
        5 => (8, 8),
        _ => (1, 1),
    };
    let samples = nx * ny;
    let offset = if matches!(g.pixel_offset, 2 | 4) { 0.0 } else { 0.5 };
    let mut image = match target {
        RasterTarget::Image(entry) => Some(entry.lock().unwrap_or_else(|e| e.into_inner())),
        RasterTarget::Hdc(_) => None,
    };
    if image.as_ref().is_some_and(|img| img.lock_state.is_some()) {
        return Err(STATUS_OBJECT_BUSY);
    }
    for y in y0..y1 {
        coverage.fill(0);
        for j in 0..ny {
            let sy = y as f64 - offset + (j as f64 + 0.5) / ny as f64;
            intersections(p, sy, &mut hits);
            hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            let mut start = 0i64;
            for &(x, delta) in &hits {
                let end = (((x - x0 as f64 + offset) * nx as f64 - 0.5).ceil() as i64)
                    .clamp(0, len as i64 * nx as i64);
                let inside = if p.fill == 0 {
                    winding & 1 != 0
                } else {
                    winding != 0
                };
                if inside && start < end {
                    let w = nx as i64;
                    let first = (start / w) as usize;
                    let last = ((end - 1) / w) as usize;
                    if first == last {
                        coverage[first] += (end - start) as u8;
                    } else {
                        coverage[first] += (w - start % w) as u8;
                        for v in &mut coverage[first + 1..last] {
                            *v += nx as u8;
                        }
                        coverage[last] += ((end - 1) % w + 1) as u8;
                    }
                }
                winding += delta;
                start = end;
            }
        }
        for (i, &n) in coverage.iter().enumerate() {
            if n == 0 {
                continue;
            }
            let x = (x0 as i64 + i as i64) as i32;
            if !g.accepts(x, y) { continue; }
            let color = sampler.at(x, y);
            let a = ((color >> 24) * n as u32 + samples / 2) / samples;
            let src = (color & 0x00ff_ffff) | (a << 24);
            if let Some(img) = image.as_mut() {
                let dst = read_pixel_argb(img, x as u32, y as u32).unwrap_or(0);
                let out = if g.compositing_mode == 1 { src } else { alpha_blend_argb(dst, src) };
                if !write_pixel_argb(img, x as u32, y as u32, out) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            } else if let GraphicsTarget::Hdc(hdc) = &g.target {
                plot_hdc_pixel(*hdc, x, y, src, g.compositing_mode == 1);
            }
        }
    }
    Ok(())
}
