//! Ordinal #383 (`DoReaderMode`) for `comctl32.dll` and `comctl32_v6.dll`.
//!
//! ABI and flags follow the documented Windows `READERMODEINFO` / `DoReaderMode`
//! specification (Microsoft Learn, comctl32 ordinal 383):
//! - `RMF_ZEROCURSOR` (0x1), `RMF_VERTICALONLY` (0x2), `RMF_HORIZONTALONLY` (0x4)
//! - `PFNREADERSCROLL(PREADERMODEINFO, int dx, int dy) -> BOOL`
//! - `PFNREADERTRANSLATEDISPATCH(LPMSG) -> BOOL`
//!
//! Operates strictly on guest-local queued window messages and mouse capture;
//! does not capture host cursor input or spawn overlay windows.

use crate::kernel32::threadpool::valid_callback;
use crate::types::{BOOL, FALSE, HWND};
use crate::user32::{guest, input, message, window, wm, MSG, RECT};
use std::ptr::{null_mut, read_unaligned};

#[allow(dead_code)]
pub const RMF_ZEROCURSOR: u32 = 0x0000_0001;
pub const RMF_VERTICALONLY: u32 = 0x0000_0002;
pub const RMF_HORIZONTALONLY: u32 = 0x0000_0004;

const WM_CANCELMODE: u32 = 0x001F;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MOUSEWHEEL: u32 = 0x020A;

/// Win64 `READERMODEINFO` layout (56 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ReaderModeInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub hwnd: HWND,
    pub flags: u32,
    pub _pad1: u32,
    pub prc: *mut RECT,
    pub pfn_scroll: usize,
    pub pfn_translate_dispatch: usize,
    pub lparam: isize,
}

const _: () = {
    assert!(std::mem::size_of::<ReaderModeInfo>() == 56);
    assert!(std::mem::offset_of!(ReaderModeInfo, hwnd) == 8);
    assert!(std::mem::offset_of!(ReaderModeInfo, flags) == 16);
    assert!(std::mem::offset_of!(ReaderModeInfo, prc) == 24);
    assert!(std::mem::offset_of!(ReaderModeInfo, pfn_scroll) == 32);
    assert!(std::mem::offset_of!(ReaderModeInfo, pfn_translate_dispatch) == 40);
    assert!(std::mem::offset_of!(ReaderModeInfo, lparam) == 48);
};

/// Ordinal-only `#383` (`DoReaderMode`).
pub(in crate::misc) unsafe extern "win64" fn do_reader_mode(prmi: *mut u8) {
    if prmi.is_null() || !guest::valid(prmi as usize, std::mem::size_of::<ReaderModeInfo>(), false) {
        return;
    }
    let info = read_unaligned(prmi.cast::<ReaderModeInfo>());
    if info.cb_size != std::mem::size_of::<ReaderModeInfo>() as u32 {
        return;
    }
    if info.hwnd.is_null() || window::IsWindow(info.hwnd) == FALSE {
        return;
    }
    if info.pfn_scroll == 0 || !valid_callback(info.pfn_scroll) {
        return;
    }
    if info.pfn_translate_dispatch != 0 && !valid_callback(info.pfn_translate_dispatch) {
        return;
    }

    // Determine reader-mode anchor origin from `prc` if provided, otherwise client rect.
    let mut rect = RECT::default();
    let has_rect = if !info.prc.is_null() {
        if !guest::valid(info.prc as usize, std::mem::size_of::<RECT>(), false) {
            return;
        }
        rect = read_unaligned(info.prc);
        true
    } else {
        window::GetClientRect(info.hwnd, &mut rect) != FALSE
    };

    let (origin_x, origin_y) = if has_rect {
        (
            rect.left.wrapping_add(rect.right) / 2,
            rect.top.wrapping_add(rect.bottom) / 2,
        )
    } else {
        (0, 0)
    };

    // Only drive reader mode on windows owned by the calling thread.
    let Some(win) = window::get(info.hwnd as usize) else {
        return;
    };
    if win.tid != crate::teb::thread_id() {
        return;
    }
    drop(win);

    let prev_capture = input::SetCapture(info.hwnd);
    let _ = prev_capture;
    let mut moved = false;

    // Drain queued guest messages deterministically without blocking on host input.
    loop {
        if window::IsWindow(info.hwnd) == FALSE || input::GetCapture() != info.hwnd {
            break;
        }
        let mut msg = MSG::default();
        if message::PeekMessageW(&mut msg, null_mut(), 0, 0, message::PM_REMOVE) == FALSE {
            break;
        }
        if msg.message == wm::QUIT {
            message::PostQuitMessage(msg.wparam as i32);
            break;
        }
        if info.pfn_translate_dispatch != 0 {
            let handled = crate::call_guest8(
                info.pfn_translate_dispatch,
                (&mut msg as *mut MSG) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL;
            if handled != FALSE {
                continue;
            }
        }

        match msg.message {
            wm::MOUSEMOVE => {
                let x = (msg.lparam & 0xffff) as u16 as i16 as i32;
                let y = ((msg.lparam >> 16) & 0xffff) as u16 as i16 as i32;
                let mut dx = x.saturating_sub(origin_x);
                let mut dy = y.saturating_sub(origin_y);
                if info.flags & RMF_VERTICALONLY != 0 {
                    dx = 0;
                }
                if info.flags & RMF_HORIZONTALONLY != 0 {
                    dy = 0;
                }
                if dx != 0 || dy != 0 {
                    moved = true;
                }
                let keep_going = crate::call_guest8(
                    info.pfn_scroll,
                    prmi as u64,
                    dx as u32 as u64,
                    dy as u32 as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as BOOL;
                if keep_going == FALSE {
                    break;
                }
            }
            wm::LBUTTONDOWN
            | wm::RBUTTONDOWN
            | wm::MBUTTONDOWN
            | WM_LBUTTONUP
            | WM_RBUTTONUP
            | WM_MOUSEWHEEL
            | wm::KEYDOWN
            | wm::SYSKEYDOWN
            | WM_CANCELMODE
            | wm::CAPTURECHANGED => {
                break;
            }
            wm::MBUTTONUP => {
                if moved {
                    break;
                }
            }
            _ => {
                message::TranslateMessage(&msg);
                message::DispatchMessageW(&msg);
            }
        }
    }

    if input::GetCapture() == info.hwnd {
        input::ReleaseCapture();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;
    use crate::strings::to_wide_z;
    use std::cell::RefCell;

    thread_local! {
        static SCROLL_LOG: RefCell<Vec<(i32, i32, isize)>> = const { RefCell::new(Vec::new()) };
        static STOP_AFTER: RefCell<Option<usize>> = const { RefCell::new(None) };
        static TRANSLATE_SKIP_MSG: RefCell<u32> = const { RefCell::new(0) };
    }

    unsafe extern "win64" fn test_scroll(prmi: *mut u8, dx: i32, dy: i32) -> BOOL {
        let info = read_unaligned(prmi.cast::<ReaderModeInfo>());
        let count = SCROLL_LOG.with(|log| {
            let mut v = log.borrow_mut();
            v.push((dx, dy, info.lparam));
            v.len()
        });
        let stop = STOP_AFTER.with(|s| *s.borrow());
        if stop.is_some_and(|n| count >= n) {
            FALSE
        } else {
            TRUE
        }
    }

    unsafe extern "win64" fn test_translate(msg: *mut MSG) -> BOOL {
        let m = read_unaligned(msg);
        let skip = TRANSLATE_SKIP_MSG.with(|s| *s.borrow());
        (skip != 0 && m.message == skip) as BOOL
    }

    #[test]
    fn ordinal_383_is_bound_only_by_ordinal_in_v5_and_v6_while_blocked_stay_stubs() {
        for dll in ["comctl32.dll", "comctl32_v6.dll"] {
            let ptr = crate::lookup_ordinal(dll, 383).expect("missing #383");
            assert_eq!(ptr, do_reader_mode as *const ());
            assert!(!crate::is_wine_stub(ptr), "{dll} #383 must not be wine stub");
            assert!(crate::lookup(dll, "DoReaderMode").is_none());
            assert!(crate::lookup(dll, "#383").is_none());

            for blocked in [163u16, 164, 389] {
                let stub_ptr = crate::lookup_ordinal(dll, blocked).expect("missing stub ordinal");
                assert!(
                    crate::is_wine_stub(stub_ptr),
                    "{dll} #{blocked} must remain a wine stub"
                );
            }
        }
    }

    #[test]
    fn reader_mode_scrolls_respects_axis_flags_unaligned_struct_and_exit() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                100,
                100,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // Invalid inputs are ignored safely without touching capture.
            do_reader_mode(null_mut());
            let mut bad_raw = [0u8; 64];
            let bad_ptr = bad_raw.as_mut_ptr().add(1);
            bad_ptr.cast::<u32>().write_unaligned(16); // wrong cbSize
            do_reader_mode(bad_ptr);
            assert!(input::GetCapture().is_null());

            // Unaligned READERMODEINFO + unaligned RECT + RMF_VERTICALONLY.
            let mut rect_raw = [0u8; 20];
            let prc = rect_raw.as_mut_ptr().add(1).cast::<RECT>();
            prc.write_unaligned(RECT {
                left: 10,
                top: 20,
                right: 30,
                bottom: 60,
            }); // center = (20, 40)

            let mut info_raw = [0u8; 64];
            let info_ptr = info_raw.as_mut_ptr().add(3);
            info_ptr.cast::<ReaderModeInfo>().write_unaligned(ReaderModeInfo {
                cb_size: std::mem::size_of::<ReaderModeInfo>() as u32,
                _pad0: 0,
                hwnd,
                flags: RMF_VERTICALONLY | RMF_ZEROCURSOR,
                _pad1: 0,
                prc,
                pfn_scroll: test_scroll as *const () as usize,
                pfn_translate_dispatch: test_translate as *const () as usize,
                lparam: 0x1234,
            });

            SCROLL_LOG.with(|l| l.borrow_mut().clear());
            STOP_AFTER.with(|s| *s.borrow_mut() = None);
            TRANSLATE_SKIP_MSG.with(|s| *s.borrow_mut() = wm::RBUTTONDOWN);

            // First move: (35, 55) -> dx=15 masked to 0, dy=15.
            // RBUTTONDOWN intercepted by translate callback -> does not abort.
            // Second move: (25, 30) -> dx=5 masked to 0, dy=-10.
            // LBUTTONDOWN exits before third move.
            message::PostMessageW(hwnd, wm::MOUSEMOVE, 0, (35 | (55 << 16)) as isize);
            message::PostMessageW(hwnd, wm::RBUTTONDOWN, 0, 0);
            message::PostMessageW(hwnd, wm::MOUSEMOVE, 0, (25 | (30 << 16)) as isize);
            message::PostMessageW(hwnd, wm::LBUTTONDOWN, 0, 0);
            message::PostMessageW(hwnd, wm::MOUSEMOVE, 0, (50 | (90 << 16)) as isize);

            do_reader_mode(info_ptr);
            assert!(input::GetCapture().is_null());

            let calls = SCROLL_LOG.with(|l| l.borrow().clone());
            assert_eq!(calls, vec![(0, 15, 0x1234), (0, -10, 0x1234)]);

            // Drain leftover trailing WM_MOUSEMOVE, then test RMF_HORIZONTALONLY + callback stop.
            let mut leftover = MSG::default();
            while message::PeekMessageW(&mut leftover, hwnd, 0, 0, message::PM_REMOVE) != FALSE {}

            info_ptr.cast::<ReaderModeInfo>().write_unaligned(ReaderModeInfo {
                cb_size: std::mem::size_of::<ReaderModeInfo>() as u32,
                _pad0: 0,
                hwnd,
                flags: RMF_HORIZONTALONLY,
                _pad1: 0,
                prc,
                pfn_scroll: test_scroll as *const () as usize,
                pfn_translate_dispatch: 0,
                lparam: 0x5678,
            });
            SCROLL_LOG.with(|l| l.borrow_mut().clear());
            STOP_AFTER.with(|s| *s.borrow_mut() = Some(1));
            message::PostMessageW(hwnd, wm::MOUSEMOVE, 0, (28 | (80 << 16)) as isize);
            message::PostMessageW(hwnd, wm::MOUSEMOVE, 0, (32 | (80 << 16)) as isize);
            do_reader_mode(info_ptr);
            let calls2 = SCROLL_LOG.with(|l| l.borrow().clone());
            assert_eq!(calls2, vec![(8, 0, 0x5678)]);
            while message::PeekMessageW(&mut leftover, hwnd, 0, 0, message::PM_REMOVE) != FALSE {}

            window::DestroyWindow(hwnd);
        }
    }
}
