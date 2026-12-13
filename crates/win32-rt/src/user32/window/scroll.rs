//! Device and window scrolling, adapted from Wine 12.0-rc2 dlls/user32/win.c
//! and dlls/win32u/{dce,painting}.c. Copyright 1993-1995, 2001, 2004, 2005,
//! 2008 Alexandre Julliard, 1996, 1997, 1999 Alex Korobka,
//! 1997 Bertho A. Stultiens and 1999 Huw D M Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32::{self as gdi, RegionData};
use std::ptr::{null, null_mut};

const SW_SCROLLCHILDREN: u32 = 1;
const SW_INVALIDATE: u32 = 2;
const SW_ERASE: u32 = 4;
const SW_SMOOTHSCROLL: u32 = 0x0010;
const SW_NODCCACHE: u32 = 0x8000;
const SWP_DEFERERASE: u32 = 0x2000;
const SRCCOPY: u32 = 0x00cc_0020;
const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;

fn region(r: RECT) -> RegionData {
    if r.left >= r.right || r.top >= r.bottom {
        RegionData::empty()
    } else {
        RegionData::from_rect(r.left, r.top, r.right, r.bottom)
    }
}

struct Args {
    scroll: Option<RECT>,
    clip: Option<RECT>,
    hrgn: usize,
    update: *mut RECT,
}

impl Args {
    unsafe fn read(
        scroll: *const RECT,
        clip: *const RECT,
        hrgn: usize,
        update: *mut RECT,
    ) -> Option<Self> {
        if (!scroll.is_null() && !guest_buffer(scroll, 1, false))
            || (!clip.is_null() && !guest_buffer(clip, 1, false))
            || (!update.is_null() && !guest_buffer(update, 1, true))
        {
            return None;
        }
        if hrgn != 0 && gdi::snapshot_region(hrgn).is_none() {
            set_error(INVALID_HANDLE);
            return None;
        }
        Some(Self {
            scroll: (!scroll.is_null()).then(|| scroll.read_unaligned()),
            clip: (!clip.is_null()).then(|| clip.read_unaligned()),
            hrgn,
            update,
        })
    }

    unsafe fn write(&self, exposed: RegionData, bounds: RECT) -> bool {
        if self.hrgn != 0 && gdi::replace_region(self.hrgn, exposed) == 0 {
            set_error(INVALID_HANDLE);
            return false;
        }
        if !self.update.is_null() {
            self.update.write_unaligned(bounds);
        }
        true
    }
}

unsafe fn transform(hdc: usize, mut r: RECT, logical: bool) -> Option<RECT> {
    let points = std::ptr::addr_of_mut!(r).cast::<gdi::POINT>();
    let ok = if logical {
        gdi::DPtoLP(hdc, points, 2)
    } else {
        gdi::LPtoDP(hdc, points, 2)
    };
    (ok != FALSE).then_some(r)
}

// LPtoDP reflects pixel coordinates around width - 1. A half-open
// rectangle instead reflects its edges around width, in reversed order.
unsafe fn transform_area(hdc: usize, mut r: RECT, logical: bool) -> Option<RECT> {
    let rtl = gdi::GetLayout(hdc) & 1 != 0;
    if rtl && logical {
        (r.left, r.right) = (r.right.checked_sub(1)?, r.left.checked_sub(1)?);
    }
    let mut r = transform(hdc, r, logical)?;
    if rtl && !logical {
        (r.left, r.right) = (r.right.checked_add(1)?, r.left.checked_add(1)?);
    }
    Some(r)
}

// The system clip is screen-relative on display DCs. Application and meta
// clips, the blit destination and the returned HRGN are in device coordinates.
unsafe fn visible(hdc: usize, scroll_children: bool) -> Option<RegionData> {
    let mut origin = gdi::POINT::default();
    if gdi::GetDCOrgEx(hdc, &mut origin) == FALSE {
        return None;
    }
    let snapshot = |code| {
        let rgn = gdi::alloc_region(RegionData::empty());
        let rc = gdi::GetRandomRgn(hdc, rgn, code);
        let data = gdi::take_region(rgn)?;
        match rc {
            0 => Some(None),
            1 => Some(Some(data)),
            _ => None,
        }
    };
    let mut vis = snapshot(4)??;
    paint::translate(&mut vis, origin.x.checked_neg()?, origin.y.checked_neg()?)?;
    if let Some(clip) = snapshot(3)? {
        vis = RegionData::intersect(&vis, &clip)?;
    }
    if let Some(w) = get(gdi::dc_window_handle(hdc)) {
        let window = if gdi::is_outer_dc(hdc) {
            let siblings = w.data().style & 0x0400_0000 != 0;
            drawing::dc_region(&w, true, false, siblings)?
        } else {
            drawing::visible_region(&w, scroll_children)?
        };
        vis = RegionData::intersect(&vis, &window)?;
    }
    Some(vis)
}

// Clip in wide coordinates before shifting. Very large scroll amounts can
// expose the entire source but must never wrap it back into the window.
fn shifted(src: &RegionData, dx: i32, dy: i32, limit: &RegionData) -> Option<RegionData> {
    let r = limit.extents;
    let unshift =
        |a, delta| (i64::from(a) - i64::from(delta)).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let from = RegionData::from_rect(
        unshift(r.left, dx),
        unshift(r.top, dy),
        unshift(r.right, dx),
        unshift(r.bottom, dy),
    );
    let mut moved = RegionData::intersect(src, &from)?;
    paint::translate(&mut moved, dx, dy)?;
    RegionData::intersect(&moved, limit)
}

unsafe fn device_coordinates(hdc: usize) -> bool {
    gdi::SetLayout(hdc, 0) != u32::MAX
        && gdi::SetMapMode(hdc, 1) != 0
        && gdi::ModifyWorldTransform(hdc, null(), 1) != FALSE
        && gdi::SetWindowOrgEx(hdc, 0, 0, null_mut()) != FALSE
        && gdi::SetViewportOrgEx(hdc, 0, 0, null_mut()) != FALSE
}

unsafe fn blit(hdc: usize, source: usize, dest: RegionData, offset: POINT, origin: POINT) -> bool {
    let POINT { x: dx, y: dy } = offset;
    if dest.rects.is_empty() || (dx == 0 && dy == 0) {
        return true;
    }
    let r = paint::bounds(&dest);
    let x = r.left.checked_sub(dx).and_then(|x| x.checked_sub(origin.x));
    let y = r.top.checked_sub(dy).and_then(|y| y.checked_sub(origin.y));
    let Some((x, y)) = x.zip(y) else {
        return false;
    };
    let Some((width, height)) = r.right.checked_sub(r.left).zip(r.bottom.checked_sub(r.top)) else {
        return false;
    };
    let clip = gdi::alloc_region(dest);
    if clip == 0 {
        return false;
    }
    // A single same-bitmap transfer snapshots overlapping source pixels
    // before writing. Per-band copies could overwrite the next band's input.
    let ok = drawing::in_device_coordinates(hdc, clip, || {
        gdi::BitBlt(hdc, r.left, r.top, width, height, source, x, y, SRCCOPY) != FALSE
    });
    gdi::DeleteObject(clip);
    ok
}

struct Transfer {
    allowed: RegionData,
    source: RegionData,
    offset: POINT,
}

impl Transfer {
    unsafe fn execute(self, hdc: usize, duration: u32) -> Option<RegionData> {
        let Self {
            allowed,
            source,
            offset,
        } = self;
        let POINT { x, y } = offset;
        let dest = shifted(&source, x, y, &allowed)?;
        let exposed = RegionData::subtract(&source, &dest)?;
        if duration == 0 || source.rects.is_empty() || (x == 0 && y == 0) {
            return blit(hdc, hdc, dest, offset, POINT::default()).then_some(exposed);
        }
        // Use the original device clip and source for every intermediate
        // transfer. Only the final displacement changes window damage.
        let w = get(gdi::dc_window_handle(hdc))?;
        let r = paint::bounds(&source);
        let area = RECT::new(
            r.left.saturating_add(x.min(0)),
            r.top.saturating_add(y.min(0)),
            r.right.saturating_add(x.max(0)),
            r.bottom.saturating_add(y.max(0)),
        );
        animation::scroll(
            &w,
            allowed.clone(),
            area,
            duration,
            offset,
            |dc, original, bounds, delta| {
                let Some(part) = shifted(&source, delta.x, delta.y, &allowed) else {
                    return false;
                };
                let origin = POINT {
                    x: bounds.left,
                    y: bounds.top,
                };
                blit(dc, original, part, delta, origin)
            },
        )
        .then_some(exposed)
    }
}

unsafe fn scroll_dc(
    hdc: usize,
    dx: i32,
    dy: i32,
    scroll: Option<RECT>,
    clip: Option<RECT>,
    scroll_children: bool,
) -> Option<Transfer> {
    let offset = transform(hdc, RECT::new(0, 0, dx, dy), false)?;
    let x = offset.right.checked_sub(offset.left)?;
    let y = offset.bottom.checked_sub(offset.top)?;
    let mapped = |r: RECT| {
        if r.left >= r.right || r.top >= r.bottom {
            return Some(RegionData::empty());
        }
        let d = transform_area(hdc, r, false)?;
        Some(RegionData::from_rect(d.left, d.top, d.right, d.bottom))
    };
    let vis = visible(hdc, scroll_children)?;
    let allowed = if let Some(c) = clip {
        RegionData::intersect(&vis, &mapped(c)?)?
    } else {
        vis
    };
    let source = if let Some(s) = scroll {
        RegionData::intersect(&allowed, &mapped(s)?)?
    } else {
        allowed.clone()
    };
    Some(Transfer {
        allowed,
        source,
        offset: POINT { x, y },
    })
}

pub unsafe extern "win64" fn ScrollDC(
    hdc: usize,
    dx: i32,
    dy: i32,
    scroll: *const RECT,
    clip: *const RECT,
    hrgn: usize,
    update: *mut RECT,
) -> BOOL {
    let Some(args) = Args::read(scroll, clip, hrgn, update) else {
        return FALSE;
    };
    if let Some(w) = get(gdi::dc_window_handle(hdc)) {
        if !drawing::ensure_target(&w, hdc) {
            return FALSE;
        }
    } else if !matches!(
        gdi::dc_present_target(hdc),
        Some(gdi::DcPresentTarget::MemoryBitmap { .. })
    ) {
        set_error(INVALID_HANDLE);
        return FALSE;
    }
    let Some(exposed) =
        scroll_dc(hdc, dx, dy, args.scroll, args.clip, false).and_then(|plan| plan.execute(hdc, 0))
    else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let mut bounds = paint::bounds(&exposed);
    if !update.is_null() && !exposed.rects.is_empty() {
        let Some(logical) = transform_area(hdc, bounds, true) else {
            return FALSE;
        };
        bounds = logical;
    }
    args.write(exposed, bounds) as BOOL
}

struct Caret {
    owner: usize,
    hidden: bool,
    next: Option<(i32, i32)>,
}

impl Caret {
    unsafe fn suspend(hwnd: usize, r: RECT, dx: i32, dy: i32, children: bool) -> Option<Self> {
        let (owner, mut rect, _) = controls::caret_info(crate::teb::thread_id())?;
        let next = if owner == hwnd {
            Some((rect.left.saturating_add(dx), rect.top.saturating_add(dy)))
        } else if children && is_child_of(owner, hwnd) {
            MapWindowPoints(
                owner as HWND,
                hwnd as HWND,
                std::ptr::addr_of_mut!(rect).cast::<POINT>(),
                2,
            );
            None
        } else {
            return None;
        };
        let dest = RECT::new(
            r.left.saturating_add(dx),
            r.top.saturating_add(dy),
            r.right.saturating_add(dx),
            r.bottom.saturating_add(dy),
        );
        let hidden = r.intersect(&rect).is_some() || dest.intersect(&rect).is_some();
        if hidden {
            controls::paint_caret(owner, true);
        }
        Some(Self {
            owner,
            hidden,
            next,
        })
    }

    unsafe fn moved(mut self) {
        if let Some((x, y)) = self.next.take() {
            if controls::caret_info(crate::teb::thread_id())
                .is_some_and(|(h, _, _)| h == self.owner)
            {
                controls::SetCaretPos(x, y);
            }
        }
    }
}

impl Drop for Caret {
    fn drop(&mut self) {
        if self.hidden {
            controls::paint_caret(self.owner, false);
        }
    }
}

fn invalidate(w: &Window, region: &RegionData, erase: bool, children: bool) -> bool {
    if w.data().exstyle & EX_LAYOUTRTL == 0 {
        return paint::invalidate_region(w, region, erase, children);
    }
    let mut physical = region.clone();
    paint::mirror_for_window(w, &mut physical, false)
        && paint::invalidate_region(w, &physical, erase, children)
}

unsafe fn scroll_window(w: &Window, dx: i32, dy: i32, args: &Args, flags: u32) -> Option<i32> {
    let hwnd = w.hwnd as HWND;
    let children = flags & SW_SCROLLCHILDREN != 0;
    let erase = flags & (SW_ERASE | SW_INVALIDATE) == SW_ERASE | SW_INVALIDATE;
    let (width, height) = if IsWindowVisible(hwnd) != FALSE {
        client_size(w.hwnd)?
    } else {
        (0, 0)
    };
    let client = RECT::new(0, 0, width, height);
    let scroll = args
        .scroll
        .map_or(client, |r| client.intersect(&r).unwrap_or_default());
    let clip = args
        .clip
        .map_or(client, |r| client.intersect(&r).unwrap_or_default());
    let mut old = RegionData::empty();
    let mut exposed = RegionData::empty();
    let mut pending = RegionData::empty();
    let mut caret = None;
    if clip.right > clip.left && clip.bottom > clip.top && (dx != 0 || dy != 0) {
        caret = Caret::suspend(w.hwnd, scroll, dx, dy, children);
        let hdc = drawing::dc(w, true);
        if hdc == 0 {
            return None;
        }
        // ScrollWindowEx normally uses a fresh DC, while ScrollWindow can
        // honor the current logical mapping of a persistent DC.
        let saved = if flags & SW_NODCCACHE == 0 {
            let level = gdi::SaveDC(hdc);
            if level == 0 {
                return None;
            }
            if !device_coordinates(hdc) || gdi::SelectClipRgn(hdc, 0) == 0 {
                gdi::RestoreDC(hdc, level);
                return None;
            }
            Some(level)
        } else {
            None
        };
        let result = if dce::set_window_layout(w, hdc) {
            scroll_dc(hdc, dx, dy, Some(scroll), Some(clip), children)
        } else {
            None
        };
        if let Some(level) = saved {
            if gdi::RestoreDC(hdc, level) == FALSE {
                return None;
            }
        }
        let duration = if flags & SW_SMOOTHSCROLL != 0 {
            flags >> 16
        } else {
            0
        };
        exposed = result?.execute(hdc, duration)?;
        old = paint::pending_region(w);
        if !paint::mirror_for_window(w, &mut exposed, false)
            || !paint::mirror_for_window(w, &mut old, false)
        {
            return None;
        }
        if !old.rects.is_empty() {
            let limit = region(clip);
            pending = shifted(&old, dx, dy, &limit)?;
            if !invalidate(w, &pending, erase, false) {
                return None;
            }
            if dx.unsigned_abs() > scroll.width().unsigned_abs()
                || dy.unsigned_abs() > scroll.height().unsigned_abs()
            {
                exposed = RegionData::union(&exposed, &shifted(&region(scroll), dx, dy, &limit)?)?;
            }
        }
    }
    if children && (dx != 0 || dy != 0) {
        for h in children_of(w.hwnd) {
            let Some(child) = get(h) else { continue };
            let r = child.data().rect;
            if args.scroll.is_none_or(|s| r.intersect(&s).is_some()) {
                SetWindowPos(
                    h as HWND,
                    null_mut(),
                    r.left.saturating_add(dx),
                    r.top.saturating_add(dy),
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_DEFERERASE,
                );
            }
        }
    }
    if !exists(w.hwnd) {
        return None;
    }
    if flags & (SW_ERASE | SW_INVALIDATE) != 0 && !invalidate(w, &exposed, erase, children) {
        return None;
    }
    if let Some(caret) = caret {
        caret.moved();
    }
    // Wine's return code describes the update region before scrolling. The
    // output rectangle describes the exposed pixels, while the HRGN also
    // includes the original and translated dirty pixels.
    let bounds = paint::bounds(&exposed);
    let combined = if args.hrgn != 0 {
        RegionData::union(&exposed, &RegionData::union(&old, &pending)?)?
    } else {
        exposed
    };
    args.write(combined, bounds).then_some(old.complexity())
}

pub unsafe extern "win64" fn ScrollWindowEx(
    hwnd: HWND,
    dx: i32,
    dy: i32,
    scroll: *const RECT,
    clip: *const RECT,
    hrgn: usize,
    update: *mut RECT,
    flags: u32,
) -> i32 {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let Some(args) = Args::read(scroll, clip, hrgn, update) else {
        return 0;
    };
    if flags & SW_SMOOTHSCROLL != 0
        && flags >> 16 != 0
        && (crate::macos::is_main_thread() || w.tid != crate::teb::thread_id())
    {
        log::warn!("ScrollWindowEx requires the guest window owner for timed scrolling");
        set_error(e::NOT_SUPPORTED);
        return 0;
    }
    scroll_window(&w, dx, dy, &args, flags).unwrap_or_else(|| {
        set_error(if exists(w.hwnd) {
            NOT_ENOUGH_MEMORY
        } else {
            e::INVALID_WINDOW_HANDLE
        });
        0
    })
}

pub unsafe extern "win64" fn ScrollWindow(
    hwnd: HWND,
    dx: i32,
    dy: i32,
    scroll: *const RECT,
    clip: *const RECT,
) -> BOOL {
    let mut flags = SW_INVALIDATE | SW_ERASE | SW_NODCCACHE;
    if scroll.is_null() {
        flags |= SW_SCROLLCHILDREN;
    }
    ScrollWindowEx(hwnd, dx, dy, scroll, clip, 0, null_mut(), flags)
}
