//! GDI+ GraphicsPath::Outline. ABI from Wine 12.0-rc2
//! include/gdiplusflat.h and dlls/gdiplus/gdiplus.spec (Wine authors,
//! LGPL-2.1-or-later). Wine's graphicspath.c leaves this call unimplemented.
//! Resolve intersections in vector space with CoreGraphics after applying
//! the GDI+ transform and flatness.

use super::*;
use geometry::{PathData, Vertex};

type Handle = *mut c_void;
type Ref = *const c_void;

#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
struct Element {
    kind: i32,
    points: *const Point,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPathCreateMutable() -> Handle;
    fn CGPathMoveToPoint(path: Handle, transform: Ref, x: f64, y: f64);
    fn CGPathAddLineToPoint(path: Handle, transform: Ref, x: f64, y: f64);
    fn CGPathCloseSubpath(path: Handle);
    fn CGPathCreateCopyByNormalizing(path: Ref, even_odd: bool) -> Ref;
    fn CGPathApply(path: Ref, info: Handle, visit: unsafe extern "C" fn(Handle, Ref));
    fn CGPathRelease(path: Ref);
}

struct OwnedPath(Ref);

impl Drop for OwnedPath {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGPathRelease(self.0) };
        }
    }
}

struct Output {
    path: PathData,
    inverse_scale: f64,
    start: Option<usize>,
    status: GpStatus,
}

impl Output {
    fn close(&mut self) {
        let Some(start) = self.start.take() else {
            return;
        };
        let points = &mut self.path.entries;
        if points.len() > start + 1 && points[start].point == points[points.len() - 1].point {
            points.pop();
        }
        if points.len() - start < 3 {
            points.truncate(start);
        } else if let Some(last) = points.last_mut() {
            last.kind |= 0x80;
        }
    }

    fn add(&mut self, p: &Point, begin: bool) -> Result<(), GpStatus> {
        let point = GpPointF {
            x: (p.x * self.inverse_scale) as f32,
            y: (p.y * self.inverse_scale) as f32,
        };
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if begin {
            self.close();
        } else if self.start.is_none() {
            return Err(STATUS_GENERIC_ERROR);
        } else if self.path.entries.last().is_some_and(|v| v.point == point) {
            return Ok(());
        }
        self.path.reserve(1)?;
        if begin {
            self.start = Some(self.path.entries.len());
        }
        self.path.entries.push(Vertex {
            point,
            kind: u8::from(!begin),
        });
        Ok(())
    }
}

// CGPathApply is synchronous and its parameters refer to aligned host
// objects, never guest addresses. No curves can remain after flattening.
unsafe extern "C" fn visit(info: Handle, element: Ref) {
    let output = &mut *info.cast::<Output>();
    if output.status != STATUS_OK {
        return;
    }
    let e = &*element.cast::<Element>();
    match e.kind {
        0 | 1 if !e.points.is_null() => {
            if let Err(status) = output.add(&*e.points, e.kind == 0) {
                output.status = status;
            }
        }
        4 => output.close(),
        _ => output.status = STATUS_GENERIC_ERROR,
    }
}

fn collinear(a: GpPointF, b: GpPointF, c: GpPointF) -> bool {
    let (x, y) = (a.x as f64, a.y as f64);
    (b.x as f64 - x) * (c.y as f64 - y) == (b.y as f64 - y) * (c.x as f64 - x)
}

// Remove zero-length edges, retraced spikes and redundant subdivisions.
// These have zero signed area, but a degenerate edge at an intersection
// can confuse the system path normalizer.
fn simplify<'a>(src: &[Vertex], buf: &'a mut Vec<Vertex>) -> Result<&'a [Vertex], GpStatus> {
    buf.clear();
    buf.try_reserve(src.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    for v in src {
        while buf.len() >= 2
            && collinear(buf[buf.len() - 2].point, buf[buf.len() - 1].point, v.point)
        {
            buf.pop();
        }
        if !buf.last().is_some_and(|last| last.point == v.point) {
            buf.push(*v);
        }
    }
    let mut points = buf.as_slice();
    while points.len() >= 3 {
        let n = points.len();
        if collinear(points[n - 1].point, points[0].point, points[1].point) {
            points = &points[1..];
        } else if collinear(points[n - 2].point, points[n - 1].point, points[0].point) {
            points = &points[..n - 1];
        } else {
            break;
        }
    }
    Ok(points)
}

fn normalize<'a>(
    figures: impl Iterator<Item = &'a [Vertex]>,
    largest: f64,
    alternate: bool,
    output: &mut Output,
) -> Result<(), GpStatus> {
    // Normalize the coordinate range with an exact power of two. This
    // protects subpixel figures from CoreGraphics' small-edge tolerance.
    let scale = 2.0_f64.powi(14 - largest.log2().floor() as i32);
    output.inverse_scale = scale.recip();
    unsafe {
        let input = OwnedPath(CGPathCreateMutable().cast_const());
        if input.0.is_null() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mutable = input.0.cast_mut();
        let mut buf = Vec::new();
        for figure in figures {
            let figure = simplify(figure, &mut buf)?;
            if figure.len() < 3 {
                continue;
            }
            for (i, v) in figure.iter().enumerate() {
                let x = f64::from(v.point.x) * scale;
                let y = f64::from(v.point.y) * scale;
                if i == 0 {
                    CGPathMoveToPoint(mutable, std::ptr::null(), x, y);
                } else {
                    CGPathAddLineToPoint(mutable, std::ptr::null(), x, y);
                }
            }
            // GDI+ closes open figures when determining filled interiors.
            CGPathCloseSubpath(mutable);
        }
        let normalized = OwnedPath(CGPathCreateCopyByNormalizing(input.0, alternate));
        if normalized.0.is_null() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        CGPathApply(normalized.0, (output as *mut Output).cast(), visit);
    }
    if output.status != STATUS_OK {
        return Err(output.status);
    }
    output.close();
    Ok(())
}

#[derive(Clone, Copy)]
struct Bounds {
    low: [f32; 2],
    high: [f32; 2],
}

impl Bounds {
    const EMPTY: Self = Self {
        low: [f32::INFINITY; 2],
        high: [f32::NEG_INFINITY; 2],
    };

    fn include(&mut self, other: Self) {
        for i in 0..2 {
            self.low[i] = self.low[i].min(other.low[i]);
            self.high[i] = self.high[i].max(other.high[i]);
        }
    }

    fn points(points: &[Vertex]) -> Self {
        let mut bounds = Self::EMPTY;
        for v in points {
            let p = [v.point.x, v.point.y];
            bounds.include(Self { low: p, high: p });
        }
        bounds
    }

    fn radius(self) -> f64 {
        f64::from(
            (-self.low[0])
                .max(self.high[0])
                .max(-self.low[1])
                .max(self.high[1]),
        )
    }

    fn disjoint(self, other: Self) -> bool {
        (0..2).any(|i| self.high[i] < other.low[i] || other.high[i] < self.low[i])
    }
}

/// Resolve a flattened path into closed contours with no internal seams.
/// CoreGraphics normalizes repeated, opposing and intersecting edges using
/// the source fill rule. Its output has equivalent even-odd and winding fills.
pub(super) fn alternate_contours(path: &PathData) -> Result<PathData, GpStatus> {
    let mut largest = 0.0_f64;
    let mut smallest = f64::INFINITY;
    for vertex in &path.entries {
        let p = vertex.point;
        if !p.x.is_finite() || !p.y.is_finite() || !matches!(vertex.kind & 7, 0 | 1) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let radius = f64::from(p.x.abs().max(p.y.abs()));
        largest = largest.max(radius);
        if radius > 0.0 {
            smallest = smallest.min(radius);
        }
    }
    if largest == 0.0 || path.entries.len() < 3 {
        return Ok(PathData::new(0));
    }
    let mut output = Output {
        path: PathData::new(0),
        inverse_scale: 1.0,
        start: None,
        status: STATUS_OK,
    };
    // If the range exceeds a REAL's significand, a single normalization
    // can erase tiny components beside distant, unrelated geometry.
    const RANGE: f64 = (1u32 << f32::MANTISSA_DIGITS) as f64;
    let alternate = path.fill == 0;
    if smallest * RANGE >= largest {
        normalize(path.figures(), largest, alternate, &mut output)?;
    } else {
        let mut figures = Vec::new();
        let mut buf = Vec::new();
        for points in path.figures() {
            let simplified = simplify(points, &mut buf)?;
            if simplified.len() >= 3 {
                figures.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
                figures.push((points, Bounds::points(simplified)));
            }
        }
        drop(buf);
        // Sort by radius and store cumulative boxes. A split is valid only
        // across a strict gap, keeping all intersecting, nested or touching
        // figures in the same normalization, even across a big scale change.
        figures.sort_unstable_by(|a, b| a.1.radius().total_cmp(&b.1.radius()));
        let mut prefix = Bounds::EMPTY;
        for (_, bounds) in &mut figures {
            prefix.include(*bounds);
            *bounds = prefix;
        }
        let mut end = figures.len();
        while end != 0 {
            let largest = figures[end - 1].1.radius();
            let mut start = end;
            let mut group = Bounds::EMPTY;
            loop {
                start -= 1;
                group.include(Bounds::points(figures[start].0));
                if start == 0 {
                    break;
                }
                let rest = figures[start - 1].1;
                if rest.radius() * RANGE < largest && group.disjoint(rest) {
                    break;
                }
            }
            normalize(
                figures[start..end].iter().map(|f| f.0),
                largest,
                alternate,
                &mut output,
            )?;
            end = start;
        }
    }
    Ok(output.path)
}

pub(super) unsafe extern "win64" fn gdip_winding_mode_outline(
    h: Handle,
    matrix: Handle,
    flatness: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !flatness.is_finite() || flatness < 0.0 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut transform = MATRIX_IDENTITY;
    if !matrix.is_null() {
        let status = GdipGetMatrixElements(matrix, transform.as_mut_ptr());
        if status != STATUS_OK {
            return status;
        }
        if !transform.iter().all(|v| v.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let mut table = geometry::paths().lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = table.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if path
        .entries
        .iter()
        .any(|v| !v.point.x.is_finite() || !v.point.y.is_finite())
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Replace the original path only after both operations succeed. Keep
    // its fill setting for figures the caller adds later.
    let result = path
        .flattened(&transform, flatness)
        .and_then(|flat| alternate_contours(&flat));
    match result {
        Ok(mut outline) => {
            outline.fill = path.fill;
            *path = outline;
            STATUS_OK
        }
        Err(status) => status,
    }
}
crate::win64_bridge!(fn gdip_winding_mode_outline(Handle,Handle,f32)->GpStatus);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn polygon(path: &mut PathData, points: &[(f32, f32)]) {
        for (i, &(x, y)) in points.iter().enumerate() {
            path.entries.push(Vertex {
                kind: if i == 0 { 0 } else { 1 },
                point: GpPointF { x, y },
            });
        }
    }

    // An independent signed ray crossing check on each side of intersections.
    fn covered(path: &PathData, x: f64, y: f64) -> bool {
        let mut winding = 0i32;
        for figure in path.figures() {
            for (a, b) in figure.iter().zip(figure.iter().cycle().skip(1)) {
                let (ax, ay) = (a.point.x as f64, a.point.y as f64);
                let (bx, by) = (b.point.x as f64, b.point.y as f64);
                if (ay > y) != (by > y) && ax + (y - ay) * (bx - ax) / (by - ay) > x {
                    winding += if by > ay { 1 } else { -1 };
                }
            }
        }
        if path.fill == 0 {
            winding % 2 != 0
        } else {
            winding != 0
        }
    }

    fn check(path: &PathData) -> PathData {
        let result = alternate_contours(path).unwrap();
        assert_eq!(result.fill, 0);
        for figure in result.figures() {
            assert!(figure.len() >= 3);
            assert_eq!(figure[0].kind, 0);
            assert_eq!(figure.last().unwrap().kind, 0x81);
            assert!(figure[1..figure.len() - 1].iter().all(|v| v.kind == 1));
        }
        for row in -2..=17 {
            for column in -2..=17 {
                let (x, y) = (column as f64 + 0.275, row as f64 + 0.617);
                assert_eq!(covered(path, x, y), covered(&result, x, y), "({x}, {y})");
            }
        }
        result
    }

    #[test]
    fn winding_union_removes_seams_and_alternate_fill_excludes_overlaps() {
        let mut path = PathData::new(1);
        for x in [0.0, 5.0] {
            assert_eq!(
                path.add_rect(GpRectF {
                    x,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0
                }),
                STATUS_OK
            );
        }
        let outline = check(&path);
        assert_eq!(outline.figures().count(), 1);
        assert!(outline
            .entries
            .iter()
            .all(|v| v.point.y == 0.0 || v.point.y == 10.0));
        path.fill = 0;
        let outline = check(&path);
        assert_eq!(outline.figures().count(), 2);
        assert!(!covered(&outline, 7.0, 5.0));
    }

    #[test]
    fn reversed_edges_holes_and_crossings_produce_closed_area_boundaries() {
        let outer = [(0.0, 0.0), (12.0, 0.0), (12.0, 12.0), (0.0, 12.0)];
        let mut repeated = PathData::new(1);
        polygon(&mut repeated, &outer);
        polygon(&mut repeated, &outer);
        assert_eq!(check(&repeated).figures().count(), 1);
        repeated.fill = 0;
        assert!(check(&repeated).entries.is_empty());

        let mut reversed = PathData::new(1);
        polygon(&mut reversed, &outer);
        polygon(&mut reversed, &outer.into_iter().rev().collect::<Vec<_>>());
        assert!(check(&reversed).entries.is_empty());
        let mut ring = PathData::new(1);
        polygon(&mut ring, &outer);
        polygon(&mut ring, &[(2.0, 2.0), (2.0, 8.0), (8.0, 8.0), (8.0, 2.0)]);
        let outline = check(&ring);
        assert_eq!(outline.figures().count(), 2);
        assert!(!covered(&outline, 5.0, 5.0));

        let mut bow = PathData::new(1);
        polygon(
            &mut bow,
            &[(0.0, 0.0), (10.0, 10.0), (0.0, 10.0), (10.0, 0.0)],
        );
        let outline = check(&bow);
        assert!(outline
            .entries
            .iter()
            .any(|v| v.point.x == 5.0 && v.point.y == 5.0));
    }

    #[test]
    fn repeated_vertex_at_a_crossing_keeps_the_correct_fill() {
        let mut path = PathData::new(0);
        polygon(&mut path, &[(5.0, 9.0), (13.0, 7.0), (15.0, 15.0)]);
        polygon(
            &mut path,
            &[(14.0, 5.0), (14.0, 5.0), (3.0, 15.0), (5.0, 10.0)],
        );
        let outline = check(&path);
        assert!(covered(&outline, 7.275, 8.617));
        // Retracing a spike must not contribute to the filled area.
        let mut spike = PathData::new(0);
        polygon(&mut spike, &[(0.0, 1.0), (5.0, 7.0), (4.0, 2.0)]);
        polygon(
            &mut spike,
            &[(2.0, 1.0), (7.0, 0.0), (2.0, 1.0), (8.0, 14.0), (2.0, 6.0)],
        );
        check(&spike);
    }

    #[test]
    fn disjoint_scales_retain_each_group_and_its_fill_rule() {
        for fill in [0, 1] {
            let mut path = PathData::new(fill);
            for size in [1.0f32, 1.0e20, 1.0e-20] {
                for offset in [1.0, 1.5] {
                    let left = size * offset;
                    polygon(
                        &mut path,
                        &[
                            (left, size),
                            (left + size, size),
                            (left + size, 2.0 * size),
                            (left, 2.0 * size),
                        ],
                    );
                }
            }
            let outline = alternate_contours(&path).unwrap();
            for size in [1.0f64, 1.0e20, 1.0e-20] {
                assert!(covered(&outline, 1.25 * size, 1.5 * size));
                assert_eq!(covered(&outline, 1.75 * size, 1.5 * size), fill != 0);
                assert!(covered(&outline, 2.25 * size, 1.5 * size));
                assert!(!covered(&outline, 2.75 * size, 1.5 * size));
            }
        }
    }

    #[test]
    fn tiny_figures_survive_normalization_and_bad_inputs_fail() {
        let mut path = PathData::new(0);
        let side = 1.0e-24;
        polygon(
            &mut path,
            &[(0.0, 0.0), (side, 0.0), (side, side), (0.0, side)],
        );
        let result = alternate_contours(&path).unwrap();
        assert_eq!(result.entries.len(), 4);
        assert!(result
            .entries
            .iter()
            .any(|v| v.point.x == side && v.point.y == side));
        path.entries[2].point.y = f32::NAN;
        assert_eq!(
            alternate_contours(&path).err(),
            Some(STATUS_INVALID_PARAMETER)
        );
    }

    #[test]
    fn outline_uses_flatness_matrix_and_fp_slot_and_keeps_failed_path() {
        let entry = crate::bridge_entry!(gdip_winding_mode_outline);
        assert_eq!(
            crate::lookup("gdiplus.dll", "GdipWindingModeOutline"),
            Some(entry)
        );
        assert_eq!(crate::lookup_ordinal("gdiplus.dll", 605), Some(entry));
        unsafe {
            let mut token = 0;
            let input = [1u64, 0, 0];
            assert_eq!(
                GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
                STATUS_OK
            );
            let points = [
                GpPointF { x: 0.0, y: 0.0 },
                GpPointF { x: 0.0, y: 8.0 },
                GpPointF { x: 8.0, y: 8.0 },
                GpPointF { x: 8.0, y: 0.0 },
            ];
            let types = [0, 3, 3, 0x83];
            let (mut path, mut matrix) = (null_mut(), null_mut());
            assert_eq!(
                GdipCreatePath2(points.as_ptr(), types.as_ptr(), 4, 1, &mut path),
                STATUS_OK
            );
            assert_eq!(GdipCreateMatrix(&mut matrix), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(matrix, 100.0, -24.0, 0), STATUS_OK);
            assert_eq!(
                gdip_winding_mode_outline(path, matrix, f32::NAN),
                STATUS_INVALID_PARAMETER
            );
            let mut before = [0; 4];
            assert_eq!(GdipGetPathTypes(path, before.as_mut_ptr(), 4), STATUS_OK);
            assert_eq!(before, types);
            #[cfg(target_arch = "aarch64")]
            let status = gdip_winding_mode_outline::bridge(
                path as u64,
                matrix as u64,
                0xfeed_face,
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
                0,
                0,
                0,
                0.0,
                0.0,
                f64::from_bits(0.125f32.to_bits() as u64),
                0.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let status = gdip_winding_mode_outline(path, matrix, 0.125);
            assert_eq!(status, STATUS_OK);
            let mut count = 0;
            assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
            assert!(count > 4);
            let mut outline = vec![GpPointF::default(); count as usize];
            assert_eq!(
                GdipGetPathPoints(path, outline.as_mut_ptr(), count),
                STATUS_OK
            );
            assert!(outline
                .iter()
                .all(|p| (100.0..=108.0).contains(&p.x) && (-24.0..=-18.0).contains(&p.y)));
            assert!(outline.iter().any(|p| p.x == 104.0 && p.y == -18.0));
            let mut fill = 0;
            assert_eq!(GdipGetPathFillMode(path, &mut fill), STATUS_OK);
            assert_eq!(fill, 1);
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
            assert_eq!(
                gdip_winding_mode_outline(path, matrix, 0.25),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
