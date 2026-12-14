//! Deferred positioning, adapted from Wine 12.0-rc2 dlls/win32u/window.c
//! and dlls/user32/win.c. Copyright 1993, 1994 Alexandre Julliard.
//! LGPL-2.1-or-later.

use super::*;

const INVALID_DWP_HANDLE: u32 = 1405;
const NOT_ENOUGH_MEMORY: u32 = 8;
const SWP_NOCOPYBITS: u32 = 0x0100;

fn batches() -> &'static Mutex<crate::user32::meter::UserMap<usize, Vec<WINDOWPOS>>> {
    static BATCHES: OnceLock<Mutex<crate::user32::meter::UserMap<usize, Vec<WINDOWPOS>>>> = OnceLock::new();
    BATCHES.get_or_init(Default::default)
}

pub(crate) fn is_valid_dwp(h: usize) -> bool {
    h != 0 && batches().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&h)
}

pub unsafe extern "win64" fn BeginDeferWindowPos(count: i32) -> HANDLE {
    if count < 0 {
        set_error(e::INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut moves = Vec::new();
    // The argument is a capacity hint. A window has at most one entry. Grow
    // on demand when more windows are created instead of reserving potentially
    // gigabytes for a guest-supplied hint.
    let initial = if count == 0 {
        8
    } else {
        (count as usize).min(table().read().unwrap().map.len().max(8))
    };
    let mut all = batches().lock().unwrap();
    if moves.try_reserve_exact(initial).is_err() || all.try_reserve(1).is_err() {
        set_error(NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    // Allocate from the same monotonically increasing space as HWND, but
    // never put a position handle in the window table.
    let handle = NEXT_HWND.fetch_add(4, Ordering::Relaxed);
    all.insert(handle, moves);
    handle as HANDLE
}

fn merge(pos: &mut WINDOWPOS, next: WINDOWPOS) {
    if next.flags & SWP_NOZORDER == 0 {
        pos.insert_after = next.insert_after;
    }
    if next.flags & SWP_NOMOVE == 0 {
        (pos.x, pos.y) = (next.x, next.y);
    }
    if next.flags & SWP_NOSIZE == 0 {
        (pos.cx, pos.cy) = (next.cx, next.cy);
    }
    // Each veto must be present in every call, while frame and visibility
    // changes accumulate from all calls. Other flags retain the first call.
    const VETO: u32 = SWP_NOSIZE
        | SWP_NOMOVE
        | SWP_NOZORDER
        | SWP_NOREDRAW
        | SWP_NOACTIVATE
        | SWP_NOCOPYBITS
        | SWP_NOOWNERZORDER;
    const REQUEST: u32 = SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED;
    pos.flags = (pos.flags & (!VETO | next.flags)) | (next.flags & REQUEST);
}

pub unsafe extern "win64" fn DeferWindowPos(
    batch: HANDLE,
    hwnd: HWND,
    after: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> HANDLE {
    let live = exists(hwnd as usize);
    let mut all = batches().lock().unwrap();
    let Some(moves) = all.get_mut(&(batch as usize)) else {
        set_error(INVALID_DWP_HANDLE);
        return std::ptr::null_mut();
    };
    if !live {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    let pos = WINDOWPOS {
        hwnd: hwnd as usize,
        insert_after: after as usize,
        x,
        y,
        cx,
        cy,
        flags,
    };
    if let Some(old) = moves.iter_mut().find(|old| old.hwnd == pos.hwnd) {
        merge(old, pos);
    } else if moves.try_reserve(1).is_ok() {
        moves.push(pos);
    } else {
        set_error(NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    batch
}

pub unsafe extern "win64" fn EndDeferWindowPos(batch: HANDLE) -> BOOL {
    // Invalidate the handle before any callback. A WM_WINDOWPOSCHANGING
    // handler can end this very batch or start a new one.
    let moves = batches().lock().unwrap().remove(&(batch as usize));
    let Some(moves) = moves else {
        set_error(INVALID_DWP_HANDLE);
        return FALSE;
    };
    for pos in moves {
        // Wine's tests/user32 win.c test_deferwindowpos checks that an HWND
        // destroyed between Defer and End does not invalidate the batch.
        if exists(pos.hwnd) {
            SetWindowPos(
                pos.hwnd as HWND,
                pos.insert_after as HWND,
                pos.x,
                pos.y,
                pos.cx,
                pos.cy,
                pos.flags,
            );
        }
    }
    TRUE
}
