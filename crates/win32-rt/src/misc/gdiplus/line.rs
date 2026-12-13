//! GDI+ linear gradients and hatch patterns. Adapted from Wine 12.0-rc2,
//! dlls/gdiplus/{brush,graphics}.c and dlls/gdiplus/tests/brush.c.
//! Copyright (C) 2007 Google (Evan Stade)
//! Copyright (C) 2003-2004, 2007 Novell, Inc. (Ravindra) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;

// One 8x8 tile per HatchStyle. Row zero is the low byte and its MSB
// is the leftmost pixel. Diagonal strokes also shade their two neighbors.
const HATCH_TILES: [u64; 53] = [
    0x0000_0000_0000_00ff, // Horizontal
    0x8080_8080_8080_8080, // Vertical
    0x0102_0408_1020_4080, // ForwardDiagonal
    0x8040_2010_0804_0201, // BackwardDiagonal
    0x8080_8080_8080_80ff, // Cross
    0x8142_2418_1824_4281, // DiagonalCross
    0x0000_0008_0000_0080, // 05Percent
    0x0008_0080_0008_0080, // 10Percent
    0x0022_0088_0022_0088, // 20Percent
    0x2288_2288_2288_2288, // 25Percent
    0x11aa_44aa_11aa_44aa, // 30Percent
    0x15aa_55aa_51aa_55aa, // 40Percent
    0x55aa_55aa_55aa_55aa, // 50Percent
    0x55bb_55ee_55bb_55ee, // 60Percent
    0xdd77_dd77_dd77_dd77, // 70Percent
    0xffdd_ff77_ffdd_ff77, // 75Percent
    0xfffe_ffef_fffe_ffef, // 80Percent
    0x7fff_ffff_f7ff_ffff, // 90Percent
    0x1122_4488_1122_4488, // LightDownwardDiagonal
    0x8844_2211_8844_2211, // LightUpwardDiagonal
    0x9933_66cc_9933_66cc, // DarkDownwardDiagonal
    0x99cc_6633_99cc_6633, // DarkUpwardDiagonal
    0x8307_0e1c_3870_e0c1, // WideDownwardDiagonal
    0xc1e0_7038_1c0e_0783, // WideUpwardDiagonal
    0x8888_8888_8888_8888, // LightVertical
    0x0000_00ff_0000_00ff, // LightHorizontal
    0x5555_5555_5555_5555, // NarrowVertical
    0x00ff_00ff_00ff_00ff, // NarrowHorizontal
    0xcccc_cccc_cccc_cccc, // DarkVertical
    0x0000_ffff_0000_ffff, // DarkHorizontal
    0x0000_1122_4488_0000, // DashedDownwardDiagonal
    0x0000_8844_2211_0000, // DashedUpwardDiagonal
    0x0000_000f_0000_00f0, // DashedHorizontal
    0x0808_0808_8080_8080, // DashedVertical
    0x0420_0110_0240_0880, // SmallConfetti
    0x8d0c_c0d8_1b03_30b1, // LargeConfetti
    0x1824_4281_1824_4281, // ZigZag
    0xc025_1800_c025_1800, // Wave
    0x8142_2418_0804_0201, // DiagonalBrick
    0x0808_08ff_8080_80ff, // HorizontalBrick
    0x5122_1488_4522_5488, // Weave
    0xf0f0_f0f0_55aa_55aa, // Plaid
    0x8001_8000_1008_1000, // Divot
    0x0080_0080_0080_00aa, // DottedGrid
    0x0022_0008_0022_0080, // DottedDiamond
    0x0101_020c_3048_8403, // Shingle
    0x99ff_66ff_99ff_66ff, // Trellis
    0xf8f8_9877_8f8f_8977, // Sphere
    0x8888_88ff_8888_88ff, // SmallGrid
    0x9966_6699_9966_6699, // SmallCheckerBoard
    0x0f0f_0f0f_f0f0_f0f0, // LargeCheckerBoard
    0x0182_4428_1028_4482, // OutlinedDiamond
    0x0010_387c_fe7c_3810, // SolidDiamond
];

#[derive(Clone)]
pub(super) struct Hatch {
    style: u32,
    palette: [u32; 4],
}

impl Hatch {
    pub(super) fn components(&self) -> [u32; 3] {
        [self.style, self.palette[3], self.palette[0]]
    }

    pub(super) fn sample(&self, x: f32, y: f32) -> u32 {
        // These are device coordinates relative to the rendering origin.
        let tile = HATCH_TILES[self.style as usize];
        let row = (tile >> (8 * (y.floor() as i32 & 7))) as u8;
        let bits = row.rotate_left((x.floor() as i32 & 7) as u32);
        let index = match (self.style, bits & 0x80 != 0) {
            (2 | 3 | 5, true) => 2,
            (2 | 3 | 5, false) if bits & 0x41 != 0 => 1,
            (_, true) => 3,
            (_, false) => 0,
        };
        self.palette[index]
    }
}

pub unsafe extern "win64" fn GdipCreateHatchBrush(
    style: u32,
    foreground: u32,
    background: u32,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if style as usize >= HATCH_TILES.len() || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let palette = [
        background,
        blend_colors(background, foreground, 0.25, false),
        blend_colors(
            background,
            foreground,
            std::f32::consts::SQRT_2 - 0.5,
            false,
        ),
        foreground,
    ];
    insert_brush(GpBrushObj::Hatch(Hatch { style, palette }), out)
}

unsafe fn get_hatch(h: Handle, out: *mut u32, field: impl FnOnce(&Hatch) -> u32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(GpBrushObj::Hatch(hatch)) = map.get(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    out.write_unaligned(field(hatch));
    STATUS_OK
}

pub unsafe extern "win64" fn GdipGetHatchBackgroundColor(h: Handle, out: *mut u32) -> GpStatus {
    get_hatch(h, out, |b| b.palette[0])
}

pub unsafe extern "win64" fn GdipGetHatchForegroundColor(h: Handle, out: *mut u32) -> GpStatus {
    get_hatch(h, out, |b| b.palette[3])
}

pub unsafe extern "win64" fn GdipGetHatchStyle(h: Handle, out: *mut u32) -> GpStatus {
    get_hatch(h, out, |b| b.style)
}

// GDI+ rejects WrapModeClamp specifically. Even out-of-enum values other
// than Clamp round trip (Wine tests/brush.c, test_createLineBrushFromRectWithAngle).
const WRAP_CLAMP: u32 = 4;

#[derive(Clone)]
pub(super) struct Line {
    rect: GpRectF,
    colors: [u32; 2],
    wrap: u32,
    gamma: BOOL,
    blend: Blend,
    transform: [f32; 6],
    // Cache only the X component of world-to-brush. The gradient is
    // constant along the brush's Y axis.
    inverse_x: Option<[f32; 3]>,
}

impl Line {
    // Expose the original parameters when serializing a brush to EMF+.
    pub(super) fn components(&self) -> (GpRectF, [u32; 2], u32, BOOL, [f32; 6], &Blend) {
        (
            self.rect,
            self.colors,
            self.wrap,
            self.gamma,
            self.transform,
            &self.blend,
        )
    }

    fn inverse_x(mut m: [f32; 6]) -> Option<[f32; 3]> {
        if !matrix_invert_arr(&mut m) || !m.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some([m[0], m[2], m[4]])
    }

    pub(super) fn is_invertible(&self) -> bool {
        self.inverse_x.is_some()
    }

    pub(super) fn sample(&self, x: f32, y: f32) -> u32 {
        // A singular brush transform is a draw-time error, checked before
        // rasterization. Avoid an unchecked unwrap in the pixel path.
        let Some([xx, yx, dx]) = self.inverse_x else {
            return 0;
        };
        let u = (x * xx + y * yx + dx - self.rect.x) / self.rect.width;
        let t = if self.wrap == 0 {
            u.rem_euclid(1.0)
        } else {
            // All TileFlip modes mirror a 1-D line brush.
            let p = u.rem_euclid(2.0);
            p.min(2.0 - p)
        };
        self.blend
            .sample(self.colors[0], self.colors[1], t, self.gamma != 0)
    }

    fn set_transform(&mut self, transform: [f32; 6]) -> GpStatus {
        if !transform.iter().all(|v| v.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
        self.transform = transform;
        self.inverse_x = Self::inverse_x(transform);
        STATUS_OK
    }
}

// Scale to the projections of the rectangle onto the gradient and its
// perpendicular, rotate, and translate back around the original center.
// Work in double precision until storing GDI+ REALs to avoid overflowing
// the intermediate squared length and to preserve the cardinal directions.
fn initial_transform(rect: GpRectF, dx: f64, dy: f64) -> [f32; 6] {
    let length = dx.hypot(dy);
    let (c, s) = (dx / length, dy / length);
    let (w, h) = (rect.width as f64, rect.height as f64);
    let (cx, cy) = (rect.x as f64 + w * 0.5, rect.y as f64 + h * 0.5);
    let sx = c.abs() + s.abs() * (h / w).abs();
    let sy = c.abs() + s.abs() * (w / h).abs();
    let (xx, xy, yx, yy) = (sx * c, sx * s, -sy * s, sy * c);
    [
        xx as f32,
        xy as f32,
        yx as f32,
        yy as f32,
        (cx - cx * xx - cy * yx) as f32,
        (cy - cx * xy - cy * yy) as f32,
    ]
}

unsafe fn new_line(
    rect: GpRectF,
    direction: (f64, f64),
    colors: [u32; 2],
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    let transform = initial_transform(rect, direction.0, direction.1);
    if !transform.iter().all(|v| v.is_finite()) {
        return STATUS_INVALID_PARAMETER;
    }
    let brush = Line {
        rect,
        colors,
        wrap,
        gamma: 0,
        blend: Blend::default(),
        transform,
        inverse_x: Line::inverse_x(transform),
    };
    insert_brush(GpBrushObj::Line(brush), out)
}

unsafe fn line_from_points<P: Copy + Into<GpPointF>>(
    first: *const P,
    second: *const P,
    colors: [u32; 2],
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if wrap == WRAP_CLAMP
        || !guest_buffer(out, 1, true)
        || !guest_buffer(first, 1, false)
        || !guest_buffer(second, 1, false)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let p = first.read_unaligned().into();
    let q = second.read_unaligned().into();
    let (dx, dy) = (q.x - p.x, q.y - p.y);
    if !dx.is_finite() || !dy.is_finite() {
        return STATUS_INVALID_PARAMETER;
    }
    if dx == 0.0 && dy == 0.0 {
        return STATUS_OUT_OF_MEMORY;
    }
    let mut rect = GpRectF {
        x: p.x.min(q.x),
        y: p.y.min(q.y),
        width: dx.abs(),
        height: dy.abs(),
    };
    // An axis-aligned line gets a square centered on the line segment.
    if dx == 0.0 {
        rect.x -= rect.height * 0.5;
        rect.width = rect.height;
    } else if dy == 0.0 {
        rect.y -= rect.width * 0.5;
        rect.height = rect.width;
    }
    new_line(rect, (dx as f64, dy as f64), colors, wrap, out)
}

pub unsafe extern "win64" fn GdipCreateLineBrush(
    first: *const GpPointF,
    second: *const GpPointF,
    start: u32,
    end: u32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_points(first, second, [start, end], wrap, out)
}

pub unsafe extern "win64" fn GdipCreateLineBrushI(
    first: *const GpPoint,
    second: *const GpPoint,
    start: u32,
    end: u32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_points(first, second, [start, end], wrap, out)
}

enum Direction {
    Mode(u32),
    Angle(f32, BOOL),
}

unsafe fn line_from_rect<R: Copy + Into<GpRectF>>(
    rect: *const R,
    colors: [u32; 2],
    direction: Direction,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if wrap == WRAP_CLAMP || !guest_buffer(out, 1, true) || !guest_buffer(rect, 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let rect = rect.read_unaligned().into();
    let (degrees, scalable) = match direction {
        Direction::Mode(0) => (0.0, true),
        Direction::Mode(1) => (90.0, true),
        Direction::Mode(2) => (45.0, true),
        Direction::Mode(3) => (135.0, true),
        Direction::Angle(angle, scalable) if angle.is_finite() => {
            ((angle as f64).rem_euclid(360.0), scalable != 0)
        }
        _ => return STATUS_INVALID_PARAMETER,
    };
    if ![rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|v| v.is_finite())
    {
        return STATUS_INVALID_PARAMETER;
    }
    if rect.width == 0.0 || rect.height == 0.0 {
        return STATUS_OUT_OF_MEMORY;
    }
    let direction = match degrees {
        0.0 => (1.0, 0.0),
        90.0 => (0.0, 1.0),
        180.0 => (-1.0, 0.0),
        270.0 => (0.0, -1.0),
        _ => {
            let (s, c) = degrees.to_radians().sin_cos();
            // A scalable angle is measured on a unit square, so its
            // gradient normal scales inversely with each axis.
            let aspect = if scalable {
                rect.width as f64 / rect.height as f64
            } else {
                1.0
            };
            (c, s * aspect)
        }
    };
    new_line(rect, direction, colors, wrap, out)
}

pub unsafe extern "win64" fn GdipCreateLineBrushFromRect(
    rect: *const GpRectF,
    start: u32,
    end: u32,
    mode: u32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_rect(rect, [start, end], Direction::Mode(mode), wrap, out)
}

pub unsafe extern "win64" fn GdipCreateLineBrushFromRectI(
    rect: *const GpRect,
    start: u32,
    end: u32,
    mode: u32,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_rect(rect, [start, end], Direction::Mode(mode), wrap, out)
}

pub(super) unsafe extern "win64" fn gdip_create_line_brush_from_rect_with_angle(
    rect: *const GpRectF,
    start: u32,
    end: u32,
    angle: f32,
    scalable: BOOL,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_rect(
        rect,
        [start, end],
        Direction::Angle(angle, scalable),
        wrap,
        out,
    )
}
crate::win64_bridge!(fn gdip_create_line_brush_from_rect_with_angle(*const GpRectF,u32,u32,f32,BOOL,u32,*mut Handle)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_create_line_brush_from_rect_with_angle_i(
    rect: *const GpRect,
    start: u32,
    end: u32,
    angle: f32,
    scalable: BOOL,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    line_from_rect(
        rect,
        [start, end],
        Direction::Angle(angle, scalable),
        wrap,
        out,
    )
}
crate::win64_bridge!(fn gdip_create_line_brush_from_rect_with_angle_i(*const GpRect,u32,u32,f32,BOOL,u32,*mut Handle)->GpStatus);

fn with_line(h: Handle, f: impl FnOnce(&mut Line) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let mut map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(GpBrushObj::Line(line)) = map.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    f(line)
}

unsafe fn get_line<T: Copy>(h: Handle, out: *mut T, field: impl FnOnce(&Line) -> T) -> GpStatus {
    with_line(h, |line| {
        if !guest_buffer(out, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        out.write_unaligned(field(line));
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetLineRect(h: Handle, rect: *mut GpRectF) -> GpStatus {
    get_line(h, rect, |line| line.rect)
}

pub unsafe extern "win64" fn GdipGetLineRectI(h: Handle, rect: *mut GpRect) -> GpStatus {
    get_line(h, rect, |line| line.rect.into())
}

pub unsafe extern "win64" fn GdipGetLineColors(h: Handle, colors: *mut u32) -> GpStatus {
    get_line(h, colors.cast::<[u32; 2]>(), |line| line.colors)
}

pub unsafe extern "win64" fn GdipSetLineColors(h: Handle, start: u32, end: u32) -> GpStatus {
    with_line(h, |line| {
        line.colors = [start, end];
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetLineGammaCorrection(h: Handle, gamma: *mut BOOL) -> GpStatus {
    get_line(h, gamma, |line| line.gamma)
}

pub unsafe extern "win64" fn GdipSetLineGammaCorrection(h: Handle, gamma: BOOL) -> GpStatus {
    with_line(h, |line| {
        line.gamma = gamma;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetLineWrapMode(h: Handle, wrap: *mut u32) -> GpStatus {
    get_line(h, wrap, |line| line.wrap)
}

pub unsafe extern "win64" fn GdipSetLineWrapMode(h: Handle, wrap: u32) -> GpStatus {
    with_line(h, |line| {
        if wrap == WRAP_CLAMP {
            return STATUS_INVALID_PARAMETER;
        }
        line.wrap = wrap;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetLineBlendCount(h: Handle, count: *mut i32) -> GpStatus {
    get_line(h, count, |line| line.blend.count())
}

pub unsafe extern "win64" fn GdipGetLineBlend(
    h: Handle,
    factors: *mut f32,
    positions: *mut f32,
    count: i32,
) -> GpStatus {
    with_line(h, |line| line.blend.get(factors, positions, count, false))
}

pub unsafe extern "win64" fn GdipSetLineBlend(
    h: Handle,
    factors: *const f32,
    positions: *const f32,
    count: i32,
) -> GpStatus {
    with_line(h, |line| line.blend.set(factors, positions, count))
}

pub unsafe extern "win64" fn GdipGetLinePresetBlendCount(h: Handle, count: *mut i32) -> GpStatus {
    get_line(h, count, |line| line.blend.preset_count())
}

pub unsafe extern "win64" fn GdipGetLinePresetBlend(
    h: Handle,
    colors: *mut u32,
    positions: *mut f32,
    count: i32,
) -> GpStatus {
    with_line(h, |line| {
        line.blend.get_preset(colors, positions, count, false)
    })
}

pub unsafe extern "win64" fn GdipSetLinePresetBlend(
    h: Handle,
    colors: *const u32,
    positions: *const f32,
    count: i32,
) -> GpStatus {
    with_line(h, |line| line.blend.set_preset(colors, positions, count))
}

pub(super) unsafe extern "win64" fn gdip_set_line_linear_blend(
    h: Handle,
    focus: f32,
    scale: f32,
) -> GpStatus {
    with_line(h, |line| line.blend.linear(focus, scale))
}
crate::win64_bridge!(fn gdip_set_line_linear_blend(Handle,f32,f32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_set_line_sigma_blend(
    h: Handle,
    focus: f32,
    scale: f32,
) -> GpStatus {
    with_line(h, |line| line.blend.sigma(focus, scale))
}
crate::win64_bridge!(fn gdip_set_line_sigma_blend(Handle,f32,f32)->GpStatus);

// Keep brush and matrix locks disjoint. The brush holds a transform
// value, independent of the matrix handle's subsequent lifetime.
pub unsafe extern "win64" fn GdipGetLineTransform(h: Handle, matrix: Handle) -> GpStatus {
    let mut m = MATRIX_IDENTITY;
    let status = with_line(h, |line| {
        m = line.transform;
        STATUS_OK
    });
    if status != STATUS_OK {
        return status;
    }
    GdipSetMatrixElements(matrix, m[0], m[1], m[2], m[3], m[4], m[5])
}

pub unsafe extern "win64" fn GdipSetLineTransform(h: Handle, matrix: *const c_void) -> GpStatus {
    let mut m = MATRIX_IDENTITY;
    let status = GdipGetMatrixElements(matrix, m.as_mut_ptr());
    if status != STATUS_OK {
        return status;
    }
    with_line(h, |line| line.set_transform(m))
}

pub unsafe extern "win64" fn GdipResetLineTransform(h: Handle) -> GpStatus {
    with_line(h, |line| line.set_transform(MATRIX_IDENTITY))
}

fn update_transform(h: Handle, op: impl FnOnce(&mut [f32; 6]) -> GpStatus) -> GpStatus {
    with_line(h, |line| {
        let mut m = line.transform;
        let status = op(&mut m);
        if status != STATUS_OK {
            return status;
        }
        line.set_transform(m)
    })
}

pub unsafe extern "win64" fn GdipMultiplyLineTransform(
    h: Handle,
    matrix: *const c_void,
    order: u32,
) -> GpStatus {
    if matrix.is_null() {
        // The null multiplier explicitly leaves a valid line unchanged
        // (Wine tests/brush.c, test_transform). SetLineTransform rejects it.
        return with_line(h, |_| STATUS_OK);
    }
    let mut m = MATRIX_IDENTITY;
    let status = GdipGetMatrixElements(matrix, m.as_mut_ptr());
    if status != STATUS_OK {
        return status;
    }
    update_transform(h, |current| matrix_apply_order(current, &m, order))
}

pub(super) unsafe extern "win64" fn gdip_rotate_line_transform(
    h: Handle,
    degrees: f32,
    order: u32,
) -> GpStatus {
    update_transform(h, |m| matrix_rotate_arr(m, degrees, order))
}
crate::win64_bridge!(fn gdip_rotate_line_transform(Handle,f32,u32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_scale_line_transform(
    h: Handle,
    sx: f32,
    sy: f32,
    order: u32,
) -> GpStatus {
    update_transform(h, |m| matrix_scale_arr(m, sx, sy, order))
}
crate::win64_bridge!(fn gdip_scale_line_transform(Handle,f32,f32,u32)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_translate_line_transform(
    h: Handle,
    dx: f32,
    dy: f32,
    order: u32,
) -> GpStatus {
    update_transform(h, |m| matrix_translate_arr(m, dx, dy, order))
}
crate::win64_bridge!(fn gdip_translate_line_transform(Handle,f32,f32,u32)->GpStatus);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const BLACK: u32 = 0xff00_0000;
    const WHITE: u32 = 0xffff_ffff;
    const RED: u32 = 0xffff_0000;

    struct Session(usize);

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { GdiplusShutdown(self.0) };
        }
    }

    unsafe fn startup() -> Session {
        let input = [1u64, 0, 0];
        let mut token = 0;
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        Session(token)
    }

    unsafe fn horizontal() -> Handle {
        let mut brush = null_mut();
        let p = GpPoint { x: 0, y: 0 };
        let q = GpPoint { x: 8, y: 0 };
        assert_eq!(
            GdipCreateLineBrushI(&p, &q, BLACK, WHITE, 0, &mut brush),
            STATUS_OK
        );
        brush
    }

    fn sample(h: Handle, x: f32, y: f32) -> u32 {
        let map = brushes().lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&(h as usize)).unwrap() {
            GpBrushObj::Line(b) => b.sample(x, y),
            GpBrushObj::Hatch(b) => b.sample(x, y),
            _ => panic!("unexpected brush type"),
        }
    }

    unsafe fn check_transform(h: Handle, expected: [f32; 6]) {
        let mut matrix = null_mut();
        let mut actual = [0.0; 6];
        assert_eq!(GdipCreateMatrix(&mut matrix), STATUS_OK);
        assert_eq!(GdipGetLineTransform(h, matrix), STATUS_OK);
        assert_eq!(
            GdipGetMatrixElements(matrix, actual.as_mut_ptr()),
            STATUS_OK
        );
        assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
        for (a, b) in actual.iter().zip(expected) {
            assert!((a - b).abs() < 0.001, "{actual:?} vs {expected:?}");
        }
    }

    #[test]
    fn hatch_tiles_colors_and_wrong_brush_type() {
        unsafe {
            let _session = startup();
            let mut h = null_mut();
            for style in [53, u32::MAX] {
                assert_eq!(
                    GdipCreateHatchBrush(style, BLACK, WHITE, &mut h),
                    STATUS_INVALID_PARAMETER
                );
                assert!(h.is_null());
            }
            assert_eq!(
                GdipCreateHatchBrush(0, BLACK, WHITE, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut value = 0;
            for style in 0..=52 {
                assert_eq!(GdipCreateHatchBrush(style, BLACK, WHITE, &mut h), STATUS_OK);
                assert_eq!(GdipGetBrushType(h, &mut value), STATUS_OK);
                assert_eq!(value, 1);
                assert_eq!(GdipGetHatchStyle(h, &mut value), STATUS_OK);
                assert_eq!(value, style);
                assert_eq!(GdipGetHatchBackgroundColor(h, &mut value), STATUS_OK);
                assert_eq!(value, WHITE);
                assert_eq!(GdipGetHatchForegroundColor(h, &mut value), STATUS_OK);
                assert_eq!(value, BLACK);
                assert_eq!(GdipSetLineColors(h, RED, WHITE), STATUS_INVALID_PARAMETER);
                for (x, y) in [(0.0, 0.0), (2.0, 4.0), (6.0, 7.0)] {
                    assert_eq!(sample(h, x, y), sample(h, x - 8.0, y + 8.0));
                }
                match style {
                    2 => {
                        let center = sample(h, 0.0, 0.0) & 255;
                        assert!((21..=22).contains(&center));
                        assert_eq!(sample(h, -1.0, 0.0), 0xffbf_bfbf);
                        assert_eq!(sample(h, 1.0, 0.0), 0xffbf_bfbf);
                        assert_eq!(sample(h, 2.0, 0.0), WHITE);
                    }
                    52 => {
                        assert_eq!(sample(h, 3.0, 0.0), BLACK);
                        assert_eq!(sample(h, 2.0, 0.0), WHITE);
                    }
                    _ => {}
                }
                assert_eq!(GdipDeleteBrush(h), STATUS_OK);
                assert_eq!(GdipGetHatchStyle(h, &mut value), STATUS_INVALID_PARAMETER);
            }
        }
    }

    #[test]
    fn points_and_rectangles_keep_bounds_and_handle_unaligned_guest_buffers() {
        unsafe {
            let _session = startup();
            let mut bytes = [0xa5u8; 51];
            let ptr = bytes.as_mut_ptr();
            let p = ptr.add(1).cast::<GpPointF>();
            let q = ptr.add(9).cast::<GpPointF>();
            let output = ptr.add(17).cast::<Handle>();
            let rect = ptr.add(25).cast::<GpRect>();
            let colors = ptr.add(41).cast::<u32>();
            p.write_unaligned(GpPointF { x: 0.0, y: 0.0 });
            q.write_unaligned(GpPointF { x: 0.0, y: 9.0 });
            assert_eq!(
                GdipCreateLineBrush(p, p, RED, WHITE, 0, output),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipCreateLineBrush(p, q, RED, WHITE, WRAP_CLAMP, output),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateLineBrush(null(), q, RED, WHITE, 0, output),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipCreateLineBrush(p, q, RED, WHITE, 1, output), STATUS_OK);
            let h = output.read_unaligned();
            assert_eq!(GdipGetLineRectI(h, rect), STATUS_OK);
            assert_eq!(
                rect.read_unaligned(),
                GpRect {
                    x: -4,
                    y: 0,
                    width: 9,
                    height: 9
                }
            );
            let mut rf = GpRectF::default();
            assert_eq!(GdipGetLineRect(h, &mut rf), STATUS_OK);
            assert_eq!(rf.x, -4.5);
            check_transform(h, [0.0, 1.0, -1.0, 0.0, 4.5, 4.5]);
            assert_eq!(GdipGetLineColors(h, colors), STATUS_OK);
            assert_eq!(colors.cast::<[u32; 2]>().read_unaligned(), [RED, WHITE]);
            assert_eq!(GdipGetLineColors(h, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetHatchStyle(h, colors), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(GdipGetLineColors(h, colors), STATUS_INVALID_PARAMETER);
            assert_eq!((bytes[0], bytes[49]), (0xa5, 0xa5));
            let mut h = null_mut();
            let mut r = GpRect {
                x: 2,
                y: 3,
                width: -25,
                height: 0,
            };
            assert_eq!(
                GdipCreateLineBrushFromRectI(&r, 0, 1, 1, 0, &mut h),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipCreateLineBrushFromRectI(&r, 0, 1, 1, 4, &mut h),
                STATUS_INVALID_PARAMETER
            );
            r.height = -10;
            assert_eq!(
                GdipCreateLineBrushFromRectI(&r, 0, 1, 9, 0, &mut h),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateLineBrushFromRectI(&r, 0, 1, 0, 5, &mut h),
                STATUS_OK
            );
            let mut readback = GpRect::default();
            assert_eq!(GdipGetLineRectI(h, &mut readback), STATUS_OK);
            assert_eq!(readback, r);
            check_transform(h, MATRIX_IDENTITY);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }

    #[test]
    fn directional_and_affine_transforms_preserve_rect_and_invalidate_old_inverse() {
        unsafe {
            let _session = startup();
            let mut h = null_mut();
            let r = GpRect {
                x: 0,
                y: 0,
                width: 100,
                height: 10,
            };
            let rf = GpRectF::from(r);
            assert_eq!(
                gdip_create_line_brush_from_rect_with_angle_i(
                    &r, BLACK, WHITE, -90.0, 1, 1, &mut h
                ),
                STATUS_OK
            );
            check_transform(h, [0.0, -0.1, 10.0, 0.0, 0.0, 10.0]);
            assert_eq!(sample(h, 0.0, 0.0), WHITE);
            assert_eq!(sample(h, 0.0, 10.0), BLACK);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(
                GdipCreateLineBrushFromRect(&rf, BLACK, WHITE, 1, 1, &mut h),
                STATUS_OK
            );
            check_transform(h, [0.0, 0.1, -10.0, 0.0, 100.0, 0.0]);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(
                gdip_create_line_brush_from_rect_with_angle(&rf, BLACK, WHITE, 405.0, 1, 1, &mut h),
                STATUS_OK
            );
            assert_eq!(sample(h, 100.0, 0.0), sample(h, 0.0, 10.0));
            let mut m = null_mut();
            assert_eq!(GdipCreateMatrix(&mut m), STATUS_OK);
            assert_eq!(GdipTranslateMatrix(m, 2.0, 4.0, 1), STATUS_OK);
            assert_eq!(GdipSetLineTransform(h, m), STATUS_OK);
            assert_eq!(GdipMultiplyLineTransform(h, m, 1), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipSetLineTransform(h, m), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipMultiplyLineTransform(h, null(), 1), STATUS_OK);
            assert_eq!(gdip_scale_line_transform(h, 2.0, 0.5, 1), STATUS_OK);
            assert_eq!(gdip_translate_line_transform(h, 2.0, -2.0, 0), STATUS_OK);
            check_transform(h, [2.0, 0.0, 0.0, 0.5, 12.0, 3.0]);
            assert_eq!(sample(h, 12.0, 3.0), BLACK);
            assert_eq!(sample(h, 212.0, 3.0), WHITE);
            assert_eq!(gdip_rotate_line_transform(h, 90.0, 1), STATUS_OK);
            assert_eq!(
                gdip_scale_line_transform(h, 2.0, 3.0, 9),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                gdip_translate_line_transform(h, f32::NAN, 0.0, 1),
                STATUS_INVALID_PARAMETER
            );
            check_transform(h, [0.0, 2.0, -0.5, 0.0, -3.0, 12.0]);
            assert_eq!(gdip_scale_line_transform(h, 0.0, 1.0, 0), STATUS_OK);
            assert_eq!(
                with_line(h, |line| {
                    assert!(!line.is_invertible());
                    STATUS_OK
                }),
                STATUS_OK
            );
            assert_eq!(GdipResetLineTransform(h), STATUS_OK);
            check_transform(h, MATRIX_IDENTITY);
            let mut actual = GpRectF::default();
            assert_eq!(GdipGetLineRect(h, &mut actual), STATUS_OK);
            assert_eq!(actual, rf);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }

    #[test]
    fn blends_sample_by_position_and_clone_independently() {
        unsafe {
            let _session = startup();
            let h = horizontal();
            let mut count = 0;
            let mut kind = 0;
            assert_eq!(GdipGetBrushType(h, &mut kind), STATUS_OK);
            assert_eq!(kind, 4);
            assert_eq!(GdipGetLineBlendCount(h, &mut count), STATUS_OK);
            assert_eq!(count, 1);
            assert_eq!(GdipGetLinePresetBlendCount(h, &mut count), STATUS_OK);
            assert_eq!(count, 0);
            let mut colors = [0xdead_beef; 4];
            let mut positions = [0.0; 4];
            let mut factors = [0.0; 4];
            assert_eq!(
                GdipGetLinePresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 2),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(sample(h, -2.0, 0.0), 0xffbf_bfbf);
            assert_eq!(sample(h, 8.0, 0.0), BLACK);
            assert_eq!(GdipSetLineWrapMode(h, 3), STATUS_OK);
            assert_eq!(GdipSetLineWrapMode(h, 4), STATUS_INVALID_PARAMETER);
            let mut wrap = 0;
            assert_eq!(GdipGetLineWrapMode(h, &mut wrap), STATUS_OK);
            assert_eq!(wrap, 3);
            assert_eq!(sample(h, -2.0, 0.0), 0xff40_4040);
            assert_eq!(sample(h, 8.0, 0.0), WHITE);
            assert_eq!(sample(h, 4.0, 0.0), 0xff80_8080);
            assert_eq!(GdipSetLineGammaCorrection(h, 1), STATUS_OK);
            let mut gamma = 0;
            assert_eq!(GdipGetLineGammaCorrection(h, &mut gamma), STATUS_OK);
            assert_eq!(gamma, 1);
            assert_eq!(sample(h, 4.0, 0.0), 0xffbc_bcbc);
            assert_eq!(GdipSetLineGammaCorrection(h, 0), STATUS_OK);
            assert_eq!(GdipSetLineColors(h, 0x0000_00ff, RED), STATUS_OK);
            assert_eq!(sample(h, 4.0, 0.0), 0x80ff_0000);
            let ramp = [RED, WHITE, BLACK];
            let stops = [0.0, 0.25, 1.0];
            assert_eq!(
                GdipSetLinePresetBlend(h, ramp.as_ptr(), stops.as_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(
                GdipGetLinePresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 2),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(colors, [0xdead_beef; 4]);
            assert_eq!(
                GdipGetLinePresetBlend(h, colors.as_mut_ptr(), positions.as_mut_ptr(), 4),
                STATUS_OK
            );
            assert_eq!(colors, [RED, WHITE, BLACK, 0xdead_beef]);
            assert_eq!(positions[..3], stops);
            let mut copy = null_mut();
            assert_eq!(GdipCloneBrush(h, &mut copy), STATUS_OK);
            assert_eq!(sample(h, 2.0, 3.0), WHITE);
            assert_eq!(gdip_set_line_linear_blend(h, 0.25, 1.0), STATUS_OK);
            assert_eq!(sample(h, 2.0, 3.0), BLACK);
            assert_eq!(
                GdipGetLineBlend(h, factors.as_mut_ptr(), positions.as_mut_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(factors[..3], [0.0, 1.0, 0.0]);
            assert_eq!(positions[..3], stops);
            assert_eq!(
                GdipSetLineBlend(h, factors.as_ptr(), positions.as_ptr(), 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipSetLineBlend(h, factors.as_ptr(), positions.as_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(gdip_set_line_sigma_blend(h, 0.5, 0.25), STATUS_OK);
            assert_eq!(
                gdip_set_line_sigma_blend(h, 0.5, 1.1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetLineBlendCount(h, &mut count), STATUS_OK);
            assert_eq!(count, 33);
            assert_eq!(sample(h, 4.0, 3.0), WHITE);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(sample(copy, 2.0, 3.0), WHITE);
            assert_eq!(GdipGetLineBlendCount(copy, &mut count), STATUS_OK);
            assert_eq!(count, 1);
            assert_eq!(GdipDeleteBrush(copy), STATUS_OK);
        }
    }

    #[test]
    fn image_fills_use_line_transform_and_device_hatch_origin() {
        unsafe {
            let _session = startup();
            let (mut bitmap, mut graphics, mut hatch) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    12,
                    4,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            assert_eq!(
                GdipGetImageGraphicsContext(bitmap, &mut graphics),
                STATUS_OK
            );
            let line = horizontal();
            assert_eq!(gdip_translate_line_transform(line, 1.0, 0.0, 1), STATUS_OK);
            assert_eq!(GdipSetRenderingOrigin(graphics, 2, 0), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, line, 0, 0, 12, 2), STATUS_OK);
            assert_eq!(GdipCreateHatchBrush(1, RED, WHITE, &mut hatch), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, hatch, 0, 2, 12, 2), STATUS_OK);
            for (x, y, expected) in [
                (1, 0, BLACK),
                (5, 1, 0xff80_8080),
                (9, 0, BLACK),
                (0, 3, WHITE),
                (2, 2, RED),
                (10, 3, RED),
            ] {
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut pixel), STATUS_OK);
                assert_eq!(pixel, expected, "pixel ({x}, {y})");
            }
            assert_eq!(GdipDeleteBrush(line), STATUS_OK);
            assert_eq!(GdipDeleteBrush(hatch), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
        }
    }

    #[test]
    fn brush_exports_match_direct_and_mixed_abi_entries() {
        for (ordinal, name, target) in [
            (
                90,
                "GdipCreateHatchBrush",
                GdipCreateHatchBrush as *const (),
            ),
            (92, "GdipCreateLineBrush", GdipCreateLineBrush as *const ()),
            (
                95,
                "GdipCreateLineBrushFromRectWithAngle",
                crate::bridge_entry!(gdip_create_line_brush_from_rect_with_angle),
            ),
            (
                96,
                "GdipCreateLineBrushFromRectWithAngleI",
                crate::bridge_entry!(gdip_create_line_brush_from_rect_with_angle_i),
            ),
            (
                468,
                "GdipRotateLineTransform",
                crate::bridge_entry!(gdip_rotate_line_transform),
            ),
            (
                479,
                "GdipScaleLineTransform",
                crate::bridge_entry!(gdip_scale_line_transform),
            ),
            (
                520,
                "GdipSetLineLinearBlend",
                crate::bridge_entry!(gdip_set_line_linear_blend),
            ),
            (
                522,
                "GdipSetLineSigmaBlend",
                crate::bridge_entry!(gdip_set_line_sigma_blend),
            ),
            (
                593,
                "GdipTranslateLineTransform",
                crate::bridge_entry!(gdip_translate_line_transform),
            ),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(target), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", ordinal),
                Some(target),
                "{name}"
            );
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            let _session = startup();
            let mut h: Handle = null_mut();
            let r = GpRect {
                x: 0,
                y: 0,
                width: 100,
                height: 10,
            };
            let status = gdip_create_line_brush_from_rect_with_angle_i::bridge(
                &r as *const _ as u64,
                BLACK as u64,
                WHITE as u64,
                0xdead_beef,
                0xabcd_1234_0000_0001,
                0x9876_5432_0000_0001,
                &mut h as *mut _ as u64,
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
                0.0,
                f64::from_bits(90.0f32.to_bits() as u64),
            );
            assert_eq!(status, STATUS_OK);
            check_transform(h, [0.0, 0.1, -10.0, 0.0, 100.0, 0.0]);
            assert_eq!(sample(h, 0.0, 10.0), WHITE);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }
}
