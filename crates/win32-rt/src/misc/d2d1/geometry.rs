//! Direct2D geometry representation, curve flattening, stroke expansion,
//! `ID2D1StrokeStyle/1`, `ID2D1GeometrySink`, all 6 `ID2D1Geometry` subclasses,
//! `ID2D1Layer`, `ID2D1DrawingStateBlock`, and `ID2D1Mesh`.

use super::abi::*;
use crate::com::{
    com_add_ref, com_call_add_ref, com_from_iface, com_release, qi_helper_bytes,
    register_vtable_once, write_null_out, ComObj, ComPtr,
};
use crate::types::*;
use std::f32::consts::PI;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

// ============================================================================
// Geometry Representation, Path Flattening, Stroke Expansion & Hit-Testing
// ============================================================================

#[derive(Clone, Debug)]
pub(super) struct SubPath {
    pub(super) points: Vec<(f32, f32)>,
    pub(super) closed: bool,
    pub(super) filled: bool,
}

#[derive(Clone)]
pub(super) struct FlattenedGeometry {
    pub(super) subpaths: Vec<SubPath>,
    pub(super) fill_mode: u32,
}

fn flatten_cubic(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    tol: f32,
    out: &mut Vec<(f32, f32)>,
) {
    // Estimate flatness via chord distance of control points.
    let dx = p3.0 - p0.0;
    let dy = p3.1 - p0.1;
    let d1 = ((p1.0 - p3.0) * dy - (p1.1 - p3.1) * dx).abs();
    let d2 = ((p2.0 - p3.0) * dy - (p2.1 - p3.1) * dx).abs();
    let len_sq = dx * dx + dy * dy;
    let flat_est = if len_sq > 1e-6 {
        (d1 + d2) / len_sq.sqrt()
    } else {
        (p1.0 - p0.0).hypot(p1.1 - p0.1) + (p2.0 - p0.0).hypot(p2.1 - p0.1)
    };
    let steps = ((flat_est / tol.max(0.1)).sqrt().ceil() as usize).clamp(4, 48);
    for i in 1..=steps {
        let t = (i as f32) / (steps as f32);
        let mt = 1.0 - t;
        let x = mt * mt * mt * p0.0
            + 3.0 * mt * mt * t * p1.0
            + 3.0 * mt * t * t * p2.0
            + t * t * t * p3.0;
        let y = mt * mt * mt * p0.1
            + 3.0 * mt * mt * t * p1.1
            + 3.0 * mt * t * t * p2.1
            + t * t * t * p3.1;
        out.push((x, y));
    }
}

fn flatten_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), tol: f32, out: &mut Vec<(f32, f32)>) {
    let steps = ((((p1.0 - 0.5 * (p0.0 + p2.0)).hypot(p1.1 - 0.5 * (p0.1 + p2.1))) / tol.max(0.1))
        .sqrt()
        .ceil() as usize)
        .clamp(4, 32);
    for i in 1..=steps {
        let t = (i as f32) / (steps as f32);
        let mt = 1.0 - t;
        out.push((
            mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0,
            mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1,
        ));
    }
}

/// Exact quadratic-to-cubic Bezier degree elevation.
// Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
fn quad_to_cubic(p0: D2D1_POINT_2F, q: &D2D1_QUADRATIC_BEZIER_SEGMENT) -> D2D1_BEZIER_SEGMENT {
    const TWO_THIRDS: f32 = 2.0 / 3.0;
    D2D1_BEZIER_SEGMENT {
        point1: D2D1_POINT_2F {
            x: p0.x + TWO_THIRDS * (q.point1.x - p0.x),
            y: p0.y + TWO_THIRDS * (q.point1.y - p0.y),
        },
        point2: D2D1_POINT_2F {
            x: q.point2.x + TWO_THIRDS * (q.point1.x - q.point2.x),
            y: q.point2.y + TWO_THIRDS * (q.point1.y - q.point2.y),
        },
        point3: q.point2,
    }
}

enum ArcConversion {
    Skip,
    Line(D2D1_POINT_2F),
    Cubics(Vec<D2D1_BEZIER_SEGMENT>),
}

/// Converts a Direct2D SVG-style arc segment into 1..=4 cubic Bezier segments (or a line / skip on
/// degenerate inputs), matching Wine 11.23 / WpfGfx `d2d_arc_to_bezier`.
// Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
fn arc_to_beziers(
    start_point: D2D1_POINT_2F,
    arc: &D2D1_ARC_SEGMENT,
    transform: Option<&D2D1_MATRIX_3X2_F>,
) -> ArcConversion {
    const FUZZ: f32 = 1.0e-6;
    const FUZZ2: f32 = FUZZ * FUZZ;

    let mut rx = arc.size.width;
    let mut ry = arc.size.height;
    let large_arc = arc.arcSize == D2D1_ARC_SIZE_LARGE;
    let sweep_up = arc.sweepDirection == D2D1_SWEEP_DIRECTION_CLOCKWISE;

    let mut x = 0.5 * (arc.point.x - start_point.x);
    let mut y = 0.5 * (arc.point.y - start_point.y);
    let mut half_chord2 = x * x + y * y;
    if half_chord2 < FUZZ2 {
        return ArcConversion::Skip;
    }

    let check_radius = |r: &mut f32| -> bool {
        let ok = !((*r) * (*r) <= half_chord2 * FUZZ2);
        if ok && *r < 0.0 {
            *r = -*r;
        }
        ok
    };
    if !check_radius(&mut rx) || !check_radius(&mut ry) {
        let end = if let Some(m) = transform {
            let (tx, ty) = m.transform_point(arc.point.x, arc.point.y);
            D2D1_POINT_2F { x: tx, y: ty }
        } else {
            arc.point
        };
        return ArcConversion::Line(end);
    }

    let (r_cos, r_sin) = if arc.rotationAngle.abs() < FUZZ {
        (1.0f32, 0.0f32)
    } else {
        let rot = -arc.rotationAngle.to_radians();
        let (s, c) = rot.sin_cos();
        let tmp = x * c - y * s;
        y = x * s + y * c;
        x = tmp;
        (c, s)
    };

    x /= rx;
    y /= ry;
    half_chord2 = x * x + y * y;

    let (cx, cy, zero_center) = if half_chord2 > 1.0 {
        let s = half_chord2.sqrt();
        rx *= s;
        ry *= s;
        x /= s;
        y /= s;
        (0.0f32, 0.0f32, true)
    } else {
        let tmp = ((1.0 - half_chord2) / half_chord2).sqrt();
        if large_arc != sweep_up {
            (-tmp * y, tmp * x, false)
        } else {
            (tmp * y, -tmp * x, false)
        }
    };

    let mut pt_start = (-x - cx, -y - cy);
    let pt_end = (x - cx, y - cy);

    let m = D2D1_MATRIX_3X2_F {
        m11: r_cos * rx,
        m12: -r_sin * rx,
        m21: r_sin * ry,
        m22: r_cos * ry,
        dx: 0.5 * (arc.point.x + start_point.x) + if zero_center { 0.0 } else { r_cos * rx * cx + r_sin * ry * cy },
        dy: 0.5 * (arc.point.y + start_point.y) + if zero_center { 0.0 } else { -r_sin * rx * cx + r_cos * ry * cy },
    };

    let mut cos_angle = pt_start.0 * pt_end.0 + pt_start.1 * pt_end.1;
    let mut sin_angle = pt_start.0 * pt_end.1 - pt_start.1 * pt_end.0;
    let pieces: usize = if cos_angle >= 0.0 {
        if !large_arc { 1 } else { 4 }
    } else if large_arc {
        3
    } else {
        2
    };
    if pieces > 1 {
        let mut angle = sin_angle.atan2(cos_angle);
        if sweep_up {
            if angle < 0.0 {
                angle += 2.0 * PI;
            }
        } else if angle > 0.0 {
            angle -= 2.0 * PI;
        }
        angle /= pieces as f32;
        cos_angle = angle.cos();
        sin_angle = angle.sin();
    }

    let bez_dist = {
        let ra = 0.5 * (1.0 + cos_angle);
        if ra < 0.0 {
            0.0
        } else {
            let denom2 = 1.0 - ra;
            if denom2 <= 0.0 {
                0.0
            } else {
                let denom = denom2.sqrt();
                let numer = (4.0 / 3.0) * (1.0 - ra.sqrt());
                let d = if numer <= denom * FUZZ { 0.0 } else { numer / denom };
                if sweep_up { d } else { -d }
            }
        }
    };

    let mut vec1 = (-bez_dist * pt_start.1, bez_dist * pt_start.0);
    let mut out = Vec::with_capacity(pieces);
    let xform_pt = |px: f32, py: f32| -> D2D1_POINT_2F {
        let (mx, my) = m.transform_point(px, py);
        if let Some(t) = transform {
            let (tx, ty) = t.transform_point(mx, my);
            D2D1_POINT_2F { x: tx, y: ty }
        } else {
            D2D1_POINT_2F { x: mx, y: my }
        }
    };

    for _ in 1..pieces {
        let piece_end = (
            pt_start.0 * cos_angle - pt_start.1 * sin_angle,
            pt_start.0 * sin_angle + pt_start.1 * cos_angle,
        );
        let vec2 = (-bez_dist * piece_end.1, bez_dist * piece_end.0);
        out.push(D2D1_BEZIER_SEGMENT {
            point1: xform_pt(pt_start.0 + vec1.0, pt_start.1 + vec1.1),
            point2: xform_pt(piece_end.0 - vec2.0, piece_end.1 - vec2.1),
            point3: xform_pt(piece_end.0, piece_end.1),
        });
        pt_start = piece_end;
        vec1 = vec2;
    }

    let vec2 = (-bez_dist * pt_end.1, bez_dist * pt_end.0);
    let final_end = if let Some(t) = transform {
        let (tx, ty) = t.transform_point(arc.point.x, arc.point.y);
        D2D1_POINT_2F { x: tx, y: ty }
    } else {
        arc.point
    };
    out.push(D2D1_BEZIER_SEGMENT {
        point1: xform_pt(pt_start.0 + vec1.0, pt_start.1 + vec1.1),
        point2: xform_pt(pt_end.0 - vec2.0, pt_end.1 - vec2.1),
        point3: final_end,
    });

    ArcConversion::Cubics(out)
}

/// Converts an ellipse into 4 exact tangent-matched cubic Bezier segments.
// Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
fn ellipse_to_cubic_segments(el: &D2D1_ELLIPSE) -> (D2D1_POINT_2F, [D2D1_BEZIER_SEGMENT; 4]) {
    let kappa = 4.0 * (std::f32::consts::SQRT_2 - 1.0) / 3.0;
    let rx = el.radiusX.abs();
    let ry = el.radiusY.abs();
    let cx = el.point.x;
    let cy = el.point.y;
    let pt = |ux: f32, uy: f32| D2D1_POINT_2F { x: cx + ux * rx, y: cy + uy * ry };
    let start = pt(-1.0, 0.0);
    let segs = [
        D2D1_BEZIER_SEGMENT { point1: pt(-1.0, -kappa), point2: pt(-kappa, -1.0), point3: pt(0.0, -1.0) },
        D2D1_BEZIER_SEGMENT { point1: pt(kappa, -1.0), point2: pt(1.0, -kappa), point3: pt(1.0, 0.0) },
        D2D1_BEZIER_SEGMENT { point1: pt(1.0, kappa), point2: pt(kappa, 1.0), point3: pt(0.0, 1.0) },
        D2D1_BEZIER_SEGMENT { point1: pt(-kappa, 1.0), point2: pt(-1.0, kappa), point3: start },
    ];
    (start, segs)
}

#[derive(Clone)]
enum CubicSeg {
    Line(D2D1_POINT_2F),
    Cubic(D2D1_BEZIER_SEGMENT),
}

#[derive(Clone)]
struct CubicFigure {
    start: D2D1_POINT_2F,
    filled: bool,
    closed: bool,
    segments: Vec<CubicSeg>,
}

/// Converts a rounded rectangle into 4 cubic corner arcs + 4 straight edge segments.
// Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
fn rounded_rect_to_cubic_figure(rr: &D2D1_ROUNDED_RECT) -> CubicFigure {
    let l = rr.rect.left.min(rr.rect.right);
    let r = rr.rect.left.max(rr.rect.right);
    let t = rr.rect.top.min(rr.rect.bottom);
    let b = rr.rect.top.max(rr.rect.bottom);
    let rx = rr.radiusX.abs().min((r - l) * 0.5);
    let ry = rr.radiusY.abs().min((b - t) * 0.5);
    if rx < 1e-5 || ry < 1e-5 {
        return CubicFigure {
            start: D2D1_POINT_2F { x: l, y: t },
            filled: true,
            closed: true,
            segments: vec![
                CubicSeg::Line(D2D1_POINT_2F { x: r, y: t }),
                CubicSeg::Line(D2D1_POINT_2F { x: r, y: b }),
                CubicSeg::Line(D2D1_POINT_2F { x: l, y: b }),
            ],
        };
    }
    let unit = D2D1_ELLIPSE { point: D2D1_POINT_2F { x: 0.0, y: 0.0 }, radiusX: rx, radiusY: ry };
    let (s0, mut segs) = ellipse_to_cubic_segments(&unit);
    let shift_seg = |seg: &mut D2D1_BEZIER_SEGMENT, dx: f32, dy: f32| {
        seg.point1.x += dx; seg.point1.y += dy;
        seg.point2.x += dx; seg.point2.y += dy;
        seg.point3.x += dx; seg.point3.y += dy;
    };
    let start = D2D1_POINT_2F { x: s0.x + l + rx, y: s0.y + t + ry };
    shift_seg(&mut segs[0], l + rx, t + ry);
    shift_seg(&mut segs[1], r - rx, t + ry);
    shift_seg(&mut segs[2], r - rx, b - ry);
    shift_seg(&mut segs[3], l + rx, b - ry);
    CubicFigure {
        start,
        filled: true,
        closed: true,
        segments: vec![
            CubicSeg::Cubic(segs[0]),
            CubicSeg::Line(D2D1_POINT_2F { x: r - rx, y: t }),
            CubicSeg::Cubic(segs[1]),
            CubicSeg::Line(D2D1_POINT_2F { x: r, y: b - ry }),
            CubicSeg::Cubic(segs[2]),
            CubicSeg::Line(D2D1_POINT_2F { x: l + rx, y: b }),
            CubicSeg::Cubic(segs[3]),
        ],
    }
}

fn transform_cubic_figures(figs: &mut [CubicFigure], m: &D2D1_MATRIX_3X2_F) {
    let tx = |p: &mut D2D1_POINT_2F| {
        let (x, y) = m.transform_point(p.x, p.y);
        p.x = x;
        p.y = y;
    };
    for fig in figs {
        tx(&mut fig.start);
        for seg in &mut fig.segments {
            match seg {
                CubicSeg::Line(p) => tx(p),
                CubicSeg::Cubic(b) => {
                    tx(&mut b.point1);
                    tx(&mut b.point2);
                    tx(&mut b.point3);
                }
            }
        }
    }
}

/// Evaluates a 1D cubic Bezier and expands `[min_v, max_v]` using exact analytic derivative roots.
fn expand_cubic_1d(p0: f32, p1: f32, p2: f32, p3: f32, min_v: &mut f32, max_v: &mut f32) {
    let mut include = |v: f32| {
        if v < *min_v { *min_v = v; }
        if v > *max_v { *max_v = v; }
    };
    include(p0);
    include(p3);
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let eval = |t: f32| -> f32 {
        let mt = 1.0 - t;
        mt * mt * mt * p0 + 3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t * p3
    };
    if a.abs() < 1e-7 {
        if b.abs() > 1e-7 {
            let t = -c / b;
            if t > 0.0 && t < 1.0 {
                include(eval(t));
            }
        }
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let sd = disc.sqrt();
            for t in [(-b - sd) / (2.0 * a), (-b + sd) / (2.0 * a)] {
                if t > 0.0 && t < 1.0 {
                    include(eval(t));
                }
            }
        }
    }
}

fn cubic_figures_bounds(figs: &[CubicFigure]) -> D2D1_RECT_F {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let expand_pt = |p: D2D1_POINT_2F, min_x: &mut f32, min_y: &mut f32, max_x: &mut f32, max_y: &mut f32| {
        if p.x < *min_x { *min_x = p.x; }
        if p.y < *min_y { *min_y = p.y; }
        if p.x > *max_x { *max_x = p.x; }
        if p.y > *max_y { *max_y = p.y; }
    };
    for fig in figs {
        let mut cur = fig.start;
        expand_pt(cur, &mut min_x, &mut min_y, &mut max_x, &mut max_y);
        for seg in &fig.segments {
            match seg {
                CubicSeg::Line(p) => {
                    expand_pt(*p, &mut min_x, &mut min_y, &mut max_x, &mut max_y);
                    cur = *p;
                }
                CubicSeg::Cubic(b) => {
                    expand_cubic_1d(cur.x, b.point1.x, b.point2.x, b.point3.x, &mut min_x, &mut max_x);
                    expand_cubic_1d(cur.y, b.point1.y, b.point2.y, b.point3.y, &mut min_y, &mut max_y);
                    cur = b.point3;
                }
            }
        }
    }
    if !min_x.is_finite() {
        D2D1_RECT_F { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }
    } else {
        D2D1_RECT_F { left: min_x, top: min_y, right: max_x, bottom: max_y }
    }
}

fn flatten_arc(p0: (f32, f32), arc: &D2D1_ARC_SEGMENT, tol: f32, out: &mut Vec<(f32, f32)>) {
    match arc_to_beziers(D2D1_POINT_2F { x: p0.0, y: p0.1 }, arc, None) {
        ArcConversion::Skip => {}
        ArcConversion::Line(p) => out.push((p.x, p.y)),
        ArcConversion::Cubics(cubics) => {
            let mut cur = p0;
            for b in cubics {
                flatten_cubic(
                    cur,
                    (b.point1.x, b.point1.y),
                    (b.point2.x, b.point2.y),
                    (b.point3.x, b.point3.y),
                    tol,
                    out,
                );
                cur = (b.point3.x, b.point3.y);
            }
        }
    }
}

pub(super) fn rect_subpath(r: D2D1_RECT_F) -> SubPath {
    let l = r.left.min(r.right);
    let rr = r.left.max(r.right);
    let t = r.top.min(r.bottom);
    let b = r.top.max(r.bottom);
    SubPath { points: vec![(l, t), (rr, t), (rr, b), (l, b)], closed: true, filled: true }
}

pub(super) fn rounded_rect_subpath(rr: D2D1_ROUNDED_RECT) -> SubPath {
    let l = rr.rect.left.min(rr.rect.right);
    let r = rr.rect.left.max(rr.rect.right);
    let t = rr.rect.top.min(rr.rect.bottom);
    let b = rr.rect.top.max(rr.rect.bottom);
    let rx = rr.radiusX.abs().min((r - l) * 0.5);
    let ry = rr.radiusY.abs().min((b - t) * 0.5);
    if rx < 1e-4 || ry < 1e-4 {
        return rect_subpath(rr.rect);
    }
    let segs = 8usize;
    let mut pts = Vec::with_capacity(segs * 4 + 4);
    let corners = [
        (r - rx, t + ry, -PI * 0.5, 0.0),
        (r - rx, b - ry, 0.0, PI * 0.5),
        (l + rx, b - ry, PI * 0.5, PI),
        (l + rx, t + ry, PI, PI * 1.5),
    ];
    for &(cx, cy, a0, a1) in &corners {
        for i in 0..=segs {
            let a = a0 + (a1 - a0) * (i as f32) / (segs as f32);
            let (s, c) = a.sin_cos();
            pts.push((cx + rx * c, cy + ry * s));
        }
    }
    SubPath { points: pts, closed: true, filled: true }
}

pub(super) fn ellipse_subpath(el: D2D1_ELLIPSE) -> SubPath {
    let rx = el.radiusX.abs();
    let ry = el.radiusY.abs();
    let segs = ((rx.max(ry) * 1.5).ceil() as usize).clamp(24, 128);
    let mut pts = Vec::with_capacity(segs);
    for i in 0..segs {
        let a = 2.0 * PI * (i as f32) / (segs as f32);
        let (s, c) = a.sin_cos();
        pts.push((el.point.x + rx * c, el.point.y + ry * s));
    }
    SubPath { points: pts, closed: true, filled: true }
}

pub(super) fn transform_subpaths(subpaths: &[SubPath], m: &D2D1_MATRIX_3X2_F) -> Vec<SubPath> {
    subpaths
        .iter()
        .map(|sp| SubPath {
            points: sp.points.iter().map(|&(x, y)| m.transform_point(x, y)).collect(),
            closed: sp.closed,
            filled: sp.filled,
        })
        .collect()
}

fn apply_dashes(subpaths: &[SubPath], stroke_width: f32, style: Option<&StrokeStyleData>) -> Vec<SubPath> {
    let Some(st) = style else {
        return subpaths.to_vec();
    };
    let pattern: Vec<f32> = match st.props.dashStyle {
        D2D1_DASH_STYLE_SOLID => return subpaths.to_vec(),
        D2D1_DASH_STYLE_DASH => vec![2.0, 2.0],
        D2D1_DASH_STYLE_DOT => vec![0.1, 2.0],
        D2D1_DASH_STYLE_DASH_DOT => vec![2.0, 2.0, 0.1, 2.0],
        D2D1_DASH_STYLE_DASH_DOT_DOT => vec![2.0, 2.0, 0.1, 2.0, 0.1, 2.0],
        D2D1_DASH_STYLE_CUSTOM => {
            if st.dashes.is_empty() {
                return subpaths.to_vec();
            }
            if st.dashes.len() % 2 == 1 {
                let mut d = st.dashes.clone();
                d.extend_from_slice(&st.dashes);
                d
            } else {
                st.dashes.clone()
            }
        }
        _ => return subpaths.to_vec(),
    };
    let scaled: Vec<f32> = pattern.iter().map(|&v| (v * stroke_width).max(0.5)).collect();
    let total_pat: f32 = scaled.iter().sum();
    if total_pat <= 1e-4 {
        return subpaths.to_vec();
    }

    let mut out = Vec::new();
    for sp in subpaths {
        if sp.points.len() < 2 {
            continue;
        }
        let mut pts = sp.points.clone();
        if sp.closed {
            pts.push(pts[0]);
        }
        let mut pat_idx = 0usize;
        let mut pat_rem = scaled[0];
        let mut off = (st.props.dashOffset * stroke_width).rem_euclid(total_pat);
        while off >= pat_rem {
            off -= pat_rem;
            pat_idx = (pat_idx + 1) % scaled.len();
            pat_rem = scaled[pat_idx];
        }
        pat_rem -= off;

        let mut cur_dash: Option<Vec<(f32, f32)>> = if pat_idx % 2 == 0 {
            Some(vec![pts[0]])
        } else {
            None
        };

        for seg in pts.windows(2) {
            let (mut x0, mut y0) = seg[0];
            let (x1, y1) = seg[1];
            let mut seg_rem = (x1 - x0).hypot(y1 - y0);
            if seg_rem < 1e-5 {
                continue;
            }
            let ux = (x1 - x0) / seg_rem;
            let uy = (y1 - y0) / seg_rem;
            while seg_rem > 1e-5 {
                let step = seg_rem.min(pat_rem);
                x0 += ux * step;
                y0 += uy * step;
                seg_rem -= step;
                pat_rem -= step;
                if let Some(ref mut d) = cur_dash {
                    d.push((x0, y0));
                }
                if pat_rem <= 1e-5 {
                    if let Some(d) = cur_dash.take() {
                        if d.len() >= 2 {
                            out.push(SubPath { points: d, closed: false, filled: true });
                        }
                    }
                    pat_idx = (pat_idx + 1) % scaled.len();
                    pat_rem = scaled[pat_idx];
                    if pat_idx % 2 == 0 {
                        cur_dash = Some(vec![(x0, y0)]);
                    }
                }
            }
        }
        if let Some(d) = cur_dash.take() {
            if d.len() >= 2 {
                out.push(SubPath { points: d, closed: false, filled: true });
            }
        }
    }
    out
}

pub(super) fn expand_strokes(
    subpaths: &[SubPath],
    stroke_width: f32,
    style: Option<&StrokeStyleData>,
) -> Vec<SubPath> {
    if stroke_width <= 0.0 || !stroke_width.is_finite() {
        return Vec::new();
    }
    let dashed = apply_dashes(subpaths, stroke_width, style);
    let half = stroke_width * 0.5;
    let start_cap = style.map_or(D2D1_CAP_STYLE_FLAT, |s| s.props.startCap);
    let end_cap = style.map_or(D2D1_CAP_STYLE_FLAT, |s| s.props.endCap);
    let line_join = style.map_or(D2D1_LINE_JOIN_MITER, |s| s.props.lineJoin);

    let mut polys: Vec<SubPath> = Vec::new();

    let push_round_disk = |polys: &mut Vec<SubPath>, cx: f32, cy: f32, r: f32| {
        let segs = 12usize;
        let mut pts = Vec::with_capacity(segs);
        for i in 0..segs {
            let a = 2.0 * PI * (i as f32) / (segs as f32);
            let (s, c) = a.sin_cos();
            pts.push((cx + r * c, cy + r * s));
        }
        polys.push(SubPath { points: pts, closed: true, filled: true });
    };

    for sp in &dashed {
        let n = sp.points.len();
        if n < 2 {
            continue;
        }
        let seg_count = if sp.closed { n } else { n - 1 };
        for i in 0..seg_count {
            let p0 = sp.points[i];
            let p1 = sp.points[(i + 1) % n];
            let dx = p1.0 - p0.0;
            let dy = p1.1 - p0.1;
            let len = dx.hypot(dy);
            if len < 1e-5 {
                continue;
            }
            let tx = dx / len;
            let ty = dy / len;
            let nx = -ty * half;
            let ny = tx * half;

            let mut s0 = p0;
            let mut s1 = p1;
            if !sp.closed && i == 0 && start_cap == D2D1_CAP_STYLE_SQUARE {
                s0 = (p0.0 - tx * half, p0.1 - ty * half);
            }
            if !sp.closed && i + 1 == seg_count && end_cap == D2D1_CAP_STYLE_SQUARE {
                s1 = (p1.0 + tx * half, p1.1 + ty * half);
            }
            polys.push(SubPath {
                points: vec![
                    (s0.0 + nx, s0.1 + ny),
                    (s1.0 + nx, s1.1 + ny),
                    (s1.0 - nx, s1.1 - ny),
                    (s0.0 - nx, s0.1 - ny),
                ],
                closed: true,
                filled: true,
            });

            if !sp.closed && i == 0 {
                if start_cap == D2D1_CAP_STYLE_ROUND {
                    push_round_disk(&mut polys, p0.0, p0.1, half);
                } else if start_cap == D2D1_CAP_STYLE_TRIANGLE {
                    polys.push(SubPath {
                        points: vec![
                            (p0.0 + nx, p0.1 + ny),
                            (p0.0 - tx * half, p0.1 - ty * half),
                            (p0.0 - nx, p0.1 - ny),
                        ],
                        closed: true,
                        filled: true,
                    });
                }
            }
            if !sp.closed && i + 1 == seg_count {
                if end_cap == D2D1_CAP_STYLE_ROUND {
                    push_round_disk(&mut polys, p1.0, p1.1, half);
                } else if end_cap == D2D1_CAP_STYLE_TRIANGLE {
                    polys.push(SubPath {
                        points: vec![
                            (p1.0 + nx, p1.1 + ny),
                            (p1.0 + tx * half, p1.1 + ty * half),
                            (p1.0 - nx, p1.1 - ny),
                        ],
                        closed: true,
                        filled: true,
                    });
                }
            }
            // Join at vertex p1 for interior/closed corners
            if sp.closed || i + 1 < seg_count {
                if line_join == D2D1_LINE_JOIN_ROUND
                    || line_join == D2D1_LINE_JOIN_MITER
                    || line_join == D2D1_LINE_JOIN_BEVEL
                {
                    push_round_disk(&mut polys, p1.0, p1.1, half);
                }
            }
        }
    }
    polys
}

pub(super) fn subpaths_bounds(subpaths: &[SubPath]) -> D2D1_RECT_F {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for sp in subpaths {
        for &(x, y) in &sp.points {
            if x < min_x { min_x = x; }
            if y < min_y { min_y = y; }
            if x > max_x { max_x = x; }
            if y > max_y { max_y = y; }
        }
    }
    if !min_x.is_finite() {
        D2D1_RECT_F { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }
    } else {
        D2D1_RECT_F { left: min_x, top: min_y, right: max_x, bottom: max_y }
    }
}

pub(super) fn point_in_subpaths(x: f32, y: f32, subpaths: &[SubPath], fill_mode: u32) -> bool {
    let mut winding = 0i32;
    for sp in subpaths {
        if !sp.filled || sp.points.len() < 3 {
            continue;
        }
        let n = sp.points.len();
        for i in 0..n {
            let (x0, y0) = sp.points[i];
            let (x1, y1) = sp.points[(i + 1) % n];
            if (y0 <= y && y1 > y) || (y1 <= y && y0 > y) {
                let t = (y - y0) / (y1 - y0);
                let ix = x0 + t * (x1 - x0);
                if ix > x {
                    winding += if y1 > y0 { 1 } else { -1 };
                }
            }
        }
    }
    if fill_mode == D2D1_FILL_MODE_WINDING {
        winding != 0
    } else {
        (winding & 1) != 0
    }
}

// ============================================================================
// Internal COM Object Payloads & Downcasters
// ============================================================================

#[derive(Clone)]
pub(super) struct StrokeStyleData {
    pub(super) props: D2D1_STROKE_STYLE_PROPERTIES,
    pub(super) transform_type: u32,
    pub(super) dashes: Vec<f32>,
}

pub(super) struct StrokeStyleInner {
    pub(super) factory: ComPtr,
    pub(super) data: StrokeStyleData,
}

#[derive(Clone)]
enum PathSegment {
    Line(D2D1_POINT_2F),
    Cubic(D2D1_BEZIER_SEGMENT),
    Quad(D2D1_QUADRATIC_BEZIER_SEGMENT),
    Arc(D2D1_ARC_SEGMENT),
}

#[derive(Clone)]
struct PathFigure {
    start: D2D1_POINT_2F,
    filled: bool,
    closed: bool,
    segments: Vec<PathSegment>,
}

#[derive(Clone, Default)]
pub(super) struct PathData {
    fill_mode: u32,
    figures: Vec<PathFigure>,
}

impl PathData {
    fn flatten(&self, tol: f32) -> FlattenedGeometry {
        let mut subpaths = Vec::with_capacity(self.figures.len());
        for fig in &self.figures {
            let mut pts = vec![(fig.start.x, fig.start.y)];
            let mut cur = (fig.start.x, fig.start.y);
            for seg in &fig.segments {
                match seg {
                    PathSegment::Line(p) => {
                        pts.push((p.x, p.y));
                        cur = (p.x, p.y);
                    }
                    PathSegment::Cubic(b) => {
                        flatten_cubic(
                            cur,
                            (b.point1.x, b.point1.y),
                            (b.point2.x, b.point2.y),
                            (b.point3.x, b.point3.y),
                            tol,
                            &mut pts,
                        );
                        cur = (b.point3.x, b.point3.y);
                    }
                    PathSegment::Quad(q) => {
                        flatten_quad(cur, (q.point1.x, q.point1.y), (q.point2.x, q.point2.y), tol, &mut pts);
                        cur = (q.point2.x, q.point2.y);
                    }
                    PathSegment::Arc(a) => {
                        flatten_arc(cur, a, tol, &mut pts);
                        cur = (a.point.x, a.point.y);
                    }
                }
            }
            subpaths.push(SubPath { points: pts, closed: fig.closed, filled: fig.filled });
        }
        FlattenedGeometry { subpaths, fill_mode: self.fill_mode }
    }
}

pub(super) enum GeometryKind {
    Rect(D2D1_RECT_F),
    RoundedRect(D2D1_ROUNDED_RECT),
    Ellipse(D2D1_ELLIPSE),
    Path(Arc<Mutex<PathData>>),
    Group {
        fill_mode: u32,
        children: Vec<ComPtr>,
    },
    Transformed {
        source: ComPtr,
        transform: D2D1_MATRIX_3X2_F,
    },
}

pub(super) struct GeometryInner {
    pub(super) factory: ComPtr,
    pub(super) kind: GeometryKind,
}

impl GeometryInner {
    pub(super) unsafe fn flatten(&self, extra_transform: Option<&D2D1_MATRIX_3X2_F>, tol: f32) -> FlattenedGeometry {
        let mut fg = match &self.kind {
            GeometryKind::Rect(r) => FlattenedGeometry {
                subpaths: vec![rect_subpath(*r)],
                fill_mode: D2D1_FILL_MODE_ALTERNATE,
            },
            GeometryKind::RoundedRect(rr) => FlattenedGeometry {
                subpaths: vec![rounded_rect_subpath(*rr)],
                fill_mode: D2D1_FILL_MODE_ALTERNATE,
            },
            GeometryKind::Ellipse(el) => FlattenedGeometry {
                subpaths: vec![ellipse_subpath(*el)],
                fill_mode: D2D1_FILL_MODE_ALTERNATE,
            },
            GeometryKind::Path(pd) => pd.lock().unwrap().flatten(tol),
            GeometryKind::Group { fill_mode, children } => {
                let mut all = Vec::new();
                for c in children {
                    if let Some(g) = geometry_from_ptr(c.as_ptr()) {
                        let sub = g.flatten(None, tol);
                        all.extend(sub.subpaths);
                    }
                }
                FlattenedGeometry { subpaths: all, fill_mode: *fill_mode }
            }
            GeometryKind::Transformed { source, transform } => {
                if let Some(g) = geometry_from_ptr(source.as_ptr()) {
                    g.flatten(Some(transform), tol)
                } else {
                    FlattenedGeometry { subpaths: Vec::new(), fill_mode: D2D1_FILL_MODE_ALTERNATE }
                }
            }
        };
        if let Some(m) = extra_transform {
            fg.subpaths = transform_subpaths(&fg.subpaths, m);
        }
        fg
    }

    /// Converts any Direct2D geometry into exact cubic Bezier + line figures (elevating quads and
    /// converting arcs via `arc_to_beziers`) with optional world transform applied.
    // Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
    unsafe fn to_cubic_figures(&self, extra_transform: Option<&D2D1_MATRIX_3X2_F>) -> (u32, Vec<CubicFigure>) {
        let (fill_mode, mut figs) = match &self.kind {
            GeometryKind::Rect(r) => {
                let l = r.left.min(r.right);
                let rr = r.left.max(r.right);
                let t = r.top.min(r.bottom);
                let b = r.top.max(r.bottom);
                (
                    D2D1_FILL_MODE_ALTERNATE,
                    vec![CubicFigure {
                        start: D2D1_POINT_2F { x: l, y: t },
                        filled: true,
                        closed: true,
                        segments: vec![
                            CubicSeg::Line(D2D1_POINT_2F { x: rr, y: t }),
                            CubicSeg::Line(D2D1_POINT_2F { x: rr, y: b }),
                            CubicSeg::Line(D2D1_POINT_2F { x: l, y: b }),
                        ],
                    }],
                )
            }
            GeometryKind::RoundedRect(rr) => {
                (D2D1_FILL_MODE_ALTERNATE, vec![rounded_rect_to_cubic_figure(rr)])
            }
            GeometryKind::Ellipse(el) => {
                let (start, segs) = ellipse_to_cubic_segments(el);
                (
                    D2D1_FILL_MODE_ALTERNATE,
                    vec![CubicFigure {
                        start,
                        filled: true,
                        closed: true,
                        segments: segs.into_iter().map(CubicSeg::Cubic).collect(),
                    }],
                )
            }
            GeometryKind::Path(pd) => {
                let guard = pd.lock().unwrap();
                let mut out = Vec::with_capacity(guard.figures.len());
                for fig in &guard.figures {
                    let mut cur = fig.start;
                    let mut segs = Vec::with_capacity(fig.segments.len());
                    for s in &fig.segments {
                        match s {
                            PathSegment::Line(p) => {
                                segs.push(CubicSeg::Line(*p));
                                cur = *p;
                            }
                            PathSegment::Cubic(b) => {
                                segs.push(CubicSeg::Cubic(*b));
                                cur = b.point3;
                            }
                            PathSegment::Quad(q) => {
                                segs.push(CubicSeg::Cubic(quad_to_cubic(cur, q)));
                                cur = q.point2;
                            }
                            PathSegment::Arc(a) => match arc_to_beziers(cur, a, None) {
                                ArcConversion::Skip => {}
                                ArcConversion::Line(p) => {
                                    segs.push(CubicSeg::Line(p));
                                    cur = p;
                                }
                                ArcConversion::Cubics(cs) => {
                                    for c in cs {
                                        cur = c.point3;
                                        segs.push(CubicSeg::Cubic(c));
                                    }
                                }
                            },
                        }
                    }
                    out.push(CubicFigure {
                        start: fig.start,
                        filled: fig.filled,
                        closed: fig.closed,
                        segments: segs,
                    });
                }
                (guard.fill_mode, out)
            }
            GeometryKind::Group { fill_mode, children } => {
                let mut all = Vec::new();
                for c in children {
                    if let Some(g) = geometry_from_ptr(c.as_ptr()) {
                        let (_, sub) = g.to_cubic_figures(None);
                        all.extend(sub);
                    }
                }
                (*fill_mode, all)
            }
            GeometryKind::Transformed { source, transform } => {
                if let Some(g) = geometry_from_ptr(source.as_ptr()) {
                    g.to_cubic_figures(Some(transform))
                } else {
                    (D2D1_FILL_MODE_ALTERNATE, Vec::new())
                }
            }
        };
        if let Some(m) = extra_transform {
            transform_cubic_figures(&mut figs, m);
        }
        (fill_mode, figs)
    }
}

struct GeometrySinkState {
    path: Arc<Mutex<PathData>>,
    fill_mode: u32,
    figures: Vec<PathFigure>,
    current: Option<PathFigure>,
    closed: bool,
}

pub(super) struct GeometrySinkInner {
    state: Mutex<GeometrySinkState>,
}

pub(super) struct LayerInner {
    pub(super) factory: ComPtr,
    pub(super) size: D2D1_SIZE_F,
}

pub(super) struct DrawingStateBlockInner {
    pub(super) factory: ComPtr,
    pub(super) state: Mutex<(D2D1_DRAWING_STATE_DESCRIPTION, Option<ComPtr>)>,
}

pub(super) struct MeshInner {
    pub(super) factory: ComPtr,
    pub(super) triangles: Arc<Mutex<Vec<D2D1_TRIANGLE>>>,
}

pub(super) unsafe fn mesh_from_ptr<'a>(ptr: *mut c_void) -> Option<&'a MeshInner> {
    com_from_iface::<MeshInner>(ptr, mesh_vtbl()).map(|obj| &obj.inner)
}

pub(super) unsafe fn geometry_from_ptr<'a>(ptr: *mut c_void) -> Option<&'a GeometryInner> {
    if ptr.is_null() {
        return None;
    }
    let v = (ptr as *const *const usize).read_unaligned();
    if v == rect_geom_vtbl()
        || v == rounded_rect_geom_vtbl()
        || v == ellipse_geom_vtbl()
        || v == path_geom_vtbl()
        || v == geom_group_vtbl()
        || v == transformed_geom_vtbl()
    {
        Some(ComObj::inner(ptr as *mut ComObj<GeometryInner>))
    } else {
        None
    }
}

pub(super) unsafe fn stroke_style_from_ptr<'a>(ptr: *mut c_void) -> Option<&'a StrokeStyleData> {
    com_from_iface::<StrokeStyleInner>(ptr, stroke_style_vtbl()).map(|obj| &obj.inner.data)
}

pub(super) unsafe fn drawing_state_block_from_ptr<'a>(
    ptr: *mut c_void,
) -> Option<&'a DrawingStateBlockInner> {
    com_from_iface::<DrawingStateBlockInner>(ptr, drawing_state_block_vtbl()).map(|obj| &obj.inner)
}

// ============================================================================
// ID2D1StrokeStyle / ID2D1StrokeStyle1 Vtable (14 slots)
// ============================================================================

type PStrokeStyle = *mut ComObj<StrokeStyleInner>;

unsafe extern "win64" fn ss_qi(this: PStrokeStyle, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_STROKE_STYLE, G_ID2D1_STROKE_STYLE1])
}
unsafe extern "win64" fn ss_get_factory(this: PStrokeStyle, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let f = ComObj::inner(this).factory.as_ptr();
    com_call_add_ref(f);
    out.write_unaligned(f);
}
unsafe extern "win64" fn ss_start_cap(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.props.startCap }
}
unsafe extern "win64" fn ss_end_cap(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.props.endCap }
}
unsafe extern "win64" fn ss_dash_cap(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.props.dashCap }
}
unsafe extern "win64" fn ss_miter_limit(this: PStrokeStyle) -> f32 {
    if this.is_null() { 10.0 } else { ComObj::inner(this).data.props.miterLimit }
}
unsafe extern "win64" fn ss_line_join(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.props.lineJoin }
}
unsafe extern "win64" fn ss_dash_offset(this: PStrokeStyle) -> f32 {
    if this.is_null() { 0.0 } else { ComObj::inner(this).data.props.dashOffset }
}
unsafe extern "win64" fn ss_dash_style(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.props.dashStyle }
}
unsafe extern "win64" fn ss_dashes_count(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.dashes.len() as u32 }
}
unsafe extern "win64" fn ss_get_dashes(this: PStrokeStyle, dashes: *mut f32, count: u32) {
    if this.is_null() || dashes.is_null() { return; }
    let d = &ComObj::inner(this).data.dashes;
    let copy_n = (count as usize).min(d.len());
    for i in 0..copy_n {
        dashes.add(i).write_unaligned(d[i]);
    }
    for i in copy_n..(count as usize) {
        dashes.add(i).write_unaligned(0.0);
    }
}
unsafe extern "win64" fn ss_transform_type(this: PStrokeStyle) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).data.transform_type }
}

pub(super) fn stroke_style_vtbl() -> *const usize {
    static V: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            ss_qi as *const () as usize,
            com_add_ref::<StrokeStyleInner> as *const () as usize,
            com_release::<StrokeStyleInner> as *const () as usize,
            ss_get_factory as *const () as usize,
            ss_start_cap as *const () as usize,
            ss_end_cap as *const () as usize,
            ss_dash_cap as *const () as usize,
            ss_miter_limit as *const () as usize,
            ss_line_join as *const () as usize,
            ss_dash_offset as *const () as usize,
            ss_dash_style as *const () as usize,
            ss_dashes_count as *const () as usize,
            ss_get_dashes as *const () as usize,
            ss_transform_type as *const () as usize,
        ]
    })
}

// ============================================================================
// ID2D1GeometrySink (15 slots) & All 6 ID2D1Geometry Subclasses
// ============================================================================

pub(super) type PGeomSink = *mut ComObj<GeometrySinkInner>;

unsafe extern "win64" fn gsink_qi(this: PGeomSink, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_SIMPLIFIED_GEOMETRY_SINK, G_ID2D1_GEOMETRY_SINK])
}
unsafe extern "win64" fn gsink_set_fill_mode(this: PGeomSink, mode: u32) {
    if this.is_null() { return; }
    ComObj::inner(this).state.lock().unwrap().fill_mode = mode;
}
unsafe extern "win64" fn gsink_set_seg_flags(_this: PGeomSink, _flags: u32) {}
pub(super) unsafe extern "win64" fn gsink_begin_figure(this: PGeomSink, start: u64, fig_begin: u32) {
    if this.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if st.closed { return; }
    st.current = Some(PathFigure {
        start: D2D1_POINT_2F::from_u64(start),
        filled: fig_begin == D2D1_FIGURE_BEGIN_FILLED,
        closed: false,
        segments: Vec::new(),
    });
}
unsafe extern "win64" fn gsink_add_lines(this: PGeomSink, pts: *const D2D1_POINT_2F, count: u32) {
    if this.is_null() || pts.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        for i in 0..(count as usize) {
            fig.segments.push(PathSegment::Line(pts.add(i).read_unaligned()));
        }
    }
}
unsafe extern "win64" fn gsink_add_beziers(this: PGeomSink, beziers: *const D2D1_BEZIER_SEGMENT, count: u32) {
    if this.is_null() || beziers.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        for i in 0..(count as usize) {
            fig.segments.push(PathSegment::Cubic(beziers.add(i).read_unaligned()));
        }
    }
}
pub(super) unsafe extern "win64" fn gsink_end_figure(this: PGeomSink, fig_end: u32) {
    if this.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(mut fig) = st.current.take() {
        fig.closed = fig_end == D2D1_FIGURE_END_CLOSED;
        st.figures.push(fig);
    }
}
pub(super) unsafe extern "win64" fn gsink_close(this: PGeomSink) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if st.closed {
        return S_OK;
    }
    if let Some(fig) = st.current.take() {
        st.figures.push(fig);
    }
    st.closed = true;
    let mut pd = st.path.lock().unwrap();
    pd.fill_mode = st.fill_mode;
    pd.figures = st.figures.clone();
    S_OK
}
pub(super) unsafe extern "win64" fn gsink_add_line(this: PGeomSink, pt: u64) {
    if this.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        fig.segments.push(PathSegment::Line(D2D1_POINT_2F::from_u64(pt)));
    }
}
pub(super) unsafe extern "win64" fn gsink_add_bezier(this: PGeomSink, bez: *const D2D1_BEZIER_SEGMENT) {
    if this.is_null() || bez.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        fig.segments.push(PathSegment::Cubic(bez.read_unaligned()));
    }
}
pub(super) unsafe extern "win64" fn gsink_add_quad_bezier(this: PGeomSink, bez: *const D2D1_QUADRATIC_BEZIER_SEGMENT) {
    if this.is_null() || bez.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        fig.segments.push(PathSegment::Quad(bez.read_unaligned()));
    }
}
pub(super) unsafe extern "win64" fn gsink_add_quad_beziers(
    this: PGeomSink,
    beziers: *const D2D1_QUADRATIC_BEZIER_SEGMENT,
    count: u32,
) {
    if this.is_null() || beziers.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        for i in 0..(count as usize) {
            fig.segments.push(PathSegment::Quad(beziers.add(i).read_unaligned()));
        }
    }
}
pub(super) unsafe extern "win64" fn gsink_add_arc(this: PGeomSink, arc: *const D2D1_ARC_SEGMENT) {
    if this.is_null() || arc.is_null() { return; }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref mut fig) = st.current {
        fig.segments.push(PathSegment::Arc(arc.read_unaligned()));
    }
}

fn geom_sink_vtbl() -> *const usize {
    static V: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            gsink_qi as *const () as usize,
            com_add_ref::<GeometrySinkInner> as *const () as usize,
            com_release::<GeometrySinkInner> as *const () as usize,
            gsink_set_fill_mode as *const () as usize,
            gsink_set_seg_flags as *const () as usize,
            gsink_begin_figure as *const () as usize,
            gsink_add_lines as *const () as usize,
            gsink_add_beziers as *const () as usize,
            gsink_end_figure as *const () as usize,
            gsink_close as *const () as usize,
            gsink_add_line as *const () as usize,
            gsink_add_bezier as *const () as usize,
            gsink_add_quad_bezier as *const () as usize,
            gsink_add_quad_beziers as *const () as usize,
            gsink_add_arc as *const () as usize,
        ]
    })
}

pub(super) type PGeom = *mut ComObj<GeometryInner>;

unsafe extern "win64" fn geom_qi(this: PGeom, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    match ComObj::inner(this).kind {
        GeometryKind::Rect(_) => {
            qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_RECTANGLE_GEOMETRY])
        }
        GeometryKind::RoundedRect(_) => qi_helper_bytes(
            this,
            riid,
            ppv,
            &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_ROUNDED_RECTANGLE_GEOMETRY],
        ),
        GeometryKind::Ellipse(_) => {
            qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_ELLIPSE_GEOMETRY])
        }
        GeometryKind::Path(_) => qi_helper_bytes(
            this,
            riid,
            ppv,
            &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_PATH_GEOMETRY, G_ID2D1_PATH_GEOMETRY1],
        ),
        GeometryKind::Group { .. } => {
            qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_GEOMETRY_GROUP])
        }
        GeometryKind::Transformed { .. } => qi_helper_bytes(
            this,
            riid,
            ppv,
            &[G_ID2D1_RESOURCE, G_ID2D1_GEOMETRY, G_ID2D1_TRANSFORMED_GEOMETRY],
        ),
    }
}
unsafe extern "win64" fn geom_get_factory(this: PGeom, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let f = ComObj::inner(this).factory.as_ptr();
    com_call_add_ref(f);
    out.write_unaligned(f);
}
pub(super) unsafe extern "win64" fn geom_get_bounds(
    this: PGeom,
    world: *const D2D1_MATRIX_3X2_F,
    out: *mut D2D1_RECT_F,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let (_, figs) = ComObj::inner(this).to_cubic_figures(m.as_ref());
    out.write_unaligned(cubic_figures_bounds(&figs));
    S_OK
}
unsafe extern "win64" fn geom_get_widened_bounds(
    this: PGeom,
    stroke_w: f32,
    stroke_style: *mut c_void,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    out: *mut D2D1_RECT_F,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(None, tol.max(0.1));
    let widened = expand_strokes(&fg.subpaths, stroke_w, stroke_style_from_ptr(stroke_style));
    let final_polys = if let Some(ref mat) = m { transform_subpaths(&widened, mat) } else { widened };
    out.write_unaligned(subpaths_bounds(&final_polys));
    S_OK
}
crate::win64_bridge!(fn geom_get_widened_bounds(
    PGeom, f32, *mut c_void, *const D2D1_MATRIX_3X2_F, f32, *mut D2D1_RECT_F
) -> HRESULT);

unsafe extern "win64" fn geom_stroke_contains_pt(
    this: PGeom,
    pt: u64,
    stroke_w: f32,
    stroke_style: *mut c_void,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    contains: *mut BOOL,
) -> HRESULT {
    if this.is_null() || contains.is_null() { return E_POINTER; }
    let p = D2D1_POINT_2F::from_u64(pt);
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(None, tol.max(0.1));
    let widened = expand_strokes(&fg.subpaths, stroke_w, stroke_style_from_ptr(stroke_style));
    let final_polys = if let Some(ref mat) = m { transform_subpaths(&widened, mat) } else { widened };
    let hit = point_in_subpaths(p.x, p.y, &final_polys, D2D1_FILL_MODE_WINDING);
    contains.write_unaligned(if hit { TRUE } else { FALSE });
    S_OK
}
crate::win64_bridge!(fn geom_stroke_contains_pt(
    PGeom, u64, f32, *mut c_void, *const D2D1_MATRIX_3X2_F, f32, *mut BOOL
) -> HRESULT);

pub(super) unsafe extern "win64" fn geom_fill_contains_pt(
    this: PGeom,
    pt: u64,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    contains: *mut BOOL,
) -> HRESULT {
    if this.is_null() || contains.is_null() { return E_POINTER; }
    let p = D2D1_POINT_2F::from_u64(pt);
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.1));
    let hit = point_in_subpaths(p.x, p.y, &fg.subpaths, fg.fill_mode);
    contains.write_unaligned(if hit { TRUE } else { FALSE });
    S_OK
}
crate::win64_bridge!(fn geom_fill_contains_pt(
    PGeom, u64, *const D2D1_MATRIX_3X2_F, f32, *mut BOOL
) -> HRESULT);

pub(super) unsafe extern "win64" fn geom_compare(
    this: PGeom,
    other: *mut c_void,
    other_xform: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    relation: *mut u32,
) -> HRESULT {
    if this.is_null() || other.is_null() || relation.is_null() { return E_POINTER; }
    let Some(og) = geometry_from_ptr(other) else { return E_INVALIDARG; };
    let om = (!other_xform.is_null()).then(|| other_xform.read_unaligned());
    let a = ComObj::inner(this).flatten(None, tol.max(0.25));
    let b = og.flatten(om.as_ref(), tol.max(0.25));
    let ba = subpaths_bounds(&a.subpaths);
    let bb = subpaths_bounds(&b.subpaths);
    if ba.right < bb.left || bb.right < ba.left || ba.bottom < bb.top || bb.bottom < ba.top {
        relation.write_unaligned(D2D1_GEOMETRY_RELATION_DISJOINT);
        return S_OK;
    }

    let area_a = trapezoids_area(&boolean_slabs(&a, &FlattenedGeometry { subpaths: Vec::new(), fill_mode: 0 }, D2D1_COMBINE_MODE_UNION));
    let area_b = trapezoids_area(&boolean_slabs(&b, &FlattenedGeometry { subpaths: Vec::new(), fill_mode: 0 }, D2D1_COMBINE_MODE_UNION));
    let area_inter = trapezoids_area(&boolean_slabs(&a, &b, D2D1_COMBINE_MODE_INTERSECT));
    let eps = 1e-3 * area_a.max(area_b).max(1.0);

    let rel = if area_inter <= eps {
        D2D1_GEOMETRY_RELATION_DISJOINT
    } else if area_b > eps && (area_b - area_inter).abs() <= eps {
        D2D1_GEOMETRY_RELATION_CONTAINS
    } else if area_a > eps && (area_a - area_inter).abs() <= eps {
        D2D1_GEOMETRY_RELATION_IS_CONTAINED
    } else {
        D2D1_GEOMETRY_RELATION_OVERLAP
    };
    relation.write_unaligned(rel);
    S_OK
}
crate::win64_bridge!(fn geom_compare(
    PGeom, *mut c_void, *const D2D1_MATRIX_3X2_F, f32, *mut u32
) -> HRESULT);

unsafe fn stream_subpaths_to_sink_with_mode(subpaths: &[SubPath], fill_mode: u32, sink: *mut c_void) -> HRESULT {
    if sink.is_null() { return E_POINTER; }
    let vtbl = (sink as *const *const usize).read_unaligned();
    if vtbl.is_null() { return E_INVALIDARG; }
    let fn_set_fm = vtbl.add(3).read_unaligned();
    let fn_begin = vtbl.add(5).read_unaligned();
    let fn_lines = vtbl.add(6).read_unaligned();
    let fn_end = vtbl.add(8).read_unaligned();
    if fn_set_fm != 0 {
        crate::call_guest8(fn_set_fm, sink as u64, fill_mode as u64, 0, 0, 0, 0, 0, 0);
    }
    for sp in subpaths {
        if sp.points.is_empty() { continue; }
        let start = D2D1_POINT_2F { x: sp.points[0].0, y: sp.points[0].1 }.to_u64();
        let fig_begin = if sp.filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
        crate::call_guest8(fn_begin, sink as u64, start, fig_begin as u64, 0, 0, 0, 0, 0);
        if sp.points.len() > 1 {
            let pts: Vec<D2D1_POINT_2F> = sp.points[1..].iter().map(|&(x, y)| D2D1_POINT_2F { x, y }).collect();
            crate::call_guest8(fn_lines, sink as u64, pts.as_ptr() as u64, pts.len() as u64, 0, 0, 0, 0, 0);
        }
        let fig_end = if sp.closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN };
        crate::call_guest8(fn_end, sink as u64, fig_end as u64, 0, 0, 0, 0, 0, 0);
    }
    S_OK
}

unsafe fn stream_subpaths_to_sink(subpaths: &[SubPath], sink: *mut c_void) -> HRESULT {
    stream_subpaths_to_sink_with_mode(subpaths, D2D1_FILL_MODE_ALTERNATE, sink)
}

/// Streams cubic/line figures to an `ID2D1SimplifiedGeometrySink`, honoring `CUBICS_AND_LINES`
/// vs `LINES` flattening.
// Based on Wine 11.23 dlls/d2d1/geometry.c (LGPL-2.1-or-later)
pub(super) unsafe extern "win64" fn geom_simplify(
    this: PGeom,
    opt: u32,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() { return E_POINTER; }
    if opt > D2D1_GEOMETRY_SIMPLIFICATION_OPTION_LINES {
        return E_INVALIDARG;
    }
    let vtbl = (sink as *const *const usize).read_unaligned();
    if vtbl.is_null() { return E_INVALIDARG; }
    let fn_set_fm = vtbl.add(3).read_unaligned();
    let fn_begin = vtbl.add(5).read_unaligned();
    let fn_lines = vtbl.add(6).read_unaligned();
    let fn_beziers = vtbl.add(7).read_unaligned();
    let fn_end = vtbl.add(8).read_unaligned();

    let m = (!world.is_null()).then(|| world.read_unaligned());
    let (fill_mode, figs) = ComObj::inner(this).to_cubic_figures(m.as_ref());
    if fn_set_fm != 0 {
        crate::call_guest8(fn_set_fm, sink as u64, fill_mode as u64, 0, 0, 0, 0, 0, 0);
    }

    let flat_tol = tol.max(0.1);
    for fig in &figs {
        let fig_begin = if fig.filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
        crate::call_guest8(fn_begin, sink as u64, fig.start.to_u64(), fig_begin as u64, 0, 0, 0, 0, 0);

        let mut lines: Vec<D2D1_POINT_2F> = Vec::new();
        let mut beziers: Vec<D2D1_BEZIER_SEGMENT> = Vec::new();
        let flush_lines = |ls: &mut Vec<D2D1_POINT_2F>| {
            if !ls.is_empty() && fn_lines != 0 {
                crate::call_guest8(fn_lines, sink as u64, ls.as_ptr() as u64, ls.len() as u64, 0, 0, 0, 0, 0);
                ls.clear();
            }
        };
        let flush_beziers = |bs: &mut Vec<D2D1_BEZIER_SEGMENT>| {
            if !bs.is_empty() && fn_beziers != 0 {
                crate::call_guest8(fn_beziers, sink as u64, bs.as_ptr() as u64, bs.len() as u64, 0, 0, 0, 0, 0);
                bs.clear();
            }
        };

        let mut cur = (fig.start.x, fig.start.y);
        for seg in &fig.segments {
            match seg {
                CubicSeg::Line(p) => {
                    flush_beziers(&mut beziers);
                    lines.push(*p);
                    cur = (p.x, p.y);
                }
                CubicSeg::Cubic(b) => {
                    if opt == D2D1_GEOMETRY_SIMPLIFICATION_OPTION_CUBICS_AND_LINES && fn_beziers != 0 {
                        flush_lines(&mut lines);
                        beziers.push(*b);
                    } else {
                        let mut flat = Vec::new();
                        flatten_cubic(
                            cur,
                            (b.point1.x, b.point1.y),
                            (b.point2.x, b.point2.y),
                            (b.point3.x, b.point3.y),
                            flat_tol,
                            &mut flat,
                        );
                        for (px, py) in flat {
                            lines.push(D2D1_POINT_2F { x: px, y: py });
                        }
                    }
                    cur = (b.point3.x, b.point3.y);
                }
            }
        }
        flush_lines(&mut lines);
        flush_beziers(&mut beziers);
        let fig_end = if fig.closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN };
        crate::call_guest8(fn_end, sink as u64, fig_end as u64, 0, 0, 0, 0, 0, 0);
    }
    S_OK
}
crate::win64_bridge!(fn geom_simplify(PGeom, u32, *const D2D1_MATRIX_3X2_F, f32, *mut c_void) -> HRESULT);

fn poly_cross(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f64 {
    ((b.0 - a.0) as f64) * ((c.1 - a.1) as f64) - ((b.1 - a.1) as f64) * ((c.0 - a.0) as f64)
}

fn poly_signed_area2(pts: &[(f32, f32)]) -> f64 {
    let mut area2 = 0.0f64;
    for i in 0..pts.len() {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % pts.len()];
        area2 += (x0 as f64) * (y1 as f64) - (x1 as f64) * (y0 as f64);
    }
    area2
}

fn clean_ring(raw_pts: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(raw_pts.len());
    for &(x, y) in raw_pts {
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        if let Some(&(lx, ly)) = pts.last() {
            if (x - lx).hypot(y - ly) < 1e-5 {
                continue;
            }
        }
        pts.push((x, y));
    }
    while pts.len() >= 2 {
        let (fx, fy) = pts[0];
        let (lx, ly) = *pts.last().unwrap();
        if (fx - lx).hypot(fy - ly) < 1e-5 {
            pts.pop();
        } else {
            break;
        }
    }
    pts
}

fn point_in_ring(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for i in 0..n {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % n];
        if (y0 <= y && y1 > y) || (y1 <= y && y0 > y) {
            let t = (y - y0) / (y1 - y0);
            if x0 + t * (x1 - x0) > x {
                inside = !inside;
            }
        }
    }
    inside
}

/// Find a point guaranteed to lie strictly inside a simple polygon `pts`.
fn ring_interior_point(pts: &[(f32, f32)]) -> (f32, f32) {
    let n = pts.len();
    let ccw = poly_signed_area2(pts) > 0.0;
    // The lexicographically rightmost (then highest) vertex is always strictly convex.
    let mut best = 0usize;
    for i in 1..n {
        if pts[i].0 > pts[best].0 || (pts[i].0 == pts[best].0 && pts[i].1 > pts[best].1) {
            best = i;
        }
    }
    let prev = (best + n - 1) % n;
    let next = (best + 1) % n;
    let a = pts[prev];
    let b = pts[best];
    let c = pts[next];
    let (ta, tb, tc) = if ccw { (a, b, c) } else { (c, b, a) };

    let mut closest: Option<((f32, f32), f64)> = None;
    for (k, &p) in pts.iter().enumerate() {
        if k == prev || k == best || k == next {
            continue;
        }
        let c1 = poly_cross(ta, tb, p);
        let c2 = poly_cross(tb, tc, p);
        let c3 = poly_cross(tc, ta, p);
        if c1 >= -1e-7 && c2 >= -1e-7 && c3 >= -1e-7 {
            let d2 = ((p.0 - b.0) as f64).powi(2) + ((p.1 - b.1) as f64).powi(2);
            if closest.map_or(true, |(_, bd)| d2 < bd) {
                closest = Some((p, d2));
            }
        }
    }
    if let Some((p, _)) = closest {
        (0.5 * (b.0 + p.0), 0.5 * (b.1 + p.1))
    } else {
        ((a.0 + b.0 + c.0) / 3.0, (a.1 + b.1 + c.1) / 3.0)
    }
}

/// Splice CW `holes` into a CCW `outer` contour using Eberly's mutually-visible
/// horizontal-ray bridge algorithm, producing a single CCW polygon for ear-clipping.
fn splice_holes_into_outer(mut poly: Vec<(f32, f32)>, mut holes: Vec<Vec<(f32, f32)>>) -> Vec<(f32, f32)> {
    // Process holes from rightmost maximum-X vertex to leftmost so earlier bridges never
    // interfere with later +X rays.
    holes.sort_by(|a, b| {
        let ma = a
            .iter()
            .copied()
            .max_by(|p, q| p.0.total_cmp(&q.0).then_with(|| p.1.total_cmp(&q.1)))
            .unwrap_or((f32::NEG_INFINITY, 0.0));
        let mb = b
            .iter()
            .copied()
            .max_by(|p, q| p.0.total_cmp(&q.0).then_with(|| p.1.total_cmp(&q.1)))
            .unwrap_or((f32::NEG_INFINITY, 0.0));
        mb.0.total_cmp(&ma.0).then_with(|| mb.1.total_cmp(&ma.1))
    });

    for hole in holes {
        if hole.len() < 3 || poly.len() < 3 {
            continue;
        }
        let mut m_idx = 0usize;
        for i in 1..hole.len() {
            if hole[i].0 > hole[m_idx].0
                || (hole[i].0 == hole[m_idx].0 && hole[i].1 > hole[m_idx].1)
            {
                m_idx = i;
            }
        }
        let m = hole[m_idx];
        let n = poly.len();

        // Cast +X horizontal ray from M to find the closest intersection with `poly`.
        let mut best_ix = f64::INFINITY;
        let mut hit_edge: Option<(usize, usize, bool)> = None; // (e0, e1, exact_vertex_e0)
        for i in 0..n {
            let j = (i + 1) % n;
            let a = poly[i];
            let b = poly[j];
            // Exact vertex hit on the ray (at A).
            if (a.1 - m.1).abs() < 1e-6 && a.0 >= m.0 - 1e-6 {
                let ix = a.0 as f64;
                if ix < best_ix - 1e-7 {
                    best_ix = ix;
                    hit_edge = Some((i, j, true));
                }
            }
            // Proper edge crossing where ray crosses segment (a, b) at y = m.1.
            if (a.1 <= m.1 && b.1 > m.1) || (b.1 <= m.1 && a.1 > m.1) {
                let t = ((m.1 - a.1) as f64) / ((b.1 - a.1) as f64);
                let ix = (a.0 as f64) + t * ((b.0 - a.0) as f64);
                if ix >= (m.0 as f64) - 1e-6 && ix < best_ix - 1e-7 {
                    best_ix = ix;
                    hit_edge = Some((i, j, false));
                }
            }
        }

        let vis_idx = if let Some((e0, e1, exact_v)) = hit_edge {
            if exact_v {
                e0
            } else {
                let p_idx = if poly[e0].0 >= poly[e1].0 { e0 } else { e1 };
                let p = poly[p_idx];
                let hit_pt = (best_ix as f32, m.1);

                // Orient search triangle (M, I, P) CCW for containment test.
                let tri_ccw = poly_cross(m, hit_pt, p) >= 0.0;
                let (ta, tb, tc) = if tri_ccw { (m, hit_pt, p) } else { (m, p, hit_pt) };

                // Any reflex vertex of `poly` strictly inside (or on) triangle (M, I, P)
                // blocks visibility to P; pick the one at minimum angle from +X.
                let mut best_reflex: Option<(usize, f64, f64)> = None;
                for k in 0..n {
                    if k == p_idx {
                        continue;
                    }
                    let r = poly[k];
                    if (r.0 - p.0).abs() < 1e-5 && (r.1 - p.1).abs() < 1e-5 {
                        continue;
                    }
                    let prev = poly[(k + n - 1) % n];
                    let next = poly[(k + 1) % n];
                    if poly_cross(prev, r, next) > 1e-7 {
                        continue; // convex vertex cannot intrude into triangle
                    }
                    let c1 = poly_cross(ta, tb, r);
                    let c2 = poly_cross(tb, tc, r);
                    let c3 = poly_cross(tc, ta, r);
                    if c1 >= -1e-7 && c2 >= -1e-7 && c3 >= -1e-7 {
                        let dx = ((r.0 - m.0) as f64).max(1e-12);
                        let dy = ((r.1 - m.1) as f64).abs();
                        let slope = dy / dx;
                        let dist2 = dx * dx + dy * dy;
                        if best_reflex.map_or(true, |(_, bs, bd)| {
                            slope < bs - 1e-9 || ((slope - bs).abs() <= 1e-9 && dist2 < bd)
                        }) {
                            best_reflex = Some((k, slope, dist2));
                        }
                    }
                }
                best_reflex.map_or(p_idx, |(k, _, _)| k)
            }
        } else {
            // Degenerate fallback: nearest vertex of `poly` to M.
            (0..n)
                .min_by(|&i, &j| {
                    let di = ((poly[i].0 - m.0) as f64).powi(2) + ((poly[i].1 - m.1) as f64).powi(2);
                    let dj = ((poly[j].0 - m.0) as f64).powi(2) + ((poly[j].1 - m.1) as f64).powi(2);
                    di.total_cmp(&dj)
                })
                .unwrap_or(0)
        };

        // Splice: poly[0..=vis_idx] + hole[m_idx..] + hole[..m_idx] + M + poly[vis_idx] + poly[vis_idx+1..]
        let mut merged = Vec::with_capacity(poly.len() + hole.len() + 2);
        merged.extend_from_slice(&poly[..=vis_idx]);
        merged.extend_from_slice(&hole[m_idx..]);
        merged.extend_from_slice(&hole[..m_idx]);
        merged.push(hole[m_idx]);
        merged.push(poly[vis_idx]);
        merged.extend_from_slice(&poly[vis_idx + 1..]);
        poly = merged;
    }

    poly
}

/// Ear-clip a simple CCW polygon into triangles. Returns `false` (leaving `out`
/// unmodified) if no valid ear exists or a degenerate/inverted remainder is reached,
/// so the caller can fall back to exact scanline-slab tessellation instead of
/// emitting overlapping or out-of-bounds triangles.
fn triangulate_ccw_polygon(pts: &[(f32, f32)], out: &mut Vec<D2D1_TRIANGLE>) -> bool {
    if pts.len() < 3 {
        return true;
    }
    let start_len = out.len();
    let pt_in_tri = |p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)| -> bool {
        let c1 = poly_cross(a, b, p);
        let c2 = poly_cross(b, c, p);
        let c3 = poly_cross(c, a, p);
        c1 >= -1e-7 && c2 >= -1e-7 && c3 >= -1e-7
    };

    let mut idx: Vec<usize> = (0..pts.len()).collect();
    while idx.len() > 3 {
        let n = idx.len();
        let mut ear_pos: Option<usize> = None;
        for i in 0..n {
            let i_prev = idx[(i + n - 1) % n];
            let i_curr = idx[i];
            let i_next = idx[(i + 1) % n];
            let a = pts[i_prev];
            let b = pts[i_curr];
            let c = pts[i_next];
            if poly_cross(a, b, c) <= 1e-7 {
                continue;
            }
            let mut contains_other = false;
            for &k in &idx {
                if k == i_prev || k == i_curr || k == i_next {
                    continue;
                }
                let p = pts[k];
                if ((p.0 - a.0).abs() < 1e-5 && (p.1 - a.1).abs() < 1e-5)
                    || ((p.0 - b.0).abs() < 1e-5 && (p.1 - b.1).abs() < 1e-5)
                    || ((p.0 - c.0).abs() < 1e-5 && (p.1 - c.1).abs() < 1e-5)
                {
                    continue;
                }
                if pt_in_tri(p, a, b, c) {
                    contains_other = true;
                    break;
                }
            }
            if !contains_other {
                ear_pos = Some(i);
                break;
            }
        }
        let Some(pos) = ear_pos else {
            out.truncate(start_len);
            return false;
        };
        let a = pts[idx[(pos + n - 1) % n]];
        let b = pts[idx[pos]];
        let c = pts[idx[(pos + 1) % n]];
        if poly_cross(a, b, c) > 1e-8 {
            out.push(D2D1_TRIANGLE {
                point1: D2D1_POINT_2F { x: a.0, y: a.1 },
                point2: D2D1_POINT_2F { x: b.0, y: b.1 },
                point3: D2D1_POINT_2F { x: c.0, y: c.1 },
            });
        }
        idx.remove(pos);
    }
    if idx.len() == 3 {
        let a = pts[idx[0]];
        let b = pts[idx[1]];
        let c = pts[idx[2]];
        let cross = poly_cross(a, b, c);
        if cross < -1e-7 {
            out.truncate(start_len);
            return false;
        }
        if cross > 1e-8 {
            out.push(D2D1_TRIANGLE {
                point1: D2D1_POINT_2F { x: a.0, y: a.1 },
                point2: D2D1_POINT_2F { x: b.0, y: b.1 },
                point3: D2D1_POINT_2F { x: c.0, y: c.1 },
            });
        }
    }
    true
}

/// Intersection, T-junction, or collinear overlap point between non-adjacent
/// closed segments `(a, b)` and `(c, d)`, if any.
fn seg_touch_or_intersection(
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    d: (f32, f32),
) -> Option<(f32, f32)> {
    let r = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
    let s = ((d.0 - c.0) as f64, (d.1 - c.1) as f64);
    let denom = r.0 * s.1 - r.1 * s.0;
    let qp = ((c.0 - a.0) as f64, (c.1 - a.1) as f64);
    const EPS: f64 = 1e-6;
    if denom.abs() >= 1e-9 {
        let t = (qp.0 * s.1 - qp.1 * s.0) / denom;
        let u = (qp.0 * r.1 - qp.1 * r.0) / denom;
        if t >= -EPS && t <= 1.0 + EPS && u >= -EPS && u <= 1.0 + EPS {
            let tc = t.clamp(0.0, 1.0);
            return Some(((a.0 as f64 + tc * r.0) as f32, (a.1 as f64 + tc * r.1) as f32));
        }
        return None;
    }
    // Parallel / collinear check: detect overlapping collinear segments.
    let len_r = r.0.hypot(r.1);
    if len_r < 1e-7 || (qp.0 * r.1 - qp.1 * r.0).abs() > 1e-5 * len_r {
        return None;
    }
    let proj = |p: (f32, f32)| -> f64 {
        ((p.0 - a.0) as f64) * r.0 + ((p.1 - a.1) as f64) * r.1
    };
    let r2 = r.0 * r.0 + r.1 * r.1;
    let p0 = (proj(c) / r2).min(proj(d) / r2);
    let p1 = (proj(c) / r2).max(proj(d) / r2);
    let lo = p0.max(0.0);
    let hi = p1.min(1.0);
    if hi - lo > EPS {
        let mid = 0.5 * (lo + hi);
        Some(((a.0 as f64 + mid * r.0) as f32, (a.1 as f64 + mid * r.1) as f32))
    } else {
        None
    }
}

/// Collect all edge-edge intersections / overlaps across a set of closed rings.
fn collect_edge_intersections(rings: &[Vec<(f32, f32)>]) -> Vec<(f32, f32)> {
    let mut segs: Vec<((f32, f32), (f32, f32), usize, usize)> = Vec::new();
    for (ri, pts) in rings.iter().enumerate() {
        let n = pts.len();
        for ei in 0..n {
            segs.push((pts[ei], pts[(ei + 1) % n], ri, ei));
        }
    }
    let mut hits = Vec::new();
    for i in 0..segs.len() {
        let (a, b, r1, e1) = segs[i];
        let n1 = rings[r1].len();
        for &(c, d, r2, e2) in &segs[i + 1..] {
            // Adjacent edges in the same ring share an endpoint by construction.
            if r1 == r2 && (e2 == (e1 + 1) % n1 || e1 == (e2 + 1) % n1) {
                continue;
            }
            if let Some(p) = seg_touch_or_intersection(a, b, c, d) {
                hits.push(p);
            }
        }
    }
    hits
}

/// Exact horizontal-slab trapezoidation for self-intersecting or mutually-intersecting
/// contours. Evaluates the exact Direct2D fill rule (`ALTERNATE` or `WINDING`, matching
/// `point_in_subpaths`) on every crossing-free horizontal strip.
fn tessellate_scanline_slabs(
    rings: &[Vec<(f32, f32)>],
    intersections: &[(f32, f32)],
    fill_mode: u32,
    out: &mut Vec<D2D1_TRIANGLE>,
) {
    let mut ys: Vec<f64> = Vec::new();
    for pts in rings {
        for &(_, y) in pts {
            ys.push(y as f64);
        }
    }
    for &(_, y) in intersections {
        ys.push(y as f64);
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    let mut unique_ys: Vec<f64> = Vec::with_capacity(ys.len());
    for y in ys {
        if unique_ys.last().map_or(true, |&prev| (y - prev).abs() > 1e-5) {
            unique_ys.push(y);
        }
    }
    if unique_ys.len() < 2 {
        return;
    }

    let push_tri = |out: &mut Vec<D2D1_TRIANGLE>, a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        if poly_cross(a, b, c).abs() > 1e-8 {
            out.push(D2D1_TRIANGLE {
                point1: D2D1_POINT_2F { x: a.0, y: a.1 },
                point2: D2D1_POINT_2F { x: b.0, y: b.1 },
                point3: D2D1_POINT_2F { x: c.0, y: c.1 },
            });
        }
    };

    // (x_mid, x_lo, x_hi, winding_dir)
    let mut crossings: Vec<(f64, f64, f64, i32)> = Vec::new();
    for pair in unique_ys.windows(2) {
        let y_lo = pair[0];
        let y_hi = pair[1];
        if y_hi - y_lo <= 1e-6 {
            continue;
        }
        let y_mid = 0.5 * (y_lo + y_hi);
        crossings.clear();
        for pts in rings {
            let n = pts.len();
            for i in 0..n {
                let (x0, y0) = (pts[i].0 as f64, pts[i].1 as f64);
                let (x1, y1) = (pts[(i + 1) % n].0 as f64, pts[(i + 1) % n].1 as f64);
                if (y0 <= y_mid && y1 > y_mid) || (y1 <= y_mid && y0 > y_mid) {
                    let inv_dy = 1.0 / (y1 - y0);
                    let dx = x1 - x0;
                    let x_lo = x0 + (y_lo - y0) * inv_dy * dx;
                    let x_mid = x0 + (y_mid - y0) * inv_dy * dx;
                    let x_hi = x0 + (y_hi - y0) * inv_dy * dx;
                    let dir = if y1 > y0 { 1 } else { -1 };
                    crossings.push((x_mid, x_lo, x_hi, dir));
                }
            }
        }
        crossings.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.total_cmp(&b.2))
        });
        let mut winding = 0i32;
        let y_lo_f = y_lo as f32;
        let y_hi_f = y_hi as f32;
        for idx in 0..crossings.len().saturating_sub(1) {
            let (_, xl0, xh0, dir) = crossings[idx];
            let (_, xl1, xh1, _) = crossings[idx + 1];
            winding += dir;
            let filled = if fill_mode == D2D1_FILL_MODE_WINDING {
                winding != 0
            } else {
                (winding & 1) != 0
            };
            if !filled {
                continue;
            }
            let bl = (xl0 as f32, y_lo_f);
            let br = (xl1 as f32, y_lo_f);
            let tr = (xh1 as f32, y_hi_f);
            let tl = (xh0 as f32, y_hi_f);
            push_tri(out, bl, br, tr);
            push_tri(out, bl, tr, tl);
        }
    }
}

/// Resolve all filled contours under `fill_mode` (`D2D1_FILL_MODE_ALTERNATE` or
/// `D2D1_FILL_MODE_WINDING`), bridge holes into their enclosing outer contours, and
/// emit triangles covering the exact filled region.
fn tessellate_flattened(fg: &FlattenedGeometry, out: &mut Vec<D2D1_TRIANGLE>) {
    let mut raw_rings: Vec<Vec<(f32, f32)>> = Vec::new();
    for sp in &fg.subpaths {
        if !sp.filled || sp.points.len() < 3 {
            continue;
        }
        let pts = clean_ring(&sp.points);
        if pts.len() >= 3 {
            raw_rings.push(pts);
        }
    }
    if raw_rings.is_empty() {
        return;
    }

    // If any contours self-intersect (e.g. a zero-signed-area bowtie) or cross one another,
    // decompose via exact horizontal slabs under `fg.fill_mode` BEFORE discarding zero-area rings.
    let intersections = collect_edge_intersections(&raw_rings);
    if !intersections.is_empty() {
        tessellate_scanline_slabs(&raw_rings, &intersections, fg.fill_mode, out);
        return;
    }

    struct Ring {
        pts: Vec<(f32, f32)>,
        area2: f64,
        abs_area: f64,
        winding_sign: i32,
        probe: (f32, f32),
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Role {
        Outer,
        Hole,
        Redundant,
    }

    let mut rings: Vec<Ring> = Vec::new();
    for pts in raw_rings {
        let area2 = poly_signed_area2(&pts);
        if area2.abs() < 1e-8 {
            continue;
        }
        let probe = ring_interior_point(&pts);
        rings.push(Ring {
            pts,
            area2,
            abs_area: area2.abs(),
            winding_sign: if area2 > 0.0 { 1 } else { -1 },
            probe,
        });
    }
    if rings.is_empty() {
        return;
    }

    // Fast path: single contour has no hole interactions.
    if rings.len() == 1 {
        let mut pts = rings.pop().unwrap().pts;
        if poly_signed_area2(&pts) < 0.0 {
            pts.reverse();
        }
        if !triangulate_ccw_polygon(&pts, out) {
            tessellate_scanline_slabs(&[pts], &[], fg.fill_mode, out);
        }
        return;
    }

    // Build containment lists: containers[i] = indices of strictly larger rings enclosing ring i.
    let m = rings.len();
    let mut containers: Vec<Vec<usize>> = vec![Vec::new(); m];
    for i in 0..m {
        let p = rings[i].probe;
        for j in 0..m {
            if i == j || rings[j].abs_area <= rings[i].abs_area {
                continue;
            }
            if point_in_ring(p.0, p.1, &rings[j].pts) {
                containers[i].push(j);
            }
        }
    }

    // Classify every ring under the active Direct2D fill rule (matching `point_in_subpaths`).
    let mut roles = vec![Role::Redundant; m];
    for i in 0..m {
        if fg.fill_mode == D2D1_FILL_MODE_WINDING {
            let outside_w: i32 = containers[i].iter().map(|&j| rings[j].winding_sign).sum();
            let inside_w = outside_w + rings[i].winding_sign;
            roles[i] = if outside_w == 0 && inside_w != 0 {
                Role::Outer
            } else if outside_w != 0 && inside_w == 0 {
                Role::Hole
            } else {
                Role::Redundant
            };
        } else {
            roles[i] = if containers[i].len() % 2 == 0 {
                Role::Outer
            } else {
                Role::Hole
            };
        }
    }

    // Attach each hole to its immediate (smallest-area) enclosing Outer ring.
    let mut holes_of: Vec<Vec<usize>> = vec![Vec::new(); m];
    for i in 0..m {
        if roles[i] != Role::Hole {
            continue;
        }
        if let Some(&parent) = containers[i]
            .iter()
            .filter(|&&j| roles[j] == Role::Outer)
            .min_by(|&&a, &&b| rings[a].abs_area.total_cmp(&rings[b].abs_area))
        {
            holes_of[parent].push(i);
        }
    }

    // Triangulate each Outer ring together with its immediate holes.
    for i in 0..m {
        if roles[i] != Role::Outer {
            continue;
        }
        let mut outer = rings[i].pts.clone();
        if rings[i].area2 < 0.0 {
            outer.reverse(); // CCW
        }
        let mut holes: Vec<Vec<(f32, f32)>> = Vec::with_capacity(holes_of[i].len());
        for &h_idx in &holes_of[i] {
            let mut h = rings[h_idx].pts.clone();
            if rings[h_idx].area2 > 0.0 {
                h.reverse(); // CW
            }
            holes.push(h);
        }
        let combined = if holes.is_empty() {
            outer
        } else {
            splice_holes_into_outer(outer, holes)
        };
        if !triangulate_ccw_polygon(&combined, out) {
            let mut comp: Vec<Vec<(f32, f32)>> = Vec::with_capacity(1 + holes_of[i].len());
            comp.push(rings[i].pts.clone());
            for &h_idx in &holes_of[i] {
                comp.push(rings[h_idx].pts.clone());
            }
            tessellate_scanline_slabs(&comp, &[], D2D1_FILL_MODE_ALTERNATE, out);
        }
    }
}

pub(super) unsafe extern "win64" fn geom_tessellate(
    this: PGeom,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return E_POINTER;
    }
    let vtbl = (sink as *const *const usize).read_unaligned();
    if vtbl.is_null() {
        return E_INVALIDARG;
    }
    let fn_add_triangles = vtbl.add(3).read_unaligned();
    if fn_add_triangles == 0 {
        return E_INVALIDARG;
    }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.1));
    let mut triangles = Vec::new();
    tessellate_flattened(&fg, &mut triangles);
    if !triangles.is_empty() {
        crate::call_guest8(
            fn_add_triangles,
            sink as u64,
            triangles.as_ptr() as u64,
            triangles.len() as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
    S_OK
}
crate::win64_bridge!(fn geom_tessellate(PGeom, *const D2D1_MATRIX_3X2_F, f32, *mut c_void) -> HRESULT);

/// Exact 2D scanline-slab boolean decomposition of two flattened geometries under
/// `D2D1_COMBINE_MODE_{UNION, INTERSECT, XOR, EXCLUDE}`.
/// Each emitted trapezoid is `(bl, br, tr, tl)` in CCW order (`y_lo < y_hi`, `xl0 <= xl1`, `xh0 <= xh1`).
fn boolean_slabs(a: &FlattenedGeometry, b: &FlattenedGeometry, mode: u32) -> Vec<[(f32, f32); 4]> {
    let extract_rings = |fg: &FlattenedGeometry| -> Vec<Vec<(f32, f32)>> {
        fg.subpaths
            .iter()
            .filter(|sp| sp.filled && sp.points.len() >= 3)
            .map(|sp| clean_ring(&sp.points))
            .filter(|pts| pts.len() >= 3)
            .collect()
    };
    let rings_a = extract_rings(a);
    let rings_b = extract_rings(b);
    if rings_a.is_empty() && rings_b.is_empty() {
        return Vec::new();
    }
    let mut all_rings = Vec::with_capacity(rings_a.len() + rings_b.len());
    all_rings.extend(rings_a.iter().cloned());
    all_rings.extend(rings_b.iter().cloned());
    let intersections = collect_edge_intersections(&all_rings);

    let mut ys: Vec<f64> = Vec::new();
    for pts in &all_rings {
        for &(_, y) in pts {
            ys.push(y as f64);
        }
    }
    for &(_, y) in &intersections {
        ys.push(y as f64);
    }
    ys.sort_by(|x, y| x.total_cmp(y));
    let mut unique_ys: Vec<f64> = Vec::with_capacity(ys.len());
    for y in ys {
        if unique_ys.last().map_or(true, |&prev| (y - prev).abs() > 1e-5) {
            unique_ys.push(y);
        }
    }
    if unique_ys.len() < 2 {
        return Vec::new();
    }

    let mut out = Vec::new();
    // (x_mid, x_lo, x_hi, delta_a, delta_b)
    let mut crossings: Vec<(f64, f64, f64, i32, i32)> = Vec::new();
    for pair in unique_ys.windows(2) {
        let y_lo = pair[0];
        let y_hi = pair[1];
        if y_hi - y_lo <= 1e-6 {
            continue;
        }
        let y_mid = 0.5 * (y_lo + y_hi);
        crossings.clear();
        let mut push_rings = |rings: &[Vec<(f32, f32)>], is_a: bool| {
            for pts in rings {
                let n = pts.len();
                for i in 0..n {
                    let (x0, y0) = (pts[i].0 as f64, pts[i].1 as f64);
                    let (x1, y1) = (pts[(i + 1) % n].0 as f64, pts[(i + 1) % n].1 as f64);
                    if (y0 <= y_mid && y1 > y_mid) || (y1 <= y_mid && y0 > y_mid) {
                        let inv_dy = 1.0 / (y1 - y0);
                        let dx = x1 - x0;
                        let x_lo = x0 + (y_lo - y0) * inv_dy * dx;
                        let x_mid = x0 + (y_mid - y0) * inv_dy * dx;
                        let x_hi = x0 + (y_hi - y0) * inv_dy * dx;
                        let dir = if y1 > y0 { 1 } else { -1 };
                        crossings.push((x_mid, x_lo, x_hi, if is_a { dir } else { 0 }, if is_a { 0 } else { dir }));
                    }
                }
            }
        };
        push_rings(&rings_a, true);
        push_rings(&rings_b, false);
        crossings.sort_by(|u, v| {
            u.0.total_cmp(&v.0)
                .then_with(|| u.1.total_cmp(&v.1))
                .then_with(|| u.2.total_cmp(&v.2))
        });

        let mut wa = 0i32;
        let mut wb = 0i32;
        let mut active: Option<(f64, f64, f64, f64)> = None; // (xl_start, xh_start, xl_end, xh_end)
        let y_lo_f = y_lo as f32;
        let y_hi_f = y_hi as f32;

        let flush_active = |act: &mut Option<(f64, f64, f64, f64)>, out: &mut Vec<[(f32, f32); 4]>| {
            if let Some((xl0, xh0, xl1, xh1)) = act.take() {
                let w_avg = 0.5 * ((xl1 - xl0) + (xh1 - xh0));
                if w_avg > 1e-6 {
                    out.push([
                        (xl0 as f32, y_lo_f),
                        (xl1 as f32, y_lo_f),
                        (xh1 as f32, y_hi_f),
                        (xh0 as f32, y_hi_f),
                    ]);
                }
            }
        };

        for idx in 0..crossings.len().saturating_sub(1) {
            let (_, xl0, xh0, da, db) = crossings[idx];
            let (_, xl1, xh1, _, _) = crossings[idx + 1];
            wa += da;
            wb += db;
            let in_a = if a.fill_mode == D2D1_FILL_MODE_WINDING { wa != 0 } else { (wa & 1) != 0 };
            let in_b = if b.fill_mode == D2D1_FILL_MODE_WINDING { wb != 0 } else { (wb & 1) != 0 };
            let filled = match mode {
                D2D1_COMBINE_MODE_UNION => in_a || in_b,
                D2D1_COMBINE_MODE_INTERSECT => in_a && in_b,
                D2D1_COMBINE_MODE_XOR => in_a ^ in_b,
                D2D1_COMBINE_MODE_EXCLUDE => in_a && !in_b,
                _ => in_a || in_b,
            };
            if filled {
                if let Some((_, _, ref mut cur_xl1, ref mut cur_xh1)) = active {
                    if (xl0 - *cur_xl1).abs() <= 1e-4 && (xh0 - *cur_xh1).abs() <= 1e-4 {
                        *cur_xl1 = xl1;
                        *cur_xh1 = xh1;
                        continue;
                    }
                }
                flush_active(&mut active, &mut out);
                active = Some((xl0, xh0, xl1, xh1));
            } else {
                flush_active(&mut active, &mut out);
            }
        }
        flush_active(&mut active, &mut out);
    }
    out
}

fn trapezoids_area(traps: &[[(f32, f32); 4]]) -> f64 {
    let mut area = 0.0f64;
    for t in traps {
        let h = (t[2].1 as f64 - t[0].1 as f64).abs();
        let w_bot = (t[1].0 as f64 - t[0].0 as f64).abs();
        let w_top = (t[2].0 as f64 - t[3].0 as f64).abs();
        area += 0.5 * (w_bot + w_top) * h;
    }
    area
}

/// Converts a set of non-overlapping horizontal trapezoids into clean closed boundary polygons by
/// cancelling shared horizontal seam edges across adjacent slabs and walking directed loops.
fn trapezoids_to_subpaths(traps: &[[(f32, f32); 4]]) -> Vec<SubPath> {
    if traps.is_empty() {
        return Vec::new();
    }
    const Q: f64 = 10_000.0; // 1e-4 coordinate quantization for exact seam matching
    let quant = |v: f32| -> i64 { (v as f64 * Q).round() as i64 };
    let qpt = |p: (f32, f32)| -> (i64, i64) { (quant(p.0), quant(p.1)) };

    // Group horizontal edges by quantized y: (x_min, x_max, dir: +1 for bl->br, -1 for tr->tl).
    let mut horiz_by_y: std::collections::BTreeMap<i64, Vec<(i64, i64, i32)>> = std::collections::BTreeMap::new();
    let mut directed_edges: Vec<((i64, i64), (i64, i64))> = Vec::new();

    for t in traps {
        let bl = qpt(t[0]);
        let br = qpt(t[1]);
        let tr = qpt(t[2]);
        let tl = qpt(t[3]);
        if bl.0 < br.0 {
            horiz_by_y.entry(bl.1).or_default().push((bl.0, br.0, 1));
        }
        if tl.0 < tr.0 {
            horiz_by_y.entry(tr.1).or_default().push((tl.0, tr.0, -1));
        }
        if br != tr {
            directed_edges.push((br, tr));
        }
        if tl != bl {
            directed_edges.push((tl, bl));
        }
    }

    // Split horizontal edges at every X coordinate on the same Y and cancel opposing pairs.
    for (y, segs) in horiz_by_y {
        let mut xs: Vec<i64> = Vec::with_capacity(segs.len() * 2);
        for &(x0, x1, _) in &segs {
            xs.push(x0);
            xs.push(x1);
        }
        xs.sort_unstable();
        xs.dedup();
        for w in xs.windows(2) {
            let xa = w[0];
            let xb = w[1];
            if xa >= xb {
                continue;
            }
            let mut net = 0i32;
            for &(x0, x1, dir) in &segs {
                if x0 <= xa && x1 >= xb {
                    net += dir;
                }
            }
            if net > 0 {
                for _ in 0..net {
                    directed_edges.push(((xa, y), (xb, y)));
                }
            } else if net < 0 {
                for _ in 0..(-net) {
                    directed_edges.push(((xb, y), (xa, y)));
                }
            }
        }
    }

    // Build adjacency map and trace closed cycles.
    let mut adj: std::collections::HashMap<(i64, i64), Vec<(i64, i64)>> = std::collections::HashMap::new();
    for (u, v) in &directed_edges {
        adj.entry(*u).or_default().push(*v);
    }

    let mut loops: Vec<SubPath> = Vec::new();
    let mut keys: Vec<(i64, i64)> = adj.keys().copied().collect();
    keys.sort_unstable();

    let mut ok_all_closed = true;
    for start in keys {
        loop {
            let next_opt = adj.get_mut(&start).and_then(|v| v.pop());
            let Some(mut cur) = next_opt else { break };
            let mut ring_q = vec![start];
            let mut guard = 0usize;
            while cur != start && guard <= directed_edges.len() + 2 {
                ring_q.push(cur);
                guard += 1;
                if let Some(nxt) = adj.get_mut(&cur).and_then(|v| v.pop()) {
                    cur = nxt;
                } else {
                    ok_all_closed = false;
                    break;
                }
            }
            if cur != start {
                ok_all_closed = false;
                break;
            }
            // Simplify consecutive collinear vertices on the closed ring.
            let mut pts: Vec<(f32, f32)> = ring_q.into_iter().map(|(qx, qy)| ((qx as f64 / Q) as f32, (qy as f64 / Q) as f32)).collect();
            let mut changed = true;
            while changed && pts.len() >= 3 {
                changed = false;
                let mut simp = Vec::with_capacity(pts.len());
                let m = pts.len();
                for i in 0..m {
                    let prev = pts[(i + m - 1) % m];
                    let curr = pts[i];
                    let next = pts[(i + 1) % m];
                    if poly_cross(prev, curr, next).abs() < 1e-4 {
                        changed = true;
                    } else {
                        simp.push(curr);
                    }
                }
                pts = simp;
            }
            if pts.len() >= 3 {
                loops.push(SubPath { points: pts, closed: true, filled: true });
            }
        }
    }

    if ok_all_closed && !loops.is_empty() {
        loops
    } else {
        // Fallback: emit non-overlapping closed trapezoid quads directly (exact area & containment).
        traps
            .iter()
            .filter_map(|t| {
                let pts = clean_ring(t);
                (pts.len() >= 3).then_some(SubPath { points: pts, closed: true, filled: true })
            })
            .collect()
    }
}

pub(super) unsafe extern "win64" fn geom_combine(
    this: PGeom,
    other: *mut c_void,
    mode: u32,
    other_xform: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || other.is_null() || sink.is_null() { return E_POINTER; }
    if mode > D2D1_COMBINE_MODE_EXCLUDE { return E_INVALIDARG; }
    let Some(og) = geometry_from_ptr(other) else { return E_INVALIDARG; };
    let om = (!other_xform.is_null()).then(|| other_xform.read_unaligned());
    let a = ComObj::inner(this).flatten(None, tol.max(0.25));
    let b = og.flatten(om.as_ref(), tol.max(0.25));
    let traps = boolean_slabs(&a, &b, mode);
    let polys = trapezoids_to_subpaths(&traps);
    stream_subpaths_to_sink_with_mode(&polys, D2D1_FILL_MODE_ALTERNATE, sink)
}
crate::win64_bridge!(fn geom_combine(PGeom, *mut c_void, u32, *const D2D1_MATRIX_3X2_F, f32, *mut c_void) -> HRESULT);

pub(super) unsafe extern "win64" fn geom_outline(
    this: PGeom,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.25));
    let empty = FlattenedGeometry { subpaths: Vec::new(), fill_mode: D2D1_FILL_MODE_ALTERNATE };
    let traps = boolean_slabs(&fg, &empty, D2D1_COMBINE_MODE_UNION);
    let polys = trapezoids_to_subpaths(&traps);
    stream_subpaths_to_sink_with_mode(&polys, D2D1_FILL_MODE_ALTERNATE, sink)
}
crate::win64_bridge!(fn geom_outline(PGeom, *const D2D1_MATRIX_3X2_F, f32, *mut c_void) -> HRESULT);

pub(super) unsafe extern "win64" fn geom_compute_area(
    this: PGeom,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    out_area: *mut f32,
) -> HRESULT {
    if this.is_null() || out_area.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.1));
    let mut tris = Vec::new();
    tessellate_flattened(&fg, &mut tris);
    let mut area = 0.0f64;
    for t in &tris {
        let ax = (t.point2.x - t.point1.x) as f64;
        let ay = (t.point2.y - t.point1.y) as f64;
        let bx = (t.point3.x - t.point1.x) as f64;
        let by = (t.point3.y - t.point1.y) as f64;
        area += 0.5 * (ax * by - ay * bx).abs();
    }
    out_area.write_unaligned(area as f32);
    S_OK
}
crate::win64_bridge!(fn geom_compute_area(PGeom, *const D2D1_MATRIX_3X2_F, f32, *mut f32) -> HRESULT);

pub(super) unsafe extern "win64" fn geom_compute_length(
    this: PGeom,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    out_len: *mut f32,
) -> HRESULT {
    if this.is_null() || out_len.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.1));
    let mut total = 0.0f32;
    for sp in &fg.subpaths {
        let n = sp.points.len();
        if n < 2 { continue; }
        let segs = if sp.closed { n } else { n - 1 };
        for i in 0..segs {
            let (x0, y0) = sp.points[i];
            let (x1, y1) = sp.points[(i + 1) % n];
            total += (x1 - x0).hypot(y1 - y0);
        }
    }
    out_len.write_unaligned(total);
    S_OK
}
crate::win64_bridge!(fn geom_compute_length(PGeom, *const D2D1_MATRIX_3X2_F, f32, *mut f32) -> HRESULT);

unsafe extern "win64" fn geom_compute_pt_at_len(
    this: PGeom,
    target_len: f32,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    out_pt: *mut D2D1_POINT_2F,
    out_tan: *mut D2D1_POINT_2F,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(m.as_ref(), tol.max(0.1));
    let mut rem = target_len.max(0.0);
    let mut last_pt = D2D1_POINT_2F::default();
    let mut last_tan = D2D1_POINT_2F { x: 1.0, y: 0.0 };
    for sp in &fg.subpaths {
        let n = sp.points.len();
        if n < 2 { continue; }
        let segs = if sp.closed { n } else { n - 1 };
        for i in 0..segs {
            let (x0, y0) = sp.points[i];
            let (x1, y1) = sp.points[(i + 1) % n];
            let l = (x1 - x0).hypot(y1 - y0);
            if l < 1e-6 { continue; }
            let tx = (x1 - x0) / l;
            let ty = (y1 - y0) / l;
            if rem <= l {
                if !out_pt.is_null() {
                    out_pt.write_unaligned(D2D1_POINT_2F { x: x0 + tx * rem, y: y0 + ty * rem });
                }
                if !out_tan.is_null() {
                    out_tan.write_unaligned(D2D1_POINT_2F { x: tx, y: ty });
                }
                return S_OK;
            }
            rem -= l;
            last_pt = D2D1_POINT_2F { x: x1, y: y1 };
            last_tan = D2D1_POINT_2F { x: tx, y: ty };
        }
    }
    if !out_pt.is_null() { out_pt.write_unaligned(last_pt); }
    if !out_tan.is_null() { out_tan.write_unaligned(last_tan); }
    S_OK
}
crate::win64_bridge!(fn geom_compute_pt_at_len(
    PGeom, f32, *const D2D1_MATRIX_3X2_F, f32, *mut D2D1_POINT_2F, *mut D2D1_POINT_2F
) -> HRESULT);

unsafe extern "win64" fn geom_widen(
    this: PGeom,
    stroke_w: f32,
    stroke_style: *mut c_void,
    world: *const D2D1_MATRIX_3X2_F,
    tol: f32,
    sink: *mut c_void,
) -> HRESULT {
    if this.is_null() || sink.is_null() { return E_POINTER; }
    let m = (!world.is_null()).then(|| world.read_unaligned());
    let fg = ComObj::inner(this).flatten(None, tol.max(0.1));
    let widened = expand_strokes(&fg.subpaths, stroke_w, stroke_style_from_ptr(stroke_style));
    let final_polys = if let Some(ref mat) = m { transform_subpaths(&widened, mat) } else { widened };
    stream_subpaths_to_sink(&final_polys, sink)
}
crate::win64_bridge!(fn geom_widen(
    PGeom, f32, *mut c_void, *const D2D1_MATRIX_3X2_F, f32, *mut c_void
) -> HRESULT);

macro_rules! geom_base_slots {
    () => {
        [
            geom_qi as *const () as usize,
            com_add_ref::<GeometryInner> as *const () as usize,
            com_release::<GeometryInner> as *const () as usize,
            geom_get_factory as *const () as usize,
            geom_get_bounds as *const () as usize,
            crate::bridge_entry!(geom_get_widened_bounds) as usize,
            crate::bridge_entry!(geom_stroke_contains_pt) as usize,
            crate::bridge_entry!(geom_fill_contains_pt) as usize,
            crate::bridge_entry!(geom_compare) as usize,
            crate::bridge_entry!(geom_simplify) as usize,
            crate::bridge_entry!(geom_tessellate) as usize,
            crate::bridge_entry!(geom_combine) as usize,
            crate::bridge_entry!(geom_outline) as usize,
            crate::bridge_entry!(geom_compute_area) as usize,
            crate::bridge_entry!(geom_compute_length) as usize,
            crate::bridge_entry!(geom_compute_pt_at_len) as usize,
            crate::bridge_entry!(geom_widen) as usize,
        ]
    };
}

// Subclass-specific slots (17+)
unsafe extern "win64" fn rect_geom_get_rect(this: PGeom, out: *mut D2D1_RECT_F) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::Rect(r) = ComObj::inner(this).kind { out.write_unaligned(r); }
}
pub(super) fn rect_geom_vtbl() -> *const usize {
    static V: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 18];
        t[..17].copy_from_slice(&b);
        t[17] = rect_geom_get_rect as *const () as usize;
        t
    })
}

unsafe extern "win64" fn rrect_geom_get_rrect(this: PGeom, out: *mut D2D1_ROUNDED_RECT) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::RoundedRect(r) = ComObj::inner(this).kind { out.write_unaligned(r); }
}
pub(super) fn rounded_rect_geom_vtbl() -> *const usize {
    static V: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 18];
        t[..17].copy_from_slice(&b);
        t[17] = rrect_geom_get_rrect as *const () as usize;
        t
    })
}

unsafe extern "win64" fn ellipse_geom_get_ellipse(this: PGeom, out: *mut D2D1_ELLIPSE) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::Ellipse(e) = ComObj::inner(this).kind { out.write_unaligned(e); }
}
pub(super) fn ellipse_geom_vtbl() -> *const usize {
    static V: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 18];
        t[..17].copy_from_slice(&b);
        t[17] = ellipse_geom_get_ellipse as *const () as usize;
        t
    })
}

unsafe extern "win64" fn ggroup_get_fill_mode(this: PGeom) -> u32 {
    if this.is_null() { return 0; }
    if let GeometryKind::Group { fill_mode, .. } = ComObj::inner(this).kind { fill_mode } else { 0 }
}
unsafe extern "win64" fn ggroup_get_count(this: PGeom) -> u32 {
    if this.is_null() { return 0; }
    if let GeometryKind::Group { ref children, .. } = ComObj::inner(this).kind { children.len() as u32 } else { 0 }
}
unsafe extern "win64" fn ggroup_get_geoms(this: PGeom, out: *mut *mut c_void, count: u32) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::Group { ref children, .. } = ComObj::inner(this).kind {
        for i in 0..(count as usize).min(children.len()) {
            com_call_add_ref(children[i].as_ptr());
            out.add(i).write_unaligned(children[i].as_ptr());
        }
    }
}
pub(super) fn geom_group_vtbl() -> *const usize {
    static V: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 20];
        t[..17].copy_from_slice(&b);
        t[17] = ggroup_get_fill_mode as *const () as usize;
        t[18] = ggroup_get_count as *const () as usize;
        t[19] = ggroup_get_geoms as *const () as usize;
        t
    })
}

unsafe extern "win64" fn tgeom_get_source(this: PGeom, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::Transformed { ref source, .. } = ComObj::inner(this).kind {
        com_call_add_ref(source.as_ptr());
        out.write_unaligned(source.as_ptr());
    }
}
unsafe extern "win64" fn tgeom_get_transform(this: PGeom, out: *mut D2D1_MATRIX_3X2_F) {
    if this.is_null() || out.is_null() { return; }
    if let GeometryKind::Transformed { transform, .. } = ComObj::inner(this).kind {
        out.write_unaligned(transform);
    }
}
pub(super) fn transformed_geom_vtbl() -> *const usize {
    static V: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 19];
        t[..17].copy_from_slice(&b);
        t[17] = tgeom_get_source as *const () as usize;
        t[18] = tgeom_get_transform as *const () as usize;
        t
    })
}

pub(super) unsafe extern "win64" fn path_geom_open(this: PGeom, out_sink: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out_sink.is_null() { return E_POINTER; }
    let GeometryKind::Path(ref pd) = ComObj::inner(this).kind else { return E_INVALIDARG; };
    let sink = ComObj::new(
        geom_sink_vtbl(),
        GeometrySinkInner {
            state: Mutex::new(GeometrySinkState {
                path: Arc::clone(pd),
                fill_mode: D2D1_FILL_MODE_ALTERNATE,
                figures: Vec::new(),
                current: None,
                closed: false,
            }),
        },
    );
    out_sink.write_unaligned(sink as *mut c_void);
    S_OK
}
unsafe extern "win64" fn path_geom_stream(this: PGeom, sink: *mut c_void) -> HRESULT {
    if this.is_null() || sink.is_null() { return E_POINTER; }
    let GeometryKind::Path(ref pd) = ComObj::inner(this).kind else { return E_INVALIDARG; };
    let vtbl = (sink as *const *const usize).read_unaligned();
    if vtbl.is_null() { return E_INVALIDARG; }
    let fn_set_fm = vtbl.add(3).read_unaligned();
    let fn_begin = vtbl.add(5).read_unaligned();
    let fn_lines = vtbl.add(6).read_unaligned();
    let fn_beziers = vtbl.add(7).read_unaligned();
    let fn_end = vtbl.add(8).read_unaligned();
    let fn_quad = vtbl.add(12).read_unaligned();
    let fn_arc = vtbl.add(14).read_unaligned();

    let snapshot = pd.lock().unwrap().clone();
    if fn_set_fm != 0 {
        crate::call_guest8(fn_set_fm, sink as u64, snapshot.fill_mode as u64, 0, 0, 0, 0, 0, 0);
    }
    for fig in &snapshot.figures {
        let fig_begin = if fig.filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
        crate::call_guest8(fn_begin, sink as u64, fig.start.to_u64(), fig_begin as u64, 0, 0, 0, 0, 0);
        for seg in &fig.segments {
            match seg {
                PathSegment::Line(p) => {
                    if fn_lines != 0 {
                        crate::call_guest8(fn_lines, sink as u64, p as *const D2D1_POINT_2F as u64, 1, 0, 0, 0, 0, 0);
                    }
                }
                PathSegment::Cubic(b) => {
                    if fn_beziers != 0 {
                        crate::call_guest8(fn_beziers, sink as u64, b as *const D2D1_BEZIER_SEGMENT as u64, 1, 0, 0, 0, 0, 0);
                    }
                }
                PathSegment::Quad(q) => {
                    if fn_quad != 0 {
                        crate::call_guest8(fn_quad, sink as u64, q as *const D2D1_QUADRATIC_BEZIER_SEGMENT as u64, 0, 0, 0, 0, 0, 0);
                    }
                }
                PathSegment::Arc(a) => {
                    if fn_arc != 0 {
                        crate::call_guest8(fn_arc, sink as u64, a as *const D2D1_ARC_SEGMENT as u64, 0, 0, 0, 0, 0, 0);
                    }
                }
            }
        }
        let fig_end = if fig.closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN };
        crate::call_guest8(fn_end, sink as u64, fig_end as u64, 0, 0, 0, 0, 0, 0);
    }
    S_OK
}
unsafe extern "win64" fn path_geom_seg_count(this: PGeom, count: *mut u32) -> HRESULT {
    if this.is_null() || count.is_null() { return E_POINTER; }
    let GeometryKind::Path(ref pd) = ComObj::inner(this).kind else { return E_INVALIDARG; };
    let n: usize = pd.lock().unwrap().figures.iter().map(|f| f.segments.len()).sum();
    count.write_unaligned(n as u32);
    S_OK
}
unsafe extern "win64" fn path_geom_fig_count(this: PGeom, count: *mut u32) -> HRESULT {
    if this.is_null() || count.is_null() { return E_POINTER; }
    let GeometryKind::Path(ref pd) = ComObj::inner(this).kind else { return E_INVALIDARG; };
    count.write_unaligned(pd.lock().unwrap().figures.len() as u32);
    S_OK
}
pub(super) fn path_geom_vtbl() -> *const usize {
    static V: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&V, || {
        let b = geom_base_slots!();
        let mut t = [0usize; 21];
        t[..17].copy_from_slice(&b);
        t[17] = path_geom_open as *const () as usize;
        t[18] = path_geom_stream as *const () as usize;
        t[19] = path_geom_seg_count as *const () as usize;
        t[20] = path_geom_fig_count as *const () as usize;
        t
    })
}

// ============================================================================
// ID2D1Layer (5), ID2D1DrawingStateBlock (8), ID2D1Mesh (5)
// ============================================================================

type PLayer = *mut ComObj<LayerInner>;
unsafe extern "win64" fn layer_qi(this: PLayer, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_LAYER])
}
unsafe extern "win64" fn layer_get_factory(this: PLayer, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let f = ComObj::inner(this).factory.as_ptr();
    com_call_add_ref(f);
    out.write_unaligned(f);
}
unsafe extern "win64" fn layer_get_size(this: PLayer, ret: *mut D2D1_SIZE_F) -> *mut D2D1_SIZE_F {
    let sz = if this.is_null() { D2D1_SIZE_F::default() } else { ComObj::inner(this).size };
    if !ret.is_null() { ret.write_unaligned(sz); }
    ret
}
pub(super) fn layer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            layer_qi as *const () as usize,
            com_add_ref::<LayerInner> as *const () as usize,
            com_release::<LayerInner> as *const () as usize,
            layer_get_factory as *const () as usize,
            layer_get_size as *const () as usize,
        ]
    })
}

type PStateBlock = *mut ComObj<DrawingStateBlockInner>;
unsafe extern "win64" fn dsb_qi(this: PStateBlock, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_DRAWING_STATE_BLOCK])
}
unsafe extern "win64" fn dsb_get_factory(this: PStateBlock, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let f = ComObj::inner(this).factory.as_ptr();
    com_call_add_ref(f);
    out.write_unaligned(f);
}
unsafe extern "win64" fn dsb_get_desc(this: PStateBlock, out: *mut D2D1_DRAWING_STATE_DESCRIPTION) {
    if this.is_null() || out.is_null() { return; }
    out.write_unaligned(ComObj::inner(this).state.lock().unwrap().0);
}
unsafe extern "win64" fn dsb_set_desc(this: PStateBlock, desc: *const D2D1_DRAWING_STATE_DESCRIPTION) {
    if this.is_null() || desc.is_null() { return; }
    ComObj::inner(this).state.lock().unwrap().0 = desc.read_unaligned();
}
unsafe extern "win64" fn dsb_set_text_params(this: PStateBlock, rp: *mut c_void) {
    if this.is_null() { return; }
    ComObj::inner(this).state.lock().unwrap().1 = ComPtr::retain(rp);
}
unsafe extern "win64" fn dsb_get_text_params(this: PStateBlock, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let guard = ComObj::inner(this).state.lock().unwrap();
    if let Some(ref p) = guard.1 {
        com_call_add_ref(p.as_ptr());
        out.write_unaligned(p.as_ptr());
    } else {
        write_null_out(out);
    }
}
pub(super) fn drawing_state_block_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dsb_qi as *const () as usize,
            com_add_ref::<DrawingStateBlockInner> as *const () as usize,
            com_release::<DrawingStateBlockInner> as *const () as usize,
            dsb_get_factory as *const () as usize,
            dsb_get_desc as *const () as usize,
            dsb_set_desc as *const () as usize,
            dsb_set_text_params as *const () as usize,
            dsb_get_text_params as *const () as usize,
        ]
    })
}

struct TessellationSinkState {
    target: Arc<Mutex<Vec<D2D1_TRIANGLE>>>,
    staged: Vec<D2D1_TRIANGLE>,
    closed: bool,
}

struct TessellationSinkInner {
    state: Mutex<TessellationSinkState>,
}

type PTessSink = *mut ComObj<TessellationSinkInner>;

unsafe extern "win64" fn tsink_qi(this: PTessSink, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_TESSELLATION_SINK])
}
unsafe extern "win64" fn tsink_add_triangles(
    this: PTessSink,
    triangles: *const D2D1_TRIANGLE,
    count: u32,
) {
    if this.is_null() || triangles.is_null() || count == 0 {
        return;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if st.closed {
        return;
    }
    for i in 0..(count as usize) {
        st.staged.push(triangles.add(i).read_unaligned());
    }
}
unsafe extern "win64" fn tsink_close(this: PTessSink) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap();
    if st.closed {
        return S_OK;
    }
    st.closed = true;
    let staged = std::mem::take(&mut st.staged);
    let mut dst = st.target.lock().unwrap();
    *dst = staged;
    S_OK
}

fn tessellation_sink_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            tsink_qi as *const () as usize,
            com_add_ref::<TessellationSinkInner> as *const () as usize,
            com_release::<TessellationSinkInner> as *const () as usize,
            tsink_add_triangles as *const () as usize,
            tsink_close as *const () as usize,
        ]
    })
}

pub(super) type PMesh = *mut ComObj<MeshInner>;
unsafe extern "win64" fn mesh_qi(this: PMesh, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, riid, ppv, &[G_ID2D1_RESOURCE, G_ID2D1_MESH])
}
unsafe extern "win64" fn mesh_get_factory(this: PMesh, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() { return; }
    let f = ComObj::inner(this).factory.as_ptr();
    com_call_add_ref(f);
    out.write_unaligned(f);
}
pub(super) unsafe extern "win64" fn mesh_open(this: PMesh, sink: *mut *mut c_void) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::new(
        tessellation_sink_vtbl(),
        TessellationSinkInner {
            state: Mutex::new(TessellationSinkState {
                target: Arc::clone(&ComObj::inner(this).triangles),
                staged: Vec::new(),
                closed: false,
            }),
        },
    );
    sink.write_unaligned(obj as *mut c_void);
    S_OK
}
pub(super) fn mesh_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            mesh_qi as *const () as usize,
            com_add_ref::<MeshInner> as *const () as usize,
            com_release::<MeshInner> as *const () as usize,
            mesh_get_factory as *const () as usize,
            mesh_open as *const () as usize,
        ]
    })
}
