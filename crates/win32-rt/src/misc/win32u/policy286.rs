//! Guest-local Win64 `win32u.dll` per-window SWM (Shell Window Management)
//! behavior syscall (`win32u::policy286`).
//!
//! # Implemented export (1 `win32u.dll` syscall, plus `user32` ordinal `#2804` forward)
//! - `win32u!NtUserEnableWindowShellWindowManagementBehavior(hwnd: HWND, mask: u32, flags: u32) -> BOOL`
//!   (also exported by `user32.dll` as named export `EnableWindowShellWindowManagementBehavior`,
//!   ordinal `#2804`):
//!   validates `hwnd` first (`ERROR_INVALID_WINDOW_HANDLE`), enforces job UI
//!   restrictions and either `ShellWindowManagement::GetThread() == gptiCurrent`
//!   (owner thread of the live SWM callout window) OR `IAMThreadAccessGranted`
//!   (`ERROR_ACCESS_DENIED`), masks `effective = mask & 0x7`, rejects enabling
//!   bit `0x1` (`ERROR_NOT_SUPPORTED` — its retail consumers
//!   `NtUserGetWindowTrackInfoAsync` and `CallShell::xxxWindowSizeStartingHandler`
//!   are not implemented), and updates the live per-window move/size delegation
//!   bits (`0x2` = delegate mouse `SC_MOVE`, `0x4` = delegate mouse `SC_SIZE`)
//!   while preserving `LastError`.
//!
//! # Retail consumer & non-producer evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`), corroborated in `10.0.26100.7019`
//!   and `10.0.28000.1761` (`0x2af840`, `tagWND+0x184`):
//!   - `NtUserEnableWindowShellWindowManagementBehavior` (`0x29e540..0x29e604`):
//!     `ValidateHwnd(hwnd)` (`0x578 = 1400`) -> `ShellWindowManagement::GetThread()`
//!     (`0x2637a0`: owner thread of `rpdesk->spwndSwmCallout`) == `gptiCurrent` OR
//!     `IAMThreadAccessGranted(gptiCurrent)` (`5`) -> `effective = mask & 0x7`,
//!     `tagWND+0x180 = (old & !effective) | (effective & flags)`, returning `TRUE`
//!     preserving `LastError`.
//!   - `DelegateMoveSizeToShell(tagWND*, UINT cmd)` (`0x2bb004..0x2bb1d7`,
//!     `28000.1761` `0x2ceaed`), called from `xxxSysCommand` (`0x2bb85f` for
//!     `SC_MOVE`, `0x2bb89c` for `SC_SIZE`):
//!     - Only intercepts `cmd` in `1..=9` (`cmp eax, 8; ja` on `cmd - 1`):
//!       mouse/caption `SC_MOVE` with nonzero low nibble maps to `cmd = 9` and
//!       checks bit `0x2` (`tagWND+0x180 & 2 == 2`); mouse/border `SC_SIZE`
//!       with edge `1..=8` checks bit `0x4` (`tagWND+0x180 & 4 == 4`). Bare
//!       keyboard `SC_MOVE` (`0xF010`, `cmd = 10`) and bare keyboard `SC_SIZE`
//!       (`0xF000`, `cmd = 0`) are NOT intercepted.
//!     - When intercepted, calls `PostButtonUpToWindowForIntercept` (`0x2bb1e0`,
//!       posting `WM_LBUTTONUP = 0x202`, `wParam = 0` at `GetMessagePos()`) and
//!       returns `true` so `xxxSysCommand` skips `xxxMoveSize`.
//!   - `ShellWindowManagement::WindowSubjectToBehavior` (`0x8452c`): only reads
//!     bit `0x1` (`tagWND+0x180`) for `NtUserGetWindowTrackInfoAsync` (`0x2a1519`)
//!     and `xxxQueryShellForSizeCooperation` (`0x2af03b`), both gated on desktop
//!     SWM behavior `0x40` (unimplemented in `win32u::iam284`).
//!   - `user32.dll` `10.0.26100.712` (`0x73680`) / `10.0.28000.1516` (`0x74930`)
//!     named export `EnableWindowShellWindowManagementBehavior` (ordinal `#2804`):
//!     direct `jmp [__imp_NtUserEnableWindowShellWindowManagementBehavior]`.
//! - Windows 10 `10.0.19041.1023` `win32kfull.sys` (`x64 0x1f8a70`, `x86 0x15165b`):
//!   `NtUserEnableWindowGroupPolicy` only performs `CWindowGroup+0x14 &= ~mask`
//!   on zero-initialized `CWindowGroup+0x14` (`CreateGroup` `0x240743`) with zero
//!   producers setting any bit anywhere in `CWindowGroupManager`; omitted as inert.
//!
//! # Lock ordering
//! Strictly `window::table() -> IAM_STATE -> POLICY_STATE`.
//! `POLICY_STATE` is never held while calling into `user32::window` or `user32::message`.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, make_long, message, set_error, window, wm, POINT};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Valid per-window SWM behavior bitmask (`29e5ba: and esi, 0x7`).
const WINDOW_SWM_BEHAVIOR_MASK: u32 = 0x7;
/// Per-window bit `0x2`: intercept mouse `SC_MOVE` (`cmd == 9`) in `DelegateMoveSizeToShell`.
const WINDOW_SWM_DELEGATE_MOVE: u32 = 0x2;
/// Per-window bit `0x4`: intercept mouse `SC_SIZE | 1..=8` (`cmd in 1..=8`) in `DelegateMoveSizeToShell`.
const WINDOW_SWM_DELEGATE_SIZE: u32 = 0x4;
/// Bits backed by live guest consumers (`user32::window::nonclient`).
const WINDOW_SWM_SUPPORTED_MASK: u32 = WINDOW_SWM_DELEGATE_MOVE | WINDOW_SWM_DELEGATE_SIZE;

fn window_behavior_state() -> &'static Mutex<HashMap<usize, u32>> {
    static STATE: OnceLock<Mutex<HashMap<usize, u32>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clears per-window SWM behavior bits when `hwnd` is torn down
/// (`iam284::retire_iam_window` invoked from `user32::window::free_window`).
pub(super) fn on_window_destroyed(hwnd: usize) {
    let mut map = window_behavior_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.remove(&hwnd);
}

/// Consumer hook matching `win32kfull!DelegateMoveSizeToShell(pwnd, cmd)`
/// (`10.0.26100.863` RVA `0x2bb004`, `10.0.28000.1761` RVA `0x2ceaed`),
/// invoked from `user32::window::nonclient::nonclient_message` before
/// `begin_drag` on mouse/caption `SC_MOVE` (`edge == 0`, retail `cmd == 9`)
/// and mouse/border `SC_SIZE | 1..=8` (`edge in 1..=8`, retail `cmd in 1..=8`).
///
/// Bare keyboard `SC_MOVE` (`0xF010`, retail `cmd == 10`) and `SC_SIZE`
/// (`0xF000`, retail `cmd == 0`) do not enter this path.
///
/// When the corresponding per-window bit (`0x2` for move, `0x4` for size) is
/// set, posts `WM_LBUTTONUP` (`wParam = 0`, client coords from `GetMessagePos`)
/// per `PostButtonUpToWindowForIntercept` (`0x2bb1e0`) and returns `true` so
/// the caller skips entering the modal move/size drag loop.
pub(crate) unsafe fn delegate_move_size_to_shell(hwnd: usize, edge: usize) -> bool {
    let required_bit = match edge {
        0 => WINDOW_SWM_DELEGATE_MOVE,
        1..=8 => WINDOW_SWM_DELEGATE_SIZE,
        _ => return false,
    };
    let intercepted = {
        let map = window_behavior_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (map.get(&hwnd).copied().unwrap_or(0) & required_bit) == required_bit
    };
    if !intercepted {
        return false;
    }

    let pos = message::GetMessagePos();
    let mut pt = POINT {
        x: (pos & 0xFFFF) as i16 as i32,
        y: ((pos >> 16) & 0xFFFF) as i16 as i32,
    };
    let _ = window::ScreenToClient(hwnd as HWND, &mut pt);
    let _ = message::post_message(hwnd, wm::LBUTTONUP, 0, make_long(pt.x, pt.y));
    true
}

/// Updates the per-window Shell Window Management behavior flags on `hwnd`
/// (`win32kfull!NtUserEnableWindowShellWindowManagementBehavior`,
/// `10.0.26100.863` RVA `0x29e540`, `10.0.28000.1761` RVA `0x2af840`;
/// direct target of `user32!EnableWindowShellWindowManagementBehavior` `#2804`).
pub unsafe extern "win64" fn NtUserEnableWindowShellWindowManagementBehavior(
    hwnd: HWND,
    mask: u32,
    flags: u32,
) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return update_behavior(h, mask, flags);
    }
    window::with_live_window(h, |_| update_behavior(h, mask, flags)).unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        FALSE
    })
}

fn update_behavior(h: usize, mask: u32, flags: u32) -> BOOL {
    if !process::job_allows_session_handle(h) {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let Some(_access) = super::iam284::swm_window_behavior_access(teb::thread_id()) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };

    let effective_mask = mask & WINDOW_SWM_BEHAVIOR_MASK;
    let mut map = window_behavior_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let old = map.get(&h).copied().unwrap_or(0);
    let next = (old & !effective_mask) | (flags & effective_mask);
    if (next & !WINDOW_SWM_SUPPORTED_MASK) != 0 {
        drop(map);
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if next == 0 {
        map.remove(&h);
    } else {
        if old == 0 && (map.len() >= 65536 || map.try_reserve(1).is_err()) {
            set_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        map.insert(h, next);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::iam284::{
        NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserRegisterWindowArrangementCallout,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, input, misc as u32_misc, register_typed_host_wndproc, ws, LPARAM,
        LRESULT, MSG, RECT, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const HTRIGHT: usize = 11;
    const PM_REMOVE: u32 = 0x0001;
    const GUI_INMOVESIZE: u32 = 0x0002;
    const VK_ESCAPE: usize = 0x1B;
    const VK_RIGHT: usize = 0x27;

    static ENTER_COUNT: AtomicU32 = AtomicU32::new(0);
    static EXIT_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn track_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == wm::ENTERSIZEMOVE {
            ENTER_COUNT.fetch_add(1, Ordering::AcqRel);
        } else if msg == wm::EXITSIZEMOVE {
            EXIT_COUNT.fetch_add(1, Ordering::AcqRel);
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(class_name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        cls
    }

    unsafe fn create_win(
        cls: &[u16],
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn win_rect(hwnd: HWND) -> RECT {
        let mut r = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut r), TRUE);
        r
    }

    unsafe fn client_lparam(hwnd: HWND, x: i32, y: i32) -> LPARAM {
        let mut pt = POINT { x, y };
        assert_eq!(window::ScreenToClient(hwnd, &mut pt), TRUE);
        make_long(pt.x, pt.y)
    }

    unsafe fn drain_lbuttonup(hwnd: HWND) -> u32 {
        let mut count = 0u32;
        let mut msg: MSG = std::mem::zeroed();
        while message::PeekMessageW(&mut msg, hwnd, wm::LBUTTONUP, wm::LBUTTONUP, PM_REMOVE) != FALSE
        {
            assert_eq!(msg.message, wm::LBUTTONUP);
            assert_eq!(msg.wparam, 0);
            count += 1;
        }
        count
    }

    unsafe fn gui_in_move_size() -> bool {
        let mut gti: input::GUITHREADINFO = std::mem::zeroed();
        gti.cb_size = std::mem::size_of::<input::GUITHREADINFO>() as u32;
        assert_eq!(input::GetGUIThreadInfo(teb::thread_id(), &mut gti), TRUE);
        (gti.flags & GUI_INMOVESIZE) != 0
    }

    unsafe fn probe_caption_move(hwnd: HWND) -> (bool, u32) {
        let _ = drain_lbuttonup(hwnd);
        let before_rect = win_rect(hwnd);
        let before_enter = ENTER_COUNT.load(Ordering::Acquire);
        let before_exit = EXIT_COUNT.load(Ordering::Acquire);
        let cx = before_rect.left + 40;
        let cy = before_rect.top + 8;

        message::send_message(
            hwnd as usize,
            WM_NCLBUTTONDOWN,
            defproc::HTCAPTION as usize,
            make_long(cx, cy),
        );
        let entered = input::GetCapture() == hwnd
            && gui_in_move_size()
            && ENTER_COUNT.load(Ordering::Acquire) == before_enter + 1;

        if entered {
            message::send_message(
                hwnd as usize,
                wm::MOUSEMOVE,
                1,
                client_lparam(hwnd, cx + 24, cy + 12),
            );
            let moved = win_rect(hwnd);
            assert_eq!(moved.left, before_rect.left + 24);
            assert_eq!(moved.top, before_rect.top + 12);
            message::send_message(hwnd as usize, wm::KEYDOWN, VK_ESCAPE, 1);
            assert_eq!(win_rect(hwnd), before_rect);
            assert_eq!(EXIT_COUNT.load(Ordering::Acquire), before_exit + 1);
            assert!(input::GetCapture().is_null());
            assert!(!gui_in_move_size());
        } else {
            assert!(input::GetCapture().is_null());
            assert!(!gui_in_move_size());
            assert_eq!(ENTER_COUNT.load(Ordering::Acquire), before_enter);
            assert_eq!(EXIT_COUNT.load(Ordering::Acquire), before_exit);
            message::send_message(
                hwnd as usize,
                wm::MOUSEMOVE,
                1,
                client_lparam(hwnd, cx + 24, cy + 12),
            );
            assert_eq!(win_rect(hwnd), before_rect);
        }
        (entered, drain_lbuttonup(hwnd))
    }

    unsafe fn probe_border_resize(hwnd: HWND) -> (bool, u32) {
        let _ = drain_lbuttonup(hwnd);
        let before_rect = win_rect(hwnd);
        let before_enter = ENTER_COUNT.load(Ordering::Acquire);
        let before_exit = EXIT_COUNT.load(Ordering::Acquire);
        let rx = before_rect.right - 1;
        let ry = (before_rect.top + before_rect.bottom) / 2;

        message::send_message(
            hwnd as usize,
            WM_NCLBUTTONDOWN,
            HTRIGHT,
            make_long(rx, ry),
        );
        let entered = input::GetCapture() == hwnd
            && gui_in_move_size()
            && ENTER_COUNT.load(Ordering::Acquire) == before_enter + 1;

        if entered {
            message::send_message(
                hwnd as usize,
                wm::MOUSEMOVE,
                1,
                client_lparam(hwnd, rx + 20, ry),
            );
            let resized = win_rect(hwnd);
            assert_eq!(resized.right, before_rect.right + 20);
            message::send_message(hwnd as usize, wm::KEYDOWN, VK_ESCAPE, 1);
            assert_eq!(win_rect(hwnd), before_rect);
            assert_eq!(EXIT_COUNT.load(Ordering::Acquire), before_exit + 1);
            assert!(input::GetCapture().is_null());
            assert!(!gui_in_move_size());
        } else {
            assert!(input::GetCapture().is_null());
            assert!(!gui_in_move_size());
            assert_eq!(ENTER_COUNT.load(Ordering::Acquire), before_enter);
            assert_eq!(EXIT_COUNT.load(Ordering::Acquire), before_exit);
            message::send_message(
                hwnd as usize,
                wm::MOUSEMOVE,
                1,
                client_lparam(hwnd, rx + 20, ry),
            );
            assert_eq!(win_rect(hwnd), before_rect);
        }
        (entered, drain_lbuttonup(hwnd))
    }

    #[test]
    fn window_swm_behavior_delegates_mouse_move_size_and_enforces_privilege_gates() {
        static CALLBACK_SEEN: AtomicU32 = AtomicU32::new(0);
        static CALLBACK_OK: AtomicU32 = AtomicU32::new(0);

        unsafe extern "win64" fn reent_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let bit = match msg {
                wm::NCCREATE => 1u32 << 0,
                wm::CREATE => 1u32 << 1,
                wm::DESTROY => 1u32 << 2,
                wm::NCDESTROY => 1u32 << 3,
                _ => 0,
            };
            if bit != 0 {
                CALLBACK_SEEN.fetch_or(bit, Ordering::AcqRel);
                let sentinel = 0x2861_0000u32 | bit;
                set_error(sentinel);
                let ok = NtUserEnableWindowShellWindowManagementBehavior(hwnd, 0x6, 0x6);
                if ok == TRUE && teb::last_error() == sentinel {
                    CALLBACK_OK.fetch_or(bit, Ordering::AcqRel);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            ENTER_COUNT.store(0, Ordering::Release);
            EXIT_COUNT.store(0, Ordering::Release);
            CALLBACK_SEEN.store(0, Ordering::Release);
            CALLBACK_OK.store(0, Ordering::Release);

            let plain_cls = register_class("policy286_plain_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
            let track_handle = register_typed_host_wndproc(track_wndproc);
            let track_cls = register_class("policy286_track_cls", track_handle);

            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);
            let shell = create_win(&plain_cls, ws::POPUP, 0, 0, 32, 32, null_mut());
            let callout = create_win(
                &plain_cls,
                0,
                0,
                0,
                0,
                0,
                window::HWND_MESSAGE as HWND,
            );
            let root = create_win(
                &plain_cls,
                ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX | ws::VISIBLE,
                10,
                10,
                640,
                480,
                null_mut(),
            );
            let child_style = ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::THICKFRAME;
            let win1 = create_win(&track_cls, child_style, 20, 20, 220, 140, root);
            let win2 = create_win(&track_cls, child_style, 260, 20, 220, 140, root);
            let desktop = window::DESKTOP_HWND as HWND;
            assert!(
                !shell.is_null()
                    && !callout.is_null()
                    && !root.is_null()
                    && !win1.is_null()
                    && !win2.is_null()
            );

            // 1. ValidateHwnd runs BEFORE privilege check.
            for bad in [
                null_mut(),
                0x0009_8760usize as HWND,
                window::HWND_MESSAGE as HWND,
                0xFFFFusize as HWND,
            ] {
                set_error(0);
                assert_eq!(
                    NtUserEnableWindowShellWindowManagementBehavior(bad, 0x6, 0x2),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);
            }

            // Live windows fail ERROR_ACCESS_DENIED before shell/IAM setup.
            for live in [win1, win2, desktop] {
                set_error(0);
                assert_eq!(
                    NtUserEnableWindowShellWindowManagementBehavior(live, 0x2, 0x2),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            }

            // Baseline: mouse caption move and border resize both enter drag normally.
            assert_eq!(probe_caption_move(win1), (true, 0));
            assert_eq!(probe_border_resize(win1), (true, 0));

            // 2. Privilege Path A: IAM thread access WITHOUT callout registration.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut iam_key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);

            // Enabling unsupported bit 0x1 fails ERROR_NOT_SUPPORTED without disrupting drag.
            for bad_flags in [0x1u32, 0x3, 0x5, 0x7] {
                set_error(0);
                assert_eq!(
                    NtUserEnableWindowShellWindowManagementBehavior(win1, 0x7, bad_flags),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert_eq!(probe_caption_move(win1), (true, 0));

            // Enable bit 0x2 (delegate mouse SC_MOVE): caption move is intercepted and
            // posts WM_LBUTTONUP, while border resize and bare keyboard SC_MOVE still work.
            set_error(0x2862_0001);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win1, 0x2, 0x2),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2862_0001);
            assert_eq!(probe_caption_move(win1), (false, 1));
            assert_eq!(probe_border_resize(win1), (true, 0));
            assert_eq!(probe_caption_move(win2), (true, 0));

            // Bare keyboard SC_MOVE (0xF010, retail cmd=10) is NOT intercepted by bit 0x2.
            let kb_before = win_rect(win1);
            let enter_before = ENTER_COUNT.load(Ordering::Acquire);
            message::send_message(win1 as usize, wm::SYSCOMMAND, defproc::SC_MOVE, 0);
            assert_eq!(input::GetCapture(), win1);
            assert!(gui_in_move_size());
            assert_eq!(ENTER_COUNT.load(Ordering::Acquire), enter_before + 1);
            message::send_message(win1 as usize, wm::KEYDOWN, VK_RIGHT, 1);
            assert_eq!(win_rect(win1).left, kb_before.left + 8);
            message::send_message(win1 as usize, wm::KEYDOWN, VK_ESCAPE, 1);
            assert_eq!(win_rect(win1), kb_before);
            assert!(input::GetCapture().is_null());

            // Enable bit 0x4 (delegate mouse SC_SIZE) via mask=0x4 preserving bit 0x2.
            set_error(0x2862_0002);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win1, 0x4, 0x4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2862_0002);
            assert_eq!(probe_caption_move(win1), (false, 1));
            assert_eq!(probe_border_resize(win1), (false, 1));

            // Bare keyboard SC_SIZE (0xF000, retail cmd=0) is NOT intercepted by bit 0x4.
            message::send_message(win1 as usize, wm::SYSCOMMAND, defproc::SC_SIZE, 0);
            assert_eq!(input::GetCapture(), win1);
            assert!(gui_in_move_size());
            message::send_message(win1 as usize, wm::KEYDOWN, VK_ESCAPE, 1);
            assert!(input::GetCapture().is_null());

            // High bits outside 0x7 are silently masked out without altering 0x2|0x4.
            set_error(0x2862_0003);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win1, 0xFFFF_FFF8, u32::MAX),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2862_0003);
            assert_eq!(probe_caption_move(win1), (false, 1));
            assert_eq!(probe_border_resize(win1), (false, 1));

            // Clearing ONLY bit 0x2 restores caption move while keeping resize intercepted.
            set_error(0x2862_0004);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win1, 0x2, 0x0),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2862_0004);
            assert_eq!(probe_caption_move(win1), (true, 0));
            assert_eq!(probe_border_resize(win1), (false, 1));

            // Clearing bit 0x4 restores resize too.
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win1, 0x7, 0x0),
                TRUE
            );
            assert_eq!(probe_border_resize(win1), (true, 0));

            // 3. Cross-thread IAM check: non-IAM worker denied, IAM worker sets bit 0x2 on win2.
            let win2_raw = win2 as usize;
            let worker = std::thread::spawn(move || {
                let h = win2_raw as HWND;
                set_error(0);
                let denied_ok = NtUserEnableWindowShellWindowManagementBehavior(h, 0x2, 0x2);
                let denied_err = teb::last_error();

                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                let sentinel = 0x2862_0201u32;
                set_error(sentinel);
                let ok = NtUserEnableWindowShellWindowManagementBehavior(h, 0x2, 0x2);
                let err_after = teb::last_error();
                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                (denied_ok, denied_err, ok, err_after)
            })
            .join()
            .unwrap();
            assert_eq!(
                worker,
                (FALSE, err::ERROR_ACCESS_DENIED, TRUE, 0x2862_0201u32)
            );
            assert_eq!(probe_caption_move(win2), (false, 1));

            // 4. Privilege Path B (`ShellWindowManagement::GetThread() == gptiCurrent`):
            //    register callout, then revoke IAM access on owner thread; syscall still
            //    succeeds and clears bit 0x2 on win2, restoring caption move.
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);

            set_error(0x2862_0301);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win2, 0x2, 0x0),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2862_0301);
            assert_eq!(probe_caption_move(win2), (true, 0));

            // 5. Reentrant create/destroy lifecycle succeeds and cleans up on DestroyWindow.
            let reent_handle = register_typed_host_wndproc(reent_wndproc);
            let reent_cls = register_class("policy286_reent_cls", reent_handle);
            let reent_win = create_win(&reent_cls, child_style, 20, 180, 200, 120, root);
            assert!(!reent_win.is_null());
            assert_eq!(probe_caption_move(reent_win), (false, 1));
            assert_eq!(probe_border_resize(reent_win), (false, 1));
            assert_eq!(window::DestroyWindow(reent_win), TRUE);
            assert_eq!(CALLBACK_SEEN.load(Ordering::Acquire), 0b1111);
            assert_eq!(CALLBACK_OK.load(Ordering::Acquire), 0b1111);

            set_error(0);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(reent_win, 0x6, 0x2),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // 6. Destroying callout while IAM is revoked immediately drops Path B access.
            assert_eq!(window::DestroyWindow(callout), TRUE);
            set_error(0);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win2, 0x2, 0x2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Re-enable IAM -> Path A works until shell is destroyed.
            assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win2, 0x2, 0x2),
                TRUE
            );
            assert_eq!(probe_caption_move(win2), (false, 1));
            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(
                NtUserEnableWindowShellWindowManagementBehavior(win2, 0x2, 0x0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(win2), TRUE);
            assert_eq!(window::DestroyWindow(win1), TRUE);
            assert_eq!(window::DestroyWindow(root), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(reent_cls.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(track_cls.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(plain_cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
