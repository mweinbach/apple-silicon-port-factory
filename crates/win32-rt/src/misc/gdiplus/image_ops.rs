//! Source-unit conversion and destination parallelograms, following Wine
//! 12.0-rc2 dlls/gdiplus/graphics.c. Copyright (C) 2007 Google (Evan Stade)
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;

fn dimensions(image: Handle) -> Result<GpRectF, GpStatus> {
    let entry = get_image(image).ok_or(STATUS_INVALID_PARAMETER)?;
    let img = entry.lock().unwrap_or_else(|e| e.into_inner());
    Ok(GpRectF {
        x: 0.0,
        y: 0.0,
        width: img.width as f32,
        height: img.height as f32,
    })
}

pub(super) fn draw(
    graphics: Handle,
    image: Handle,
    points: [GpPointF; 3],
    src: GpRectF,
    unit: u32,
    attributes: *const c_void,
) -> GpStatus {
    let [a, b, c] = points;
    let m = [b.x - a.x, b.y - a.y, c.x - a.x, c.y - a.y, a.x, a.y];
    if !m.iter().all(|f| f.is_finite()) || unit > 6 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let effects = match attributes::effects(attributes, 1) {
        Ok(e) => e,
        Err(status) => return status,
    };
    let (sx, sy) = {
        let img = entry.lock().unwrap_or_else(|e| e.into_inner());
        (
            state::unit_factor(unit, img.xres),
            state::unit_factor(unit, img.yres),
        )
    };
    let [x, y, w, h] = [src.x * sx, src.y * sy, src.width * sx, src.height * sy];
    if ![x, y, w, h].iter().all(|f| f.is_finite()) {
        return STATUS_INVALID_PARAMETER;
    }
    state::with_graphics(graphics, |g| {
        if matrix_det(&m) == 0.0 {
            return STATUS_OK;
        }
        // Render the unit square through a copy of the current transform.
        // Clipping stays in device coordinates. The caller retains its state.
        let mut view = GpGraphicsObj {
            target: g.target.clone(),
            state: g.state.clone(),
            saved: Vec::new(),
            dpi_x: g.dpi_x,
            dpi_y: g.dpi_y,
        };
        view.world_transform = matrix_multiply(&m, &g.world_transform);
        draw_image_rect_rect_on_graphics(
            &view,
            &entry,
            0.0,
            0.0,
            1.0,
            1.0,
            x,
            y,
            w,
            h,
            effects.as_ref(),
        )
    })
}

pub(super) unsafe extern "win64" fn gdip_draw_image_point_rect(
    graphics: Handle,
    image: Handle,
    x: f32,
    y: f32,
    srcx: f32,
    srcy: f32,
    w: f32,
    h: f32,
    unit: u32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let (Some(g), Some(i)) = (get_graphics(graphics), get_image(image)) else {
        return STATUS_INVALID_PARAMETER;
    };
    let (width, height) = {
        let g = g.lock().unwrap_or_else(|e| e.into_inner());
        let i = i.lock().unwrap_or_else(|e| e.into_inner());
        let scale = |device: f32, source: f32| {
            state::unit_factor(unit, device) / state::unit_factor(g.page_unit, device) * device
                / source
        };
        (w * scale(g.dpi_x, i.xres), h * scale(g.dpi_y, i.yres))
    };
    gdip_draw_image_rect_rect_impl(
        graphics,
        image,
        x,
        y,
        width,
        height,
        srcx,
        srcy,
        w,
        h,
        unit,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}
crate::win64_bridge!(fn gdip_draw_image_point_rect(Handle,Handle,f32,f32,f32,f32,f32,f32,u32)->GpStatus);

pub unsafe extern "win64" fn GdipDrawImagePointRectI(
    graphics: Handle,
    image: Handle,
    x: i32,
    y: i32,
    srcx: i32,
    srcy: i32,
    w: i32,
    h: i32,
    unit: u32,
) -> GpStatus {
    gdip_draw_image_point_rect(
        graphics,
        image,
        x as f32,
        y as f32,
        srcx as f32,
        srcy as f32,
        w as f32,
        h as f32,
        unit,
    )
}

unsafe fn destination(points: *const GpPoint, count: i32) -> Result<[GpPointF; 3], GpStatus> {
    if count == 4 {
        return Err(STATUS_NOT_IMPLEMENTED);
    }
    if count != 3 || !guest_buffer(points, 3, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(points
        .cast::<[GpPoint; 3]>()
        .read_unaligned()
        .map(|p| GpPointF {
            x: p.x as f32,
            y: p.y as f32,
        }))
}

pub(super) unsafe extern "win64" fn gdip_draw_image_points_rect(
    graphics: Handle,
    image: Handle,
    points: *const GpPointF,
    count: i32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    unit: u32,
    attributes: *const c_void,
    _abort: *const c_void,
    _data: Handle,
) -> GpStatus {
    if count == 4 {
        return STATUS_NOT_IMPLEMENTED;
    }
    if count != 3 || !guest_buffer(points, 3, false) {
        return STATUS_INVALID_PARAMETER;
    }
    draw(
        graphics,
        image,
        points.cast::<[GpPointF; 3]>().read_unaligned(),
        GpRectF {
            x,
            y,
            width,
            height,
        },
        unit,
        attributes,
    )
}
crate::win64_bridge!(fn gdip_draw_image_points_rect(Handle,Handle,*const GpPointF,i32,f32,f32,f32,f32,u32,*const c_void,*const c_void,Handle)->GpStatus);

pub unsafe extern "win64" fn GdipDrawImagePointsRectI(
    graphics: Handle,
    image: Handle,
    points: *const GpPoint,
    count: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    unit: u32,
    attributes: *const c_void,
    _abort: *const c_void,
    _data: Handle,
) -> GpStatus {
    let points = match destination(points, count) {
        Ok(p) => p,
        Err(status) => return status,
    };
    draw(
        graphics,
        image,
        points,
        GpRectF {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
        },
        unit,
        attributes,
    )
}
pub unsafe extern "win64" fn GdipDrawImagePoints(
    graphics: Handle,
    image: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    let src = match dimensions(image) {
        Ok(rect) => rect,
        Err(status) => return status,
    };
    gdip_draw_image_points_rect(
        graphics,
        image,
        points,
        count,
        0.0,
        0.0,
        src.width,
        src.height,
        UNIT_PIXEL,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}
pub unsafe extern "win64" fn GdipDrawImagePointsI(
    graphics: Handle,
    image: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    if count != 3 {
        return STATUS_INVALID_PARAMETER;
    }
    let pts = match destination(points, count) {
        Ok(p) => p,
        Err(status) => return status,
    };
    GdipDrawImagePoints(graphics, image, pts.as_ptr(), count)
}
