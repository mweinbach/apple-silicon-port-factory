//! Guest-local Win64 `win32u.dll` shell window monitor/work-area migration
//! syscall (`win32u::migrate376`), direct target of `user32!ShellMigrateWindow`
//! (retail & Wine 12 ordinal `#2664`).
//!
//! # Implemented export (1 `win32u.dll` syscall, direct target of `user32` `#2664`)
//! - `win32u!NtUserShellMigrateWindow(hwnd: HWND, hmon: usize, request_id: u32) -> BOOL`
//!   (direct target of `user32!ShellMigrateWindow`, ordinal `#2664`):
//!   IAM-gated asynchronous shell window migration syscall. Enforces in exact
//!   retail order:
//!   1. `IAMThreadAccessGranted(gptiCurrent)` + live shell window identity
//!      (`ERROR_ACCESS_DENIED = 5`); does not require Per-Monitor DPI awareness
//!      on the calling thread;
//!   2. `ValidateHwndIAM(hwnd)`, `_IsTopLevelWindow(pwnd)`, and cross-thread
//!      target (`pwnd->head.pti != gptiCurrent`, `ERROR_INVALID_PARAMETER = 87`);
//!   3. Non-hung, non-ghost target (`ERROR_INVALID_STATE = 5023`);
//!   4. `ValidateHmonitor(hmon)` against the active guest display session
//!      (`ERROR_INVALID_PARAMETER = 87`);
//!   5. Visible arranged window with active SWM arrangement callout (`0x01`)
//!      fails honestly with `ERROR_NOT_SUPPORTED (50)` rather than silently
//!      omitting `CallShell::xxxMigrateWindowHandler`.
//!   Queues asynchronous execution onto the target window's owning thread
//!   (`user32::message::queue_of(w.tid)` -> `Sent::Call`), capturing `Weak`
//!   handles and `(caller_tid, desktop_gen, shell_weak)` to revalidate exact
//!   `Arc` identity, IAM registration generation, shell window identity,
//!   ownership chain, and live `HMONITOR` at delivery and across every callback.
//!   Migrates owned top-level popups (`GetRootOwner(w) == target`, bounded)
//!   before migrating the target window itself, preserving Z-order and
//!   foreground activation (`SWP_NOZORDER | SWP_NOACTIVATE`).
//!   - Normal windows: transforms geometry from source monitor to target
//!     monitor work area (proportional origin mapping, Per-Monitor DPI scaling,
//!     `0x2d7ef8` work-area shift/clamp, `WS_THICKFRAME` resize and 1px
//!     full-work-area inset) and applies via `SetWindowPos`.
//!   - Minimized windows: stays minimized (`IsIconic == TRUE`, no
//!     `SetWindowPos`), migrates `WinData.normal` (and `WinData.arranged` with
//!     edge-snap preservation when present) and updates `inherited_monitor`,
//!     observed by `GetWindowPlacement`, `MonitorFromWindow`, and
//!     `ShowWindow(SW_RESTORE)`.
//!   - Maximized windows: migrates `WinData.normal`, recomputes target monitor
//!     maximize bounds via `window::maximize_bounds_for` (`WM_GETMINMAXINFO`),
//!     and applies via `SetWindowPos(..., SWP_NOZORDER | SWP_NOACTIVATE |
//!     SWP_FRAMECHANGED)` while preserving `maximized` and migrated `normal`.
//!   - Visible arranged windows without active SWM arrangement callout (`0x01`):
//!     migrates `WinData.normal` and moves the window into the target work area
//!     via `SetWindowPos(..., SWP_NOZORDER | SWP_NOACTIVATE)`.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA1`):
//!   - `NtUserShellMigrateWindow` (`0x2a79c0..0x2a7e94`): 3-arg `(HWND,
//!     HMONITOR, ULONG requestId)` -> `IAMThreadAccessGranted` (`5`) ->
//!     `ValidateHwndIAM` (`87`) -> `_IsTopLevelWindow` (`87`) -> cross-thread
//!     `pwnd->head.pti != PtiCurrent()` (`87`) -> `IsHungWindow` (`5023`) ->
//!     `IsGhostWindowClass` (`5023`) -> `ValidateHmonitor` (`87`) ->
//!     `Win32AllocPoolZInit(0x10)` (`{hmon, requestId}`) ->
//!     `PostEventMessageWindow(pwnd, 0x1b, 1, req)` (`14` on failure).
//!   - `ShellWindowPos::xxxProcessPositionEvent` (`0x2c59c0..0x2c5e6c`): type
//!     `1` validates `HMONITOR`, enumerates top-level desktop windows via
//!     `BuildHwndList`, migrates every window with `GetRootOwner(w) == target`
//!     first, then migrates `target` via `AdvancedWindowPos::xxxMigrateWindow`
//!     with `options = 0` and `&requestId`.
//!   - `AdvancedWindowPos::xxxMigrateWindow` (`0x2da2d4..0x2da51f`),
//!     checkpoint helper (`0x265124..0x2656f0`), window-pos helper
//!     (`0x269894..0x26a120`), rect transform (`0x16f968` -> `0x16fa70`),
//!     work-area clamp (`0x2d7ef8`), edge-snap detector (`0x2d7fd0`), and
//!     `CSaveRestoreCheckPoint` (`0x2ac84c`).
//! - Windows 11 `10.0.26100.712` `user32.dll` + Wine 12 `user32.spec`:
//!   - `ShellMigrateWindow` (ordinal `#2664`, RVA `0x75950`): direct
//!     `jmp [__imp_win32u.dll!NtUserShellMigrateWindow]`.
//!
//! # Documented limits
//! - `CallShell::xxxMigrateWindowHandler` (`WM_SHELLWINDOWMANAGEMENTCALLOUT`
//!   migrate callout) and `NotifyShell::ArrangementCompleted` are not
//!   implemented in `win32-rt`; migrating a visibly arranged window while SWM
//!   arrangement behavior (`0x01`) is enabled fails with
//!   `ERROR_NOT_SUPPORTED (50)`.
//! - `WM_GETDPISCALEDSIZE` (`xxxAppAdjustDpiCandidateRect`) is not dispatched
//!   for cross-DPI migration; Per-Monitor DPI aware windows scale size via
//!   `EngMulDiv(dim, dst_dpi, window_dpi)` when source and target DPIs differ.
//! - Guest frames have no invisible DWM drop-shadow margin, so frame reduction
//!   and expansion are zero.
//!
//! # Lock ordering
//! Never hold two `Window::data()` locks at once, and never hold a
//! `Window::data()` lock or `IAM_STATE` across calls into `user32::window`,
//! `user32::message`, or `user32::monitor`.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{message, misc as u32_misc, monitor, set_error, window, ws, RECT};
use std::ptr::null_mut;
use std::sync::{Arc, Weak};

/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;
const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const SWMB_ARRANGEMENT_CALLOUT: u32 = 0x01;
const MAX_OWNER_DEPTH: usize = 64;
const MAX_OWNED_POPUPS: usize = 4096;

// Retail 0x16f968 / 0x16fa70 / 0x2d7fd0 rect-migration option flags.
const MIGRATE_FLAG_CLAMP: u32 = 0x01;
const MIGRATE_FLAG_SNAP_LEFT: u32 = 0x02;
const MIGRATE_FLAG_SNAP_TOP: u32 = 0x04;
const MIGRATE_FLAG_SNAP_RIGHT: u32 = 0x08;
const MIGRATE_FLAG_SNAP_BOTTOM: u32 = 0x10;
const MIGRATE_EDGE_MASK: u32 = MIGRATE_FLAG_SNAP_LEFT
    | MIGRATE_FLAG_SNAP_TOP
    | MIGRATE_FLAG_SNAP_RIGHT
    | MIGRATE_FLAG_SNAP_BOTTOM;

#[derive(Clone)]
struct QueuedIamGrant {
    caller_tid: u32,
    desktop_gen: u64,
    shell_weak: Weak<window::Window>,
}

impl QueuedIamGrant {
    unsafe fn is_live(&self) -> bool {
        let Some(orig_shell) = self.shell_weak.upgrade() else {
            return false;
        };
        let cur_shell_hwnd = window::GetShellWindow() as usize;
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

    fn swm_arrange_callout_active(&self) -> bool {
        super::iam284::iam_access(self.caller_tid).is_some_and(|iam| {
            iam.desktop_gen() == self.desktop_gen && iam.behavior_enabled(SWMB_ARRANGEMENT_CALLOUT)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MonitorGeom {
    hmon: usize,
    rect: RECT,
    work: RECT,
    dpi: u32,
}

fn checked_rect_size(r: RECT) -> Option<(i32, i32)> {
    let w = r.right.checked_sub(r.left)?;
    let h = r.bottom.checked_sub(r.top)?;
    (w > 0 && h > 0).then_some((w, h))
}

fn mul_div_round(value: i32, numer: i32, denom: i32) -> i32 {
    if denom == 0 {
        return value;
    }
    let prod = i64::from(value) * i64::from(numer);
    let d = i64::from(denom);
    let half = d / 2;
    let rounded = if prod >= 0 {
        (prod + half) / d
    } else {
        (prod - half) / d
    };
    rounded.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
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

unsafe fn live_eligible_window(
    weak: &Weak<window::Window>,
    require_current_thread: bool,
) -> Option<Arc<window::Window>> {
    let cur = live_same_window(weak)?;
    let h = cur.hwnd;
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        return None;
    }
    if require_current_thread && cur.tid != teb::thread_id() {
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
    live_eligible_window(weak, true)
}

/// Validates `hmon` against the active guest display session without modifying
/// `LastError`, returning its live monitor rect, work area, and DPI.
unsafe fn monitor_geom_for_handle(hmon: usize) -> Option<MonitorGeom> {
    let _ = monitor::monitor_bounds(hmon)?;
    let dpi = monitor::dpi_for_monitor(hmon)?;
    let mut info = [0u8; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if monitor::GetMonitorInfoW(hmon, info.as_mut_ptr()) == FALSE {
        return None;
    }
    let rect = (info.as_ptr().add(4) as *const RECT).read_unaligned();
    let work = (info.as_ptr().add(20) as *const RECT).read_unaligned();
    checked_rect_size(rect)?;
    checked_rect_size(work)?;
    Some(MonitorGeom {
        hmon,
        rect,
        work,
        dpi,
    })
}

unsafe fn monitor_geom_for_rect(rc: RECT) -> Option<MonitorGeom> {
    let hmon = monitor::MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
    if hmon == 0 {
        return None;
    }
    monitor_geom_for_handle(hmon)
}

/// Resolves whether `cand`'s root owner (`win32kfull!GetRootOwner` `0x162988`
/// + `GetRealOwner` `0x162bd0`) is exact live identity `target`, without ever
/// holding two `Window::data()` locks simultaneously.
fn root_owner_is(cand: &Arc<window::Window>, target: &Arc<window::Window>) -> bool {
    if Arc::ptr_eq(cand, target) {
        return false;
    }
    let mut cur = Arc::clone(cand);
    for _ in 0..MAX_OWNER_DEPTH {
        let owner = {
            let d = cur.data();
            if d.destroying {
                return false;
            }
            d.owner
        };
        if owner == 0 {
            break;
        }
        // GetRealOwner (0x162bd0): climb out of any child owner to its
        // top-level ancestor before advancing along the owner chain.
        let mut next_h = owner;
        let mut resolved = None;
        for _ in 0..MAX_OWNER_DEPTH {
            let Some(nw) = window::get(next_h) else {
                return false;
            };
            let (destroying, is_child, parent) = {
                let d = nw.data();
                (d.destroying, (d.style & ws::CHILD) != 0, d.parent)
            };
            if destroying {
                return false;
            }
            if !is_child || parent == 0 || parent == window::DESKTOP_HWND {
                resolved = Some(nw);
                break;
            }
            next_h = parent;
        }
        let Some(next_w) = resolved else {
            return false;
        };
        if Arc::ptr_eq(&next_w, &cur) {
            break;
        }
        cur = next_w;
    }
    Arc::ptr_eq(&cur, target)
}

/// Snapshots live top-level windows owned by `target` in top-to-bottom Z-order,
/// bounded by `MAX_OWNED_POPUPS`.
fn collect_owned_popups(target: &Arc<window::Window>) -> Vec<Weak<window::Window>> {
    let mut out = Vec::new();
    for h in window::top_level_windows() {
        if out.len() >= MAX_OWNED_POPUPS {
            break;
        }
        if h == 0 || h == window::DESKTOP_HWND || h == target.hwnd {
            continue;
        }
        let Some(w) = window::get(h) else {
            continue;
        };
        if Arc::ptr_eq(&w, target) || !is_top_level_data(&w.data()) {
            continue;
        }
        if root_owner_is(&w, target) {
            out.push(Arc::downgrade(&w));
        }
    }
    out
}

/// Retail `win32kfull` `0x2d7fd0`: detects which edges of `rc` sit flush with
/// the source monitor's work area.
fn detect_work_edge_flags(rc: RECT, src_work: RECT) -> u32 {
    let mut flags = 0u32;
    if rc.left == src_work.left {
        flags |= MIGRATE_FLAG_SNAP_LEFT;
    }
    if rc.top == src_work.top {
        flags |= MIGRATE_FLAG_SNAP_TOP;
    }
    if rc.right == src_work.right {
        flags |= MIGRATE_FLAG_SNAP_RIGHT;
    }
    if rc.bottom == src_work.bottom {
        flags |= MIGRATE_FLAG_SNAP_BOTTOM;
    }
    flags
}

/// Retail `win32kfull` `0x2d7ef8`: shifts `rc` inside `work` (right, left,
/// bottom, top) and shrinks `right`/`bottom` only when `resizable`
/// (`WS_THICKFRAME`) is set.
fn clamp_rect_to_work(mut r: RECT, work: RECT, resizable: bool) -> RECT {
    if r.right > work.right {
        let shift = i64::from(work.right) - i64::from(r.right);
        r.left = (i64::from(r.left) + shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        r.right = work.right;
    }
    if r.left < work.left {
        let shift = i64::from(work.left) - i64::from(r.left);
        r.left = work.left;
        r.right =
            (i64::from(r.right) + shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    }
    if r.bottom > work.bottom {
        let shift = i64::from(work.bottom) - i64::from(r.bottom);
        r.top = (i64::from(r.top) + shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        r.bottom = work.bottom;
    }
    if r.top < work.top {
        let shift = i64::from(work.top) - i64::from(r.top);
        r.top = work.top;
        r.bottom =
            (i64::from(r.bottom) + shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    }
    if resizable {
        if r.right > work.right {
            r.right = work.right;
        }
        if r.bottom > work.bottom {
            r.bottom = work.bottom;
        }
    }
    r
}

/// Retail `win32kfull` `0x16f968` -> `0x16fa70`: transforms `in_rect` from
/// `src_mon` to `dst_mon` (fullscreen passthrough, proportional origin
/// mapping, Per-Monitor DPI size scaling, `0x2d7ef8` work-area clamp, optional
/// edge-snap preservation, and `0x170745` 1px full-work-area inset for
/// resizable windows).
fn transform_rect_to_monitor(
    in_rect: RECT,
    src_mon: MonitorGeom,
    dst_mon: MonitorGeom,
    resizable: bool,
    window_dpi: u32,
    pm_aware: bool,
    flags: u32,
) -> Option<RECT> {
    let (orig_w, orig_h) = checked_rect_size(in_rect)?;
    let (src_w, src_h) = checked_rect_size(src_mon.rect)?;
    let (dst_w, dst_h) = checked_rect_size(dst_mon.rect)?;
    let (work_w, work_h) = checked_rect_size(dst_mon.work)?;

    // Retail 0x16ffe6..0x170015: scale size by dst_dpi / window_dpi for
    // Per-Monitor DPI aware windows when monitor DPIs differ.
    let (mut w, mut h) = (orig_w, orig_h);
    if pm_aware && window_dpi > 0 && dst_mon.dpi > 0 && window_dpi != dst_mon.dpi {
        w = mul_div_round(w, dst_mon.dpi as i32, window_dpi as i32).max(1);
        h = mul_div_round(h, dst_mon.dpi as i32, window_dpi as i32).max(1);
    }

    // Retail 0x1700f8..0x17021b: a window covering the entire source monitor
    // maps to the target monitor bounds directly.
    if in_rect.left <= src_mon.rect.left
        && in_rect.top <= src_mon.rect.top
        && in_rect.right >= src_mon.rect.right
        && in_rect.bottom >= src_mon.rect.bottom
    {
        return Some(dst_mon.rect);
    }

    // Retail 0x17021c..0x1703a8: translate origin across monitors with
    // proportional scaling when monitor extents differ.
    let mut dx = i64::from(dst_mon.rect.left) - i64::from(src_mon.rect.left);
    let mut dy = i64::from(dst_mon.rect.top) - i64::from(src_mon.rect.top);
    if dst_w != src_w || dst_h != src_h {
        let rel_x = i64::from(in_rect.left) - i64::from(src_mon.rect.left);
        let rel_y = i64::from(in_rect.top) - i64::from(src_mon.rect.top);
        let sw = i64::from(src_w);
        let sh = i64::from(src_h);
        dx += (rel_x * (i64::from(dst_w) - sw) + sw / 2) / sw;
        dy += (rel_y * (i64::from(dst_h) - sh) + sh / 2) / sh;
    }

    let left =
        (i64::from(in_rect.left) + dx).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let top = (i64::from(in_rect.top) + dy).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let mut rc = RECT::new(left, top, left.saturating_add(w), top.saturating_add(h));

    // Retail 0x1703a8..0x1703e1 -> 0x2d7ef8: clamp/fit inside dst work area.
    if (flags & MIGRATE_FLAG_CLAMP) != 0 {
        rc = clamp_rect_to_work(rc, dst_mon.work, resizable);
    }

    // Retail 0x170415..0x17070a: preserve snapped work-area edges on resizable
    // windows when edge flags were requested.
    if resizable && (flags & MIGRATE_EDGE_MASK) != 0 {
        let cw = rc.right.saturating_sub(rc.left);
        let ch = rc.bottom.saturating_sub(rc.top);
        let snap_left = (flags & MIGRATE_FLAG_SNAP_LEFT) != 0;
        let snap_right = (flags & MIGRATE_FLAG_SNAP_RIGHT) != 0;
        if snap_left && snap_right {
            rc.left = dst_mon.work.left;
            rc.right = dst_mon.work.right;
        } else if snap_left {
            rc.left = dst_mon.work.left;
            rc.right = dst_mon.work.left.saturating_add(cw);
        } else if snap_right {
            rc.right = dst_mon.work.right;
            rc.left = dst_mon.work.right.saturating_sub(cw);
        }

        let snap_top = (flags & MIGRATE_FLAG_SNAP_TOP) != 0;
        let snap_bottom = (flags & MIGRATE_FLAG_SNAP_BOTTOM) != 0;
        if snap_top && snap_bottom {
            rc.top = dst_mon.work.top;
            rc.bottom = dst_mon.work.bottom;
        } else if snap_top {
            rc.top = dst_mon.work.top;
            rc.bottom = dst_mon.work.top.saturating_add(ch);
        } else if snap_bottom {
            rc.bottom = dst_mon.work.bottom;
            rc.top = dst_mon.work.bottom.saturating_sub(ch);
        }
    }

    // Retail 0x170745..0x170851: avoid leaving a non-maximized resizable
    // window covering the entire destination work area by insetting 1px.
    if resizable
        && rc.left <= dst_mon.work.left
        && rc.top <= dst_mon.work.top
        && rc.right >= dst_mon.work.right
        && rc.bottom >= dst_mon.work.bottom
        && work_w > 2
        && work_h > 2
    {
        rc = RECT::new(
            dst_mon.work.left + 1,
            dst_mon.work.top + 1,
            dst_mon.work.right - 1,
            dst_mon.work.bottom - 1,
        );
    }

    checked_rect_size(rc)?;
    Some(rc)
}

unsafe fn migrate_rect_for_window(
    in_rect: RECT,
    dst_mon: MonitorGeom,
    resizable: bool,
    window_dpi: u32,
    pm_aware: bool,
    extra_edge_flags: bool,
) -> Option<RECT> {
    let src_mon = monitor_geom_for_rect(in_rect)?;
    let mut flags = MIGRATE_FLAG_CLAMP;
    if extra_edge_flags {
        flags |= detect_work_edge_flags(in_rect, src_mon.work);
    }
    transform_rect_to_monitor(
        in_rect, src_mon, dst_mon, resizable, window_dpi, pm_aware, flags,
    )
}

/// Asynchronous shell window monitor/work-area migration syscall
/// (`win32kfull!NtUserShellMigrateWindow`, `10.0.26100.863` RVA `0x2a79c0`;
/// direct target of `user32!ShellMigrateWindow` ordinal `#2664`).
pub unsafe extern "win64" fn NtUserShellMigrateWindow(
    hwnd: HWND,
    hmon: usize,
    request_id: u32,
) -> BOOL {
    let tid = teb::thread_id();
    let shell_hwnd = window::GetShellWindow() as usize;
    let shell_arc = if shell_hwnd != 0 {
        window::get(shell_hwnd).filter(|sw| !sw.data().destroying)
    } else {
        None
    };
    let iam_info = super::iam284::iam_access(tid).map(|iam| {
        (
            iam.desktop_gen(),
            iam.behavior_enabled(SWMB_ARRANGEMENT_CALLOUT),
        )
    });
    let (Some(shell_arc), Some((desktop_gen, swm_arrange_callout))) = (shell_arc, iam_info) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };
    let grant = QueuedIamGrant {
        caller_tid: tid,
        desktop_gen,
        shell_weak: Arc::downgrade(&shell_arc),
    };

    // Retail 0x2a7aae..0x2a7c58: ValidateHwndIAM -> _IsTopLevelWindow ->
    // cross-thread target (pwnd->head.pti != PtiCurrent()).
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let (w_tid, is_top_level, is_arranged) = {
        let d = w.data();
        (w.tid, is_top_level_data(&d), is_arranged_data(&d))
    };
    if !is_top_level || w_tid == tid {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // Retail 0x2a7c58..0x2a7d7e: IsHungWindow / IsGhostWindowClass -> 5023.
    if message::IsHungAppWindow(hwnd) != FALSE || !window::hung_window_from_ghost(hwnd).is_null() {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    // Retail 0x2a7d7e..0x2a7e07: ValidateHmonitor -> ERROR_INVALID_PARAMETER.
    if monitor::monitor_bounds(hmon).is_none() {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // Retail 0x269a05 invokes CallShell::xxxMigrateWindowHandler for visible
    // arranged windows when SWM arrangement behavior (0x01) is active.
    if is_arranged && swm_arrange_callout {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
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
    q.call(move || unsafe {
        process_migrate_event(target_weak, hmon, request_id, grant);
    });
    TRUE
}

/// Target-thread execution counterpart to
/// `win32kfull!ShellWindowPos::xxxProcessPositionEvent` (`10.0.26100.863`
/// RVA `0x2c59c0`, type `1`).
unsafe fn process_migrate_event(
    target_weak: Weak<window::Window>,
    hmon: usize,
    request_id: u32,
    grant: QueuedIamGrant,
) {
    let Some(target) = live_eligible_target_with_grant(&target_weak, &grant) else {
        return;
    };
    if monitor_geom_for_handle(hmon).is_none() {
        return;
    }

    // Retail 0x2c5bd3..0x2c5d0d: migrate all top-level windows whose root
    // owner is `target` before migrating `target` itself.
    let owned_popups = collect_owned_popups(&target);
    drop(target);

    let current_tid = teb::thread_id();
    for popup_weak in owned_popups {
        let Some(live_target) = live_eligible_target_with_grant(&target_weak, &grant) else {
            return;
        };
        let Some(dst_mon) = monitor_geom_for_handle(hmon) else {
            return;
        };
        let Some(popup) = live_eligible_window(&popup_weak, false) else {
            continue;
        };
        if !root_owner_is(&popup, &live_target) {
            continue;
        }
        let popup_tid = popup.tid;
        drop(popup);
        drop(live_target);

        if popup_tid == current_tid {
            migrate_single_window(&popup_weak, dst_mon, request_id, &grant);
        } else if let Some(q) = message::queue_of(popup_tid) {
            let target_clone = target_weak.clone();
            let grant_clone = grant.clone();
            q.call(move || unsafe {
                let Some(live_target) = live_eligible_window(&target_clone, false) else {
                    return;
                };
                if !grant_clone.is_live() {
                    return;
                }
                let Some(dst_mon) = monitor_geom_for_handle(hmon) else {
                    return;
                };
                let Some(popup) = live_eligible_window(&popup_weak, true) else {
                    return;
                };
                if !root_owner_is(&popup, &live_target) {
                    return;
                }
                drop(popup);
                drop(live_target);
                migrate_single_window(&popup_weak, dst_mon, request_id, &grant_clone);
            });
        }
    }

    if live_eligible_target_with_grant(&target_weak, &grant).is_none() {
        return;
    }
    let Some(dst_mon) = monitor_geom_for_handle(hmon) else {
        return;
    };
    migrate_single_window(&target_weak, dst_mon, request_id, &grant);
}

/// Per-window migration counterpart to
/// `win32kfull!AdvancedWindowPos::xxxMigrateWindow` (`10.0.26100.863`
/// RVA `0x2da2d4`), checkpoint helper (`0x265124`), and window-pos helper
/// (`0x269894`).
unsafe fn migrate_single_window(
    win_weak: &Weak<window::Window>,
    dst_mon: MonitorGeom,
    _request_id: u32,
    grant: &QueuedIamGrant,
) {
    let Some(w) = live_eligible_target_with_grant(win_weak, grant) else {
        return;
    };
    let hwnd = w.hwnd as HWND;
    let (cur_rect, cur_normal, cur_arranged, minimized, maximized, style) = {
        let d = w.data();
        (
            d.rect,
            d.normal,
            d.arranged,
            d.minimized,
            d.maximized,
            d.style,
        )
    };
    let resizable = (style & ws::THICKFRAME) != 0;
    let window_dpi = window::GetDpiForWindow(hwnd);
    let pm_aware =
        u32_misc::GetAwarenessFromDpiAwarenessContext(u32_misc::GetWindowDpiAwarenessContext(hwnd))
            == DPI_AWARENESS_PER_MONITOR_AWARE;

    // 1. Minimized window (retail 0x2da405..0x2da45c + 0x265124):
    //    stays minimized (no SetWindowPos); migrates checkpoint normal rect
    //    (and restore-to-arranged rect with edge preservation when present).
    if minimized {
        let migrated_normal =
            migrate_rect_for_window(cur_normal, dst_mon, resizable, window_dpi, pm_aware, false);
        let migrated_arranged = cur_arranged.and_then(|arr_rc| {
            migrate_rect_for_window(arr_rc, dst_mon, resizable, window_dpi, pm_aware, true)
        });
        let Some(cur) = live_eligible_target_with_grant(win_weak, grant) else {
            return;
        };
        if monitor_geom_for_handle(dst_mon.hmon).is_none() {
            return;
        }
        let mut d = cur.data();
        if !d.minimized || d.destroying {
            return;
        }
        if let Some(rn) = migrated_normal {
            d.normal = rn;
        }
        if let Some(ra) = migrated_arranged {
            d.arranged = Some(ra);
        }
        d.inherited_monitor = Some(dst_mon.hmon);
        return;
    }

    // 2. Maximized window (retail 0x2da405..0x2da4dc + 0x265124 + 0x269ba8):
    //    migrates checkpoint normal rect and re-maximizes onto target monitor
    //    work area without changing Z-order or activation.
    if maximized {
        let migrated_normal =
            migrate_rect_for_window(cur_normal, dst_mon, resizable, window_dpi, pm_aware, false);
        let prev_inherited = {
            let mut d = w.data();
            let prev = d.inherited_monitor;
            d.inherited_monitor = Some(dst_mon.hmon);
            prev
        };
        let bounds = window::maximize_bounds_for(&w);
        let Some(cur) = live_eligible_target_with_grant(win_weak, grant) else {
            if let Some(live) = live_same_window(win_weak) {
                live.data().inherited_monitor = prev_inherited;
            }
            return;
        };
        if monitor_geom_for_handle(dst_mon.hmon).is_none() || !cur.data().maximized {
            cur.data().inherited_monitor = prev_inherited;
            return;
        }
        let Some(bounds) = bounds else {
            cur.data().inherited_monitor = prev_inherited;
            return;
        };
        let Some((bw, bh)) = checked_rect_size(bounds) else {
            cur.data().inherited_monitor = prev_inherited;
            return;
        };
        let swp_flags = window::SWP_NOZORDER | window::SWP_NOACTIVATE | window::SWP_FRAMECHANGED;
        if window::SetWindowPos(hwnd, null_mut(), bounds.left, bounds.top, bw, bh, swp_flags)
            == FALSE
        {
            if let Some(live) = live_same_window(win_weak) {
                let mut d = live.data();
                if d.inherited_monitor == Some(dst_mon.hmon) {
                    d.inherited_monitor = prev_inherited;
                }
            }
            return;
        }
        if let Some(after) = live_eligible_target_with_grant(win_weak, grant) {
            let mut d = after.data();
            if d.maximized && !d.minimized {
                if let Some(rn) = migrated_normal {
                    d.normal = rn;
                }
                let need_inherit = d.inherited_monitor.is_none();
                drop(d);
                if need_inherit
                    && monitor::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != dst_mon.hmon
                {
                    after.data().inherited_monitor = Some(dst_mon.hmon);
                }
            }
        }
        return;
    }

    // 3. Visible normal or arranged window (retail 0x269a05..0x26a013).
    let was_arranged = cur_arranged == Some(cur_rect);
    if was_arranged && grant.swm_arrange_callout_active() {
        return;
    }
    let migrated_normal = if was_arranged {
        migrate_rect_for_window(cur_normal, dst_mon, resizable, window_dpi, pm_aware, false)
    } else {
        None
    };

    let Some(new_rect) =
        migrate_rect_for_window(cur_rect, dst_mon, resizable, window_dpi, pm_aware, false)
    else {
        return;
    };
    let Some((nw, nh)) = checked_rect_size(new_rect) else {
        return;
    };

    if live_eligible_target_with_grant(win_weak, grant).is_none()
        || monitor_geom_for_handle(dst_mon.hmon).is_none()
    {
        return;
    }

    // Retail 0x269fe3: xxxSetWindowPos(pwnd, NULL, x, y, cx, cy, 0x80014) ->
    // SWP_NOZORDER | SWP_NOACTIVATE.
    let swp_flags = window::SWP_NOZORDER | window::SWP_NOACTIVATE;
    if window::SetWindowPos(
        hwnd,
        null_mut(),
        new_rect.left,
        new_rect.top,
        nw,
        nh,
        swp_flags,
    ) == FALSE
    {
        return;
    }

    if was_arranged {
        if let (Some(rn), Some(after)) = (
            migrated_normal,
            live_eligible_target_with_grant(win_weak, grant),
        ) {
            let mut d = after.data();
            if !d.minimized && !d.maximized && d.arranged == Some(d.rect) {
                d.normal = rn;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::display_more::NtUserSetMonitorWorkArea;
    use super::super::iam284::{NtUserAcquireIAMKey, NtUserEnableIAMAccess};
    use super::super::position294::NtUserShellSetWindowPos;
    use super::super::tests::pump_until;
    use super::*;
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, input, register_typed_host_wndproc, wm, LPARAM, LRESULT, POINT,
        WPARAM,
    };
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::mpsc;

    const DPI_CTX_UNAWARE: isize = -1;
    const DPI_CTX_PER_MONITOR_V2: isize = -4;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    static HOOK_MODE: AtomicU32 = AtomicU32::new(0);
    static HOOK_TARGET: AtomicUsize = AtomicUsize::new(0);
    static HOOK_AUX: AtomicUsize = AtomicUsize::new(0);
    static HOOK_HITS: AtomicU32 = AtomicU32::new(0);
    static HOOK_HIJACK_X: AtomicI32 = AtomicI32::new(100);
    static HOOK_HIJACK_Y: AtomicI32 = AtomicI32::new(110);
    static HOOK_REVOKE_REQ: AtomicBool = AtomicBool::new(false);
    static HOOK_REVOKE_DONE: AtomicBool = AtomicBool::new(false);

    // Order recorder for verifying owned popups migrate before their owner.
    static ORDER_LOG: [AtomicUsize; 3] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];

    unsafe extern "win64" fn hook_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mode = HOOK_MODE.load(Ordering::Acquire);
        if mode != 0 && msg == wm::WINDOWPOSCHANGING {
            let h = hwnd as usize;
            match mode {
                1 if h == HOOK_TARGET.load(Ordering::Acquire) => {
                    let wp = lparam as *mut window::WINDOWPOS;
                    if !wp.is_null() && (*wp).flags & window::SWP_NOMOVE == 0 {
                        (*wp).flags &= !window::SWP_NOSIZE;
                        (*wp).x = HOOK_HIJACK_X.load(Ordering::Acquire);
                        (*wp).y = HOOK_HIJACK_Y.load(Ordering::Acquire);
                        (*wp).cx = 175;
                        (*wp).cy = 125;
                        HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    }
                }
                2 if h == HOOK_TARGET.load(Ordering::Acquire) => {
                    HOOK_MODE.store(0, Ordering::Release);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    HOOK_REVOKE_DONE.store(false, Ordering::Release);
                    HOOK_REVOKE_REQ.store(true, Ordering::Release);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while !HOOK_REVOKE_DONE.load(Ordering::Acquire)
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                3 if h == HOOK_TARGET.load(Ordering::Acquire) => {
                    HOOK_MODE.store(0, Ordering::Release);
                    HOOK_HITS.fetch_add(1, Ordering::AcqRel);
                    let victim = HOOK_AUX.load(Ordering::Acquire);
                    if victim != 0 {
                        let _ = window::DestroyWindow(victim as HWND);
                    }
                }
                4 => {
                    for slot in &ORDER_LOG {
                        let cur = slot.load(Ordering::Acquire);
                        if cur == h {
                            break;
                        }
                        if cur == 0 {
                            slot.store(h, Ordering::Release);
                            break;
                        }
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
        message::process_sent(&message::current_queue());
    }

    fn zorder_pos(hwnd: HWND) -> Option<usize> {
        let h = hwnd as usize;
        window::top_level_windows().iter().position(|&v| v == h)
    }

    fn empty_wp() -> window::WINDOWPLACEMENT {
        window::WINDOWPLACEMENT {
            length: std::mem::size_of::<window::WINDOWPLACEMENT>() as u32,
            flags: 0,
            show_cmd: 0,
            min_pos: POINT { x: 0, y: 0 },
            max_pos: POINT { x: 0, y: 0 },
            normal: RECT::default(),
        }
    }

    #[test]
    fn transform_rect_math_matches_retail_0x16fa70_and_0x2d7ef8() {
        let src = MonitorGeom {
            hmon: 0x1000_0010,
            rect: RECT::new(0, 0, 1920, 1080),
            work: RECT::new(0, 0, 1920, 1040),
            dpi: 96,
        };
        let dst = MonitorGeom {
            hmon: 0x1000_0020,
            rect: RECT::new(1920, 0, 3200, 720),
            work: RECT::new(1920, 0, 3200, 680),
            dpi: 144,
        };

        // 1. Cross-monitor proportional origin + Per-Monitor DPI scaling (96 -> 144).
        let got = transform_rect_to_monitor(
            RECT::new(192, 108, 592, 408),
            src,
            dst,
            true,
            96,
            true,
            MIGRATE_FLAG_CLAMP,
        )
        .unwrap();
        // 0x17029b adds half the source extent even to a negative
        // displacement, then IDIV truncates toward zero (-63 and -35).
        assert_eq!(got, RECT::new(2049, 73, 2649, 523));

        // 2. Fullscreen-sized rect maps directly to dst monitor rect.
        let full = transform_rect_to_monitor(
            RECT::new(0, 0, 1920, 1080),
            src,
            dst,
            true,
            96,
            true,
            MIGRATE_FLAG_CLAMP,
        )
        .unwrap();
        assert_eq!(full, dst.rect);

        // 3. Same-monitor shrunk work area clamps normal window preserving size.
        let shrunk = MonitorGeom {
            hmon: src.hmon,
            rect: src.rect,
            work: RECT::new(100, 80, 700, 500),
            dpi: 96,
        };
        let clamped = transform_rect_to_monitor(
            RECT::new(600, 420, 840, 600),
            shrunk,
            shrunk,
            true,
            96,
            false,
            MIGRATE_FLAG_CLAMP,
        )
        .unwrap();
        assert_eq!(clamped, RECT::new(460, 320, 700, 500));

        // 4. Oversized resizable window shrinks to work area and insets 1px (0x170745).
        let oversized_resizable = transform_rect_to_monitor(
            RECT::new(10, 10, 910, 710),
            shrunk,
            shrunk,
            true,
            96,
            false,
            MIGRATE_FLAG_CLAMP,
        )
        .unwrap();
        assert_eq!(oversized_resizable, RECT::new(101, 81, 699, 499));

        // 5. Oversized fixed-size popup anchors at work top-left without shrinking.
        let oversized_fixed = transform_rect_to_monitor(
            RECT::new(10, 10, 810, 610),
            shrunk,
            shrunk,
            false,
            96,
            false,
            MIGRATE_FLAG_CLAMP,
        )
        .unwrap();
        assert_eq!(oversized_fixed, RECT::new(100, 80, 900, 680));

        // 6. Edge-snap preservation (left-half snap) across monitors.
        let snap_src = RECT::new(0, 0, 960, 1040);
        let edge_flags = detect_work_edge_flags(snap_src, src.work);
        assert_eq!(
            edge_flags,
            MIGRATE_FLAG_SNAP_LEFT | MIGRATE_FLAG_SNAP_TOP | MIGRATE_FLAG_SNAP_BOTTOM
        );
        let snap_dst = transform_rect_to_monitor(
            snap_src,
            src,
            dst,
            true,
            96,
            false,
            MIGRATE_FLAG_CLAMP | edge_flags,
        )
        .unwrap();
        assert_eq!(snap_dst, RECT::new(1920, 0, 2880, 680));
    }

    #[test]
    fn shell_migrate_window_gates_owned_popups_states_and_revalidation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let hook_proc = register_typed_host_wndproc(hook_wndproc);
            let cls = register_class_proc("migrate376_cls", hook_proc);
            let shell = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 0, 0, 64, 64, null_mut());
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

            let hmon = monitor::MonitorFromWindow(shell, MONITOR_DEFAULTTONEAREST);
            let orig_geom = monitor_geom_for_handle(hmon).expect("primary monitor geom");
            let orig_work = orig_geom.work;
            let ww = orig_work.right - orig_work.left;
            let wh = orig_work.bottom - orig_work.top;
            let inset_x = (ww / 6).max(60);
            let inset_y = (wh / 6).max(50);
            let shrunk_work = RECT::new(
                orig_work.left + inset_x,
                orig_work.top + inset_y,
                orig_work.right - inset_x,
                orig_work.bottom - inset_y,
            );
            let sw = shrunk_work.right - shrunk_work.left;
            let sh = shrunk_work.bottom - shrunk_work.top;
            assert!(sw >= 260 && sh >= 200);
            let orig_snap_w = (ww / 2).min(sw - 40);
            assert!(orig_snap_w > 0);

            // Spawn worker thread owning target, owned popups, unrelated,
            // minimized, minimized-arranged, maximized, ghost, child, and
            // message-only windows.
            let cls_w = cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel();
            let (tx_cmd, rx_cmd) = mpsc::channel::<u32>();
            let (tx_done, rx_done) = mpsc::channel();

            let worker = std::thread::spawn(move || {
                let target = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    shrunk_work.right - 60,
                    shrunk_work.bottom - 50,
                    200,
                    140,
                    null_mut(),
                );
                let popup1 = create_win(
                    &cls_w,
                    0,
                    ws::POPUP | ws::BORDER | ws::VISIBLE,
                    orig_work.left + 8,
                    orig_work.top + 8,
                    120,
                    80,
                    target,
                );
                let popup2 = create_win(
                    &cls_w,
                    0,
                    ws::POPUP | ws::BORDER | ws::VISIBLE,
                    shrunk_work.right - 30,
                    shrunk_work.bottom - 20,
                    100,
                    70,
                    popup1,
                );
                let anchor = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    orig_work.left + 12,
                    orig_work.top + 12,
                    160,
                    100,
                    null_mut(),
                );
                let oversize_res = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    orig_work.left + 10,
                    orig_work.top + 10,
                    sw + 60,
                    sh + 50,
                    null_mut(),
                );
                let oversize_fixed = create_win(
                    &cls_w,
                    0,
                    ws::POPUP | ws::BORDER | ws::VISIBLE,
                    orig_work.left + 10,
                    orig_work.top + 10,
                    sw + 40,
                    sh + 40,
                    null_mut(),
                );
                let min_win = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    shrunk_work.right - 50,
                    shrunk_work.bottom - 40,
                    180,
                    120,
                    null_mut(),
                );
                let min_arr = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    shrunk_work.right - 50,
                    shrunk_work.bottom - 40,
                    180,
                    120,
                    null_mut(),
                );
                let max_win = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    shrunk_work.right - 50,
                    shrunk_work.bottom - 40,
                    180,
                    120,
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

                // Minimize min_win and maximize max_win before shrinking work area.
                let _ = window::ShowWindow(min_win, window::SW_MINIMIZE);
                let _ = window::ShowWindow(max_win, window::SW_MAXIMIZE);
                // Put anchor above target to verify migration preserves Z-order.
                let _ = window::SetWindowPos(
                    anchor,
                    window::HWND_TOP as HWND,
                    0,
                    0,
                    0,
                    0,
                    window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
                );
                drain_queue();

                tx_ready
                    .send((
                        target as usize,
                        popup1 as usize,
                        popup2 as usize,
                        anchor as usize,
                        oversize_res as usize,
                        oversize_fixed as usize,
                        min_win as usize,
                        min_arr as usize,
                        max_win as usize,
                        child as usize,
                        msg_only as usize,
                        ghost as usize,
                    ))
                    .unwrap();

                while let Ok(cmd) = rx_cmd.recv() {
                    match cmd {
                        2 => {
                            let _ = window::ShowWindow(min_win, window::SW_RESTORE);
                        }
                        3 => {
                            let _ = window::ShowWindow(max_win, window::SW_RESTORE);
                        }
                        4 => {
                            let _ = window::ShowWindow(min_arr, window::SW_MINIMIZE);
                        }
                        5 => {
                            let _ = window::ShowWindow(min_arr, window::SW_RESTORE);
                        }
                        _ => {
                            drain_queue();
                        }
                    }
                    tx_done.send(()).unwrap();
                    if cmd == 0 {
                        break;
                    }
                }

                for h in [
                    ghost,
                    hung_dummy,
                    msg_only,
                    max_win,
                    min_arr,
                    min_win,
                    oversize_fixed,
                    oversize_res,
                    anchor,
                    popup2,
                    popup1,
                    target,
                ] {
                    if window::exists(h as usize) {
                        let _ = window::DestroyWindow(h);
                    }
                }
            });

            let (
                target_u,
                popup1_u,
                popup2_u,
                anchor_u,
                oversize_res_u,
                oversize_fixed_u,
                min_win_u,
                min_arr_u,
                max_win_u,
                child_u,
                msg_u,
                ghost_u,
            ) = pump_until(|| rx_ready.try_recv().ok());
            let target = target_u as HWND;
            let popup1 = popup1_u as HWND;
            let popup2 = popup2_u as HWND;
            let anchor = anchor_u as HWND;
            let oversize_res = oversize_res_u as HWND;
            let oversize_fixed = oversize_fixed_u as HWND;
            let min_win = min_win_u as HWND;
            let min_arr = min_arr_u as HWND;
            let max_win = max_win_u as HWND;
            let child = child_u as HWND;
            let msg_only = msg_u as HWND;
            let ghost = ghost_u as HWND;

            let pump_worker = |cmd: u32| {
                tx_cmd.send(cmd).unwrap();
                pump_until(|| rx_done.try_recv().ok());
            };

            // 1. Pre-IAM gate -> ERROR_ACCESS_DENIED even with bad hwnd/hmon.
            set_error(0);
            assert_eq!(NtUserShellMigrateWindow(null_mut(), 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Register shell and grant IAM.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // Arrange min_arr on orig_work and minimize it before shrinking work area.
            let saved_dpi_arr = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
            let orig_snap = RECT::new(
                orig_work.left,
                orig_work.top,
                orig_work.left + orig_snap_w,
                orig_work.bottom,
            );
            assert_eq!(
                NtUserShellSetWindowPos(min_arr, null_mut(), &orig_snap, 3, 0x01, 1),
                TRUE
            );
            pump_worker(1);
            assert_eq!(window::IsWindowArranged(min_arr), TRUE);
            pump_worker(4); // SW_MINIMIZE on worker thread
            assert_eq!(window::IsIconic(min_arr), TRUE);
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_dpi_arr);

            // 2. Invalid HWND / non-top-level / same-thread -> ERROR_INVALID_PARAMETER.
            for bad in [
                null_mut(),
                0x1234_5678usize as HWND,
                window::DESKTOP_HWND as HWND,
                child,
                msg_only,
                same_thread,
            ] {
                set_error(0);
                assert_eq!(NtUserShellMigrateWindow(bad, hmon, 1), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 3. Ghost window -> ERROR_INVALID_STATE (5023).
            set_error(0);
            assert_eq!(NtUserShellMigrateWindow(ghost, hmon, 2), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

            // 4. Invalid HMONITOR -> ERROR_INVALID_PARAMETER (87).
            for bad_mon in [0usize, 0x1234usize, 0x1000_9990usize] {
                set_error(0);
                assert_eq!(NtUserShellMigrateWindow(target, bad_mon, 3), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 5. Shrink monitor work area via NtUserSetMonitorWorkArea.
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &shrunk_work), 0);

            // Record anchor rect, active foreground, and maximized bounds before migration.
            let mut anchor_before = RECT::default();
            assert_eq!(window::GetWindowRect(anchor, &mut anchor_before), TRUE);
            let mut max_before = RECT::default();
            assert_eq!(window::GetWindowRect(max_win, &mut max_before), TRUE);
            input::SetActiveWindow(same_thread);
            assert_eq!(input::GetForegroundWindow(), same_thread);
            assert!(zorder_pos(anchor).unwrap() < zorder_pos(target).unwrap());

            // 6. Does NOT require Per-Monitor DPI awareness on caller thread!
            //    Migrate normal target + direct popup1 + chained popup2 into shrunk_work.
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_UNAWARE);
            for slot in &ORDER_LOG {
                slot.store(0, Ordering::Release);
            }
            HOOK_MODE.store(4, Ordering::Release);
            set_error(0x3760_0001);
            assert_eq!(NtUserShellMigrateWindow(target, hmon, 0x3760_1001), TRUE);
            assert_eq!(teb::last_error(), 0x3760_0001);
            pump_worker(1);
            HOOK_MODE.store(0, Ordering::Release);
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_dpi);

            // Both owned popups migrated strictly BEFORE target!
            let o0 = ORDER_LOG[0].load(Ordering::Acquire);
            let o1 = ORDER_LOG[1].load(Ordering::Acquire);
            let o2 = ORDER_LOG[2].load(Ordering::Acquire);
            assert!(
                (o0 == popup1 as usize && o1 == popup2 as usize)
                    || (o0 == popup2 as usize && o1 == popup1 as usize)
            );
            assert_eq!(o2, target as usize);

            let mut rc = RECT::default();
            assert_eq!(window::GetWindowRect(target, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.right - 200,
                    shrunk_work.bottom - 140,
                    shrunk_work.right,
                    shrunk_work.bottom
                )
            );
            assert_eq!(window::GetWindowRect(popup1, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.left,
                    shrunk_work.top,
                    shrunk_work.left + 120,
                    shrunk_work.top + 80
                )
            );
            assert_eq!(window::GetWindowRect(popup2, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.right - 100,
                    shrunk_work.bottom - 70,
                    shrunk_work.right,
                    shrunk_work.bottom
                )
            );
            // Unrelated anchor untouched; Z-order & foreground preserved.
            assert_eq!(window::GetWindowRect(anchor, &mut rc), TRUE);
            assert_eq!(rc, anchor_before);
            assert!(zorder_pos(anchor).unwrap() < zorder_pos(target).unwrap());
            assert_eq!(input::GetForegroundWindow(), same_thread);

            // 7. Oversized resizable -> clamped + 1px inset; oversized fixed -> anchored unshrunk.
            assert_eq!(
                NtUserShellMigrateWindow(oversize_res, hmon, 0x3760_1002),
                TRUE
            );
            assert_eq!(
                NtUserShellMigrateWindow(oversize_fixed, hmon, 0x3760_1003),
                TRUE
            );
            pump_worker(1);

            assert_eq!(window::GetWindowRect(oversize_res, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.left + 1,
                    shrunk_work.top + 1,
                    shrunk_work.right - 1,
                    shrunk_work.bottom - 1
                )
            );
            assert_eq!(window::GetWindowRect(oversize_fixed, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.left,
                    shrunk_work.top,
                    shrunk_work.left + sw + 40,
                    shrunk_work.top + sh + 40
                )
            );

            // 8. Minimized window: stays iconic, migrates normal rect (verified by
            //    GetWindowPlacement AND ShowWindow(SW_RESTORE)).
            assert_eq!(window::IsIconic(min_win), TRUE);
            assert_eq!(NtUserShellMigrateWindow(min_win, hmon, 0x3760_1004), TRUE);
            pump_worker(1);
            assert_eq!(window::IsIconic(min_win), TRUE);
            let mut wp = empty_wp();
            assert_eq!(window::GetWindowPlacement(min_win, &mut wp), TRUE);
            // Workspace-relative to shrunk_work:
            assert_eq!(wp.normal, RECT::new(sw - 180, sh - 120, sw, sh));
            pump_worker(2); // SW_RESTORE on worker thread
            assert_eq!(window::IsIconic(min_win), FALSE);
            assert_eq!(window::GetWindowRect(min_win, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.right - 180,
                    shrunk_work.bottom - 120,
                    shrunk_work.right,
                    shrunk_work.bottom
                )
            );

            // 9. Maximized window: stays zoomed, updates bounds to shrunk_work,
            //    migrates normal rect (verified by GetWindowPlacement + SW_RESTORE).
            assert_eq!(window::IsZoomed(max_win), TRUE);
            assert_eq!(NtUserShellMigrateWindow(max_win, hmon, 0x3760_1005), TRUE);
            pump_worker(1);
            assert_eq!(window::IsZoomed(max_win), TRUE);
            assert_eq!(window::GetWindowRect(max_win, &mut rc), TRUE);
            assert!(rc.width() < max_before.width() && rc.height() < max_before.height());
            assert!(rc.left > max_before.left && rc.top > max_before.top);
            let mut wp_max = empty_wp();
            assert_eq!(window::GetWindowPlacement(max_win, &mut wp_max), TRUE);
            assert_eq!(wp_max.normal, RECT::new(sw - 180, sh - 120, sw, sh));
            pump_worker(3); // SW_RESTORE on worker thread
            assert_eq!(window::IsZoomed(max_win), FALSE);
            assert_eq!(window::GetWindowRect(max_win, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.right - 180,
                    shrunk_work.bottom - 120,
                    shrunk_work.right,
                    shrunk_work.bottom
                )
            );

            // 10. Minimized-while-arranged window (0x26568c) stays iconic, migrates
            //     both normal and arranged rects; first SW_RESTORE restores to migrated
            //     arranged rect (IsWindowArranged == TRUE), second SW_RESTORE restores
            //     to migrated normal rect (IsWindowArranged == FALSE).
            assert_eq!(window::IsIconic(min_arr), TRUE);
            assert_eq!(NtUserShellMigrateWindow(min_arr, hmon, 0x3760_1006), TRUE);
            pump_worker(1);
            assert_eq!(window::IsIconic(min_arr), TRUE);
            let mut wp_arr = empty_wp();
            assert_eq!(window::GetWindowPlacement(min_arr, &mut wp_arr), TRUE);
            assert_eq!(wp_arr.normal, RECT::new(sw - 180, sh - 120, sw, sh));
            pump_worker(5); // First SW_RESTORE -> migrated arranged rect
            assert_eq!(window::IsIconic(min_arr), FALSE);
            assert_eq!(window::IsWindowArranged(min_arr), TRUE);
            assert_eq!(window::GetWindowRect(min_arr, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.left,
                    shrunk_work.top,
                    shrunk_work.left + orig_snap_w,
                    shrunk_work.bottom
                )
            );
            pump_worker(5); // Second SW_RESTORE -> migrated normal rect
            assert_eq!(window::IsWindowArranged(min_arr), FALSE);
            assert_eq!(window::GetWindowRect(min_arr, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.right - 180,
                    shrunk_work.bottom - 120,
                    shrunk_work.right,
                    shrunk_work.bottom
                )
            );

            // 10b. Visible arranged window without SWM arrangement callout (0x01)
            //      migrates into work area via SetWindowPos.
            let saved_dpi2 = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
            let snap_rc = RECT::new(
                shrunk_work.left,
                shrunk_work.top,
                shrunk_work.left + sw / 2,
                shrunk_work.bottom,
            );
            assert_eq!(
                NtUserShellSetWindowPos(target, null_mut(), &snap_rc, 3, 0x01, 2),
                TRUE
            );
            pump_worker(1);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_dpi2);

            // 11. Callback WM_WINDOWPOSCHANGING geometry hijack respected.
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(anchor as usize, Ordering::Release);
            HOOK_HIJACK_X.store(shrunk_work.left + 15, Ordering::Release);
            HOOK_HIJACK_Y.store(shrunk_work.top + 18, Ordering::Release);
            HOOK_MODE.store(1, Ordering::Release);
            assert_eq!(NtUserShellMigrateWindow(anchor, hmon, 0x3760_1007), TRUE);
            pump_worker(1);
            HOOK_MODE.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert_eq!(window::GetWindowRect(anchor, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk_work.left + 15,
                    shrunk_work.top + 18,
                    shrunk_work.left + 190,
                    shrunk_work.top + 143
                )
            );

            // 12. Queued request dropped when caller revokes IAM before pump.
            let mut pre_revoke = RECT::default();
            assert_eq!(window::GetWindowRect(min_win, &mut pre_revoke), TRUE);
            // Shrink work area further by 20px so min_win would shift if not dropped.
            let shrunk2 = RECT::new(
                shrunk_work.left + 20,
                shrunk_work.top + 20,
                shrunk_work.right - 20,
                shrunk_work.bottom - 20,
            );
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &shrunk2), 0);

            assert_eq!(NtUserShellMigrateWindow(min_win, hmon, 0x3760_1008), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, FALSE), TRUE);
            pump_worker(1);
            assert_eq!(window::GetWindowRect(min_win, &mut rc), TRUE);
            assert_eq!(rc, pre_revoke);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // 13. Mid-flight IAM revocation inside popup1 WM_WINDOWPOSCHANGING aborts target!
            let mut target_before_mid = RECT::default();
            assert_eq!(window::GetWindowRect(target, &mut target_before_mid), TRUE);
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(popup1 as usize, Ordering::Release);
            HOOK_REVOKE_REQ.store(false, Ordering::Release);
            HOOK_REVOKE_DONE.store(false, Ordering::Release);
            HOOK_MODE.store(2, Ordering::Release);
            assert_eq!(NtUserShellMigrateWindow(target, hmon, 0x3760_1009), TRUE);
            tx_cmd.send(1).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !HOOK_REVOKE_REQ.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(HOOK_REVOKE_REQ.load(Ordering::Acquire));
            assert_eq!(NtUserEnableIAMAccess(&key, FALSE), TRUE);
            HOOK_REVOKE_DONE.store(true, Ordering::Release);
            pump_until(|| rx_done.try_recv().ok());
            HOOK_MODE.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert_eq!(window::GetWindowRect(target, &mut rc), TRUE);
            assert_eq!(rc, target_before_mid);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // 13b. Re-enabling IAM lets the visible arranged target migrate cleanly
            //      into shrunk2 (breaking arrangement without active SWM callout).
            assert_eq!(NtUserShellMigrateWindow(target, hmon, 0x3760_100d), TRUE);
            pump_worker(1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::GetWindowRect(target, &mut rc), TRUE);
            assert_eq!(
                rc,
                RECT::new(
                    shrunk2.left,
                    shrunk2.top,
                    shrunk2.left + sw / 2,
                    shrunk2.bottom
                )
            );

            // 14. Callback destroying target during popup1 migration exits safely.
            HOOK_HITS.store(0, Ordering::Release);
            HOOK_TARGET.store(popup1 as usize, Ordering::Release);
            HOOK_AUX.store(target as usize, Ordering::Release);
            HOOK_MODE.store(3, Ordering::Release);
            assert_eq!(NtUserShellMigrateWindow(target, hmon, 0x3760_100a), TRUE);
            pump_worker(1);
            HOOK_MODE.store(0, Ordering::Release);
            assert_eq!(HOOK_HITS.load(Ordering::Acquire), 1);
            assert!(!window::exists(target as usize));

            // 15. Shell replacement invalidates desktop generation for queued migration.
            let mut max_before_stale = RECT::default();
            assert_eq!(window::GetWindowRect(max_win, &mut max_before_stale), TRUE);
            assert_eq!(NtUserShellMigrateWindow(max_win, hmon, 0x3760_100b), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let shell2 = create_win(&cls, 0, ws::POPUP | ws::VISIBLE, 0, 0, 64, 64, null_mut());
            assert!(!shell2.is_null());
            assert_eq!(window::SetShellWindowEx(shell2, shell2), TRUE);
            let mut key2 = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key2), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key2, TRUE), TRUE);
            pump_worker(1);
            assert_eq!(window::GetWindowRect(max_win, &mut rc), TRUE);
            assert_eq!(rc, max_before_stale);

            // Restore monitor work area before tearing down shell2!
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &orig_work), 0);
            assert_eq!(window::DestroyWindow(shell2), TRUE);

            set_error(0);
            assert_eq!(NtUserShellMigrateWindow(max_win, hmon, 0x3760_100c), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            pump_worker(0);
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(same_thread), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        })
        .join()
        .unwrap();
    }
}
