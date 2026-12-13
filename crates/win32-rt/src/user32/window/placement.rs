//! Window placement in screen and workspace coordinates. Adapted from
//! Wine 12.0-rc2 dlls/win32u/window.c. Copyright 1993, 1994 Alexandre
//! Julliard. LGPL-2.1-or-later.

use super::*;

pub(super) const EMPTY_POSITION: POINT = POINT { x: -1, y: -1 };
pub(super) const WPF_SETMINPOSITION: u32 = 1;
const WPF_RESTORETOMAXIMIZED: u32 = 2;
const _: () = assert!(std::mem::size_of::<WINDOWPLACEMENT>() == 44);

fn uses_workspace(d: &WinData) -> bool {
    is_top_level(d) && d.exstyle & ws::EX_TOOLWINDOW == 0
}

fn offset_point(pt: POINT, x: i32, y: i32) -> POINT {
    if pt == EMPTY_POSITION {
        return pt;
    }
    POINT {
        x: pt.x.saturating_add(x),
        y: pt.y.saturating_add(y),
    }
}

fn offset_rect(r: RECT, x: i32, y: i32) -> RECT {
    RECT::new(
        r.left.saturating_add(x),
        r.top.saturating_add(y),
        r.right.saturating_add(x),
        r.bottom.saturating_add(y),
    )
}

pub(super) fn snapshot(w: &Window, workspace: bool) -> WINDOWPLACEMENT {
    let (mut placement, relative, maximized) = {
        let d = w.data();
        let show = if d.minimized {
            SW_SHOWMINIMIZED
        } else if d.maximized {
            SW_MAXIMIZE
        } else {
            SW_SHOWNORMAL
        };
        let pos = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            flags: if d.restore_maximized {
                WPF_RESTORETOMAXIMIZED
            } else {
                0
            },
            show_cmd: show as u32,
            min_pos: if d.minimized {
                POINT {
                    x: d.rect.left,
                    y: d.rect.top,
                }
            } else {
                d.min_pos
            },
            max_pos: EMPTY_POSITION,
            normal: if d.minimized || d.maximized || d.arranged.is_some() {
                d.normal
            } else {
                d.rect
            },
        };
        (
            pos,
            workspace && uses_workspace(&d),
            (d.maximized && is_top_level(&d)).then_some(d.rect),
        )
    };
    if let Some(rect) = maximized {
        let work = monitor::work_area_for_window(w.hwnd);
        // The default maximized frame covers the work area. Wine omits
        // that implicit position, retaining only a custom placement.
        if rect.left > work.left
            || rect.top > work.top
            || rect.right < work.right
            || rect.bottom < work.bottom
        {
            placement.max_pos = POINT {
                x: rect.left,
                y: rect.top,
            };
        }
    }
    if relative {
        let work = monitor::work_area_for_window(w.hwnd);
        let (x, y) = (work.left.saturating_neg(), work.top.saturating_neg());
        placement.normal = offset_rect(placement.normal, x, y);
        placement.min_pos = offset_point(placement.min_pos, x, y);
        placement.max_pos = offset_point(placement.max_pos, x, y);
    }
    placement
}

pub(super) unsafe fn maximize_bounds(w: &Window) -> Option<RECT> {
    let (style, exstyle, parent) = {
        let d = w.data();
        (d.style, d.exstyle, d.parent)
    };
    let work = if style & ws::CHILD != 0 && exstyle & EX_MDICHILD != 0 {
        let (width, height) = client_size(parent)?;
        RECT::new(0, 0, width, height)
    } else {
        monitor::work_area_for_window(w.hwnd)
    };
    let scale = monitor::scale_for_window(w.hwnd);
    let rect = window_from_client_for_scale(&work, style, exstyle, scale);
    let mut info = default_minmax(style, exstyle);
    info.max_size = POINT {
        x: rect.width(),
        y: rect.height(),
    };
    info.max_position = POINT {
        x: rect.left,
        y: rect.top,
    };
    send_message(
        w.hwnd,
        wm::GETMINMAXINFO,
        0,
        std::ptr::addr_of_mut!(info) as LPARAM,
    );
    if !exists(w.hwnd) {
        return None;
    }
    if let Some(locked) = single_surface_top_level_rect(style) {
        return Some(locked);
    }
    let POINT { x, y } = info.max_position;
    let size = info.max_size;
    if size.x <= 0
        || size.y <= 0
        || x.checked_add(size.x).is_none()
        || y.checked_add(size.y).is_none()
    {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    Some(RECT::new(x, y, x + size.x, y + size.y))
}

// A position is moved back on screen only when the entire rectangle is
// outside. Never clip the visible part of a partially off-screen window.
fn ensure_visible(mut rect: RECT, work: RECT) -> RECT {
    let (width, height) = (rect.width(), rect.height());
    if rect.right <= work.left {
        rect.left = work.left;
        rect.right = work.left.saturating_add(width);
    } else if rect.left >= work.right {
        rect.right = work.right;
        rect.left = work.right.saturating_sub(width);
    }
    if rect.bottom <= work.top {
        rect.top = work.top;
        rect.bottom = work.top.saturating_add(height);
    } else if rect.top >= work.bottom {
        rect.bottom = work.bottom;
        rect.top = work.bottom.saturating_sub(height);
    }
    rect
}

unsafe fn work_area_for_rect(r: RECT) -> RECT {
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    let h = monitor::MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
    let mut info = [0u8; 40]; // MONITORINFO
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if h != 0 && monitor::GetMonitorInfoW(h, info.as_mut_ptr()) != FALSE {
        info.as_ptr().add(20).cast::<RECT>().read_unaligned()
    } else {
        monitor::primary_work_area()
    }
}

pub(super) unsafe fn set(
    w: &Arc<Window>,
    cmd: u32,
    mut normal: Option<RECT>,
    mut minimum: Option<POINT>,
    mut maximum: Option<POINT>,
    placement_flags: u32,
    workspace: bool,
) -> BOOL {
    if let Some(r) = normal {
        if r.right.checked_sub(r.left).is_none_or(|v| v < 0)
            || r.bottom.checked_sub(r.top).is_none_or(|v| v < 0)
        {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    let hwnd = w.hwnd;
    if w.tid != crate::teb::thread_id() {
        let Some(queue) = message::queue_of(w.tid) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        // Never capture guest pointers or retain a window lock across the
        // hand-off to its owner.
        queue.call(move || {
            if let Some(window) = get(hwnd) {
                set(
                    &window,
                    cmd,
                    normal,
                    minimum,
                    maximum,
                    placement_flags,
                    workspace,
                );
            }
        });
        return TRUE;
    }
    let (style, relative, top_level) = {
        let d = w.data();
        (d.style, workspace && uses_workspace(&d), is_top_level(&d))
    };
    if top_level {
        let work = monitor::work_area_for_window(hwnd);
        if relative {
            normal = normal.map(|r| offset_rect(r, work.left, work.top));
            minimum = minimum.map(|pt| offset_point(pt, work.left, work.top));
            maximum = maximum.map(|pt| offset_point(pt, work.left, work.top));
        }
        normal = normal.map(|r| {
            single_surface_top_level_rect(style)
                .unwrap_or_else(|| ensure_visible(r, work_area_for_rect(r)))
        });
        if let Some(p) = minimum.filter(|&p| p != EMPTY_POSITION) {
            let rect = RECT::new(p.x, p.y, p.x.saturating_add(1), p.y.saturating_add(1));
            let r = ensure_visible(rect, work_area_for_rect(rect));
            minimum = Some(POINT {
                x: r.left,
                y: r.top,
            });
        }
    }
    let (minimized, maximized) = {
        let mut d = w.data();
        if let Some(rect) = normal {
            d.arranged = None;
            d.normal = rect;
        }
        if let Some(pt) = minimum {
            d.min_pos = pt;
        }
        (d.minimized, d.maximized)
    };
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if minimized {
        if let Some(p) = minimum.filter(|&p| p != EMPTY_POSITION) {
            set_window_pos_impl(w, 0, p.x, p.y, 0, 0, flags | SWP_NOSIZE, true);
        }
    } else if !maximized {
        if let Some(r) = normal {
            set_window_pos_impl(w, 0, r.left, r.top, r.width(), r.height(), flags, true);
        }
    }
    if !exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    show_window_impl(w, cmd as i32, true);
    if !exists(hwnd) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let is_maximized = {
        let mut d = w.data();
        if d.minimized && placement_flags & WPF_RESTORETOMAXIMIZED != 0 {
            d.restore_maximized = true;
        }
        d.maximized
    };
    if is_maximized && single_surface_top_level_rect(style).is_none() {
        if let Some(p) = maximum.filter(|&p| p != EMPTY_POSITION) {
            set_window_pos_impl(w, 0, p.x, p.y, 0, 0, flags | SWP_NOSIZE, true);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetInternalWindowPos(
    hwnd: HWND,
    rect: *mut RECT,
    pt: *mut POINT,
) -> u32 {
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    if (!rect.is_null() && !guest_buffer(rect, 1, true))
        || (!pt.is_null() && !guest_buffer(pt, 1, true))
    {
        return 0;
    }
    let placement = snapshot(&w, false);
    if !rect.is_null() {
        rect.write_unaligned(placement.normal);
    }
    if !pt.is_null() {
        pt.write_unaligned(placement.min_pos);
    }
    placement.show_cmd
}

pub unsafe extern "win64" fn SetInternalWindowPos(
    hwnd: HWND,
    cmd: u32,
    rect: *const RECT,
    pt: *const POINT,
) {
    let Some(w) = require(hwnd as usize) else {
        return;
    };
    if (!rect.is_null() && !guest_buffer(rect, 1, false))
        || (!pt.is_null() && !guest_buffer(pt, 1, false))
    {
        return;
    }
    let normal = (!rect.is_null()).then(|| rect.read_unaligned());
    let minimum = (!pt.is_null()).then(|| pt.read_unaligned());
    set(&w, cmd, normal, minimum, None, 0, false);
}
