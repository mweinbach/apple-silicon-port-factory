//! Per-input-thread carets and their reserved WM_SYSTIMER.
//!
//! State and raster operation adapted from Wine 12.0-rc2
//! dlls/win32u/input.c and server/queue.c.
//! Copyright 1993 Bob Amstadt, David Metcalfe, 1996 Albrecht Kleine,
//! Frans van Dorsselaer, 1997 David Faure, 1998 Morten Welinder,
//! Ulrich Weigand, 2000, 2002 Alexandre Julliard, 2001 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

const SYSTEM_TIMER_CARET: usize = 0xffff;
static BLINK: AtomicU32 = AtomicU32::new(500);

/// The input bitmap remains the application's property. Snapshot its pixels
/// once, so subsequent changes, selection into another DC, and deletion do not
/// affect the caret. A retained image may outlive a concurrent GUI-info read.
struct Bitmap(usize);

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            gdi32::DeleteObject(self.0);
        }
    }
}

#[derive(Clone)]
enum Mask {
    Solid,
    Gray,
    Image(Arc<Bitmap>),
}

#[derive(Clone)]
struct Caret {
    hwnd: usize,
    pos: POINT,
    edit_clip: Option<RECT>,
    width: i32,
    height: i32,
    mask: Mask,
    hidden: u32,
    painting: u32,
    lit: bool,
    drawn: bool,
}

impl Caret {
    fn rect(&self) -> RECT {
        RECT::new(
            self.pos.x,
            self.pos.y,
            self.pos.x.wrapping_add(self.width),
            self.pos.y.wrapping_add(self.height),
        )
    }
}

fn carets() -> &'static Mutex<crate::user32::meter::UserMap<u32, Caret>> {
    static CARETS: OnceLock<Mutex<crate::user32::meter::UserMap<u32, Caret>>> = OnceLock::new();
    CARETS.get_or_init(Default::default)
}

pub(super) fn info(tid: u32) -> Option<(usize, RECT, bool)> {
    let tid = if tid == 0 {
        let active = unsafe { input::GetForegroundWindow() } as usize;
        window::get(active)
            .or_else(|| window::get(input::focus_window()))
            .map_or_else(crate::teb::thread_id, |w| w.tid)
    } else {
        tid
    };
    let map = carets().lock().unwrap_or_else(|e| e.into_inner());
    let c = map.get(&tid)?;
    Some((c.hwnd, c.rect(), c.hidden == 0 && c.painting == 0))
}

pub(super) fn blink() -> u32 {
    BLINK.load(Ordering::Relaxed)
}

pub(super) fn set_blink(value: u32) {
    BLINK.store(value, Ordering::Relaxed);
    let tid = crate::teb::thread_id();
    let before = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = map.get_mut(&tid).filter(|c| c.hidden == 0) else {
            return;
        };
        let before = c.clone();
        c.lit = true;
        before
    };
    if !before.lit {
        reconcile(Some(&before));
    }
    arm(before.hwnd, true);
}

// Never hold the registry while accessing the owner queue. Both are
// independently used during BeginPaint, message dispatch and HWND teardown.
fn arm(hwnd: usize, visible: bool) {
    unsafe {
        let delay = blink();
        if visible && delay != u32::MAX {
            message::SetSystemTimer(hwnd as HWND, SYSTEM_TIMER_CARET, delay, 0);
        } else {
            message::KillSystemTimer(hwnd as HWND, SYSTEM_TIMER_CARET);
        }
    }
}

pub(super) fn toggle(hwnd: usize) {
    let tid = crate::teb::thread_id();
    let before = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = map.get_mut(&tid).filter(|c| c.hwnd == hwnd && c.hidden == 0) else {
            return;
        };
        let before = c.clone();
        c.lit = blink() == u32::MAX || !c.lit;
        before
    };
    reconcile(Some(&before));
}

pub(super) fn paint(hwnd: usize, entering: bool) {
    if hwnd == 0 || crate::macos::is_main_thread() {
        return;
    }
    let tid = crate::teb::thread_id();
    let before = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = map.get_mut(&tid).filter(|c| c.hwnd == hwnd) else {
            return;
        };
        let before = c.clone();
        c.painting = if entering {
            c.painting.saturating_add(1)
        } else {
            c.painting.saturating_sub(1)
        };
        if (c.painting == 0) == (before.painting == 0) {
            return;
        }
        before
    };
    reconcile(Some(&before));
}

unsafe fn image(bitmap: usize) -> Option<(Mask, i32, i32)> {
    let mut desc = [0u8; 32]; // Win64 BITMAP
    if gdi32::GetObjectType(bitmap) != 7 || gdi32::GetObjectW(bitmap, 32, desc.as_mut_ptr()) != 32 {
        return None;
    }
    let width = desc.as_ptr().add(4).cast::<i32>().read_unaligned();
    let height = desc.as_ptr().add(8).cast::<i32>().read_unaligned();
    let planes = desc.as_ptr().add(16).cast::<u16>().read_unaligned();
    let bpp = desc.as_ptr().add(18).cast::<u16>().read_unaligned();
    if width <= 0 || height <= 0 || planes != 1 || bpp == 0 {
        return None;
    }
    let size = gdi32::GetBitmapBits(bitmap, 0, std::ptr::null_mut());
    if size <= 0 {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).ok()?;
    bytes.resize(size as usize, 0u8);
    if gdi32::GetBitmapBits(bitmap, size, bytes.as_mut_ptr()) != size {
        return None;
    }
    let copy = gdi32::CreateBitmap(width, height, 1, bpp as u32, bytes.as_ptr());
    if copy == 0 {
        return None;
    }
    Some((Mask::Image(Arc::new(Bitmap(copy))), width, height))
}

pub(super) unsafe fn create(hwnd: usize, bitmap: usize, width: i32, height: i32) -> BOOL {
    let Some(w) = window::get(hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let tid = crate::teb::thread_id();
    if w.tid != tid {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return FALSE;
    }
    let (mask, width, height) = if bitmap > 1 {
        let Some(image) = image(bitmap) else {
            set_error(6); // ERROR_INVALID_HANDLE
            return FALSE;
        };
        image
    } else {
        let width = if width == 0 { misc::GetSystemMetrics(5) } else { width };
        let height = if height == 0 { misc::GetSystemMetrics(6) } else { height };
        if width <= 0 || height <= 0 || width.checked_mul(height).is_none() {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        (if bitmap == 1 { Mask::Gray } else { Mask::Solid }, width, height)
    };
    let old = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let pos = map
            .get(&tid)
            .filter(|c| c.hwnd == hwnd)
            .map_or(POINT::default(), |c| c.pos);
        map.insert(
            tid,
            Caret {
                hwnd,
                pos,
                edit_clip: None,
                width,
                height,
                mask,
                hidden: 1,
                painting: 0,
                lit: false,
                drawn: false,
            },
        )
    };
    reconcile(old.as_ref());
    if let Some(c) = old.filter(|c| c.hidden == 0) {
        arm(c.hwnd, false);
    }
    TRUE
}

pub(super) fn destroy(hwnd: Option<usize>) -> BOOL {
    if crate::macos::is_main_thread() {
        return FALSE;
    }
    let tid = crate::teb::thread_id();
    let old = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hwnd) = hwnd {
            if map.get(&tid).map(|c| c.hwnd) != Some(hwnd) {
                return FALSE;
            }
        }
        map.remove(&tid)
    };
    let Some(c) = old else { return FALSE };
    reconcile(Some(&c));
    if c.hidden == 0 {
        arm(c.hwnd, false);
    }
    TRUE
}

pub(super) fn visible(hwnd: usize, show: bool) -> BOOL {
    let tid = crate::teb::thread_id();
    let change = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = map.get_mut(&tid) else { return FALSE };
        if hwnd != 0 && hwnd != c.hwnd {
            set_error(5); // ERROR_ACCESS_DENIED
            return FALSE;
        }
        let before = c.clone();
        let old = c.hidden;
        c.hidden = if show {
            old.saturating_sub(1)
        } else {
            old.saturating_add(1)
        };
        if (old == 0) != (c.hidden == 0) {
            c.lit = c.hidden == 0;
            Some(before)
        } else {
            None
        }
    };
    if let Some(before) = change {
        reconcile(Some(&before));
        arm(before.hwnd, show);
    }
    TRUE
}

pub(super) unsafe fn get_pos(output: *mut POINT) -> BOOL {
    if !guest::valid(output as usize, std::mem::size_of::<POINT>(), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let tid = crate::teb::thread_id();
    let Some(pos) = carets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .map(|c| c.pos)
    else {
        return FALSE;
    };
    output.write_unaligned(pos);
    TRUE
}

pub(super) fn set_pos(x: i32, y: i32) -> BOOL {
    move_to(x, y, None)
}

pub(super) fn set_edit_pos(hwnd: usize, pos: POINT, clip: RECT) {
    move_to(pos.x, pos.y, Some((hwnd, clip)));
}

fn move_to(x: i32, y: i32, edit: Option<(usize, RECT)>) -> BOOL {
    let tid = crate::teb::thread_id();
    let active = {
        let mut map = carets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = map.get_mut(&tid) else { return FALSE };
        let clip = match edit {
            Some((hwnd, clip)) if hwnd == c.hwnd => Some(clip),
            Some(_) => return FALSE,
            None => c.edit_clip,
        };
        if c.pos.x == x && c.pos.y == y && clip == c.edit_clip {
            return TRUE;
        }
        let before = c.clone();
        c.edit_clip = clip;
        c.pos = POINT { x, y };
        c.lit = c.hidden == 0;
        c.lit.then_some(before)
    };
    if let Some(before) = active {
        reconcile(Some(&before));
        arm(before.hwnd, true);
    }
    TRUE
}

/// A memory DC or a window DC opted into a real GDI bitmap can be
/// rasterized. GetBitmapBits returns zero for the stock placeholder.
pub(super) unsafe fn drawable(dc: usize) -> bool {
    let bitmap = gdi32::GetCurrentObject(dc, 7);
    bitmap != 0 && gdi32::GetBitmapBits(bitmap, 0, std::ptr::null_mut()) > 0
}

fn current_frame() -> Option<Caret> {
    let tid = crate::teb::thread_id();
    carets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .filter(|c| c.hidden == 0 && c.painting == 0 && c.lit)
        .cloned()
}

unsafe fn on_window(frame: &Caret) -> bool {
    let hwnd = frame.hwnd as HWND;
    if !window::exists(frame.hwnd) {
        return false;
    }
    // GetDC supplies a real backing store for offscreen windows. The
    // registry and window data locks must both be released before this.
    let dc = window::GetDC(hwnd);
    if dc == 0 {
        return false;
    }
    let result = drawable(dc) && raster(frame, dc);
    window::ReleaseDC(hwnd, dc);
    result
}

// XOR once to remove the previous frame and once to draw the new one.
// The window thread exclusively mutates its own caret. No guest procedure
// runs in GetDC or the GDI operations used here.
fn reconcile(previous: Option<&Caret>) {
    let last = crate::teb::last_error();
    if let Some(old) = previous.filter(|c| c.drawn) {
        unsafe {
            on_window(old);
        }
    }
    let drawn = current_frame().is_some_and(|c| unsafe { on_window(&c) });
    let tid = crate::teb::thread_id();
    if let Some(c) = carets().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&tid) {
        c.drawn = drawn;
    }
    crate::teb::set_last_error(last);
}

/// Draw the current phase into a freshly rendered WM_PRINTCLIENT image
/// without altering the state of the actual insertion point.
pub(super) unsafe fn draw(hwnd: usize, dc: usize) -> bool {
    let Some(frame) = current_frame().filter(|c| c.hwnd == hwnd) else {
        return false;
    };
    drawable(dc) && raster(&frame, dc)
}

unsafe fn raster(c: &Caret, dc: usize) -> bool {
    let Some(area) = c.edit_clip else {
        return xor_mask(c, dc);
    };
    if area.intersect(&c.rect()).is_none() {
        return false;
    }
    // Preserve the caller's effective region. During a move the old XOR
    // must use the previous formatting rectangle, even after a resize.
    let saved = gdi32::SaveDC(dc);
    if saved == 0 {
        return false;
    }
    let drawn = gdi32::IntersectClipRect(dc, area.left, area.top, area.right, area.bottom) > 1 && xor_mask(c, dc);
    gdi32::RestoreDC(dc, saved);
    drawn
}

unsafe fn xor_mask(c: &Caret, dc: usize) -> bool {
    let (mask, pos, width, height) = (&c.mask, c.pos, c.width, c.height);
    match mask {
        Mask::Solid => gdi32::PatBlt(dc, pos.x, pos.y, width, height, 0x00550009) != FALSE,
        Mask::Gray => {
            let previous = gdi32::SelectObject(dc, gdi32::GetStockObject(2));
            if previous == 0 {
                return false;
            }
            let result = gdi32::PatBlt(dc, pos.x, pos.y, width, height, 0x005a0049);
            gdi32::SelectObject(dc, previous);
            result != FALSE
        }
        Mask::Image(bitmap) => {
            let src = gdi32::CreateCompatibleDC(dc);
            if src == 0 {
                return false;
            }
            let prev = gdi32::SelectObject(src, bitmap.0);
            let result = prev != 0 && gdi32::BitBlt(dc, pos.x, pos.y, width, height, src, 0, 0, 0x00660046) != FALSE;
            if prev != 0 {
                gdi32::SelectObject(src, prev);
            }
            gdi32::DeleteDC(src);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{EXPORTS, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn control() -> HWND {
        let name = crate::strings::to_wide_z("Edit");
        let hwnd = window::CreateWindowExW(
            0,
            name.as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            120,
            60,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn gui_info(tid: u32) -> input::GUITHREADINFO {
        let mut out = [0u8; 74];
        let ptr = out.as_mut_ptr().add(1).cast::<input::GUITHREADINFO>();
        ptr.cast::<u32>().write_unaligned(72);
        assert_eq!(input::GetGUIThreadInfo(tid, ptr), TRUE);
        ptr.read_unaligned()
    }

    #[test]
    fn caret_ownership_nested_visibility_gui_info_and_teardown() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = control();
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let other = control();
            let _other_guard = super::super::tests::WindowGuard(other);
            let tid = crate::teb::thread_id();
            let h = hwnd as usize;
            assert_eq!(SetCaretPos(1, 2), FALSE);
            assert_eq!(CreateCaret(null_mut(), 0, 2, 3), FALSE);
            assert_eq!(CreateCaret(hwnd, 0, 2, 3), TRUE);
            assert_eq!(SetCaretPos(-1, 4), TRUE);
            let gui = gui_info(tid);
            assert_eq!((gui.caret, gui.flags & 1, gui.rc_caret), (h, 0, RECT::new(-1, 4, 1, 7)));
            let mut buf = [0xfeu8; 10];
            let pos = buf.as_mut_ptr().add(1).cast::<POINT>();
            assert_eq!(GetCaretPos(pos), TRUE);
            assert_eq!(pos.read_unaligned(), POINT { x: -1, y: 4 });
            assert_eq!((buf[0], buf[9]), (0xfe, 0xfe));
            assert_eq!(GetCaretPos(1usize as *mut POINT), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(ShowCaret(other), FALSE);
            assert_eq!(crate::teb::last_error(), 5);
            assert_eq!(HideCaret(hwnd), TRUE);
            assert_eq!(ShowCaret(null_mut()), TRUE);
            assert_eq!(gui_info(tid).flags & 1, 0);
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert_eq!(gui_info(tid).flags & 1, 1);
            let mut paint = std::mem::zeroed();
            assert_ne!(window::BeginPaint(hwnd, &mut paint), 0);
            assert_eq!(gui_info(tid).flags & 1, 0);
            assert_eq!(HideCaret(hwnd), TRUE);
            assert_eq!(window::EndPaint(hwnd, &paint), TRUE);
            assert_eq!(gui_info(tid).flags & 1, 0);
            assert_eq!(ShowCaret(hwnd), TRUE);
            let observer = std::thread::spawn(move || {
                assert_eq!(SetCaretPos(9, 7), FALSE);
                assert_eq!(CreateCaret(h as HWND, 1, 1, 1), FALSE);
                assert_eq!(crate::teb::last_error(), e::WINDOW_OF_OTHER_THREAD);
                assert_eq!(gui_info(tid).caret, h);
            });
            observer.join().unwrap();
            assert_eq!(CreateCaret(hwnd, 1, 0, 0), TRUE);
            assert_eq!(gui_info(tid).rc_caret, RECT::new(-1, 4, 0, 5));
            assert_eq!(CreateCaret(other, 0, 1, 1), TRUE);
            assert_eq!(gui_info(tid).rc_caret, RECT::new(0, 0, 1, 1));
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(gui_info(tid).caret, other as usize);
            assert_eq!(window::DestroyWindow(other), TRUE);
            assert_eq!(gui_info(tid).caret, 0);
            assert_eq!(SetCaretPos(50, 50), FALSE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn caret_raster_is_reversible_and_system_timer_dispatch_toggles_only_the_owner() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = control();
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            let h = hwnd as usize;
            let saved_blink = GetCaretBlinkTime();
            assert_eq!(SetCaretBlinkTime(900), TRUE);
            assert_eq!(GetCaretBlinkTime(), 900);
            let dc = gdi32::CreateCompatibleDC(0);
            let target = gdi32::CreateCompatibleBitmap(dc, 12, 12);
            let old = gdi32::SelectObject(dc, target);
            assert_ne!(old, 0);
            assert_eq!(CreateCaret(hwnd, 0, 2, 3), TRUE);
            assert_eq!(SetCaretPos(2, 4), TRUE);
            assert!(!draw(h, dc));
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert!(draw(h, dc));
            assert_eq!(gdi32::GetPixel(dc, 2, 4), 0x00ffffff);
            assert_eq!(gdi32::GetPixel(dc, 4, 4), 0);
            assert!(draw(h, dc));
            assert_eq!(gdi32::GetPixel(dc, 2, 4), 0);
            let tick = MSG {
                hwnd: h,
                message: 0x118,
                wparam: SYSTEM_TIMER_CARET,
                ..MSG::default()
            };
            assert_eq!(message::DispatchMessageA(&tick), 0);
            assert!(!draw(h, dc));
            assert_eq!(message::DispatchMessageW(&tick), 0);
            assert!(draw(h, dc));
            assert_eq!(gdi32::GetPixel(dc, 2, 4), 0x00ffffff);
            assert!(draw(h, dc));
            let source = gdi32::CreateCompatibleBitmap(dc, 3, 2);
            let prev = gdi32::SelectObject(dc, source);
            assert_eq!(gdi32::SetPixel(dc, 1, 0, 0x00334455), 0x00334455);
            assert_eq!(CreateCaret(hwnd, source, -1, -1), TRUE);
            assert_eq!(gdi32::SelectObject(dc, prev), source);
            assert_eq!(gdi32::DeleteObject(source), TRUE);
            assert_eq!(CreateCaret(hwnd, source, 1, 1), FALSE);
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert!(draw(h, dc));
            assert_eq!(gdi32::GetPixel(dc, 3, 4), 0x00334455);
            assert_eq!(gdi32::GetPixel(dc, 2, 4), 0);
            assert_eq!(DestroyCaret(), TRUE);
            assert!(!draw(h, dc));
            SetCaretBlinkTime(saved_blink);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(target);
            gdi32::DeleteDC(dc);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn headless_window_caret_tracks_position_paint_and_blink_in_actual_pixels() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = control();
            let _hwnd_guard = super::super::tests::WindowGuard(hwnd);
            window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
            let saved_blink = GetCaretBlinkTime();
            SetCaretBlinkTime(900);
            let dc = window::GetDC(hwnd);
            assert!(drawable(dc));
            let color = 0x00553311;
            let inverse = color ^ 0x00ffffff;
            for x in [3, 8] {
                assert_eq!(gdi32::SetPixel(dc, x, 5, color), color);
            }
            assert_eq!(CreateCaret(hwnd, 0, 1, 3), TRUE);
            assert_eq!(SetCaretPos(3, 4), TRUE);
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 3, 5), inverse);
            assert_eq!(SetCaretPos(8, 4), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 3, 5), color);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), inverse);
            let mut ps = std::mem::zeroed();
            window::ValidateRect(hwnd, null());
            window::InvalidateRect(hwnd, null(), FALSE);
            assert_eq!(window::BeginPaint(hwnd, &mut ps), dc);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), color);
            assert_eq!(window::EndPaint(hwnd, &ps), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), inverse);
            toggle(hwnd as usize);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), color);
            toggle(hwnd as usize);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), inverse);
            assert_eq!(HideCaret(hwnd), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), color);
            assert_eq!(ShowCaret(hwnd), TRUE);
            assert_eq!(DestroyCaret(), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 8, 5), color);
            SetCaretBlinkTime(saved_blink);
            assert_ne!(window::ReleaseDC(hwnd, dc), 0);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn caret_exports_use_the_win64_abi() {
        let _: unsafe extern "win64" fn(HWND, usize, i32, i32) -> BOOL = CreateCaret;
        let _: unsafe extern "win64" fn(*mut POINT) -> BOOL = GetCaretPos;
        let _: unsafe extern "win64" fn(i32, i32) -> BOOL = SetCaretPos;
        for (name, address) in [
            ("CreateCaret", CreateCaret as *const ()),
            ("DestroyCaret", DestroyCaret as *const ()),
            ("ShowCaret", ShowCaret as *const ()),
            ("HideCaret", HideCaret as *const ()),
            ("GetCaretPos", GetCaretPos as *const ()),
            ("SetCaretPos", SetCaretPos as *const ()),
            ("GetCaretBlinkTime", GetCaretBlinkTime as *const ()),
            ("SetCaretBlinkTime", SetCaretBlinkTime as *const ()),
        ] {
            assert!(EXPORTS.iter().any(|e| e.name == name && e.ptr.0 == address), "{name}");
        }
    }
}
