//! GDI+ path gradients. Adapted from Wine 12.0-rc2 dlls/gdiplus/{brush,graphics}.c
//! and dlls/gdiplus/tests/brush.c.
//! Copyright (C) 2007 Google (Evan Stade)
//! Copyright (C) 2003-2004, 2007 Novell, Inc. (Ravindra) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! The radial intersection, tiling, transform and focus sampler is local.

use super::*;
use crate::misc::gdi32::guest_buffer;
use geometry::{PathData, Vertex};

type Handle = *mut c_void;
const WRAP_CLAMP: u32 = 4;

#[derive(Clone)]
pub(super) struct Gradient {
    // EMF+ recording preserves the original Bézier controls. Line-only
    // boundaries share the same immutable storage with the sampler.
    boundary: Arc<PathData>,
    outline: Arc<PathData>,
    search: Search,
    point_count: i32,
    rect: GpRectF,
    center: GpPointF,
    color: u32,
    surround: Arc<Vec<u32>>,
    focus: GpPointF,
    wrap: u32,
    gamma: BOOL,
    blend: Blend,
    transform: [f32; 6],
    inverse: Option<[f32; 6]>,
}

pub(super) struct Components<'a> {
    pub(super) path: &'a PathData,
    pub(super) center: GpPointF,
    pub(super) color: u32,
    pub(super) surround: &'a [u32],
    pub(super) gamma: BOOL,
    pub(super) focus: GpPointF,
    pub(super) wrap: u32,
    pub(super) transform: [f32; 6],
    pub(super) blend: &'a Blend,
}

#[derive(Clone)]
enum Search {
    Ordered(RadialOrder),
    Indexed(Arc<RayIndex>),
    Scan,
}

impl Search {
    fn new(path: &PathData, center: GpPointF) -> Self {
        if let Some(order) = RadialOrder::new(path, center) {
            Self::Ordered(order)
        } else if let Some(index) = RayIndex::build(path, center) {
            Self::Indexed(index)
        } else {
            Self::Scan
        }
    }
}

struct Hit {
    // Distance from the center as a fraction of the distance to the edge.
    radius: f64,
    a: usize,
    b: usize,
    along: f32,
}

// A single contour whose edges all turn in the same angular direction
// around the center can be searched by angle, provided it winds exactly
// once. This includes typical ellipses and many concave stars. A moved
// center, holes or self-overlap can invalidate the ordering.
#[derive(Clone, Copy)]
struct RadialOrder {
    start: usize,
    count: usize,
    ccw: bool,
}

impl RadialOrder {
    fn first_half(ccw: bool, x: f64, y: f64) -> bool {
        if y == 0.0 {
            x > 0.0
        } else {
            (y > 0.0) == ccw
        }
    }

    fn new(outline: &PathData, center: GpPointF) -> Option<Self> {
        let points = &outline.entries;
        // Small polygons are cheaper to scan directly.
        if points.len() < 32 || points[1..].iter().any(|p| p.kind & 7 == 0) {
            return None;
        }
        let closed = points[0].point == points.last()?.point;
        let count = points.len() - usize::from(closed);
        let relative = |p: GpPointF| (p.x as f64 - center.x as f64, p.y as f64 - center.y as f64);
        let (mut ax, mut ay) = relative(points[count - 1].point);
        let mut ccw = false;
        let mut start = None;
        for (index, v) in points[..count].iter().enumerate() {
            let (bx, by) = relative(v.point);
            let det = ax * by - ay * bx;
            if det == 0.0 || !det.is_finite() || (index != 0 && (det > 0.0) != ccw) {
                return None;
            }
            ccw = det > 0.0;
            // Locate the cut at the positive x-axis. More than one crossing
            // means overlapping turns, despite a consistent local direction.
            if !Self::first_half(ccw, ax, ay) && Self::first_half(ccw, bx, by) {
                if start.is_some() {
                    return None;
                }
                start = Some(index);
            }
            (ax, ay) = (bx, by);
        }
        Some(Self {
            start: start?,
            count,
            ccw,
        })
    }

    fn hit(self, g: &Gradient, dx: f64, dy: f64, clip: bool, center: bool) -> Option<Hit> {
        let points = &g.outline.entries;
        let relative = |i: usize| {
            let p = points[i].point;
            (
                p.x as f64 - g.center.x as f64,
                p.y as f64 - g.center.y as f64,
            )
        };
        let index = |i| {
            let j = self.start + i;
            if j >= self.count {
                j - self.count
            } else {
                j
            }
        };
        let first = Self::first_half(self.ccw, dx, dy);
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (x, y) = relative(index(mid));
            let half = Self::first_half(self.ccw, x, y);
            // Match the general scan's half-open choice at a shared vertex.
            let before = if half == first {
                (x * dy - y * dx > 0.0) == self.ccw
            } else {
                half
            };
            if before {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        let i = index(lo);
        let a = if i == 0 { self.count - 1 } else { i - 1 };
        // Some Bézier outlines repeat the start point at the end. The
        // closing edge must still use that final point's surround color.
        let b = if i == 0 && self.count < points.len() {
            self.count
        } else {
            i
        };
        let (ax, ay) = relative(a);
        let (bx, by) = relative(b);
        let ca = ax * dy - ay * dx;
        let cb = bx * dy - by * dx;
        let radius = (ca - cb) / (ax * by - ay * bx);
        if radius <= 0.0 || (clip && !center && radius > 1.0) {
            return None;
        }
        Some(Hit {
            radius: if center { 0.0 } else { radius },
            a,
            b,
            along: (ca / (ca - cb)) as f32,
        })
    }
}

// Several contours or an exterior center can give a ray multiple crossings.
// Group their edges by direction while retaining original path order. This
// only prunes the scan, so fill mode, shared vertices and color tie breaks
// still use the identical crossing test. Highly overlapping paths or an
// allocation failure fall back to the direct scan.
struct RayIndex {
    sectors: Vec<Vec<[u32; 2]>>,
}

impl RayIndex {
    // Radial projection onto a diamond is monotone within each quadrant.
    // The positive X-axis is the cut between the last and first sectors.
    fn sector(x: f64, y: f64, count: usize) -> usize {
        let t = x / (x.abs() + y.abs());
        let position = if y < 0. { 3. + t } else { 1. - t };
        (position * (count / 4) as f64) as usize & (count - 1)
    }

    fn build(path: &PathData, center: GpPointF) -> Option<Arc<Self>> {
        let n = path.entries.len();
        if n < 96 {
            return None;
        }
        let count = (n / 4).next_power_of_two().clamp(32, 256);
        // Bound both index memory and the construction work for an
        // oscillating path whose every edge crosses most of the fan.
        // At most eight references per vertex on average, with space for
        // two times the requested capacity as individual buckets grow.
        let max_pairs = MAX_OWNED_BYTES / 8 / std::mem::size_of::<[u32; 2]>();
        let mut remaining = (n * 8).min(max_pairs);
        let mut sectors = Vec::new();
        sectors.try_reserve_exact(count).ok()?;
        sectors.resize_with(count, Vec::<[u32; 2]>::new);
        let relative = |p: GpPointF| (p.x as f64 - center.x as f64, p.y as f64 - center.y as f64);
        let mut base = 0;
        for figure in path.figures() {
            let mut i = figure.len() - 1;
            let (mut ax, mut ay) = relative(figure[i].point);
            for (j, v) in figure.iter().enumerate() {
                let (bx, by) = relative(v.point);
                let det = ax * by - ay * bx;
                if det != 0. {
                    let a = Self::sector(ax, ay, count);
                    let b = Self::sector(bx, by, count);
                    let (start, end) = if det > 0. { (a, b) } else { (b, a) };
                    // Include both endpoint bins and a neighboring bin on
                    // each side for rays rounded onto a sector boundary.
                    let span = (end + count - start) % count + 3;
                    if span > count {
                        return None;
                    }
                    remaining = remaining.checked_sub(span)?;
                    let pair = [(base + i) as u32, (base + j) as u32];
                    for k in 0..span {
                        let sector = &mut sectors[(start + count - 1 + k) % count];
                        if sector.len() > n * 3 / 4 {
                            return None;
                        }
                        sector.try_reserve(1).ok()?;
                        sector.push(pair);
                    }
                }
                (ax, ay, i) = (bx, by, j);
            }
            base += figure.len();
        }
        Some(Arc::new(Self { sectors }))
    }

    fn candidates(&self, dx: f64, dy: f64) -> &[[u32; 2]] {
        &self.sectors[Self::sector(dx, dy, self.sectors.len())]
    }
}

impl Gradient {
    fn new(path: PathData, wrap: u32, color: u32) -> Result<Self, GpStatus> {
        let count = path.entries.len();
        if count < 2 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mut min = path.entries[0].point;
        let mut max = min;
        let (mut sx, mut sy) = (0.0_f64, 0.0_f64);
        let mut curves = false;
        for v in &path.entries {
            let GpPointF { x, y } = v.point;
            if !x.is_finite() || !y.is_finite() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            min.x = min.x.min(x);
            min.y = min.y.min(y);
            max.x = max.x.max(x);
            max.y = max.y.max(y);
            sx += x as f64;
            sy += y as f64;
            curves |= v.kind & 7 == 3; // PathPointTypeBezier
        }
        let rect = GpRectF {
            x: min.x,
            y: min.y,
            width: max.x - min.x,
            height: max.y - min.y,
        };
        if !rect.width.is_finite() || !rect.height.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let boundary = Arc::new(path);
        let outline = if curves {
            Arc::new(boundary.flattened(&MATRIX_IDENTITY, 0.5)?)
        } else {
            Arc::clone(&boundary)
        };
        let center = GpPointF {
            x: (sx / count as f64) as f32,
            y: (sy / count as f64) as f32,
        };
        Ok(Self {
            search: Search::new(&outline, center),
            boundary,
            outline,
            point_count: count as i32,
            rect,
            center,
            color,
            surround: Arc::new(vec![0xffff_ffff]),
            focus: GpPointF::default(),
            wrap,
            gamma: 0,
            blend: Blend::default(),
            transform: MATRIX_IDENTITY,
            inverse: Some(MATRIX_IDENTITY),
        })
    }

    pub(super) fn components(&self) -> Components<'_> {
        Components {
            path: &self.boundary,
            center: self.center,
            color: self.color,
            surround: &self.surround,
            gamma: self.gamma,
            focus: self.focus,
            wrap: self.wrap,
            transform: self.transform,
            blend: &self.blend,
        }
    }

    fn set_center(&mut self, point: GpPointF) {
        self.search = Search::new(&self.outline, point);
        self.center = point;
    }

    pub(super) fn is_invertible(&self) -> bool {
        self.inverse.is_some()
    }

    fn outer_color(&self, index: usize) -> u32 {
        self.surround[index.min(self.surround.len() - 1)]
    }

    // Intersect the ray from the brush center through (dx,dy) with each
    // boundary segment. A half-open endpoint rule counts shared vertices
    // once. Keep the closest crossing beyond the sample and use the other
    // crossings to clip concave figures and holes in the path's fill mode.
    // For focus scales we also need intersections *before* the sample.
    fn hit(&self, dx: f64, dy: f64, clip: bool) -> Option<Hit> {
        let at_center = dx == 0.0 && dy == 0.0;
        let dx = if at_center { 1.0 } else { dx };
        if let Search::Ordered(order) = self.search {
            return order.hit(self, dx, dy, clip, at_center);
        }
        let (cx, cy) = (self.center.x as f64, self.center.y as f64);
        let mut nearest = None;
        let mut max_radius = 0.0;
        let mut winding = 0i32;
        let relative = |p: GpPointF| {
            let (x, y) = (p.x as f64 - cx, p.y as f64 - cy);
            (x, y, x * dy - y * dx)
        };
        let mut edge = |a, b, (ax, ay, ca): (f64, f64, f64), (bx, by, cb): (f64, f64, f64)| {
            if (ca > 0.0) == (cb > 0.0) {
                return;
            }
            let det = ax * by - ay * bx;
            if det == 0.0 {
                return;
            }
            let radius = (ca - cb) / det;
            if radius > 0.0 && (!clip || at_center || radius <= 1.0) {
                winding += if ca > cb { 1 } else { -1 };
                if radius > max_radius {
                    max_radius = radius;
                    nearest = Some(Hit {
                        radius: if at_center { 0.0 } else { radius },
                        a,
                        b,
                        along: (ca / (ca - cb)) as f32,
                    });
                }
            }
        };
        if let Search::Indexed(index) = &self.search {
            let points = &self.outline.entries;
            for &[a, b] in index.candidates(dx, dy) {
                let (i, j) = (a as usize, b as usize);
                edge(i, j, relative(points[i].point), relative(points[j].point));
            }
        } else {
            let mut base = 0;
            for figure in self.outline.figures() {
                let mut i = figure.len() - 1;
                let mut a = relative(figure[i].point);
                for (j, v) in figure.iter().enumerate() {
                    let b = relative(v.point);
                    edge(base + i, base + j, a, b);
                    (a, i) = (b, j);
                }
                base += figure.len();
            }
        }
        if clip && (winding == 0 || (self.outline.fill == 0 && winding & 1 == 0)) {
            return None;
        }
        nearest
    }

    fn focus_radius(&self, dx: f64, dy: f64, radius: f64) -> f64 {
        let fx = self.focus.x.clamp(0.0, 1.0) as f64;
        let fy = self.focus.y.clamp(0.0, 1.0) as f64;
        if fx == fy || dy == 0.0 {
            return fx;
        }
        if dx == 0.0 {
            return fy;
        }
        if fx == 0.0 || fy == 0.0 {
            return 0.0;
        }
        // Scale the sample inversely to intersect the inner (solid) copy
        // of the outline. Its ray can meet a different edge than the outer one.
        self.hit(dx / fx, dy / fy, false)
            .map_or(0.0, |inner| (radius / inner.radius).min(1.0))
    }

    pub(super) fn sample(&self, x: f32, y: f32) -> u32 {
        let Some(inverse) = &self.inverse else {
            return 0;
        };
        let (mut x, mut y) = matrix_transform_pt(inverse, x, y);
        if !x.is_finite() || !y.is_finite() || self.rect.width <= 0.0 || self.rect.height <= 0.0 {
            return 0;
        }
        if self.wrap < WRAP_CLAMP {
            let tile = |v: f32, origin: f32, span: f32, flip: bool| {
                let offset = v as f64 - origin as f64;
                let span = span as f64;
                let rel = if flip {
                    span - (offset.rem_euclid(2.0 * span) - span).abs()
                } else {
                    offset.rem_euclid(span)
                };
                (origin as f64 + rel) as f32
            };
            x = tile(x, self.rect.x, self.rect.width, self.wrap & 1 != 0);
            y = tile(y, self.rect.y, self.rect.height, self.wrap & 2 != 0);
        } else if x < self.rect.x
            || y < self.rect.y
            || x - self.rect.x > self.rect.width
            || y - self.rect.y > self.rect.height
        {
            return 0;
        }
        let dx = x as f64 - self.center.x as f64;
        let dy = y as f64 - self.center.y as f64;
        let Some(hit) = self.hit(dx, dy, true) else {
            return 0;
        };
        let gamma = self.gamma != 0;
        let a = self.outer_color(hit.a);
        let b = self.outer_color(hit.b);
        let outer = if a == b {
            a
        } else {
            blend_colors(a, b, hit.along, gamma)
        };
        let inner = self.focus_radius(dx, dy, hit.radius);
        let t = if hit.radius <= inner {
            1.0
        } else {
            ((1.0 - hit.radius) / (1.0 - inner)) as f32
        };
        self.blend.sample(outer, self.color, t, gamma)
    }
}

unsafe fn create(path: PathData, wrap: u32, color: u32, out: *mut Handle) -> GpStatus {
    match Gradient::new(path, wrap, color) {
        Ok(g) => insert_brush(GpBrushObj::Gradient(g), out),
        Err(e) => e,
    }
}

unsafe fn from_points<P: Copy + Into<GpPointF>>(
    points: *const P,
    count: i32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    // GDI+ reports OutOfMemory for an absent or undersized point list.
    if points.is_null()
        || count < 2
        || count as usize > MAX_OWNED_BYTES / std::mem::size_of::<Vertex>()
    {
        return STATUS_OUT_OF_MEMORY;
    }
    let count = count as usize;
    if !guest_buffer(points, count, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut path = PathData::new(0);
    if let Err(e) = path.reserve(count) {
        return e;
    }
    for i in 0..count {
        path.entries.push(Vertex {
            point: points.add(i).read_unaligned().into(),
            kind: if i == 0 { 0 } else { 1 },
        });
    }
    create(path, wrap, 0xff00_0000, out)
}

pub unsafe extern "win64" fn GdipCreatePathGradient(
    points: *const GpPointF,
    count: i32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    from_points(points, count, wrap, out)
}

pub unsafe extern "win64" fn GdipCreatePathGradientI(
    points: *const GpPoint,
    count: i32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    from_points(points, count, wrap, out)
}

pub unsafe extern "win64" fn GdipCreatePathGradientFromPath(
    src: Handle,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    if src.is_null() {
        return STATUS_OUT_OF_MEMORY;
    }
    match geometry::region_path(src) {
        Ok(path) => create(path, WRAP_CLAMP, 0xffff_ffff, out),
        Err(e) => e,
    }
}

fn access(h: Handle, f: impl FnOnce(&mut Gradient) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let mut map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(GpBrushObj::Gradient(grad)) = map.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    f(grad)
}

unsafe fn query<T>(h: Handle, out: *mut T, f: impl FnOnce(&Gradient) -> T) -> GpStatus {
    access(h, |g| {
        if !guest_buffer(out, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        out.write_unaligned(f(g));
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientPointCount(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |g| g.point_count)
}

pub unsafe extern "win64" fn GdipGetPathGradientRect(h: Handle, out: *mut GpRectF) -> GpStatus {
    query(h, out, |g| g.rect)
}

pub unsafe extern "win64" fn GdipGetPathGradientRectI(h: Handle, out: *mut GpRect) -> GpStatus {
    let round = |v: f32| (v + 0.5).floor() as i32;
    query(h, out, |g| GpRect {
        x: round(g.rect.x),
        y: round(g.rect.y),
        width: round(g.rect.width),
        height: round(g.rect.height),
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientCenterPoint(
    h: Handle,
    out: *mut GpPointF,
) -> GpStatus {
    query(h, out, |g| g.center)
}

pub unsafe extern "win64" fn GdipGetPathGradientCenterPointI(
    h: Handle,
    out: *mut GpPoint,
) -> GpStatus {
    query(h, out, |g| g.center.into())
}

unsafe fn set_center<P: Copy + Into<GpPointF>>(h: Handle, point: *const P) -> GpStatus {
    access(h, |g| {
        if !guest_buffer(point, 1, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let p = point.read_unaligned().into();
        if !p.x.is_finite() || !p.y.is_finite() {
            return STATUS_INVALID_PARAMETER;
        }
        g.set_center(p);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipSetPathGradientCenterPoint(
    h: Handle,
    point: *const GpPointF,
) -> GpStatus {
    set_center(h, point)
}

pub unsafe extern "win64" fn GdipSetPathGradientCenterPointI(
    h: Handle,
    point: *const GpPoint,
) -> GpStatus {
    set_center(h, point)
}

pub unsafe extern "win64" fn GdipGetPathGradientCenterColor(h: Handle, out: *mut u32) -> GpStatus {
    query(h, out, |g| g.color)
}

pub unsafe extern "win64" fn GdipSetPathGradientCenterColor(h: Handle, color: u32) -> GpStatus {
    access(h, |g| {
        g.color = color;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientSurroundColorCount(
    h: Handle,
    out: *mut i32,
) -> GpStatus {
    // The caller needs one writable slot per original point, even when
    // the gradient stores just one color for its entire boundary.
    GdipGetPathGradientPointCount(h, out)
}

pub unsafe extern "win64" fn GdipGetPathGradientSurroundColorsWithCount(
    h: Handle,
    colors: *mut u32,
    count: *mut i32,
) -> GpStatus {
    access(h, |g| {
        if !guest_buffer(count, 1, true)
            || count.read_unaligned() < g.point_count
            || !guest_buffer(colors, g.point_count as usize, true)
        {
            return STATUS_INVALID_PARAMETER;
        }
        for i in 0..g.point_count as usize {
            colors.add(i).write_unaligned(g.outer_color(i));
        }
        count.write_unaligned(g.surround.len() as i32);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipSetPathGradientSurroundColorsWithCount(
    h: Handle,
    colors: *const u32,
    count: *mut i32,
) -> GpStatus {
    access(h, |g| {
        if !guest_buffer(count, 1, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let n = count.read_unaligned();
        if n < 1 || n > g.point_count || !guest_buffer(colors, n as usize, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut values = Vec::new();
        if values.try_reserve_exact(n as usize).is_err() {
            return STATUS_OUT_OF_MEMORY;
        }
        for i in 0..n as usize {
            values.push(colors.add(i).read_unaligned());
        }
        if values.iter().all(|&v| v == values[0]) {
            values.truncate(1);
        }
        g.surround = Arc::new(values);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientWrapMode(h: Handle, out: *mut u32) -> GpStatus {
    query(h, out, |g| g.wrap)
}

pub unsafe extern "win64" fn GdipSetPathGradientWrapMode(h: Handle, wrap: u32) -> GpStatus {
    access(h, |g| {
        g.wrap = wrap;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientGammaCorrection(
    h: Handle,
    out: *mut BOOL,
) -> GpStatus {
    query(h, out, |g| g.gamma)
}

pub unsafe extern "win64" fn GdipSetPathGradientGammaCorrection(
    h: Handle,
    gamma: BOOL,
) -> GpStatus {
    access(h, |g| {
        g.gamma = gamma;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientFocusScales(
    h: Handle,
    x: *mut f32,
    y: *mut f32,
) -> GpStatus {
    access(h, |g| {
        if !guest_buffer(x, 1, true) || !guest_buffer(y, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        x.write_unaligned(g.focus.x);
        y.write_unaligned(g.focus.y);
        STATUS_OK
    })
}

pub(super) unsafe extern "win64" fn gdip_set_path_gradient_focus_scales(
    h: Handle,
    x: f32,
    y: f32,
) -> GpStatus {
    access(h, |g| {
        if !x.is_finite() || !y.is_finite() {
            return STATUS_INVALID_PARAMETER;
        }
        g.focus = GpPointF { x, y };
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_path_gradient_focus_scales(Handle,f32,f32)->GpStatus);

pub unsafe extern "win64" fn GdipGetPathGradientBlendCount(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |g| g.blend.count())
}

pub unsafe extern "win64" fn GdipGetPathGradientBlend(
    h: Handle,
    factors: *mut f32,
    positions: *mut f32,
    count: i32,
) -> GpStatus {
    access(h, |g| g.blend.get(factors, positions, count, true))
}

pub unsafe extern "win64" fn GdipSetPathGradientBlend(
    h: Handle,
    factors: *const f32,
    positions: *const f32,
    count: i32,
) -> GpStatus {
    access(h, |g| g.blend.set(factors, positions, count))
}

pub unsafe extern "win64" fn GdipGetPathGradientPresetBlendCount(
    h: Handle,
    out: *mut i32,
) -> GpStatus {
    query(h, out, |g| g.blend.preset_count())
}

pub unsafe extern "win64" fn GdipGetPathGradientPresetBlend(
    h: Handle,
    colors: *mut u32,
    positions: *mut f32,
    count: i32,
) -> GpStatus {
    if count < 0 {
        return STATUS_OUT_OF_MEMORY;
    }
    access(h, |g| g.blend.get_preset(colors, positions, count, true))
}

pub unsafe extern "win64" fn GdipSetPathGradientPresetBlend(
    h: Handle,
    colors: *const u32,
    positions: *const f32,
    count: i32,
) -> GpStatus {
    access(h, |g| g.blend.set_preset(colors, positions, count))
}

pub(super) unsafe extern "win64" fn gdip_set_path_gradient_linear_blend(
    h: Handle,
    focus: f32,
    scale: f32,
) -> GpStatus {
    access(h, |g| g.blend.linear(focus, scale))
}
crate::win64_bridge!(fn gdip_set_path_gradient_linear_blend(Handle,f32,f32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_set_path_gradient_sigma_blend(
    h: Handle,
    focus: f32,
    scale: f32,
) -> GpStatus {
    access(h, |g| g.blend.sigma(focus, scale))
}
crate::win64_bridge!(fn gdip_set_path_gradient_sigma_blend(Handle,f32,f32)->GpStatus);

// Keep the forward matrix for GetTransform even when singular. The renderer
// checks is_invertible before painting. Invalid operations leave both intact.
fn transform(h: Handle, update: impl FnOnce(&mut [f32; 6]) -> GpStatus) -> GpStatus {
    access(h, |g| {
        let mut m = g.transform;
        let status = update(&mut m);
        if status != STATUS_OK {
            return status;
        }
        if !m.iter().all(|v| v.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
        g.transform = m;
        g.inverse = (matrix_invert_arr(&mut m) && m.iter().all(|v| v.is_finite())).then_some(m);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathGradientTransform(h: Handle, matrix: Handle) -> GpStatus {
    // Never hold the brush and matrix table locks together.
    let mut m = MATRIX_IDENTITY;
    let status = access(h, |g| {
        m = g.transform;
        STATUS_OK
    });
    if status != STATUS_OK {
        return status;
    }
    GdipSetMatrixElements(matrix, m[0], m[1], m[2], m[3], m[4], m[5])
}

pub unsafe extern "win64" fn GdipSetPathGradientTransform(h: Handle, matrix: Handle) -> GpStatus {
    let mut m = MATRIX_IDENTITY;
    let status = GdipGetMatrixElements(matrix, m.as_mut_ptr());
    if status != STATUS_OK {
        return status;
    }
    transform(h, |current| {
        *current = m;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipResetPathGradientTransform(h: Handle) -> GpStatus {
    transform(h, |current| {
        *current = MATRIX_IDENTITY;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipMultiplyPathGradientTransform(
    h: Handle,
    matrix: *const c_void,
    order: u32,
) -> GpStatus {
    let mut m = MATRIX_IDENTITY;
    let status = GdipGetMatrixElements(matrix, m.as_mut_ptr());
    if status != STATUS_OK {
        return status;
    }
    transform(h, |current| matrix_apply_order(current, &m, order))
}

pub(super) unsafe extern "win64" fn gdip_rotate_path_gradient_transform(
    h: Handle,
    angle: f32,
    order: u32,
) -> GpStatus {
    transform(h, |m| matrix_rotate_arr(m, angle, order))
}
crate::win64_bridge!(fn gdip_rotate_path_gradient_transform(Handle,f32,u32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_scale_path_gradient_transform(
    h: Handle,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    transform(h, |m| matrix_scale_arr(m, sx, sy, order))
}
crate::win64_bridge!(fn gdip_scale_path_gradient_transform(Handle,f32,f32,u32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_translate_path_gradient_transform(
    h: Handle,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    transform(h, |m| matrix_translate_arr(m, dx, dy, order))
}
crate::win64_bridge!(fn gdip_translate_path_gradient_transform(Handle,f32,f32,u32)->GpStatus);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    struct Session(usize);

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { GdiplusShutdown(self.0) }
        }
    }

    unsafe fn start() -> Session {
        let input = [1usize, 0, 0];
        let mut token = 0;
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        Session(token)
    }

    unsafe fn square() -> Handle {
        let points = [
            GpPoint { x: 0, y: 0 },
            GpPoint { x: 16, y: 0 },
            GpPoint { x: 16, y: 16 },
            GpPoint { x: 0, y: 16 },
        ];
        let mut h = null_mut();
        assert_eq!(
            GdipCreatePathGradientI(points.as_ptr(), 4, WRAP_CLAMP, &mut h),
            STATUS_OK
        );
        h
    }

    fn sample(h: Handle, x: f32, y: f32) -> u32 {
        let mut color = None;
        assert_eq!(
            access(h, |g| {
                color = Some(g.sample(x, y));
                STATUS_OK
            }),
            STATUS_OK
        );
        color.unwrap()
    }

    #[test]
    fn registered_entries_include_the_mixed_float_bridges() {
        let ctor: unsafe extern "win64" fn(*const GpPointF, i32, u32, *mut Handle) -> GpStatus =
            GdipCreatePathGradient;
        for (ordinal, name, entry) in [
            (110, "GdipCreatePathGradient", ctor as *const ()),
            (
                326,
                "GdipGetPathGradientSurroundColorsWithCount",
                GdipGetPathGradientSurroundColorsWithCount as *const (),
            ),
            (
                470,
                "GdipRotatePathGradientTransform",
                crate::bridge_entry!(gdip_rotate_path_gradient_transform),
            ),
            (
                481,
                "GdipScalePathGradientTransform",
                crate::bridge_entry!(gdip_scale_path_gradient_transform),
            ),
            (
                534,
                "GdipSetPathGradientFocusScales",
                crate::bridge_entry!(gdip_set_path_gradient_focus_scales),
            ),
            (
                536,
                "GdipSetPathGradientLinearBlend",
                crate::bridge_entry!(gdip_set_path_gradient_linear_blend),
            ),
            (
                539,
                "GdipSetPathGradientSigmaBlend",
                crate::bridge_entry!(gdip_set_path_gradient_sigma_blend),
            ),
            (
                595,
                "GdipTranslatePathGradientTransform",
                crate::bridge_entry!(gdip_translate_path_gradient_transform),
            ),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(entry), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", ordinal),
                Some(entry),
                "{name}"
            );
        }
    }

    #[test]
    fn unaligned_points_bounds_defaults_and_bad_handles() {
        unsafe {
            let _session = start();
            let mut storage = [0u64; 9];
            let points = storage.as_mut_ptr().cast::<u8>().add(1).cast::<GpPointF>();
            let out = points.add(3).cast::<Handle>();
            let center = points.add(4);
            let rect = points.add(5).cast::<GpRect>();
            for (i, (x, y)) in [(-2.5, -1.5), (4.0, -1.5), (-2.5, 6.0)]
                .into_iter()
                .enumerate()
            {
                points.add(i).write_unaligned(GpPointF { x, y });
            }
            assert_eq!(
                GdipCreatePathGradient(null(), 2, 4, out),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipCreatePathGradient(points, 1, 4, out),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipCreatePathGradient(points, i32::MAX, 4, out),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipCreatePathGradient(points, 3, 4, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipCreatePathGradient(points, 3, 4, out), STATUS_OK);
            let h = out.read_unaligned();
            let mut val = 0;
            assert_eq!(GdipGetBrushType(h, &mut val), STATUS_OK);
            assert_eq!(val, 3);
            assert_eq!(GdipGetPathGradientCenterColor(h, &mut val), STATUS_OK);
            assert_eq!(val, 0xff000000);
            assert_eq!(GdipGetPathGradientCenterPoint(h, center), STATUS_OK);
            assert_eq!(
                center.read_unaligned(),
                GpPointF {
                    x: -1.0 / 3.0,
                    y: 1.0
                }
            );
            assert_eq!(GdipGetPathGradientRectI(h, rect), STATUS_OK);
            assert_eq!(
                rect.read_unaligned(),
                GpRect {
                    x: -2,
                    y: -1,
                    width: 7,
                    height: 8
                }
            );
            assert_eq!(GdipSetPathGradientCenterPoint(h, points), STATUS_OK);
            assert_eq!(GdipGetPathGradientCenterPointI(h, center.cast()), STATUS_OK);
            assert_eq!(
                center.cast::<GpPoint>().read_unaligned(),
                GpPoint { x: -2, y: -1 }
            );
            assert_eq!(
                GdipSetPathGradientCenterPoint(
                    h,
                    &GpPointF {
                        x: f32::NAN,
                        y: 0.0
                    }
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetPathGradientCenterPoint(h, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(
                GdipGetPathGradientCenterColor(h, &mut val),
                STATUS_INVALID_PARAMETER
            );
            let mut solid = null_mut();
            assert_eq!(GdipCreateSolidFill(0x12345678, &mut solid), STATUS_OK);
            assert_eq!(
                GdipSetPathGradientCenterColor(solid, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteBrush(solid), STATUS_OK);
        }
    }

    #[test]
    fn surround_capacity_compression_and_independent_clone() {
        unsafe {
            let _session = start();
            let h = square();
            let mut storage = [0u64; 4];
            let colors = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let count = colors.add(5).cast::<i32>();
            assert_eq!(GdipGetPathGradientSurroundColorCount(h, count), STATUS_OK);
            assert_eq!(count.read_unaligned(), 4);
            colors.add(4).write_unaligned(0xdeadbeef);
            assert_eq!(
                GdipGetPathGradientSurroundColorsWithCount(h, colors, count),
                STATUS_OK
            );
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(colors.add(3).read_unaligned(), 0xffffffff);
            assert_eq!(colors.add(4).read_unaligned(), 0xdeadbeef);
            colors.write_unaligned(0xffff0000);
            colors.add(1).write_unaligned(0xff0000ff);
            count.write_unaligned(2);
            assert_eq!(
                GdipGetPathGradientSurroundColorsWithCount(h, colors, count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipSetPathGradientSurroundColorsWithCount(h, colors, count),
                STATUS_OK
            );
            let mut copy = null_mut();
            assert_eq!(GdipCloneBrush(h, &mut copy), STATUS_OK);
            colors.write_unaligned(0xff0000ff);
            assert_eq!(
                GdipSetPathGradientSurroundColorsWithCount(h, colors, count),
                STATUS_OK
            );
            assert_eq!(count.read_unaligned(), 2);
            count.write_unaligned(4);
            assert_eq!(
                GdipGetPathGradientSurroundColorsWithCount(h, colors, count),
                STATUS_OK
            );
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            count.write_unaligned(5);
            assert_eq!(
                GdipSetPathGradientSurroundColorsWithCount(copy, colors, count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetPathGradientSurroundColorsWithCount(copy, colors, count),
                STATUS_OK
            );
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(colors.read_unaligned(), 0xffff0000);
            assert_eq!(colors.add(3).read_unaligned(), 0xff0000ff);
            assert_eq!(sample(copy, 8.0, 0.0), 0xff7f0080);
            assert_eq!(GdipDeleteBrush(copy), STATUS_OK);
        }
    }

    fn star(reverse: bool, repeat: bool, n: usize) -> Gradient {
        let mut path = PathData::new(0);
        for i in 0..n {
            let angle = i as f32 * std::f32::consts::TAU / n as f32;
            let radius = if i % 2 == 0 { 60.0 } else { 36.0 };
            path.entries.push(Vertex {
                point: GpPointF {
                    x: radius * angle.cos(),
                    y: if reverse { -radius } else { radius } * angle.sin(),
                },
                kind: if i == 0 { 0 } else { 1 },
            });
        }
        if repeat {
            path.entries.push(Vertex {
                point: path.entries[0].point,
                kind: 1,
            });
        }
        multicolor(path)
    }

    fn annulus(n: usize, fill: u32, reverse: bool) -> Gradient {
        let mut path = PathData::new(fill);
        for (k, radius) in [60., 32., 19.].into_iter().enumerate() {
            for i in 0..n {
                let angle = i as f32 * std::f32::consts::TAU / n as f32;
                let y = if reverse && k == 1 { -radius } else { radius };
                path.entries.push(Vertex {
                    point: GpPointF {
                        x: radius * angle.cos(),
                        y: y * angle.sin(),
                    },
                    kind: if i == 0 { 0 } else { 1 },
                });
            }
        }
        multicolor(path)
    }

    fn multicolor(path: PathData) -> Gradient {
        let mut g = Gradient::new(path, WRAP_CLAMP, 0xff738367).unwrap();
        g.surround = Arc::new(
            (0..g.point_count)
                .map(|i| 0xff000000 | (i as u32 * 0x104981 & 0xffffff))
                .collect(),
        );
        g.focus = GpPointF { x: 0.25, y: 0.7 };
        g
    }

    #[test]
    fn indexed_crossings_match_full_winding_for_holes_and_displaced_centers() {
        for (fill, reverse) in [(0, false), (1, false), (1, true)] {
            let mut indexed = annulus(64, fill, reverse);
            for center in [
                GpPointF::default(),
                GpPointF { x: -14., y: -3. },
                GpPointF { x: 19., y: 0. },
                GpPointF { x: 50., y: 6. },
                GpPointF { x: 80., y: 7. },
            ] {
                indexed.set_center(center);
                assert!(matches!(indexed.search, Search::Indexed(_)));
                let mut scan = indexed.clone();
                scan.search = Search::Scan;
                let compare = |x, y| {
                    assert_eq!(
                        indexed.sample(x, y),
                        scan.sample(x, y),
                        "at ({x},{y}) with center {center:?}, fill={fill}, reverse={reverse}",
                    );
                };
                for y in (-60..=60).step_by(5) {
                    for x in (-60..=60).step_by(5) {
                        compare(x as f32, y as f32);
                    }
                }
                for v in &indexed.outline.entries {
                    compare(v.point.x, v.point.y);
                }
                compare(center.x, center.y);
            }
        }
        // Limit the memory used by pathological overlapping segments.
        let mut path = PathData::new(0);
        for i in 0..256 {
            path.entries.push(Vertex {
                point: GpPointF {
                    x: if i & 1 == 0 { 25. } else { -25. },
                    y: 1.,
                },
                kind: if i == 0 { 0 } else { 1 },
            });
        }
        assert!(RayIndex::build(&path, GpPointF::default()).is_none());
    }

    #[test]
    fn angular_search_matches_winding_scan_for_stars_and_repeated_endpoints() {
        for reverse in [false, true] {
            for repeat in [false, true] {
                let mut fast = star(reverse, repeat, 32);
                for pt in [GpPointF::default(), GpPointF { x: 1.0, y: -2.0 }] {
                    fast.set_center(pt);
                    assert!(matches!(fast.search, Search::Ordered(_)));
                    let mut scan = fast.clone();
                    scan.search = Search::Scan;
                    let compare = |x, y| {
                        assert_eq!(
                            fast.sample(x, y),
                            scan.sample(x, y),
                            "({x},{y}), reverse={reverse}, repeat={repeat}"
                        )
                    };
                    for y in (-60..=60).step_by(3) {
                        for x in (-60..=60).step_by(3) {
                            compare(x as f32, y as f32);
                        }
                    }
                    compare(pt.x, pt.y);
                    for v in &fast.outline.entries {
                        compare(v.point.x, v.point.y);
                    }
                }
                fast.set_center(GpPointF { x: 100.0, y: 0.0 });
                assert!(!matches!(fast.search, Search::Ordered(_)));
            }
        }
        let mut doubled = star(false, false, 32);
        let path = Arc::make_mut(&mut doubled.outline);
        path.entries.extend_from_within(..);
        path.entries[32].kind = 1;
        doubled.set_center(GpPointF::default());
        assert!(!matches!(doubled.search, Search::Ordered(_)));
    }

    #[test]
    fn path_snapshot_preserves_controls_and_clips_holes() {
        unsafe {
            let _session = start();
            let (mut path, mut h) = (null_mut(), null_mut());
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(
                GdipCreatePathGradientFromPath(path, &mut h),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(GdipAddPathEllipseI(path, 0, 0, 100, 50), STATUS_OK);
            assert_eq!(GdipCreatePathGradientFromPath(path, &mut h), STATUS_OK);
            assert_eq!(GdipResetPath(path), STATUS_OK);
            let mut center = GpPointF::default();
            let mut count = 0;
            assert_eq!(GdipGetPathGradientCenterPoint(h, &mut center), STATUS_OK);
            assert!((center.x - 700.0 / 13.0).abs() < 0.001 && (center.y - 25.0).abs() < 0.001);
            assert_eq!(GdipGetPathGradientPointCount(h, &mut count), STATUS_OK);
            assert_eq!(count, 13);
            assert_eq!(
                access(h, |g| {
                    let original = g.components();
                    assert_eq!(original.path.entries.len(), 13);
                    assert_eq!(original.path.entries[1].kind & 7, 3);
                    assert!(g.outline.entries.iter().all(|v| v.kind & 7 != 3));
                    assert_eq!(original.center, center);
                    assert_eq!(original.color, 0xffffffff);
                    assert_eq!(original.surround, &[0xffffffff]);
                    assert_eq!((original.gamma, original.wrap), (0, WRAP_CLAMP));
                    assert_eq!(original.focus, GpPointF::default());
                    assert_eq!(original.transform, MATRIX_IDENTITY);
                    assert_eq!(original.blend.count(), 1);
                    STATUS_OK
                }),
                STATUS_OK
            );
            assert_eq!(sample(h, 50.0, 25.0), 0xffffffff);
            assert_eq!(sample(h, 1.0, 1.0), 0);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 0, 0, 16, 16), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 4, 4, 8, 8), STATUS_OK);
            assert_eq!(GdipCreatePathGradientFromPath(path, &mut h), STATUS_OK);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(sample(h, 8.0, 8.0), 0);
            assert_eq!(sample(h, 15.0, 8.0), 0xffffffff);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }

    #[test]
    fn blend_buffers_sigma_and_preset_sampling() {
        unsafe {
            let _session = start();
            let h = square();
            let mut factors = [-1.0; 3];
            let mut positions = [12345.0; 3];
            let mut colors = [0; 3];
            let mut count = 0;
            assert_eq!(
                GdipGetPathGradientBlend(h, factors.as_mut_ptr(), positions.as_mut_ptr(), 1),
                STATUS_OK
            );
            assert_eq!((factors[0], positions[0]), (1.0, 12345.0));
            assert_eq!(
                GdipGetPathGradientPresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 2),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(
                GdipGetPathGradientPresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), -1),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                gdip_set_path_gradient_linear_blend(h, 0.25, 0.75),
                STATUS_OK
            );
            assert_eq!(
                GdipGetPathGradientBlend(h, factors.as_mut_ptr(), positions.as_mut_ptr(), 2),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(
                GdipGetPathGradientBlend(h, factors.as_mut_ptr(), positions.as_mut_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(positions, [0.0, 0.25, 1.0]);
            assert_eq!(factors, [0.0, 0.75, 0.0]);
            assert_eq!(gdip_set_path_gradient_sigma_blend(h, 0.5, 1.0), STATUS_OK);
            assert_eq!(
                gdip_set_path_gradient_sigma_blend(h, 2.0, 1.0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetPathGradientBlendCount(h, &mut count), STATUS_OK);
            assert_eq!(count, 33);
            assert_eq!(
                GdipSetPathGradientBlend(h, [0.0, 1.0].as_ptr(), [0.0, 1.0].as_ptr(), 2),
                STATUS_OK
            );
            let preset = [0xffff0000, 0xff00ff00, 0xff0000ff];
            assert_eq!(
                GdipSetPathGradientPresetBlend(h, preset.as_ptr(), positions.as_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(
                GdipGetPathGradientPresetBlendCount(h, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 3);
            assert_eq!(
                GdipGetPathGradientPresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetPathGradientPresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(colors, preset);
            assert_eq!(sample(h, 14.0, 8.0), 0xff00ff00);
            assert_eq!(sample(h, 8.0, 8.0), 0xff0000ff);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }

    #[test]
    fn translated_brush_draws_into_argb_bitmap_and_rejects_singular_matrix() {
        unsafe {
            let _session = start();
            let h = square();
            let (mut image, mut graphics) = (null_mut(), null_mut());
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    24,
                    24,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut image
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(image, &mut graphics), STATUS_OK);
            assert_eq!(
                gdip_translate_path_gradient_transform(h, 2.0, 3.0, 1),
                STATUS_OK
            );
            assert_eq!(GdipFillRectangleI(graphics, h, 0, 0, 24, 24), STATUS_OK);
            assert_eq!(GdipSetPathGradientCenterColor(h, 0xffff0000), STATUS_OK);
            assert_eq!(
                gdip_scale_path_gradient_transform(h, 1.0, 0.0, 0),
                STATUS_OK
            );
            assert_eq!(
                GdipFillRectangleI(graphics, h, 0, 0, 24, 24),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            for (x, y, expected) in [
                (10, 11, 0xff000000),
                (6, 11, 0xff7f7f7f),
                (10, 3, 0xffffffff),
                (1, 11, 0),
                (20, 11, 0),
            ] {
                let mut argb = 0xdeadbeef;
                assert_eq!(GdipBitmapGetPixel(image, x, y, &mut argb), STATUS_OK);
                assert_eq!(argb, expected, "pixel ({x},{y})");
            }
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
        }
    }

    #[test]
    fn transforms_gamma_focus_and_tiles_affect_sampling() {
        unsafe {
            let _session = start();
            let h = square();
            assert_eq!(sample(h, 4.0, 8.0), 0xff7f7f7f);
            assert_eq!(GdipSetPathGradientGammaCorrection(h, 1), STATUS_OK);
            assert!((185..=190).contains(&(sample(h, 4.0, 8.0) & 255)));
            assert_eq!(GdipSetPathGradientGammaCorrection(h, 0), STATUS_OK);
            assert_eq!(gdip_set_path_gradient_focus_scales(h, 0.5, 0.25), STATUS_OK);
            let (mut fx, mut fy) = (0.0, 0.0);
            assert_eq!(
                GdipGetPathGradientFocusScales(h, &mut fx, &mut fy),
                STATUS_OK
            );
            assert_eq!((fx, fy), (0.5, 0.25));
            assert_eq!(sample(h, 4.0, 6.0), 0xff000000);
            assert_eq!(sample(h, 4.0, 4.0), 0xff555555);
            assert_eq!(sample(h, -4.0, 4.0), 0);
            assert_eq!(GdipSetPathGradientWrapMode(h, 1), STATUS_OK);
            assert_eq!(
                GdipSetPathGradientCenterPointI(h, &GpPoint { x: 4, y: 8 }),
                STATUS_OK
            );
            assert_eq!(sample(h, -4.0, 8.0), 0xff000000);
            assert_ne!(sample(h, -12.0, 8.0), 0xff000000);
            assert_eq!(GdipSetPathGradientWrapMode(h, 4), STATUS_OK);

            let mut m = null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            assert_eq!(
                gdip_scale_path_gradient_transform(h, 2.0, 3.0, 0),
                STATUS_OK
            );
            assert_eq!(
                gdip_translate_path_gradient_transform(h, 7.0, 11.0, 1),
                STATUS_OK
            );
            assert_eq!(
                gdip_rotate_path_gradient_transform(h, 30.0, 3),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                gdip_scale_path_gradient_transform(h, f32::NAN, 1.0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(sample(h, 15.0, 35.0), 0xff000000);
            assert_eq!(GdipGetPathGradientTransform(h, m), STATUS_OK);
            let mut elements = [0.0; 6];
            assert_eq!(GdipGetMatrixElements(m, elements.as_mut_ptr()), STATUS_OK);
            assert_eq!(elements, [2.0, 0.0, 0.0, 3.0, 7.0, 11.0]);
            assert_eq!(GdipResetPathGradientTransform(h), STATUS_OK);
            assert_eq!(GdipMultiplyPathGradientTransform(h, m, 0), STATUS_OK);
            assert_eq!(gdip_rotate_path_gradient_transform(h, 90.0, 1), STATUS_OK);
            assert_eq!(sample(h, -35.0, 15.0), 0xff000000);
            assert_eq!(GdipSetPathGradientTransform(h, m), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(sample(h, 15.0, 35.0), 0xff000000);
            assert_eq!(
                gdip_scale_path_gradient_transform(h, 1.0, 0.0, 0),
                STATUS_OK
            );
            assert_eq!(
                access(h, |g| {
                    assert!(!g.is_invertible());
                    STATUS_OK
                }),
                STATUS_OK
            );
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }
}
