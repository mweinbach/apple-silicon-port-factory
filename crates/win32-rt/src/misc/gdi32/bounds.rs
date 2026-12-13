// Bounds flags and coordinate conversions follow Wine 12.0-rc2
// dlls/win32u/dc.c and dibdrv/dc.c. Copyright 1993 Alexandre Julliard,
// 2011 Huw Davies for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

const DCB_RESET: u32 = 1;
const DCB_ACCUMULATE: u32 = 2;
const DCB_SET: u32 = DCB_RESET | DCB_ACCUMULATE;
const DCB_ENABLE: u32 = 4;
const DCB_DISABLE: u32 = 8;

// This is device state, not logical state. Saved DC levels share the
// accumulator. A text renderer may finish after releasing the object lock,
// so its snapshot retains the same owner for the duration of the draw.
#[derive(Clone, Debug, Default)]
pub(super) struct Tracker {
    enabled: bool,
    rect: Option<Arc<Mutex<GdiRect>>>,
}

fn empty(r: GdiRect) -> bool {
    r.left >= r.right || r.top >= r.bottom
}

fn include(r: &mut GdiRect, rect: GdiRect) {
    if empty(rect) {
        return;
    }
    if empty(*r) {
        *r = rect;
        return;
    }
    r.left = r.left.min(rect.left);
    r.top = r.top.min(rect.top);
    r.right = r.right.max(rect.right);
    r.bottom = r.bottom.max(rect.bottom);
}

impl Tracker {
    #[inline]
    pub(super) fn point(&self, x: i32, y: i32) {
        if !self.enabled {
            return;
        }
        if let Some(bounds) = &self.rect {
            let mut bounds = bounds.lock().unwrap();
            include(
                &mut bounds,
                GdiRect {
                    left: x,
                    top: y,
                    right: x.saturating_add(1),
                    bottom: y.saturating_add(1),
                },
            );
        }
    }
    #[inline]
    pub(super) unsafe fn write_pixel(
        &self,
        bm: &BitmapData,
        x: i32,
        y: i32,
        rgba: [u8; 4],
    ) -> bool {
        if !bm.set_rgba(x, y, rgba) {
            return false;
        }
        self.point(x, y);
        true
    }
    pub(super) fn line_end(&self, dc: &DcState, bm: &BitmapData, pt: POINT) {
        if self.enabled
            && pt.x >= 0
            && pt.y >= 0
            && (pt.x as usize) < bm.width
            && (pt.y as usize) < bm.height
            && dc.accepts(pt.x, pt.y)
        {
            // GDI includes the terminal point of a line in the recorded
            // bounds even though the cosmetic raster excludes that pixel.
            self.point(pt.x, pt.y);
        }
    }
}

fn map(xf: XFORM, r: GdiRect) -> GdiRect {
    let p = DcState::map_point(
        xf,
        POINT {
            x: r.left,
            y: r.top,
        },
    );
    let q = DcState::map_point(
        xf,
        POINT {
            x: r.right,
            y: r.bottom,
        },
    );
    GdiRect {
        left: p.x,
        top: p.y,
        right: q.x,
        bottom: q.y,
    }
}

pub unsafe extern "win64" fn SetBoundsRect(hdc: usize, input: *const GdiRect, flags: u32) -> u32 {
    if flags & (DCB_ENABLE | DCB_DISABLE) == DCB_ENABLE | DCB_DISABLE {
        return 0;
    }
    let input = if flags & DCB_ACCUMULATE != 0 && !input.is_null() {
        if !guest_buffer(input, 1, false) {
            return 0;
        }
        Some(input.read_unaligned())
    } else {
        None
    };
    change_dc_attr(hdc, 0, |dc| {
        let state = &mut dc.bounds;
        let rect = state.rect.get_or_insert_with(Default::default);
        let mut area = rect.lock().unwrap();
        let previous = if state.enabled {
            DCB_ENABLE
        } else {
            DCB_DISABLE
        } | if empty(*area) { DCB_RESET } else { DCB_SET };
        if flags & DCB_RESET != 0 {
            *area = GdiRect::default();
        }
        if let Some(input) = input {
            include(&mut area, map(dc.world_to_vport, input));
        }
        if flags & DCB_ENABLE != 0 {
            state.enabled = true;
        }
        if flags & DCB_DISABLE != 0 {
            state.enabled = false;
        }
        previous
    })
}

pub unsafe extern "win64" fn GetBoundsRect(hdc: usize, output: *mut GdiRect, flags: u32) -> u32 {
    if !output.is_null() && !guest_buffer(output, 1, true) {
        return 0;
    }
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    let mut rect = if let Some(owner) = &dc.bounds.rect {
        let mut area = owner.lock().unwrap();
        if flags & DCB_RESET != 0 {
            std::mem::take(&mut *area)
        } else {
            *area
        }
    } else {
        GdiRect::default()
    };
    if output.is_null() || !dc.vport_to_world_valid {
        return 0;
    }
    let result = if empty(rect) {
        rect = GdiRect::default();
        DCB_RESET
    } else {
        let bounds = dc_device_bounds(&m, dc);
        rect.left = rect.left.max(bounds.left);
        rect.top = rect.top.max(bounds.top);
        rect.right = rect.right.min(bounds.right);
        rect.bottom = rect.bottom.min(bounds.bottom);
        DCB_SET
    };
    output.write_unaligned(map(dc.vport_to_world, rect));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> GdiRect {
        GdiRect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn unaligned_rect_mapping_reset_and_disabled_manual_accumulation() {
        unsafe {
            type Set = unsafe extern "win64" fn(usize, *const GdiRect, u32) -> u32;
            type Get = unsafe extern "win64" fn(usize, *mut GdiRect, u32) -> u32;
            let set: Set =
                std::mem::transmute(crate::lookup("gdi32.dll", "SetBoundsRect").unwrap());
            let get: Get =
                std::mem::transmute(crate::lookup("gdi32.dll", "GetBoundsRect").unwrap());
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 200, 200);
            let previous = SelectObject(dc, bitmap);
            let mut raw = [0xcc; 18];
            let p = raw.as_mut_ptr().add(1).cast::<GdiRect>();
            p.write_unaligned(rect(10, 20, 40, 50));
            assert_eq!(set(dc, p, DCB_SET), DCB_DISABLE | DCB_RESET);
            assert_eq!(get(dc, null_mut(), DCB_RESET), 0);
            assert_eq!(get(dc, p, 0), DCB_RESET);
            assert_eq!(p.read_unaligned(), GdiRect::default());
            p.write_unaligned(rect(10, 20, 40, 50));
            assert_eq!(set(dc, p, DCB_SET), DCB_DISABLE | DCB_RESET);
            assert_eq!(set(dc, p, DCB_ENABLE | DCB_DISABLE | DCB_RESET), 0);
            SetMapMode(dc, MM_ANISOTROPIC);
            SetViewportExtEx(dc, 2, 2, null_mut());
            SetViewportOrgEx(dc, 20, 30, null_mut());
            assert_eq!(get(dc, p, 0), DCB_SET);
            assert_eq!(p.read_unaligned(), rect(-5, -5, 10, 10));
            p.write_unaligned(rect(10, 20, 40, 50));
            assert_eq!(set(dc, p, DCB_SET), DCB_DISABLE | DCB_SET);
            SetMapMode(dc, MM_TEXT);
            SetViewportOrgEx(dc, 0, 0, null_mut());
            assert_eq!(get(dc, p, 0), DCB_SET);
            assert_eq!(p.read_unaligned(), rect(40, 70, 100, 130));
            SetLayout(dc, 1);
            assert_eq!(get(dc, p, 0), DCB_SET);
            assert_eq!(p.read_unaligned(), rect(159, 70, 99, 130));
            p.write_unaligned(rect(50, 25, 30, 35));
            assert_eq!(set(dc, p, DCB_SET), DCB_DISABLE | DCB_SET);
            SetLayout(dc, 0);
            assert_eq!(get(dc, p, DCB_RESET), DCB_SET);
            assert_eq!(p.read_unaligned(), rect(149, 25, 169, 35));
            assert_eq!(get(dc, p, 0), DCB_RESET);
            assert_eq!(p.read_unaligned(), GdiRect::default());
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
            assert_eq!(get(dc, p, 0), 0);
            assert_eq!(set(dc, p, DCB_ENABLE), 0);
        }
    }

    #[test]
    fn tracked_ink_is_independent_of_drawing_reads_and_saved_attributes() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 60, 45);
            let previous = SelectObject(dc, bitmap);
            let mut area = GdiRect::default();
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(
                SetBoundsRect(dc, null(), DCB_RESET | DCB_ENABLE),
                DCB_RESET | DCB_DISABLE
            );
            assert_eq!(MoveToEx(dc, 10, 10, null_mut()), TRUE);
            assert_eq!(LineTo(dc, 20, 20), TRUE);
            assert_eq!(GetBoundsRect(dc, &mut area, 0), DCB_SET);
            assert_eq!(area, rect(10, 10, 21, 21));
            assert_eq!(
                SetBoundsRect(dc, &rect(8, 8, 23, 23), DCB_ACCUMULATE),
                DCB_ENABLE | DCB_SET
            );
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(SetPixel(dc, 24, 25, 0x989976), 0x989976);
            assert_eq!(GetPixel(dc, 59, 44), 0);
            assert_eq!(GetBoundsRect(dc, &mut area, DCB_RESET), DCB_SET);
            assert_eq!(area, rect(8, 8, 25, 26));
            assert_eq!(GetBoundsRect(dc, &mut area, 0), DCB_RESET);
            IntersectClipRect(dc, 2, 4, 30, 35);
            assert_eq!(PatBlt(dc, 0, 0, 50, 60, WHITENESS), TRUE);
            assert_eq!(GetBoundsRect(dc, &mut area, DCB_RESET), DCB_SET);
            assert_eq!(area, rect(2, 4, 30, 35));
            assert_eq!(BitBlt(dc, 4, 6, 12, 12, dc, 12, 14, SRCCOPY), TRUE);
            assert_eq!(GetBoundsRect(dc, &mut area, 0), DCB_SET);
            assert_eq!(area, rect(4, 6, 16, 18));
            assert_eq!(SetBoundsRect(dc, null(), DCB_DISABLE), DCB_SET | DCB_ENABLE);
            assert_eq!(SetPixel(dc, 20, 20, 0xabc), 0xabc);
            assert_eq!(GetBoundsRect(dc, &mut area, 0), DCB_SET);
            assert_eq!(area, rect(4, 6, 16, 18));
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}
