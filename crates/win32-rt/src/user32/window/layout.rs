//! Child and desktop layout adapted from Wine 12.0-rc2 dlls/user32/win.c,
//! dlls/win32u/window.c and dlls/win32u/defwnd.c. Copyright 1993, 1994,
//! 1996 Alexandre Julliard, 1995 Alex Korobka, 2022 Jacek Caban for
//! CodeWeavers. LGPL-2.1-or-later.

use super::*;

const MDITILE_HORIZONTAL: u32 = 1;
const MDITILE_SKIPDISABLED: u32 = 2;
const MDITILE_ZORDER: u32 = 4;

fn children(parent: usize) -> Vec<usize> {
    if parent == DESKTOP_HWND {
        top_level_windows()
    } else {
        children_of(parent)
    }
}

fn layout_style(hwnd: usize, parent: usize, flags: u32) -> Option<(u32, u32)> {
    let w = get(hwnd)?;
    let d = w.data();
    let direct_parent = if is_top_level(&d) {
        DESKTOP_HWND
    } else {
        d.parent
    };
    if d.message_only
        || direct_parent != parent
        || !d.visible
        || d.minimized
        || d.style & ws::CAPTION != ws::CAPTION
        || (flags & MDITILE_SKIPDISABLED != 0 && !d.enabled)
    {
        return None;
    }
    Some((d.style, d.exstyle))
}

unsafe fn layout_input(
    parent: usize,
    flags: u32,
    bounds: *const RECT,
    count: u32,
    list: *const HWND,
) -> Option<(RECT, Vec<usize>)> {
    let Some((width, height)) = client_size(parent) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    };
    let area = if bounds.is_null() {
        RECT::new(0, 0, width, height)
    } else {
        if !guest_buffer(bounds, 1, false) {
            return None;
        }
        bounds.read_unaligned()
    };
    if area.right.checked_sub(area.left).is_none_or(|x| x <= 0)
        || area.bottom.checked_sub(area.top).is_none_or(|y| y <= 0)
    {
        return None;
    }
    // Copy the guest list before messages are sent. A window procedure can
    // replace the list or destroy another window during a layout operation.
    let mut targets = if list.is_null() {
        children(parent)
    } else {
        if !guest_buffer(list, count as usize, false) {
            return None;
        }
        let mut handles = Vec::new();
        if handles.try_reserve_exact(count as usize).is_err() {
            set_error(8); // ERROR_NOT_ENOUGH_MEMORY
            return None;
        }
        for i in 0..count as usize {
            handles.push(list.add(i).read_unaligned() as usize);
        }
        if flags & MDITILE_ZORDER != 0 {
            let rank: HashMap<_, _> = children(parent)
                .into_iter()
                .enumerate()
                .map(|(i, h)| (h, i))
                .collect();
            handles.sort_by_key(|h| rank.get(h).copied().unwrap_or(usize::MAX));
        }
        handles
    };
    targets.retain(|&h| layout_style(h, parent, flags).is_some());
    (!targets.is_empty()).then_some((area, targets))
}

unsafe fn place(
    hwnd: usize,
    parent: usize,
    flags: u32,
    pos: POINT,
    mut width: i32,
    mut height: i32,
) -> bool {
    let Some((style, exstyle)) = layout_style(hwnd, parent, flags) else {
        return false;
    };
    let mut swp = SWP_NOZORDER | SWP_NOACTIVATE;
    if style & ws::THICKFRAME == 0 {
        swp |= SWP_NOSIZE;
    } else {
        let mut limits = default_minmax(style, exstyle);
        send_message(
            hwnd,
            wm::GETMINMAXINFO,
            0,
            &mut limits as *mut MINMAXINFO as LPARAM,
        );
        width = width.min(limits.max_track.x).max(limits.min_track.x);
        height = height.min(limits.max_track.y).max(limits.min_track.y);
    }
    SetWindowPos(
        hwnd as HWND,
        std::ptr::null_mut(),
        pos.x,
        pos.y,
        width,
        height,
        swp,
    ) != FALSE
}

pub unsafe extern "win64" fn CascadeWindows(
    parent: HWND,
    flags: u32,
    bounds: *const RECT,
    count: u32,
    list: *const HWND,
) -> u16 {
    if !desktop_handle_allowed(parent as usize) { return 0; }
    let parent = if parent.is_null() {
        DESKTOP_HWND
    } else {
        parent as usize
    };
    let Some((r, targets)) = layout_input(parent, flags, bounds, count, list) else {
        return 0;
    };
    // Cascade dimensions are based on the right and bottom coordinates,
    // matching the default window size used by Wine's CascadeWindows.
    let width = (i64::from(r.right) * 3 / 4) as i32;
    let height = (i64::from(r.bottom) * 3 / 4) as i32;
    let step = misc::GetSystemMetrics(4) + misc::GetSystemMetrics(8);
    let mut pos = POINT {
        x: r.left,
        y: r.top,
    };
    let mut placed = 0u16;
    for hwnd in targets.into_iter().rev() {
        if !place(hwnd, parent, flags, pos, width, height) {
            continue;
        }
        placed = placed.wrapping_add(1);
        pos.x = pos.x.saturating_add(step);
        pos.y = pos.y.saturating_add(step);
        if pos.x.saturating_add(width) > r.right {
            pos.x = r.left;
        }
        if pos.y.saturating_add(height) > r.bottom {
            pos.y = r.top;
        }
    }
    placed
}

pub unsafe extern "win64" fn CascadeChildWindows(parent: HWND, flags: u32) -> u16 {
    CascadeWindows(parent, flags, std::ptr::null(), 0, std::ptr::null())
}

pub unsafe extern "win64" fn TileWindows(
    parent: HWND,
    flags: u32,
    bounds: *const RECT,
    count: u32,
    list: *const HWND,
) -> u16 {
    if !desktop_handle_allowed(parent as usize) { return 0; }
    let parent = if parent.is_null() {
        DESKTOP_HWND
    } else {
        parent as usize
    };
    let Some((r, targets)) = layout_input(parent, flags, bounds, count, list) else {
        return 0;
    };
    let n = targets.len();
    let root = n.isqrt();
    let columns = if flags & MDITILE_HORIZONTAL != 0 {
        root
    } else {
        n / root
    };
    let rows = n / columns;
    let short_columns = columns - n % columns;
    let width = r.width() / columns as i32;
    let mut placed = 0u16;
    let mut targets = targets.into_iter();
    for column in 0..columns {
        let this_rows = rows + usize::from(column >= short_columns);
        let height = r.height() / this_rows as i32;
        for row in 0..this_rows {
            let Some(hwnd) = targets.next() else {
                return placed;
            };
            let pos = POINT {
                x: r.left + column as i32 * width,
                y: r.top + row as i32 * height,
            };
            if place(hwnd, parent, flags, pos, width, height) {
                placed = placed.wrapping_add(1);
            }
        }
    }
    placed
}

pub unsafe extern "win64" fn TileChildWindows(parent: HWND, flags: u32) -> u16 {
    TileWindows(parent, flags, std::ptr::null(), 0, std::ptr::null())
}

fn minimized_position(area: RECT, size: POINT, gap: POINT, arrange: i32, index: u32) -> POINT {
    const ARW_STARTRIGHT: i32 = 1;
    const ARW_STARTTOP: i32 = 2;
    const ARW_UP: i32 = 4;
    let dx = size.x.saturating_add(gap.x).max(1);
    let dy = size.y.saturating_add(gap.y).max(1);
    let (col, row) = if arrange & ARW_UP != 0 {
        let rows = (area.height() / dy).max(1) as u32;
        (index / rows, index % rows)
    } else {
        let columns = (area.width() / dx).max(1) as u32;
        (index % columns, index / columns)
    };
    let x = if arrange & ARW_STARTRIGHT != 0 {
        area.right.saturating_sub(dx.saturating_mul(col as i32 + 1))
    } else {
        area.left
            .saturating_add(gap.x)
            .saturating_add(dx.saturating_mul(col as i32))
    };
    let y = if arrange & ARW_STARTTOP != 0 {
        area.top
            .saturating_add(gap.y)
            .saturating_add(dy.saturating_mul(row as i32))
    } else {
        area.bottom
            .saturating_sub(dy.saturating_mul(row as i32 + 1))
    };
    POINT { x, y }
}

pub unsafe extern "win64" fn ArrangeIconicWindows(parent: HWND) -> u32 {
    if !desktop_handle_allowed(parent as usize) { return 0; }
    let parent = parent as usize;
    let area = if parent == DESKTOP_HWND {
        monitor::primary_work_area()
    } else if let Some((width, height)) = client_size(parent) {
        RECT::new(0, 0, width, height)
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let mut metrics = [20i32, 0, 0, 0, 0]; // MINIMIZEDMETRICS
    if misc::SystemParametersInfoW(0x002b, 20, metrics.as_mut_ptr().cast(), 0) == FALSE {
        return 0;
    }
    let size = POINT {
        x: misc::GetSystemMetrics(57),
        y: misc::GetSystemMetrics(58),
    };
    let gap = POINT {
        x: metrics[2],
        y: metrics[3],
    };
    let mut index = 0;
    for hwnd in children(parent) {
        if IsIconic(hwnd as HWND) == FALSE {
            continue;
        }
        let pt = minimized_position(area, size, gap, metrics[4], index);
        if SetWindowPos(
            hwnd as HWND,
            std::ptr::null_mut(),
            pt.x,
            pt.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        ) != FALSE
        {
            index += 1;
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimized_rows_respect_start_corner_and_gaps() {
        let r = RECT::new(0, 0, 500, 300);
        let sz = POINT { x: 160, y: 24 };
        let gap = POINT { x: 40, y: 3 };
        assert_eq!(minimized_position(r, sz, gap, 2, 0), POINT { x: 40, y: 3 });
        assert_eq!(minimized_position(r, sz, gap, 2, 2), POINT { x: 40, y: 30 });
        assert_eq!(
            minimized_position(r, sz, gap, 1, 1),
            POINT { x: 100, y: 273 }
        );
        assert_eq!(
            minimized_position(r, sz, gap, 7, 11),
            POINT { x: 100, y: 3 }
        );
    }
}
