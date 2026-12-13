// GDI+ graphics state, coordinate spaces and containers. Adapted from
// Wine 12.0-rc2 dlls/gdiplus/{graphics,image}.c, copyright (C) 2007
// Google (Evan Stade) and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
type Handle = *mut c_void;

#[derive(Clone)]
pub(super) struct GraphicsState {
    pub(super) clip: Option<Arc<crate::misc::gdi32::RegionData>>,
    pub(super) world_transform: [f32; 6],
    pub(super) smoothing_mode: i32,
    pub(super) interpolation_mode: i32,
    pub(super) compositing_mode: u32,
    pub(super) pixel_offset: i32,
    pub(super) page_scale: f32,
    pub(super) page_unit: u32,
    pub(super) quality: i32,
    pub(super) origin: (i32, i32),
    pub(super) text_contrast: u32,
    pub(super) text_hint: u32,
}

impl Default for GraphicsState {
    fn default() -> Self {
        Self {
            clip: None,
            world_transform: MATRIX_IDENTITY,
            smoothing_mode: 0,
            interpolation_mode: 3, // InterpolationModeBilinear
            compositing_mode: 0,
            pixel_offset: 0,
            page_scale: 1.0,
            page_unit: 1, // UnitDisplay
            quality: 0,
            origin: (0, 0),
            text_contrast: 4,
            text_hint: 0,
        }
    }
}

impl std::ops::Deref for GpGraphicsObj {
    type Target = GraphicsState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
impl std::ops::DerefMut for GpGraphicsObj {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

pub(super) fn unit_factor(unit: u32, dpi: f32) -> f32 {
    match unit {
        3 => dpi / 72.0,
        4 => dpi,
        5 => dpi / 300.0,
        6 => dpi / 25.4,
        _ => 1.0,
    }
}

impl GpGraphicsObj {
    // Snapshot only drawing state. A temporary view can change sampling or
    // transforms without taking ownership of the caller's DC or save stack.
    pub(super) fn render_view(&self) -> Self {
        Self {
            target: self.target.clone(),
            window: None,
            dc: None,
            state: self.state.clone(),
            saved: Vec::new(),
            dpi_x: self.dpi_x,
            dpi_y: self.dpi_y,
        }
    }

    fn page_transform(&self) -> [f32; 6] {
        // UnitDisplay uses device pixels and ignores PageScale on screens.
        let scale = if self.page_unit == 1 {
            1.0
        } else {
            self.page_scale
        };
        [
            scale * unit_factor(self.page_unit, self.dpi_x),
            0.0,
            0.0,
            scale * unit_factor(self.page_unit, self.dpi_y),
            0.0,
            0.0,
        ]
    }

    pub(super) fn device_transform(&self) -> [f32; 6] {
        matrix_multiply(&self.world_transform, &self.page_transform())
    }

    pub(super) fn transform_spaces(&self, dst: u32, src: u32) -> Result<[f32; 6], GpStatus> {
        if dst > 2 || src > 2 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if dst == src {
            return Ok(MATRIX_IDENTITY);
        }
        let (a, b) = (src.min(dst), src.max(dst));
        let mut m = match (a, b) {
            (0, 1) => self.world_transform,
            (1, 2) => self.page_transform(),
            _ => self.device_transform(),
        };
        if dst < src && !matrix_invert_arr(&mut m) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(m)
    }
}

pub(super) fn with_graphics(h: Handle, f: impl FnOnce(&mut GpGraphicsObj) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(h) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    f(&mut g)
}

pub(super) unsafe fn read_property<T>(
    h: Handle,
    out: *mut T,
    f: impl FnOnce(&GpGraphicsObj) -> T,
) -> GpStatus {
    if !crate::misc::gdi32::guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        out.write_unaligned(f(g));
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPageScale(h: Handle, out: *mut f32) -> GpStatus {
    read_property(h, out, |g| g.page_scale)
}
pub(super) unsafe extern "win64" fn gdip_set_page_scale(h: Handle, scale: f32) -> GpStatus {
    with_graphics(h, |g| {
        if !scale.is_finite() || scale <= 0.0 {
            return STATUS_INVALID_PARAMETER;
        }
        g.page_scale = scale;
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_page_scale(Handle, f32) -> GpStatus);
pub unsafe extern "win64" fn GdipGetPageUnit(h: Handle, out: *mut u32) -> GpStatus {
    read_property(h, out, |g| g.page_unit)
}
pub unsafe extern "win64" fn GdipSetPageUnit(h: Handle, unit: u32) -> GpStatus {
    with_graphics(h, |g| {
        if !(1..=6).contains(&unit) {
            return STATUS_INVALID_PARAMETER;
        }
        g.page_unit = unit;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetCompositingMode(h: Handle, out: *mut u32) -> GpStatus {
    read_property(h, out, |g| g.compositing_mode)
}
pub unsafe extern "win64" fn GdipSetCompositingMode(h: Handle, mode: u32) -> GpStatus {
    if mode > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        g.compositing_mode = mode;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetCompositingQuality(h: Handle, out: *mut i32) -> GpStatus {
    read_property(h, out, |g| g.quality)
}
pub unsafe extern "win64" fn GdipSetCompositingQuality(h: Handle, quality: i32) -> GpStatus {
    with_graphics(h, |g| {
        g.quality = quality;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPixelOffsetMode(h: Handle, out: *mut i32) -> GpStatus {
    read_property(h, out, |g| g.pixel_offset)
}
pub unsafe extern "win64" fn GdipSetPixelOffsetMode(h: Handle, mode: i32) -> GpStatus {
    with_graphics(h, |g| {
        g.pixel_offset = mode;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetTextContrast(h: Handle, out: *mut u32) -> GpStatus {
    read_property(h, out, |g| g.text_contrast)
}
pub unsafe extern "win64" fn GdipSetTextContrast(h: Handle, contrast: u32) -> GpStatus {
    with_graphics(h, |g| {
        g.text_contrast = contrast;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetTextRenderingHint(h: Handle, out: *mut u32) -> GpStatus {
    read_property(h, out, |g| g.text_hint)
}
pub unsafe extern "win64" fn GdipSetTextRenderingHint(h: Handle, hint: u32) -> GpStatus {
    if hint > 5 {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        g.text_hint = hint;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetRenderingOrigin(
    h: Handle,
    x: *mut i32,
    y: *mut i32,
) -> GpStatus {
    if x.is_null() || y.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        x.write_unaligned(g.origin.0);
        y.write_unaligned(g.origin.1);
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetRenderingOrigin(h: Handle, x: i32, y: i32) -> GpStatus {
    with_graphics(h, |g| {
        g.origin = (x, y);
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipMultiplyWorldTransform(
    h: Handle,
    matrix: Handle,
    order: u32,
) -> GpStatus {
    let Some(m) = matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    with_graphics(h, |g| matrix_apply_order(&mut g.world_transform, &m, order))
}

unsafe fn transform_points<P: Copy + Into<GpPointF> + From<GpPointF>>(
    h: Handle,
    dst: u32,
    src: u32,
    pts: *mut P,
    count: i32,
) -> GpStatus {
    if pts.is_null() || count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        let Ok(m) = g.transform_spaces(dst, src) else {
            return STATUS_INVALID_PARAMETER;
        };
        if dst == src {
            return STATUS_OK;
        }
        for i in 0..count as usize {
            let p: GpPointF = pts.add(i).read_unaligned().into();
            let (x, y) = matrix_transform_pt(&m, p.x, p.y);
            pts.add(i).write_unaligned(GpPointF { x, y }.into());
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipTransformPoints(
    h: Handle,
    dst: u32,
    src: u32,
    pts: *mut GpPointF,
    count: i32,
) -> GpStatus {
    transform_points(h, dst, src, pts, count)
}
pub unsafe extern "win64" fn GdipTransformPointsI(
    h: Handle,
    dst: u32,
    src: u32,
    pts: *mut GpPoint,
    count: i32,
) -> GpStatus {
    transform_points(h, dst, src, pts, count)
}

unsafe fn save(g: &mut GpGraphicsObj, container: bool, out: *mut u32) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if g.saved.try_reserve(1).is_err() {
        return STATUS_OUT_OF_MEMORY;
    }
    let Some(index) = u32::try_from(g.saved.len() + 1).ok() else {
        return STATUS_OUT_OF_MEMORY;
    };
    g.saved.push((container, g.state.clone()));
    out.write_unaligned(index);
    STATUS_OK
}
fn restore(h: Handle, index: u32, container: bool) -> GpStatus {
    with_graphics(h, |g| {
        // Wine treats a consumed, unknown or wrong-kind token as a no-op.
        if index != 0
            && g.saved
                .get(index as usize - 1)
                .is_some_and(|s| s.0 == container)
        {
            g.saved.truncate(index as usize);
            g.state = g.saved.pop().unwrap().1;
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSaveGraphics(h: Handle, out: *mut u32) -> GpStatus {
    with_graphics(h, |g| save(g, false, out))
}
pub unsafe extern "win64" fn GdipRestoreGraphics(h: Handle, index: u32) -> GpStatus {
    restore(h, index, false)
}
pub unsafe extern "win64" fn GdipBeginContainer2(h: Handle, out: *mut u32) -> GpStatus {
    with_graphics(h, |g| save(g, true, out))
}
pub unsafe extern "win64" fn GdipEndContainer(h: Handle, index: u32) -> GpStatus {
    restore(h, index, true)
}

pub unsafe extern "win64" fn GdipBeginContainer(
    h: Handle,
    dst: *const GpRectF,
    src: *const GpRectF,
    unit: u32,
    out: *mut u32,
) -> GpStatus {
    if dst.is_null() || src.is_null() || !(2..=6).contains(&unit) {
        return STATUS_INVALID_PARAMETER;
    }
    let (dst, src) = (dst.read_unaligned(), src.read_unaligned());
    with_graphics(h, |g| {
        let (sx, sy) = (unit_factor(unit, g.dpi_x), unit_factor(unit, g.dpi_y));
        let transform = [
            dst.width / (src.width * sx),
            0.0,
            0.0,
            dst.height / (src.height * sy),
            dst.x - src.x * sx,
            dst.y - src.y * sy,
        ];
        if !transform.iter().all(|v| v.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
        let status = save(g, true, out);
        if status != STATUS_OK {
            return status;
        }
        matrix_apply_order(&mut g.world_transform, &transform, MATRIX_ORDER_PREPEND)
    })
}
pub unsafe extern "win64" fn GdipBeginContainerI(
    h: Handle,
    dst: *const GpRect,
    src: *const GpRect,
    unit: u32,
    out: *mut u32,
) -> GpStatus {
    if dst.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    GdipBeginContainer(
        h,
        &dst.read_unaligned().into(),
        &src.read_unaligned().into(),
        unit,
        out,
    )
}

pub unsafe extern "win64" fn GdipCreateBitmapFromGraphics(
    width: i32,
    height: i32,
    h: Handle,
    out: *mut Handle,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    with_graphics(h, |g| {
        let mut bitmap = std::ptr::null_mut();
        let status = GdipCreateBitmapFromScan0(
            width,
            height,
            0,
            PIXEL_FORMAT_32BPP_PARGB,
            std::ptr::null_mut(),
            &mut bitmap,
        );
        if status != STATUS_OK {
            return status;
        }
        let status = GdipBitmapSetResolution(bitmap, g.dpi_x, g.dpi_y);
        if status != STATUS_OK {
            GdipDisposeImage(bitmap);
            return status;
        }
        out.write_unaligned(bitmap);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipCreateFromHDC2(
    hdc: usize,
    device: usize,
    out: *mut Handle,
) -> GpStatus {
    if hdc == 0 {
        return STATUS_OUT_OF_MEMORY;
    }
    if device != 0 {
        log::warn!("GdipCreateFromHDC2: external display devices are unsupported");
        return STATUS_NOT_IMPLEMENTED;
    }
    GdipCreateFromHDC(hdc, out)
}

pub unsafe extern "win64" fn GdipFlush(h: Handle, _intention: u32) -> GpStatus {
    // Both our DIB and image renderers draw synchronously. Acquiring the
    // graphics and target locks waits for all earlier writes to become visible.
    with_graphics(h, |g| {
        match &g.target {
            GraphicsTarget::Image(img) => drop(img.lock().unwrap_or_else(|e| e.into_inner())),
            GraphicsTarget::Recording(r) => drop(r.lock().unwrap_or_else(|e| e.into_inner())),
            GraphicsTarget::Hdc(dc) => {
                if crate::misc::gdi32::GetObjectType(*dc) == 0 {
                    return STATUS_INVALID_PARAMETER;
                }
            }
        }
        STATUS_OK
    })
}
