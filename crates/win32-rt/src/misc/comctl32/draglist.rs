//! Drag-list subclass and scroll protocol from Wine 12.0-rc2
//! dlls/comctl32/{draglist,smoothscroll}.c and include/commctrl.h.
//! Copyright 1999 Eric Kohl, 2000 Marcus Meissner, 2004 Robert Shearman.
//! LGPL-2.1-or-later.

use super::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use crate::kernel32::{memory, module, time};
use crate::misc::gdi32;
use crate::strings::to_wide_z;
use crate::types::{BOOL, FALSE, HWND, TRUE};
use crate::user32::{
    cursor, dialog, input, message, misc, window, wm, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

const TIMER: usize = 666;
const SCROLL_MS: u32 = 200;
const DL_BEGINDRAG: u32 = wm::USER + 133;
const DL_DRAGGING: u32 = wm::USER + 134;
const DL_DROPPED: u32 = wm::USER + 135;
const DL_CANCELDRAG: u32 = wm::USER + 136;
const LB_GETTOPINDEX: u32 = 0x018e;
const LB_SETTOPINDEX: u32 = 0x0197;
const LB_GETITEMRECT: u32 = 0x0198;

#[derive(Default)]
struct DragList {
    dragging: Cell<bool>,
    cursor_response: Cell<isize>,
    marker: Cell<RECT>,
}

thread_local! {
    static LISTS: RefCell<HashMap<usize, Rc<DragList>>> = RefCell::new(HashMap::new());
}

fn list(hwnd: HWND) -> Option<Rc<DragList>> {
    LISTS.with_borrow(|lists| lists.get(&(hwnd as usize)).cloned())
}

fn drag_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe {
        misc::RegisterWindowMessageW(to_wide_z("commctrl_DragListMsg").as_ptr())
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DragInfo {
    code: u32,
    hwnd: HWND,
    point: POINT,
}
const _: () = assert!(std::mem::size_of::<DragInfo>() == 24);

unsafe fn notify(hwnd: HWND, code: u32) -> isize {
    let parent = window::GetParent(hwnd);
    if parent.is_null() {
        return 0;
    }
    let mut info = DragInfo {
        code,
        hwnd,
        point: POINT::default(),
    };
    cursor::GetCursorPos(&mut info.point);
    message::SendMessageW(
        parent,
        drag_message(),
        dialog::GetDlgCtrlID(hwnd) as usize,
        &mut info as *mut DragInfo as isize,
    )
}

unsafe fn end_drag(hwnd: HWND, data: &DragList) {
    data.dragging.set(false);
    data.cursor_response.set(0);
    message::KillTimer(hwnd, TIMER);
    if input::GetCapture() == hwnd {
        input::ReleaseCapture();
    }
    let old = data.marker.take();
    let parent = window::GetParent(hwnd);
    if !parent.is_null() && old != RECT::default() {
        window::InvalidateRect(parent, &old, TRUE);
    }
}

unsafe fn update_cursor(response: LRESULT) {
    let (instance, id) = match response {
        1 => (null_mut(), 32648), // IDC_NO
        2 => (
            module::GetModuleHandleW(to_wide_z("comctl32.dll").as_ptr()),
            104,
        ),
        3 => (null_mut(), 32512), // IDC_ARROW
        _ => return,
    };
    if response == 2 && instance.is_null() {
        return;
    }
    let handle = cursor::LoadCursorW(instance, id as *const u16);
    if handle != 0 {
        cursor::SetCursor(handle);
    }
}

unsafe extern "win64" fn drag_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    // A notification can destroy the list or dispatch another message.
    // Borrow the map only to acquire a strong reference.
    let Some(data) = list(hwnd) else {
        return DefSubclassProc(hwnd, msg, wp, lp);
    };
    match msg {
        wm::LBUTTONDOWN => {
            input::SetFocus(hwnd);
            if notify(hwnd, DL_BEGINDRAG) != 0 && window::IsWindow(hwnd) != FALSE {
                data.dragging.set(true);
                input::SetCapture(hwnd);
                if input::GetCapture() == hwnd && data.dragging.get() {
                    message::SetTimer(hwnd, TIMER, SCROLL_MS, 0);
                } else {
                    data.dragging.set(false);
                }
            }
        }
        wm::KEYDOWN | wm::RBUTTONDOWN
            if data.dragging.get() && (msg == wm::RBUTTONDOWN || wp == 27) =>
        {
            end_drag(hwnd, &data);
            notify(hwnd, DL_CANCELDRAG);
            return 0;
        }
        wm::MOUSEMOVE | wm::TIMER if data.dragging.get() => {
            let cursor = notify(hwnd, DL_DRAGGING);
            if data.dragging.get() && data.cursor_response.replace(cursor) != cursor {
                update_cursor(cursor);
            }
            return 0;
        }
        wm::LBUTTONUP if data.dragging.get() => {
            end_drag(hwnd, &data);
            notify(hwnd, DL_DROPPED);
        }
        wm::GETDLGCODE if data.dragging.get() => return 4, // DLGC_WANTALLKEYS
        wm::NCDESTROY => {
            RemoveWindowSubclass(hwnd, drag_proc as *const () as usize, id);
            LISTS.with_borrow_mut(|lists| lists.remove(&(hwnd as usize)));
            if data.dragging.get() {
                end_drag(hwnd, &data);
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub unsafe extern "win64" fn MakeDragList(hwnd: HWND) -> BOOL {
    if hwnd.is_null()
        || window::GetWindowThreadProcessId(hwnd, null_mut()) != crate::teb::thread_id()
        || drag_message() == 0
    {
        return FALSE;
    }
    let proc = drag_proc as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    if SetWindowSubclass(hwnd, proc, 0, 0) == FALSE {
        return FALSE;
    }
    LISTS.with_borrow_mut(|lists| {
        lists.entry(hwnd as usize).or_default();
    });
    TRUE
}

unsafe fn item_rect(hwnd: HWND, index: i32) -> Option<RECT> {
    let mut rect = RECT::default();
    let result = message::SendMessageW(
        hwnd,
        LB_GETITEMRECT,
        index as usize,
        &mut rect as *mut RECT as isize,
    );
    // A window that does not implement LB_GETITEMRECT normally returns zero
    // and leaves the rectangle empty. Do not walk all 2^31 indices on it.
    (result != -1 && rect.bottom > rect.top && rect.right > rect.left).then_some(rect)
}

pub unsafe extern "win64" fn LBItemFromPt(hwnd: HWND, packed: u64, auto_scroll: BOOL) -> i32 {
    static LAST_SCROLL: AtomicU32 = AtomicU32::new(0);
    let mut point = POINT {
        x: packed as i32,
        y: (packed >> 32) as i32,
    };
    let mut client = RECT::default();
    if window::ScreenToClient(hwnd, &mut point) == FALSE
        || window::GetClientRect(hwnd, &mut client) == FALSE
    {
        return -1;
    }
    let top = message::SendMessageW(hwnd, LB_GETTOPINDEX, 0, 0) as i32;
    if top < 0 {
        return -1;
    }
    if client.contains(point.x, point.y) {
        let count = message::SendMessageW(hwnd, 0x018b, 0, 0) as i32; // LB_GETCOUNT
        for index in top..count {
            let Some(rect) = item_rect(hwnd, index) else {
                break;
            };
            if rect.contains(point.x, point.y) {
                return index;
            }
        }
    } else if auto_scroll != FALSE && point.x >= client.left && point.x <= client.right {
        let now = time::GetTickCount();
        if LAST_SCROLL
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                (now.wrapping_sub(last) >= SCROLL_MS).then_some(now)
            })
            .is_ok()
        {
            let next = if point.y < 0 {
                top - 1
            } else {
                top.saturating_add(1)
            };
            message::SendMessageW(hwnd, LB_SETTOPINDEX, next as usize, 0);
        }
    }
    -1
}

pub unsafe extern "win64" fn DrawInsert(parent: HWND, hwnd: HWND, item: i32) {
    let Some(data) = list(hwnd) else { return };
    let next = if item < 0 {
        RECT::default()
    } else {
        let Some(rect) = item_rect(hwnd, item) else {
            return;
        };
        let mut bounds = RECT::default();
        if window::GetWindowRect(hwnd, &mut bounds) == FALSE {
            return;
        }
        let mut edge = POINT {
            x: bounds.left,
            y: bounds.top,
        };
        let mut row = POINT {
            x: rect.left,
            y: rect.top,
        };
        if window::ScreenToClient(parent, &mut edge) == FALSE
            || window::ClientToScreen(hwnd, &mut row) == FALSE
            || window::ScreenToClient(parent, &mut row) == FALSE
        {
            return;
        }
        let top = row.y.saturating_sub(7);
        RECT::new(
            edge.x.saturating_sub(17),
            top,
            edge.x,
            top.saturating_add(32),
        )
    };
    let old = data.marker.replace(next);
    if next == old {
        return;
    }
    if old != RECT::default() {
        window::RedrawWindow(parent, &old, 0, 0x107);
    }
    if item >= 0 {
        let dc = window::GetDC(parent);
        draw_arrow(dc, next);
        window::ReleaseDC(parent, dc);
    }
}

unsafe fn draw_arrow(dc: usize, bounds: RECT) {
    // The builtin DLL has no PE icon resource. Rasterize a rightward
    // insertion arrow directly at IDI_DRAGARROW's hotspot.
    let color = misc::GetSysColor(8); // COLOR_WINDOWTEXT
    for dy in -7i32..=7 {
        let left = if dy.abs() <= 1 { 0 } else { 9 };
        for x in left..=16 - dy.abs() {
            gdi32::SetPixel(
                dc,
                bounds.left.saturating_add(x),
                bounds.top.saturating_add(7 + dy),
                color,
            );
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SmoothScroll {
    size: u32,
    selector: u32,
    hwnd: HWND,
    dx: i32,
    dy: i32,
    scroll: *const RECT,
    clip: *const RECT,
    region: usize,
    update: *mut RECT,
    flags: u32,
    interval: u32,
    dx_step: u32,
    dy_step: u32,
    proc: usize,
}
const _: () = assert!(std::mem::size_of::<SmoothScroll>() == 80);

pub unsafe extern "win64" fn SmoothScrollWindow(src: *const u8) -> BOOL {
    let size = std::mem::size_of::<SmoothScroll>();
    if src.is_null()
        || memory::IsBadReadPtr(src.cast(), 4) != FALSE
        || src.cast::<u32>().read_unaligned() as usize != size
        || memory::IsBadReadPtr(src.cast(), size) != FALSE
    {
        return FALSE;
    }
    let args = src.cast::<SmoothScroll>().read_unaligned();
    let mut tmp = RECT::default();
    let update = if args.update.is_null() {
        &mut tmp
    } else {
        args.update
    };
    if memory::IsBadWritePtr(update.cast(), std::mem::size_of::<RECT>()) != FALSE {
        return FALSE;
    }
    update.write_unaligned(RECT::default());
    // Wine 12 invokes one ScrollWindowEx-style callback in both modes.
    // Without a caller-supplied procedure the USER32 fallback is unavailable.
    if args.selector & 1 == 0 || args.proc == 0 {
        return FALSE;
    }
    crate::call_guest8(
        args.proc,
        args.hwnd as u64,
        args.dx as u32 as u64,
        args.dy as u32 as u64,
        args.scroll as u64,
        args.clip as u64,
        args.region as u64,
        update as u64,
        (args.flags & 0xffff) as u64,
    ) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{self, class, defproc, message::SendMessageW, ws};
    use std::ptr::null;

    thread_local! {
        static EVENTS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static TOP: Cell<i32> = const { Cell::new(0) };
    }

    unsafe extern "win64" fn test_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        match msg {
            m if m == drag_message() => {
                let info = (lp as *const DragInfo).read_unaligned();
                if wp != 47 || window::GetParent(info.hwnd) != hwnd {
                    return 0;
                }
                EVENTS.with_borrow_mut(|events| events.push(info.code));
                (info.code == DL_BEGINDRAG) as isize
            }
            0x018b => 3,
            LB_GETTOPINDEX => TOP.get() as isize,
            LB_SETTOPINDEX => {
                TOP.set(wp as i32);
                0
            }
            LB_GETITEMRECT if wp < 3 => {
                let top = 10 * (wp as i32 - TOP.get());
                (lp as *mut RECT).write_unaligned(RECT::new(0, top, 40, top + 10));
                1
            }
            LB_GETITEMRECT => -1,
            _ => defproc::DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    #[test]
    fn draglist_hit_tests_capture_notifications_and_marker_pixels() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let name = to_wide_z("CommonControlsDragListTest");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: user32::register_typed_host_wndproc(test_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: name.as_ptr() as usize,
            };
            assert_ne!(class::RegisterClassW(&wc), 0);
            let parent = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                ws::POPUP,
                50,
                70,
                120,
                100,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            let child = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                ws::CHILD | ws::VISIBLE,
                20,
                15,
                40,
                40,
                parent,
                47,
                null_mut(),
                null_mut(),
            );
            assert_ne!(MakeDragList(child), FALSE);
            assert_ne!(MakeDragList(child), FALSE);
            assert_eq!(MakeDragList(null_mut()), FALSE);
            let pt = |x, y| {
                let mut p = POINT { x, y };
                assert_ne!(window::ClientToScreen(child, &mut p), FALSE);
                p.x as u32 as u64 | ((p.y as u32 as u64) << 32)
            };
            assert_eq!(LBItemFromPt(child, pt(12, 9), FALSE), 0);
            assert_eq!(LBItemFromPt(child, pt(12, 10), FALSE), 1);
            assert_eq!(LBItemFromPt(child, pt(12, 30), FALSE), -1);
            assert_eq!(LBItemFromPt(child, pt(-1, 41), TRUE), -1);
            assert_eq!(TOP.get(), 0);
            assert_eq!(LBItemFromPt(child, pt(12, 41), TRUE), -1);
            assert_eq!(TOP.get(), 1);
            assert_eq!(LBItemFromPt(child, pt(12, 1), FALSE), 1);
            DrawInsert(parent, child, 2);
            let bounds = list(child).unwrap().marker.get();
            assert_eq!(bounds, RECT::new(3, 18, 20, 50));
            // The headless window DC does not have a backing bitmap.
            let dc = gdi32::CreateCompatibleDC(0);
            let bm = gdi32::CreateCompatibleBitmap(dc, 120, 100);
            let old = gdi32::SelectObject(dc, bm);
            let ink = misc::GetSysColor(8);
            assert_ne!(gdi32::SetPixel(dc, 19, 25, ink ^ 0xffffff), u32::MAX);
            draw_arrow(dc, bounds);
            assert_eq!(gdi32::GetPixel(dc, 19, 25), ink);
            DrawInsert(parent, child, -1);
            assert_eq!(list(child).unwrap().marker.get(), RECT::default());
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(bm);
            gdi32::DeleteDC(dc);

            SendMessageW(child, wm::LBUTTONDOWN, 0, 0);
            assert_eq!(input::GetCapture(), child);
            assert_eq!(SendMessageW(child, wm::GETDLGCODE, 0, 0), 4);
            SendMessageW(child, wm::MOUSEMOVE, 0, 0);
            SendMessageW(child, wm::KEYDOWN, 27, 0);
            assert!(input::GetCapture().is_null());
            SendMessageW(child, wm::LBUTTONDOWN, 0, 0);
            SendMessageW(child, wm::TIMER, TIMER, 0);
            SendMessageW(child, wm::LBUTTONUP, 0, 0);
            assert!(input::GetCapture().is_null());
            assert_eq!(
                EVENTS.take(),
                [
                    DL_BEGINDRAG,
                    DL_DRAGGING,
                    DL_CANCELDRAG,
                    DL_BEGINDRAG,
                    DL_DRAGGING,
                    DL_DROPPED
                ]
            );
            assert_eq!(window::DestroyWindow(parent), TRUE);
            assert!(list(child).is_none());
            assert_eq!(class::UnregisterClassW(name.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    unsafe extern "win64" fn scroll(
        hwnd: HWND,
        dx: i32,
        dy: i32,
        scroll: *const RECT,
        clip: *const RECT,
        region: usize,
        update: *mut RECT,
        flags: u32,
    ) -> BOOL {
        if hwnd as usize != 11
            || dx != -5
            || dy != 12
            || scroll != clip
            || region != 27
            || update.read_unaligned() != RECT::default()
            || flags != 3
        {
            return FALSE;
        }
        update.write_unaligned(RECT::new(1, 2, 3, 4));
        2
    }

    #[test]
    fn smooth_scroll_validates_size_and_dispatches_unaligned_callback() {
        unsafe {
            let proc = scroll as *const () as usize;
            crate::register_native_va(proc as u64, proc);
            let mut buf = [0u8; 81];
            let src = buf.as_mut_ptr().add(1).cast::<SmoothScroll>();
            let mut out = [0xabu8; 18];
            let update = out.as_mut_ptr().add(1).cast::<RECT>();
            let mut args = SmoothScroll {
                size: 79,
                selector: 1,
                hwnd: 11usize as HWND,
                dx: -5,
                dy: 12,
                scroll: null(),
                clip: null(),
                region: 27,
                update,
                flags: 0x40003,
                interval: 0,
                dx_step: 0,
                dy_step: 0,
                proc,
            };
            src.write_unaligned(args);
            assert_eq!(SmoothScrollWindow(src.cast()), FALSE);
            assert_eq!(out, [0xab; 18]);
            args.size = 80;
            src.write_unaligned(args);
            assert_eq!(SmoothScrollWindow(src.cast()), 2);
            assert_eq!(update.read_unaligned(), RECT::new(1, 2, 3, 4));
            assert_eq!((out[0], out[17]), (0xab, 0xab));
            args.update = null_mut();
            src.write_unaligned(args);
            assert_eq!(SmoothScrollWindow(src.cast()), 2);
            args.selector = 0;
            src.write_unaligned(args);
            assert_eq!(SmoothScrollWindow(src.cast()), FALSE);
        }
    }
}
