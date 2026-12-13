// WidenPath preconditions and flattened input follow Wine 12.0-rc2,
// dlls/win32u/path.c (LGPL-2.1-or-later). CoreGraphics computes device
// space joins and caps for both outline retrieval and geometric painting.
use super::*;
use std::ffi::c_void;
use std::ptr::null;

type Ref = *const c_void;
type Handle = *mut c_void;

#[repr(C)]
struct Element {
    kind: i32,
    points: *const [f64; 2],
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPathCreateMutable() -> Handle;
    fn CGPathMoveToPoint(path: Handle, transform: Ref, x: f64, y: f64);
    fn CGPathAddLineToPoint(path: Handle, transform: Ref, x: f64, y: f64);
    fn CGPathCloseSubpath(path: Handle);
    fn CGPathCreateCopyByDashingPath(
        path: Ref,
        transform: Ref,
        phase: f64,
        lengths: *const f64,
        count: usize,
    ) -> Ref;
    fn CGPathCreateCopyByStrokingPath(
        path: Ref,
        transform: Ref,
        width: f64,
        cap: i32,
        join: i32,
        miter: f64,
    ) -> Ref;
    fn CGPathApply(path: Ref, info: Handle, visit: unsafe extern "C" fn(Handle, Ref));
    fn CGPathRelease(path: Ref);
}

struct OwnedPath(Ref);
impl OwnedPath {
    fn take(p: Ref) -> Option<Self> {
        (!p.is_null()).then(|| Self(p))
    }
}
impl Drop for OwnedPath {
    fn drop(&mut self) {
        unsafe {
            CGPathRelease(self.0);
        }
    }
}

struct Collector {
    data: PathData,
    previous: [f64; 2],
    failed: bool,
}
impl Collector {
    fn add(&mut self, point: [f64; 2], kind: u8) -> Option<()> {
        if !point
            .iter()
            .all(|n| n.is_finite() && n.abs() < i32::MAX as f64)
            || !self.data.reserve(1)
        {
            return None;
        }
        self.data.push(
            POINT {
                x: gdi_round(point[0]),
                y: gdi_round(point[1]),
            },
            kind,
        );
        self.previous = point;
        Some(())
    }

    unsafe fn record(&mut self, e: &Element) -> Option<()> {
        match e.kind {
            0 => self.add(*e.points, PT_MOVETO),
            1 => self.add(*e.points, PT_LINETO),
            2 => {
                // Convert the quadratic CoreGraphics segment to GDI's
                // equivalent pair of cubic controls before quantization.
                let ctrl = *e.points;
                let end = *e.points.add(1);
                let cubic =
                    |p: [f64; 2]| [(p[0] + 2.0 * ctrl[0]) / 3.0, (p[1] + 2.0 * ctrl[1]) / 3.0];
                self.add(cubic(self.previous), PT_BEZIERTO)?;
                self.add(cubic(end), PT_BEZIERTO)?;
                self.add(end, PT_BEZIERTO)
            }
            3 => {
                for i in 0..3 {
                    self.add(*e.points.add(i), PT_BEZIERTO)?;
                }
                Some(())
            }
            4 => {
                if self.data.records.last()?.kind == PT_MOVETO {
                    self.data.records.pop();
                } else {
                    self.data.close();
                }
                Some(())
            }
            _ => None,
        }
    }
}

unsafe extern "C" fn visit(info: Handle, part: Ref) {
    let collector = &mut *info.cast::<Collector>();
    if !collector.failed && collector.record(&*part.cast::<Element>()).is_none() {
        collector.failed = true;
    }
}

fn expand(
    dc: &DcState,
    pen: &PenData,
    figures: &[Vec<POINT>],
    closed: impl Fn(usize) -> bool,
    dashes: &[f64],
) -> Option<PathData> {
    // Bound native expansion as well as the final guest records. A line
    // crossing the signed coordinate range with one-pixel dashes would
    // otherwise allocate billions of subpaths inside CoreGraphics.
    let mut points = 0usize;
    let mut distance = 0.0;
    for (i, f) in figures.iter().enumerate() {
        points = points.checked_add(f.len())?;
        if points > MAX_RECORDS / 16
            || f.iter()
                .any(|p| p.x.unsigned_abs() > 1 << 26 || p.y.unsigned_abs() > 1 << 26)
        {
            return None;
        }
        if !dashes.is_empty() {
            let n = if closed(i) {
                f.len()
            } else {
                f.len().saturating_sub(1)
            };
            for (a, b) in f.iter().zip(f.iter().cycle().skip(1)).take(n) {
                distance += (a.x as f64 - b.x as f64).hypot(a.y as f64 - b.y as f64);
            }
        }
    }
    if !dashes.is_empty() {
        let period = dashes.iter().sum::<f64>();
        if period <= 0.0
            || distance / period * dashes.len() as f64 > (MAX_RECORDS / 16 - points) as f64
        {
            return None;
        }
    }
    let width = pen.width.max(1);
    if width > 1 << 20 {
        return None;
    }
    let cap = match pen.style & 0x300 {
        0x100 => 2,
        0x200 => 0,
        _ => 1,
    }; // Square, butt, round.
    let join = match pen.style & 0x3000 {
        0x1000 => 2,
        0x2000 => 0,
        _ => 1,
    }; // Bevel, miter, round.
    let mut result = Collector {
        data: PathData::new(dc.device_point(dc.current_pos)),
        previous: [0.0; 2],
        failed: false,
    };
    result.data.open = false;
    unsafe {
        let mut source = OwnedPath::take(CGPathCreateMutable())?;
        for (i, f) in figures.iter().enumerate().filter(|(_, f)| f.len() >= 2) {
            CGPathMoveToPoint(source.0.cast_mut(), null(), f[0].x as f64, f[0].y as f64);
            for p in &f[1..] {
                CGPathAddLineToPoint(source.0.cast_mut(), null(), p.x as f64, p.y as f64);
            }
            if closed(i) {
                CGPathCloseSubpath(source.0.cast_mut());
            }
        }
        if !dashes.is_empty() {
            source = OwnedPath::take(CGPathCreateCopyByDashingPath(
                source.0,
                null(),
                0.0,
                dashes.as_ptr(),
                dashes.len(),
            ))?;
        }
        let outline = OwnedPath::take(CGPathCreateCopyByStrokingPath(
            source.0,
            null(),
            width as f64,
            cap,
            join,
            dc.miter_limit.max(1.0) as f64,
        ))?;
        CGPathApply(outline.0, (&mut result as *mut Collector).cast(), visit);
    }
    (!result.failed).then_some(result.data)
}

pub(in crate::misc::gdi32) fn stroke_region(
    dc: &DcState,
    bm: &BitmapData,
    pen: &PenData,
    figures: &[Vec<POINT>],
    closed: impl Fn(usize) -> bool,
) -> Option<RegionData> {
    let path = expand(dc, pen, figures, closed, &pen.geometric_dashes())?;
    let (outlines, _) = path.contours()?;
    RegionData::contours(&outlines, true, Some(paint::bounds(bm)))
}

pub unsafe extern "win64" fn WidenPath(hdc: usize) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(path) = dc.path.as_ref().filter(|p| !p.open) else {
        return no_path(FALSE);
    };
    if !is_stock(dc.pen) && !matches!(m.get(&dc.pen), Some(Obj::Pen(_))) {
        return no_path(FALSE);
    }
    let pen = dc.pen(&m);
    if pen.extended.is_some() && !pen.geometric() {
        return no_path(FALSE);
    }
    let Some((points, closed)) = path.contours() else {
        return no_path(FALSE);
    };
    // Wine widens the entire flat centerline even for dashed pens. Only
    // drawing a stroke applies the on/off pattern.
    let Some(wide) = expand(dc, &pen, &points, |i| closed[i], &[]) else {
        return no_path(FALSE);
    };
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if !dc.emf_attr(66, &[]) { return FALSE; }
    dc.path = Some(wide);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn widening_flat_and_square_caps_and_failed_cosmetic_are_transactional() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let brush = [BS_SOLID, 0x123456, 0, 0];
            let cosmetic = ExtCreatePen(0, 1, brush.as_ptr().cast(), 0, null());
            let flat = ExtCreatePen(0x10200, 4, brush.as_ptr().cast(), 0, null());
            let square = ExtCreatePen(0x10100, 4, brush.as_ptr().cast(), 0, null());
            let prev = SelectObject(dc, cosmetic);
            assert_eq!(WidenPath(dc), FALSE);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(MoveToEx(dc, 4, 8, null_mut()), TRUE);
            assert_eq!(LineTo(dc, 17, 8), TRUE);
            assert_eq!(WidenPath(dc), FALSE);
            assert_eq!(EndPath(dc), TRUE);
            assert_eq!(WidenPath(dc), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_CAN_NOT_COMPLETE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), 2);
            assert_eq!(SaveDC(dc), 1);
            for (pen, extra) in [(flat, 0), (square, 2)] {
                SelectObject(dc, pen);
                assert_eq!(WidenPath(dc), TRUE);
                let count = GetPath(dc, null_mut(), null_mut(), 0);
                assert!(count >= 4);
                let mut pts = vec![POINT::default(); count as usize];
                let mut kinds = vec![0; count as usize];
                assert_eq!(
                    GetPath(dc, pts.as_mut_ptr(), kinds.as_mut_ptr(), count),
                    count
                );
                assert_eq!(kinds[0], PT_MOVETO);
                assert_ne!(kinds.last().unwrap() & PT_CLOSEFIGURE, 0);
                let region = PathToRegion(dc);
                assert_ne!(region, 0);
                let mut bounds = GdiRect::default();
                assert_eq!(GetRgnBox(region, &mut bounds), SIMPLEREGION);
                assert_eq!(
                    bounds,
                    GdiRect {
                        left: 4 - extra,
                        top: 6,
                        right: 17 + extra,
                        bottom: 10
                    }
                );
                assert_eq!(DeleteObject(region), TRUE);
                if pen == flat {
                    assert_eq!(RestoreDC(dc, -1), TRUE);
                }
            }
            SelectObject(dc, prev);
            DeleteObject(flat);
            DeleteObject(square);
            DeleteObject(cosmetic);
            DeleteDC(dc);
        }
    }

    #[test]
    fn geometric_brush_snapshot_survives_source_deletion_and_obeys_clip() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 32, 16);
            let old = SelectObject(dc, bm);
            let src = [0x00224466u32, 0x00abcdef];
            let pattern = CreateBitmap(2, 1, 1, 32, src.as_ptr().cast());
            let mut brush = [0u8; 16];
            brush
                .as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(pattern::BS_PATTERN);
            brush
                .as_mut_ptr()
                .add(8)
                .cast::<usize>()
                .write_unaligned(pattern);
            let pen = ExtCreatePen(0x10200, 4, brush.as_ptr(), 0, null());
            assert_ne!(pen, 0);
            let old_pen = SelectObject(dc, pen);
            assert_eq!(DeleteObject(pattern), TRUE);
            assert_eq!(IntersectClipRect(dc, 5, 0, 20, 16), SIMPLEREGION);
            assert_eq!(MoveToEx(dc, 2, 6, null_mut()), TRUE);
            assert_eq!(LineTo(dc, 24, 6), TRUE);
            for y in 0..16 {
                for x in 0..32 {
                    let color = if (4..8).contains(&y) && (5..20).contains(&x) {
                        if x % 2 == 0 {
                            0x664422
                        } else {
                            0xefcdab
                        }
                    } else {
                        0
                    };
                    assert_eq!(
                        GetPixel(dc, x, y),
                        if (5..20).contains(&x) {
                            color
                        } else {
                            CLR_INVALID
                        },
                        "x={x} y={y}"
                    );
                }
            }
            SelectClipRgn(dc, 0);
            assert_eq!(GetPixel(dc, 4, 6), 0);
            assert_eq!(GetPixel(dc, 20, 6), 0);
            SelectObject(dc, old_pen);
            SelectObject(dc, old);
            DeleteObject(bm);
            DeleteObject(pen);
            DeleteDC(dc);
        }
    }

    #[test]
    fn custom_dash_geometric_stroke_and_oversized_path_rejection() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 24, 12);
            let old = SelectObject(dc, bm);
            let brush = [BS_SOLID, 0x1188cc, 0, 0];
            let lengths = [3u32, 2];
            let pen = ExtCreatePen(0x10207, 2, brush.as_ptr().cast(), 2, lengths.as_ptr());
            let old_pen = SelectObject(dc, pen);
            MoveToEx(dc, 2, 6, null_mut());
            assert_eq!(LineTo(dc, 22, 6), TRUE);
            for x in 2..22 {
                assert_eq!(
                    GetPixel(dc, x, 5),
                    if (x - 2) % 5 < 3 { 0x1188cc } else { 0 }
                );
            }
            BeginPath(dc);
            MoveToEx(dc, i32::MIN, 1, null_mut());
            LineTo(dc, i32::MAX, 1);
            EndPath(dc);
            assert_eq!(WidenPath(dc), FALSE);
            assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), 2);
            AbortPath(dc);
            SelectObject(dc, old_pen);
            SelectObject(dc, old);
            DeleteObject(bm);
            DeleteObject(pen);
            DeleteDC(dc);
        }
    }
}
