//! GDI+ path warp. ABI and Windows test cases from Wine 12.0-rc2,
//! dlls/gdiplus/{gdiplus.spec,graphicspath.c,tests/graphicspath.c} and
//! include/gdiplusflat.h. Copyright (C) 2007 Google (Evan Stade) and the
//! Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
//! Wine's implementation is a stub. The mapping below solves the
//! unit-square-to-quadrilateral equations directly.

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;

const PERSPECTIVE: u32 = 0;
const BILINEAR: u32 = 1;

// For each output coordinate use (a + b*u + c*v + d*u*v) / (1 + g*u + h*v).
// Bilinear warps have g=h=0. Projective ones have d=0. Three points
// determine a parallelogram, where all three coefficients d, g, h vanish.
struct Mapping {
    x: [f64; 4],
    y: [f64; 4],
    g: f64,
    h: f64,
}

impl Mapping {
    fn new(dest: &[GpPointF], mode: u32) -> Option<Self> {
        let [a, b, c, rest @ ..] = dest else {
            return None;
        };
        let (ax, ay) = (a.x as f64, a.y as f64);
        let (bx, by) = (b.x as f64, b.y as f64);
        let (cx, cy) = (c.x as f64, c.y as f64);
        let (mut g, mut h) = (0.0, 0.0);
        let (mut mixed_x, mut mixed_y) = (0.0, 0.0);
        if let Some(d) = rest.first() {
            let (dx, dy) = (d.x as f64, d.y as f64);
            if mode == BILINEAR {
                mixed_x = ax - bx - cx + dx;
                mixed_y = ay - by - cy + dy;
            } else {
                // Fix the fourth corner D. Solve the two equations
                // (D-B)*g + (D-C)*h = B+C-A-D for the shared denominator.
                let (px, py) = (dx - bx, dy - by);
                let (qx, qy) = (dx - cx, dy - cy);
                let (rx, ry) = (bx + cx - ax - dx, by + cy - ay - dy);
                let det = px * qy - py * qx;
                if det == 0.0 {
                    return None;
                }
                g = (rx * qy - ry * qx) / det;
                h = (px * ry - py * rx) / det;
                // A zero or sign change at a corner puts a pole inside
                // the source rectangle.
                if 1.0 + g <= 0.0 || 1.0 + h <= 0.0 || 1.0 + g + h <= 0.0 {
                    return None;
                }
            }
        }
        Some(Self {
            x: [ax, (1.0 + g) * bx - ax, (1.0 + h) * cx - ax, mixed_x],
            y: [ay, (1.0 + g) * by - ay, (1.0 + h) * cy - ay, mixed_y],
            g,
            h,
        })
    }

    fn project(&self, p: GpPointF, src: GpRectF, after: &[f32; 6]) -> Option<GpPointF> {
        let u = (p.x as f64 - src.x as f64) / src.width as f64;
        let v = (p.y as f64 - src.y as f64) / src.height as f64;
        let denominator = 1.0 + self.g * u + self.h * v;
        if denominator == 0.0 {
            return None;
        }
        let coord = |[a, b, c, d]: [f64; 4]| ((a + b * u + c * v + d * u * v) / denominator) as f32;
        // Windows applies the optional matrix to the warped coordinates
        // (tests/graphicspath.c, transformed_warp_path).
        let (x, y) = matrix_transform_pt(after, coord(self.x), coord(self.y));
        (x.is_finite() && y.is_finite()).then_some(GpPointF { x, y })
    }
}

pub(super) unsafe extern "win64" fn gdip_warp_path(
    path: Handle,
    matrix: Handle,
    points: *const GpPointF,
    count: i32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    mode: u32,
    flatness: f32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    // Never infer a third point from storage beyond the declared count.
    if !matches!(count, 3 | 4)
        || !matches!(mode, PERSPECTIVE | BILINEAR)
        || ![x, y, width, height, flatness]
            .iter()
            .all(|v| v.is_finite())
        || width == 0.0
        || height == 0.0
        || flatness < 0.0
        || !guest_buffer(points, count as usize, false)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let mut dest = [GpPointF::default(); 4];
    let dest = &mut dest[..count as usize];
    for (i, point) in dest.iter_mut().enumerate() {
        *point = points.add(i).read_unaligned();
        if !point.x.is_finite() || !point.y.is_finite() {
            return STATUS_INVALID_PARAMETER;
        }
    }
    let Some(mapping) = Mapping::new(dest, mode) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut after = MATRIX_IDENTITY;
    if !matrix.is_null() {
        let status = GdipGetMatrixElements(matrix, after.as_mut_ptr());
        if status != STATUS_OK {
            return status;
        }
        if !after.iter().all(|v| v.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let mut table = geometry::paths().lock().unwrap_or_else(|e| e.into_inner());
    let Some(source) = table.get_mut(&(path as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if source
        .entries
        .iter()
        .any(|v| !v.point.x.is_finite() || !v.point.y.is_finite())
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Work on a fallibly allocated copy. A bad projection, even at the
    // last vertex, must leave the caller's original curves and flags intact.
    let mut warped = match source.flattened(&MATRIX_IDENTITY, flatness) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let src = GpRectF {
        x,
        y,
        width,
        height,
    };
    for vertex in &mut warped.entries {
        let Some(point) = mapping.project(vertex.point, src, &after) else {
            return STATUS_INVALID_PARAMETER;
        };
        vertex.point = point;
    }
    *source = warped;
    STATUS_OK
}
crate::win64_bridge!(fn gdip_warp_path(Handle,Handle,*const GpPointF,i32,f32,f32,f32,f32,u32,f32)->GpStatus);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const fn point(x: f32, y: f32) -> GpPointF {
        GpPointF { x, y }
    }

    const QUAD: [GpPointF; 4] = [
        point(0.0, 0.0),
        point(12.0, 0.0),
        point(0.0, 8.0),
        point(6.0, 8.0),
    ];

    unsafe fn start() -> usize {
        let input = [1u64, 0, 0];
        let mut token = 0;
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        token
    }

    #[test]
    fn three_points_map_to_parallelogram_before_the_supplied_matrix() {
        unsafe {
            let token = start();
            let (mut path, mut matrix) = (null_mut(), null_mut());
            let dest = [point(8.0, 0.0), point(64.0, 0.0), point(0.0, 64.0)];
            let mut storage = [0u8; 25];
            let unaligned = storage.as_mut_ptr().add(1).cast::<GpPointF>();
            unaligned.cast::<[GpPointF; 3]>().write_unaligned(dest);
            assert_eq!(GdipCreatePath(1, &mut path), STATUS_OK);
            assert_eq!(GdipCreateMatrix(&mut matrix), STATUS_OK);
            assert_eq!(GdipScaleMatrix(matrix, 2.0, 1.0, 1), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(matrix, 1.5, 4.0, 1), STATUS_OK);
            assert_eq!(
                gdip_add_path_rectangle(path, -1.0, 0.5, 32.0, 16.0),
                STATUS_OK
            );
            assert_eq!(
                gdip_warp_path(
                    path,
                    matrix,
                    unaligned,
                    3,
                    0.0,
                    0.0,
                    128.0,
                    128.0,
                    PERSPECTIVE,
                    0.25
                ),
                STATUS_OK
            );
            let mut actual = [GpPointF::default(); 4];
            let mut types = [0u8; 4];
            let mut fill = 0;
            assert_eq!(GdipGetPathPoints(path, actual.as_mut_ptr(), 4), STATUS_OK);
            assert_eq!(
                actual,
                [
                    point(16.5625, 4.25),
                    point(44.5625, 4.25),
                    point(42.5625, 12.25),
                    point(14.5625, 12.25),
                ]
            );
            assert_eq!(GdipGetPathTypes(path, types.as_mut_ptr(), 4), STATUS_OK);
            assert_eq!(types, [0, 1, 1, 0x81]);
            assert_eq!(GdipGetPathFillMode(path, &mut fill), STATUS_OK);
            assert_eq!(fill, 1);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn four_point_warps_preserve_corners_but_differ_at_center() {
        unsafe {
            let token = start();
            let input = [
                point(1.0, 2.0),
                point(3.0, 2.0),
                point(2.0, 4.0),
                point(1.0, 6.0),
                point(3.0, 6.0),
            ];
            let types = [0, 1, 0x21, 1, 0x81];
            let entry = crate::bridge_entry!(gdip_warp_path);
            assert_eq!(crate::lookup("gdiplus.dll", "GdipWarpPath"), Some(entry));
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", 603), Some(entry));
            for (mode, center) in [
                (PERSPECTIVE, point(4.0, 16.0 / 3.0)),
                (BILINEAR, point(4.5, 4.0)),
            ] {
                let mut path = null_mut();
                assert_eq!(
                    GdipCreatePath2(input.as_ptr(), types.as_ptr(), 5, 0, &mut path),
                    STATUS_OK
                );
                #[cfg(target_arch = "aarch64")]
                let status = {
                    let slot = |x: f32| 0xcafe_0000_0000_0000u64 | u64::from(x.to_bits());
                    gdip_warp_path::bridge(
                        path as u64,
                        0,
                        QUAD.as_ptr() as u64,
                        4,
                        slot(1.0),
                        slot(2.0),
                        slot(2.0),
                        slot(4.0),
                        0xaaaa_bbbb_0000_0000 | mode as u64,
                        slot(0.25),
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    )
                };
                #[cfg(not(target_arch = "aarch64"))]
                let status = gdip_warp_path(
                    path,
                    null_mut(),
                    QUAD.as_ptr(),
                    4,
                    1.0,
                    2.0,
                    2.0,
                    4.0,
                    mode,
                    0.25,
                );
                assert_eq!(status, STATUS_OK);
                let mut actual = [GpPointF::default(); 5];
                let mut flags = [0u8; 5];
                assert_eq!(GdipGetPathPoints(path, actual.as_mut_ptr(), 5), STATUS_OK);
                assert_eq!(actual, [QUAD[0], QUAD[1], center, QUAD[2], QUAD[3]]);
                assert_eq!(GdipGetPathTypes(path, flags.as_mut_ptr(), 5), STATUS_OK);
                assert_eq!(flags, types);
                assert_eq!(GdipDeletePath(path), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn flatness_controls_bezier_subdivision_with_close_and_marker_bits() {
        unsafe {
            let token = start();
            let input = [
                point(0.0, 0.0),
                point(0.0, 16.0),
                point(16.0, 16.0),
                point(16.0, 0.0),
            ];
            let types = [0, 3, 3, 0xa3];
            let dest = [point(0.0, 0.0), point(32.0, 0.0), point(0.0, 16.0)];
            for flatness in [0.25, 100.0] {
                let mut path = null_mut();
                assert_eq!(
                    GdipCreatePath2(input.as_ptr(), types.as_ptr(), 4, 0, &mut path),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_warp_path(
                        path,
                        null_mut(),
                        dest.as_ptr(),
                        3,
                        0.0,
                        0.0,
                        16.0,
                        16.0,
                        BILINEAR,
                        flatness
                    ),
                    STATUS_OK
                );
                let mut count = 0;
                assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
                let mut points = vec![GpPointF::default(); count as usize];
                let mut flags = vec![0u8; count as usize];
                assert_eq!(
                    GdipGetPathPoints(path, points.as_mut_ptr(), count),
                    STATUS_OK
                );
                assert_eq!(GdipGetPathTypes(path, flags.as_mut_ptr(), count), STATUS_OK);
                assert_eq!(points.last(), Some(&dest[1]));
                assert_eq!(flags.last(), Some(&0xa1));
                if flatness < 1.0 {
                    assert!(points.contains(&point(16.0, 12.0)));
                    assert!(flags[1..flags.len() - 1].iter().all(|&v| v == 1));
                } else {
                    assert_eq!(count, 2);
                }
                assert_eq!(GdipDeletePath(path), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn invalid_inputs_and_late_projection_failure_leave_the_original_path_intact() {
        unsafe {
            let token = start();
            let mut path = null_mut();
            let original = [point(0.5, 0.5), point(0.25, -1.0)];
            let flags = [0, 1];
            assert_eq!(
                GdipCreatePath2(original.as_ptr(), flags.as_ptr(), 2, 1, &mut path),
                STATUS_OK
            );
            let warp = |h, dest, n, w, mode| {
                gdip_warp_path(h, null_mut(), dest, n, 0.0, 0.0, w, 1.0, mode, 0.25)
            };
            for count in [-1, 0, 1, 2, 5] {
                assert_eq!(
                    warp(path, QUAD.as_ptr(), count, 1.0, BILINEAR),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                warp(path, null(), 3, 1.0, BILINEAR),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                warp(path, QUAD.as_ptr(), 4, 0.0, BILINEAR),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                warp(path, QUAD.as_ptr(), 4, 1.0, 2),
                STATUS_INVALID_PARAMETER
            );
            let degenerate = [point(2.0, 1.0); 4];
            assert_eq!(
                warp(path, degenerate.as_ptr(), 4, 1.0, PERSPECTIVE),
                STATUS_INVALID_PARAMETER
            );
            // QUAD has denominator 1+v. The second vertex is on the pole.
            assert_eq!(
                warp(path, QUAD.as_ptr(), 4, 1.0, PERSPECTIVE),
                STATUS_INVALID_PARAMETER
            );
            let mut actual = [GpPointF::default(); 2];
            assert_eq!(GdipGetPathPoints(path, actual.as_mut_ptr(), 2), STATUS_OK);
            assert_eq!(actual, original);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(
                warp(path, QUAD.as_ptr(), 4, 1.0, BILINEAR),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }
}
