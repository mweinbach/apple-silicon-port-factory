// Device-space path recording and GDI figure semantics adapted from Wine
// 12.0-rc2 dlls/win32u/{path,painting}.c. Copyright 1997-1998 Martin Boehme,
// 1999 Huw D M Davies, 2005 Dmitry Timoshkov, 2011 Alexandre Julliard.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

mod stroke;
pub(super) use stroke::stroke_region;
pub use stroke::WidenPath;

const PT_CLOSEFIGURE: u8 = 1;
const PT_LINETO: u8 = 2;
const PT_BEZIERTO: u8 = 4;
const PT_MOVETO: u8 = 6;
pub(super) const MAX_RECORDS: usize = 1 << 20;
const ERROR_CAN_NOT_COMPLETE: u32 = 1003;

#[derive(Clone, Copy, Debug)]
struct Record {
    point: POINT,
    kind: u8,
}

#[derive(Clone, Debug)]
pub(super) struct PathData {
    open: bool,
    // MoveToEx changes the pending position without emitting an isolated
    // MOVETO. Sample the transform at each call, even across mapping changes.
    cursor: POINT,
    new_stroke: bool,
    records: Vec<Record>,
}

impl PathData {
    fn new(cursor: POINT) -> Self {
        Self {
            open: true,
            cursor,
            new_stroke: true,
            records: Vec::new(),
        }
    }

    fn reserve(&mut self, count: usize) -> bool {
        if count > MAX_RECORDS - self.records.len() || self.records.try_reserve(count).is_err() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return false;
        }
        true
    }

    fn push(&mut self, point: POINT, kind: u8) {
        self.records.push(Record { point, kind });
    }

    fn start_stroke(&mut self) {
        if self.new_stroke
            || self
                .records
                .last()
                .is_none_or(|r| r.kind & PT_CLOSEFIGURE != 0 || r.point != self.cursor)
        {
            self.push(self.cursor, PT_MOVETO);
        }
        self.new_stroke = false;
    }

    fn close(&mut self) {
        if let Some(r) = self.records.last_mut() {
            r.kind |= PT_CLOSEFIGURE;
        }
    }

    fn flattened(&self) -> Option<Self> {
        let mut result = PathData::new(self.cursor);
        result.open = false;
        let mut i = 0;
        let xy = |p: POINT| [p.x as f64, p.y as f64];
        let mut curve = Vec::new();
        while i < self.records.len() {
            let r = self.records[i];
            if r.kind == PT_BEZIERTO {
                let start = result.records.last()?.point;
                let control = self.records.get(i + 1)?;
                let end = self.records.get(i + 2)?;
                let coords = [xy(start), xy(r.point), xy(control.point), xy(end.point)];
                curve.clear();
                if !paint::cubic(&mut curve, coords, 12) || !result.reserve(curve.len()) {
                    return None;
                }
                for &p in &curve {
                    result.push(p, PT_LINETO);
                }
                if end.kind & PT_CLOSEFIGURE != 0 {
                    result.close();
                }
                i += 3;
            } else {
                if !result.reserve(1) {
                    return None;
                }
                result.records.push(r);
                i += 1;
            }
        }
        Some(result)
    }

    fn contours(&self) -> Option<(Vec<Vec<POINT>>, Vec<bool>)> {
        let flat = self.flattened()?;
        let mut figures: Vec<Vec<POINT>> = Vec::new();
        let mut closed = Vec::new();
        for r in flat.records {
            if r.kind == PT_MOVETO {
                figures.try_reserve(1).ok()?;
                closed.try_reserve(1).ok()?;
                figures.push(Vec::new());
                closed.push(false);
            }
            let pts = figures.last_mut()?;
            pts.try_reserve(1).ok()?;
            pts.push(r.point);
            if r.kind & PT_CLOSEFIGURE != 0 {
                *closed.last_mut()? = true;
            }
        }
        Some((figures, closed))
    }

    fn poly_draw(&mut self, records: &[Record]) -> bool {
        // Every MOVETO or close may require an additional start point. Reserve
        // before changing the cursor or the last close flag.
        if !self.reserve(records.len() * 2) {
            return false;
        }
        let mut first = self
            .records
            .iter()
            .rev()
            .find(|r| r.kind == PT_MOVETO)
            .map(|r| r.point)
            .unwrap_or(self.cursor);
        for rec in records {
            if rec.kind == PT_MOVETO {
                self.new_stroke = true;
                self.cursor = rec.point;
                first = rec.point;
            } else {
                let before = self.records.len();
                self.start_stroke();
                if self.records.len() != before {
                    first = self.cursor;
                }
                self.push(rec.point, rec.kind);
                self.cursor = if rec.kind & PT_CLOSEFIGURE != 0 {
                    first
                } else {
                    rec.point
                };
            }
        }
        true
    }
}

impl DcState {
    pub(super) fn recording(&self) -> bool {
        self.path.as_ref().is_some_and(|p| p.open)
    }

    // Glyph contours are already in device coordinates. Validate a complete
    // set of independent subpaths before appending anything to the live path.
    pub(super) fn append_device_path(&mut self, points: &[POINT], types: &[u8]) -> BOOL {
        let Some(path) = self.path.as_mut().filter(|p| p.open) else {
            return FALSE;
        };
        if points.len() != types.len() || points.len() > MAX_RECORDS {
            return FALSE;
        }
        let mut first = true;
        let mut i = 0;
        while i < types.len() {
            if first && types[i] != PT_MOVETO {
                return FALSE;
            }
            match types[i] {
                PT_MOVETO | PT_LINETO | 3 => i += 1,
                PT_BEZIERTO
                    if i + 2 < types.len()
                        && types[i + 1] == PT_BEZIERTO
                        && types[i + 2] & !PT_CLOSEFIGURE == PT_BEZIERTO =>
                {
                    i += 3
                }
                _ => return FALSE,
            }
            first = types[i - 1] & PT_CLOSEFIGURE != 0;
        }
        if !path.reserve(points.len()) {
            return FALSE;
        }
        for (&point, &kind) in points.iter().zip(types) {
            path.push(point, kind);
        }
        TRUE
    }

    pub(super) fn path_move_to(&mut self, p: POINT) {
        if let Some(path) = self.path.as_mut().filter(|p| p.open) {
            path.cursor = Self::map_point(self.world_to_vport, p);
            path.new_stroke = true;
        }
    }

    pub(super) fn path_figures(
        &mut self,
        figures: &[Vec<POINT>],
        closed: bool,
        from_current: bool,
        bezier: bool,
    ) -> BOOL {
        let Some(path) = self.path.as_mut().filter(|p| p.open) else {
            return FALSE;
        };
        let n = figures.iter().map(Vec::len).sum::<usize>();
        if figures.iter().any(Vec::is_empty) || !path.reserve(n + usize::from(from_current)) {
            return FALSE;
        }
        let kind = if bezier { PT_BEZIERTO } else { PT_LINETO };
        for figure in figures {
            if from_current {
                path.start_stroke();
            }
            for (i, &p) in figure.iter().enumerate() {
                let flag = if i == 0 && !from_current {
                    PT_MOVETO
                } else {
                    kind
                };
                path.push(Self::map_point(self.world_to_vport, p), flag);
            }
            if closed {
                path.close();
            }
            if from_current || bezier {
                path.cursor = path.records.last().unwrap().point;
                self.current_pos = *figure.last().unwrap();
            }
        }
        TRUE
    }

    // The same quarter-ellipse control points describe both RoundRect and
    // Ellipse. The former retains the four straight edges between corners.
    pub(super) fn path_box(&mut self, rect: GdiRect, corner: Option<(i32, i32)>) -> BOOL {
        let a = self.device_edge(POINT {
            x: rect.left,
            y: rect.top,
        });
        let b = self.device_edge(POINT {
            x: rect.right,
            y: rect.bottom,
        });
        let (l, t, mut r, mut b) = (a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y));
        if l == r || t == b {
            return TRUE;
        }
        if self.graphics_mode == GM_COMPATIBLE {
            r -= 1;
            b -= 1;
        }
        let width = (r as i64 - l as i64) as f64;
        let height = (b as i64 - t as i64) as f64;
        let (ex, ey) = match corner {
            Some((x, y)) => {
                let z = self.device_point(POINT::default());
                let e = self.device_point(POINT { x, y });
                (
                    (e.x.abs_diff(z.x) as f64).min(width) * 0.5,
                    (e.y.abs_diff(z.y) as f64).min(height) * 0.5,
                )
            }
            None => (width * 0.5, height * 0.5),
        };
        let Some(path) = self.path.as_mut().filter(|p| p.open) else {
            return FALSE;
        };
        if !path.reserve(16) {
            return FALSE;
        }
        if matches!(corner, Some((0, _)) | Some((_, 0))) {
            let mut pts = [
                POINT { x: r, y: t },
                POINT { x: l, y: t },
                POINT { x: l, y: b },
                POINT { x: r, y: b },
            ];
            if self.arc_direction == 2 {
                pts.reverse();
            }
            for (i, p) in pts.into_iter().enumerate() {
                path.push(p, if i == 0 { PT_MOVETO } else { PT_LINETO });
            }
            path.close();
            return TRUE;
        }
        let dr = |x: f64| gdi_round(x * 0.44571525);
        let (dx, dy) = (gdi_round(ex), gdi_round(ey));
        let (kx, ky) = (dr(ex), dr(ey));
        let mut pts = vec![
            (r, t + dy),
            (r, t + ky),
            (r - kx, t),
            (r - dx, t),
            (l + dx, t),
            (l + kx, t),
            (l, t + ky),
            (l, t + dy),
            (l, b - dy),
            (l, b - ky),
            (l + kx, b),
            (l + dx, b),
            (r - dx, b),
            (r - kx, b),
            (r, b - ky),
            (r, b - dy),
        ];
        if corner.is_none() {
            pts.remove(12);
            pts.remove(8);
            pts.remove(3);
        }
        if self.arc_direction == 2 {
            pts.reverse();
        }
        for (i, (x, y)) in pts.into_iter().enumerate() {
            let kind = if i == 0 {
                PT_MOVETO
            } else if corner.is_some() && i % 4 == 0 {
                PT_LINETO
            } else {
                PT_BEZIERTO
            };
            path.push(POINT { x, y }, kind);
        }
        path.close();
        TRUE
    }

    pub(super) fn path_arc(
        &mut self,
        rect: GdiRect,
        start: POINT,
        end: POINT,
        clockwise: bool,
        kind: super::shapes::ArcKind,
    ) -> BOOL {
        use super::shapes::ArcKind;
        use std::f64::consts::{FRAC_PI_2, TAU};
        let connect = kind == ArcKind::ArcTo;
        let p = self.device_edge(POINT {
            x: rect.left,
            y: rect.top,
        });
        let q = self.device_edge(POINT {
            x: rect.right,
            y: rect.bottom,
        });
        if p.x == q.x || p.y == q.y {
            return TRUE;
        }
        let (l, t, r, b) = (
            p.x.min(q.x) as f64,
            p.y.min(q.y) as f64,
            p.x.max(q.x) as f64,
            p.y.max(q.y) as f64,
        );
        let angle = |point| {
            let p = self.device_point(point);
            ((p.y as f64 - (t + b) * 0.5) / (b - t)).atan2((p.x as f64 - (l + r) * 0.5) / (r - l))
        };
        let mut a = angle(start);
        let mut stop = angle(end);
        if clockwise && stop <= a {
            stop += TAU;
        }
        if !clockwise && stop >= a {
            stop -= TAU;
        }
        let margin = if self.graphics_mode == GM_COMPATIBLE {
            1.
        } else {
            0.
        };
        let (rx, ry) = ((r - l - margin) * 0.5, (b - t - margin) * 0.5);
        let at = |x: f64, y: f64| POINT {
            x: gdi_round(l + rx * (1. + x)),
            y: gdi_round(t + ry * (1. + y)),
        };
        let Some(path) = self.path.as_mut().filter(|p| p.open) else {
            return FALSE;
        };
        if !path.reserve(20) {
            return FALSE;
        }
        if connect {
            path.start_stroke();
        }
        path.push(
            at(a.cos(), a.sin()),
            if connect { PT_LINETO } else { PT_MOVETO },
        );
        let sign = if clockwise { 1. } else { -1. };
        let mut cut = sign * ((sign * a / FRAC_PI_2).floor() + 1.) * FRAC_PI_2;
        for _ in 0..6 {
            let done = sign * (cut - stop) > 0.;
            let next = if done { stop } else { cut };
            let k = 4. / 3. * ((next - a) * 0.25).tan();
            let (sa, ca) = a.sin_cos();
            let (sb, cb) = next.sin_cos();
            path.push(at(ca - k * sa, sa + k * ca), PT_BEZIERTO);
            path.push(at(cb + k * sb, sb - k * cb), PT_BEZIERTO);
            path.push(at(cb, sb), PT_BEZIERTO);
            if done {
                break;
            }
            a = next;
            cut += sign * FRAC_PI_2;
        }
        if connect {
            path.cursor = path.records.last().unwrap().point;
        }
        if kind == ArcKind::Pie {
            path.push(POINT { x: (l + rx) as i32, y: (t + ry) as i32 }, PT_LINETO);
        }
        if matches!(kind, ArcKind::Pie | ArcKind::Chord) {
            path.close();
        }
        TRUE
    }
}

fn no_path<T>(fail: T) -> T {
    crate::teb::set_last_error(ERROR_CAN_NOT_COMPLETE);
    fail
}

pub unsafe extern "win64" fn BeginPath(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.emf_attr(59, &[]) { return FALSE; }
        if !dc.recording() {
            dc.path = Some(PathData::new(dc.device_point(dc.current_pos)));
        }
        TRUE
    })
}
pub unsafe extern "win64" fn EndPath(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.recording() { return no_path(FALSE); }
        if !dc.emf_attr(60, &[]) { return FALSE; }
        let Some(path) = dc.path.as_mut() else { return no_path(FALSE); };
        path.open = false;
        TRUE
    })
}
pub unsafe extern "win64" fn AbortPath(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.emf_attr(68, &[]) { return FALSE; }
        dc.path = None;
        TRUE
    })
}
pub unsafe extern "win64" fn CloseFigure(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        if !dc.recording() { return no_path(FALSE); }
        if !dc.emf_attr(61, &[]) { return FALSE; }
        let Some(path) = dc.path.as_mut() else { return no_path(FALSE); };
        path.close();
        TRUE
    })
}
pub unsafe extern "win64" fn GetPath(
    hdc: usize,
    points: *mut POINT,
    types: *mut u8,
    size: i32,
) -> i32 {
    dc_attr(hdc, -1, |dc| {
        let Some(path) = dc.path.as_ref().filter(|p| !p.open) else {
            return no_path(-1);
        };
        let n = path.records.len();
        if size == 0 {
            return n as i32;
        }
        if size < n as i32 || !guest_buffer(points, n, true) || !guest_buffer(types, n, true) {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return -1;
        }
        if !dc.vport_to_world_valid {
            return no_path(-1);
        }
        for (i, r) in path.records.iter().enumerate() {
            points
                .add(i)
                .write_unaligned(DcState::map_point(dc.vport_to_world, r.point));
            types.add(i).write(r.kind);
        }
        n as i32
    })
}
pub unsafe extern "win64" fn FlattenPath(hdc: usize) -> BOOL {
    change_device_attr(hdc, FALSE, |dc| {
        let Some(path) = dc.path.as_ref().filter(|p| !p.open) else {
            return no_path(FALSE);
        };
        let Some(flat) = path.flattened() else {
            return FALSE;
        };
        if !dc.emf_attr(65, &[]) { return FALSE; }
        dc.path = Some(flat);
        TRUE
    })
}
pub unsafe extern "win64" fn PathToRegion(hdc: usize) -> usize {
    let rgn = change_dc_attr(hdc, None, |dc| {
        if dc.path.as_ref().is_none_or(|p| p.open) {
            return no_path(None);
        }
        let path = dc.path.take()?;
        if path.records.is_empty() {
            return None;
        }
        let (figures, _) = path.contours()?;
        RegionData::contours(&figures, dc.poly_fill == 2, None)
    });
    rgn.map_or(0, alloc_region)
}
pub unsafe extern "win64" fn SelectClipPath(hdc: usize, mode: i32) -> BOOL {
    let hrgn = PathToRegion(hdc);
    if hrgn == 0 {
        return FALSE;
    }
    let result = ext_select_clip_rgn(hdc, hrgn, mode, true);
    DeleteObject(hrgn);
    (result != RGN_ERROR) as BOOL
}

unsafe fn render_path(
    m: &HashMap<usize, Obj>,
    dc: &DcState,
    path: &PathData,
    fill: bool,
    stroke: bool,
) -> BOOL {
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return FALSE;
    };
    if !bm.valid_pixels(true) || !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return FALSE;
    }
    let Some((figures, closed)) = path.contours() else {
        return FALSE;
    };
    let brush = dc.brush(m, dc.brush);
    let fill = if fill && brush.style != BS_NULL {
        let Some(region) =
            RegionData::contours(&figures, dc.poly_fill == 2, Some(paint::bounds(bm)))
        else {
            return FALSE;
        };
        Some((&brush, region))
    } else {
        None
    };
    let pen = stroke.then(|| dc.pen(m));
    paint::paint_figures(dc, bm, pen.as_ref(), &figures, |i| closed[i], fill)
}

fn bounds(points: impl IntoIterator<Item=POINT>) -> [i32; 4] {
    let mut iter = points.into_iter();
    let Some(p) = iter.next() else { return [0, 0, -1, -1]; };
    iter.fold([p.x, p.y, p.x, p.y], |[l, t, r, b], p| {
        [l.min(p.x), t.min(p.y), r.max(p.x), b.max(p.y)]
    })
}

unsafe fn draw_path(hdc: usize, fill: bool, stroke: bool) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(path) = dc.path.as_ref().filter(|p| !p.open) else {
        return no_path(FALSE);
    };
    if let Some(rec) = &dc.meta {
        let Some((contours, _)) = path.contours() else { return FALSE; };
        let bounds = bounds(contours.into_iter().flatten());
        let kind = if !stroke { 62 } else if fill { 63 } else { 64 };
        if !rec.write(kind, &bounds.map(|n| n as u32), &[], bounds) {
            return FALSE;
        }
    } else if render_path(&m, dc, path, fill, stroke) == FALSE {
        return FALSE;
    }
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        dc.path = None;
    }
    TRUE
}

pub unsafe extern "win64" fn FillPath(hdc: usize) -> BOOL {
    draw_path(hdc, true, false)
}
pub unsafe extern "win64" fn StrokePath(hdc: usize) -> BOOL {
    draw_path(hdc, false, true)
}
pub unsafe extern "win64" fn StrokeAndFillPath(hdc: usize) -> BOOL {
    draw_path(hdc, true, true)
}

pub unsafe extern "win64" fn PolyDraw(
    hdc: usize,
    points: *const POINT,
    types: *const u8,
    count: u32,
) -> BOOL {
    let n = count as usize;
    if n > MAX_RECORDS / 2 || !guest_buffer(points, n, false) || !guest_buffer(types, n, false) {
        return FALSE;
    }
    let mut records = Vec::new();
    if records.try_reserve_exact(n).is_err() {
        return FALSE;
    }
    for i in 0..n {
        records.push(Record {
            point: points.add(i).read_unaligned(),
            kind: types.add(i).read(),
        });
    }
    let mut i = 0;
    while i < n {
        match records[i].kind {
            PT_MOVETO | PT_LINETO | 3 => i += 1,
            PT_BEZIERTO
                if i + 2 < n
                    && records[i + 1].kind == PT_BEZIERTO
                    && records[i + 2].kind & !PT_CLOSEFIGURE == PT_BEZIERTO =>
            {
                i += 3
            }
            _ => return FALSE,
        }
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    let Some(last) = records.last().map(|r| r.point) else {
        return TRUE;
    };
    if let Some(rec) = &dc.meta {
        let bounds = if dc.recording() {
            [0, 0, -1, -1]
        } else {
            let start = (records[0].kind != PT_MOVETO).then_some(dc.current_pos);
            bounds(start.into_iter().chain(records.iter().map(|r| r.point)).map(|p| dc.device_point(p)))
        };
        let mut fields = Vec::new();
        let mut kinds = Vec::new();
        if fields.try_reserve_exact(5 + 2 * n).is_err() || kinds.try_reserve_exact(n).is_err() {
            return FALSE;
        }
        fields.extend(bounds.map(|n| n as u32));
        fields.push(count);
        for r in &records {
            fields.extend([r.point.x as u32, r.point.y as u32]);
            kinds.push(r.kind);
        }
        if !rec.write(56, &fields, &kinds, bounds) { return FALSE; }
        if !dc.recording() {
            dc.current_pos = last;
            return TRUE;
        }
    }
    for r in &mut records {
        r.point = dc.device_point(r.point);
    }
    if let Some(path) = dc.path.as_mut().filter(|p| p.open) {
        if !path.poly_draw(&records) {
            return FALSE;
        }
        dc.current_pos = last;
        return TRUE;
    }
    let mut path = PathData::new(dc.device_point(dc.current_pos));
    if !path.poly_draw(&records) {
        return FALSE;
    }
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    if render_path(&m, dc, &path, false, true) == FALSE {
        return FALSE;
    }
    if let Some(Obj::Dc(dc)) = m.get_mut(&hdc) {
        dc.current_pos = last;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn records_device_points_at_draw_time_and_converts_on_query() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(EndPath(dc), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_CAN_NOT_COMPLETE);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(MoveToEx(dc, 2, 3, null_mut()), TRUE);
            assert_eq!(SetViewportOrgEx(dc, 3, 4, null_mut()), TRUE);
            assert_eq!(LineTo(dc, 8, 9), TRUE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), -1);
            let saved = SaveDC(dc);
            assert!(saved > 0);
            assert_eq!(LineTo(dc, 5, 6), TRUE);
            assert_eq!(RestoreDC(dc, saved), TRUE);
            assert_eq!(CloseFigure(dc), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), 2);
            let mut buf = [0u8; 18];
            let p = buf.as_mut_ptr().add(1).cast::<POINT>();
            let mut kinds = [0xcc; 3];
            assert_eq!(GetPath(dc, p, kinds.as_mut_ptr(), 1), -1);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(kinds, [0xcc; 3]);
            assert_eq!(buf, [0; 18]);
            assert_eq!(GetPath(dc, p, kinds.as_mut_ptr(), 2), 2);
            assert_eq!(kinds, [PT_MOVETO, PT_LINETO | PT_CLOSEFIGURE, 0xcc]);
            assert_eq!(p.read_unaligned(), POINT { x: -1, y: -1 });
            assert_eq!(p.add(1).read_unaligned(), POINT { x: 8, y: 9 });
            assert_eq!(AbortPath(dc), TRUE);
            assert_eq!(GetPath(dc, p, kinds.as_mut_ptr(), 2), -1);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn flatten_preserves_endpoints_and_closed_figures() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(BeginPath(dc), TRUE);
            let pts = [
                POINT { x: 10, y: 30 },
                POINT { x: 10, y: 10 },
                POINT { x: 30, y: 10 },
                POINT { x: 30, y: 30 },
            ];
            assert_eq!(PolyBezier(dc, pts.as_ptr(), 4), TRUE);
            assert_eq!(CloseFigure(dc), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            let mut points = [POINT::default(); 64];
            let mut kinds = [0u8; 64];
            assert_eq!(GetPath(dc, points.as_mut_ptr(), kinds.as_mut_ptr(), 64), 4);
            assert_eq!(&points[..4], &pts);
            assert_eq!(&kinds[..4], &[6, 4, 4, 5]);
            assert_eq!(FlattenPath(dc), TRUE);
            let count = GetPath(dc, points.as_mut_ptr(), kinds.as_mut_ptr(), 64);
            assert!((5..=64).contains(&count));
            let end = count as usize - 1;
            assert_eq!(points[0], pts[0]);
            assert_eq!(points[end], pts[3]);
            assert_eq!(kinds[0], PT_MOVETO);
            assert_eq!(kinds[end], PT_LINETO | PT_CLOSEFIGURE);
            assert!(kinds[1..end].iter().all(|&v| v == PT_LINETO));
            let region = PathToRegion(dc);
            assert_ne!(region, 0);
            assert_eq!(PtInRegion(region, 20, 22), TRUE);
            assert_eq!(PtInRegion(region, 20, 12), FALSE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), -1);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(Ellipse(dc, 0, 0, 32, 32), TRUE);
            assert_eq!(RoundRect(dc, 32, 0, 64, 32, 4, 6), TRUE);
            assert_eq!(Rectangle(dc, 0, 32, 32, 64), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), 13 + 16 + 4);
            assert_eq!(FlattenPath(dc), TRUE);
            assert_eq!(AbortPath(dc), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn paths_stroke_fill_and_clip_an_actual_bitmap() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 24, 24);
            let prev = SelectObject(dc, bm);
            SelectObject(dc, GetStockObject(DC_PEN as i32));
            SelectObject(dc, GetStockObject(DC_BRUSH as i32));
            SetDCPenColor(dc, 0x112233);
            SetDCBrushColor(dc, 0x6789af);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(Rectangle(dc, 3, 3, 21, 21), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            assert_eq!(GetPixel(dc, 7, 7), 0);
            let saved = SaveDC(dc);
            assert_eq!(StrokeAndFillPath(dc), TRUE);
            assert_eq!(GetPixel(dc, 7, 7), 0x6789af);
            assert_eq!(GetPixel(dc, 3, 7), 0x112233);
            assert_eq!(GetPixel(dc, 1, 7), 0);
            assert_eq!(StrokePath(dc), FALSE);
            assert_eq!(RestoreDC(dc, saved), TRUE);
            assert_eq!(SelectClipPath(dc, RGN_COPY), TRUE);
            assert_eq!(PatBlt(dc, 0, 0, 24, 24, WHITENESS), TRUE);
            assert_eq!(GetPixel(dc, 7, 7), 0xffffff);
            assert_eq!(PtVisible(dc, 1, 7), FALSE);
            assert_ne!(SelectClipRgn(dc, 0), RGN_ERROR);
            assert_eq!(GetPixel(dc, 1, 7), 0);
            let pts = [
                POINT { x: 1, y: 1 },
                POINT { x: 10, y: 1 },
                POINT { x: 10, y: 10 },
            ];
            assert_eq!(PolyDraw(dc, pts.as_ptr(), [6u8, 2, 4].as_ptr(), 3), FALSE);
            assert_eq!(GetPixel(dc, 5, 1), 0);
            assert_eq!(PolyDraw(dc, pts.as_ptr(), [6u8, 2, 3].as_ptr(), 3), TRUE);
            assert_eq!(GetPixel(dc, 5, 1), 0x112233);
            let mut current = POINT::default();
            GetCurrentPositionEx(dc, &mut current);
            assert_eq!(current, pts[2]);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(LineTo(dc, 20, 10), TRUE);
            assert_eq!(EndPath(dc), TRUE);
            assert_eq!(StrokePath(dc), TRUE);
            assert_eq!(GetPixel(dc, 15, 10), 0x112233);
            assert_eq!(SelectObject(dc, prev), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
