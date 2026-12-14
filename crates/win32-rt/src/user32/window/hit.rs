//! Window hit testing and DPI conversion, adapted from Wine 12.0-rc2
//! dlls/user32/{win,sysparams}.c, dlls/win32u/{window,sysparams,defwnd}.c
//! and server/window.c. Copyright 1993, 1994, 1996, 2001 Alexandre Julliard,
//! 1995 Alex Korobka, 2019 Zhiyi Zhang and 2021, 2022 Jacek Caban for CodeWeavers.
//! LGPL-2.1-or-later.

use super::*;

const CWP_SKIPINVISIBLE: u32 = 1;
const CWP_SKIPDISABLED: u32 = 2;
const CWP_SKIPTRANSPARENT: u32 = 4;
const EX_TRANSPARENT: u32 = 0x20;
const EX_LAYERED: u32 = 0x0008_0000;
const HTTRANSPARENT: LRESULT = -1;
pub(super) const HTSYSMENU: LRESULT = 3;
pub(super) const HTMENU: LRESULT = 5;
pub(super) const HTMINBUTTON: LRESULT = 8;
pub(super) const HTMAXBUTTON: LRESULT = 9;
pub(super) const HTLEFT: LRESULT = 10;
const HTRIGHT: LRESULT = 11;
const HTTOP: LRESULT = 12;
const HTTOPLEFT: LRESULT = 13;
const HTTOPRIGHT: LRESULT = 14;
const HTBOTTOM: LRESULT = 15;
const HTBOTTOMLEFT: LRESULT = 16;
pub(super) const HTBOTTOMRIGHT: LRESULT = 17;
const HTBORDER: LRESULT = 18;
pub(super) const HTCLOSE: LRESULT = 20;
pub(super) const HTHELP: LRESULT = 21;
pub(super) const CAPTION_BUTTONS: [(usize, LRESULT); 4] = [
    (5, HTCLOSE),
    (3, HTMAXBUTTON),
    (2, HTMINBUTTON),
    (4, HTHELP),
];

/// TITLEBARINFOEX and hit testing share the same full button targets.
/// DrawCaption insets the glyphs within these rectangles.
#[derive(Default)]
pub(super) struct Caption {
    pub title: RECT,
    pub system: RECT,
    pub buttons: [RECT; 6],
}

pub(super) unsafe fn caption_parts(
    hwnd: usize,
    caption: RECT,
    style: u32,
    exstyle: u32,
) -> Caption {
    let mut result = Caption {
        title: caption,
        ..Caption::default()
    };
    if style & ws::SYSMENU == 0 {
        return result;
    }
    let tool = exstyle & ws::EX_TOOLWINDOW != 0;
    let rtl = crate::misc::dwmapi::caption_rtl(hwnd, exstyle);
    let size = misc::GetSystemMetrics(if tool { 51 } else { 4 });
    let mut available = caption;
    if !tool
        && crate::misc::uxtheme::nonclient_flags(hwnd as HWND) & 4 == 0
        && (exstyle & ws::EX_DLGMODALFRAME == 0
            || default_get_icon(hwnd, 2) != 0
            || get(hwnd).is_some_and(|w| {
                w.class.icon.load(Ordering::Relaxed) != 0
                    || w.class.icon_sm.load(Ordering::Relaxed) != 0
            }))
    {
        result.system = take_edge(&mut available, size.saturating_sub(1), !rtl);
        result.title = available;
    }
    result.buttons[5] = take_edge(&mut available, size, rtl);
    if !tool {
        let button = misc::GetSystemMetrics(30);
        if style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) != 0 {
            result.buttons[3] = take_edge(&mut available, button, rtl);
            result.buttons[2] = take_edge(&mut available, button, rtl);
        } else if exstyle & 0x400 != 0 {
            result.buttons[4] = take_edge(&mut available, button, rtl);
        }
    }
    result
}

fn take_edge(available: &mut RECT, size: i32, left: bool) -> RECT {
    if available.left >= available.right {
        return RECT::default();
    }
    let mut part = *available;
    if left {
        part.right = part.left.saturating_add(size).min(part.right);
        available.left = part.right;
    } else {
        part.left = part.right.saturating_sub(size).max(part.left);
        available.right = part.left;
    }
    part
}

// The title area must agree with the actual guest client inset. A
// captionless native surface or a custom WM_NCCALCSIZE can remove it.
pub(super) fn caption_bounds(outer: RECT, client: RECT, style: u32, exstyle: u32) -> Option<RECT> {
    if style & ws::CAPTION != ws::CAPTION || client.top <= outer.top {
        return None;
    }
    let scale = crate::macos::display::scale_for_rect(&outer);
    let (l, t, r, b) = nc_insets_for_scale(style, exstyle, scale);
    let rect = RECT::new(
        outer.left.saturating_add(l),
        outer.top.saturating_add(b),
        outer.right.saturating_sub(r),
        outer.top.saturating_add(t).min(client.top),
    );
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

unsafe fn frame_hit(inner: RECT, pt: POINT) -> LRESULT {
    let sx = misc::GetSystemMetrics(30); // SM_CXSIZE
    let sy = misc::GetSystemMetrics(31); // SM_CYSIZE
    let left = pt.x < inner.left
        || (pt.x < inner.left.saturating_add(sx) && (pt.y < inner.top || pt.y >= inner.bottom));
    let right = pt.x >= inner.right
        || (pt.x >= inner.right.saturating_sub(sx) && (pt.y < inner.top || pt.y >= inner.bottom));
    let top = pt.y < inner.top
        || (pt.y < inner.top.saturating_add(sy) && (pt.x < inner.left || pt.x >= inner.right));
    let bottom = pt.y >= inner.bottom
        || (pt.y >= inner.bottom.saturating_sub(sy) && (pt.x < inner.left || pt.x >= inner.right));
    match (top, bottom, left, right) {
        (true, _, true, _) => HTTOPLEFT,
        (true, _, _, true) => HTTOPRIGHT,
        (true, _, _, _) => HTTOP,
        (_, true, true, _) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (_, true, _, _) => HTBOTTOM,
        (_, _, true, _) => HTLEFT,
        _ => HTRIGHT,
    }
}

pub(in crate::user32) unsafe fn default_hit_test(hwnd: usize, pt: POINT) -> LRESULT {
    use defproc::{HTCAPTION, HTCLIENT, HTNOWHERE};
    let Some(ScreenRects {
        outer,
        client,
        style,
        exstyle,
    }) = screen_rects(hwnd)
    else {
        return HTNOWHERE;
    };
    if !outer.contains(pt.x, pt.y) {
        return HTNOWHERE;
    }
    if client.contains(pt.x, pt.y) {
        return HTCLIENT;
    }

    let thick = style & ws::THICKFRAME != 0 && style & ws::CAPTION != ws::DLGFRAME;
    let scale = crate::macos::display::scale_for_rect(&outer);
    let (l, _, r, b) = nc_insets_for_scale(style, exstyle, scale);
    let inner = RECT::new(
        outer.left.saturating_add(l),
        outer.top.saturating_add(b),
        outer.right.saturating_sub(r),
        outer.bottom.saturating_sub(b),
    );
    if !inner.contains(pt.x, pt.y) {
        return if thick {
            frame_hit(inner, pt)
        } else {
            HTBORDER
        };
    }
    if let Some(caption) = caption_bounds(outer, client, style, exstyle) {
        if caption.contains(pt.x, pt.y) {
            let parts = caption_parts(hwnd, caption, style, exstyle);
            if parts.system.contains(pt.x, pt.y) {
                return HTSYSMENU;
            }
            for (index, code) in CAPTION_BUTTONS {
                if parts.buttons[index].contains(pt.x, pt.y) {
                    return code;
                }
            }
            return HTCAPTION;
        }
    }
    if style & ws::CHILD == 0
        && pt.y < client.top
        && pt.x >= client.left
        && pt.x < client.right
        && misc::GetMenu(hwnd as HWND) != 0
    {
        return HTMENU;
    }
    // Scrollbars are tested first by controls::scroll_window_message.
    HTNOWHERE
}

// Both Win64 and AAPCS64 pass this integer aggregate in one register.
const _: () = assert!(std::mem::size_of::<POINT>() == 8);

pub unsafe extern "win64" fn ChildWindowFromPoint(parent: HWND, pt: POINT) -> HWND {
    ChildWindowFromPointEx(parent, pt, 0)
}

pub unsafe extern "win64" fn RealChildWindowFromPoint(parent: HWND, pt: POINT) -> HWND {
    ChildWindowFromPointEx(parent, pt, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT)
}

pub unsafe extern "win64" fn ChildWindowFromPointEx(parent: HWND, pt: POINT, flags: u32) -> HWND {
    let desktop = parent as usize == DESKTOP_HWND;
    let bounds = if desktop {
        misc::virtual_screen()
    } else {
        let Some((width, height)) = client_size(parent as usize) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return std::ptr::null_mut();
        };
        RECT::new(0, 0, width, height)
    };
    if !bounds.contains(pt.x, pt.y) {
        return std::ptr::null_mut();
    }
    // Only immediate children participate, even if a grandchild covers pt.
    // The flags test each child's own styles, not the parent's visibility.
    let children = if desktop {
        top_level_windows()
    } else {
        children_of(parent as usize)
    };
    for h in children {
        let Some(w) = get(h) else { continue };
        let d = w.data();
        if d.rect.contains(pt.x, pt.y)
            && (flags & CWP_SKIPINVISIBLE == 0 || d.visible)
            && (flags & CWP_SKIPDISABLED == 0 || d.enabled)
            && (flags & CWP_SKIPTRANSPARENT == 0 || d.exstyle & EX_TRANSPARENT == 0)
        {
            return h as HWND;
        }
    }
    parent
}

fn hit_window(
    hwnd: usize,
    pt: POINT,
    screen: POINT,
    caller: Option<u32>,
    depth: u32,
) -> Option<usize> {
    let w = get(hwnd)?;
    let (client, enabled, minimized, mirrored) = {
        let d = w.data();
        if !d.visible
            || d.message_only
            || (!d.enabled && d.style & ws::CHILD != 0)
            || d.exstyle & (EX_LAYERED | EX_TRANSPARENT) == (EX_LAYERED | EX_TRANSPARENT)
            || !d.rect.contains(pt.x, pt.y)
            || d.shape.as_ref().is_some_and(|shape| {
                !shape.pt_in_region(
                    pt.x.saturating_sub(d.rect.left),
                    pt.y.saturating_sub(d.rect.top),
                )
            })
        {
            return None;
        }
        (
            d.client,
            d.enabled,
            d.minimized,
            d.exstyle & EX_LAYOUTRTL != 0,
        )
    };
    if !layered::accepts_point(&w, pt) {
        return None;
    }
    if enabled && !minimized && depth < 64 && client.contains(pt.x, pt.y) {
        let relative = POINT {
            x: pt.x.saturating_sub(client.left),
            y: pt.y.saturating_sub(client.top),
        };
        for child in children_of(hwnd) {
            let mut local = relative;
            if mirrored {
                let Some(child_window) = get(child) else {
                    continue;
                };
                let rect = child_window.data().rect;
                let shift = child_layout_offset(&w.data(), rect)?;
                local.x = local.x.checked_sub(shift)?;
            }
            if let Some(hit) = hit_window(child, local, screen, caller, depth + 1) {
                return Some(hit);
            }
        }
    }
    // A window procedure can destroy a sibling, parent or itself. No window
    // or table lock may be held during WM_NCHITTEST, and another thread's
    // procedure is never queried synchronously for a hit.
    if !exists(hwnd) {
        return None;
    }
    if enabled && caller == Some(w.tid) {
        let code = send_message(hwnd, wm::NCHITTEST, 0, make_long(screen.x, screen.y));
        if code == HTTRANSPARENT || !exists(hwnd) {
            return None;
        }
    }
    Some(hwnd)
}

// Tracking observes native input on the queue owner. In particular it must
// never invoke the guest's WM_NCHITTEST while processing a timer or move.
pub(super) fn tracking_target(pt: POINT) -> Option<usize> {
    target(pt, None)
}

fn target(pt: POINT, caller: Option<u32>) -> Option<usize> {
    // A dropped ComboLBox remains a WS_CHILD for control ownership, but is
    // positioned in front of the desktop and may extend outside its owner.
    for h in controls::floating_combo_lists() {
        let Some(outer) = window_rect_screen(h) else {
            continue;
        };
        if !outer.contains(pt.x, pt.y) {
            continue;
        }
        let Some(w) = get(h) else { continue };
        let rect = w.data().rect;
        let local = POINT {
            x: pt.x.saturating_sub(outer.left).saturating_add(rect.left),
            y: pt.y.saturating_sub(outer.top).saturating_add(rect.top),
        };
        if let Some(hit) = hit_window(h, local, pt, caller, 0) {
            return Some(hit);
        }
    }
    top_level_windows()
        .into_iter()
        .find_map(|hwnd| hit_window(hwnd, pt, pt, caller, 0))
}

pub(super) fn window_from_point(pt: POINT) -> HWND {
    if !misc::virtual_screen().contains(pt.x, pt.y) {
        return std::ptr::null_mut();
    }
    let caller = (!crate::macos::is_main_thread()).then(crate::teb::thread_id);
    target(pt, caller).unwrap_or(DESKTOP_HWND) as HWND
}

pub unsafe extern "win64" fn WindowFromPhysicalPoint(pt: POINT) -> HWND {
    // The backend stores screen geometry in Win32 backing pixels.
    WindowFromPoint(pt)
}

pub(super) fn mul_div(x: i32, target: u32, source: u32) -> Option<i32> {
    if source == 0 || target == 0 {
        return None;
    }
    let product = i64::from(x) * i64::from(target);
    let half = i64::from(source / 2);
    let rounded = if product < 0 {
        product - half
    } else {
        product + half
    };
    (rounded / i64::from(source)).try_into().ok()
}

fn map_point(pt: POINT, target: u32, source: u32) -> Option<POINT> {
    Some(POINT {
        x: mul_div(pt.x, target, source)?,
        y: mul_div(pt.y, target, source)?,
    })
}

fn convert(
    pt: POINT,
    rect: RECT,
    logical_dpi: u32,
    monitor_dpi: u32,
    bounds_dpi: u32,
    to_physical: bool,
) -> Option<POINT> {
    // Unlike PtInRect this check includes right and bottom. Windows checks a
    // logical input against the caller's view of the window but converts it
    // according to the *window's* DPI awareness.
    let bounds = if to_physical { bounds_dpi } else { monitor_dpi };
    if pt.x < mul_div(rect.left, bounds, logical_dpi)?
        || pt.y < mul_div(rect.top, bounds, logical_dpi)?
        || pt.x > mul_div(rect.right, bounds, logical_dpi)?
        || pt.y > mul_div(rect.bottom, bounds, logical_dpi)?
    {
        return None;
    }
    if to_physical {
        map_point(pt, monitor_dpi, logical_dpi)
    } else {
        map_point(pt, logical_dpi, monitor_dpi)
    }
}

unsafe fn per_monitor_point(hwnd: HWND, out: *mut POINT, to_physical: bool) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some(rect) = window_rect_screen(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if !guest_buffer(out, 1, false) || !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let logical_dpi = GetDpiForWindow(hwnd);
    let monitor_dpi = monitor::dpi_for_window(hwnd as usize);
    let caller_dpi = match misc::thread_dpi_context() & 0xf {
        0 => 96,
        1 => dpi(),
        _ => monitor_dpi,
    };
    let pt = out.read_unaligned();
    let Some(converted) = convert(pt, rect, logical_dpi, monitor_dpi, caller_dpi, to_physical)
    else {
        return FALSE;
    };
    out.write_unaligned(converted);
    TRUE
}

pub unsafe extern "win64" fn LogicalToPhysicalPointForPerMonitorDPI(
    hwnd: HWND,
    pt: *mut POINT,
) -> BOOL {
    per_monitor_point(hwnd, pt, true)
}

pub unsafe extern "win64" fn PhysicalToLogicalPointForPerMonitorDPI(
    hwnd: HWND,
    pt: *mut POINT,
) -> BOOL {
    per_monitor_point(hwnd, pt, false)
}

unsafe fn dpi_point_for_window(hwnd: HWND, out: *mut POINT, to_physical: bool) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let h = hwnd as usize;
    if !desktop_handle_allowed(h) || (h != DESKTOP_HWND && !exists(h)) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if !guest_buffer(out, 1, false) || !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let logical_dpi = GetDpiForWindow(hwnd);
    let monitor_dpi = monitor::dpi_for_window(h);
    let pt = out.read_unaligned();
    let converted = if to_physical {
        map_point(pt, monitor_dpi, logical_dpi)
    } else {
        map_point(pt, logical_dpi, monitor_dpi)
    };
    let Some(converted) = converted else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    out.write_unaligned(converted);
    TRUE
}

// user32.spec #2715 (NONAME), NtUserLogicalToPhysicalDpiPointForWindow.
pub(crate) unsafe extern "win64" fn logical_to_physical_dpi_point_for_window(
    hwnd: HWND,
    pt: *mut POINT,
) -> BOOL {
    dpi_point_for_window(hwnd, pt, true)
}

// user32.spec #2716 (NONAME), NtUserPhysicalToLogicalDpiPointForWindow.
pub(crate) unsafe extern "win64" fn physical_to_logical_dpi_point_for_window(
    hwnd: HWND,
    pt: *mut POINT,
) -> BOOL {
    dpi_point_for_window(hwnd, pt, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_monitor_point_rounds_negative_half_away_from_zero_and_checks_input_space() {
        let r = RECT::new(-101, 0, 400, 100);
        assert_eq!(
            convert(POINT { x: -101, y: 100 }, r, 96, 144, 96, true),
            Some(POINT { x: -152, y: 150 })
        );
        assert_eq!(
            convert(POINT { x: 600, y: 150 }, r, 96, 144, 96, false),
            Some(POINT { x: 400, y: 100 })
        );
        assert_eq!(
            convert(POINT { x: 601, y: 150 }, r, 96, 144, 96, false),
            None
        );
        assert_eq!(
            convert(POINT { x: 401, y: 100 }, r, 96, 144, 96, true),
            None
        );
        assert_eq!(
            convert(POINT { x: 401, y: 100 }, r, 96, 144, 144, true),
            Some(POINT { x: 602, y: 150 })
        );
        assert_eq!(mul_div(i32::MAX, 192, 96), None);
    }

    #[test]
    fn dpi_point_for_window_scales_unaligned_points_and_validates_inputs() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let saved = crate::user32::misc::SetThreadDpiAwarenessContext(-1);
            let h = create_virtual_dialog_hwnd(
                "rt_dpi_point_win",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            crate::user32::misc::SetThreadDpiAwarenessContext(saved);

            let mut raw = [0x5au8; 12];
            let pt = raw.as_mut_ptr().add(1).cast::<POINT>();
            pt.write_unaligned(POINT { x: 100, y: -50 });
            assert_eq!(logical_to_physical_dpi_point_for_window(std::ptr::null_mut(), pt), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(logical_to_physical_dpi_point_for_window(h, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mon_dpi = monitor::dpi_for_window(h as usize);
            assert_eq!(logical_to_physical_dpi_point_for_window(h, pt), TRUE);
            let phys = pt.read_unaligned();
            assert_eq!(phys.x, mul_div(100, mon_dpi, 96).unwrap());
            assert_eq!(phys.y, mul_div(-50, mon_dpi, 96).unwrap());
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));

            assert_eq!(physical_to_logical_dpi_point_for_window(h, pt), TRUE);
            assert_eq!(pt.read_unaligned(), POINT { x: 100, y: -50 });

            assert_eq!(DestroyWindow(h), TRUE);
            assert_eq!(physical_to_logical_dpi_point_for_window(h, pt), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        }
    }
}
