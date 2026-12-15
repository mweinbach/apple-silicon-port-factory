//! Private ordinal-only USER32 thread-queue merge, shell-frame classification,
//! and mouse-wheel routing helpers (`user32::u_focus`), replacing verified
//! Wine 12 `-noname` stub slots:
//! - `#2570` (`0x97a10`) `SetThreadQueueMergeSetting(DWORD tid, DWORD flags) -> BOOL`:
//!   ensures the calling thread's GUI message queue is initialized (matching
//!   the `TEB+0x78` / `NtUserGetThreadState(0xe)` guard in retail `user32.dll`)
//!   and delegates to `win32u!NtUserSetThreadQueueMergeSetting`, which updates
//!   `user32::input::groups::no_merge` and is enforced by `AttachThreadInput`.
//! - `#2573` (`0x58db0`) `IsShellFrameWindow(HWND hwnd) -> BOOL`:
//!   validates `hwnd` (setting `ERROR_INVALID_PARAMETER = 0x57` on invalid or
//!   destroying handles and returning `FALSE` without changing `LastError` on
//!   the desktop window) and reports whether `hwnd` currently hosts a live
//!   paired modern app window registered via `#2568` (`NtUserSetModernAppWindow`)
//!   / queried by `#2569` (`NtUserGetModernAppWindow`), matching `user32.dll`'s
//!   internal `IsShellFrameWindow` -> `NtUserGetModernAppWindow` pairing at
//!   RVA `0x11fe6`.
//! - `#2575` (`0x97580`) `ForceFocusBasedMouseWheelRouting(BOOL force) -> BOOL`:
//!   normalizes any non-zero `force` (`test ecx, ecx; setne al`) and updates
//!   the process mouse-wheel routing mode via
//!   `win32u!NtUserSetProcessMousewheelRoutingMode`, which is consumed by
//!   `user32::input` and `user32::input::inject` for `WM_MOUSEWHEEL` /
//!   `WM_MOUSEHWHEEL` delivery.
//!
//! # Verified Win64 ABI and behavior evidence
//! Inspected read-only from Microsoft retail x64 `user32.dll` (`10.0.26100`,
//! ImageBase `0x180000000`) and its matching public PDB (`user32.pdb`) / RVA
//! map (`user.map`), cross-checked against `db/wine12_exports.tsv` and Wine 12
//! `dlls/user32/user32.spec`:
//! - `#2570`: `SetThreadQueueMergeSetting` (Wine `2570 stub @`).
//! - `#2573`: `IsShellFrameWindow` (Wine `2573 stub @`).
//! - `#2575`: `ForceFocusBasedMouseWheelRouting` (Wine `2575 stub @`).
//!   Note: in `win32-rt`, `user32::input::WHEEL_ROUTING_MODE` follows the
//!   documented `winuser.h` `MOUSEWHEEL_ROUTING_*` numbering (`0 = FOCUS`,
//!   `1 = HYBRID`, `2 = MOUSE_POS`), so `force != FALSE` selects mode `0`
//!   (focus-based wheel routing) and `force == FALSE` selects mode `1`
//!   (cursor-position routing with focus fallback).
//!
//! # Audited candidates intentionally left unimplemented
//! - `#2574` (`0x15d00`) `IsShellManagedWindow`: reads `tagWND+0xe8` bit 6;
//!   no shell-window-management producer exists (see `win32u::wndactions`), so
//!   implementing it would be an always-`FALSE` classifier.
//! - `#2576` (`0x74360`) `NtUserSetCoreWindowPartner` (`SetCoreWindowPartner`),
//!   `#2578` (`0x73eb0`) `NtUserNavigateFocus` (`NavigateFocus`),
//!   are tail-jump thunks to unimplemented
//!   `win32u` syscalls with unverified or conflicting ABIs and/or no guest
//!   consumer (see `win32u::wndactions`).
//! - `#2599` (`0x57980`) `HasDeferredKeyboardInput`: tail-jumps to
//!   `NtUserGetThreadState(0xf)`; `win32u::NtUserGetThreadState` only handles
//!   classes `0..=9`, and `win32-rt` has no verified kernel deferred-keyboard
//!   queue matching `THREADSTATE` `0xf`.
//! - `#2636` (`0x58d50`) `GetCurrentDpiInfoForWindow`: delegates to
//!   `win32u!NtUserGetCurrentDpiInfoForWindow(hwnd, pDpiInfo)`, whose output
//!   struct size and field layout are not verifiable from `user32.dll`,
//!   `user32.pdb`, or public headers.
//!
//! All implemented entry points are declared `pub(crate)` so `win32-rt/build.rs`
//! keeps them out of USER32's named export table; parent wires them in
//! `user32::EXTRA_EXPORTS` and `user32::ORDINALS` strictly under `#2570`,
//! `#2573`, and `#2575`.

use super::{e, message, set_error, window};
use crate::misc::win32u;
use crate::types::{BOOL, FALSE, HWND};

const MOUSEWHEEL_ROUTING_FOCUS: u32 = 0;
const MOUSEWHEEL_ROUTING_HYBRID: u32 = 1;

/// Ordinal `#2570` (`SetThreadQueueMergeSetting`): initializes the calling
/// thread's message queue if needed and configures `THREAD_QUEUE_MERGE_FLAGS`
/// (`0` = allow merge, `1` = disable merge) via
/// `win32u::NtUserSetThreadQueueMergeSetting`.
pub(crate) unsafe extern "win64" fn set_thread_queue_merge_setting(tid: u32, flags: u32) -> BOOL {
    let _ = message::current_queue();
    win32u::NtUserSetThreadQueueMergeSetting(tid, flags)
}

/// Ordinal `#2573` (`IsShellFrameWindow`): validates `hwnd` (setting
/// `ERROR_INVALID_PARAMETER` on invalid or destroying windows, returning
/// `FALSE` without changing `LastError` for the desktop window) and returns
/// `TRUE` when `hwnd` is actively paired as a shell frame hosting a live
/// modern app window via `#2568` (`NtUserSetModernAppWindow`).
pub(crate) unsafe extern "win64" fn is_shell_frame_window(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return FALSE;
    }
    if h == window::DESKTOP_HWND {
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    if w.data().destroying {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let app = win32u::NtUserGetModernAppWindow(hwnd);
    if app.is_null() && !window::exists(h) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    (!app.is_null()) as BOOL
}

/// Ordinal `#2575` (`ForceFocusBasedMouseWheelRouting`): normalizes `force` to
/// a boolean and switches the process mouse-wheel routing mode between
/// focus-based (`MOUSEWHEEL_ROUTING_FOCUS = 0`) and cursor-hover hybrid
/// (`MOUSEWHEEL_ROUTING_HYBRID = 1`) via
/// `win32u::NtUserSetProcessMousewheelRoutingMode`.
pub(crate) unsafe extern "win64" fn force_focus_based_mouse_wheel_routing(force: BOOL) -> BOOL {
    let mode = if force != FALSE {
        MOUSEWHEEL_ROUTING_FOCUS
    } else {
        MOUSEWHEEL_ROUTING_HYBRID
    };
    win32u::NtUserSetProcessMousewheelRoutingMode(mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{err, TRUE};
    use crate::user32::{class, cursor, defproc, input, wm, ws, LPARAM, LRESULT, MSG, WPARAM};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::mpsc;

    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
    const WHEEL_DELTA: u32 = 120;

    static LAST_WHEEL_HWND: AtomicUsize = AtomicUsize::new(0);
    static LAST_WHEEL_MSG: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn wheel_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::MOUSEWHEEL || msg == wm::MOUSEHWHEEL {
            LAST_WHEEL_HWND.store(hwnd as usize, Ordering::Release);
            LAST_WHEEL_MSG.store(msg, Ordering::Release);
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe fn make_window(
        name: &str,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        let mut cls_w: Vec<u16> = name.encode_utf16().collect();
        cls_w.push(0);
        let proc_h = crate::user32::register_typed_host_wndproc(wheel_wndproc);
        let mut wc = std::mem::zeroed::<class::WNDCLASSEX>();
        wc.cb_size = std::mem::size_of::<class::WNDCLASSEX>() as u32;
        wc.wndproc = proc_h;
        wc.class_name = cls_w.as_ptr() as usize;
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls_w.as_ptr(),
            cls_w.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn core_window_creation_and_reparent_use_distinct_parent_bits() {
        unsafe {
            let root = make_window("rt_core_root", ws::POPUP, 0, 0, 80, 60, null_mut());
            let child = make_window("rt_core_child", ws::CHILD, 0, 0, 40, 30, root);
            assert_eq!(win32u::NtUserSetCoreWindow(root, 1), 1);
            let leaf = make_window("rt_core_leaf", ws::CHILD, 0, 0, 20, 10, child);
            assert_eq!(window::is_core_window(leaf), 1);
            assert_eq!(window::set_parent(leaf, root), child);
            assert_eq!(window::is_core_window(leaf), 1);
            assert_eq!(window::set_parent(leaf, child), root);
            assert_eq!(window::is_core_window(leaf), 0);
            assert_eq!(window::SetCoreWindow(root, 0), 1);
            assert_eq!(window::is_core_window(child), 0);
            assert_ne!(window::DestroyWindow(root), 0);
            assert_eq!(window::is_core_window(leaf), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        }
    }

    #[test]
    fn private_ordinals_resolve_strictly_by_ordinal() {
        let dll = "user32.dll";
        for (slot, name, expected) in [
            (
                2570u16,
                "SetThreadQueueMergeSetting",
                set_thread_queue_merge_setting as *const (),
            ),
            (
                2573,
                "IsShellFrameWindow",
                is_shell_frame_window as *const (),
            ),
            (
                2575,
                "ForceFocusBasedMouseWheelRouting",
                force_focus_based_mouse_wheel_routing as *const (),
            ),
        ] {
            assert_eq!(
                crate::lookup_ordinal(dll, slot),
                Some(expected),
                "ordinal #{slot} ({name}) must resolve to u_focus"
            );
            assert!(
                crate::lookup(dll, name).is_none(),
                "{name} must stay out of user32 named export table"
            );
            assert!(
                crate::lookup(dll, &format!("#{slot}")).is_none(),
                "#{slot} must not resolve via name lookup"
            );
        }
    }

    #[test]
    fn set_thread_queue_merge_setting_enforces_attach_and_validates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let caller = message::current_queue().tid;
            let (ready_tx, ready_rx) = mpsc::channel();
            let (stop_tx, stop_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                ready_tx.send(message::current_queue().tid).unwrap();
                stop_rx.recv().unwrap();
            });
            let other = ready_rx.recv().unwrap();

            // Invalid flags and unknown TID fail with ERROR_INVALID_PARAMETER.
            crate::teb::set_last_error(0);
            assert_eq!(set_thread_queue_merge_setting(0, 2), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            crate::teb::set_last_error(0);
            assert_eq!(set_thread_queue_merge_setting(0, 0x8000_0000), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            crate::teb::set_last_error(0);
            assert_eq!(set_thread_queue_merge_setting(0x7FFF_FFFE, 1), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Disabling merge on calling thread (tid == 0) blocks AttachThreadInput.
            assert_eq!(set_thread_queue_merge_setting(0, 1), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Re-enabling merge on calling thread allows AttachThreadInput.
            assert_eq!(set_thread_queue_merge_setting(0, 0), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, FALSE), TRUE);

            // Explicit target TID also blocks and re-enables AttachThreadInput.
            assert_eq!(set_thread_queue_merge_setting(other, 1), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(set_thread_queue_merge_setting(other, 0), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, FALSE), TRUE);

            stop_tx.send(()).unwrap();
            worker.join().unwrap();
        }
    }

    #[test]
    fn is_shell_frame_window_tracks_modern_app_pairing_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Invalid handles set ERROR_INVALID_PARAMETER (0x57).
            crate::teb::set_last_error(0);
            assert_eq!(is_shell_frame_window(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            crate::teb::set_last_error(0);
            assert_eq!(is_shell_frame_window(0xDEADusize as HWND), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Desktop handle is valid and not a shell frame; LastError stays unchanged.
            let desktop = window::GetDesktopWindow();
            crate::teb::set_last_error(0x2468);
            assert_eq!(is_shell_frame_window(desktop), FALSE);
            assert_eq!(crate::teb::last_error(), 0x2468);

            let frame = make_window("rt_u_focus_frame", ws::POPUP, 10, 10, 120, 80, null_mut());
            let app = make_window("rt_u_focus_app", ws::POPUP, 20, 20, 100, 60, null_mut());
            let child = make_window("rt_u_focus_child", ws::CHILD, 4, 4, 40, 20, frame);

            crate::teb::set_last_error(0x1357);
            assert_eq!(is_shell_frame_window(frame), FALSE);
            assert_eq!(is_shell_frame_window(app), FALSE);
            assert_eq!(is_shell_frame_window(child), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1357);

            // Pairing via #2568 marks frame (and only frame) as a shell frame window.
            assert_eq!(win32u::NtUserSetModernAppWindow(frame, app), TRUE);
            crate::teb::set_last_error(0x1357);
            assert_eq!(is_shell_frame_window(frame), TRUE);
            assert_eq!(is_shell_frame_window(app), FALSE);
            assert_eq!(is_shell_frame_window(child), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1357);

            // Clearing via #2568 restores FALSE.
            assert_eq!(win32u::NtUserSetModernAppWindow(frame, null_mut()), TRUE);
            crate::teb::set_last_error(0x1357);
            assert_eq!(is_shell_frame_window(frame), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1357);

            // Destroying the paired app window automatically prunes the frame association.
            assert_eq!(win32u::NtUserSetModernAppWindow(frame, app), TRUE);
            assert_eq!(is_shell_frame_window(frame), TRUE);
            assert_eq!(window::DestroyWindow(app), TRUE);
            crate::teb::set_last_error(0x1357);
            assert_eq!(is_shell_frame_window(frame), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1357);

            crate::teb::set_last_error(0);
            assert_eq!(is_shell_frame_window(app), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(window::DestroyWindow(child), TRUE);
            assert_eq!(window::DestroyWindow(frame), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(is_shell_frame_window(frame), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        }
    }

    #[test]
    fn force_focus_based_mouse_wheel_routing_switches_wheel_delivery() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w1 = make_window(
                "rt_u_focus_w1",
                ws::POPUP | ws::VISIBLE,
                20,
                20,
                120,
                80,
                null_mut(),
            );
            let w2 = make_window(
                "rt_u_focus_w2",
                ws::POPUP | ws::VISIBLE,
                220,
                20,
                120,
                80,
                null_mut(),
            );
            let _ = input::SetFocus(w1);
            assert_eq!(cursor::SetCursorPos(260, 50), TRUE);

            let mut m = MSG::default();
            while message::PeekMessageW(
                &mut m,
                null_mut(),
                wm::MOUSEWHEEL,
                wm::MOUSEHWHEEL,
                message::PM_REMOVE,
            ) != FALSE
            {}

            // FALSE restores hover/cursor routing -> wheel goes to w2 under cursor.
            assert_eq!(force_focus_based_mouse_wheel_routing(FALSE), TRUE);
            LAST_WHEEL_HWND.store(0, Ordering::Release);
            LAST_WHEEL_MSG.store(0, Ordering::Release);
            assert!(input::inject::mouse(
                0,
                0,
                WHEEL_DELTA,
                MOUSEEVENTF_WHEEL,
                0,
                0
            ));
            assert_eq!(
                message::PeekMessageW(
                    &mut m,
                    null_mut(),
                    wm::MOUSEWHEEL,
                    wm::MOUSEWHEEL,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(LAST_WHEEL_HWND.load(Ordering::Acquire), w2 as usize);
            assert_eq!(LAST_WHEEL_MSG.load(Ordering::Acquire), wm::MOUSEWHEEL);

            // TRUE forces focus routing -> wheel goes to focused w1.
            assert_eq!(force_focus_based_mouse_wheel_routing(TRUE), TRUE);
            LAST_WHEEL_HWND.store(0, Ordering::Release);
            LAST_WHEEL_MSG.store(0, Ordering::Release);
            assert!(input::inject::mouse(
                0,
                0,
                WHEEL_DELTA,
                MOUSEEVENTF_WHEEL,
                0,
                0
            ));
            assert_eq!(
                message::PeekMessageW(
                    &mut m,
                    null_mut(),
                    wm::MOUSEWHEEL,
                    wm::MOUSEWHEEL,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(LAST_WHEEL_HWND.load(Ordering::Acquire), w1 as usize);
            assert_eq!(LAST_WHEEL_MSG.load(Ordering::Acquire), wm::MOUSEWHEEL);

            // Interop with #2657 and non-1 truthy BOOL normalization (-1 / 42).
            assert_eq!(win32u::NtUserSetProcessMousewheelRoutingMode(2), TRUE);
            assert_eq!(force_focus_based_mouse_wheel_routing(-1), TRUE);
            LAST_WHEEL_HWND.store(0, Ordering::Release);
            LAST_WHEEL_MSG.store(0, Ordering::Release);
            assert!(input::inject::mouse(
                0,
                0,
                WHEEL_DELTA,
                MOUSEEVENTF_HWHEEL,
                0,
                0
            ));
            assert_eq!(
                message::PeekMessageW(
                    &mut m,
                    null_mut(),
                    wm::MOUSEHWHEEL,
                    wm::MOUSEHWHEEL,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(LAST_WHEEL_HWND.load(Ordering::Acquire), w1 as usize);
            assert_eq!(LAST_WHEEL_MSG.load(Ordering::Acquire), wm::MOUSEHWHEEL);

            // FALSE switches horizontal wheel back to hovered w2.
            assert_eq!(force_focus_based_mouse_wheel_routing(FALSE), TRUE);
            LAST_WHEEL_HWND.store(0, Ordering::Release);
            LAST_WHEEL_MSG.store(0, Ordering::Release);
            assert!(input::inject::mouse(
                0,
                0,
                WHEEL_DELTA,
                MOUSEEVENTF_HWHEEL,
                0,
                0
            ));
            assert_eq!(
                message::PeekMessageW(
                    &mut m,
                    null_mut(),
                    wm::MOUSEHWHEEL,
                    wm::MOUSEHWHEEL,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(LAST_WHEEL_HWND.load(Ordering::Acquire), w2 as usize);
            assert_eq!(LAST_WHEEL_MSG.load(Ordering::Acquire), wm::MOUSEHWHEEL);

            // Restore default focus routing mode for subsequent tests.
            assert_eq!(force_focus_based_mouse_wheel_routing(TRUE), TRUE);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
    }
}
