//! GDI drawing selectors and argument conversion from Wine 12.0-rc2
//! include/ntgdi.h and dlls/win32u/{painting,bitblt,pen}.c.
//! Copyright 1993, 1994 Alexandre Julliard, 1997 Bertho A. Stultiens,
//! 1999 Huw D M Davies. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;

pub unsafe extern "win64" fn NtGdiAngleArc(
    hdc: usize,
    x: i32,
    y: i32,
    radius: u32,
    start: u32,
    sweep: u32,
) -> BOOL {
    gdi32::AngleArc(
        hdc,
        x,
        y,
        radius,
        f32::from_bits(start),
        f32::from_bits(sweep),
    )
}

pub unsafe extern "win64" fn NtGdiArcInternal(
    kind: u32,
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
    match kind {
        0 => gdi32::Arc(hdc, left, top, right, bottom, sx, sy, ex, ey),
        1 => gdi32::ArcTo(hdc, left, top, right, bottom, sx, sy, ex, ey),
        2 => gdi32::Chord(hdc, left, top, right, bottom, sx, sy, ex, ey),
        3 => {
            // Pie requires a filled center wedge, not an open arc or chord.
            log::warn!("NtGdiArcInternal: the filled pie selector is unavailable");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

// GDI32 supplies zero for the trailing color. The DC and selected bitmap
// determine monochrome expansion in that mode. An explicit substitution
// would need to run inside the transfer, without modifying shared DC state.
pub unsafe extern "win64" fn NtGdiMaskBlt(
    hdc: usize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    source: usize,
    sx: i32,
    sy: i32,
    mask: usize,
    mx: i32,
    my: i32,
    rop4: u32,
    background: u32,
) -> BOOL {
    if background != 0 {
        log::warn!("NtGdiMaskBlt: unsupported background override {background:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    gdi32::MaskBlt(hdc, x, y, width, height, source, sx, sy, mask, mx, my, rop4)
}

pub unsafe extern "win64" fn NtGdiPlgBlt(
    hdc: usize,
    points: *const GdiPoint,
    source: usize,
    sx: i32,
    sy: i32,
    width: i32,
    height: i32,
    mask: usize,
    mx: i32,
    my: i32,
    background: u32,
) -> BOOL {
    if background != 0 {
        log::warn!("NtGdiPlgBlt: unsupported background override {background:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    gdi32::PlgBlt(hdc, points, source, sx, sy, width, height, mask, mx, my)
}

pub unsafe extern "win64" fn NtGdiExtCreatePen(
    style: u32,
    width: u32,
    brush_style: u32,
    color: u32,
    client_hatch: usize,
    hatch: usize,
    count: u32,
    dashes: *const u32,
    dib_size: u32,
    old_style: BOOL,
    brush: usize,
) -> usize {
    if old_style != FALSE || brush != 0 {
        log::warn!("NtGdiExtCreatePen: unsupported old-style {old_style} or separate brush object");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    // A DIB-backed brush can have a different client hatch value from
    // its resolved packed data pointer. Retain both across the bridge.
    gdi32::ext_create_pen(
        style,
        width,
        brush_style,
        color,
        client_hatch,
        hatch,
        count,
        dashes,
        dib_size,
    )
}
