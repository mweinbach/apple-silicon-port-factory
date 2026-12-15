//! Guest-local Win64 `win32u.dll` shell window Z-order and asynchronous
//! positioning syscalls (`win32u::position294`), with direct `user32.dll`
//! wrapper forward for `RaiseLowerShellWindow` (`#2687`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls, plus 1 `user32.dll` forward)
//! - `win32u!NtUserRaiseLowerShellWindow(hwnd: HWND, f_raise: BOOL) -> BOOL`
//!   (direct target of `user32!RaiseLowerShellWindow`, retail & Wine 12 ordinal
//!   `#2687`):
//!   validates `hwnd` via `ValidateHwnd` (`ERROR_INVALID_WINDOW_HANDLE = 1400`),
//!   rejects desktop (`0x29D`) and message-only (`0x29F`) windows returning
//!   `FALSE` without modifying `LastError`, verifies that a desktop shell window
//!   is registered (`pDeskInfo->ppiShellProcess != NULL`,
//!   `ERROR_ACCESS_DENIED = 5`) and that `hwnd == pDeskInfo->spwndShell`
//!   (`ERROR_INVALID_PARAMETER = 87`).
//!   - `f_raise != 0`: activates `hwnd` on its owner thread without globally
//!     unlocking `LockSetForegroundWindow` (matching retail
//!     `xxxSetForegroundWindowWithOptions(pwnd, 0x1f, 0x4, 0)`), revalidates
//!     window identity and shell registration across activation callbacks, and
//!     raises `hwnd` to `HWND_TOP` with `SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE`
//!     (`0x13`).
//!   - `f_raise == 0`: lowers `hwnd` to `HWND_BOTTOM` with
//!     `SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE` (`0x13`).
//! - `win32u!NtUserShellSetWindowPos(hwnd: HWND, insert_after: HWND, rect: *const RECT, state: u32, options: u32, request_id: u32) -> BOOL`
//!   (exported directly from `win32u.dll`; Wine 12 `user32.spec` declares only
//!   `RaiseLowerShellWindow` `#2687`):
//!   IAM-gated asynchronous shell window positioning syscall. Enforces in exact
//!   retail order:
//!   1. `IAMThreadAccessGranted(gptiCurrent)` + live shell identity
//!      (`ERROR_ACCESS_DENIED = 5`);
//!   2. `(options & !0x3F) == 0` (`ERROR_INVALID_PARAMETER = 87`);
//!   3. `state <= 3` (`ERROR_INVALID_PARAMETER = 87`: `0 = NORMAL`,
//!      `1 = MAXIMIZE`, `2 = MINIMIZE`, `3 = ARRANGED`);
//!   4. Per-Monitor DPI awareness on the calling thread (`(dpi_ctx & 0xF) == 2`,
//!      `ERROR_ACCESS_DENIED = 5`);
//!   5. `ValidateHwndIAM(hwnd)`, `_IsTopLevelWindow(pwnd)`, and cross-thread
//!      target (`pwnd->head.pti != gptiCurrent`, `ERROR_INVALID_PARAMETER = 87`);
//!   6. Optional `insert_after`: distinct live top-level non-desktop `HWND`
//!      (pseudo-handles like `HWND_BOTTOM` / `HWND_TOPMOST` / `HWND_NOTOPMOST`
//!      rejected with `ERROR_INVALID_PARAMETER = 87`), matching Z-order band
//!      (`ZBID`, `ERROR_ACCESS_DENIED = 5`), matching `WS_EX_TOPMOST`
//!      (`ERROR_INVALID_PARAMETER = 87`);
//!   7. Non-hung, non-ghost target (`ERROR_INVALID_STATE = 5023`);
//!   8. `(options & SSWPO_ACTIVATE) != 0 && insert_after != NULL` rejected with
//!      `ERROR_INVALID_PARAMETER = 87` (retail `22000` `0x201a82` / `26100` `0x2a86ae`);
//!   9. Optional 16-byte `rect` read via checked `memory::read_guest_io_bytes`
//!      with checked positive width/height (`ERROR_INVALID_PARAMETER = 87`); when
//!      `rect == NULL`, rejects `SSWPO_MIGRATE_MONITOR | SSWPO_SET_RESTORE_RECT`
//!      (`0x0C`) and, for `state == 3`, requires `(options & SSWPO_ACTIVATE) != 0
//!      || insert_after != NULL` plus either `WS_MINIMIZE` (remapped to
//!      `state = 0` restore) or a live arranged window (`WinData.arranged ==
//!      Some(rect)`, `ERROR_INVALID_PARAMETER = 87`);
//!  10. Unimplemented option combinations (`SSWPO_NO_NOTIFY`,
//!      `SSWPS_ARRANGED | SSWPO_SET_RESTORE_RECT`,
//!      `SSWPO_MIGRATE_MONITOR` on `NORMAL`/`ARRANGED`) fail honestly with
//!      `ERROR_NOT_SUPPORTED (50)`.
//!  11. `PositionWindowAsync` foreground access gate (`SSWPO_ACTIVATE`:
//!      `input::foreground_locked()` -> `ERROR_INVALID_STATE = 5023`, then
//!      strips `SSWPO_NOACTIVATE | SSWPO_NOZORDER` matching retail `and ebp, ~3`).
//!   Queues asynchronous execution onto the target window's owning thread queue
//!   (`user32::message::queue_of(w.tid)` -> `Sent::Call`), capturing `Weak`
//!   handles and `(caller_tid, desktop_gen, shell_weak)` to revalidate target/
//!   anchor `Arc` identity, caller IAM + shell identity, band, eligibility,
//!   foreground lock (using `input::SetForegroundWindow`, never bypassing via
//!   `SetWindowPos` or `set_brokered_foreground`), and post-callback geometry
//!   at delivery and after every callback.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserRaiseLowerShellWindow` (`0x2a3120..0x2a3284`): `ValidateHwnd` ->
//!     `fnid & 0x2FFF` rejects `0x29D`/`0x29F` without `UserSetLastError` ->
//!     `pDeskInfo->ppiShellProcess (+0xb0)` (`5`) -> `pDeskInfo->spwndShell (+0xa8)`
//!     (`0x57`) -> `fRaise != 0`: `SetOrClrWF(0, pwnd, 0x420, 1)` +
//!     `xxxSetForegroundWindowWithOptions(pwnd, 0x1f, 0x4, 0)` +
//!     `xxxSetWindowPos(pwnd, HWND_TOP (0), 0, 0, 0, 0, 0x13)`; `fRaise == 0`:
//!     `SetOrClrWF(1, pwnd, 0x420, 1)` +
//!     `xxxSetWindowPos(pwnd, HWND_BOTTOM (1), 0, 0, 0, 0, 0x13)`.
//!   - `NtUserShellSetWindowPos` (`0x2a7ea0..0x2a8aff`) ->
//!     `ShellWindowPos::PositionWindowAsync` (`0x2c5180`, `0x2c52de..0x2c53a7`) ->
//!     `ShellWindowPos::xxxProcessPositionEvent` (`0x2c59c0`): exact 6-arg ABI,
//!     all validation gates, error codes (`5`, `87`, `5023`, `14`), option
//!     stripping (`and r13d, 0xfffffffc` when `SSWPO_ACTIVATE` set), and async
//!     queue dispatch.
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserShellSetWindowPos` (`0x2013e0..0x201e31`),
//!     `ShellWindowPos::PositionWindowAsync` (`0x238b24`, `0x238c08..0x238cbc`),
//!     `ShellWindowPos::xxxProcessPositionEvent` (`0x239b08`), option translator
//!     (`0x238558`), `AdvancedWindowPos::xxxApplyWindowPos` (`0x24cf84`),
//!     `WindowArrangement::xxxSetSnapArrangementPos` (`0x14cc60`): identical
//!     6-arg ABI, state enum `0..=3`, option bitmask `0x3F`, and behavior.
//! - Windows 11 `user32.dll` (`10.0.26100.712` `20E5AE40...` & `10.0.28000.1516`
//!   `A5B0C75D...`) + matching `user32.pdb` & Wine 12 `dlls/user32/user32.spec`:
//!   - `RaiseLowerShellWindow` (ordinal `#2687`, RVA `0x740f0` / `0x753a0`):
//!     direct `jmp [__imp_win32u.dll!NtUserRaiseLowerShellWindow]`.
//!
//! # Documented limits
//! - `user32::window::reorder` does not enforce `WFBOTTOMMOST` pinning against
//!   subsequent unrelated `SetWindowPos` calls; `NtUserRaiseLowerShellWindow`
//!   directly updates guest foreground activation and Z-order (`HWND_TOP` vs
//!   `HWND_BOTTOM`).
//! - `SSWPO_NO_NOTIFY` (`0x20`), `SSWPS_ARRANGED | SSWPO_SET_RESTORE_RECT`,
//!   and `SSWPO_MIGRATE_MONITOR` on `SSWPS_NORMAL`/`SSWPS_ARRANGED` fail with
//!   `ERROR_NOT_SUPPORTED (50)` because the corresponding shell notification
//!   and cross-DPI monitor migration hooks are not implemented in `user32`.
//!
//! # Lock ordering
//! Never hold two `Window::data()` locks at once, and never hold a
//! `Window::data()` lock or `IAM_STATE` across calls into `user32::window`,
//! `user32::input`, `user32::message`, or `user32::monitor`.

use crate::kernel32::{memory, process};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{
    e, guest, input, message, misc as u32_misc, monitor, set_error, window, wm, ws, RECT,
};
use std::sync::{Arc, Weak};

/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;
const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const WM_QUERYOPEN: u32 = 0x0013;

// `_SHELLSETWINDOWPOS_STATE` (win32kfull 22000 & 26100, validated `<= 3`)
const SSWPS_NORMAL: u32 = 0;
const SSWPS_MAXIMIZE: u32 = 1;
const SSWPS_MINIMIZE: u32 = 2;
const SSWPS_ARRANGED: u32 = 3;

// `_SHELLSETWINDOWPOS_OPTIONS` (win32kfull 22000 & 26100, validated `(options & !0x3F) == 0`)
const SSWPO_NOACTIVATE: u32 = 0x01;
const SSWPO_NOZORDER: u32 = 0x02;
const SSWPO_MIGRATE_MONITOR: u32 = 0x04;
const SSWPO_SET_RESTORE_RECT: u32 = 0x08;
const SSWPO_ACTIVATE: u32 = 0x10;
const SSWPO_NO_NOTIFY: u32 = 0x20;
const SSWPO_VALID_MASK: u32 = SSWPO_NOACTIVATE
    | SSWPO_NOZORDER
    | SSWPO_MIGRATE_MONITOR
    | SSWPO_SET_RESTORE_RECT
    | SSWPO_ACTIVATE
    | SSWPO_NO_NOTIFY;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZOrderTarget {
    None,
    Top,
    After(HWND),
}

struct QueuedIamGrant {
    caller_tid: u32,
    desktop_gen: u64,
    shell_weak: Weak<window::Window>,
}

impl QueuedIamGrant {
    fn is_live(&self) -> bool {
        let Some(orig_shell) = self.shell_weak.upgrade() else {
            return false;
        };
        let cur_shell_hwnd = unsafe { window::GetShellWindow() } as usize;
        if cur_shell_hwnd == 0 || cur_shell_hwnd != orig_shell.hwnd {
            return false;
        }
        let Some(cur_shell) = window::get(cur_shell_hwnd) else {
            return false;
        };
        if !Arc::ptr_eq(&cur_shell, &orig_shell) || cur_shell.data().destroying {
            return false;
        }
        super::iam284::iam_access(self.caller_tid)
            .is_some_and(|iam| iam.desktop_gen() == self.desktop_gen)
    }
}

unsafe fn read_guest_rect(ptr: *const RECT) -> Option<RECT> {
    let addr = ptr as usize;
    let size = std::mem::size_of::<RECT>();
    if addr <= u16::MAX as usize
        || addr.checked_add(size).is_none()
        || !guest::valid(addr, size, false)
        || !memory::guest_io_accessible(addr, size, false)
    {
        return None;
    }
    let mut bytes = [0u8; 16];
    if memory::read_guest_io_bytes(ptr.cast::<u8>(), &mut bytes).is_err() {
        return None;
    }
    Some(RECT {
        left: i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        top: i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        right: i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        bottom: i32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    })
}

fn checked_rect_size(r: RECT) -> Option<(i32, i32)> {
    let w = r.right.checked_sub(r.left)?;
    let h = r.bottom.checked_sub(r.top)?;
    (w > 0 && h > 0).then_some((w, h))
}

fn is_top_level_data(d: &window::WinData) -> bool {
    !d.destroying
        && !d.message_only
        && (d.style & ws::CHILD) == 0
        && (d.parent == 0 || d.parent == window::DESKTOP_HWND)
}

fn is_arranged_data(d: &window::WinData) -> bool {
    !d.destroying && !d.minimized && !d.maximized && d.arranged == Some(d.rect)
}

fn live_same_window(weak: &Weak<window::Window>) -> Option<Arc<window::Window>> {
    let orig = weak.upgrade()?;
    let cur = window::get(orig.hwnd)?;
    Arc::ptr_eq(&cur, &orig).then_some(cur)
}

unsafe fn live_eligible_target(weak: &Weak<window::Window>) -> Option<Arc<window::Window>> {
    let cur = live_same_window(weak)?;
    let h = cur.hwnd;
    if h == 0 || h == window::DESKTOP_HWND || cur.tid != teb::thread_id() {
        return None;
    }
    if !process::job_allows_session_handle(h) {
        return None;
    }
    if !is_top_level_data(&cur.data()) {
        return None;
    }
    let hwnd = h as HWND;
    if message::IsHungAppWindow(hwnd) != FALSE || !window::hung_window_from_ghost(hwnd).is_null() {
        return None;
    }
    Some(cur)
}

unsafe fn live_eligible_target_with_grant(
    weak: &Weak<window::Window>,
    grant: &QueuedIamGrant,
) -> Option<Arc<window::Window>> {
    if !grant.is_live() {
        return None;
    }
    live_eligible_target(weak)
}

unsafe fn activate_target_if_allowed(
    target_weak: &Weak<window::Window>,
    grant: &QueuedIamGrant,
) {
    let Some(cur) = live_eligible_target_with_grant(target_weak, grant) else {
        return;
    };
    let can_activate = {
        let d = cur.data();
        d.visible && d.enabled && !d.minimized
    };
    if !can_activate || input::foreground_locked() {
        return;
    }
    let _ = input::SetForegroundWindow(cur.hwnd as HWND);
}

unsafe fn live_eligible_anchor(
    target: &Arc<window::Window>,
    anchor_weak: &Weak<window::Window>,
) -> Option<HWND> {
    let aw = live_same_window(anchor_weak)?;
    let ah = aw.hwnd;
    if ah == 0
        || ah == window::DESKTOP_HWND
        || ah == target.hwnd
        || !process::job_allows_session_handle(ah)
    {
        return None;
    }
    let (t_band, t_topmost, t_ok) = {
        let d = target.data();
        (d.window_band, d.topmost, is_top_level_data(&d))
    };
    if !t_ok {
        return None;
    }
    let a_ok = {
        let d = aw.data();
        is_top_level_data(&d) && d.window_band == t_band && d.topmost == t_topmost
    };
    a_ok.then_some(ah as HWND)
}

unsafe fn resolve_zorder(
    target: &Arc<window::Window>,
    after_weak: Option<&Weak<window::Window>>,
    no_zorder: bool,
    force_foreground: bool,
    no_activate: bool,
) -> ZOrderTarget {
    if no_zorder {
        return ZOrderTarget::None;
    }
    if let Some(aw) = after_weak {
        return match live_eligible_anchor(target, aw) {
            Some(ah) => ZOrderTarget::After(ah),
            None => ZOrderTarget::None,
        };
    }
    if force_foreground || !no_activate {
        ZOrderTarget::Top
    } else {
        ZOrderTarget::None
    }
}

unsafe fn monitor_work_area_for_rect(rc: RECT, flags: u32) -> Option<(usize, RECT)> {
    let hmon = monitor::MonitorFromRect(&rc, flags);
    if hmon == 0 {
        return None;
    }
    let mut info = [0u8; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if monitor::GetMonitorInfoW(hmon, info.as_mut_ptr()) == FALSE {
        return None;
    }
    let work = (info.as_ptr().add(20) as *const RECT).read_unaligned();
    Some((hmon, work))
}

fn is_snap_rect_in_work_area(rc: RECT, work: RECT) -> bool {
    if checked_rect_size(rc).is_none() || checked_rect_size(work).is_none() {
        return false;
    }
    let contained = rc.left >= work.left
        && rc.top >= work.top
        && rc.right <= work.right
        && rc.bottom <= work.bottom;
    if !contained {
        return false;
    }
    // Retail ArrangementStyleFromOverlap(GetFrameBoundsOverlapInfo(work, rc, true)) != 0
    // (win32kfull 22000 0x14cd5b..0x14cd6f): must touch a left or right corner pair.
    let mut overlap = 0u32;
    if rc.left == work.left {
        overlap |= 0x1;
    }
    if rc.top == work.top {
        overlap |= 0x2;
    }
    if rc.right == work.right {
        overlap |= 0x4;
    }
    if rc.bottom == work.bottom {
        overlap |= 0x8;
    }
    (overlap & 0x3) == 0x3
        || (overlap & 0x9) == 0x9
        || (overlap & 0x6) == 0x6
        || (overlap & 0xc) == 0xc
}

/// Raises or lowers the registered guest desktop shell window
/// (`win32kfull!NtUserRaiseLowerShellWindow`, `10.0.26100.863` RVA `0x2a3120`;
/// direct target of `user32!RaiseLowerShellWindow` ordinal `#2687`).
pub unsafe extern "win64" fn NtUserRaiseLowerShellWindow(hwnd: HWND, f_raise: BOOL) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || !process::job_allows_session_handle(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    // Retail ValidateHwnd succeeds on FNID_DESKTOP (0x29D), then the FNID
    // filter rejects desktop and message-only (0x29F) windows without calling
    // UserSetLastError.
    if h == window::DESKTOP_HWND {
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    {
        let d = w.data();
        if d.destroying {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        if d.message_only {
            return FALSE;
        }
    }

    let shell = window::GetShellWindow() as usize;
    if shell == 0 {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if h != shell {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let swp_flags = window::SWP_NOSIZE | window::SWP_NOMOVE | window::SWP_NOACTIVATE;
    if f_raise != FALSE {
        let weak = Arc::downgrade(&w);
        // Retail xxxSetForegroundWindowWithOptions(pwnd, 0x1f, 0x4, 0) allows
        // this shell activation without clearing the global foreground lock.
        if w.tid == teb::thread_id() {
            input::set_active_window(h, false);
        } else {
            let Some(q) = message::queue_of(w.tid) else {
                return FALSE;
            };
            let weak_act = weak.clone();
            q.call(move || unsafe {
                if let Some(cur) = live_same_window(&weak_act) {
                    if !cur.data().destroying && (window::GetShellWindow() as usize) == h {
                        input::set_active_window(h, false);
                    }
                }
            });
        }
        let Some(cur) = live_same_window(&weak) else {
            return FALSE;
        };
        if cur.data().destroying || (window::GetShellWindow() as usize) != h {
            return FALSE;
        }
        window::SetWindowPos(hwnd, window::HWND_TOP as HWND, 0, 0, 0, 0, swp_flags)
    } else {
        window::SetWindowPos(hwnd, window::HWND_BOTTOM as HWND, 0, 0, 0, 0, swp_flags)
    }
}

/// Asynchronous shell window positioning / state / Z-order syscall
/// (`win32kfull!NtUserShellSetWindowPos`, `10.0.22000.194` RVA `0x2013e0`,
/// `10.0.26100.863` RVA `0x2a7ea0`).
pub unsafe extern "win64" fn NtUserShellSetWindowPos(
    hwnd: HWND,
    insert_after: HWND,
    rect: *const RECT,
    state: u32,
    options: u32,
    request_id: u32,
) -> BOOL {
    let tid = teb::thread_id();
    let shell_hwnd = window::GetShellWindow() as usize;
    let shell_arc = if shell_hwnd != 0 {
        window::get(shell_hwnd).filter(|sw| !sw.data().destroying)
    } else {
        None
    };
    let desktop_gen = super::iam284::iam_access(tid).map(|iam| iam.desktop_gen());
    let (Some(shell_arc), Some(desktop_gen)) = (shell_arc, desktop_gen) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };
    let grant = QueuedIamGrant {
        caller_tid: tid,
        desktop_gen,
        shell_weak: Arc::downgrade(&shell_arc),
    };

    if (options & !SSWPO_VALID_MASK) != 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if state > SSWPS_ARRANGED {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let awareness =
        u32_misc::GetAwarenessFromDpiAwarenessContext(u32_misc::GetThreadDpiAwarenessContext());
    if awareness != DPI_AWARENESS_PER_MONITOR_AWARE {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let (w_tid, w_band, w_topmost, w_minimized, w_arranged, is_top_level) = {
        let d = w.data();
        (
            w.tid,
            d.window_band,
            d.topmost,
            d.minimized,
            is_arranged_data(&d),
            is_top_level_data(&d),
        )
    };
    if !is_top_level || w_tid == tid {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let after = insert_after as usize;
    let after_weak = if after != 0 {
        if after == window::DESKTOP_HWND
            || after == h
            || !process::job_allows_session_handle(after)
        {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let Some(aw) = window::get(after) else {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let (a_top_level, a_band, a_topmost) = {
            let d = aw.data();
            (is_top_level_data(&d), d.window_band, d.topmost)
        };
        if !a_top_level {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if w_band != a_band {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        if w_topmost != a_topmost {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Some(Arc::downgrade(&aw))
    } else {
        None
    };

    if message::IsHungAppWindow(hwnd) != FALSE || !window::hung_window_from_ghost(hwnd).is_null() {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    // Retail NtUserShellSetWindowPos (22000 0x201a82, 26100 0x2a86ae):
    // SSWPO_ACTIVATE with non-NULL insert_after fails ERROR_INVALID_PARAMETER.
    if (options & SSWPO_ACTIVATE) != 0 && after != 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut effective_state = state;
    let parsed_rect = if !rect.is_null() {
        let Some(rc) = read_guest_rect(rect) else {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if checked_rect_size(rc).is_none() {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Some(rc)
    } else {
        if (options & (SSWPO_MIGRATE_MONITOR | SSWPO_SET_RESTORE_RECT)) != 0 {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if state == SSWPS_ARRANGED {
            if (options & SSWPO_ACTIVATE) == 0 && after == 0 {
                set_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            if w_minimized {
                effective_state = SSWPS_NORMAL;
            } else if !w_arranged {
                set_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
        None
    };

    // Fail honestly rather than silently ignoring unimplemented option paths.
    if (options & SSWPO_NO_NOTIFY) != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if effective_state == SSWPS_ARRANGED && (options & SSWPO_SET_RESTORE_RECT) != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if (options & SSWPO_MIGRATE_MONITOR) != 0
        && !matches!(effective_state, SSWPS_MAXIMIZE | SSWPS_MINIMIZE)
    {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }

    // Retail ShellWindowPos::PositionWindowAsync (22000 0x238c08..0x238cbc,
    // 26100 0x2c52de..0x2c53a7): RunForegroundAccessCheck before queuing, then
    // clear SSWPO_NOACTIVATE | SSWPO_NOZORDER when SSWPO_ACTIVATE is set.
    let mut effective_options = options;
    if (effective_options & SSWPO_ACTIVATE) != 0 {
        if input::foreground_locked() {
            set_error(ERROR_INVALID_STATE);
            return FALSE;
        }
        effective_options &= !(SSWPO_NOACTIVATE | SSWPO_NOZORDER);
    }

    if !grant.is_live() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let Some(q) = message::queue_of(w_tid) else {
        set_error(err::ERROR_OUTOFMEMORY);
        return FALSE;
    };
    let target_weak = Arc::downgrade(&w);
    let _ = request_id;
    q.call(move || unsafe {
        apply_shell_window_pos(
            target_weak,
            after_weak,
            grant,
            parsed_rect,
            effective_state,
            effective_options,
        );
    });
    TRUE
}

/// Target-thread execution counterpart to `win32kfull!ShellWindowPos::xxxProcessPositionEvent`
/// (`10.0.22000.194` RVA `0x239b08`, `10.0.26100.863` RVA `0x2c59c0`),
/// `AdvancedWindowPos::xxxApplyWindowPos` (`0x24cf84`), and
/// `WindowArrangement::xxxSetSnapArrangementPos` (`0x14cc60`).
unsafe fn apply_shell_window_pos(
    target_weak: Weak<window::Window>,
    after_weak: Option<Weak<window::Window>>,
    grant: QueuedIamGrant,
    rect: Option<RECT>,
    state: u32,
    options: u32,
) {
    let Some(w) = live_eligible_target_with_grant(&target_weak, &grant) else {
        return;
    };
    let hwnd = w.hwnd as HWND;
    let force_foreground = (options & SSWPO_ACTIVATE) != 0;
    let no_activate = (options & SSWPO_NOACTIVATE) != 0;
    let no_zorder = (options & SSWPO_NOZORDER) != 0;
    // Retail AdvancedWindowPos::xxxApplyWindowPos (22000 0x24d12f..0x24d148):
    // for NORMAL/MAXIMIZE, SWP_NOZORDER applies only with SSWPO_NOACTIVATE.
    let effective_no_zorder = !force_foreground && no_activate && no_zorder;
    let rect_sized = rect.and_then(|r| checked_rect_size(r).map(|(rw, rh)| (r, rw, rh)));
    let update_normal_rect = (options & SSWPO_SET_RESTORE_RECT) != 0 && rect_sized.is_some();

    match state {
        SSWPS_NORMAL => {
            let (minimized, maximized, was_arranged, prev_normal, prev_arranged) = {
                let d = w.data();
                (
                    d.minimized,
                    d.maximized,
                    is_arranged_data(&d),
                    d.normal,
                    d.arranged,
                )
            };

            if minimized || maximized {
                w.data().arranged = None;
                // SW_SHOWNOACTIVATE restores directly to normal without
                // re-maximizing when restore_maximized was set, and never activates.
                let _ = window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
                let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                    return;
                };
                let still_min_or_max = {
                    let mut d = cur.data();
                    if d.minimized {
                        if d.arranged.is_none() {
                            d.arranged = prev_arranged;
                        }
                        true
                    } else {
                        d.maximized
                    }
                };
                if still_min_or_max {
                    return;
                }

                let z = resolve_zorder(
                    &cur,
                    after_weak.as_ref(),
                    effective_no_zorder,
                    force_foreground,
                    no_activate,
                );
                if let Some((rc, rw, rh)) = rect_sized {
                    let mut flags = window::SWP_SHOWWINDOW | window::SWP_NOACTIVATE;
                    let z_hwnd = match z {
                        ZOrderTarget::After(ah) => ah,
                        ZOrderTarget::Top => window::HWND_TOP as HWND,
                        ZOrderTarget::None => {
                            flags |= window::SWP_NOZORDER;
                            window::HWND_TOP as HWND
                        }
                    };
                    if window::SetWindowPos(hwnd, z_hwnd, rc.left, rc.top, rw, rh, flags) != FALSE {
                        if let Some(after_swp) =
                            live_eligible_target_with_grant(&target_weak, &grant)
                        {
                            let mut d = after_swp.data();
                            if !d.minimized && !d.maximized && d.rect == rc {
                                d.arranged = None;
                                if update_normal_rect {
                                    d.normal = rc;
                                }
                            }
                        }
                    }
                } else if !matches!(z, ZOrderTarget::None) {
                    let z_hwnd = match z {
                        ZOrderTarget::After(ah) => ah,
                        ZOrderTarget::Top => window::HWND_TOP as HWND,
                        ZOrderTarget::None => unreachable!(),
                    };
                    let flags = window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE;
                    let _ = window::SetWindowPos(hwnd, z_hwnd, 0, 0, 0, 0, flags);
                }

                if force_foreground || !no_activate {
                    activate_target_if_allowed(&target_weak, &grant);
                }
            } else if was_arranged {
                let target_rect = rect_sized
                    .or_else(|| checked_rect_size(prev_normal).map(|(rw, rh)| (prev_normal, rw, rh)));
                let z = resolve_zorder(
                    &w,
                    after_weak.as_ref(),
                    effective_no_zorder,
                    force_foreground,
                    no_activate,
                );
                if let Some((rc, rw, rh)) = target_rect {
                    let mut flags = window::SWP_SHOWWINDOW | window::SWP_NOACTIVATE;
                    let z_hwnd = match z {
                        ZOrderTarget::After(ah) => ah,
                        ZOrderTarget::Top => window::HWND_TOP as HWND,
                        ZOrderTarget::None => {
                            flags |= window::SWP_NOZORDER;
                            window::HWND_TOP as HWND
                        }
                    };
                    if window::SetWindowPos(hwnd, z_hwnd, rc.left, rc.top, rw, rh, flags) != FALSE {
                        if let Some(after_swp) =
                            live_eligible_target_with_grant(&target_weak, &grant)
                        {
                            let mut d = after_swp.data();
                            if !d.minimized && !d.maximized && d.rect == rc {
                                d.arranged = None;
                                if update_normal_rect {
                                    d.normal = rc;
                                }
                            }
                        }
                    }
                }
                if force_foreground || !no_activate {
                    activate_target_if_allowed(&target_weak, &grant);
                }
            } else if let Some((rc, rw, rh)) = rect_sized {
                let z = resolve_zorder(
                    &w,
                    after_weak.as_ref(),
                    effective_no_zorder,
                    force_foreground,
                    no_activate,
                );
                let mut flags = window::SWP_SHOWWINDOW | window::SWP_NOACTIVATE;
                let z_hwnd = match z {
                    ZOrderTarget::After(ah) => ah,
                    ZOrderTarget::Top => window::HWND_TOP as HWND,
                    ZOrderTarget::None => {
                        flags |= window::SWP_NOZORDER;
                        window::HWND_TOP as HWND
                    }
                };
                if window::SetWindowPos(hwnd, z_hwnd, rc.left, rc.top, rw, rh, flags) != FALSE {
                    if let Some(after_swp) = live_eligible_target_with_grant(&target_weak, &grant) {
                        let mut d = after_swp.data();
                        if !d.minimized && !d.maximized && d.rect == rc {
                            d.arranged = None;
                            if update_normal_rect {
                                d.normal = rc;
                            }
                        }
                    }
                }
                if force_foreground || !no_activate {
                    activate_target_if_allowed(&target_weak, &grant);
                }
            } else {
                // Already-normal window with NULL rect: reorder only behind an explicit
                // anchor (matching retail 22000 0x24d57c..0x24d588 skipping SWP when
                // rect is empty and no anchor is supplied).
                if let Some(ref aw) = after_weak {
                    if !effective_no_zorder {
                        if let Some(ah) = live_eligible_anchor(&w, aw) {
                            let flags =
                                window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE;
                            let _ = window::SetWindowPos(hwnd, ah, 0, 0, 0, 0, flags);
                        }
                    }
                }
                if force_foreground || !no_activate {
                    activate_target_if_allowed(&target_weak, &grant);
                }
            }
        }
        SSWPS_MAXIMIZE => {
            let (mut was_visible, minimized) = {
                let d = w.data();
                (d.visible, d.minimized)
            };
            if minimized {
                if message::send_message(hwnd as usize, WM_QUERYOPEN, 0, 0) == 0 {
                    return;
                }
                let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                    return;
                };
                was_visible = cur.data().visible;
            }
            if !was_visible {
                message::send_message(hwnd as usize, wm::SHOWWINDOW, 1, 0);
                if live_eligible_target_with_grant(&target_weak, &grant).is_none() {
                    return;
                }
            }

            let mut prev_inherited = None;
            let mut set_inherited = false;
            if (options & SSWPO_MIGRATE_MONITOR) != 0 {
                if let Some((rc, _, _)) = rect_sized {
                    if let Some((hmon, _)) =
                        monitor_work_area_for_rect(rc, MONITOR_DEFAULTTONEAREST)
                    {
                        let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                            return;
                        };
                        let mut d = cur.data();
                        prev_inherited = d.inherited_monitor;
                        d.inherited_monitor = Some(hmon);
                        set_inherited = true;
                    }
                }
            }

            let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                return;
            };
            let Some(bounds) = window::maximize_bounds_for(&cur) else {
                if set_inherited {
                    if let Some(c) = live_same_window(&target_weak) {
                        c.data().inherited_monitor = prev_inherited;
                    }
                }
                return;
            };
            let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                return;
            };
            let Some((bw, bh)) = checked_rect_size(bounds) else {
                if set_inherited {
                    cur.data().inherited_monitor = prev_inherited;
                }
                return;
            };

            let (was_minimized, native) = {
                let mut d = cur.data();
                if update_normal_rect {
                    if let Some((rc, _, _)) = rect_sized {
                        d.normal = rc;
                    }
                } else if !d.maximized && !d.minimized && d.arranged.is_none() {
                    d.normal = d.rect;
                }
                let was_minimized = d.minimized;
                let native = d.native;
                if was_minimized {
                    d.restore_maximized = true;
                }
                d.arranged = None;
                d.maximized = true;
                d.minimized = false;
                d.style = (d.style | ws::MAXIMIZE) & !ws::MINIMIZE;
                (was_minimized, native)
            };
            if was_minimized && native {
                crate::macos::window_minimize(hwnd as usize, false);
            }

            let z = resolve_zorder(
                &cur,
                after_weak.as_ref(),
                effective_no_zorder,
                force_foreground,
                no_activate,
            );
            let mut swp = window::SWP_FRAMECHANGED
                | window::SWP_STATECHANGED
                | window::SWP_SHOWWINDOW
                | window::SWP_NOACTIVATE;
            let z_after = match z {
                ZOrderTarget::After(ah) => ah as usize,
                ZOrderTarget::Top => window::HWND_TOP,
                ZOrderTarget::None => {
                    swp |= window::SWP_NOZORDER;
                    window::HWND_TOP
                }
            };
            window::set_window_pos_impl(
                &cur,
                z_after,
                bounds.left,
                bounds.top,
                bw,
                bh,
                swp,
                true,
            );

            let Some(after_swp) = live_eligible_target_with_grant(&target_weak, &grant) else {
                return;
            };
            if !after_swp.data().maximized {
                return;
            }
            if force_foreground || !no_activate {
                activate_target_if_allowed(&target_weak, &grant);
            }
        }
        SSWPS_MINIMIZE => {
            if force_foreground {
                activate_target_if_allowed(&target_weak, &grant);
                if live_eligible_target_with_grant(&target_weak, &grant).is_none() {
                    return;
                }
            }
            let cmd = if no_activate {
                window::SW_SHOWMINNOACTIVE
            } else {
                window::SW_MINIMIZE
            };
            let _ = window::ShowWindow(hwnd, cmd);
            let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                return;
            };
            let migrate_hmon = if (options & SSWPO_MIGRATE_MONITOR) != 0 {
                rect_sized
                    .and_then(|(rc, _, _)| monitor_work_area_for_rect(rc, MONITOR_DEFAULTTONEAREST))
                    .map(|(hmon, _)| hmon)
            } else {
                None
            };
            let is_minimized = {
                let mut d = cur.data();
                if d.minimized {
                    if update_normal_rect {
                        if let Some((rc, _, _)) = rect_sized {
                            d.arranged = None;
                            d.normal = rc;
                        }
                    }
                    if let Some(hmon) = migrate_hmon {
                        d.inherited_monitor = Some(hmon);
                    }
                    true
                } else {
                    false
                }
            };
            if !is_minimized {
                return;
            }
            if let Some(ref aw) = after_weak {
                if !no_zorder {
                    if let Some(ah) = live_eligible_anchor(&cur, aw) {
                        let _ = window::SetWindowPos(
                            hwnd,
                            ah,
                            0,
                            0,
                            0,
                            0,
                            window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        SSWPS_ARRANGED => {
            if let Some((rc, rw, rh)) = rect_sized {
                // Retail WindowArrangement::xxxSetSnapArrangementPos requires a
                // visible WS_THICKFRAME window and a snap rect inside a monitor's
                // work area touching a left/right corner edge pair.
                let (visible, thickframe, minimized, maximized, prev_normal) = {
                    let d = w.data();
                    let was_arr = is_arranged_data(&d);
                    let normal = if !d.minimized && !d.maximized && !was_arr {
                        d.rect
                    } else {
                        d.normal
                    };
                    (
                        d.visible,
                        (d.style & ws::THICKFRAME) != 0,
                        d.minimized,
                        d.maximized,
                        normal,
                    )
                };
                if !visible || !thickframe {
                    return;
                }
                let Some((_, work)) = monitor_work_area_for_rect(rc, MONITOR_DEFAULTTONULL) else {
                    return;
                };
                if !is_snap_rect_in_work_area(rc, work) {
                    return;
                }
                if minimized || maximized {
                    let _ = window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
                }
                let Some(cur) = live_eligible_target_with_grant(&target_weak, &grant) else {
                    return;
                };
                let still_snap_eligible = {
                    let d = cur.data();
                    d.visible && !d.minimized && !d.maximized && (d.style & ws::THICKFRAME) != 0
                };
                if !still_snap_eligible {
                    return;
                }
                let z = resolve_zorder(
                    &cur,
                    after_weak.as_ref(),
                    effective_no_zorder,
                    force_foreground,
                    no_activate,
                );
                let mut flags = window::SWP_SHOWWINDOW | window::SWP_NOACTIVATE;
                let z_hwnd = match z {
                    ZOrderTarget::After(ah) => ah,
                    ZOrderTarget::Top => window::HWND_TOP as HWND,
                    ZOrderTarget::None => {
                        flags |= window::SWP_NOZORDER;
                        window::HWND_TOP as HWND
                    }
                };
                if window::SetWindowPos(hwnd, z_hwnd, rc.left, rc.top, rw, rh, flags) == FALSE {
                    return;
                }
                let Some(after_swp) = live_eligible_target_with_grant(&target_weak, &grant) else {
                    return;
                };
                let committed = {
                    let mut d = after_swp.data();
                    if d.visible
                        && !d.minimized
                        && !d.maximized
                        && (d.style & ws::THICKFRAME) != 0
                        && d.rect == rc
                    {
                        d.arranged = Some(rc);
                        d.normal = prev_normal;
                        true
                    } else {
                        false
                    }
                };
                if committed && (force_foreground || !no_activate) {
                    activate_target_if_allowed(&target_weak, &grant);
                }
            } else {
                if !is_arranged_data(&w.data()) {
                    return;
                }
                if let Some(ref aw) = after_weak {
                    // Retail 0x239f68..0x23a01d: pure Z-order change for arranged window.
                    if !effective_no_zorder {
                        if let Some(ah) = live_eligible_anchor(&w, aw) {
                            let _ = window::SetWindowPos(
                                hwnd,
                                ah,
                                0,
                                0,
                                0,
                                0,
                                window::SWP_NOSIZE
                                    | window::SWP_NOMOVE
                                    | window::SWP_NOACTIVATE
                                    | window::SWP_NOOWNERZORDER,
                            );
                        }
                    }
                } else if force_foreground {
                    // Retail 0x23a01f: pure foreground activation for arranged window.
                    activate_target_if_allowed(&target_weak, &grant);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::iam284::{NtUserAcquireIAMKey, NtUserEnableIAMAccess};
    use super::super::tests::pump_until;
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, register_typed_host_wndproc, LPARAM, LRESULT, POINT,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::mpsc;

    const DPI_CTX_UNAWARE: isize = -1;
    const DPI_CTX_SYSTEM_AWARE: isize = -2;
    const DPI_CTX_PER_MONITOR_V2: isize = -4;
    const GW_HWNDNEXT: u32 = 2;
    const LSFW_LOCK: u32 = 1;
    const LSFW_UNLOCK: u32 = 2;
    const PAGE_STRIDE: usize = 0x4000;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    // Callback hook controls for callback identity & geometry revalidation tests.
    // Mode: 0 = pass through, 1 = hijack WM_WINDOWPOSCHANGING rect,
    // 2 = veto WM_WINDOWPOSCHANGING move/size, 3 = destroy in WM_WINDOWPOSCHANGED,
    // 4 = destroy in WM_ACTIVATE, 5 = lock foreground in WM_WINDOWPOSCHANGING,
    // 6 = request caller IAM revocation in WM_WINDOWPOSCHANGING and wait for ack.
    static HOOK_MODE: AtomicU32 = AtomicU32::new(0);
    static HOOK_TARGET: AtomicUsize = AtomicUsize::new(0);
    static HOOK_HITS: AtomicU32 = AtomicU32::new(0);
    static HOOK_HIJACK_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(150);
    static HOOK_HIJACK_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(160);
    static HOOK_REVOKE_REQ: AtomicBool = AtomicBool::new(false);
    static HOOK_REVOKE_DONE: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn hook_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mode = HOOK_MODE.load(Ordering::Acquire);
        if mode != 0 && hwnd as usize == HOOK_TARGET.load(Ordering::Acquire) {
            match mode {
                1 if msg == wm::WINDOWPOSCHANGING => {
                    let wp = lparam as *mut window::WINDOWPOS;
                    if !wp.is_null() && ((*wp).flags & (window::SWP_NOMOVE | window::SWP_NOSIZE)) == 0
                    {
                        (*wp).x = HOOK_HIJACK_X.load(Ordering::Acquire);
                        (*wp).y = HOOK_HIJACK_Y.load(Ordering::Acquire);
                        (*wp).cx = 190;
                        (*wp).cy = 140;
                        HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    }
                }
                2 if msg == wm::WINDOWPOSCHANGING => {
                    let wp = lparam as *mut window::WINDOWPOS;
                    if !wp.is_null() {
                        (*wp).flags |= window::SWP_NOMOVE | window::SWP_NOSIZE;
                        HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    }
                }
                3 if msg == wm::WINDOWPOSCHANGED => {
                    HOOK_MODE.store(0, Ordering::Release);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    let _ = window::DestroyWindow(hwnd);
                    return 0;
                }
                4 if msg == wm::ACTIVATE && (wparam & 0xFFFF) != 0 => {
                    HOOK_MODE.store(0, Ordering::Release);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    let _ = window::DestroyWindow(hwnd);
                    return 0;
                }
                5 if msg == wm::WINDOWPOSCHANGING => {
                    HOOK_MODE.store(0, Ordering::Release);
                    let _ = input::LockSetForegroundWindow(LSFW_LOCK);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                }
                6 if msg == wm::WINDOWPOSCHANGING => {
                    HOOK_MODE.store(0, Ordering::Release);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    HOOK_REVOKE_DONE.store(false, Ordering::Release);
                    HOOK_REVOKE_REQ.store(true, Ordering::Release);
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while !HOOK_REVOKE_DONE.load(Ordering::Acquire)
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                _ => {}
            }
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class_proc(name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(name);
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

    unsafe fn register_class(name: &str) -> Vec<u16> {
        register_class_proc(name, WNDPROC_HANDLE_DEF_WINDOW_W)
    }

    unsafe fn create_win(
        cls: &[u16],
        exstyle: u32,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        window::CreateWindowExW(
            exstyle,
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

    fn drain_queue() {
        // Shell requests are sent work. Peeking posted messages until empty
        // would spin on an invalid paint region without dispatching WM_PAINT.
        message::process_sent(&message::current_queue());
    }

    fn zorder_pos(hwnd: HWND) -> Option<usize> {
        let h = hwnd as usize;
        window::top_level_windows().iter().position(|&v| v == h)
    }

    #[test]
    fn raise_lower_shell_window_gates_activation_and_zorder() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let hook_proc = register_typed_host_wndproc(hook_wndproc);
            let cls = register_class_proc("position294_raise_cls", hook_proc);
            let shell = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 0, 0, 80, 80, null_mut());
            let app = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 20, 20, 80, 80, null_mut());
            let topmost = create_win(
                &cls,
                ws::EX_TOPMOST,
                ws::POPUP | ws::VISIBLE,
                40,
                40,
                80,
                80,
                null_mut(),
            );
            let msg_only = create_win(
                &cls,
                0,
                ws::POPUP,
                0,
                0,
                16,
                16,
                window::HWND_MESSAGE as HWND,
            );
            assert!(
                !shell.is_null() && !app.is_null() && !topmost.is_null() && !msg_only.is_null()
            );

            // 1. Invalid handles -> ERROR_INVALID_WINDOW_HANDLE.
            set_error(0);
            assert_eq!(NtUserRaiseLowerShellWindow(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            set_error(0);
            assert_eq!(
                NtUserRaiseLowerShellWindow(0x1234_5678usize as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // 2. Desktop & message-only rejected preserving LastError.
            set_error(0x2940_0001);
            assert_eq!(
                NtUserRaiseLowerShellWindow(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x2940_0001);

            set_error(0x2940_0002);
            assert_eq!(NtUserRaiseLowerShellWindow(msg_only, FALSE), FALSE);
            assert_eq!(teb::last_error(), 0x2940_0002);

            // 3. Before shell registration -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(NtUserRaiseLowerShellWindow(shell, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 4. Register shell window (SetShellWindowEx lowers it to HWND_BOTTOM).
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            assert!(zorder_pos(shell).unwrap() > zorder_pos(app).unwrap());

            // Non-shell window -> ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(NtUserRaiseLowerShellWindow(app, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Activate app first so raise demonstrably moves foreground to shell.
            input::SetActiveWindow(app);
            assert_eq!(input::GetForegroundWindow(), app);

            let mut rect_before = RECT::default();
            assert_eq!(window::GetWindowRect(shell, &mut rect_before), TRUE);

            // 5. Raise shell window (f_raise != 0): activates foreground & raises above app,
            //    staying below WS_EX_TOPMOST and preserving geometry & LastError.
            set_error(0x2940_0003);
            assert_eq!(NtUserRaiseLowerShellWindow(shell, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2940_0003);
            assert_eq!(input::GetForegroundWindow(), shell);
            assert_eq!(input::GetActiveWindow(), shell);
            assert!(zorder_pos(shell).unwrap() < zorder_pos(app).unwrap());
            assert!(zorder_pos(topmost).unwrap() < zorder_pos(shell).unwrap());

            let mut rect_after = RECT::default();
            assert_eq!(window::GetWindowRect(shell, &mut rect_after), TRUE);
            assert_eq!(rect_after, rect_before);

            // 6. Lower shell window (f_raise == 0): sends shell to HWND_BOTTOM preserving LastError.
            set_error(0x2940_0004);
            assert_eq!(NtUserRaiseLowerShellWindow(shell, FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x2940_0004);
            assert!(zorder_pos(shell).unwrap() > zorder_pos(app).unwrap());

            // 6b. Raising shell while foreground is locked MUST NOT globally unlock foreground.
            input::SetActiveWindow(app);
            assert_eq!(input::GetForegroundWindow(), app);
            assert_eq!(input::LockSetForegroundWindow(LSFW_LOCK), TRUE);
            assert!(input::foreground_locked());
            set_error(0x2940_0005);
            assert_eq!(NtUserRaiseLowerShellWindow(shell, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2940_0005);
            assert_eq!(input::GetForegroundWindow(), shell);
            assert!(input::foreground_locked());
            set_error(0);
            assert_eq!(input::SetForegroundWindow(app), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(input::LockSetForegroundWindow(LSFW_UNLOCK), TRUE);
            assert!(!input::foreground_locked());
            assert_eq!(NtUserRaiseLowerShellWindow(shell, FALSE), TRUE);

            // 7. Callback destruction during WM_ACTIVATE on raise returns FALSE cleanly.
            input::SetActiveWindow(app);
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(shell as usize, Ordering::Release);
            HOOK_MODE.store(4, Ordering::Release);
            assert_eq!(NtUserRaiseLowerShellWindow(shell, TRUE), FALSE);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert!(window::get(shell as usize).is_none());
            HOOK_MODE.store(0, Ordering::Release);
            HOOK_TARGET.store(0, Ordering::Release);

            // 8. Destroyed shell clears registration -> ERROR_ACCESS_DENIED again.
            set_error(0);
            assert_eq!(NtUserRaiseLowerShellWindow(app, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(msg_only), TRUE);
            assert_eq!(window::DestroyWindow(topmost), TRUE);
            assert_eq!(window::DestroyWindow(app), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn shell_set_window_pos_gates_and_async_positioning() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("position294_sswp_cls");
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            let same_thread = create_win(
                &cls,
                0,
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                20,
                20,
                200,
                160,
                null_mut(),
            );
            assert!(!shell.is_null() && !same_thread.is_null());

            // Spawn target app thread owning the target windows and pumping messages.
            let cls_w = cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel();
            let (tx_cmd, rx_cmd) = mpsc::channel::<bool>();
            let (tx_pumped, rx_pumped) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let target = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    40,
                    40,
                    240,
                    180,
                    null_mut(),
                );
                let anchor = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    80,
                    80,
                    240,
                    180,
                    null_mut(),
                );
                let topmost = create_win(
                    &cls_w,
                    ws::EX_TOPMOST,
                    ws::POPUP | ws::VISIBLE,
                    10,
                    10,
                    100,
                    100,
                    null_mut(),
                );
                let child = create_win(&cls_w, 0, ws::CHILD | ws::VISIBLE, 0, 0, 40, 40, target);
                let msg_only = create_win(
                    &cls_w,
                    0,
                    ws::POPUP,
                    0,
                    0,
                    16,
                    16,
                    window::HWND_MESSAGE as HWND,
                );
                let ghost = create_win(&cls_w, 0, ws::POPUP, 0, 0, 40, 40, null_mut());
                let hung_dummy = create_win(&cls_w, 0, ws::POPUP, 0, 0, 40, 40, null_mut());
                assert_eq!(window::register_ghost_window(ghost, hung_dummy), TRUE);
                drain_queue();
                tx_ready
                    .send((
                        target as usize,
                        anchor as usize,
                        topmost as usize,
                        child as usize,
                        msg_only as usize,
                        ghost as usize,
                        hung_dummy as usize,
                    ))
                    .unwrap();
                while let Ok(keep_going) = rx_cmd.recv() {
                    drain_queue();
                    tx_pumped.send(()).unwrap();
                    if !keep_going {
                        break;
                    }
                }
                let _ = window::DestroyWindow(ghost);
                let _ = window::DestroyWindow(hung_dummy);
                let _ = window::DestroyWindow(msg_only);
                let _ = window::DestroyWindow(topmost);
                let _ = window::DestroyWindow(anchor);
                let _ = window::DestroyWindow(target);
            });

            let (target_u, anchor_u, topmost_u, child_u, msg_u, ghost_u, _hung_u) =
                pump_until(|| rx_ready.try_recv().ok());
            let target = target_u as HWND;
            let anchor = anchor_u as HWND;
            let topmost = topmost_u as HWND;
            let child = child_u as HWND;
            let msg_only = msg_u as HWND;
            let ghost = ghost_u as HWND;

            let pump_worker = || {
                tx_cmd.send(true).unwrap();
                pump_until(|| rx_pumped.try_recv().ok());
            };

            // 1. Pre-IAM gate -> ERROR_ACCESS_DENIED even on bad args.
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(null_mut(), null_mut(), null(), 99, 0xFF, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Register shell & enable IAM.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // 2. Options mask & state range checks.
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), 0, 0x40, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), 4, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 3. Non-Per-Monitor DPI awareness -> ERROR_ACCESS_DENIED.
            let prev = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_UNAWARE);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let _ = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_SYSTEM_AWARE);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let _ = u32_misc::SetThreadDpiAwarenessContext(prev);

            // 4. Target handle / top-level / cross-thread checks.
            for bad in [
                null_mut(),
                0x1234_5678usize as HWND,
                window::DESKTOP_HWND as HWND,
                child,
                msg_only,
                same_thread,
            ] {
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(bad, null_mut(), null(), 0, 0, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 5. insert_after checks: pseudo-handles, self, child, msg-only, topmost, ZBID.
            for bad_after in [
                window::HWND_BOTTOM as HWND,
                window::HWND_TOPMOST as HWND,
                window::HWND_NOTOPMOST as HWND,
                window::DESKTOP_HWND as HWND,
                target,
                child,
                msg_only,
                topmost,
            ] {
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(target, bad_after, null(), 0, 0, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            {
                let a_arc = window::get(anchor_u).unwrap();
                a_arc.data().window_band = 2;
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(target, anchor, null(), 0, 0, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                a_arc.data().window_band = 1;
            }

            // 6. Ghost window -> ERROR_INVALID_STATE.
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(ghost, null_mut(), null(), 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 7. SSWPO_ACTIVATE with insert_after -> ERROR_INVALID_PARAMETER (retail 22000 0x201a82).
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, anchor, null(), SSWPS_NORMAL, SSWPO_ACTIVATE, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 8. Foreground lock rejects SSWPO_ACTIVATE with ERROR_INVALID_STATE,
            //    while rect/state validation runs first and returns ERROR_INVALID_PARAMETER.
            input::SetActiveWindow(same_thread);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(input::LockSetForegroundWindow(LSFW_LOCK), TRUE);
            assert!(input::foreground_locked());
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), SSWPS_NORMAL, SSWPO_ACTIVATE, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE | SSWPO_NOACTIVATE,
                    0,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    0x10usize as *const RECT,
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE,
                    0,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(input::LockSetForegroundWindow(LSFW_UNLOCK), TRUE);
            assert!(!input::foreground_locked());

            // 9. Invalid rect ptr, PAGE_NOACCESS / straddling rect (read_guest_io_bytes),
            //    overflowing/empty/inverted rects, NULL rect with 0x0C,
            //    and NULL rect with SSWPS_ARRANGED on non-arranged window.
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), 0x10usize as *const RECT, 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let pages = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(PAGE_STRIDE).cast::<c_void>(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    pages.add(PAGE_STRIDE).cast::<RECT>(),
                    SSWPS_NORMAL,
                    0,
                    0,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    pages.add(PAGE_STRIDE - 8).cast::<RECT>(),
                    SSWPS_NORMAL,
                    0,
                    0,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);

            for bad_rc in [
                RECT::new(i32::MIN, 0, 100, 100),
                RECT::new(0, i32::MIN, 100, 100),
                RECT::new(100, 100, 100, 200),
                RECT::new(200, 100, 100, 200),
            ] {
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(target, null_mut(), &bad_rc, SSWPS_NORMAL, 0, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            for bad_opt in [SSWPO_MIGRATE_MONITOR, SSWPO_SET_RESTORE_RECT] {
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(target, null_mut(), null(), 0, bad_opt, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), SSWPS_ARRANGED, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_ARRANGED,
                    SSWPO_ACTIVATE,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 10. Unimplemented options fail honestly with ERROR_NOT_SUPPORTED (no fake success).
            let work = monitor::primary_work_area();
            let valid_rc = RECT::new(
                work.left + 80,
                work.top + 80,
                work.left + 320,
                work.top + 260,
            );
            for (rc_ptr, st, opt) in [
                (null(), SSWPS_NORMAL, SSWPO_NO_NOTIFY),
                (&valid_rc as *const RECT, SSWPS_ARRANGED, SSWPO_SET_RESTORE_RECT),
                (&valid_rc as *const RECT, SSWPS_NORMAL, SSWPO_MIGRATE_MONITOR),
            ] {
                set_error(0);
                assert_eq!(
                    NtUserShellSetWindowPos(target, null_mut(), rc_ptr, st, opt, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }

            // 11. Real async SSWPS_NORMAL with unaligned RECT + insert_after + SSWPO_NOACTIVATE.
            input::SetActiveWindow(same_thread);
            let moved_rc = RECT::new(
                work.left + 110,
                work.top + 95,
                work.left + 430,
                work.top + 355,
            );
            let mut unaligned_buf = [0u8; 20];
            unaligned_buf[1..17]
                .copy_from_slice(&std::mem::transmute::<RECT, [u8; 16]>(moved_rc));
            let unaligned_ptr = unaligned_buf.as_ptr().add(1).cast::<RECT>();

            set_error(0x2940_1001);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    anchor,
                    unaligned_ptr,
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    7,
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2940_1001);
            pump_worker();

            let mut got_rc = RECT::default();
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, moved_rc);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(window::IsWindowArranged(target), FALSE);

            // 12. SSWPS_NORMAL with SSWPO_ACTIVATE | SSWPO_NOACTIVATE | SSWPO_NOZORDER
            //     and NULL rect: retail PositionWindowAsync strips NOACTIVATE|NOZORDER
            //     and activates foreground without reordering an already-normal window.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE | SSWPO_NOACTIVATE | SSWPO_NOZORDER,
                    71,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(input::GetForegroundWindow(), target);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);

            // 12b. SSWPS_MAXIMIZE | SSWPO_NOACTIVATE genuinely maximizes without activating.
            input::SetActiveWindow(same_thread);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_MAXIMIZE,
                    SSWPO_NOACTIVATE | SSWPO_NOZORDER,
                    72,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::IsZoomed(target), TRUE);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);

            // 13. Real async SSWPS_MAXIMIZE with SSWPO_SET_RESTORE_RECT | SSWPO_MIGRATE_MONITOR.
            let restore_rc = RECT::new(
                work.left + 60,
                work.top + 70,
                work.left + 360,
                work.top + 290,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &restore_rc,
                    SSWPS_MAXIMIZE,
                    SSWPO_SET_RESTORE_RECT | SSWPO_MIGRATE_MONITOR,
                    8,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::IsZoomed(target), TRUE);
            let mut wp = window::WINDOWPLACEMENT {
                length: std::mem::size_of::<window::WINDOWPLACEMENT>() as u32,
                flags: 0,
                show_cmd: 0,
                min_pos: POINT { x: 0, y: 0 },
                max_pos: POINT { x: 0, y: 0 },
                normal: RECT::default(),
            };
            assert_eq!(window::GetWindowPlacement(target, &mut wp), TRUE);
            let target_work = monitor::work_area_for_window(target_u);
            assert_eq!(
                wp.normal,
                RECT::new(
                    restore_rc.left - target_work.left,
                    restore_rc.top - target_work.top,
                    restore_rc.right - target_work.left,
                    restore_rc.bottom - target_work.top,
                )
            );

            // 14. Real async SSWPS_MINIMIZE with SSWPO_NOACTIVATE | SSWPO_MIGRATE_MONITOR.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &restore_rc,
                    SSWPS_MINIMIZE,
                    SSWPO_NOACTIVATE | SSWPO_MIGRATE_MONITOR,
                    9,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::IsIconic(target), TRUE);
            assert_eq!(
                monitor::MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST),
                monitor::MonitorFromRect(&restore_rc, MONITOR_DEFAULTTONEAREST)
            );

            // 15. SSWPS_ARRANGED with NULL rect + SSWPO_ACTIVATE on minimized window:
            //     remaps state 3 -> 0 (restore to normal) and activates foreground.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_ARRANGED,
                    SSWPO_ACTIVATE,
                    10,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::IsIconic(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, restore_rc);
            assert_eq!(input::GetForegroundWindow(), target);

            // 16. SSWPS_ARRANGED with work-area left-half snap rect -> sets real WinData.arranged
            //     (IsWindowArranged == TRUE), enables NULL-rect Z-order reorder under SSWPS_ARRANGED,
            //     then SSWPS_NORMAL restores pre-snap normal rect and clears WinData.arranged.
            let snap_rc = RECT::new(
                work.left,
                work.top,
                work.left + work.width() / 2,
                work.bottom,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &snap_rc,
                    SSWPS_ARRANGED,
                    SSWPO_NOACTIVATE,
                    11,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, snap_rc);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(window::get(target_u).unwrap().data().arranged, Some(snap_rc));
            assert_eq!(window::GetWindowPlacement(target, &mut wp), TRUE);
            assert_eq!(
                wp.normal,
                RECT::new(
                    restore_rc.left - target_work.left,
                    restore_rc.top - target_work.top,
                    restore_rc.right - target_work.left,
                    restore_rc.bottom - target_work.top,
                )
            );

            // NULL-rect Z-order under SSWPS_ARRANGED succeeds while arranged.
            assert_eq!(
                NtUserShellSetWindowPos(target, anchor, null(), SSWPS_ARRANGED, 0, 12),
                TRUE
            );
            pump_worker();
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, snap_rc);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            // SSWPS_NORMAL with NULL rect restores back to pre-snap restore_rc and clears arranged.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    13,
                ),
                TRUE
            );
            pump_worker();
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, restore_rc);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::get(target_u).unwrap().data().arranged, None);

            // 17. Shell teardown revokes IAM -> ERROR_ACCESS_DENIED.
            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), null(), 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            tx_cmd.send(false).unwrap();
            pump_until(|| rx_pumped.try_recv().ok());
            pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(same_thread), TRUE);
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn shell_set_window_pos_revalidates_queued_state_and_callbacks() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let hook_proc = register_typed_host_wndproc(hook_wndproc);
            let cls = register_class_proc("position294_reval_cls", hook_proc);
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            let same_thread = create_win(
                &cls,
                0,
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                20,
                20,
                200,
                160,
                null_mut(),
            );
            assert!(!shell.is_null() && !same_thread.is_null());

            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // Commands sent to worker: 0 = stop, 1 = drain, 2 = destroy anchor_tmp then drain.
            let cls_w = cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel();
            let (tx_cmd, rx_cmd) = mpsc::channel::<u32>();
            let (tx_pumped, rx_pumped) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let target = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    50,
                    50,
                    220,
                    160,
                    null_mut(),
                );
                let anchor = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    90,
                    90,
                    220,
                    160,
                    null_mut(),
                );
                let mut anchor_tmp = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    130,
                    130,
                    220,
                    160,
                    null_mut(),
                );
                drain_queue();
                tx_ready
                    .send((target as usize, anchor as usize, anchor_tmp as usize))
                    .unwrap();
                while let Ok(cmd) = rx_cmd.recv() {
                    if cmd == 2 && !anchor_tmp.is_null() {
                        let _ = window::DestroyWindow(anchor_tmp);
                        anchor_tmp = null_mut();
                    }
                    drain_queue();
                    tx_pumped.send(()).unwrap();
                    if cmd == 0 {
                        break;
                    }
                }
                if !anchor_tmp.is_null() {
                    let _ = window::DestroyWindow(anchor_tmp);
                }
                if window::exists(anchor as usize) {
                    let _ = window::DestroyWindow(anchor);
                }
                if window::exists(target as usize) {
                    let _ = window::DestroyWindow(target);
                }
            });

            let (target_u, anchor_u, anchor_tmp_u) = pump_until(|| rx_ready.try_recv().ok());
            let target = target_u as HWND;
            let anchor = anchor_u as HWND;
            let anchor_tmp = anchor_tmp_u as HWND;

            let pump = |cmd: u32| {
                tx_cmd.send(cmd).unwrap();
                pump_until(|| rx_pumped.try_recv().ok());
            };

            // Place target directly after anchor first (pure normal Z-order).
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    anchor,
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    1,
                ),
                TRUE
            );
            pump(1);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);

            // 1. Queued anchor band mutation before delivery suppresses Z-order change
            //    and does NOT promote target to HWND_TOP.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    anchor_tmp,
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    2,
                ),
                TRUE
            );
            window::get(anchor_tmp_u).unwrap().data().window_band = 2;
            pump(1);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);
            window::get(anchor_tmp_u).unwrap().data().window_band = 1;

            // 2. Queued anchor topmost mutation before delivery suppresses Z-order change.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    anchor_tmp,
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    3,
                ),
                TRUE
            );
            window::get(anchor_tmp_u).unwrap().data().topmost = true;
            pump(1);
            assert_eq!(window::GetWindow(anchor, GW_HWNDNEXT), target);
            window::get(anchor_tmp_u).unwrap().data().topmost = false;

            // 3. Queued anchor destroyed before delivery: geometry still applies,
            //    and Z-order stays below anchor (never promoted to HWND_TOP).
            let work = monitor::primary_work_area();
            let moved_rc = RECT::new(
                work.left + 70,
                work.top + 80,
                work.left + 310,
                work.top + 250,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    anchor_tmp,
                    &moved_rc,
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    4,
                ),
                TRUE
            );
            pump(2);
            let mut got_rc = RECT::default();
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, moved_rc);
            assert!(zorder_pos(anchor).unwrap() < zorder_pos(target).unwrap());

            // 4. Queued SSWPO_ACTIVATE (both NULL rect and non-null rect, plus SSWPS_MAXIMIZE)
            //    never auto-activates bypassing LockSetForegroundWindow(LSFW_LOCK) engaged
            //    after queuing and before delivery, and never clears the lock.
            input::SetActiveWindow(same_thread);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            let locked_rc = RECT::new(
                work.left + 90,
                work.top + 95,
                work.left + 330,
                work.top + 265,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &locked_rc,
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE,
                    5,
                ),
                TRUE
            );
            assert_eq!(input::LockSetForegroundWindow(LSFW_LOCK), TRUE);
            pump(1);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, locked_rc);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert!(input::foreground_locked());
            assert_eq!(input::LockSetForegroundWindow(LSFW_UNLOCK), TRUE);

            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_MAXIMIZE,
                    SSWPO_ACTIVATE,
                    51,
                ),
                TRUE
            );
            assert_eq!(input::LockSetForegroundWindow(LSFW_LOCK), TRUE);
            pump(1);
            assert_eq!(window::IsZoomed(target), TRUE);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert!(input::foreground_locked());
            assert_eq!(input::LockSetForegroundWindow(LSFW_UNLOCK), TRUE);

            // Restore target to normal before subsequent callback tests.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &moved_rc,
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    52,
                ),
                TRUE
            );
            pump(1);
            assert_eq!(window::IsZoomed(target), FALSE);

            // 4b. Callback-time LockSetForegroundWindow during WM_WINDOWPOSCHANGING
            //     blocks SSWPO_ACTIVATE right before input::SetForegroundWindow.
            input::SetActiveWindow(same_thread);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            let cb_lock_rc = RECT::new(
                work.left + 105,
                work.top + 100,
                work.left + 345,
                work.top + 270,
            );
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(target_u, Ordering::Release);
            HOOK_MODE.store(5, Ordering::Release);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &cb_lock_rc,
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE,
                    53,
                ),
                TRUE
            );
            pump(1);
            HOOK_MODE.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, cb_lock_rc);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert!(input::foreground_locked());
            assert_eq!(input::LockSetForegroundWindow(LSFW_UNLOCK), TRUE);

            // 4c. Queued request dropped at delivery if caller IAM is revoked before pump.
            let revoked_rc = RECT::new(
                work.left + 150,
                work.top + 140,
                work.left + 390,
                work.top + 310,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &revoked_rc,
                    SSWPS_NORMAL,
                    SSWPO_ACTIVATE,
                    54,
                ),
                TRUE
            );
            assert_eq!(NtUserEnableIAMAccess(&key, FALSE), TRUE);
            pump(1);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, cb_lock_rc);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // 4d. Callback-time IAM revocation during WM_WINDOWPOSCHANGING on
            //     SSWPS_ARRANGED | SSWPO_ACTIVATE prevents committing arranged & activation.
            let snap_rc = RECT::new(
                work.left,
                work.top,
                work.left + work.width() / 2,
                work.bottom,
            );
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_REVOKE_REQ.store(false, Ordering::Release);
            HOOK_REVOKE_DONE.store(false, Ordering::Release);
            HOOK_TARGET.store(target_u, Ordering::Release);
            HOOK_MODE.store(6, Ordering::Release);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &snap_rc,
                    SSWPS_ARRANGED,
                    SSWPO_ACTIVATE,
                    55,
                ),
                TRUE
            );
            tx_cmd.send(1).unwrap();
            pump_until(|| {
                if HOOK_REVOKE_REQ.swap(false, Ordering::AcqRel) {
                    assert_eq!(NtUserEnableIAMAccess(&key, FALSE), TRUE);
                    HOOK_REVOKE_DONE.store(true, Ordering::Release);
                }
                rx_pumped.try_recv().ok()
            });
            HOOK_MODE.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::get(target_u).unwrap().data().arranged, None);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // Move target away from snap_rc so step 5's WM_WINDOWPOSCHANGING has move/size flags clear.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &cb_lock_rc,
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    56,
                ),
                TRUE
            );
            pump(1);

            // 5. Callback geometry hijack during SSWPS_ARRANGED prevents falsely marking
            //    WinData.arranged or overwriting WinData.normal.
            HOOK_HIJACK_X.store(work.left + 140, Ordering::Release);
            HOOK_HIJACK_Y.store(work.top + 130, Ordering::Release);
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(target_u, Ordering::Release);
            HOOK_MODE.store(1, Ordering::Release);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &snap_rc,
                    SSWPS_ARRANGED,
                    SSWPO_NOACTIVATE,
                    6,
                ),
                TRUE
            );
            pump(1);
            HOOK_MODE.store(0, Ordering::Release);
            assert!(HOOK_HITS.load(Ordering::Acquire) >= 1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::get(target_u).unwrap().data().arranged, None);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(
                got_rc,
                RECT::new(
                    work.left + 140,
                    work.top + 130,
                    work.left + 330,
                    work.top + 270
                )
            );

            // 6. Genuine snap succeeds and raises above anchor, then WM_WINDOWPOSCHANGING veto
            //    during SSWPS_NORMAL keeps window arranged at snap_rc without clearing arranged.
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &snap_rc,
                    SSWPS_ARRANGED,
                    SSWPO_ACTIVATE,
                    7,
                ),
                TRUE
            );
            pump(1);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(window::get(target_u).unwrap().data().arranged, Some(snap_rc));
            assert!(zorder_pos(target).unwrap() < zorder_pos(anchor).unwrap());

            HOOK_HITS.store(0, Ordering::Release);
            HOOK_MODE.store(2, Ordering::Release);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    null(),
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    8,
                ),
                TRUE
            );
            pump(1);
            HOOK_MODE.store(0, Ordering::Release);
            assert!(HOOK_HITS.load(Ordering::Acquire) >= 1);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, snap_rc);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            // 7. Queued SSWPS_ARRANGED NULL-rect Z-order becomes a no-op if WinData.arranged
            //    is cleared before delivery (target stays above anchor).
            assert_eq!(
                NtUserShellSetWindowPos(target, anchor, null(), SSWPS_ARRANGED, 0, 9),
                TRUE
            );
            window::get(target_u).unwrap().data().arranged = None;
            pump(1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert!(zorder_pos(target).unwrap() < zorder_pos(anchor).unwrap());

            // 8. Queued request from old shell identity is dropped even after a new shell
            //    is registered and grants fresh IAM to the same caller thread.
            let before_replace_rc = {
                let mut r = RECT::default();
                assert_eq!(window::GetWindowRect(target, &mut r), TRUE);
                r
            };
            let stale_shell_rc = RECT::new(
                work.left + 165,
                work.top + 155,
                work.left + 405,
                work.top + 325,
            );
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &stale_shell_rc,
                    SSWPS_NORMAL,
                    SSWPO_NOACTIVATE,
                    91,
                ),
                TRUE
            );
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let shell2 = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            assert!(!shell2.is_null());
            assert_eq!(window::SetShellWindowEx(shell2, shell2), TRUE);
            let mut key2 = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key2), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key2, TRUE), TRUE);
            pump(1);
            assert_eq!(window::GetWindowRect(target, &mut got_rc), TRUE);
            assert_eq!(got_rc, before_replace_rc);

            // 9. Callback destruction in WM_WINDOWPOSCHANGED during SSWPS_ARRANGED
            //    bails out cleanly via Arc identity revalidation.
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_MODE.store(3, Ordering::Release);
            assert_eq!(
                NtUserShellSetWindowPos(
                    target,
                    null_mut(),
                    &snap_rc,
                    SSWPS_ARRANGED,
                    SSWPO_NOACTIVATE,
                    10,
                ),
                TRUE
            );
            pump(1);
            HOOK_MODE.store(0, Ordering::Release);
            HOOK_TARGET.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert!(window::get(target_u).is_none());

            pump(0);
            pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(shell2), TRUE);
            assert_eq!(window::DestroyWindow(same_thread), TRUE);
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
