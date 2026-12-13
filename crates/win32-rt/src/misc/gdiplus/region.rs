// GDI+ regions, clipping and visibility. Semantics adapted from Wine 12.0-rc2
// dlls/gdiplus/{region,graphics}.c. Copyright (C) 2007 Google (Evan Stade),
// 2008 Google (Lei Zhang), 2013 Dmitry Timoshkov and the Wine authors.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::state::with_graphics;
use super::*;
use crate::misc::gdi32::{self, GdiRect, RegionData, POINT};
mod data;
type Handle = *mut c_void;
type Matrix = [f32; 6];
type R<T> = Result<T, GpStatus>;
const INF: i32 = 1 << 22;

#[derive(Clone)]
enum Region {
    Infinite,
    Rect(GpRectF),
    Path(Arc<geometry::PathData>),
    Combined(Arc<data::Expression>),
    Scans(Arc<RegionData>),
}

fn regions() -> &'static Mutex<HashMap<usize, Region>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Region>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}
pub(super) fn clear() {
    regions().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn snapshot(h: Handle) -> R<Region> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    regions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(h as usize))
        .cloned()
        .ok_or(STATUS_INVALID_PARAMETER)
}
fn replace(h: Handle, r: Region) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let mut m = regions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dst) = m.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *dst = r;
    STATUS_OK
}
unsafe fn create(r: Region, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0x1_4757_0000);
    let key = NEXT.fetch_add(8, Ordering::Relaxed);
    regions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, r);
    out.write_unaligned(key as Handle);
    STATUS_OK
}

fn matrix(h: Handle) -> R<Matrix> {
    matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(h as usize))
        .copied()
        .ok_or(STATUS_INVALID_PARAMETER)
}
fn device(g: Handle) -> R<Matrix> {
    if g.is_null() {
        return Ok(MATRIX_IDENTITY);
    }
    let g = get_graphics(g).ok_or(STATUS_INVALID_PARAMETER)?;
    let g = g.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    Ok(g.device_transform())
}
fn round(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}
fn point(m: &Matrix, x: f32, y: f32) -> POINT {
    let (x, y) = matrix_transform_pt(m, x, y);
    POINT {
        x: round(x),
        y: round(y),
    }
}
fn rectf(rc: GdiRect) -> GpRectF {
    GpRectF {
        x: rc.left as f32,
        y: rc.top as f32,
        width: rc.right as f32 - rc.left as f32,
        height: rc.bottom as f32 - rc.top as f32,
    }
}
impl From<GpRectF> for GpRect {
    fn from(rc: GpRectF) -> Self {
        Self {
            x: round(rc.x),
            y: round(rc.y),
            width: round(rc.width),
            height: round(rc.height),
        }
    }
}
fn infinity() -> RegionData {
    RegionData::from_rect(-INF, -INF, INF, INF)
}
fn from_scans(s: RegionData) -> Region {
    if s.rects.len() == 1 && s.extents == infinity().extents {
        Region::Infinite
    } else {
        Region::Scans(Arc::new(s))
    }
}
fn path(h: Handle) -> R<Region> {
    Ok(Region::Path(Arc::new(geometry::region_path(h)?)))
}
impl Region {
    fn transformed(&self, m: &Matrix) -> R<Self> {
        if *m == MATRIX_IDENTITY || matches!(self, Self::Infinite) {
            return Ok(self.clone());
        }
        if !m.iter().all(|v| v.is_finite()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if let Self::Rect(r) = self {
            if m[1] == 0.0 && m[2] == 0.0 {
                let (x, y) = matrix_transform_pt(m, r.x, r.y);
                let (w, h) = (r.width * m[0], r.height * m[3]);
                return Ok(Self::Rect(GpRectF {
                    x: x.min(x + w),
                    y: y.min(y + h),
                    width: w.abs(),
                    height: h.abs(),
                }));
            }
        }
        let mut path = match self {
            Self::Infinite => return Ok(Self::Infinite),
            Self::Combined(expr) => return data::transformed(expr, m),
            Self::Rect(r) => {
                let mut path = geometry::PathData::new(0);
                let status = path.add_rect(*r);
                if status != STATUS_OK {
                    return Err(status);
                }
                path
            }
            Self::Path(p) => {
                let mut copy = geometry::PathData::new(p.fill);
                copy.reserve(p.entries.len())?;
                copy.entries.extend_from_slice(&p.entries);
                copy
            }
            Self::Scans(s) if s.rects.is_empty() => return Ok(self.clone()),
            Self::Scans(s) => data::path_from_scans(s)?,
        };
        path.transform(m);
        Ok(Self::Path(Arc::new(path)))
    }
    fn scans(&self, m: &Matrix) -> R<RegionData> {
        match self.transformed(m)? {
            Self::Infinite => Ok(infinity()),
            Self::Rect(r) => Ok(RegionData::from_rect(
                round(r.x),
                round(r.y),
                round(r.x + r.width),
                round(r.y + r.height),
            )),
            Self::Scans(s) => Ok(s.as_ref().clone()),
            Self::Combined(expr) => Ok(expr.raster.clone()),
            Self::Path(path) => {
                let flat = path.flattened(&MATRIX_IDENTITY, 0.25)?;
                if flat.entries.len() > 1 << 20 {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                let mut paths = Vec::new();
                for f in flat.figures() {
                    paths.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
                    let mut points = Vec::new();
                    points
                        .try_reserve_exact(f.len())
                        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                    points.extend(f.iter().map(|v| POINT {
                        x: round(v.point.x),
                        y: round(v.point.y),
                    }));
                    paths.push(points);
                }
                RegionData::contours(&paths, path.fill != 0, None).ok_or(STATUS_OUT_OF_MEMORY)
            }
        }
    }
    fn bounds(&self) -> GpRectF {
        match self {
            Self::Infinite => rectf(infinity().extents),
            Self::Rect(r) => *r,
            Self::Scans(r) => rectf(r.extents),
            Self::Combined(expr) => rectf(expr.raster.extents),
            Self::Path(path) => {
                let mut iter = path.entries.iter().map(|v| v.point);
                let Some(p) = iter.next() else {
                    return GpRectF::default();
                };
                let (mut x, mut y, mut r, mut b) = (p.x, p.y, p.x, p.y);
                for p in iter {
                    x = x.min(p.x);
                    y = y.min(p.y);
                    r = r.max(p.x);
                    b = b.max(p.y);
                }
                GpRectF {
                    x,
                    y,
                    width: r - x,
                    height: b - y,
                }
            }
        }
    }
}
fn combine(a: &RegionData, b: &RegionData, mode: u32) -> R<RegionData> {
    match mode {
        0 => Some(b.clone()),
        1 => RegionData::intersect(a, b),
        2 => RegionData::union(a, b),
        3 => RegionData::xor(a, b),
        4 => RegionData::subtract(a, b),
        5 => RegionData::subtract(b, a),
        _ => return Err(STATUS_INVALID_PARAMETER),
    }
    .ok_or(STATUS_OUT_OF_MEMORY)
}
fn merge(h: Handle, other: Region, mode: u32) -> GpStatus {
    if mode == 0 {
        return replace(h, other);
    }
    let Ok(cur) = snapshot(h) else {
        return STATUS_INVALID_PARAMETER;
    };
    data::join(cur, other, mode).map_or_else(|s| s, |r| replace(h, r))
}

pub unsafe extern "win64" fn GdipGetRegionDataSize(h: Handle, needed: *mut u32) -> GpStatus {
    if !gdi32::guest_buffer(needed, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    output(needed, || Ok(data::length(&snapshot(h)?)? as u32))
}

pub unsafe extern "win64" fn GdipGetRegionData(
    h: Handle,
    buffer: *mut u8,
    size: u32,
    needed: *mut u32,
) -> GpStatus {
    data::write(h, buffer, size, needed)
}

pub unsafe extern "win64" fn GdipCreateRegionRgnData(
    bytes: *const u8,
    size: i32,
    out: *mut Handle,
) -> GpStatus {
    data::read(bytes, size, out)
}

pub unsafe extern "win64" fn GdipCreateRegion(out: *mut Handle) -> GpStatus {
    create(Region::Infinite, out)
}
pub unsafe extern "win64" fn GdipCreateRegionRect(r: *const GpRectF, out: *mut Handle) -> GpStatus {
    if r.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    create(Region::Rect(r.read_unaligned()), out)
}
pub unsafe extern "win64" fn GdipCreateRegionRectI(r: *const GpRect, out: *mut Handle) -> GpStatus {
    if r.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    create(Region::Rect(r.read_unaligned().into()), out)
}
pub unsafe extern "win64" fn GdipCreateRegionPath(h: Handle, out: *mut Handle) -> GpStatus {
    path(h).map_or_else(|e| e, |r| create(r, out))
}
pub unsafe extern "win64" fn GdipCreateRegionHrgn(hrgn: usize, out: *mut Handle) -> GpStatus {
    let Some(r) = gdi32::snapshot_region(hrgn) else {
        return STATUS_INVALID_PARAMETER;
    };
    create(from_scans(r), out)
}
pub unsafe extern "win64" fn GdipCloneRegion(h: Handle, out: *mut Handle) -> GpStatus {
    snapshot(h).map_or_else(|e| e, |r| create(r, out))
}
pub unsafe extern "win64" fn GdipDeleteRegion(h: Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if regions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h as usize))
        .is_some()
    {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}
pub unsafe extern "win64" fn GdipSetInfinite(h: Handle) -> GpStatus {
    replace(h, Region::Infinite)
}
pub unsafe extern "win64" fn GdipSetEmpty(h: Handle) -> GpStatus {
    replace(h, from_scans(RegionData::empty()))
}

/// Measured ranges can span thousands of lines. Build a balanced union and
/// publish once, instead of copying every earlier line into each new region.
pub(super) fn replace_ranges(h: Handle, rects: &[GpRectF]) -> GpStatus {
    fn union(rects: &[GpRectF]) -> R<Region> {
        match rects {
            [] => Ok(from_scans(RegionData::empty())),
            [rect] => Ok(Region::Rect(*rect)),
            _ => {
                let (left, right) = rects.split_at(rects.len() / 2);
                data::join(union(left)?, union(right)?, 2)
            }
        }
    }
    if let Err(status) = snapshot(h) {
        return status;
    }
    if rects.iter().any(|r| {
        ![r.x, r.y, r.width, r.height, r.x + r.width, r.y + r.height]
            .into_iter()
            .all(f32::is_finite)
    }) {
        return STATUS_INVALID_PARAMETER;
    }
    union(rects).map_or_else(|status| status, |r| replace(h, r))
}

pub unsafe extern "win64" fn GdipCombineRegionRegion(
    h: Handle,
    other: Handle,
    mode: u32,
) -> GpStatus {
    snapshot(other).map_or_else(|e| e, |r| merge(h, r, mode))
}
pub unsafe extern "win64" fn GdipCombineRegionPath(h: Handle, p: Handle, mode: u32) -> GpStatus {
    path(p).map_or_else(|e| e, |r| merge(h, r, mode))
}
pub unsafe extern "win64" fn GdipCombineRegionRect(
    h: Handle,
    r: *const GpRectF,
    mode: u32,
) -> GpStatus {
    if r.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    merge(h, Region::Rect(r.read_unaligned()), mode)
}
pub unsafe extern "win64" fn GdipCombineRegionRectI(
    h: Handle,
    r: *const GpRect,
    mode: u32,
) -> GpStatus {
    if r.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    merge(h, Region::Rect(r.read_unaligned().into()), mode)
}
pub unsafe extern "win64" fn GdipTransformRegion(h: Handle, m: Handle) -> GpStatus {
    snapshot(h)
        .and_then(|r| r.transformed(&matrix(m)?))
        .map_or_else(|e| e, |r| replace(h, r))
}
pub(super) unsafe extern "win64" fn gdip_translate_region(h: Handle, x: f32, y: f32) -> GpStatus {
    snapshot(h)
        .and_then(|r| r.transformed(&[1.0, 0.0, 0.0, 1.0, x, y]))
        .map_or_else(|e| e, |r| replace(h, r))
}
crate::win64_bridge!(fn gdip_translate_region(Handle,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipTranslateRegionI(h: Handle, x: i32, y: i32) -> GpStatus {
    gdip_translate_region(h, x as f32, y as f32)
}

unsafe fn output<T>(out: *mut T, f: impl FnOnce() -> R<T>) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match f() {
        Ok(v) => {
            out.write_unaligned(v);
            STATUS_OK
        }
        Err(s) => s,
    }
}
pub unsafe extern "win64" fn GdipGetRegionBounds(
    h: Handle,
    g: Handle,
    out: *mut GpRectF,
) -> GpStatus {
    output(out, || {
        get_graphics(g).ok_or(STATUS_INVALID_PARAMETER)?;
        Ok(snapshot(h)?.bounds())
    })
}
pub unsafe extern "win64" fn GdipGetRegionBoundsI(
    h: Handle,
    g: Handle,
    out: *mut GpRect,
) -> GpStatus {
    output(out, || {
        get_graphics(g).ok_or(STATUS_INVALID_PARAMETER)?;
        Ok(snapshot(h)?.bounds().into())
    })
}
pub unsafe extern "win64" fn GdipGetRegionHRgn(h: Handle, g: Handle, out: *mut usize) -> GpStatus {
    output(out, || {
        let r = snapshot(h)?;
        let m = device(g)?;
        Ok(if matches!(r, Region::Infinite) {
            0
        } else {
            gdi32::alloc_region(r.scans(&m)?)
        })
    })
}
pub unsafe extern "win64" fn GdipIsEmptyRegion(h: Handle, g: Handle, out: *mut BOOL) -> GpStatus {
    output(out, || {
        get_graphics(g).ok_or(STATUS_INVALID_PARAMETER)?;
        let r = snapshot(h)?.bounds();
        Ok((r.width == 0.0 && r.height == 0.0) as BOOL)
    })
}
pub unsafe extern "win64" fn GdipIsInfiniteRegion(
    h: Handle,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    output(out, || {
        get_graphics(g).ok_or(STATUS_INVALID_PARAMETER)?;
        Ok(matches!(snapshot(h)?, Region::Infinite) as BOOL)
    })
}
pub unsafe extern "win64" fn GdipIsEqualRegion(
    h: Handle,
    other: Handle,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    output(out, || {
        if g.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let m = device(g)?;
        Ok((snapshot(h)?.scans(&m)? == snapshot(other)?.scans(&m)?) as BOOL)
    })
}
pub unsafe extern "win64" fn GdipGetRegionScansCount(
    h: Handle,
    count: *mut u32,
    m: Handle,
) -> GpStatus {
    output(count, || {
        Ok(snapshot(h)?.scans(&matrix(m)?)?.rects.len() as u32)
    })
}
unsafe fn scans<T: From<GpRectF>>(h: Handle, dst: *mut T, count: *mut i32, m: Handle) -> GpStatus {
    output(count, || {
        let scans = snapshot(h)?.scans(&matrix(m)?)?;
        if !dst.is_null() {
            if !gdi32::guest_buffer(dst, scans.rects.len(), true) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for (i, &r) in scans.rects.iter().enumerate() {
                dst.add(i).write_unaligned(rectf(r).into());
            }
        }
        Ok(scans.rects.len() as i32)
    })
}
pub unsafe extern "win64" fn GdipGetRegionScans(
    h: Handle,
    dst: *mut GpRectF,
    count: *mut i32,
    m: Handle,
) -> GpStatus {
    scans(h, dst, count, m)
}
pub unsafe extern "win64" fn GdipGetRegionScansI(
    h: Handle,
    dst: *mut GpRect,
    count: *mut i32,
    m: Handle,
) -> GpStatus {
    scans(h, dst, count, m)
}
pub(super) unsafe extern "win64" fn gdip_is_visible_region_point(
    h: Handle,
    x: f32,
    y: f32,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    output(out, || {
        let m = device(g)?;
        let pt = point(&m, x, y);
        let r = snapshot(h)?;
        Ok((matches!(r, Region::Infinite) || r.scans(&m)?.pt_in_region(pt.x, pt.y)) as BOOL)
    })
}
crate::win64_bridge!(fn gdip_is_visible_region_point(Handle,f32,f32,Handle,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsVisibleRegionPointI(
    h: Handle,
    x: i32,
    y: i32,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    gdip_is_visible_region_point(h, x as f32, y as f32, g, out)
}
pub(super) unsafe extern "win64" fn gdip_is_visible_region_rect(
    h: Handle,
    x: f32,
    y: f32,
    w: f32,
    height: f32,
    _g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    output(out, || {
        let r = snapshot(h)?;
        let rc = GdiRect {
            left: x.ceil() as i32,
            top: y.ceil() as i32,
            right: (x + w).ceil() as i32,
            bottom: (y + height).ceil() as i32,
        };
        Ok(
            (matches!(r, Region::Infinite) || r.scans(&MATRIX_IDENTITY)?.rect_in_region(&rc))
                as BOOL,
        )
    })
}
crate::win64_bridge!(fn gdip_is_visible_region_rect(Handle,f32,f32,f32,f32,Handle,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsVisibleRegionRectI(
    h: Handle,
    x: i32,
    y: i32,
    w: i32,
    height: i32,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    gdip_is_visible_region_rect(h, x as f32, y as f32, w as f32, height as f32, g, out)
}

impl GpGraphicsObj {
    pub(super) fn accepts(&self, x: i32, y: i32) -> bool {
        self.clip.as_ref().is_none_or(|r| r.pt_in_region(x, y))
    }
    fn logical_clip(&self, visible: bool) -> R<Region> {
        let clip = if visible {
            from_scans(self.visible_clip()?)
        } else {
            self.clip
                .as_ref()
                .map_or(Region::Infinite, |r| Region::Scans(r.clone()))
        };
        clip.transformed(&self.transform_spaces(0, 2)?)
    }
    fn visible_clip(&self) -> R<RegionData> {
        let (l, t, r, b) = target_bounds(&self.target);
        let bounds = RegionData::from_rect(l, t, r, b);
        self.clip.as_ref().map_or_else(
            || Ok(bounds.clone()),
            |clip| RegionData::intersect(&bounds, clip).ok_or(STATUS_OUT_OF_MEMORY),
        )
    }
}
fn clip_with(h: Handle, shape: Region, mode: u32, device_space: bool) -> GpStatus {
    with_graphics(h, |g| {
        let m = if device_space {
            MATRIX_IDENTITY
        } else {
            g.device_transform()
        };
        let Ok(r) = shape.scans(&m) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let a = g.clip.as_deref().cloned().unwrap_or_else(infinity);
        let result = match combine(&a, &r, mode) {
            Ok(result) => result,
            Err(status) => return status,
        };
        g.clip = (result != infinity()).then(|| Arc::new(result));
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetClipRegion(h: Handle, r: Handle, mode: u32) -> GpStatus {
    snapshot(r).map_or_else(|e| e, |shape| clip_with(h, shape, mode, false))
}
pub unsafe extern "win64" fn GdipSetClipPath(h: Handle, p: Handle, mode: u32) -> GpStatus {
    path(p).map_or_else(|e| e, |shape| clip_with(h, shape, mode, false))
}
pub unsafe extern "win64" fn GdipSetClipHrgn(h: Handle, hrgn: usize, mode: u32) -> GpStatus {
    let Some(r) = gdi32::snapshot_region(hrgn) else {
        return STATUS_INVALID_PARAMETER;
    };
    clip_with(h, from_scans(r), mode, true)
}
pub unsafe extern "win64" fn GdipSetClipGraphics(h: Handle, source: Handle, mode: u32) -> GpStatus {
    let Some(other) = get_graphics(source) else {
        return STATUS_INVALID_PARAMETER;
    };
    let clip = {
        let src = other.lock().unwrap_or_else(|e| e.into_inner());
        if src.dc.is_some() {
            return STATUS_OBJECT_BUSY;
        }
        src.clip.clone()
    };
    clip_with(h, clip.map_or(Region::Infinite, Region::Scans), mode, true)
}
pub(super) unsafe extern "win64" fn gdip_set_clip_rect(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    mode: u32,
) -> GpStatus {
    if ![x, y, width, height].iter().all(|v| v.is_finite()) {
        return STATUS_INVALID_PARAMETER;
    }
    clip_with(
        h,
        Region::Rect(GpRectF {
            x,
            y,
            width,
            height,
        }),
        mode,
        false,
    )
}
crate::win64_bridge!(fn gdip_set_clip_rect(Handle,f32,f32,f32,f32,u32)->GpStatus);
pub unsafe extern "win64" fn GdipSetClipRectI(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    mode: u32,
) -> GpStatus {
    gdip_set_clip_rect(h, x as f32, y as f32, width as f32, height as f32, mode)
}
pub unsafe extern "win64" fn GdipResetClip(h: Handle) -> GpStatus {
    with_graphics(h, |g| {
        g.clip = None;
        STATUS_OK
    })
}
pub(super) unsafe extern "win64" fn gdip_translate_clip(h: Handle, x: f32, y: f32) -> GpStatus {
    with_graphics(h, |g| {
        let m = g.device_transform();
        if let Some(clip) = &mut g.clip {
            Arc::make_mut(clip).offset(round(x * m[0] + y * m[2]), round(x * m[1] + y * m[3]));
        }
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_translate_clip(Handle,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipTranslateClipI(h: Handle, x: i32, y: i32) -> GpStatus {
    gdip_translate_clip(h, x as f32, y as f32)
}
pub unsafe extern "win64" fn GdipGetClip(h: Handle, dst: Handle) -> GpStatus {
    with_graphics(h, |g| {
        g.logical_clip(false)
            .map_or_else(|e| e, |r| replace(dst, r))
    })
}
unsafe fn clip_bounds<T: From<GpRectF>>(h: Handle, visible: bool, out: *mut T) -> GpStatus {
    with_graphics(h, |g| {
        output(out, || Ok(g.logical_clip(visible)?.bounds().into()))
    })
}
pub unsafe extern "win64" fn GdipGetClipBounds(h: Handle, out: *mut GpRectF) -> GpStatus {
    clip_bounds(h, false, out)
}
pub unsafe extern "win64" fn GdipGetClipBoundsI(h: Handle, out: *mut GpRect) -> GpStatus {
    clip_bounds(h, false, out)
}
pub unsafe extern "win64" fn GdipGetVisibleClipBounds(h: Handle, out: *mut GpRectF) -> GpStatus {
    clip_bounds(h, true, out)
}
pub unsafe extern "win64" fn GdipGetVisibleClipBoundsI(h: Handle, out: *mut GpRect) -> GpStatus {
    clip_bounds(h, true, out)
}
pub unsafe extern "win64" fn GdipIsClipEmpty(h: Handle, out: *mut BOOL) -> GpStatus {
    with_graphics(h, |g| {
        output(out, || {
            Ok(g.clip.as_ref().is_some_and(|c| c.rects.is_empty()) as BOOL)
        })
    })
}
pub unsafe extern "win64" fn GdipIsVisibleClipEmpty(h: Handle, out: *mut BOOL) -> GpStatus {
    with_graphics(h, |g| {
        output(out, || Ok(g.visible_clip()?.rects.is_empty() as BOOL))
    })
}
pub(super) unsafe extern "win64" fn gdip_is_visible_point(
    h: Handle,
    x: f32,
    y: f32,
    out: *mut BOOL,
) -> GpStatus {
    with_graphics(h, |g| {
        output(out, || {
            let pt = point(&g.device_transform(), x, y);
            Ok(g.visible_clip()?.pt_in_region(pt.x, pt.y) as BOOL)
        })
    })
}
crate::win64_bridge!(fn gdip_is_visible_point(Handle,f32,f32,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsVisiblePointI(
    h: Handle,
    x: i32,
    y: i32,
    out: *mut BOOL,
) -> GpStatus {
    gdip_is_visible_point(h, x as f32, y as f32, out)
}
pub(super) unsafe extern "win64" fn gdip_is_visible_rect(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    out: *mut BOOL,
) -> GpStatus {
    with_graphics(h, |g| {
        output(out, || {
            let rc = Region::Rect(GpRectF {
                x,
                y,
                width,
                height,
            })
            .scans(&g.device_transform())?;
            Ok((!RegionData::intersect(&g.visible_clip()?, &rc)
                .ok_or(STATUS_OUT_OF_MEMORY)?
                .rects
                .is_empty()) as BOOL)
        })
    })
}
crate::win64_bridge!(fn gdip_is_visible_rect(Handle,f32,f32,f32,f32,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsVisibleRectI(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    out: *mut BOOL,
) -> GpStatus {
    gdip_is_visible_rect(h, x as f32, y as f32, width as f32, height as f32, out)
}

pub unsafe extern "win64" fn GdipFillRegion(h: Handle, brush: Handle, region: Handle) -> GpStatus {
    let brush = match snapshot_brush(brush) {
        Ok(brush) => brush,
        Err(status) => return status,
    };
    let Ok(shape) = snapshot(region) else {
        return STATUS_INVALID_PARAMETER;
    };
    with_graphics(h, |g| {
        let Ok(r) = shape.scans(&g.device_transform()) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let Ok(clip) = g.visible_clip() else {
            return STATUS_OUT_OF_MEMORY;
        };
        let Some(visible) = RegionData::intersect(&clip, &r) else {
            return STATUS_OUT_OF_MEMORY;
        };
        let Some(target) = g.target.raster() else {
            // Region scans are already in device coordinates. Encode all
            // rectangles as a single alternate-fill path, so the destination
            // sees either the complete record or a failure.
            let mut path = geometry::PathData::new(0);
            for rc in visible.rects {
                let status = path.add_rect(rectf(rc));
                if status != STATUS_OK {
                    return status;
                }
            }
            return recording::fill_path(g, &brush, &path).map_or_else(|s| s, |_| STATUS_OK);
        };
        let sampler = match brush.sampler(g) {
            Ok(sampler) => sampler,
            Err(status) => return status,
        };
        let replace = g.compositing_mode == 1;
        let mut img = match target {
            RasterTarget::Image(entry) => Some(entry.lock().unwrap_or_else(|e| e.into_inner())),
            RasterTarget::Hdc(_) => None,
        };
        if img.as_ref().is_some_and(|i| i.lock_state.is_some()) {
            return STATUS_OBJECT_BUSY;
        }
        for rc in visible.rects {
            for y in rc.top..rc.bottom {
                for x in rc.left..rc.right {
                    let color = sampler.at(x, y);
                    if let Some(img) = img.as_mut() {
                        let c = if replace {
                            color
                        } else {
                            alpha_blend_argb(
                                read_pixel_argb(img, x as u32, y as u32).unwrap_or(0),
                                color,
                            )
                        };
                        if !write_pixel_argb(img, x as u32, y as u32, c) {
                            return STATUS_GENERIC_ERROR;
                        }
                    } else if let GraphicsTarget::Hdc(dc) = &g.target {
                        plot_hdc_pixel(*dc, x, y, color, replace);
                    }
                }
            }
        }
        STATUS_OK
    })
}
