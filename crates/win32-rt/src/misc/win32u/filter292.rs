//! Guest-local Win64 `win32u.dll` activation-filter syscall and its real
//! desktop minimize-activation consumer (`win32u::filter292`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserSetActivationFilter(hwnd: HWND, flags: u32) -> BOOL`:
//!   IAM-gated desktop activation-filter list mutator (`_SetActivationFilter` /
//!   `_FindActivationFilterWindow`). Enforces `IAMThreadAccessGranted(current)`
//!   (`ERROR_ACCESS_DENIED = 5`) before `ValidateHwnd(hwnd)` and
//!   `IsIAMThread(pwnd->head.pti)` (requiring `hwnd`'s owning thread to be the
//!   desktop's IAM owner `ptiIAM`, via `IamState::is_owner(w.tid)`, mapping
//!   invalid handles, desktop handles, and non-IAM-owner windows to
//!   `ERROR_INVALID_PARAMETER = 87`).
//!   - When `flags != 0`: inserts `(hwnd, flags)` at the head of the desktop
//!     activation-filter list (or updates `flags` in place if already present)
//!     and returns `TRUE` preserving `LastError`.
//!   - When `flags == 0`: if `hwnd` is already in the list, sets its `flags`
//!     to `0` (retaining the list entry until `on_window_destroyed` or
//!     `cleanup_filters`) and returns `TRUE`; if `hwnd` is not in the list,
//!     returns `FALSE` without modifying `LastError`.
//!
//! # Real kernel consumer (`SkipWindowOnMonitor` / `xxxActivateOnMinimize`)
//! - `skip_window_on_monitor(hwnd: usize) -> bool`: matches retail
//!   `win32kfull!SkipWindowOnMonitor`. For any live `ZBID_DESKTOP (1)` window,
//!   resolves `MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL)` and returns
//!   `true` if any active (`flags != 0`) live activation-filter entry on the
//!   desktop resolves to the same `HMONITOR`.
//! - `activate_on_minimize(minimized_hwnd: usize) -> usize`: matches retail
//!   `win32kfull!xxxActivateOnMinimize` candidate selection over guest Z-order
//!   (visible, enabled, non-minimized, non-cloaked, non-`WS_EX_NOACTIVATE`
//!   top-level windows matching `ZBID_DESKTOP`, preferring non-toolwindows over
//!   `WS_EX_TOOLWINDOW`, skipping any candidate rejected by
//!   `skip_window_on_monitor`) and activates the selected window.
//!
//! # Primary factual ABI & consumer evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb` (x64 & x86):
//!   - `_NtUserSetActivationFilter@8` (x86 `0x1952`, 2 × 4-byte args).
//!   - `NtUserSetActivationFilter` (`0x8380`, tail `0x842d`, cold `0x1616c8`):
//!     `IAMThreadAccessGranted(gptiCurrent)` (`5`) -> `ValidateHwnd(hwnd)`
//!     (`0x57`) -> `IsIAMThread(pwnd->head.pti)` (`0x57`) ->
//!     `_SetActivationFilter(pwnd, flags)` (`0x8440`).
//!   - `_SetActivationFilter` (`0x8440`) + `_FindActivationFilterWindow`
//!     (`0xaddd4`): manages `0x20`-byte `'Usmo'` entries (`LIST_ENTRY`,
//!     `HMAssignmentLock(&entry+0x10, pwnd)`, `DWORD flags` at `+0x18`) on
//!     `rpdesk+0x138`. `flags == 0` zeroes `[entry+0x18]` without unlinking and
//!     returns `entry != NULL` (`setne dil`) preserving `LastError`.
//!   - `SkipWindowOnMonitor` (`0x50a74`, cold `0x178244`): checks
//!     `pwnd->pWnd->zbid (+0xec) == 1`, `rpdesk->ptiIAM (+0x120) != NULL`,
//!     compares `_MonitorFromWindowInternal(pwnd, 0, 0)` against each
//!     `entry->flags != 0` window's `_MonitorFromWindowInternal(spwnd, 0, 0)`.
//!     Called from `xxxActivateOnMinimize` (`0x50575`),
//!     `FindNextTopWindow::NextTopWindow` (`0x50934`), and previous-foreground
//!     reactivation (`0x50b4e`).
//!   - Lifecycle teardown: `xxxFreeWindow` (`0xac961`) unlinks/frees the window
//!     entry; `CleanupShellWindowManagement` (`0x32513`, x86
//!     `CleanupActivationFiltersForDesktop` `0xc35f0`) clears all entries.
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserSetActivationFilter` (`0x3ff0`), `_SetActivationFilter` (`0x40a4`),
//!     `_FindActivationFilterWindow` (`0xa114c`, `rpdesk+0x130`),
//!     `SkipWindowOnMonitor` (`0xe2488`, cold `0x1aa358`), `xxxFreeWindow`
//!     (`0x9f9f4`), `CleanupShellWindowManagement` (`0xf4773`): identical.
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserSetActivationFilter` (`0x246bb0`), `_SetActivationFilter`
//!     (`0x1f7bf8`), `_FindActivationFilterWindow` (`0x1f7cb8`, `rpdesk+0x128`),
//!     `SkipWindowOnMonitor` (`0xddf00`), `CleanupActivationFiltersForDesktop`
//!     (`0x289804`): identical.
//!
//! # Lock ordering
//! Strictly `window::table() -> IAM_STATE -> FILTER_STATE`. Neither `IAM_STATE`
//! nor `FILTER_STATE` is ever held while calling into `user32::window`,
//! `user32::monitor`, `user32::input`, or `misc::dwmapi`.

use crate::kernel32::process;
use crate::misc::dwmapi;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{input, monitor, set_error, window, ws};
use std::sync::{Mutex, OnceLock};

const ZBID_DESKTOP: u32 = 1;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MAX_FILTER_ENTRIES: usize = 4096;

#[derive(Clone, Copy)]
struct ActivationFilterEntry {
    hwnd: usize,
    flags: u32,
}

fn state() -> &'static Mutex<Vec<ActivationFilterEntry>> {
    static STATE: OnceLock<Mutex<Vec<ActivationFilterEntry>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Removes `hwnd` from the desktop activation-filter list on window teardown
/// (matching `win32kfull!xxxFreeWindow` -> `_FindActivationFilterWindow`).
pub(super) fn on_window_destroyed(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|e| e.hwnd != hwnd);
}

/// Clears all desktop activation-filter entries on IAM/shell teardown
/// (matching `win32kfull!CleanupShellWindowManagement` /
/// `CleanupActivationFiltersForDesktop`).
pub(super) fn cleanup_filters() {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.clear();
}

/// Sets or clears the per-window desktop activation filter entry for an
/// IAM-owner window (`win32kfull!NtUserSetActivationFilter`, `10.0.19041.329`
/// RVA `0x8380`, `10.0.22000.194` RVA `0x3ff0`, `10.0.26100.863` RVA
/// `0x246bb0`).
pub unsafe extern "win64" fn NtUserSetActivationFilter(hwnd: HWND, flags: u32) -> BOOL {
    let tid = teb::thread_id();
    if super::iam284::iam_access(tid).is_none() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    window::with_live_window(h, |w| update_filter(h, w, tid, flags)).unwrap_or_else(|| {
        set_error(err::ERROR_INVALID_PARAMETER);
        FALSE
    })
}

fn update_filter(h: usize, w: &window::Window, tid: u32, flags: u32) -> BOOL {
    if w.data().destroying {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let Some(access) = super::iam284::iam_access(tid) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };
    if !access.is_owner(w.tid) {
        drop(access);
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = g.iter_mut().find(|e| e.hwnd == h) {
        entry.flags = flags;
        return TRUE;
    }
    if flags == 0 {
        // Retail _SetActivationFilter returns FALSE without modifying LastError
        // when flags == 0 and no entry exists for hwnd.
        return FALSE;
    }
    if g.len() >= MAX_FILTER_ENTRIES || g.try_reserve(1).is_err() {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    g.insert(0, ActivationFilterEntry { hwnd: h, flags });
    TRUE
}

/// Returns `true` when `hwnd` must be skipped during automatic activation
/// selection because an active desktop activation filter covers `hwnd`'s
/// monitor (`win32kfull!SkipWindowOnMonitor`, `10.0.19041.329` RVA `0x50a74`,
/// `10.0.22000.194` RVA `0xe2488`, `10.0.26100.863` RVA `0xddf00`).
pub(crate) fn skip_window_on_monitor(hwnd: usize) -> bool {
    let active_filters: Vec<usize> = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        if !g.iter().any(|e| e.flags != 0) {
            return false;
        }
        g.iter()
            .filter(|e| e.flags != 0)
            .map(|e| e.hwnd)
            .collect()
    };

    if hwnd == 0 || hwnd == window::DESKTOP_HWND {
        return false;
    }
    let is_desktop_band = window::get(hwnd)
        .is_some_and(|w| {
            let d = w.data();
            !d.destroying && d.window_band == ZBID_DESKTOP
        });
    if !is_desktop_band {
        return false;
    }

    let target_mon = unsafe { monitor::MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONULL) };
    active_filters.into_iter().any(|filter_hwnd| {
        window::exists(filter_hwnd) &&
            unsafe { monitor::MonitorFromWindow(filter_hwnd as HWND, MONITOR_DEFAULTTONULL) == target_mon }
    })
}

/// Selects and activates the next eligible top-level window after minimizing
/// an active top-level window (`win32kfull!xxxActivateOnMinimize`,
/// `10.0.19041.329` RVA `0x5047c`), honoring `skip_window_on_monitor`.
pub(crate) fn activate_on_minimize(minimized_hwnd: usize) -> usize {
    let min_band = window::get(minimized_hwnd)
        .map(|w| w.data().window_band)
        .unwrap_or(ZBID_DESKTOP);

    let mut chosen = 0usize;
    let mut tool_fallback = 0usize;

    for cand in window::top_level_windows() {
        if cand == minimized_hwnd || cand == window::DESKTOP_HWND {
            continue;
        }
        let Some(w) = window::get(cand) else {
            continue;
        };
        let (eligible, is_tool) = {
            let d = w.data();
            let ok = !d.destroying
                && !d.message_only
                && d.visible
                && d.enabled
                && !d.minimized
                && (d.style & (ws::CHILD | ws::DISABLED | ws::MINIMIZE)) == 0
                && (d.exstyle & ws::EX_NOACTIVATE) == 0
                && (min_band != ZBID_DESKTOP || d.window_band == ZBID_DESKTOP);
            (ok, (d.exstyle & ws::EX_TOOLWINDOW) != 0)
        };
        if !eligible {
            continue;
        }

        if dwmapi::cloaked(&w) != 0 {
            continue;
        }

        if skip_window_on_monitor(cand) {
            continue;
        }

        if is_tool {
            if tool_fallback == 0 {
                tool_fallback = cand;
            }
        } else {
            chosen = cand;
            break;
        }
    }

    let next = if chosen != 0 { chosen } else { tool_fallback };
    if next != 0 {
        input::activate_replacement(next, false);
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::iam284::{NtUserAcquireIAMKey, NtUserEnableIAMAccess};
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, register_typed_host_wndproc, wm, LPARAM, LRESULT, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    static WATCH_HWND: AtomicUsize = AtomicUsize::new(0);
    static WATCH_ACTIVATE_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn watch_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::ACTIVATE && (wp & 0xFFFF) != 0 && hwnd as usize == WATCH_HWND.load(Ordering::Acquire) {
            WATCH_ACTIVATE_COUNT.fetch_add(1, Ordering::AcqRel);
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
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

    unsafe fn create_win(cls: &[u16], exstyle: u32, style: u32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        window::CreateWindowExW(
            exstyle,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn activation_filter_iam_gates_list_semantics_and_minimize_consumer() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let proc_h = register_typed_host_wndproc(watch_wndproc);
            let cls = register_class("filter292_iam_cls", proc_h);

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64);
            let filt = create_win(&cls, 0, ws::POPUP, 30, 30, 64, 64);
            let filt2 = create_win(&cls, 0, ws::POPUP, 30, 30, 64, 64);
            let w1 = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 10, 10, 80, 80);
            let w2 = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 20, 20, 80, 80);
            assert!(!shell.is_null() && !filt.is_null() && !filt2.is_null() && !w1.is_null() && !w2.is_null());

            // 1. Pre-IAM: denies with ERROR_ACCESS_DENIED even on NULL HWND.
            set_error(0);
            assert_eq!(NtUserSetActivationFilter(null_mut(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Register shell, acquire IAM key on owner thread, enable IAM access.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut iam_key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
            assert_ne!(iam_key, 0);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);

            // 2. Argument & handle validation maps invalid/desktop handles to ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(NtUserSetActivationFilter(null_mut(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetActivationFilter(0x1234_5678usize as HWND, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetActivationFilter(window::DESKTOP_HWND as HWND, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 3. Clearing a never-added IAM-owner window returns FALSE preserving LastError.
            set_error(0x2920_0001);
            assert_eq!(NtUserSetActivationFilter(filt, 0), FALSE);
            assert_eq!(teb::last_error(), 0x2920_0001);

            // 4. Cross-thread IAM + IsIAMThread(pwnd->head.pti) semantics:
            //    - Worker without IAM -> ERROR_ACCESS_DENIED.
            //    - Worker WITH IAM calling on owner's window (filt2) -> TRUE.
            //    - Worker WITH IAM calling on worker's own window -> ERROR_INVALID_PARAMETER.
            //    - Owner calling on worker's window -> ERROR_INVALID_PARAMETER.
            let cls_clone = cls.clone();
            let filt2_raw = filt2 as usize;
            let (tx_w, rx_w) = std::sync::mpsc::channel();
            let (tx_done, rx_done) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let worker_win = create_win(&cls_clone, 0, ws::POPUP, 30, 30, 64, 64);
                assert!(!worker_win.is_null());

                set_error(0);
                assert_eq!(NtUserSetActivationFilter(filt2_raw as HWND, 1), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                set_error(0x2920_0002);
                assert_eq!(NtUserSetActivationFilter(filt2_raw as HWND, 1), TRUE);
                assert_eq!(teb::last_error(), 0x2920_0002);
                assert_eq!(NtUserSetActivationFilter(filt2_raw as HWND, 0), TRUE);

                set_error(0);
                assert_eq!(NtUserSetActivationFilter(worker_win, 1), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                tx_w.send(worker_win as usize).unwrap();
                rx_done.recv().unwrap();

                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                assert_eq!(window::DestroyWindow(worker_win), TRUE);
            });
            let worker_win_raw = rx_w.recv().unwrap();
            set_error(0);
            assert_eq!(NtUserSetActivationFilter(worker_win_raw as HWND, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            tx_done.send(()).unwrap();
            worker.join().unwrap();

            // 5. Real activation consumer: minimizing active w1 activates w2 when
            //    no filter is active on w2's monitor, and skips w2 while filt is active.
            WATCH_HWND.store(w2 as usize, Ordering::Release);
            WATCH_ACTIVATE_COUNT.store(0, Ordering::Release);

            window::ShowWindow(w2, window::SW_SHOW);
            window::ShowWindow(w1, window::SW_SHOW);
            input::SetActiveWindow(w1);
            assert_eq!(input::GetActiveWindow(), w1);
            let before = WATCH_ACTIVATE_COUNT.load(Ordering::Acquire);

            // Baseline (no active filter): minimizing w1 activates w2.
            window::ShowWindow(w1, window::SW_MINIMIZE);
            assert_eq!(input::GetActiveWindow(), w2);
            assert_eq!(WATCH_ACTIVATE_COUNT.load(Ordering::Acquire), before + 1);

            // Restore w1 and enable activation filter on same monitor.
            window::ShowWindow(w1, window::SW_RESTORE);
            assert_eq!(input::GetActiveWindow(), w1);
            set_error(0x2920_0003);
            assert_eq!(NtUserSetActivationFilter(filt, 1), TRUE);
            assert_eq!(teb::last_error(), 0x2920_0003);
            assert!(skip_window_on_monitor(w2 as usize));

            // Non-desktop ZBID (band != 1) is NOT filtered by SkipWindowOnMonitor.
            {
                let w2_arc = window::get(w2 as usize).unwrap();
                w2_arc.data().window_band = 2;
                assert!(!skip_window_on_monitor(w2 as usize));
                w2_arc.data().window_band = ZBID_DESKTOP;
            }

            // Active filter on same monitor suppresses activating w2 on minimize.
            let before = WATCH_ACTIVATE_COUNT.load(Ordering::Acquire);
            window::ShowWindow(w1, window::SW_MINIMIZE);
            assert_eq!(input::GetActiveWindow(), null_mut());
            assert_eq!(WATCH_ACTIVATE_COUNT.load(Ordering::Acquire), before);

            // Moving filter window off-screen (different HMONITOR == NULL) lets w2 activate.
            window::ShowWindow(w1, window::SW_RESTORE);
            assert_eq!(
                window::SetWindowPos(
                    filt,
                    null_mut(),
                    -20000,
                    -20000,
                    64,
                    64,
                    window::SWP_NOZORDER | window::SWP_NOACTIVATE,
                ),
                TRUE
            );
            assert!(!skip_window_on_monitor(w2 as usize));
            let before = WATCH_ACTIVATE_COUNT.load(Ordering::Acquire);
            window::ShowWindow(w1, window::SW_MINIMIZE);
            assert_eq!(input::GetActiveWindow(), w2);
            assert_eq!(WATCH_ACTIVATE_COUNT.load(Ordering::Acquire), before + 1);

            // Move filter back onto primary monitor -> skips w2 again.
            window::ShowWindow(w1, window::SW_RESTORE);
            assert_eq!(
                window::SetWindowPos(
                    filt,
                    null_mut(),
                    30,
                    30,
                    64,
                    64,
                    window::SWP_NOZORDER | window::SWP_NOACTIVATE,
                ),
                TRUE
            );
            assert!(skip_window_on_monitor(w2 as usize));

            // Clearing flags to 0 returns TRUE both first and second time (entry retained),
            // and stops filtering w2.
            set_error(0x2920_0004);
            assert_eq!(NtUserSetActivationFilter(filt, 0), TRUE);
            assert_eq!(teb::last_error(), 0x2920_0004);
            assert_eq!(NtUserSetActivationFilter(filt, 0), TRUE);
            assert!(!skip_window_on_monitor(w2 as usize));

            let before = WATCH_ACTIVATE_COUNT.load(Ordering::Acquire);
            window::ShowWindow(w1, window::SW_MINIMIZE);
            assert_eq!(input::GetActiveWindow(), w2);
            assert_eq!(WATCH_ACTIVATE_COUNT.load(Ordering::Acquire), before + 1);

            // Re-enable filter, then destroy filter window -> teardown clears filter.
            window::ShowWindow(w1, window::SW_RESTORE);
            assert_eq!(NtUserSetActivationFilter(filt, 2), TRUE);
            assert!(skip_window_on_monitor(w2 as usize));
            assert_eq!(window::DestroyWindow(filt), TRUE);
            assert!(!skip_window_on_monitor(w2 as usize));

            // Re-enable on filt2, then destroy shell -> CleanupShellWindowManagement clears filters.
            assert_eq!(NtUserSetActivationFilter(filt2, 1), TRUE);
            assert!(skip_window_on_monitor(w2 as usize));
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert!(!skip_window_on_monitor(w2 as usize));

            set_error(0);
            assert_eq!(NtUserSetActivationFilter(filt2, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let before = WATCH_ACTIVATE_COUNT.load(Ordering::Acquire);
            window::ShowWindow(w1, window::SW_MINIMIZE);
            assert_eq!(input::GetActiveWindow(), w2);
            assert_eq!(WATCH_ACTIVATE_COUNT.load(Ordering::Acquire), before + 1);

            WATCH_HWND.store(0, Ordering::Release);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(window::DestroyWindow(filt2), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
