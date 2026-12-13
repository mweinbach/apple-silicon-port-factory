//! GDI+ path, custom-cap and pen operations. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/{gdiplus,graphicspath,customlinecap,pen,graphics}.c.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;
const START: u8 = 0;
const LINE: u8 = 1;
const BEZIER: u8 = 3;
const TYPE_MASK: u8 = 7;
const MARKER: u8 = 0x20;
const CLOSE: u8 = 0x80;
const CUSTOM: u32 = 0xff;
const MAX_POINTS: usize = MAX_OWNED_BYTES / std::mem::size_of::<Vertex>();

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub(super) point: GpPointF,
    pub(super) kind: u8,
}

#[derive(Clone)]
pub(super) struct PathData {
    pub(super) entries: Vec<Vertex>,
    pub(super) fill: u32,
    new_figure: bool,
}

impl PathData {
    pub(super) fn new(fill: u32) -> Self {
        Self {
            entries: Vec::new(),
            fill,
            new_figure: true,
        }
    }

    pub(super) fn reserve(&mut self, count: usize) -> Result<(), GpStatus> {
        if count > MAX_POINTS - self.entries.len() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.entries
            .try_reserve(count)
            .map_err(|_| STATUS_OUT_OF_MEMORY)
    }

    // Start a figure after an explicit break, otherwise join to the previous
    // endpoint. With a shared endpoint the first new vertex is redundant.
    fn append(&mut self, points: &[GpPointF], kind: u8, closed: bool) -> GpStatus {
        let start = closed || self.new_figure || self.entries.is_empty();
        let skip = !start && self.entries.last().map(|v| &v.point) == points.first();
        let points = &points[usize::from(skip)..];
        if points.is_empty() {
            return STATUS_OK;
        }
        if let Err(status) = self.reserve(points.len()) {
            return status;
        }
        let first = if start {
            START
        } else if skip {
            kind
        } else {
            LINE
        };
        for (i, &point) in points.iter().enumerate() {
            self.entries.push(Vertex {
                point,
                kind: if i == 0 { first } else { kind },
            });
        }
        if closed {
            self.entries.last_mut().unwrap().kind |= CLOSE;
        }
        self.new_figure = closed;
        STATUS_OK
    }

    pub(super) fn add_rect(&mut self, r: GpRectF) -> GpStatus {
        if r.width <= 0.0 || r.height <= 0.0 {
            return STATUS_OK;
        }
        self.append(
            &[
                GpPointF { x: r.x, y: r.y },
                GpPointF {
                    x: r.x + r.width,
                    y: r.y,
                },
                GpPointF {
                    x: r.x + r.width,
                    y: r.y + r.height,
                },
                GpPointF {
                    x: r.x,
                    y: r.y + r.height,
                },
            ],
            LINE,
            true,
        )
    }

    pub(super) fn transform(&mut self, m: &[f32; 6]) {
        for v in &mut self.entries {
            let (x, y) = matrix_transform_pt(m, v.point.x, v.point.y);
            v.point = GpPointF { x, y };
        }
    }
}

#[derive(Clone)]
pub(super) struct LineCap {
    path: Arc<PathData>,
    arrow: Option<Arrow>,
    fill: BOOL,
    base: u32,
    inset: f32,
    stroke: [u32; 2],
    join: u32,
    scale: f32,
}

#[derive(Clone, Copy)]
struct Arrow {
    height: f32,
    width: f32,
    middle: f32,
}

impl LineCap {
    fn new(path: PathData, fill: BOOL, base: u32, inset: f32) -> Self {
        Self {
            path: Arc::new(path),
            fill,
            base,
            inset,
            arrow: None,
            stroke: [0, 0],
            join: 0,
            scale: 1.0,
        }
    }

    fn update_arrow(&mut self) {
        let Some(Arrow {
            height,
            width,
            middle,
        }) = self.arrow
        else {
            return;
        };
        let mut path = PathData::new(0);
        let left = GpPointF {
            x: -width / 2.0,
            y: -height,
        };
        let right = GpPointF {
            x: width / 2.0,
            y: -height,
        };
        let tip = GpPointF::default();
        if self.fill != 0 {
            path.append(
                &[
                    right,
                    tip,
                    left,
                    GpPointF {
                        x: 0.0,
                        y: middle - height,
                    },
                ],
                LINE,
                true,
            );
        } else {
            path.append(&[left, tip, right], LINE, false);
        }
        self.path = Arc::new(path);
        self.inset = if width == 0.0 { 0.0 } else { height / width };
    }
}

type Table<T> = Mutex<HashMap<usize, T>>;

pub(super) fn paths() -> &'static Table<PathData> {
    static PATHS: OnceLock<Table<PathData>> = OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn caps() -> &'static Table<LineCap> {
    static CAPS: OnceLock<Table<LineCap>> = OnceLock::new();
    CAPS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn clear_geometry() {
    iterator::clear();
    paths().lock().unwrap_or_else(|e| e.into_inner()).clear();
    caps().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn access<T>(table: &Table<T>, h: Handle, f: impl FnOnce(&mut T) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let mut map = table.lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = map.get_mut(&(h as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    f(obj)
}

unsafe fn query<T, V>(
    table: &Table<T>,
    h: Handle,
    out: *mut V,
    f: impl FnOnce(&T) -> V,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(table, h, |obj| {
        out.write_unaligned(f(obj));
        STATUS_OK
    })
}

unsafe fn insert<T>(table: &Table<T>, object: T, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // One non-overlapping namespace for path and line-cap handles.
    static NEXT: AtomicUsize = AtomicUsize::new(0x1_4756_0000);
    let key = NEXT.fetch_add(8, Ordering::Relaxed);
    table
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, object);
    out.write_unaligned(key as Handle);
    STATUS_OK
}

fn snapshot<T: Clone>(table: &Table<T>, h: Handle) -> Option<T> {
    table
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(h as usize))
        .cloned()
}

fn remove<T>(table: &Table<T>, h: Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if table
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

pub unsafe extern "win64" fn GdipCreatePath(fill: u32, out: *mut Handle) -> GpStatus {
    insert(paths(), PathData::new(fill), out)
}

impl From<GpPoint> for GpPointF {
    fn from(p: GpPoint) -> Self {
        Self {
            x: p.x as f32,
            y: p.y as f32,
        }
    }
}

fn rounded(v: f32) -> i32 {
    (v + 0.5).floor() as i32
}

impl From<GpPointF> for GpPoint {
    fn from(p: GpPointF) -> Self {
        Self {
            x: rounded(p.x),
            y: rounded(p.y),
        }
    }
}

unsafe fn create_path2<P: Copy + Into<GpPointF>>(
    points: *const P,
    types: *const u8,
    count: i32,
    fill: u32,
    out: *mut Handle,
) -> GpStatus {
    if points.is_null() || types.is_null() || out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if count <= 0 || count as usize > MAX_POINTS {
        out.write_unaligned(std::ptr::null_mut());
        return STATUS_OUT_OF_MEMORY;
    }
    let count = count as usize;
    if !guest_buffer(points, count, false) || !guest_buffer(types, count, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut data = PathData::new(fill);
    if count > 1 && types.add(count - 1).read() & TYPE_MASK == START {
        return insert(paths(), data, out);
    }
    if let Err(e) = data.reserve(count) {
        return e;
    }
    let mut bezier_count = 0;
    for i in 0..count {
        let kind = if i == 0 { START } else { types.add(i).read() };
        if kind & TYPE_MASK == BEZIER {
            bezier_count = (bezier_count + 1) % 3;
        } else if bezier_count != 0 {
            break;
        }
        data.entries.push(Vertex {
            point: points.add(i).read_unaligned().into(),
            kind,
        });
    }
    if bezier_count != 0 {
        data.entries.clear();
    }
    insert(paths(), data, out)
}

pub unsafe extern "win64" fn GdipCreatePath2(
    points: *const GpPointF,
    types: *const u8,
    count: i32,
    fill: u32,
    out: *mut Handle,
) -> GpStatus {
    create_path2(points, types, count, fill, out)
}
pub unsafe extern "win64" fn GdipCreatePath2I(
    points: *const GpPoint,
    types: *const u8,
    count: i32,
    fill: u32,
    out: *mut Handle,
) -> GpStatus {
    create_path2(points, types, count, fill, out)
}
pub unsafe extern "win64" fn GdipDeletePath(h: Handle) -> GpStatus {
    remove(paths(), h)
}
pub unsafe extern "win64" fn GdipClonePath(h: Handle, out: *mut Handle) -> GpStatus {
    let Some(data) = snapshot(paths(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    insert(paths(), data, out)
}
pub unsafe extern "win64" fn GdipResetPath(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        *p = PathData::new(0);
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipStartPathFigure(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        p.new_figure = true;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipClosePathFigure(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        if let Some(v) = p.entries.last_mut() {
            v.kind |= CLOSE;
            p.new_figure = true;
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipClosePathFigures(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        for i in 1..p.entries.len() {
            if p.entries[i].kind & TYPE_MASK == START {
                p.entries[i - 1].kind |= CLOSE;
            }
        }
        p.new_figure = true;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetPathMarker(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        if let Some(v) = p.entries.last_mut() {
            v.kind |= MARKER;
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipClearPathMarkers(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        for v in &mut p.entries {
            v.kind &= !MARKER;
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPathFillMode(h: Handle, out: *mut u32) -> GpStatus {
    query(paths(), h, out, |p| p.fill)
}
pub unsafe extern "win64" fn GdipSetPathFillMode(h: Handle, fill: u32) -> GpStatus {
    access(paths(), h, |p| {
        p.fill = fill;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPointCount(h: Handle, out: *mut i32) -> GpStatus {
    query(paths(), h, out, |p| p.entries.len() as i32)
}
pub unsafe extern "win64" fn GdipGetPathLastPoint(h: Handle, out: *mut GpPointF) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(paths(), h, |p| {
        if let Some(v) = p.entries.last() {
            out.write_unaligned(v.point);
        }
        STATUS_OK
    })
}

unsafe fn copy_vertices<T>(
    h: Handle,
    out: *mut T,
    count: i32,
    f: impl Fn(&Vertex) -> T,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(paths(), h, |p| {
        if count < p.entries.len() as i32 {
            return STATUS_INSUFFICIENT_BUFFER;
        }
        if !guest_buffer(out, p.entries.len(), true) {
            return STATUS_INVALID_PARAMETER;
        }
        for (i, v) in p.entries.iter().enumerate() {
            out.add(i).write_unaligned(f(v));
        }
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPathPoints(
    h: Handle,
    out: *mut GpPointF,
    count: i32,
) -> GpStatus {
    copy_vertices(h, out, count, |v| v.point)
}
pub unsafe extern "win64" fn GdipGetPathPointsI(
    h: Handle,
    out: *mut GpPoint,
    count: i32,
) -> GpStatus {
    if count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    copy_vertices(h, out, count, |v| v.point.into())
}
pub unsafe extern "win64" fn GdipGetPathTypes(h: Handle, out: *mut u8, count: i32) -> GpStatus {
    copy_vertices(h, out, count, |v| v.kind)
}

/// Win64 GpPathData holds Count at +0 and two pointers at +8 and +16.
/// Leave the caller's four alignment bytes untouched.
pub unsafe extern "win64" fn GdipGetPathData(h: Handle, data: *mut u8) -> GpStatus {
    if !guest_buffer(data, 24, false) || !guest_buffer(data, 4, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let points = data.add(8).cast::<*mut GpPointF>().read_unaligned();
    let types = data.add(16).cast::<*mut u8>().read_unaligned();
    if points.is_null() || types.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(paths(), h, |p| {
        if data.cast::<i32>().read_unaligned() < p.entries.len() as i32 {
            return STATUS_OUT_OF_MEMORY;
        }
        let n = p.entries.len();
        if !guest_buffer(points, n, true) || !guest_buffer(types, n, true) {
            return STATUS_INVALID_PARAMETER;
        }
        for (i, v) in p.entries.iter().enumerate() {
            points.add(i).write_unaligned(v.point);
            types.add(i).write(v.kind);
        }
        data.cast::<i32>().write_unaligned(p.entries.len() as i32);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipTransformPath(h: Handle, matrix: Handle) -> GpStatus {
    let m = if matrix.is_null() {
        MATRIX_IDENTITY
    } else {
        let Some(m) = snapshot(matrices(), matrix) else {
            return STATUS_INVALID_PARAMETER;
        };
        m
    };
    access(paths(), h, |p| {
        p.transform(&m);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipAddPathPath(h: Handle, other: Handle, connect: BOOL) -> GpStatus {
    let Some(mut other) = snapshot(paths(), other) else {
        return STATUS_INVALID_PARAMETER;
    };
    access(paths(), h, |p| {
        let Some(first) = other.entries.first_mut() else {
            return STATUS_OK;
        };
        first.kind = if p.new_figure || connect == 0 {
            START
        } else {
            LINE
        };
        if let Err(e) = p.reserve(other.entries.len()) {
            return e;
        }
        p.entries.append(&mut other.entries);
        p.new_figure = false;
        STATUS_OK
    })
}

pub(super) unsafe extern "win64" fn gdip_add_path_line(
    h: Handle,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        p.append(
            &[GpPointF { x: x1, y: y1 }, GpPointF { x: x2, y: y2 }],
            LINE,
            false,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_line(Handle,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathLineI(
    h: Handle,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
) -> GpStatus {
    gdip_add_path_line(h, x1 as f32, y1 as f32, x2 as f32, y2 as f32)
}

unsafe fn read_points<P: Copy + Into<GpPointF>>(
    points: *const P,
    count: i32,
    min: i32,
) -> Result<Vec<GpPointF>, GpStatus> {
    if points.is_null() || count < min {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if count as usize > MAX_POINTS {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if !guest_buffer(points, count as usize, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(count as usize)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    for i in 0..count as usize {
        buffer.push(points.add(i).read_unaligned().into());
    }
    Ok(buffer)
}

unsafe fn append_array<P: Copy + Into<GpPointF>>(
    h: Handle,
    points: *const P,
    count: i32,
    kind: u8,
    closed: bool,
) -> GpStatus {
    let min = if closed {
        3
    } else if kind == BEZIER {
        4
    } else {
        1
    };
    if kind == BEZIER && count % 3 != 1 {
        return STATUS_INVALID_PARAMETER;
    }
    access(paths(), h, |p| match read_points(points, count, min) {
        Ok(pts) => p.append(&pts, kind, closed),
        Err(e) => e,
    })
}
pub unsafe extern "win64" fn GdipAddPathLine2(
    h: Handle,
    pts: *const GpPointF,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, LINE, false)
}
pub unsafe extern "win64" fn GdipAddPathLine2I(
    h: Handle,
    pts: *const GpPoint,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, LINE, false)
}
pub unsafe extern "win64" fn GdipAddPathPolygon(
    h: Handle,
    pts: *const GpPointF,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, LINE, true)
}
pub unsafe extern "win64" fn GdipAddPathPolygonI(
    h: Handle,
    pts: *const GpPoint,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, LINE, true)
}
pub unsafe extern "win64" fn GdipAddPathBeziers(
    h: Handle,
    pts: *const GpPointF,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, BEZIER, false)
}
pub unsafe extern "win64" fn GdipAddPathBeziersI(
    h: Handle,
    pts: *const GpPoint,
    count: i32,
) -> GpStatus {
    append_array(h, pts, count, BEZIER, false)
}

pub(super) unsafe extern "win64" fn gdip_add_path_rectangle(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        p.add_rect(GpRectF {
            x,
            y,
            width,
            height,
        })
    })
}
crate::win64_bridge!(fn gdip_add_path_rectangle(Handle,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathRectangleI(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    gdip_add_path_rectangle(h, x as f32, y as f32, width as f32, height as f32)
}

// Cap and pen copies are independent. Sharing the immutable vertex snapshot
// avoids holding a path-table lock during drawing or across another call.
pub(super) unsafe extern "win64" fn gdip_create_custom_line_cap(
    fill: Handle,
    stroke: Handle,
    base: u32,
    inset: f32,
    out: *mut Handle,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(path) = snapshot(paths(), if !stroke.is_null() { stroke } else { fill }) else {
        return STATUS_INVALID_PARAMETER;
    };
    insert(
        caps(),
        LineCap::new(path, (!fill.is_null()) as BOOL, base, inset),
        out,
    )
}
crate::win64_bridge!(fn gdip_create_custom_line_cap(Handle,Handle,u32,f32,*mut Handle) -> GpStatus);

pub(super) unsafe extern "win64" fn gdip_create_adjustable_arrow_cap(
    height: f32,
    width: f32,
    fill: BOOL,
    out: *mut Handle,
) -> GpStatus {
    let mut cap = LineCap::new(PathData::new(0), fill, 3, 0.0);
    cap.arrow = Some(Arrow {
        height,
        width,
        middle: 0.0,
    });
    cap.update_arrow();
    insert(caps(), cap, out)
}
crate::win64_bridge!(fn gdip_create_adjustable_arrow_cap(f32,f32,BOOL,*mut Handle)->GpStatus);

pub unsafe extern "win64" fn GdipCloneCustomLineCap(h: Handle, out: *mut Handle) -> GpStatus {
    let Some(cap) = snapshot(caps(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    insert(caps(), cap, out)
}
pub unsafe extern "win64" fn GdipDeleteCustomLineCap(h: Handle) -> GpStatus {
    remove(caps(), h)
}
pub unsafe extern "win64" fn GdipGetCustomLineCapType(h: Handle, out: *mut u32) -> GpStatus {
    query(caps(), h, out, |cap| u32::from(cap.arrow.is_some()))
}
pub unsafe extern "win64" fn GdipGetCustomLineCapStrokeCaps(
    h: Handle,
    start: *mut u32,
    end: *mut u32,
) -> GpStatus {
    if start.is_null() || end.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(caps(), h, |cap| {
        start.write_unaligned(cap.stroke[0]);
        end.write_unaligned(cap.stroke[1]);
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetCustomLineCapStrokeCaps(
    h: Handle,
    start: u32,
    end: u32,
) -> GpStatus {
    if start > 3 || end > 3 {
        return STATUS_INVALID_PARAMETER;
    }
    access(caps(), h, |cap| {
        cap.stroke = [start, end];
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetCustomLineCapBaseCap(h: Handle, out: *mut u32) -> GpStatus {
    query(caps(), h, out, |cap| cap.base)
}
pub unsafe extern "win64" fn GdipSetCustomLineCapBaseCap(h: Handle, base: u32) -> GpStatus {
    if base > 3 {
        return STATUS_INVALID_PARAMETER;
    }
    access(caps(), h, |cap| {
        cap.base = base;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetCustomLineCapStrokeJoin(h: Handle, out: *mut u32) -> GpStatus {
    query(caps(), h, out, |cap| cap.join)
}
pub unsafe extern "win64" fn GdipSetCustomLineCapStrokeJoin(h: Handle, join: u32) -> GpStatus {
    access(caps(), h, |cap| {
        cap.join = join;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetCustomLineCapBaseInset(h: Handle, out: *mut f32) -> GpStatus {
    query(caps(), h, out, |cap| cap.inset)
}
pub(super) unsafe extern "win64" fn gdip_set_custom_line_cap_base_inset(
    h: Handle,
    inset: f32,
) -> GpStatus {
    access(caps(), h, |cap| {
        cap.inset = inset;
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_custom_line_cap_base_inset(Handle,f32)->GpStatus);
pub unsafe extern "win64" fn GdipGetCustomLineCapWidthScale(h: Handle, out: *mut f32) -> GpStatus {
    query(caps(), h, out, |cap| cap.scale)
}
pub(super) unsafe extern "win64" fn gdip_set_custom_line_cap_width_scale(
    h: Handle,
    scale: f32,
) -> GpStatus {
    access(caps(), h, |cap| {
        cap.scale = scale;
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_custom_line_cap_width_scale(Handle,f32)->GpStatus);

unsafe fn get_arrow<T>(h: Handle, out: *mut T, f: impl FnOnce(Arrow, BOOL) -> T) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(caps(), h, |cap| {
        let Some(arrow) = cap.arrow else {
            return STATUS_INVALID_PARAMETER;
        };
        out.write_unaligned(f(arrow, cap.fill));
        STATUS_OK
    })
}
fn set_arrow(h: Handle, f: impl FnOnce(&mut Arrow, &mut BOOL)) -> GpStatus {
    access(caps(), h, |cap| {
        let Some(arrow) = &mut cap.arrow else {
            return STATUS_INVALID_PARAMETER;
        };
        f(arrow, &mut cap.fill);
        cap.update_arrow();
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetAdjustableArrowCapHeight(h: Handle, out: *mut f32) -> GpStatus {
    get_arrow(h, out, |a, _| a.height)
}
pub unsafe extern "win64" fn GdipGetAdjustableArrowCapWidth(h: Handle, out: *mut f32) -> GpStatus {
    get_arrow(h, out, |a, _| a.width)
}
pub unsafe extern "win64" fn GdipGetAdjustableArrowCapMiddleInset(
    h: Handle,
    out: *mut f32,
) -> GpStatus {
    get_arrow(h, out, |a, _| a.middle)
}
pub unsafe extern "win64" fn GdipGetAdjustableArrowCapFillState(
    h: Handle,
    out: *mut BOOL,
) -> GpStatus {
    get_arrow(h, out, |_, fill| fill)
}
pub unsafe extern "win64" fn GdipSetAdjustableArrowCapFillState(h: Handle, fill: BOOL) -> GpStatus {
    set_arrow(h, |_, f| *f = fill)
}
pub(super) unsafe extern "win64" fn gdip_set_adjustable_arrow_cap_height(
    h: Handle,
    v: f32,
) -> GpStatus {
    set_arrow(h, |a, _| a.height = v)
}
crate::win64_bridge!(fn gdip_set_adjustable_arrow_cap_height(Handle,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_set_adjustable_arrow_cap_width(
    h: Handle,
    v: f32,
) -> GpStatus {
    set_arrow(h, |a, _| a.width = v)
}
crate::win64_bridge!(fn gdip_set_adjustable_arrow_cap_width(Handle,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_set_adjustable_arrow_cap_middle_inset(
    h: Handle,
    v: f32,
) -> GpStatus {
    set_arrow(h, |a, _| a.middle = v)
}
crate::win64_bridge!(fn gdip_set_adjustable_arrow_cap_middle_inset(Handle,f32)->GpStatus);

pub unsafe extern "win64" fn GdipGetPenUnit(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |pen| pen.unit)
}
pub unsafe extern "win64" fn GdipSetPenUnit(h: Handle, unit: u32) -> GpStatus {
    if !matches!(unit, 0 | 2..=6) {
        return STATUS_INVALID_PARAMETER;
    }
    access(pens(), h, |pen| {
        pen.unit = unit;
        STATUS_OK
    })
}
pub(super) unsafe extern "win64" fn gdip_create_pen2(
    brush: Handle,
    width: f32,
    unit: u32,
    out: *mut Handle,
) -> GpStatus {
    match snapshot_brush(brush) {
        Ok(brush) => create_pen(brush, width, unit, out),
        Err(status) => status,
    }
}
crate::win64_bridge!(fn gdip_create_pen2(Handle,f32,u32,*mut Handle)->GpStatus);
pub unsafe extern "win64" fn GdipClonePen(h: Handle, out: *mut Handle) -> GpStatus {
    let Some(copy) = snapshot(pens(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    insert(pens(), copy, out)
}
pub unsafe extern "win64" fn GdipCloneBrush(h: Handle, out: *mut Handle) -> GpStatus {
    match snapshot_brush(h) {
        Ok(copy) => insert_brush(copy, out),
        Err(status) => status,
    }
}
pub unsafe extern "win64" fn GdipGetBrushType(h: Handle, out: *mut u32) -> GpStatus {
    query(brushes(), h, out, GpBrushObj::kind)
}
pub unsafe extern "win64" fn GdipGetPenFillType(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |pen| pen.brush.kind())
}
pub unsafe extern "win64" fn GdipSetPenBrushFill(h: Handle, brush: Handle) -> GpStatus {
    let Some(b) = snapshot(brushes(), brush) else {
        return STATUS_INVALID_PARAMETER;
    };
    access(pens(), h, |pen| {
        pen.brush = b;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenBrushFill(h: Handle, out: *mut Handle) -> GpStatus {
    let Some(pen) = snapshot(pens(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    insert_brush(pen.brush, out)
}
fn set_pen_cap(h: Handle, cap: Handle, index: usize) -> GpStatus {
    let Some(cap) = snapshot(caps(), cap) else {
        return STATUS_INVALID_PARAMETER;
    };
    access(pens(), h, |p| {
        p.custom[index] = Some(cap);
        p.line_caps[index] = CUSTOM;
        STATUS_OK
    })
}
unsafe fn get_pen_cap(h: Handle, out: *mut Handle, index: usize) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(pen) = snapshot(pens(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    if let Some(cap) = pen.custom[index].clone() {
        insert(caps(), cap, out)
    } else {
        out.write_unaligned(std::ptr::null_mut());
        STATUS_OK
    }
}
pub unsafe extern "win64" fn GdipSetPenCustomStartCap(h: Handle, cap: Handle) -> GpStatus {
    set_pen_cap(h, cap, 0)
}
pub unsafe extern "win64" fn GdipSetPenCustomEndCap(h: Handle, cap: Handle) -> GpStatus {
    set_pen_cap(h, cap, 1)
}
pub unsafe extern "win64" fn GdipGetPenCustomStartCap(h: Handle, out: *mut Handle) -> GpStatus {
    get_pen_cap(h, out, 0)
}
pub unsafe extern "win64" fn GdipGetPenCustomEndCap(h: Handle, out: *mut Handle) -> GpStatus {
    get_pen_cap(h, out, 1)
}
pub unsafe extern "win64" fn GdipGetPenStartCap(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |p| p.line_caps[0])
}
pub unsafe extern "win64" fn GdipGetPenEndCap(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |p| p.line_caps[1])
}
pub unsafe extern "win64" fn GdipSetPenStartCap(h: Handle, cap: u32) -> GpStatus {
    access(pens(), h, |p| {
        p.custom[0] = None;
        p.line_caps[0] = cap;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetPenEndCap(h: Handle, cap: u32) -> GpStatus {
    access(pens(), h, |p| {
        p.custom[1] = None;
        p.line_caps[1] = cap;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenMiterLimit(h: Handle, out: *mut f32) -> GpStatus {
    query(pens(), h, out, |p| p.miter)
}
pub(super) unsafe extern "win64" fn gdip_set_pen_miter_limit(h: Handle, v: f32) -> GpStatus {
    access(pens(), h, |p| {
        p.miter = v;
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_pen_miter_limit(Handle,f32)->GpStatus);

pub unsafe extern "win64" fn GdipGetPathWorldBounds(
    h: Handle,
    out: *mut GpRectF,
    matrix: Handle,
    pen: Handle,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let m = if matrix.is_null() {
        MATRIX_IDENTITY
    } else {
        let Some(m) = snapshot(matrices(), matrix) else {
            return STATUS_INVALID_PARAMETER;
        };
        m
    };
    let p = if pen.is_null() {
        None
    } else {
        let Some(pen) = snapshot(pens(), pen) else {
            return STATUS_INVALID_PARAMETER;
        };
        Some(pen)
    };
    access(paths(), h, |path| {
        if path.entries.len() < 2 {
            out.write_unaligned(GpRectF::default());
            return STATUS_OK;
        }
        let (mut xmin, mut ymin, mut xmax, mut ymax) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for v in &path.entries {
            xmin = xmin.min(v.point.x);
            ymin = ymin.min(v.point.y);
            xmax = xmax.max(v.point.x);
            ymax = ymax.max(v.point.y);
        }
        // GDI+ transforms the four corners of the original bounding box.
        let mut x = f32::INFINITY;
        let mut y = f32::INFINITY;
        for (px, py) in [(xmin, ymin), (xmax, ymin), (xmax, ymax), (xmin, ymax)] {
            let (tx, ty) = matrix_transform_pt(&m, px, py);
            x = x.min(tx);
            y = y.min(ty);
        }
        let mut pad = 0.0;
        if let Some(p) = p {
            pad = p.width * 0.5;
            if path.entries.len() > 2 {
                pad = pad.max(p.width * p.miter * 0.5);
            }
            if p.line_caps[1] & 0x10 != 0 {
                pad = pad.max(2.2 * p.width);
            }
        }
        let w = xmax - xmin;
        let h = ymax - ymin;
        out.write_unaligned(GpRectF {
            x: x - pad,
            y: y - pad,
            width: w * m[0].abs() + h * m[2].abs() + 2.0 * pad,
            height: w * m[1].abs() + h * m[3].abs() + 2.0 * pad,
        });
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPathWorldBoundsI(
    h: Handle,
    out: *mut GpRect,
    matrix: Handle,
    pen: Handle,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut r = GpRectF::default();
    let status = GdipGetPathWorldBounds(h, &mut r, matrix, pen);
    if status == STATUS_OK {
        out.write_unaligned(GpRect {
            x: rounded(r.x),
            y: rounded(r.y),
            width: rounded(r.width),
            height: rounded(r.height),
        });
    }
    status
}

// Cubic paths follow Wine 12.0-rc2 dlls/gdiplus/{gdiplus,graphicspath}.c.
// Split with de Casteljau at t=1/2. Bound both recursion and output size even
// for subnormal tolerances, coincident control points or very large coordinates.
fn midpoint(a: GpPointF, b: GpPointF) -> GpPointF {
    GpPointF {
        x: a.x * 0.5 + b.x * 0.5,
        y: a.y * 0.5 + b.y * 0.5,
    }
}

impl PathData {
    fn push(&mut self, point: GpPointF, kind: u8) -> Result<(), GpStatus> {
        self.reserve(1)?;
        self.entries.push(Vertex { point, kind });
        Ok(())
    }

    fn flatten_cubic(
        &mut self,
        controls: [GpPointF; 4],
        flags: u8,
        tolerance: f32,
        depth: u8,
    ) -> Result<(), GpStatus> {
        let [a, b, c, d] = controls;
        if depth < 16
            && tolerance > 0.0
            && controls.iter().all(|p| p.x.is_finite() && p.y.is_finite())
        {
            let ab = midpoint(a, b);
            let bc = midpoint(b, c);
            let cd = midpoint(c, d);
            let u = midpoint(ab, bc);
            let v = midpoint(bc, cd);
            let m = midpoint(u, v);
            let dx = d.x as f64 - a.x as f64;
            let dy = d.y as f64 - a.y as f64;
            let length = dx.hypot(dy);
            let tol = f64::from(tolerance);
            let offset = |p: GpPointF| (p.x as f64 - a.x as f64, p.y as f64 - a.y as f64);
            let area = |p| {
                let (x, y) = offset(p);
                x * dy - y * dx
            };
            // Keep the usual midpoint test for arcs. At an inflection the
            // two controls can cancel exactly at t=1/2, or the endpoints
            // can coincide. In those cases bound the whole control hull
            // against the finite chord to preserve both lobes of the curve.
            let outside = |p| {
                let (x, y) = offset(p);
                let t = if length == 0.0 {
                    0.0
                } else {
                    ((x * dx + y * dy) / (length * length)).clamp(0.0, 1.0)
                };
                (x - t * dx).hypot(y - t * dy) > tol
            };
            let split = m != a && m != d && area(m).abs() > tol * length;
            let folded = area(b) * area(c) <= 0.0 && (outside(b) || outside(c));
            if split || folded {
                self.flatten_cubic([a, ab, u, m], 0, tolerance, depth + 1)?;
                return self.flatten_cubic([m, v, cd, d], flags, tolerance, depth + 1);
            }
        }
        self.push(d, LINE | flags)
    }

    pub(super) fn flattened(&self, m: &[f32; 6], flatness: f32) -> Result<Self, GpStatus> {
        let transform = |p: GpPointF| {
            let (x, y) = matrix_transform_pt(m, p.x, p.y);
            GpPointF { x, y }
        };
        let mut result = Self::new(self.fill);
        result.new_figure = self.new_figure;
        result.reserve(self.entries.len())?;
        let mut i = 0;
        while i < self.entries.len() {
            let v = self.entries[i];
            match v.kind & TYPE_MASK {
                START | LINE => {
                    result.push(transform(v.point), v.kind)?;
                    i += 1;
                }
                BEZIER => {
                    let Some(pre) = result.entries.last() else {
                        return Err(STATUS_INVALID_PARAMETER);
                    };
                    let Some(ctrl) = self.entries.get(i..i + 3) else {
                        return Err(STATUS_INVALID_PARAMETER);
                    };
                    if ctrl.iter().any(|v| v.kind & TYPE_MASK != BEZIER) {
                        return Err(STATUS_INVALID_PARAMETER);
                    }
                    result.flatten_cubic(
                        [
                            pre.point,
                            transform(v.point),
                            transform(ctrl[1].point),
                            transform(ctrl[2].point),
                        ],
                        ctrl[2].kind & !TYPE_MASK,
                        flatness * 0.62,
                        0,
                    )?;
                    i += 3;
                }
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
        }
        Ok(result)
    }

    pub(super) fn figures(&self) -> impl Iterator<Item = &[Vertex]> {
        let mut rest = self.entries.as_slice();
        std::iter::from_fn(move || {
            if rest.is_empty() {
                return None;
            }
            let n = rest[1..]
                .iter()
                .position(|v| v.kind & TYPE_MASK == START)
                .map_or(rest.len(), |p| p + 1);
            let (figure, next) = rest.split_at(n);
            rest = next;
            Some(figure)
        })
    }
}

pub(super) unsafe extern "win64" fn gdip_flatten_path(
    h: Handle,
    matrix: Handle,
    flatness: f32,
) -> GpStatus {
    let m = if matrix.is_null() {
        MATRIX_IDENTITY
    } else {
        let Some(m) = snapshot(matrices(), matrix) else {
            return STATUS_INVALID_PARAMETER;
        };
        m
    };
    access(paths(), h, |p| match p.flattened(&m, flatness) {
        Ok(flat) => {
            *p = flat;
            STATUS_OK
        }
        Err(e) => e,
    })
}
crate::win64_bridge!(fn gdip_flatten_path(Handle,Handle,f32)->GpStatus);

pub unsafe extern "win64" fn GdipReversePath(h: Handle) -> GpStatus {
    access(paths(), h, |p| {
        // Reverse the figure order, then shift segment types one position
        // forward: a vertex's kind describes the edge that ended there.
        let mut result = PathData::new(p.fill);
        result.new_figure = p.new_figure;
        if let Err(e) = result.reserve(p.entries.len()) {
            return e;
        }
        let mut end = p.entries.len();
        while end != 0 {
            let start = p.entries[..end]
                .iter()
                .rposition(|v| v.kind & TYPE_MASK == START)
                .unwrap_or(0);
            let flags = p.entries[end - 1].kind & !TYPE_MASK;
            for i in (start..end).rev() {
                let mut kind = if i + 1 == end {
                    START
                } else {
                    p.entries[i + 1].kind
                };
                if i + 2 == end {
                    kind &= TYPE_MASK;
                }
                if i == start {
                    kind |= flags;
                }
                result.entries.push(Vertex {
                    point: p.entries[i].point,
                    kind,
                });
            }
            end = start;
        }
        *p = result;
        STATUS_OK
    })
}

impl From<GpRect> for GpRectF {
    fn from(r: GpRect) -> Self {
        Self {
            x: r.x as f32,
            y: r.y as f32,
            width: r.width as f32,
            height: r.height as f32,
        }
    }
}

unsafe fn add_rectangles<R: Copy + Into<GpRectF>>(
    p: &mut PathData,
    rects: *const R,
    count: i32,
) -> GpStatus {
    if rects.is_null() || count == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if count < 0 || count as usize > MAX_POINTS / 4 {
        return STATUS_OUT_OF_MEMORY;
    }
    if !guest_buffer(rects, count as usize, false) {
        return STATUS_INVALID_PARAMETER;
    }
    // Reserve all vertices before committing any rectangle.
    if let Err(e) = p.reserve(count as usize * 4) {
        return e;
    }
    for i in 0..count as usize {
        let status = p.add_rect(rects.add(i).read_unaligned().into());
        if status != STATUS_OK {
            return status;
        }
    }
    STATUS_OK
}
pub unsafe extern "win64" fn GdipAddPathRectangles(
    h: Handle,
    r: *const GpRectF,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| add_rectangles(p, r, count))
}
pub unsafe extern "win64" fn GdipAddPathRectanglesI(
    h: Handle,
    r: *const GpRect,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| add_rectangles(p, r, count))
}

#[derive(Clone, Copy, PartialEq)]
enum ArcKind {
    Arc,
    Ellipse,
    Pie,
}

fn add_arc(p: &mut PathData, rect: GpRectF, start: f32, sweep: f32, kind: ArcKind) -> GpStatus {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let GpRectF {
        x,
        y,
        width,
        height,
    } = rect;
    if ![x, y, width, height, start, sweep]
        .into_iter()
        .all(f32::is_finite)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let center = GpPointF {
        x: x + width / 2.0,
        y: y + height / 2.0,
    };
    if kind == ArcKind::Pie && (width <= 1e-7 || height <= 1e-7) {
        p.entries.clear();
        if let Err(e) = p.push(center, START | CLOSE) {
            return e;
        }
        p.new_figure = true;
        return STATUS_INVALID_PARAMETER;
    }
    if kind == ArcKind::Arc && (width <= 0.0 || height <= 0.0) {
        return STATUS_INVALID_PARAMETER;
    }
    if sweep == 0.0 {
        return STATUS_OK;
    }
    let mut points = [GpPointF::default(); 13];
    let point = |cx: f64, cy: f64| GpPointF {
        x: (center.x as f64 + cx * (width as f64 * 0.5)) as f32,
        y: (center.y as f64 + cy * (height as f64 * 0.5)) as f32,
    };
    // Angles describe rays from the center, not parameters on a unit circle.
    let unstretch = |angle: f64| {
        let (s, c) = angle.sin_cos();
        if width == height || c.abs() < 1e-5 || s.abs() < 1e-5 {
            return angle;
        }
        let a = (s / (height as f64).abs()).atan2(c / (width as f64).abs());
        a + ((angle - a) / TAU).round() * TAU
    };
    let a0 = (start as f64).rem_euclid(360.0).to_radians();
    let mut a = unstretch(a0);
    let end = unstretch(a0 + (sweep as f64).clamp(-360.0, 360.0).to_radians());
    let mut n = 1;
    points[0] = point(a.cos(), a.sin());
    for _ in 0..4 {
        let delta = (end - a).clamp(-FRAC_PI_2, FRAC_PI_2);
        if delta.abs() <= f64::EPSILON {
            break;
        }
        let (s0, c0) = a.sin_cos();
        a += delta;
        let (s1, c1) = a.sin_cos();
        let k = 4.0 / 3.0 * (delta / 4.0).tan();
        points[n] = point(c0 - k * s0, s0 + k * c0);
        points[n + 1] = point(c1 + k * s1, s1 - k * c1);
        points[n + 2] = point(c1, s1);
        n += 3;
    }
    if n == 1 {
        return STATUS_OK;
    }
    if sweep.abs() >= 360.0 {
        points[n - 1] = points[0];
    }
    match kind {
        ArcKind::Ellipse => p.append(&points[..n], BEZIER, true),
        ArcKind::Arc => p.append(&points[..n], BEZIER, false),
        ArcKind::Pie => {
            if let Err(e) = p.reserve(n + 1) {
                return e;
            }
            p.entries.push(Vertex {
                point: center,
                kind: START,
            });
            for (i, &point) in points[..n].iter().enumerate() {
                p.entries.push(Vertex {
                    point,
                    kind: if i == 0 { LINE } else { BEZIER },
                });
            }
            p.entries.last_mut().unwrap().kind |= CLOSE;
            p.new_figure = true;
            STATUS_OK
        }
    }
}

unsafe fn add_curve<P: Copy + Into<GpPointF>>(
    p: &mut PathData,
    points: *const P,
    count: i32,
    offset: i32,
    segments: i32,
    tension: f32,
    closed: bool,
) -> GpStatus {
    if offset < 0
        || segments < 1
        || count < 2
        || (!closed && offset.checked_add(segments).is_none_or(|n| n >= count))
        || (closed && (offset != 0 || segments != count))
    {
        return STATUS_INVALID_PARAMETER;
    }
    let n = segments as usize;
    if n > (MAX_POINTS - 1) / 3 {
        return STATUS_OUT_OF_MEMORY;
    }
    let points = match read_points(points, count, 2) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let len = points.len();
    let mut cubic = Vec::new();
    if cubic.try_reserve_exact(1 + 3 * n).is_err() {
        return STATUS_OUT_OF_MEMORY;
    }
    let control = |i: usize, sign: f32| {
        let p = points[i];
        let prev = if i > 0 {
            points[i - 1]
        } else if closed {
            points[len - 1]
        } else {
            p
        };
        let next = if i + 1 < len {
            points[i + 1]
        } else if closed {
            points[0]
        } else {
            p
        };
        let k = sign * (tension / 3.0);
        let mut q = GpPointF {
            x: p.x + (next.x - prev.x) * k,
            y: p.y + (next.y - prev.y) * k,
        };
        if !closed && (i == 0 || i + 1 == len) {
            q.x = (q.x + 0.5).floor();
            q.y = (q.y + 0.5).floor();
        }
        q
    };
    cubic.push(points[offset as usize]);
    for i in offset as usize..offset as usize + n {
        let next = (i + 1) % len;
        cubic.extend([control(i, 1.0), control(next, -1.0), points[next]]);
    }
    p.append(&cubic, BEZIER, closed)
}

pub unsafe extern "win64" fn GdipGetPenLineJoin(h: Handle, join: *mut u32) -> GpStatus {
    query(pens(), h, join, |p| p.join)
}
pub unsafe extern "win64" fn GdipSetPenLineJoin(h: Handle, join: u32) -> GpStatus {
    access(pens(), h, |p| {
        p.join = join;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetPenLineCap197819(
    h: Handle,
    start: u32,
    end: u32,
    dash: u32,
) -> GpStatus {
    access(pens(), h, |p| {
        p.custom = [None, None];
        p.line_caps = [start, end];
        p.dash_cap = dash;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenDashCap197819(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |p| p.dash_cap)
}
pub unsafe extern "win64" fn GdipSetPenDashCap197819(h: Handle, cap: u32) -> GpStatus {
    access(pens(), h, |p| {
        p.dash_cap = cap;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenDashStyle(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |p| p.dash_style)
}
pub unsafe extern "win64" fn GdipSetPenDashStyle(h: Handle, style: u32) -> GpStatus {
    access(pens(), h, |p| {
        if style != 5 {
            p.dashes.clear();
        }
        p.dash_style = style;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenDashOffset(h: Handle, out: *mut f32) -> GpStatus {
    query(pens(), h, out, |p| p.dash_offset)
}
pub(super) unsafe extern "win64" fn gdip_set_pen_dash_offset(h: Handle, offset: f32) -> GpStatus {
    access(pens(), h, |p| {
        p.dash_offset = offset;
        STATUS_OK
    })
}
crate::win64_bridge!(fn gdip_set_pen_dash_offset(Handle,f32)->GpStatus);

unsafe fn set_pen_array(h: Handle, src: *const f32, count: i32, compound: bool) -> GpStatus {
    if src.is_null() || (compound && (count < 2 || count % 2 != 0)) {
        return STATUS_INVALID_PARAMETER;
    }
    access(pens(), h, |p| {
        if count <= 0 || count as usize > MAX_POINTS {
            return STATUS_OUT_OF_MEMORY;
        }
        if !guest_buffer(src, count as usize, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut values = Vec::new();
        if values.try_reserve_exact(count as usize).is_err() {
            return STATUS_OUT_OF_MEMORY;
        }
        for i in 0..count as usize {
            let value = src.add(i).read_unaligned();
            if !value.is_finite()
                || if compound {
                    value < values.last().copied().unwrap_or(0.0) || value > 1.0
                } else {
                    value <= 0.0
                }
            {
                return STATUS_INVALID_PARAMETER;
            }
            values.push(value);
        }
        if compound {
            p.compound = values;
        } else {
            p.dashes = values;
            p.dash_style = 5;
        }
        STATUS_OK
    })
}
unsafe fn get_pen_array(h: Handle, dst: *mut f32, count: i32, compound: bool) -> GpStatus {
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(pens(), h, |p| {
        let values = if compound { &p.compound } else { &p.dashes };
        if count > values.len() as i32 {
            return STATUS_INVALID_PARAMETER;
        }
        if !compound && count < 0 {
            return STATUS_GENERIC_ERROR;
        }
        if !guest_buffer(dst, count.max(0) as usize, true) {
            return STATUS_INVALID_PARAMETER;
        }
        for (i, &value) in values.iter().take(count.max(0) as usize).enumerate() {
            dst.add(i).write_unaligned(value);
        }
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenDashCount(h: Handle, out: *mut i32) -> GpStatus {
    query(pens(), h, out, |p| p.dashes.len() as i32)
}
pub unsafe extern "win64" fn GdipSetPenDashArray(
    h: Handle,
    src: *const f32,
    count: i32,
) -> GpStatus {
    set_pen_array(h, src, count, false)
}
pub unsafe extern "win64" fn GdipGetPenDashArray(h: Handle, dst: *mut f32, count: i32) -> GpStatus {
    get_pen_array(h, dst, count, false)
}
pub unsafe extern "win64" fn GdipGetPenCompoundCount(h: Handle, out: *mut i32) -> GpStatus {
    query(pens(), h, out, |p| p.compound.len() as i32)
}
pub unsafe extern "win64" fn GdipSetPenCompoundArray(
    h: Handle,
    src: *const f32,
    count: i32,
) -> GpStatus {
    set_pen_array(h, src, count, true)
}
pub unsafe extern "win64" fn GdipGetPenCompoundArray(
    h: Handle,
    dst: *mut f32,
    count: i32,
) -> GpStatus {
    get_pen_array(h, dst, count, true)
}
pub unsafe extern "win64" fn GdipGetPenMode(h: Handle, out: *mut u32) -> GpStatus {
    query(pens(), h, out, |p| p.alignment)
}
pub unsafe extern "win64" fn GdipSetPenMode(h: Handle, mode: u32) -> GpStatus {
    access(pens(), h, |p| {
        p.alignment = mode;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipGetPenTransform(h: Handle, matrix: Handle) -> GpStatus {
    let Some(p) = snapshot(pens(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    access(matrices(), matrix, |m| {
        *m = p.transform;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipSetPenTransform(h: Handle, matrix: Handle) -> GpStatus {
    let Some(m) = snapshot(matrices(), matrix) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !matrix_is_invertible_arr(&m) {
        return STATUS_INVALID_PARAMETER;
    }
    access(pens(), h, |p| {
        p.transform = m;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipResetPenTransform(h: Handle) -> GpStatus {
    access(pens(), h, |p| {
        p.transform = MATRIX_IDENTITY;
        STATUS_OK
    })
}
pub unsafe extern "win64" fn GdipMultiplyPenTransform(
    h: Handle,
    matrix: Handle,
    order: u32,
) -> GpStatus {
    let Some(m) = snapshot(matrices(), matrix) else {
        return STATUS_INVALID_PARAMETER;
    };
    access(pens(), h, |p| {
        matrix_apply_order(&mut p.transform, &m, order)
    })
}
pub(super) unsafe extern "win64" fn gdip_rotate_pen_transform(
    h: Handle,
    deg: f32,
    order: u32,
) -> GpStatus {
    access(pens(), h, |p| {
        matrix_rotate_arr(&mut p.transform, deg, order)
    })
}
crate::win64_bridge!(fn gdip_rotate_pen_transform(Handle,f32,u32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_scale_pen_transform(
    h: Handle,
    x: f32,
    y: f32,
    order: u32,
) -> GpStatus {
    access(pens(), h, |p| {
        matrix_scale_arr(&mut p.transform, x, y, order)
    })
}
crate::win64_bridge!(fn gdip_scale_pen_transform(Handle,f32,f32,u32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_translate_pen_transform(
    h: Handle,
    x: f32,
    y: f32,
    order: u32,
) -> GpStatus {
    access(pens(), h, |p| {
        matrix_translate_arr(&mut p.transform, x, y, order)
    })
}
crate::win64_bridge!(fn gdip_translate_pen_transform(Handle,f32,f32,u32)->GpStatus);

// Keep original control points and point types. Region scans flatten at
// the target transform, while GdipGetRegionData writes the unflattened path.
pub(super) fn region_path(h: Handle) -> Result<PathData, GpStatus> {
    let map = paths().lock().unwrap_or_else(|e| e.into_inner());
    let source = map.get(&(h as usize)).ok_or(STATUS_INVALID_PARAMETER)?;
    if source.entries.len() > 1 << 20 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut result = PathData::new(source.fill);
    result.reserve(source.entries.len())?;
    result.entries.extend_from_slice(&source.entries);
    Ok(result)
}

// Commit a complete set of closed glyph contours together. A failed
// reservation must leave the caller's path and figure state unchanged.
pub(super) fn append_outlines(h: Handle, mut outlines: PathData) -> GpStatus {
    access(paths(), h, |p| {
        if !outlines.entries.is_empty() {
            if let Err(status) = p.reserve(outlines.entries.len()) {
                return status;
            }
            p.entries.append(&mut outlines.entries);
            p.new_figure = true;
        }
        STATUS_OK
    })
}

mod iterator;
pub use iterator::{
    GdipCreatePathIter, GdipDeletePathIter, GdipPathIterCopyData, GdipPathIterEnumerate,
    GdipPathIterGetCount, GdipPathIterGetSubpathCount, GdipPathIterHasCurve, GdipPathIterIsValid,
    GdipPathIterNextMarker, GdipPathIterNextMarkerPath, GdipPathIterNextPathType,
    GdipPathIterNextSubpath, GdipPathIterNextSubpathPath, GdipPathIterRewind,
};

mod raster;

#[derive(Clone, Copy)]
enum Paint {
    Pen(Handle),
    Brush(Handle),
}

fn paint(graphics: Handle, what: Paint, path: &PathData) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let g = entry.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    let (flat, brush) = match what {
        Paint::Pen(h) => {
            let Some(pen) = snapshot(pens(), h) else {
                return STATUS_INVALID_PARAMETER;
            };
            (
                raster::widen(path, &pen, &g.device_transform(), g.dpi_x, 0.25),
                pen.brush,
            )
        }
        Paint::Brush(h) => {
            let Some(brush) = snapshot(brushes(), h) else {
                return STATUS_INVALID_PARAMETER;
            };
            (path.flattened(&g.device_transform(), 0.25), brush)
        }
    };
    flat.and_then(|p| raster::fill(&g, &p, &brush))
        .map_or_else(|e| e, |_| STATUS_OK)
}

fn paint_shape(
    graphics: Handle,
    what: Paint,
    fill: u32,
    build: impl FnOnce(&mut PathData) -> GpStatus,
) -> GpStatus {
    if graphics.is_null()
        || match what {
            Paint::Pen(h) | Paint::Brush(h) => h.is_null(),
        }
    {
        return STATUS_INVALID_PARAMETER;
    }
    let mut path = PathData::new(fill);
    let status = build(&mut path);
    if status != STATUS_OK {
        return status;
    }
    paint(graphics, what, &path)
}

pub unsafe extern "win64" fn GdipFillPath(graphics: Handle, brush: Handle, h: Handle) -> GpStatus {
    let Some(path) = snapshot(paths(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    paint(graphics, Paint::Brush(brush), &path)
}
pub unsafe extern "win64" fn GdipDrawPath(graphics: Handle, pen: Handle, h: Handle) -> GpStatus {
    let Some(path) = snapshot(paths(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    paint(graphics, Paint::Pen(pen), &path)
}

pub(super) unsafe extern "win64" fn gdip_widen_path(
    h: Handle,
    pen: Handle,
    matrix: Handle,
    flatness: f32,
) -> GpStatus {
    let Some(pen) = snapshot(pens(), pen) else {
        return STATUS_INVALID_PARAMETER;
    };
    let m = if matrix.is_null() {
        MATRIX_IDENTITY
    } else {
        let Some(m) = snapshot(matrices(), matrix) else {
            return STATUS_INVALID_PARAMETER;
        };
        m
    };
    access(paths(), h, |p| {
        if p.entries.len() < 2 {
            return STATUS_OUT_OF_MEMORY;
        }
        match raster::widen(p, &pen, &m, 96.0, flatness) {
            Ok(outline) => {
                *p = outline;
                STATUS_OK
            }
            Err(e) => e,
        }
    })
}
crate::win64_bridge!(fn gdip_widen_path(Handle,Handle,Handle,f32)->GpStatus);

unsafe fn visible(
    h: Handle,
    x: f32,
    y: f32,
    stroke: Option<(Handle, Handle)>,
    out: *mut BOOL,
) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(path) = snapshot(paths(), h) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut point = (x, y);
    let flat = if let Some((pen, g)) = stroke {
        let Some(pen) = snapshot(pens(), pen) else {
            return STATUS_INVALID_PARAMETER;
        };
        if path.entries.len() < 2 {
            return STATUS_OUT_OF_MEMORY;
        }
        let (m, dpi) = if g.is_null() {
            (MATRIX_IDENTITY, 96.0)
        } else {
            let Some(entry) = get_graphics(g) else {
                return STATUS_INVALID_PARAMETER;
            };
            let g = entry.lock().unwrap_or_else(|e| e.into_inner());
            if g.dc.is_some() {
                return STATUS_OBJECT_BUSY;
            }
            (g.device_transform(), g.dpi_x)
        };
        point = matrix_transform_pt(&m, x, y);
        raster::widen(&path, &pen, &m, dpi, 0.25)
    } else {
        path.flattened(&MATRIX_IDENTITY, 0.25)
    };
    match flat.and_then(|flat| raster::contains(&flat, point.0, point.1)) {
        Ok(inside) => {
            out.write_unaligned(inside as BOOL);
            STATUS_OK
        }
        Err(e) => e,
    }
}
pub(super) unsafe extern "win64" fn gdip_is_visible_path_point(
    h: Handle,
    x: f32,
    y: f32,
    _g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    visible(h, x, y, None, out)
}
crate::win64_bridge!(fn gdip_is_visible_path_point(Handle,f32,f32,Handle,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsVisiblePathPointI(
    h: Handle,
    x: i32,
    y: i32,
    _g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    visible(h, x as f32, y as f32, None, out)
}
pub(super) unsafe extern "win64" fn gdip_is_outline_visible_path_point(
    h: Handle,
    x: f32,
    y: f32,
    pen: Handle,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    visible(h, x, y, Some((pen, g)), out)
}
crate::win64_bridge!(fn gdip_is_outline_visible_path_point(Handle,f32,f32,Handle,Handle,*mut BOOL)->GpStatus);
pub unsafe extern "win64" fn GdipIsOutlineVisiblePathPointI(
    h: Handle,
    x: i32,
    y: i32,
    pen: Handle,
    g: Handle,
    out: *mut BOOL,
) -> GpStatus {
    visible(h, x as f32, y as f32, Some((pen, g)), out)
}

unsafe fn array_shape<P: Copy + Into<GpPointF>>(
    p: &mut PathData,
    points: *const P,
    count: i32,
    kind: u8,
    closed: bool,
) -> GpStatus {
    let min = if kind == BEZIER {
        4
    } else if closed {
        3
    } else {
        2
    };
    if kind == BEZIER && count % 3 != 1 {
        return STATUS_INVALID_PARAMETER;
    }
    match read_points(points, count, min) {
        Ok(pts) => p.append(&pts, kind, closed),
        Err(e) => e,
    }
}

pub(super) unsafe extern "win64" fn gdip_add_path_arc(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            start,
            sweep,
            ArcKind::Arc,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_arc(Handle,f32,f32,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_ellipse(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_ellipse(Handle,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_pie(
    h: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_pie(Handle,f32,f32,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_bezier(
    h: Handle,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    x3: f32,
    y3: f32,
    x4: f32,
    y4: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        p.append(
            &[
                GpPointF { x: x1, y: y1 },
                GpPointF { x: x2, y: y2 },
                GpPointF { x: x3, y: y3 },
                GpPointF { x: x4, y: y4 },
            ],
            BEZIER,
            false,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_bezier(Handle,f32,f32,f32,f32,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathCurve(
    h: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), 0.5, false)
    })
}
pub(super) unsafe extern "win64" fn gdip_add_path_curve2(
    h: Handle,
    points: *const GpPointF,
    count: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), tension, false)
    })
}
crate::win64_bridge!(fn gdip_add_path_curve2(Handle,*const GpPointF,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_curve3(
    h: Handle,
    points: *const GpPointF,
    count: i32,
    offset: i32,
    segments: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, offset, segments, tension, false)
    })
}
crate::win64_bridge!(fn gdip_add_path_curve3(Handle,*const GpPointF,i32,i32,i32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathClosedCurve(
    h: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_add_path_closed_curve2(
    h: Handle,
    points: *const GpPointF,
    count: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_add_path_closed_curve2(Handle,*const GpPointF,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_arc_i(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            start,
            sweep,
            ArcKind::Arc,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_arc_i(Handle,i32,i32,i32,i32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathEllipseI(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
pub(super) unsafe extern "win64" fn gdip_add_path_pie_i(
    h: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_pie_i(Handle,i32,i32,i32,i32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_bezier_i(
    h: Handle,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    x3: i32,
    y3: i32,
    x4: i32,
    y4: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        p.append(
            &[
                GpPointF {
                    x: x1 as f32,
                    y: y1 as f32,
                },
                GpPointF {
                    x: x2 as f32,
                    y: y2 as f32,
                },
                GpPointF {
                    x: x3 as f32,
                    y: y3 as f32,
                },
                GpPointF {
                    x: x4 as f32,
                    y: y4 as f32,
                },
            ],
            BEZIER,
            false,
        )
    })
}
crate::win64_bridge!(fn gdip_add_path_bezier_i(Handle,i32,i32,i32,i32,i32,i32,i32,i32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathCurveI(
    h: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), 0.5, false)
    })
}
pub(super) unsafe extern "win64" fn gdip_add_path_curve2_i(
    h: Handle,
    points: *const GpPoint,
    count: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), tension, false)
    })
}
crate::win64_bridge!(fn gdip_add_path_curve2_i(Handle,*const GpPoint,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_add_path_curve3_i(
    h: Handle,
    points: *const GpPoint,
    count: i32,
    offset: i32,
    segments: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, offset, segments, tension, false)
    })
}
crate::win64_bridge!(fn gdip_add_path_curve3_i(Handle,*const GpPoint,i32,i32,i32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipAddPathClosedCurveI(
    h: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_add_path_closed_curve2_i(
    h: Handle,
    points: *const GpPoint,
    count: i32,
    tension: f32,
) -> GpStatus {
    access(paths(), h, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_add_path_closed_curve2_i(Handle,*const GpPoint,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_arc(
    graphics: Handle,
    pen: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            start,
            sweep,
            ArcKind::Arc,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_arc(Handle,Handle,f32,f32,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_ellipse(
    graphics: Handle,
    pen: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_ellipse(Handle,Handle,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_pie(
    graphics: Handle,
    pen: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_pie(Handle,Handle,f32,f32,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_rectangle(
    graphics: Handle,
    pen: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        p.add_rect(GpRectF {
            x,
            y,
            width,
            height,
        })
    })
}
crate::win64_bridge!(fn gdip_draw_rectangle(Handle,Handle,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawRectangles(
    graphics: Handle,
    pen: Handle,
    rects: *const GpRectF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_rectangles(p, rects, count)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_bezier(
    graphics: Handle,
    pen: Handle,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    x3: f32,
    y3: f32,
    x4: f32,
    y4: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        p.append(
            &[
                GpPointF { x: x1, y: y1 },
                GpPointF { x: x2, y: y2 },
                GpPointF { x: x3, y: y3 },
                GpPointF { x: x4, y: y4 },
            ],
            BEZIER,
            false,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_bezier(Handle,Handle,f32,f32,f32,f32,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawPolygon(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipDrawLines(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, LINE, false)
    })
}
pub unsafe extern "win64" fn GdipDrawBeziers(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, BEZIER, false)
    })
}
pub unsafe extern "win64" fn GdipDrawCurve(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), 0.5, false)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_curve2(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), tension, false)
    })
}
crate::win64_bridge!(fn gdip_draw_curve2(Handle,Handle,*const GpPointF,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_curve3(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
    offset: i32,
    segments: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, offset, segments, tension, false)
    })
}
crate::win64_bridge!(fn gdip_draw_curve3(Handle,Handle,*const GpPointF,i32,i32,i32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawClosedCurve(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_closed_curve2(
    graphics: Handle,
    pen: Handle,
    points: *const GpPointF,
    count: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_draw_closed_curve2(Handle,Handle,*const GpPointF,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_arc_i(
    graphics: Handle,
    pen: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            start,
            sweep,
            ArcKind::Arc,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_arc_i(Handle,Handle,i32,i32,i32,i32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawEllipseI(
    graphics: Handle,
    pen: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_pie_i(
    graphics: Handle,
    pen: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_pie_i(Handle,Handle,i32,i32,i32,i32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawRectangleI(
    graphics: Handle,
    pen: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        p.add_rect(GpRectF {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
        })
    })
}
pub unsafe extern "win64" fn GdipDrawRectanglesI(
    graphics: Handle,
    pen: Handle,
    rects: *const GpRect,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_rectangles(p, rects, count)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_bezier_i(
    graphics: Handle,
    pen: Handle,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    x3: i32,
    y3: i32,
    x4: i32,
    y4: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        p.append(
            &[
                GpPointF {
                    x: x1 as f32,
                    y: y1 as f32,
                },
                GpPointF {
                    x: x2 as f32,
                    y: y2 as f32,
                },
                GpPointF {
                    x: x3 as f32,
                    y: y3 as f32,
                },
                GpPointF {
                    x: x4 as f32,
                    y: y4 as f32,
                },
            ],
            BEZIER,
            false,
        )
    })
}
crate::win64_bridge!(fn gdip_draw_bezier_i(Handle,Handle,i32,i32,i32,i32,i32,i32,i32,i32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawPolygonI(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipDrawLinesI(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, LINE, false)
    })
}
pub unsafe extern "win64" fn GdipDrawBeziersI(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        array_shape(p, points, count, BEZIER, false)
    })
}
pub unsafe extern "win64" fn GdipDrawCurveI(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), 0.5, false)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_curve2_i(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count.saturating_sub(1), tension, false)
    })
}
crate::win64_bridge!(fn gdip_draw_curve2_i(Handle,Handle,*const GpPoint,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_draw_curve3_i(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
    offset: i32,
    segments: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, offset, segments, tension, false)
    })
}
crate::win64_bridge!(fn gdip_draw_curve3_i(Handle,Handle,*const GpPoint,i32,i32,i32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipDrawClosedCurveI(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_draw_closed_curve2_i(
    graphics: Handle,
    pen: Handle,
    points: *const GpPoint,
    count: i32,
    tension: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Pen(pen), 0, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_draw_closed_curve2_i(Handle,Handle,*const GpPoint,i32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_fill_ellipse(
    graphics: Handle,
    brush: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
crate::win64_bridge!(fn gdip_fill_ellipse(Handle,Handle,f32,f32,f32,f32)->GpStatus);
pub(super) unsafe extern "win64" fn gdip_fill_pie(
    graphics: Handle,
    brush: Handle,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x,
                y,
                width,
                height,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_fill_pie(Handle,Handle,f32,f32,f32,f32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipFillRectangles(
    graphics: Handle,
    brush: Handle,
    rects: *const GpRectF,
    count: i32,
) -> GpStatus {
    if count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_rectangles(p, rects, count)
    })
}
pub unsafe extern "win64" fn GdipFillPolygon(
    graphics: Handle,
    brush: Handle,
    points: *const GpPointF,
    count: i32,
    fill: u32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), fill, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipFillPolygon2(
    graphics: Handle,
    brush: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipFillClosedCurve(
    graphics: Handle,
    brush: Handle,
    points: *const GpPointF,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_fill_closed_curve2(
    graphics: Handle,
    brush: Handle,
    points: *const GpPointF,
    count: i32,
    tension: f32,
    fill: u32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), fill, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_fill_closed_curve2(Handle,Handle,*const GpPointF,i32,f32,u32)->GpStatus);
pub unsafe extern "win64" fn GdipFillEllipseI(
    graphics: Handle,
    brush: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            0.0,
            360.0,
            ArcKind::Ellipse,
        )
    })
}
pub(super) unsafe extern "win64" fn gdip_fill_pie_i(
    graphics: Handle,
    brush: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    start: f32,
    sweep: f32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_arc(
            p,
            GpRectF {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            start,
            sweep,
            ArcKind::Pie,
        )
    })
}
crate::win64_bridge!(fn gdip_fill_pie_i(Handle,Handle,i32,i32,i32,i32,f32,f32)->GpStatus);
pub unsafe extern "win64" fn GdipFillRectanglesI(
    graphics: Handle,
    brush: Handle,
    rects: *const GpRect,
    count: i32,
) -> GpStatus {
    if count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_rectangles(p, rects, count)
    })
}
pub unsafe extern "win64" fn GdipFillPolygonI(
    graphics: Handle,
    brush: Handle,
    points: *const GpPoint,
    count: i32,
    fill: u32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), fill, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipFillPolygon2I(
    graphics: Handle,
    brush: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        array_shape(p, points, count, LINE, true)
    })
}
pub unsafe extern "win64" fn GdipFillClosedCurveI(
    graphics: Handle,
    brush: Handle,
    points: *const GpPoint,
    count: i32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), 0, |p| {
        add_curve(p, points, count, 0, count, 0.5, true)
    })
}
pub(super) unsafe extern "win64" fn gdip_fill_closed_curve2_i(
    graphics: Handle,
    brush: Handle,
    points: *const GpPoint,
    count: i32,
    tension: f32,
    fill: u32,
) -> GpStatus {
    paint_shape(graphics, Paint::Brush(brush), fill, |p| {
        add_curve(p, points, count, 0, count, tension, true)
    })
}
crate::win64_bridge!(fn gdip_fill_closed_curve2_i(Handle,Handle,*const GpPoint,i32,f32,u32)->GpStatus);

#[cfg(test)]
mod flatten_tests {
    use super::*;

    #[test]
    fn flatten_preserves_cubic_inflections_and_loops() {
        let p = |x, y| GpPointF { x, y };
        let a = p(0.0, 0.0);
        let b = p(2.0, 8.0);
        let c = p(6.0, -8.0);
        for end in [p(8.0, 0.0), a] {
            let mut path = PathData::new(0);
            path.push(a, START).unwrap();
            path.flatten_cubic([a, b, c, end], CLOSE | MARKER, 0.1, 0).unwrap();
            assert!(path.entries.iter().any(|v| v.point.y > 2.0));
            assert!(path.entries.iter().any(|v| v.point.y < -2.0));
            let last = path.entries.last().unwrap();
            assert_eq!(last.kind, LINE | CLOSE | MARKER);
            assert_eq!(last.point, end);
        }
        let mut line = PathData::new(0);
        line.flatten_cubic([a, p(2.0, 0.0), p(6.0, 0.0), p(8.0, 0.0)], 0, 0.1, 0)
            .unwrap();
        assert_eq!(line.entries.len(), 1);
    }
}
