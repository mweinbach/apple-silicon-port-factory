//! Private ordinal-only USER32 window navigation, enumeration, and cursor
//! clipping helpers (`user32.dll` ordinals `#2523`–`#2527`, `#2534`).
//!
//! # Verified Win64 ABI and behavior evidence
//! Inspected read-only from Microsoft x64 `user32.dll` (`10.0.26100`,
//! ImageBase `0x180000000`) and its matching public PDB RVA map (`user.map`):
//! - `#2523` (`0x7cc0`) `InternalGetWindow(HWND hWnd, UINT uCmd) -> HWND`:
//!   validates `hWnd` (`ERROR_INVALID_WINDOW_HANDLE = 0x578` on failure) and
//!   calls `_GetWindow(pwnd, uCmd, fHideImmersive = 0)` (`0x80d0`). Returns
//!   `NULL` without changing last error when `hWnd` is the desktop window and
//!   `uCmd != GW_CHILD`. Sets `ERROR_INVALID_GW_COMMAND = 0x5a3` (1443) for
//!   unknown commands on non-desktop windows. Unlike public `GetWindow`
//!   (`fHideImmersive = 1`), does not filter windows by Z-order band.
//! - `#2524` (`0x760d0`) `InternalEnumWindows(WNDENUMPROC lpfn, LPARAM lParam) -> BOOL`:
//!   dispatches to the shared enum worker (`0x38b70`) with
//!   `(hDesktop = NULL, hwnd = NULL, idThread = 0, bEnumChild = FALSE, bHideImmersive = FALSE)`.
//! - `#2525` (`0x38ad0`) `InternalEnumChildWindows(HWND hWndParent, WNDENUMPROC lpfn, LPARAM lParam) -> BOOL`:
//!   dispatches to `0x38b70` with
//!   `(hDesktop = NULL, hwnd = hWndParent, idThread = 0, bEnumChild = TRUE, bHideImmersive = FALSE)`.
//! - `#2526` (`0x760a0`) `InternalEnumThreadWindows(DWORD dwThreadId, WNDENUMPROC lpfn, LPARAM lParam) -> BOOL`:
//!   dispatches to `0x38b70` with
//!   `(hDesktop = NULL, hwnd = NULL, idThread = dwThreadId, bEnumChild = FALSE, bHideImmersive = FALSE)`.
//! - `#2527` (`0x38aa0`) `InternalEnumDesktopWindows(HDESK hDesktop, WNDENUMPROC lpfn, LPARAM lParam) -> BOOL`:
//!   dispatches to `0x38b70` with
//!   `(hDesktop = hDesktop, hwnd = NULL, idThread = 0, bEnumChild = FALSE, bHideImmersive = FALSE)`.
//! - `#2534` (`0x3b3b0`) `InternalClipCursor(HWND hWnd, BOOL fClip, const RECT *lpRect) -> BOOL`:
//!   queries `GetWindowThreadProcessId(hWnd, &pid)` and compares `pid` against
//!   `GetCurrentThreadId()` (non-fatal `ERROR_ACCESS_DENIED`), sets non-fatal
//!   `ERROR_INVALID_PARAMETER` when `!fClip && lpRect != NULL`, resolves
//!   `GetWindowRect(hWnd, &rc)` when `fClip && lpRect == NULL` (falling back
//!   to `NULL` if `GetWindowRect` fails), and delegates to `NtUserLockCursor`.
//!
//! All six entry points are declared `pub(crate)` so `build.rs` keeps them out
//! of USER32's named export table; parent wires them in `user32::EXTRA_EXPORTS`
//! and `user32::ORDINALS` strictly under `#2523`–`#2527` and `#2534`.

use super::{cursor, e, misc, set_error, window, LPARAM, RECT};
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use std::collections::HashSet;
use std::ptr::{null, null_mut};

const GW_HWNDFIRST: u32 = 0;
const GW_HWNDLAST: u32 = 1;
const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GW_OWNER: u32 = 4;
const GW_CHILD: u32 = 5;
const GW_ENABLEDPOPUP: u32 = 6;
const ERROR_INVALID_GW_COMMAND: u32 = 1443; // 0x05A3

fn is_layout_child(parent: usize) -> bool {
    parent != 0 && parent != window::DESKTOP_HWND
}

fn siblings_of(hwnd: usize) -> Vec<usize> {
    let Some(w) = window::get(hwnd) else {
        return Vec::new();
    };
    let (message_only, parent) = {
        let d = w.data();
        (d.message_only, d.parent)
    };
    if message_only {
        window::message_only_windows()
    } else if is_layout_child(parent) {
        window::children_of(parent)
    } else {
        window::top_level_windows()
    }
}

fn desktop_descendants() -> Vec<usize> {
    let mut result = Vec::new();
    let mut seen = HashSet::from([window::DESKTOP_HWND]);
    let mut pending = window::top_level_windows();
    pending.reverse();
    while let Some(hwnd) = pending.pop() {
        if seen.insert(hwnd) {
            result.push(hwnd);
            pending.extend(window::children_of(hwnd).into_iter().rev());
        }
    }
    result
}

unsafe fn invoke_enum(handles: &[usize], callback: usize, lparam: LPARAM) -> BOOL {
    for &h in handles {
        // Re-validate each snapshotted HWND before calling guest code so
        // windows destroyed during an earlier callback invocation are skipped.
        if !window::exists(h) {
            continue;
        }
        if crate::call_guest8(callback, h as u64, lparam as u64, 0, 0, 0, 0, 0, 0) as BOOL == FALSE
        {
            return FALSE;
        }
    }
    TRUE
}

/// Ordinal `#2523` (`InternalGetWindow`): Z-order and relationship query
/// without immersive-band filtering (`fHideImmersive = 0`).
pub(crate) unsafe extern "win64" fn internal_get_window(hwnd: HWND, cmd: u32) -> HWND {
    let h = hwnd as usize;
    if !window::desktop_handle_allowed(h) {
        return null_mut();
    }
    if h != window::DESKTOP_HWND && !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    if h == window::DESKTOP_HWND {
        return if cmd == GW_CHILD {
            window::top_level_windows().first().copied().unwrap_or(0) as HWND
        } else {
            null_mut()
        };
    }
    let result = match cmd {
        GW_CHILD => window::children_of(h).first().copied(),
        GW_OWNER => window::get(h).map(|w| w.data().owner).filter(|&o| o != 0),
        GW_ENABLEDPOPUP => {
            let is_top = window::get(h).is_some_and(|w| {
                let d = w.data();
                !is_layout_child(d.parent) && !d.message_only
            });
            if !is_top {
                return null_mut();
            }
            window::top_level_windows().into_iter().find(|&candidate| {
                window::get(candidate).is_some_and(|w| {
                    let d = w.data();
                    d.owner == h && d.visible && d.enabled && !d.destroying
                })
            })
        }
        GW_HWNDFIRST => siblings_of(h).first().copied(),
        GW_HWNDLAST => siblings_of(h).last().copied(),
        GW_HWNDNEXT | GW_HWNDPREV => {
            let s = siblings_of(h);
            s.iter().position(|&x| x == h).and_then(|i| {
                if cmd == GW_HWNDNEXT {
                    s.get(i + 1).copied()
                } else {
                    i.checked_sub(1).and_then(|p| s.get(p).copied())
                }
            })
        }
        _ => {
            set_error(ERROR_INVALID_GW_COMMAND);
            None
        }
    };
    result.unwrap_or(0) as HWND
}

/// Ordinal `#2524` (`InternalEnumWindows`): enumerates all guest top-level
/// windows in Z-order without immersive-band filtering.
pub(crate) unsafe extern "win64" fn internal_enum_windows(callback: usize, lparam: LPARAM) -> BOOL {
    if callback == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let handles = window::top_level_windows();
    invoke_enum(&handles, callback, lparam)
}

/// Ordinal `#2525` (`InternalEnumChildWindows`): enumerates descendant windows
/// of `parent` (or top-level windows when `parent` is null) without
/// immersive-band filtering.
pub(crate) unsafe extern "win64" fn internal_enum_child_windows(
    parent: HWND,
    callback: usize,
    lparam: LPARAM,
) -> BOOL {
    let p = parent as usize;
    if p == 0 {
        return internal_enum_windows(callback, lparam);
    }
    if p == window::DESKTOP_HWND {
        if !window::desktop_handle_allowed(p) {
            return FALSE;
        }
        if callback == 0 {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        let handles = desktop_descendants();
        return invoke_enum(&handles, callback, lparam);
    }
    if !window::exists(p) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if callback == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let handles = misc::descendant_windows(p);
    invoke_enum(&handles, callback, lparam)
}

/// Ordinal `#2526` (`InternalEnumThreadWindows`): enumerates top-level windows
/// belonging to `tid` (or all top-level windows when `tid == 0`) without
/// immersive-band filtering.
pub(crate) unsafe extern "win64" fn internal_enum_thread_windows(
    tid: u32,
    callback: usize,
    lparam: LPARAM,
) -> BOOL {
    if callback == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut handles = window::top_level_windows();
    if tid != 0 {
        handles.retain(|&h| window::get(h).is_some_and(|w| w.tid == tid));
    }
    invoke_enum(&handles, callback, lparam)
}

/// Ordinal `#2527` (`InternalEnumDesktopWindows`): enumerates top-level
/// windows on `desktop` (or the default interactive desktop when `desktop == 0`)
/// without immersive-band filtering.
pub(crate) unsafe extern "win64" fn internal_enum_desktop_windows(
    desktop: usize,
    callback: usize,
    lparam: LPARAM,
) -> BOOL {
    if desktop != 0 {
        match misc::station::desktop_has_windows(desktop) {
            Ok(true) => {}
            Ok(false) => {
                if callback == 0 {
                    set_error(e::INVALID_PARAMETER);
                    return FALSE;
                }
                return TRUE;
            }
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        }
    }
    internal_enum_windows(callback, lparam)
}

/// Ordinal `#2534` (`InternalClipCursor`): confines or releases the guest
/// cursor through `NtUserLockCursor`, falling back to `GetWindowRect(hwnd)`
/// when `clip != FALSE` and `rect` is null.
pub(crate) unsafe extern "win64" fn internal_clip_cursor(
    hwnd: HWND,
    clip: BOOL,
    rect: *const RECT,
) -> BOOL {
    let mut pid: u32 = 0;
    let _ = window::GetWindowThreadProcessId(hwnd, &mut pid);
    if crate::teb::thread_id() != pid {
        set_error(err::ERROR_ACCESS_DENIED);
    }
    if clip == FALSE && !rect.is_null() {
        set_error(e::INVALID_PARAMETER);
    }
    if clip != FALSE && rect.is_null() {
        let mut rc = RECT::default();
        if window::GetWindowRect(hwnd, &mut rc) != FALSE {
            return cursor::ClipCursor(&rc);
        }
        return crate::misc::win32u::NtUserLockCursor(null());
    }
    crate::misc::win32u::NtUserLockCursor(rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::ws;
    use std::sync::{mpsc, Mutex, OnceLock};

    const STATIC_CLS: [u16; 7] = [
        b'S' as u16,
        b'T' as u16,
        b'A' as u16,
        b'T' as u16,
        b'I' as u16,
        b'C' as u16,
        0,
    ];

    unsafe fn make_window(style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND) -> HWND {
        window::CreateWindowExW(
            0,
            STATIC_CLS.as_ptr(),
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

    #[derive(Default)]
    struct EnumLog {
        seen: Vec<(usize, isize)>,
        stop_after: Option<usize>,
        destroy_on_first: usize,
    }

    fn enum_log() -> &'static Mutex<EnumLog> {
        static LOG: OnceLock<Mutex<EnumLog>> = OnceLock::new();
        LOG.get_or_init(|| Mutex::new(EnumLog::default()))
    }

    unsafe fn test_enum_dispatcher(
        _va: u64,
        rcx: u64,
        rdx: u64,
        _r8: u64,
        _r9: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let (stop, to_destroy) = {
            let mut log = enum_log().lock().unwrap_or_else(|e| e.into_inner());
            log.seen.push((rcx as usize, rdx as isize));
            let destroy = if log.seen.len() == 1 {
                let h = log.destroy_on_first;
                log.destroy_on_first = 0;
                h
            } else {
                0
            };
            let stop = log.stop_after.is_some_and(|n| log.seen.len() >= n);
            (stop, destroy)
        };
        if to_destroy != 0 {
            let _ = window::DestroyWindow(to_destroy as HWND);
        }
        if stop {
            0
        } else {
            1
        }
    }

    fn reset_enum_log(stop_after: Option<usize>, destroy_on_first: usize) {
        let mut log = enum_log().lock().unwrap_or_else(|e| e.into_inner());
        log.seen.clear();
        log.stop_after = stop_after;
        log.destroy_on_first = destroy_on_first;
    }

    fn snapshot_seen() -> Vec<(usize, isize)> {
        enum_log()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .seen
            .clone()
    }

    #[test]
    fn private_ordinals_resolve_strictly_by_ordinal() {
        let dll = "user32.dll";
        for (slot, name, expected) in [
            (
                2523u16,
                "InternalGetWindow",
                internal_get_window as *const (),
            ),
            (
                2524,
                "InternalEnumWindows",
                internal_enum_windows as *const (),
            ),
            (
                2525,
                "InternalEnumChildWindows",
                internal_enum_child_windows as *const (),
            ),
            (
                2526,
                "InternalEnumThreadWindows",
                internal_enum_thread_windows as *const (),
            ),
            (
                2527,
                "InternalEnumDesktopWindows",
                internal_enum_desktop_windows as *const (),
            ),
            (
                2534,
                "InternalClipCursor",
                internal_clip_cursor as *const (),
            ),
        ] {
            assert_eq!(
                crate::lookup_ordinal(dll, slot),
                Some(expected),
                "ordinal #{slot} ({name}) must resolve to u_enum"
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
    fn internal_get_window_navigation_bands_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            // Negative handles.
            crate::teb::set_last_error(0);
            assert!(internal_get_window(null_mut(), GW_HWNDNEXT).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            crate::teb::set_last_error(0);
            assert!(internal_get_window(0xDEADusize as HWND, GW_CHILD).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let desktop = window::GetDesktopWindow();
            let w1 = make_window(ws::POPUP | ws::VISIBLE, 10, 10, 200, 140, null_mut());
            let w2 = make_window(ws::POPUP | ws::VISIBLE, 30, 30, 200, 140, null_mut());
            let popup = make_window(ws::POPUP | ws::VISIBLE, 40, 40, 80, 60, w1);
            let c1 = make_window(ws::CHILD | ws::VISIBLE, 5, 5, 50, 40, w1);
            let c2 = make_window(ws::CHILD | ws::VISIBLE, 60, 5, 50, 40, w1);
            let gc1 = make_window(ws::CHILD | ws::VISIBLE, 2, 2, 20, 20, c1);
            let m1 = make_window(ws::POPUP, 0, 0, 10, 10, window::HWND_MESSAGE as HWND);
            let m2 = make_window(ws::POPUP, 0, 0, 10, 10, window::HWND_MESSAGE as HWND);
            assert!(
                !w1.is_null()
                    && !w2.is_null()
                    && !popup.is_null()
                    && !c1.is_null()
                    && !c2.is_null()
                    && !gc1.is_null()
                    && !m1.is_null()
                    && !m2.is_null()
            );

            // Non-desktop Z-order band (ZBID_IMMERSIVE_MOGO = 4) must remain visible to InternalGetWindow.
            window::get(w2 as usize).unwrap().data().window_band = 4;

            // Desktop special case: GW_CHILD returns top-most window; other cmds return NULL without setting error.
            let top = internal_get_window(desktop, GW_CHILD);
            assert!(!top.is_null());
            crate::teb::set_last_error(0x4321);
            assert!(internal_get_window(desktop, GW_HWNDNEXT).is_null());
            assert!(internal_get_window(desktop, 99).is_null());
            assert_eq!(crate::teb::last_error(), 0x4321);

            // Child & grandchild navigation.
            assert_eq!(internal_get_window(w1, GW_CHILD), c1);
            assert_eq!(internal_get_window(c1, GW_CHILD), gc1);
            assert!(internal_get_window(gc1, GW_CHILD).is_null());
            assert_eq!(internal_get_window(c1, GW_HWNDFIRST), c1);
            assert_eq!(internal_get_window(c1, GW_HWNDLAST), c2);
            assert_eq!(internal_get_window(c1, GW_HWNDNEXT), c2);
            assert!(internal_get_window(c1, GW_HWNDPREV).is_null());
            assert_eq!(internal_get_window(c2, GW_HWNDPREV), c1);
            assert!(internal_get_window(c2, GW_HWNDNEXT).is_null());

            // Top-level sibling walk must include w2 despite non-desktop band.
            let mut visited = Vec::new();
            let mut cur = internal_get_window(w1, GW_HWNDFIRST);
            while !cur.is_null() && visited.len() < 64 {
                visited.push(cur);
                cur = internal_get_window(cur, GW_HWNDNEXT);
            }
            assert!(visited.contains(&w1));
            assert!(visited.contains(&w2));
            assert!(visited.contains(&popup));
            assert!(!visited.contains(&c1));
            assert!(!visited.contains(&m1));
            assert_eq!(
                internal_get_window(w1, GW_HWNDLAST),
                *visited.last().unwrap()
            );

            // Message-only siblings stay in message-only chain.
            assert_eq!(internal_get_window(m1, GW_HWNDNEXT), m2);
            assert_eq!(internal_get_window(m2, GW_HWNDPREV), m1);

            // Owner and enabled popup queries.
            assert_eq!(internal_get_window(popup, GW_OWNER), w1);
            assert!(internal_get_window(w1, GW_OWNER).is_null());
            assert_eq!(internal_get_window(w1, GW_ENABLEDPOPUP), popup);
            assert!(internal_get_window(c1, GW_ENABLEDPOPUP).is_null());
            let _ = window::EnableWindow(popup, FALSE);
            assert!(internal_get_window(w1, GW_ENABLEDPOPUP).is_null());
            let _ = window::EnableWindow(popup, TRUE);
            assert_eq!(internal_get_window(w1, GW_ENABLEDPOPUP), popup);
            let _ = window::ShowWindow(popup, 0 /* SW_HIDE */);
            assert!(internal_get_window(w1, GW_ENABLEDPOPUP).is_null());

            // Invalid GW_* command on non-desktop window sets ERROR_INVALID_GW_COMMAND (1443).
            crate::teb::set_last_error(0);
            assert!(internal_get_window(w1, 7).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_GW_COMMAND);

            for h in [gc1, c2, c1, popup, m2, m1, w2, w1] {
                assert_eq!(window::DestroyWindow(h), TRUE);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn internal_enum_apis_cover_positive_stop_revalidation_and_negative() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let _disp = crate::tests::install_test_guest_dispatcher(Some(test_enum_dispatcher));
            const CB: usize = 0x1234_0000;
            const TAG: LPARAM = 0x55AA_1234;

            let w1 = make_window(ws::POPUP | ws::VISIBLE, 10, 10, 120, 80, null_mut());
            let w2 = make_window(ws::POPUP | ws::VISIBLE, 20, 20, 120, 80, null_mut());
            let c1 = make_window(ws::CHILD | ws::VISIBLE, 2, 2, 40, 30, w1);
            let gc1 = make_window(ws::CHILD | ws::VISIBLE, 2, 2, 16, 16, c1);
            let c2 = make_window(ws::CHILD | ws::VISIBLE, 50, 2, 40, 30, w1);
            let m1 = make_window(ws::POPUP, 0, 0, 10, 10, window::HWND_MESSAGE as HWND);
            assert!(
                !w1.is_null()
                    && !w2.is_null()
                    && !c1.is_null()
                    && !gc1.is_null()
                    && !c2.is_null()
                    && !m1.is_null()
            );
            window::get(w2 as usize).unwrap().data().window_band = 4;

            // 1. InternalEnumWindows: includes immersive-band w2, excludes child/message-only, passes lParam.
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_windows(CB, TAG), TRUE);
            let seen = snapshot_seen();
            assert!(seen.contains(&(w1 as usize, TAG)));
            assert!(seen.contains(&(w2 as usize, TAG)));
            assert!(!seen
                .iter()
                .any(|&(h, _)| h == c1 as usize || h == m1 as usize));

            // Early stop returns FALSE.
            reset_enum_log(Some(1), 0);
            assert_eq!(internal_enum_windows(CB, TAG), FALSE);
            assert_eq!(snapshot_seen().len(), 1);

            // Null callback fails with ERROR_INVALID_PARAMETER.
            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_windows(0, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 2. InternalEnumChildWindows: preorder descendants, desktop/null parent, childless, errors.
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_child_windows(w1, CB, TAG), TRUE);
            let kids: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert_eq!(kids, vec![c1 as usize, gc1 as usize, c2 as usize]);

            reset_enum_log(Some(2), 0);
            assert_eq!(internal_enum_child_windows(w1, CB, TAG), FALSE);
            assert_eq!(snapshot_seen().len(), 2);

            reset_enum_log(None, 0);
            assert_eq!(internal_enum_child_windows(w2, CB, TAG), TRUE);
            assert!(snapshot_seen().is_empty());

            reset_enum_log(None, 0);
            assert_eq!(internal_enum_child_windows(null_mut(), CB, TAG), TRUE);
            let top_via_null: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert!(top_via_null.contains(&(w1 as usize)));
            assert!(!top_via_null.contains(&(c1 as usize)));

            reset_enum_log(None, 0);
            assert_eq!(
                internal_enum_child_windows(window::GetDesktopWindow(), CB, TAG),
                TRUE
            );
            let desk_all: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert!(desk_all.contains(&(w1 as usize)));
            assert!(desk_all.contains(&(gc1 as usize)));

            crate::teb::set_last_error(0);
            assert_eq!(
                internal_enum_child_windows(0xDEADusize as HWND, CB, TAG),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_child_windows(w1, 0, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 3. InternalEnumThreadWindows: separates main vs worker thread windows.
            let (tx_ready, rx_ready) = mpsc::channel::<(u32, usize)>();
            let (tx_done, rx_done) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let tid = crate::teb::thread_id();
                // Showing the popup would synchronously deactivate the owner's
                // window while that thread waits for tx_ready without pumping.
                let tw = make_window(ws::POPUP, 50, 50, 90, 60, null_mut());
                tx_ready.send((tid, tw as usize)).unwrap();
                rx_done.recv().unwrap();
                assert_eq!(window::DestroyWindow(tw), TRUE);
            });
            let (worker_tid, worker_hwnd) = rx_ready.recv().unwrap();
            let my_tid = crate::teb::thread_id();
            assert_ne!(worker_tid, my_tid);
            assert_ne!(worker_hwnd, 0);

            reset_enum_log(None, 0);
            assert_eq!(internal_enum_thread_windows(my_tid, CB, TAG), TRUE);
            let my_wins: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert!(my_wins.contains(&(w1 as usize)));
            assert!(my_wins.contains(&(w2 as usize)));
            assert!(!my_wins.contains(&worker_hwnd));
            assert!(!my_wins.contains(&(m1 as usize)));

            reset_enum_log(None, 0);
            assert_eq!(internal_enum_thread_windows(worker_tid, CB, TAG), TRUE);
            let w_wins: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert_eq!(w_wins, vec![worker_hwnd]);

            // tid == 0 enumerates all top-level windows across threads.
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_thread_windows(0, CB, TAG), TRUE);
            let all_wins: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert!(all_wins.contains(&(w1 as usize)));
            assert!(all_wins.contains(&worker_hwnd));

            // Unknown non-zero thread has zero windows and succeeds.
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_thread_windows(0x7FFF_FFFE, CB, TAG), TRUE);
            assert!(snapshot_seen().is_empty());

            // Early stop and null callback.
            reset_enum_log(Some(1), 0);
            assert_eq!(internal_enum_thread_windows(my_tid, CB, TAG), FALSE);
            assert_eq!(snapshot_seen().len(), 1);
            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_thread_windows(my_tid, 0, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            tx_done.send(()).unwrap();
            worker.join().unwrap();

            // 4. InternalEnumDesktopWindows: interactive, inactive, no-read, invalid handles.
            let cur_desk = misc::station::GetThreadDesktop(my_tid);
            assert_ne!(cur_desk, 0);
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_desktop_windows(cur_desk, CB, TAG), TRUE);
            let d_wins: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert!(d_wins.contains(&(w1 as usize)));
            assert!(d_wins.contains(&(w2 as usize)));

            let inactive_name = crate::strings::to_wide_z("UEnumInactiveDesk");
            let inactive = misc::station::CreateDesktopW(
                inactive_name.as_ptr(),
                null(),
                null(),
                0,
                0x000F_01FF, // DESKTOP_ALL
                null(),
            );
            assert_ne!(inactive, 0);
            reset_enum_log(None, 0);
            assert_eq!(internal_enum_desktop_windows(inactive, CB, TAG), TRUE);
            assert!(snapshot_seen().is_empty());

            // OpenDesktop adds READOBJECTS and WRITEOBJECTS. CreateDesktop
            // preserves the requested CREATEWINDOW | WRITEOBJECTS rights.
            let no_read = misc::station::CreateDesktopW(
                inactive_name.as_ptr(),
                null(),
                null(),
                0,
                0x82,
                null(),
            );
            assert_ne!(no_read, 0);
            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_desktop_windows(no_read, CB, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(misc::station::CloseDesktop(no_read), TRUE);
            assert_eq!(misc::station::CloseDesktop(inactive), TRUE);

            // Invalid handle and window station handle both fail with ERROR_INVALID_HANDLE.
            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_desktop_windows(0xDEAD, CB, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let winsta = misc::station::GetProcessWindowStation();
            assert_ne!(winsta, 0);
            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_desktop_windows(winsta, CB, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            crate::teb::set_last_error(0);
            assert_eq!(internal_enum_desktop_windows(0, 0, TAG), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 5. Re-validation skips a window destroyed mid-enumeration.
            reset_enum_log(None, c2 as usize);
            assert_eq!(internal_enum_child_windows(w1, CB, TAG), TRUE);
            let live_kids: Vec<usize> = snapshot_seen().into_iter().map(|(h, _)| h).collect();
            assert_eq!(live_kids, vec![c1 as usize, gc1 as usize]);

            for h in [gc1, c1, m1, w2, w1] {
                assert_eq!(window::DestroyWindow(h), TRUE);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn internal_clip_cursor_window_rect_custom_rect_unlock_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let _ = cursor::ClipCursor(null());
            let vs = misc::virtual_screen();
            let w = make_window(ws::POPUP | ws::VISIBLE, 25, 35, 160, 110, null_mut());
            assert!(!w.is_null());

            let mut wrect = RECT::default();
            assert_eq!(window::GetWindowRect(w, &mut wrect), TRUE);

            // fClip = TRUE, lpRect = NULL -> confines cursor to hwnd's screen rect.
            assert_eq!(internal_clip_cursor(w, TRUE, null()), TRUE);
            let mut got = RECT::default();
            assert_eq!(cursor::GetClipCursor(&mut got), TRUE);
            assert_eq!(got, wrect.intersect(&vs).unwrap_or(wrect));

            // fClip = TRUE, explicit unaligned lpRect -> confines cursor to custom rect.
            let custom = RECT::new(12, 18, 112, 118);
            let mut raw = [0u8; std::mem::size_of::<RECT>() + 3];
            let unaligned = raw.as_mut_ptr().add(1).cast::<RECT>();
            unaligned.write_unaligned(custom);
            assert_eq!(internal_clip_cursor(w, TRUE, unaligned), TRUE);
            assert_eq!(cursor::GetClipCursor(&mut got), TRUE);
            assert_eq!(got, custom.intersect(&vs).unwrap_or(custom));

            // fClip = FALSE, lpRect = NULL -> releases confinement back to virtual screen.
            assert_eq!(internal_clip_cursor(w, FALSE, null()), TRUE);
            assert_eq!(cursor::GetClipCursor(&mut got), TRUE);
            assert_eq!(got, vs);

            // Negative: fClip = FALSE with non-null rect records ERROR_INVALID_PARAMETER.
            crate::teb::set_last_error(0);
            assert_eq!(internal_clip_cursor(w, FALSE, &custom), TRUE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Negative: inverted rect fails with ERROR_INVALID_PARAMETER.
            let inverted = RECT::new(200, 10, 50, 100);
            crate::teb::set_last_error(0);
            assert_eq!(internal_clip_cursor(w, TRUE, &inverted), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Negative: unreadable guest pointer fails with ERROR_NOACCESS.
            crate::teb::set_last_error(0);
            assert_eq!(
                internal_clip_cursor(w, TRUE, 0x10usize as *const RECT),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            // Negative: invalid HWND with fClip = TRUE, lpRect = NULL records
            // ERROR_INVALID_WINDOW_HANDLE from GetWindowRect and falls back to unlock.
            assert_eq!(internal_clip_cursor(w, TRUE, &custom), TRUE);
            crate::teb::set_last_error(0);
            assert_eq!(
                internal_clip_cursor(0xDEADusize as HWND, TRUE, null()),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(cursor::GetClipCursor(&mut got), TRUE);
            assert_eq!(got, vs);

            assert_eq!(cursor::ClipCursor(null()), TRUE);
            assert_eq!(window::DestroyWindow(w), TRUE);
        })
        .join()
        .unwrap();
    }
}
