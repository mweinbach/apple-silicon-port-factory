//! Window DC and WM_PRINT handling, adapted from Wine 12.0-rc2
//! dlls/win32u/{dce,defwnd}.c. Copyright 1993-1996, 2001, 2004, 2005, 2008
//! Alexandre Julliard, 1995-1997, 1999 Alex Korobka and 2022 Jacek Caban
//! for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32 as gdi;

const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_BUSY: u32 = 170;
const PW_CLIENTONLY: u32 = 1;
const PW_RENDERFULLCONTENT: u32 = 2;
const PRF_CHECKVISIBLE: LPARAM = 1;
const PRF_NONCLIENT: LPARAM = 2;
const PRF_CLIENT: LPARAM = 4;
const PRF_ERASEBKGND: LPARAM = 8;
const PRF_CHILDREN: LPARAM = 16;
const WM_PRINT: u32 = 0x0317;
const WM_PRINTCLIENT: u32 = 0x0318;
const SRCCOPY: u32 = 0x00cc_0020;
const BLACKNESS: u32 = 0x0000_0042;

#[derive(Default)]
struct DrawingLock {
    root: usize,
    // Include DCs already checked out, as well as any acquired by descendants
    // created while the lock is held. A release cannot change the app clip.
    dcs: std::collections::HashMap<usize, usize>,
}

fn drawing_lock() -> &'static Mutex<DrawingLock> {
    static LOCK: OnceLock<Mutex<DrawingLock>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(DrawingLock::default()))
}

impl DrawingLock {
    fn cover(&mut self, hwnd: usize, dc: usize) -> bool {
        if self.dcs.get(&hwnd) == Some(&dc) {
            return true;
        }
        if !gdi::set_drawing_locked(dc, true) {
            return false;
        }
        self.dcs.insert(hwnd, dc);
        true
    }

    fn release(&mut self) -> usize {
        for (hwnd, dc) in self.dcs.drain() {
            if gdi::dc_window_handle(dc) == hwnd {
                gdi::set_drawing_locked(dc, false);
            }
        }
        std::mem::take(&mut self.root)
    }
}

pub(super) fn forget(hwnd: usize) {
    let mut lock = drawing_lock().lock().unwrap();
    if lock.root == hwnd {
        lock.release();
    } else {
        lock.dcs.remove(&hwnd);
    }
}

pub unsafe extern "win64" fn LockWindowUpdate(hwnd: HWND) -> BOOL {
    if hwnd.is_null() {
        let old = drawing_lock().lock().unwrap().release();
        // No guest calls under the drawing lock. Repaint newly exposed pixels
        // even if BeginPaint consumed the update while drawing was suppressed.
        if let Some(w) = get(old) {
            paint::invalidate(&w);
        }
        return TRUE;
    }
    let Some(root) = require(hwnd as usize) else {
        return FALSE;
    };
    let mut lock = drawing_lock().lock().unwrap();
    if lock.root != 0 {
        set_error(ERROR_BUSY);
        return FALSE;
    }
    if !exists(root.hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    lock.root = root.hwnd;
    let mut pending = vec![root.hwnd];
    while let Some(h) = pending.pop() {
        if lock.dcs.contains_key(&h) || !exists(h) {
            continue;
        }
        if !lock.cover(h, gdi::window_dc(h)) {
            lock.release();
            set_error(INVALID_HANDLE);
            return FALSE;
        }
        pending.extend(children_of(h));
    }
    TRUE
}

/// Window DCs without a native presentation surface can paint to an owned
/// offscreen GDI bitmap. Native swapchains do not incur a bitmap allocation
/// merely for obtaining an HDC. A paint or scroll explicitly opts into GDI.
/// Never hold the window data guard when accessing the GDI object table.
pub(super) fn dc(w: &Window, painting: bool) -> usize {
    let (native, width, height) = {
        let d = w.data();
        (d.native, d.client.width(), d.client.height())
    };
    let dc = gdi::window_dc(w.hwnd);
    if (!native || painting)
        && width > 0
        && height > 0
        && !gdi::ensure_window_bitmap(dc, width, height)
    {
        set_error(NOT_ENOUGH_MEMORY);
        return 0;
    }
    let mut lock = drawing_lock().lock().unwrap();
    if !exists(w.hwnd) {
        drop(lock);
        gdi::forget_window_dc(w.hwnd);
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    if lock.root != 0
        && (lock.root == w.hwnd || is_child_of(w.hwnd, lock.root))
        && !lock.cover(w.hwnd, dc)
    {
        set_error(INVALID_HANDLE);
        return 0;
    }
    dc
}

pub(super) fn outer_dc(w: &Window) -> usize {
    let (outer, client) = {
        let d = w.data();
        // Virtual minimized windows have an icon rectangle but no public
        // client area. The icon occupies a full-surface view while the
        // ordinary client HDC remains empty-clipped.
        (
            d.rect,
            if d.minimized && !d.native {
                d.rect
            } else {
                d.client
            },
        )
    };
    let hdc = dc(w, true);
    if hdc == 0 {
        return 0;
    }
    if outer == client && (outer.width() == 0 || outer.height() == 0) {
        return hdc;
    }
    let local = gdi::GdiRect {
        left: client.left.saturating_sub(outer.left),
        top: client.top.saturating_sub(outer.top),
        right: client.right.saturating_sub(outer.left),
        bottom: client.bottom.saturating_sub(outer.top),
    };
    if local.left < 0
        || local.top < 0
        || local.right <= local.left
        || local.bottom <= local.top
        || local.right > outer.width()
        || local.bottom > outer.height()
    {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let result = gdi::window_outer_dc(w.hwnd, outer.width(), outer.height(), local);
    if result == 0 {
        set_error(NOT_ENOUGH_MEMORY);
    } else if w.outer_dc.swap(result, Ordering::AcqRel) != result && outer != client {
        // Initialize border pixels once. Subsequent GetWindowDC calls must
        // preserve custom nonclient painting until an actual repaint.
        let saved = crate::teb::last_error();
        unsafe { print_frame(w, result) };
        set_error(saved);
    }
    result
}

pub(super) fn ensure_target(w: &Window, hdc: usize) -> bool {
    if gdi::is_outer_dc(hdc) {
        outer_dc(w) == hdc
    } else {
        dc(w, true) == hdc
    }
}

pub(super) fn get_dc(hwnd: HWND, outer: bool) -> usize {
    if !desktop_handle_allowed(hwnd as usize) { return 0; }
    if hwnd.is_null() || hwnd as usize == DESKTOP_HWND {
        return gdi::window_dc(hwnd as usize);
    }
    require(hwnd as usize).map_or(0, |w| if outer { outer_dc(&w) } else { dc(&w, false) })
}

unsafe fn with_child_dc(hdc: usize, rect: RECT, draw: impl FnOnce() -> bool) -> bool {
    let level = gdi::SaveDC(hdc);
    if level == 0 {
        return false;
    }
    let ok = gdi::IntersectClipRect(hdc, rect.left, rect.top, rect.right, rect.bottom) != 0
        && gdi::OffsetViewportOrgEx(hdc, rect.left, rect.top, std::ptr::null_mut()) != FALSE
        && draw();
    gdi::RestoreDC(hdc, level) != FALSE && ok
}

// ExtSelectClipRgn consumes device coordinates, whereas the destination
// viewport is relative to the child currently being rendered. Keep the
// fast translation path for ordinary viewports and use GDI's region
// transformer for scaled, reflected and rotated destinations.
unsafe fn intersect_shape(w: &Window, dest: usize, client_only: bool) -> bool {
    let mut region = {
        let d = w.data();
        let Some(shape) = &d.shape else { return true };
        if client_only {
            let Some(visible) = paint::client_region(&d) else {
                return false;
            };
            visible
        } else {
            shape.clone()
        }
    };
    let mut transform = std::mem::MaybeUninit::<gdi::XFORM>::uninit();
    if gdi::GetTransform(dest, 0x204, transform.as_mut_ptr()) == FALSE {
        return false;
    }
    let xf = transform.assume_init();
    let clip = if [xf.eM11, xf.eM12, xf.eM21, xf.eM22] == [1.0, 0.0, 0.0, 1.0]
        && xf.eDx.fract() == 0.0
        && xf.eDy.fract() == 0.0
    {
        if paint::translate(&mut region, xf.eDx as i32, xf.eDy as i32).is_none() {
            return false;
        }
        gdi::alloc_region(region)
    } else {
        let handle = gdi::alloc_region(region);
        let size = gdi::GetRegionData(handle, 0, std::ptr::null_mut());
        let mut bytes = vec![0; size as usize];
        let copied = size != 0 && gdi::GetRegionData(handle, size, bytes.as_mut_ptr()) == size;
        gdi::DeleteObject(handle);
        if !copied {
            return false;
        }
        gdi::ExtCreateRegion(&xf, size, bytes.as_ptr())
    };
    if clip == 0 {
        return false;
    }
    let ok = gdi::ExtSelectClipRgn(dest, clip, 1) != 0; // RGN_AND
    gdi::DeleteObject(clip);
    ok
}

// Render the guest's non-client area, including WTNCA caption options.
// This has no dependency on the visibility of the native host title bar.
unsafe fn print_frame(w: &Window, hdc: usize) -> bool {
    let Some(ScreenRects {
        outer,
        client,
        style,
        exstyle,
    }) = screen_rects(w.hwnd)
    else {
        return false;
    };
    let relative = |r: RECT| {
        RECT::new(
            r.left.saturating_sub(outer.left),
            r.top.saturating_sub(outer.top),
            r.right.saturating_sub(outer.left),
            r.bottom.saturating_sub(outer.top),
        )
    };
    let level = gdi::SaveDC(hdc);
    if level == 0 {
        return false;
    }
    let c = relative(client);
    let mut ok = intersect_shape(w, hdc, false)
        && gdi::ExcludeClipRect(hdc, c.left, c.top, c.right, c.bottom) != 0
        && misc::FillRect(hdc, &relative(outer), misc::GetSysColorBrush(15)) != 0;
    if let Some(caption) = hit::caption_bounds(outer, client, style, exstyle) {
        let active = w.data().nc_activated;
        let mut options = 0x1008 | active as u32; // DC_BUTTONS | DC_TEXT | DC_ACTIVE
        if exstyle & ws::EX_TOOLWINDOW != 0 {
            options |= 2; // DC_SMALLCAP
        } else if style & ws::SYSMENU != 0 {
            options |= 4; // DC_ICON, including the stock application fallback
        }
        ok &= misc::DrawCaption(w.hwnd as HWND, hdc, &relative(caption), options) != FALSE;
    }
    ok &= controls::draw_window_scrollbars(w.hwnd, hdc, outer);
    gdi::RestoreDC(hdc, level) != FALSE && ok
}

pub(in crate::user32) unsafe fn default_nc_paint(hwnd: usize, clip: usize) {
    let Some(w) = get(hwnd) else { return };
    let ready = {
        let d = w.data();
        d.visible && !d.destroying && d.rect != d.client
    };
    if !ready || w.outer_dc.load(Ordering::Acquire) == 0 {
        return;
    }
    let saved = crate::teb::last_error();
    paint_outer_frame(&w, clip);
    set_error(saved);
}

// The client paint clip is empty when IsIconic is true. Use the virtual
// icon rectangle instead, preserving the caller's outer DC and clipping.
pub(in crate::user32) unsafe fn paint_minimized(hwnd: usize) {
    let Some(w) = get(hwnd) else { return };
    let rect = {
        let d = w.data();
        if !d.minimized || d.native || !d.visible || d.destroying {
            return;
        }
        d.rect
    };
    let icon = w.class.icon.load(Ordering::Relaxed);
    if icon == 0 {
        return;
    }
    let dc = outer_dc(&w);
    if dc == 0 {
        return;
    }
    let x = (rect.width() - misc::GetSystemMetrics(11)) / 2;
    let y = (rect.height() - misc::GetSystemMetrics(12)) / 2;
    in_device_coordinates(dc, 0, || {
        intersect_shape(&w, dc, false) && gdi::DrawIcon(dc, x, y, icon) != FALSE
    });
}

unsafe fn paint_outer_frame(w: &Window, clip: usize) {
    let hdc = outer_dc(w);
    if hdc == 0 {
        return;
    }
    // WM_NCPAINT passes a screen-space region or the whole-frame sentinel.
    // Copy the region, leaving the caller's handle and coordinates intact.
    let region = if clip <= 1 {
        0
    } else {
        let Some(mut r) = gdi::snapshot_region(clip) else {
            return;
        };
        let Some(outer) = window_rect_screen(w.hwnd) else {
            return;
        };
        let (Some(x), Some(y)) = (outer.left.checked_neg(), outer.top.checked_neg()) else {
            return;
        };
        if paint::translate(&mut r, x, y).is_none() {
            return;
        }
        let h = gdi::alloc_region(r);
        if h == 0 {
            return;
        }
        h
    };
    in_device_coordinates(hdc, region, || print_frame(w, hdc));
    if region != 0 {
        gdi::DeleteObject(region);
    }
}

// A checked-out HDC may carry an application transform. System painting
// and animation use physical device coordinates, including under RTL.
pub(super) unsafe fn in_device_coordinates(
    hdc: usize,
    region: usize,
    draw: impl FnOnce() -> bool,
) -> bool {
    let level = gdi::SaveDC(hdc);
    if level == 0 {
        return false;
    }
    let ok = gdi::SetLayout(hdc, 0) != u32::MAX
        && gdi::ModifyWorldTransform(hdc, std::ptr::null(), 1) != FALSE
        && gdi::SetMapMode(hdc, 1) != 0
        && gdi::SetWindowOrgEx(hdc, 0, 0, std::ptr::null_mut()) != FALSE
        && gdi::SetViewportOrgEx(hdc, 0, 0, std::ptr::null_mut()) != FALSE
        && gdi::SelectClipRgn(hdc, region) != 0
        && draw();
    gdi::RestoreDC(hdc, level) != FALSE && ok
}

unsafe fn print_client(hwnd: usize, hdc: usize, flags: LPARAM) {
    if flags & PRF_ERASEBKGND != 0 {
        send_message(hwnd, wm::ERASEBKGND, hdc, 0);
    }
    if flags & PRF_CLIENT != 0 && exists(hwnd) {
        send_message(hwnd, WM_PRINTCLIENT, hdc, flags);
        if flags & PRF_CHILDREN != 0 {
            for h in children_of(hwnd).into_iter().rev() {
                let Some(w) = get(h) else { continue };
                let (visible, rect) = {
                    let d = w.data();
                    (d.visible, d.rect)
                };
                if visible {
                    let Some((rect, _)) = physical_child_rects(hwnd, rect, rect) else {
                        continue;
                    };
                    with_child_dc(hdc, rect, || {
                        if !intersect_shape(&w, hdc, false) {
                            return false;
                        }
                        send_message(
                            h,
                            WM_PRINT,
                            hdc,
                            PRF_NONCLIENT | PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN,
                        );
                        true
                    });
                }
            }
        }
    }
}

/// WM_PRINT is sent directly by callers as well as by other windows' default
/// procedures. PrintWindow uses the separate redraw-and-copy path below.
pub(crate) unsafe fn default_print(hwnd: usize, hdc: usize, flags: LPARAM) -> LRESULT {
    if flags & PRF_CHECKVISIBLE != 0 && IsWindowVisible(hwnd as HWND) == FALSE {
        return 0;
    }
    let Some(w) = get(hwnd) else {
        return 0;
    };
    let (rect, client) = {
        let d = w.data();
        (d.rect, d.client)
    };
    let nc = flags & PRF_NONCLIENT != 0;
    if nc && rect != client && !print_frame(&w, hdc) {
        return 0;
    }
    if flags & (PRF_ERASEBKGND | PRF_CLIENT) == 0 {
        return 1;
    }
    let x = if nc {
        client.left.saturating_sub(rect.left)
    } else {
        0
    };
    let y = if nc {
        client.top.saturating_sub(rect.top)
    } else {
        0
    };
    let area = RECT::new(
        x,
        y,
        x.saturating_add(client.width()),
        y.saturating_add(client.height()),
    );
    with_child_dc(hdc, area, || {
        if !intersect_shape(&w, hdc, true) {
            return false;
        }
        print_client(hwnd, hdc, flags);
        true
    }) as LRESULT
}

// Copy only GDI drawing owned by this runtime. In particular, this does not
// read a native macOS display, a Metal swapchain, or another application.
unsafe fn copy_tree(w: &Window, dest: usize, depth: usize) -> bool {
    if depth >= 64 {
        return false;
    }
    let (width, height) = {
        let d = w.data();
        (d.client.width(), d.client.height())
    };
    if width <= 0 || height <= 0 {
        return true;
    }
    if !intersect_shape(w, dest, true) {
        return false;
    }
    let copied = layered::compose(w, dest, width, height).unwrap_or_else(|| {
        let source = dc(w, true);
        source != 0 && gdi::BitBlt(dest, 0, 0, width, height, source, 0, 0, SRCCOPY) != FALSE
    });
    if !copied {
        return false;
    }
    // Bottom to top, so occluded child pixels do not overwrite their siblings.
    for child in children_of(w.hwnd).into_iter().rev() {
        let Some(child) = get(child) else { continue };
        let (visible, rect, client) = {
            let d = child.data();
            (d.visible && !d.minimized, d.rect, d.client)
        };
        let Some((rect, client)) = physical_child_rects(w.hwnd, rect, client) else {
            continue;
        };
        if visible && client != rect && !with_child_dc(dest, rect, || print_frame(&child, dest)) {
            return false;
        }
        if visible && !with_child_dc(dest, client, || copy_tree(&child, dest, depth + 1)) {
            return false;
        }
    }
    crate::misc::dwmapi::compose_client(w, dest)
}

// Microsoft Learn, IsWindowRedirectedForPrint: only PrintWindow redirects
// the window. Direct WM_PRINT messages do not establish a redirection.
pub unsafe extern "win64" fn IsWindowRedirectedForPrint(hwnd: HWND) -> BOOL {
    get(hwnd as usize).is_some_and(|w| w.print_depth.load(Ordering::Acquire) != 0) as BOOL
}

struct Redirect<'a>(&'a Window);

impl Drop for Redirect<'_> {
    fn drop(&mut self) {
        self.0.print_depth.fetch_sub(1, Ordering::AcqRel);
    }
}

pub unsafe extern "win64" fn PrintWindow(hwnd: HWND, hdc: usize, flags: u32) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if flags & !(PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0 {
        set_error(e::INVALID_FLAGS);
        return FALSE;
    }
    if let Some(dest) = get(gdi::dc_window_handle(hdc)) {
        if !ensure_target(&dest, hdc) {
            return FALSE;
        }
    } else if !matches!(
        gdi::dc_present_target(hdc),
        Some(gdi::DcPresentTarget::MemoryBitmap { .. })
    ) {
        set_error(INVALID_HANDLE);
        return FALSE;
    }
    let (rect, client, minimized) = {
        let d = w.data();
        (d.rect, d.client, d.minimized)
    };
    let client_only = flags & PW_CLIENTONLY != 0;
    let area = if client_only { client } else { rect };
    let width = area.width().max(0);
    let height = area.height().max(0);
    if IsWindowVisible(hwnd) == FALSE || minimized {
        return gdi::PatBlt(hdc, 0, 0, width, height, BLACKNESS);
    }
    // Preserve nested redirection through reentrant calls from WM_PAINT.
    if w.print_depth
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |depth| {
            (depth < 64).then(|| depth + 1)
        })
        .is_err()
    {
        set_error(1001); // ERROR_STACK_OVERFLOW
        return FALSE;
    }
    let _redirect = Redirect(&w);
    // RDW_INVALIDATE | RDW_FRAME | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW
    if !layered::has_surface(&w)
        && (dc(&w, true) == 0
            || RedrawWindow(hwnd, std::ptr::null(), 0, 0x0585) == FALSE
            || !exists(w.hwnd))
    {
        return FALSE;
    }
    let x = client.left.saturating_sub(area.left);
    let y = client.top.saturating_sub(area.top);
    let target = RECT::new(
        x,
        y,
        x.saturating_add(client.width()),
        y.saturating_add(client.height()),
    );
    if client_only || client == rect {
        return with_child_dc(hdc, target, || copy_tree(&w, hdc, 0)) as BOOL;
    }
    with_child_dc(hdc, RECT::new(0, 0, width, height), || {
        print_frame(&w, hdc) && with_child_dc(hdc, target, || copy_tree(&w, hdc, 0))
    }) as BOOL
}

fn subtract_windows(
    mut region: gdi::RegionData,
    parent: usize,
    stop: usize,
) -> Option<gdi::RegionData> {
    for h in children_of(parent) {
        if h == stop {
            break;
        }
        let Some(w) = get(h) else { continue };
        let (visible, rect, shape) = {
            let d = w.data();
            (d.visible && !d.minimized, d.rect, d.shape.clone())
        };
        if !visible || rect.right <= rect.left || rect.bottom <= rect.top {
            continue;
        }
        let (rect, _) = physical_child_rects(parent, rect, rect)?;
        let mut occlusion =
            gdi::RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom);
        if let Some(mut shape) = shape {
            paint::translate(&mut shape, rect.left, rect.top)?;
            occlusion = gdi::RegionData::intersect(&occlusion, &shape)?;
        }
        region = gdi::RegionData::subtract(&region, &occlusion)?;
    }
    Some(region)
}

/// Clip the drawable client area to its ancestors and to windows that
/// participate in WS_CLIPSIBLINGS / WS_CLIPCHILDREN. The dirty region
/// itself remains in client coordinates independently of this restriction.
pub(super) fn visible_region(w: &Window, scroll_children: bool) -> Option<gdi::RegionData> {
    const CLIPSIBLINGS: u32 = 0x0400_0000;
    const CLIPCHILDREN: u32 = 0x0200_0000;
    let style = w.data().style;
    dc_region(
        w,
        false,
        !scroll_children && style & CLIPCHILDREN != 0,
        style & CLIPSIBLINGS != 0,
    )
}

pub(super) fn dc_region(
    w: &Window,
    outer: bool,
    clip_children: bool,
    mut clip_siblings: bool,
) -> Option<gdi::RegionData> {
    const CLIPSIBLINGS: u32 = 0x0400_0000;
    let (mut region, mut style, mut rect, mut client, mut parent) = {
        let d = w.data();
        let region = if outer {
            let bounds = gdi::RegionData::from_rect(
                0,
                0,
                d.rect.right.checked_sub(d.rect.left)?,
                d.rect.bottom.checked_sub(d.rect.top)?,
            );
            if let Some(shape) = &d.shape {
                gdi::RegionData::intersect(&bounds, shape)?
            } else {
                bounds
            }
        } else {
            paint::client_region(&d)?
        };
        (
            region,
            d.style,
            d.rect,
            if outer { d.rect } else { d.client },
            d.parent,
        )
    };
    if clip_children && !outer {
        region = subtract_windows(region, w.hwnd, 0)?;
    }
    if w.class.name.eq_ignore_ascii_case("ComboLBox") && controls::floating_combo_list(w.hwnd) {
        let rects = screen_rects(w.hwnd)?;
        let area = if outer { rects.outer } else { rects.client };
        let screen = misc::virtual_screen();
        let bounds = gdi::RegionData::from_rect(
            screen.left.saturating_sub(area.left),
            screen.top.saturating_sub(area.top),
            screen.right.saturating_sub(area.left),
            screen.bottom.saturating_sub(area.top),
        );
        return gdi::RegionData::intersect(&region, &bounds);
    }
    let mut x = 0i32;
    let mut y = 0i32;
    let mut h = w.hwnd;
    for _ in 0..64 {
        if style & ws::CHILD == 0 || parent == 0 || parent == DESKTOP_HWND {
            paint::translate(&mut region, x.checked_neg()?, y.checked_neg()?)?;
            return Some(region);
        }
        let (_, physical) = physical_child_rects(parent, rect, client)?;
        x = x.checked_add(physical.left)?;
        y = y.checked_add(physical.top)?;
        paint::translate(&mut region, physical.left, physical.top)?;
        if clip_siblings {
            region = subtract_windows(region, parent, h)?;
        }
        let next = get(parent)?;
        let d = next.data();
        if !d.visible || d.minimized {
            return Some(gdi::RegionData::empty());
        }
        region = gdi::RegionData::intersect(&region, &paint::client_region(&d)?)?;
        h = parent;
        style = d.style;
        clip_siblings = style & CLIPSIBLINGS != 0;
        rect = d.rect;
        client = d.client;
        parent = d.parent;
    }
    None
}
