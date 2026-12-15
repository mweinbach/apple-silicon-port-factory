//! Guest-local Win64 `win32u.dll` window show-state and window arrangement
//! syscalls (`win32u::arrange294`), with matching `-noname` USER32 ordinals
//! (`#2579` `SetWindowShowState`, `#2566` `SetWindowArrangement`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls, wired to 2 `-noname` USER32 ordinals)
//! - `win32u!NtUserSetWindowShowState(hwnd: HWND, show_state: u32, flags: u32, restore_rect: *const RECT) -> BOOL`
//!   (also `user32!#2579` `-noname` `SetWindowShowState`):
//!   Validates `hwnd` (`ERROR_INVALID_WINDOW_HANDLE = 1400` for invalid/null/
//!   destroying handles; returns `FALSE` preserving `LastError` for desktop
//!   `FNID_DESKTOP (0x29d)` and message-only `FNID_MESSAGEWND (0x29f)` windows),
//!   requires a registered desktop arrangement callout window
//!   (`rpdesk->spwndArrangementCallout != NULL`) and `IAMThreadAccessGranted`
//!   (`ERROR_ACCESS_DENIED = 5`), rejects same-thread and non-top-level / child
//!   windows (`ERROR_INVALID_PARAMETER = 87`), active target move/size loops
//!   (`ERROR_INVALID_STATE = 5023`), non-zero `flags`
//!   (`ERROR_INVALID_FLAGS = 1004`), and `show_state > 5`
//!   (`ERROR_INVALID_PARAMETER = 87`). When `restore_rect != NULL`, probes and
//!   reads 16 bytes (`ERROR_NOACCESS = 998` on fault) and requires a non-empty
//!   rect contained inside the target window's monitor work area
//!   (`ERROR_INVALID_PARAMETER = 87`). Drives `xxxSetWindowShowState`:
//!   - Even `show_state` (`0, 2, 4`, restore): returns `TRUE` immediately when
//!     the window is neither minimized (`WS_MINIMIZE`), maximized
//!     (`WS_MAXIMIZE`), nor currently arranged (`IsWindowArranged`), without
//!     overwriting `WinData.normal`.
//!   - Otherwise writes `WinData.normal = *restore_rect` synchronously if
//!     provided.
//!   - Odd `show_state` (`1, 3, 5`, maximize): returns `TRUE` immediately when
//!     already maximized (`WS_MAXIMIZE`), keeping the updated `WinData.normal`.
//!   - Queues asynchronous target-thread execution:
//!     - `2`: restore with `SWP_NOACTIVATE` (updates Z-order without activating).
//!     - `3`: maximize with `SWP_NOACTIVATE` (updates Z-order without activating).
//!     - `4`: restore with `SWP_NOACTIVATE | SWP_NOZORDER`.
//!     - `5`: maximize with `SWP_NOACTIVATE | SWP_NOZORDER`.
//!     - `0, 1`: target-thread `xxxShowWindowEx` rejects internal commands
//!       `0x10`/`0x0f` (`0x0e`/`0x0d` in 26100) with
//!       `ERROR_INVALID_SHOWWIN_COMMAND (1449)` without changing show state,
//!       while the syscall itself returns `TRUE`.
//! - `win32u!NtUserSetWindowArrangement(hwnd: HWND, arranged_rect: *const RECT, restore_rect: *const RECT, flags: u32) -> BOOL`
//!   (also `user32!#2566` `-noname` `SetWindowArrangement`):
//!   Implements the verified retail Windows 10 `10.0.19041.329` live kernel
//!   syscall (`BeginSetWindowArrangement` -> async `xxxEndSetWindowArrangement`).
//!   Validates `hwnd` (`ERROR_INVALID_WINDOW_HANDLE = 1400`, or `FALSE`
//!   preserving `LastError` for desktop / message-only), requires a registered
//!   arrangement callout window and `IAMThreadAccessGranted`
//!   (`ERROR_ACCESS_DENIED = 5`), rejects same-thread windows
//!   (`ERROR_INVALID_PARAMETER = 87`), invalid flag bits `flags & !0x7 != 0`
//!   (`ERROR_INVALID_PARAMETER = 87`), unsupported flag bit `0x2`
//!   (`ERROR_NOT_SUPPORTED = 50`), hung or ghost target windows
//!   (`ERROR_INVALID_STATE = 5023`), and enforces pointer polarity (`flags & 4`
//!   requires both `arranged_rect` and `restore_rect` NULL; `flags & 4 == 0`
//!   requires `arranged_rect != NULL`, else `ERROR_INVALID_PARAMETER = 87`;
//!   unreadable pointers fail with `ERROR_NOACCESS = 998`). Queues asynchronous
//!   `xxxEndSetWindowArrangement` on the target window's thread, revalidating
//!   live IAM/callout state, move/size loops, geometry, and callback outcomes
//!   while mutating real guest-window state (`WinData.arranged`,
//!   `WinData.normal`, `WinData.rect`, `WinData.minimized`/`maximized`/`style`,
//!   and foreground/activation) consumed by `IsWindowArranged`,
//!   `GetWindowRect`, `GetWindowPlacement`, `ShowWindow`, `SetWindowPos`,
//!   `GetActiveWindow`, and `GetForegroundWindow`.
//!
//! # Primary factual ABI, consumer & non-reuse evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`
//!   (x64 PDB `EEB95C9DABEA359AD2AAC0227B24AF70`, x86 PDB `1CE4F654261F0DA5D6DC6C00E2DFDB8E`):
//!   - `_NtUserSetWindowShowState@16` (x86 `0x15a426`, 4 x 4-byte args),
//!     `NtUserSetWindowShowState` (x64 `0x203560..0x203890`), table at `0x2f5098`
//!     `[0x10, 0x0f, 0x12, 0x11, 0x14, 0x13]`, `xxxSetWindowShowState`
//!     (`0x2427bc..0x2428e7`), `IsSetWindowShowStateMaximize` (x86 `0x19070c`),
//!     `xxxProcessShowWindowEvent` (`0x128784`), `xxxShowWindowEx` (`0xcf4c8`,
//!     cold `0x1a3f98`: `0x11 -> SW_MAXIMIZE|0xc0`, `0x12 -> SW_RESTORE|0xc0`,
//!     `0x13 -> SW_MAXIMIZE|0x1c0`, `0x14 -> SW_RESTORE|0x1c0`, `0x0f/0x10 -> 0x5a9`),
//!     `xxxShowWindowViaMinMax` (`0x51fd4`: `0x40 -> SWP_NOACTIVATE`,
//!     `0x100 -> SWP_NOZORDER`). SEH filter (x86 `0x16a69a..0x16a6ba`) maps
//!     access violation via `RtlNtStatusToDosError` -> `UserSetLastError(998)`.
//!   - `_NtUserSetWindowArrangement@16` (x86 `0x159f79`, 4 x 4-byte args),
//!     `NtUserSetWindowArrangement` (x64 `0x202ed0..0x2030d8`),
//!     `BeginSetWindowArrangement` (`0x20aaa0..0x20ab57`, posts `QEVENT 0x11`),
//!     `xxxEndSetWindowArrangement` (`0x20e120..0x20e7b5`),
//!     `GetOverlapCoordinatesForArrangement` (`0x20b130`),
//!     `ArrangementStyleFromOverlap` (`0x20aa4c`: `0xd901` left, `0xd902` right,
//!     rejects `0` and `0xd903`), `ArrangeActionCompatibleWithStyle` (`0x20a964`:
//!     rejects `WS_EX_TOOLWINDOW`, requires `WS_THICKFRAME`),
//!     `EvaluateArrangeState` (`0x20b01c`: requires top-level),
//!     `xxxArrangeWindow` (`0x20d81c`, table `0x2f55a0`: `flags & 4` dispatches
//!     cmd `0x12` vertical semi-maximize / restore-from-minimized when unarranged,
//!     cmd `0x13` restore when vertically semi-maximized, no-op when left/right).
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb`
//!   (`0E4E8B01F7167A60959DC0F32707024D`):
//!   - `NtUserSetWindowShowState` (`0x200c10`, table `0x2f5ba0`),
//!     `xxxSetWindowShowState` (`0x23ff10`), `xxxShowWindowEx` (`0x52858`, cold
//!     `0x17c7d7`): identical contract.
//! - Windows 11 `10.0.26100` `win32kfull.sys` (`046D4305701947AD22EC0D87439C8D7F`):
//!   - `NtUserSetWindowShowState` (`0x2bc660`, table `0x367590`
//!     `[0x0e, 0x0d, 0x10, 0x0f, 0x12, 0x11]`), `xxxSetWindowShowState`
//!     (`0x2e4f30`), `xxxShowWindowEx` (`0xd1bd2`): identical contract.
//! - Retail `user32.dll` + `user32.pdb` non-reuse verification across TH1..28000:
//!   - `10.0.10240.18394` (`C8B24324E0A0473D81F3C7C9ABA2064D`):
//!     `#2566` (`0x345d0`) `-noname` `NtUserSetWindowArrangement` (syscall `0x143d`),
//!     `#2579` (`0x34640`) `-noname` `NtUserSetWindowShowState` (syscall `0x1444`).
//!   - `10.0.26100.712` (`20E5AE406791F46E08CB670A76AD4B7B`) &
//!     `10.0.28000.1516` (`A5B0C75DF61B7F59C22DF9AE5F2D1C85`):
//!     `#2566` (`0x91c70` / `0x97670`) `-noname` `SetWindowArrangement`
//!     (same 4-arg Win64 ABI; Win11 replaced `win32u!NtUserSetWindowArrangement`
//!     with a `RaiseFailFastException` tombstone and bridged `#2566` to
//!     `NtUserShellSetWindowPos`; we implement the live Win10 `10.0.19041.329`
//!     semantics so neither `win32u` nor `#2566` is a failure-only trap),
//!     `#2579` (`0x74650` / `0x758f0`) `-noname` `jmp [__imp_NtUserSetWindowShowState]`.
//!   - Zero ordinal reuse across `10240`, `26100`, and `28000`.
//!
//! # Lock ordering
//! Strictly `window::table() -> Window::data() -> IAM_STATE`. No lock is ever
//! held across guest callbacks, `set_window_pos_impl`, `maximize_bounds_for`,
//! `thread_in_move_size`, `monitor::*`, `input::*`, `message::*`, or guest
//! memory probes/reads.

use crate::kernel32::{memory, process};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{guest, input, message, monitor, set_error, window, wm, ws, RECT};
use std::sync::{Arc, Weak};

const ERROR_INVALID_SHOWWIN_COMMAND: u32 = 1449; // 0x5A9
const ERROR_INVALID_STATE: u32 = 5023; // 0x139F
const WM_QUERYOPEN: u32 = 0x0013;

const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITOR_DEFAULTTONEAREST: u32 = 2;

const SWA_NOACTIVATE: u32 = 0x1;
const SWA_UNSUPPORTED_BIT: u32 = 0x2;
const SWA_TOGGLE_VERTICAL: u32 = 0x4;
const SWA_VALID_MASK: u32 = SWA_NOACTIVATE | SWA_UNSUPPORTED_BIT | SWA_TOGGLE_VERTICAL;

const ARR_STYLE_LEFT: u32 = 0xd901;
const ARR_STYLE_RIGHT: u32 = 0xd902;
const ARR_STYLE_BOTH: u32 = 0xd903;

const SHOW_STATE_MAX: u32 = 5;

enum GateCheck {
    Ok {
        target: Arc<window::Window>,
        target_tid: u32,
        shell: Arc<window::Window>,
    },
    InvalidHandle,
    SilentFalse,
    AccessDenied,
    InvalidParam,
}

struct QueuedGrant {
    caller_tid: u32,
    shell_weak: Weak<window::Window>,
    callout_generation: u64,
}

fn live_same_window(weak: &Weak<window::Window>) -> Option<Arc<window::Window>> {
    let orig = weak.upgrade()?;
    let cur = window::get(orig.hwnd)?;
    Arc::ptr_eq(&cur, &orig).then_some(cur)
}

fn live_shell_window() -> Option<Arc<window::Window>> {
    let sh = unsafe { window::GetShellWindow() } as usize;
    if sh == 0 {
        return None;
    }
    let sw = window::get(sh)?;
    let live = !sw.data().destroying;
    live.then_some(sw)
}

impl QueuedGrant {
    fn is_live(&self) -> bool {
        let Some(shell) = live_same_window(&self.shell_weak) else {
            return false;
        };
        if (unsafe { window::GetShellWindow() } as usize) != shell.hwnd || shell.data().destroying {
            return false;
        }
        super::iam284::iam_access(self.caller_tid).is_some_and(|iam| {
            iam.has_callout() && iam.callout_generation() == self.callout_generation
        })
    }
}

fn validate_window_and_iam(
    hwnd: HWND,
    caller_tid: u32,
    require_top_level: bool,
) -> GateCheck {
    let h = hwnd as usize;
    if h == 0 {
        return GateCheck::InvalidHandle;
    }
    if h == window::DESKTOP_HWND {
        return GateCheck::SilentFalse;
    }
    if !process::job_allows_session_handle(h) {
        return GateCheck::InvalidHandle;
    }
    // Check live non-destroying shell and target handles before taking
    // window::table() inside with_live_window so we never nest table().read().
    let shell_win = live_shell_window();
    let Some(target_win) = window::get(h) else {
        return GateCheck::InvalidHandle;
    };
    let check = window::with_live_window(h, |w| {
        if !std::ptr::eq(w, Arc::as_ptr(&target_win)) {
            return Err(GateCheck::InvalidHandle);
        }
        let (destroying, message_only, top_level) = {
            let d = w.data();
            (d.destroying, d.message_only, is_top_level_locked(h, &d))
        };
        if destroying {
            return Err(GateCheck::InvalidHandle);
        }
        if message_only {
            return Err(GateCheck::SilentFalse);
        }
        // Strict lock order: window::table() -> IAM_STATE.
        let Some(iam) = super::iam284::iam_access(caller_tid) else {
            return Err(GateCheck::AccessDenied);
        };
        if !iam.has_callout() {
            return Err(GateCheck::AccessDenied);
        }
        drop(iam);
        if shell_win.is_none() {
            return Err(GateCheck::AccessDenied);
        }
        if w.tid == caller_tid || (require_top_level && !top_level) {
            return Err(GateCheck::InvalidParam);
        }
        Ok(w.tid)
    })
    .unwrap_or(Err(GateCheck::InvalidHandle));

    match check {
        Ok(target_tid) => match shell_win {
            Some(shell) => GateCheck::Ok {
                target: target_win,
                target_tid,
                shell,
            },
            None => GateCheck::AccessDenied,
        },
        Err(gate) => gate,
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

#[inline]
fn checked_rect_extents(r: RECT) -> Option<(i32, i32)> {
    let w = r.right.checked_sub(r.left)?;
    let h = r.bottom.checked_sub(r.top)?;
    if w <= 0 || h <= 0 {
        return None;
    }
    // Headroom prevents i32 wrap in downstream non-client inset and
    // WM_NCCALCSIZE / set_window_pos_impl arithmetic.
    const MARGIN: i32 = 4096;
    r.left.checked_sub(MARGIN)?;
    r.top.checked_sub(MARGIN)?;
    r.right.checked_add(MARGIN)?;
    r.bottom.checked_add(MARGIN)?;
    Some((w, h))
}

#[inline]
fn rect_non_empty(r: RECT) -> bool {
    checked_rect_extents(r).is_some()
}

#[inline]
fn rect_contained_in(inner: RECT, outer: RECT) -> bool {
    rect_non_empty(inner)
        && rect_non_empty(outer)
        && inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

unsafe fn monitor_work_area_for_rect(rect: RECT) -> Option<RECT> {
    checked_rect_extents(rect)?;
    let hmon = monitor::MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
    if hmon == 0 {
        return None;
    }
    let mut info = [0u8; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if monitor::GetMonitorInfoW(hmon, info.as_mut_ptr()) == FALSE {
        return None;
    }
    let work = (info.as_ptr().add(20) as *const RECT).read_unaligned();
    rect_non_empty(work).then_some(work)
}

/// Retail `win32kfull!GetOverlapCoordinatesForArrangement(&work, &rect, 1)`
/// (`10.0.19041.329` RVA `0x20b130`).
fn overlap_coordinates_for_arrangement(work: RECT, rect: RECT) -> u32 {
    if !rect_contained_in(rect, work) {
        return 0;
    }
    let mut mask = 0u32;
    if work.left == rect.left {
        mask |= 0x1;
    }
    if work.top == rect.top {
        mask |= 0x2;
    }
    if work.right == rect.right {
        mask |= 0x4;
    }
    if work.bottom == rect.bottom {
        mask |= 0x8;
    }
    mask
}

/// Retail `win32kfull!ArrangementStyleFromOverlap(overlap)`
/// (`10.0.19041.329` RVA `0x20aa4c`).
fn arrangement_style_from_overlap(overlap: u32) -> u32 {
    let mut style = 0u32;
    if (overlap & 0x3) == 0x3 || (overlap & 0x9) == 0x9 {
        style = ARR_STYLE_LEFT;
    }
    if (overlap & 0x6) == 0x6 || (overlap & 0xc) == 0xc {
        style |= ARR_STYLE_RIGHT;
    }
    style
}

fn is_vertically_semi_maximized(arranged: RECT, work: RECT) -> bool {
    rect_contained_in(arranged, work)
        && arranged.top == work.top
        && arranged.bottom == work.bottom
        && arrangement_style_from_overlap(overlap_coordinates_for_arrangement(work, arranged)) == 0
}

#[inline]
fn is_live_arranged_locked(d: &window::WinData) -> bool {
    !d.minimized && !d.maximized && d.arranged == Some(d.rect)
}

#[inline]
fn is_top_level_locked(hwnd: usize, d: &window::WinData) -> bool {
    hwnd != window::DESKTOP_HWND
        && !d.destroying
        && !d.message_only
        && (d.style & ws::CHILD) == 0
        && (d.parent == 0 || d.parent == window::DESKTOP_HWND)
}

#[inline]
fn is_arrange_eligible_locked(hwnd: usize, d: &window::WinData) -> bool {
    is_top_level_locked(hwnd, d)
        && d.visible
        && (d.style & ws::THICKFRAME) != 0
        && (d.exstyle & ws::EX_TOOLWINDOW) == 0
}

#[inline]
fn can_activate_locked(hwnd: usize, d: &window::WinData) -> bool {
    is_top_level_locked(hwnd, d) && d.visible && d.enabled && !d.minimized
}

/// Applies `NtUserSetWindowShowState` async restore (`show_state` `2` or `4`)
/// on the target window's owning thread. Returns `true` only if the target
/// window actually reached `target_rect` without veto or teardown.
unsafe fn apply_async_show_state_restore(
    target_weak: &Weak<window::Window>,
    grant: &QueuedGrant,
    had_restore_rect: bool,
    no_zorder: bool,
) -> bool {
    if !grant.is_live() {
        return false;
    }
    let Some(w) = live_same_window(target_weak) else {
        return false;
    };
    let hwnd = w.hwnd;
    if w.tid != teb::thread_id() || window::thread_in_move_size(w.tid) {
        return false;
    }
    let (mut was_visible, minimized) = {
        let d = w.data();
        let needs_restore = d.minimized || d.maximized || is_live_arranged_locked(&d);
        if !is_top_level_locked(hwnd, &d) || !needs_restore {
            return false;
        }
        (d.visible, d.minimized)
    };
    if minimized {
        if message::send_message(hwnd, WM_QUERYOPEN, 0, 0) == 0
            || !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return false;
        }
        let d = w.data();
        let still_needs_restore = d.minimized || d.maximized || is_live_arranged_locked(&d);
        if !is_top_level_locked(hwnd, &d) || !still_needs_restore {
            return false;
        }
        was_visible = d.visible;
    }
    if !was_visible {
        message::send_message(hwnd, wm::SHOWWINDOW, 1, 0);
        if !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return false;
        }
    }
    let (target_rect, cx, cy, next_arranged, was_minimized, native) = {
        let mut d = w.data();
        let still_needs_restore = d.minimized || d.maximized || is_live_arranged_locked(&d);
        if !is_top_level_locked(hwnd, &d) || !still_needs_restore {
            return false;
        }
        let next_arranged = if had_restore_rect || (!d.minimized && !d.maximized) {
            None
        } else {
            d.arranged
        };
        let target_rect = next_arranged.unwrap_or(d.normal);
        let Some((cx, cy)) = checked_rect_extents(target_rect) else {
            return false;
        };
        let was_minimized = d.minimized;
        let native = d.native;
        if d.minimized || d.maximized {
            d.minimized = false;
            d.maximized = false;
            d.restore_maximized = false;
            d.style &= !(ws::MINIMIZE | ws::MAXIMIZE);
        }
        (target_rect, cx, cy, next_arranged, was_minimized, native)
    };
    if was_minimized && native {
        crate::macos::window_minimize(hwnd, false);
    }
    let mut swp = window::SWP_STATECHANGED
        | window::SWP_FRAMECHANGED
        | window::SWP_SHOWWINDOW
        | window::SWP_NOACTIVATE;
    if no_zorder {
        swp |= window::SWP_NOZORDER;
    }
    if !window::set_window_pos_impl(
        &w,
        window::HWND_TOP,
        target_rect.left,
        target_rect.top,
        cx,
        cy,
        swp,
        true,
    ) {
        return false;
    }
    if !grant.is_live() {
        return false;
    }
    let Some(live) = live_same_window(target_weak) else {
        return false;
    };
    let mut d = live.data();
    if !is_top_level_locked(hwnd, &d) || d.minimized || d.maximized || d.rect != target_rect {
        return false;
    }
    d.arranged = next_arranged;
    true
}

/// Applies `NtUserSetWindowShowState` async maximize (`show_state` `3` or `5`)
/// on the target window's owning thread.
unsafe fn apply_async_show_state_maximize(
    target_weak: &Weak<window::Window>,
    grant: &QueuedGrant,
    had_restore_rect: bool,
    no_zorder: bool,
) {
    if !grant.is_live() {
        return;
    }
    let Some(w) = live_same_window(target_weak) else {
        return;
    };
    let hwnd = w.hwnd;
    if w.tid != teb::thread_id() || window::thread_in_move_size(w.tid) {
        return;
    }
    let (mut was_visible, minimized) = {
        let d = w.data();
        if !is_top_level_locked(hwnd, &d) || d.maximized {
            return;
        }
        (d.visible, d.minimized)
    };
    if minimized {
        if message::send_message(hwnd, WM_QUERYOPEN, 0, 0) == 0
            || !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return;
        }
        let d = w.data();
        if !is_top_level_locked(hwnd, &d) || d.maximized {
            return;
        }
        was_visible = d.visible;
    }
    if !was_visible {
        message::send_message(hwnd, wm::SHOWWINDOW, 1, 0);
        if !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return;
        }
        let d = w.data();
        if !is_top_level_locked(hwnd, &d) || d.maximized {
            return;
        }
    }
    let Some(bounds) = window::maximize_bounds_for(&w) else {
        return;
    };
    if !grant.is_live()
        || live_same_window(target_weak).is_none()
        || window::thread_in_move_size(w.tid)
    {
        return;
    }
    let Some((cx, cy)) = checked_rect_extents(bounds) else {
        return;
    };
    let (save_normal, was_minimized, native) = {
        let mut d = w.data();
        if !is_top_level_locked(hwnd, &d) || d.maximized {
            return;
        }
        let save_normal = (!had_restore_rect
            && !d.maximized
            && !d.minimized
            && !is_live_arranged_locked(&d)
            && checked_rect_extents(d.rect).is_some())
        .then_some(d.rect);
        let was_minimized = d.minimized;
        let native = d.native;
        if was_minimized {
            d.restore_maximized = true;
        }
        d.maximized = true;
        d.minimized = false;
        d.style = (d.style | ws::MAXIMIZE) & !ws::MINIMIZE;
        (save_normal, was_minimized, native)
    };
    if was_minimized && native {
        crate::macos::window_minimize(hwnd, false);
    }
    let mut swp = window::SWP_FRAMECHANGED
        | window::SWP_STATECHANGED
        | window::SWP_SHOWWINDOW
        | window::SWP_NOACTIVATE;
    if no_zorder {
        swp |= window::SWP_NOZORDER;
    }
    if !window::set_window_pos_impl(
        &w,
        window::HWND_TOP,
        bounds.left,
        bounds.top,
        cx,
        cy,
        swp,
        true,
    ) {
        return;
    }
    if let Some(pn) = save_normal {
        if grant.is_live() {
            if let Some(live) = live_same_window(target_weak) {
                let mut d = live.data();
                if is_top_level_locked(hwnd, &d) && d.maximized && d.rect == bounds {
                    d.normal = pn;
                }
            }
        }
    }
}

/// Applies `win32kfull!xxxEndSetWindowArrangement` (`10.0.19041.329` RVA
/// `0x20e120`) on the target window's owning thread.
unsafe fn apply_end_window_arrangement(
    target_weak: &Weak<window::Window>,
    grant: &QueuedGrant,
    arranged_rect: RECT,
    restore_rect: Option<RECT>,
    flags: u32,
) {
    if !grant.is_live() {
        return;
    }
    let Some(w) = live_same_window(target_weak) else {
        return;
    };
    let hwnd = w.hwnd;
    if w.tid != teb::thread_id() || window::thread_in_move_size(w.tid) {
        return;
    }
    let activate = (flags & SWA_NOACTIVATE) == 0;

    if (flags & SWA_TOGGLE_VERTICAL) != 0 {
        let work = monitor::work_area_for_window(hwnd);
        if !rect_non_empty(work)
            || !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return;
        }
        enum VertAction {
            None,
            RestoreMinimized,
            Unarrange { rect: RECT, cx: i32, cy: i32 },
            Arrange {
                rect: RECT,
                cx: i32,
                cy: i32,
                prev_normal: RECT,
            },
        }
        let action = {
            let d = w.data();
            if !is_arrange_eligible_locked(hwnd, &d) {
                VertAction::None
            } else if d.minimized {
                VertAction::RestoreMinimized
            } else if d.maximized {
                VertAction::None
            } else if let Some(ar) = d.arranged.filter(|&ar| ar == d.rect) {
                if is_vertically_semi_maximized(ar, work) {
                    let cur_normal = d.normal;
                    if let Some((cx, cy)) = checked_rect_extents(cur_normal) {
                        VertAction::Unarrange {
                            rect: cur_normal,
                            cx,
                            cy,
                        }
                    } else {
                        VertAction::None
                    }
                } else {
                    VertAction::None
                }
            } else {
                let cur_rect = d.rect;
                let vert = RECT::new(cur_rect.left, work.top, cur_rect.right, work.bottom);
                if checked_rect_extents(cur_rect).is_some()
                    && rect_contained_in(vert, work)
                    && vert != cur_rect
                {
                    if let Some((cx, cy)) = checked_rect_extents(vert) {
                        VertAction::Arrange {
                            rect: vert,
                            cx,
                            cy,
                            prev_normal: cur_rect,
                        }
                    } else {
                        VertAction::None
                    }
                } else {
                    VertAction::None
                }
            }
        };
        let swp = window::SWP_NOZORDER
            | window::SWP_NOACTIVATE
            | window::SWP_FRAMECHANGED
            | window::SWP_STATECHANGED;
        match action {
            VertAction::None => {}
            VertAction::RestoreMinimized => {
                if apply_async_show_state_restore(target_weak, grant, false, true)
                    && activate
                    && grant.is_live()
                    && live_same_window(target_weak)
                        .is_some_and(|live| can_activate_locked(hwnd, &live.data()))
                {
                    input::set_active_window(hwnd, false);
                }
            }
            VertAction::Unarrange { rect, cx, cy } => {
                if !window::set_window_pos_impl(
                    &w,
                    window::HWND_TOP,
                    rect.left,
                    rect.top,
                    cx,
                    cy,
                    swp,
                    true,
                ) {
                    return;
                }
                if !grant.is_live() {
                    return;
                }
                let Some(live) = live_same_window(target_weak) else {
                    return;
                };
                let should_activate = {
                    let mut d = live.data();
                    if !is_top_level_locked(hwnd, &d)
                        || d.minimized
                        || d.maximized
                        || d.rect != rect
                    {
                        return;
                    }
                    d.arranged = None;
                    activate && can_activate_locked(hwnd, &d)
                };
                if should_activate {
                    input::set_active_window(hwnd, false);
                }
            }
            VertAction::Arrange {
                rect,
                cx,
                cy,
                prev_normal,
            } => {
                if !window::set_window_pos_impl(
                    &w,
                    window::HWND_TOP,
                    rect.left,
                    rect.top,
                    cx,
                    cy,
                    swp,
                    true,
                ) {
                    return;
                }
                if !grant.is_live() {
                    return;
                }
                let Some(live) = live_same_window(target_weak) else {
                    return;
                };
                let should_activate = {
                    let mut d = live.data();
                    if !is_arrange_eligible_locked(hwnd, &d)
                        || d.minimized
                        || d.maximized
                        || d.rect != rect
                    {
                        return;
                    }
                    d.normal = prev_normal;
                    d.arranged = Some(rect);
                    activate && can_activate_locked(hwnd, &d)
                };
                if should_activate {
                    input::set_active_window(hwnd, false);
                }
            }
        }
        return;
    }

    let Some((cx, cy)) = checked_rect_extents(arranged_rect) else {
        return;
    };
    let Some(work) = monitor_work_area_for_rect(arranged_rect) else {
        return;
    };
    if !rect_contained_in(arranged_rect, work) {
        return;
    }
    let overlap = overlap_coordinates_for_arrangement(work, arranged_rect);
    let arr_style = arrangement_style_from_overlap(overlap);
    if arr_style == 0 || arr_style == ARR_STYLE_BOTH {
        return;
    }
    let valid_restore = match restore_rect {
        Some(rc) => {
            if !rect_contained_in(rc, work) {
                return;
            }
            Some(rc)
        }
        None => None,
    };

    let needs_query_open = {
        let d = w.data();
        if !is_arrange_eligible_locked(hwnd, &d) {
            return;
        }
        d.minimized
    };
    if needs_query_open {
        if message::send_message(hwnd, WM_QUERYOPEN, 0, 0) == 0
            || !grant.is_live()
            || live_same_window(target_weak).is_none()
            || window::thread_in_move_size(w.tid)
        {
            return;
        }
    }

    let (save_normal, was_min, native) = {
        let mut d = w.data();
        if !is_arrange_eligible_locked(hwnd, &d) {
            return;
        }
        let save_normal = (!d.maximized
            && !d.minimized
            && !is_live_arranged_locked(&d)
            && checked_rect_extents(d.rect).is_some())
        .then_some(d.rect);
        let was_min = d.minimized;
        if d.minimized || d.maximized {
            d.minimized = false;
            d.maximized = false;
            d.restore_maximized = false;
            d.style &= !(ws::MINIMIZE | ws::MAXIMIZE);
        }
        (save_normal, was_min, d.native)
    };
    if was_min && native {
        crate::macos::window_minimize(hwnd, false);
    }

    let mut swp = window::SWP_NOZORDER
        | window::SWP_NOOWNERZORDER
        | window::SWP_FRAMECHANGED
        | window::SWP_STATECHANGED;
    if !activate {
        swp |= window::SWP_NOACTIVATE;
    }
    if !window::set_window_pos_impl(
        &w,
        window::HWND_TOP,
        arranged_rect.left,
        arranged_rect.top,
        cx,
        cy,
        swp,
        true,
    ) {
        return;
    }
    if !grant.is_live() {
        return;
    }
    let Some(live) = live_same_window(target_weak) else {
        return;
    };
    let should_activate = {
        let mut d = live.data();
        if !is_arrange_eligible_locked(hwnd, &d)
            || d.minimized
            || d.maximized
            || d.rect != arranged_rect
        {
            return;
        }
        d.arranged = Some(arranged_rect);
        if let Some(rc) = valid_restore {
            d.normal = rc;
        } else if let Some(pn) = save_normal {
            d.normal = pn;
        }
        activate && can_activate_locked(hwnd, &d)
    };
    if should_activate {
        input::set_active_window(hwnd, false);
    }
}

/// Sets a guest window's shell-managed show state asynchronously
/// (`win32kfull!NtUserSetWindowShowState`, `10.0.19041.329` RVA `0x203560`,
/// `10.0.22000.194` RVA `0x200c10`, `10.0.26100` RVA `0x2bc660`;
/// also `user32!#2579` `-noname` `SetWindowShowState`).
pub unsafe extern "win64" fn NtUserSetWindowShowState(
    hwnd: HWND,
    show_state: u32,
    flags: u32,
    restore_rect: *const RECT,
) -> BOOL {
    let caller_tid = teb::thread_id();
    let (target_arc, target_tid, shell_arc) = match validate_window_and_iam(hwnd, caller_tid, true)
    {
        GateCheck::Ok {
            target,
            target_tid,
            shell,
        } => (target, target_tid, shell),
        GateCheck::InvalidHandle => {
            set_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        GateCheck::SilentFalse => return FALSE,
        GateCheck::AccessDenied => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        GateCheck::InvalidParam => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };

    if window::thread_in_move_size(target_tid) {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }
    if flags != 0 {
        set_error(err::ERROR_INVALID_FLAGS);
        return FALSE;
    }
    if show_state > SHOW_STATE_MAX {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let h = hwnd as usize;
    let restore_rc = if restore_rect.is_null() {
        None
    } else {
        let Some(rc) = read_guest_rect(restore_rect) else {
            set_error(err::ERROR_NOACCESS);
            return FALSE;
        };
        if monitor::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) == 0 {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let work = monitor::work_area_for_window(h);
        if !rect_contained_in(rc, work) {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Some(rc)
    };

    let q = message::queue_of(target_tid);
    if window::thread_in_move_size(target_tid) {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }
    let shell_still_live = live_shell_window().is_some_and(|sw| Arc::ptr_eq(&sw, &shell_arc));

    let is_restore = matches!(show_state, 0 | 2 | 4);
    let is_maximize = matches!(show_state, 1 | 3 | 5);
    let commit = window::with_live_window(h, |w| {
        if !std::ptr::eq(w, Arc::as_ptr(&target_arc)) {
            return Err(GateCheck::InvalidHandle);
        }
        let mut d = w.data();
        if d.destroying {
            return Err(GateCheck::InvalidHandle);
        }
        if d.message_only {
            return Err(GateCheck::SilentFalse);
        }
        if !shell_still_live {
            return Err(GateCheck::AccessDenied);
        }
        // Strict lock order: window::table() -> Window::data() -> IAM_STATE.
        let Some(iam) = super::iam284::iam_access(caller_tid) else {
            return Err(GateCheck::AccessDenied);
        };
        if !iam.has_callout() {
            return Err(GateCheck::AccessDenied);
        }
        if !is_top_level_locked(h, &d) {
            return Err(GateCheck::InvalidParam);
        }
        if w.tid != target_tid {
            return Err(GateCheck::InvalidHandle);
        }
        let restore_eligible = d.minimized || d.maximized || is_live_arranged_locked(&d);
        if is_restore && !restore_eligible {
            return Ok(None);
        }
        if is_maximize && d.maximized {
            if let Some(rc) = restore_rc {
                d.normal = rc;
            }
            return Ok(None);
        }
        if q.is_none() {
            return Err(GateCheck::InvalidHandle);
        }
        if let Some(rc) = restore_rc {
            d.normal = rc;
        }
        Ok(Some(iam.callout_generation()))
    })
    .unwrap_or(Err(GateCheck::InvalidHandle));

    let callout_generation = match commit {
        Ok(Some(sc)) => sc,
        Ok(None) => return TRUE,
        Err(GateCheck::InvalidHandle) => {
            set_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        Err(GateCheck::SilentFalse) => return FALSE,
        Err(GateCheck::AccessDenied) => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        Err(GateCheck::InvalidParam) => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Err(GateCheck::Ok { .. }) => unreachable!(),
    };

    let Some(q) = q else {
        set_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let grant = QueuedGrant {
        caller_tid,
        shell_weak: Arc::downgrade(&shell_arc),
        callout_generation,
    };
    let target_weak = Arc::downgrade(&target_arc);
    let had_restore_rect = restore_rc.is_some();
    q.call(move || unsafe {
        match show_state {
            0 | 1 => {
                if grant.is_live()
                    && live_same_window(&target_weak).is_some_and(|w| {
                        if w.tid != teb::thread_id() || window::thread_in_move_size(w.tid) {
                            return false;
                        }
                        let d = w.data();
                        is_top_level_locked(w.hwnd, &d)
                    })
                {
                    set_error(ERROR_INVALID_SHOWWIN_COMMAND);
                }
            }
            2 => {
                let _ = apply_async_show_state_restore(&target_weak, &grant, had_restore_rect, false);
            }
            3 => apply_async_show_state_maximize(&target_weak, &grant, had_restore_rect, false),
            4 => {
                let _ = apply_async_show_state_restore(&target_weak, &grant, had_restore_rect, true);
            }
            5 => apply_async_show_state_maximize(&target_weak, &grant, had_restore_rect, true),
            _ => {}
        }
    });
    TRUE
}

/// Arranges or vertically toggles a guest window asynchronously
/// (`win32kfull!NtUserSetWindowArrangement`, `10.0.19041.329` RVA `0x202ed0` ->
/// `BeginSetWindowArrangement` `0x20aaa0` -> `xxxEndSetWindowArrangement`
/// `0x20e120`; also `user32!#2566` `-noname` `SetWindowArrangement`).
pub unsafe extern "win64" fn NtUserSetWindowArrangement(
    hwnd: HWND,
    arranged_rect: *const RECT,
    restore_rect: *const RECT,
    flags: u32,
) -> BOOL {
    let caller_tid = teb::thread_id();
    let (target_arc, target_tid, shell_arc) = match validate_window_and_iam(hwnd, caller_tid, false)
    {
        GateCheck::Ok {
            target,
            target_tid,
            shell,
        } => (target, target_tid, shell),
        GateCheck::InvalidHandle => {
            set_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        GateCheck::SilentFalse => return FALSE,
        GateCheck::AccessDenied => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        GateCheck::InvalidParam => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };

    if (flags & !SWA_VALID_MASK) != 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if (flags & SWA_UNSUPPORTED_BIT) != 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if message::thread_is_hung(target_tid, 5000) || !window::hung_window_from_ghost(hwnd).is_null()
    {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    if (flags & SWA_TOGGLE_VERTICAL) != 0 {
        if !arranged_rect.is_null() || !restore_rect.is_null() {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    } else if arranged_rect.is_null() {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let arr_rc = if arranged_rect.is_null() {
        RECT::default()
    } else {
        let Some(rc) = read_guest_rect(arranged_rect) else {
            set_error(err::ERROR_NOACCESS);
            return FALSE;
        };
        rc
    };
    let rest_rc = if restore_rect.is_null() {
        None
    } else {
        let Some(rc) = read_guest_rect(restore_rect) else {
            set_error(err::ERROR_NOACCESS);
            return FALSE;
        };
        // Retail 19041 QEVENT 0x11 dispatch (0x1c01a5e07) passes NULL to
        // xxxEndSetWindowArrangement when IsRectEmpty(&payload.restore_rect).
        // Preserve non-empty overflowing rects as Some(rc) so target-side
        // validation rejects the arrangement rather than dropping restore_rect.
        (rc.left < rc.right && rc.top < rc.bottom).then_some(rc)
    };

    let Some(q) = message::queue_of(target_tid) else {
        set_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if message::thread_is_hung(target_tid, 5000) || !window::hung_window_from_ghost(hwnd).is_null()
    {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }
    let h = hwnd as usize;
    let shell_still_live = live_shell_window().is_some_and(|sw| Arc::ptr_eq(&sw, &shell_arc));
    let recheck = window::with_live_window(h, |w| {
        if !std::ptr::eq(w, Arc::as_ptr(&target_arc)) {
            return Err(GateCheck::InvalidHandle);
        }
        let d = w.data();
        if d.destroying {
            return Err(GateCheck::InvalidHandle);
        }
        if d.message_only {
            return Err(GateCheck::SilentFalse);
        }
        if !shell_still_live {
            return Err(GateCheck::AccessDenied);
        }
        // Strict lock order: window::table() -> Window::data() -> IAM_STATE.
        let Some(iam) = super::iam284::iam_access(caller_tid) else {
            return Err(GateCheck::AccessDenied);
        };
        if !iam.has_callout() {
            return Err(GateCheck::AccessDenied);
        }
        if w.tid != target_tid {
            return Err(GateCheck::InvalidHandle);
        }
        Ok(iam.callout_generation())
    })
    .unwrap_or(Err(GateCheck::InvalidHandle));
    let callout_generation = match recheck {
        Ok(sc) => sc,
        Err(GateCheck::InvalidHandle) => {
            set_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        Err(GateCheck::SilentFalse) => return FALSE,
        Err(GateCheck::AccessDenied) => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
        Err(GateCheck::InvalidParam) => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Err(GateCheck::Ok { .. }) => unreachable!(),
    };

    let grant = QueuedGrant {
        caller_tid,
        shell_weak: Arc::downgrade(&shell_arc),
        callout_generation,
    };
    let target_weak = Arc::downgrade(&target_arc);
    q.call(move || unsafe {
        apply_end_window_arrangement(&target_weak, &grant, arr_rc, rest_rc, flags);
    });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::iam284::{
        NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserEnableShellWindowManagementBehavior,
        NtUserRegisterWindowArrangementCallout,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
    };
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, misc as u32_misc, register_typed_host_wndproc, LPARAM, LRESULT,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use super::super::tests::pump_until;

    const GW_HWNDNEXT: u32 = 2;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    unsafe fn is_above(upper: HWND, lower: HWND) -> bool {
        let mut cur = window::GetWindow(upper, GW_HWNDNEXT);
        let mut steps = 0usize;
        while !cur.is_null() && steps < 256 {
            if cur == lower {
                return true;
            }
            cur = window::GetWindow(cur, GW_HWNDNEXT);
            steps += 1;
        }
        false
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

    static VETO_MODE: AtomicU32 = AtomicU32::new(0);
    static VETO_TARGET: AtomicUsize = AtomicUsize::new(0);
    static VETO_HITS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn veto_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if VETO_MODE.load(Ordering::Acquire) == 1
            && hwnd as usize == VETO_TARGET.load(Ordering::Acquire)
            && msg == wm::WINDOWPOSCHANGING
        {
            let wp = lparam as *mut window::WINDOWPOS;
            if !wp.is_null() {
                (*wp).flags |= window::SWP_NOMOVE | window::SWP_NOSIZE;
                VETO_HITS.fetch_add(1, Ordering::AcqRel);
                return 0;
            }
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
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

    unsafe fn get_rect(hwnd: HWND) -> RECT {
        let mut r = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut r), TRUE);
        r
    }

    unsafe fn get_normal_screen_rect(hwnd: HWND, work: RECT) -> RECT {
        let mut wp = window::WINDOWPLACEMENT {
            length: std::mem::size_of::<window::WINDOWPLACEMENT>() as u32,
            flags: 0,
            show_cmd: 0,
            min_pos: crate::user32::POINT::default(),
            max_pos: crate::user32::POINT::default(),
            normal: RECT::default(),
        };
        assert_eq!(window::GetWindowPlacement(hwnd, &mut wp), TRUE);
        RECT::new(
            wp.normal.left + work.left,
            wp.normal.top + work.top,
            wp.normal.right + work.left,
            wp.normal.bottom + work.top,
        )
    }

    #[test]
    fn arrangement_and_show_state_gates_validation_and_consumers() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("arrange294_unit_cls");
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4); // PerMonitorV2

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            let callout = create_win(
                &cls,
                0,
                0,
                0,
                0,
                0,
                0,
                window::HWND_MESSAGE as HWND,
            );
            let owner_win = create_win(
                &cls,
                0,
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                40,
                40,
                240,
                180,
                null_mut(),
            );
            let anchor = create_win(
                &cls,
                0,
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                60,
                60,
                220,
                160,
                null_mut(),
            );
            assert!(!shell.is_null() && !callout.is_null() && !owner_win.is_null() && !anchor.is_null());

            // Spawn worker owning the target windows and pumping Sent::Call closures on demand.
            let cls_w = cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel::<(usize, usize, usize, usize)>();
            let (tx_cmd, rx_cmd) = mpsc::channel::<u32>();
            let (tx_ack, rx_ack) = mpsc::channel::<u32>();
            let worker = std::thread::spawn(move || {
                let _ = message::current_queue();
                let w_target = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    50,
                    50,
                    300,
                    220,
                    null_mut(),
                );
                let w_child = create_win(
                    &cls_w,
                    0,
                    ws::CHILD | ws::VISIBLE,
                    10,
                    10,
                    80,
                    40,
                    w_target,
                );
                let w_fixed = create_win(
                    &cls_w,
                    0,
                    ws::POPUP | ws::VISIBLE,
                    80,
                    80,
                    200,
                    150,
                    null_mut(),
                );
                let w_msg = create_win(&cls_w, 0, 0, 0, 0, 0, 0, window::HWND_MESSAGE as HWND);
                assert!(
                    !w_target.is_null()
                        && !w_child.is_null()
                        && !w_fixed.is_null()
                        && !w_msg.is_null()
                );
                tx_ready
                    .send((
                        w_target as usize,
                        w_child as usize,
                        w_fixed as usize,
                        w_msg as usize,
                    ))
                    .unwrap();

                let q = message::current_queue();
                let mut last_sent_err = 0u32;
                loop {
                    set_error(0);
                    if message::process_sent(&q) {
                        let e = teb::last_error();
                        if e != 0 {
                            last_sent_err = e;
                        }
                    }
                    match rx_cmd.try_recv() {
                        Ok(0) | Err(mpsc::TryRecvError::Disconnected) => break,
                        Ok(_) => {
                            set_error(0);
                            if message::process_sent(&q) {
                                let e = teb::last_error();
                                if e != 0 {
                                    last_sent_err = e;
                                }
                            }
                            tx_ack.send(last_sent_err).unwrap();
                            last_sent_err = 0;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                }
                assert_eq!(window::DestroyWindow(w_msg), TRUE);
                assert_eq!(window::DestroyWindow(w_fixed), TRUE);
                assert_eq!(window::DestroyWindow(w_child), TRUE);
                assert_eq!(window::DestroyWindow(w_target), TRUE);
            });

            let (target_raw, child_raw, fixed_raw, msg_raw) =
                pump_until(|| rx_ready.try_recv().ok());
            let target = target_raw as HWND;
            let child = child_raw as HWND;
            let fixed = fixed_raw as HWND;
            let msg_win = msg_raw as HWND;

            let main_q = message::current_queue();
            let pump = || -> u32 {
                tx_cmd.send(1).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    message::process_sent(&main_q);
                    match rx_ack.try_recv() {
                        Ok(err_code) => {
                            message::process_sent(&main_q);
                            return err_code;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "worker pump timed out"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            panic!("worker thread exited unexpectedly");
                        }
                    }
                }
            };

            let work = monitor::work_area_for_window(target_raw);
            let mid_x = work.left + (work.right - work.left) / 2;
            let left_half = RECT::new(work.left, work.top, mid_x, work.bottom);
            let right_half = RECT::new(mid_x, work.top, work.right, work.bottom);
            let restore_a = RECT::new(
                work.left + 30,
                work.top + 30,
                (work.left + 290).min(work.right - 10),
                (work.top + 210).min(work.bottom - 10),
            );
            let restore_b = RECT::new(
                work.left + 60,
                work.top + 45,
                (work.left + 320).min(work.right - 10),
                (work.top + 235).min(work.bottom - 10),
            );

            // 1. Invalid handles fail ERROR_INVALID_WINDOW_HANDLE before IAM/callout.
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(null_mut(), 2, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(null_mut(), &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Desktop and message-only return FALSE preserving LastError.
            set_error(0x2940_0001);
            assert_eq!(NtUserSetWindowShowState(window::GetDesktopWindow(), 2, 0, null()), FALSE);
            assert_eq!(teb::last_error(), 0x2940_0001);

            set_error(0x2940_0002);
            assert_eq!(NtUserSetWindowArrangement(msg_win, &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), 0x2940_0002);

            // 2. Pre-shell / pre-IAM / pre-callout -> ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);

            // IAM enabled without callout window -> still ERROR_ACCESS_DENIED.
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

            // 3. Same-thread, child-window, flags, range, pointer, and work-area validation.
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(owner_win, 3, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetWindowShowState(child, 3, 0, &restore_a), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(window::IsZoomed(child), FALSE);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(owner_win, &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 1, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 6, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, &left_half, null(), 8), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            for unsupported in [2u32, 3, 6, 7] {
                set_error(0);
                assert_eq!(
                    NtUserSetWindowArrangement(target, &left_half, null(), unsupported),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, null(), null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, &left_half, null(), SWA_TOGGLE_VERTICAL), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let out_of_bounds = RECT::new(work.left - 50, work.top, work.left + 100, work.top + 100);
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, &out_of_bounds), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let overflow_rc = RECT::new(i32::MIN, 0, 1, 100);
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, &overflow_rc), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserSetWindowShowState(target, 3, 0, 0x1234usize as *const RECT),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let noacc = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
            assert!(!noacc.is_null());
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, noacc.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, noacc.cast(), null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            // 4. Arrange target left-half (NOACTIVATE) with unaligned guest RECT pointers.
            input::SetActiveWindow(anchor);
            assert_eq!(input::GetActiveWindow(), anchor);

            let mut unaligned_arr = [0u8; 20];
            unaligned_arr[1..5].copy_from_slice(&left_half.left.to_le_bytes());
            unaligned_arr[5..9].copy_from_slice(&left_half.top.to_le_bytes());
            unaligned_arr[9..13].copy_from_slice(&left_half.right.to_le_bytes());
            unaligned_arr[13..17].copy_from_slice(&left_half.bottom.to_le_bytes());
            let mut unaligned_rest = [0u8; 20];
            unaligned_rest[1..5].copy_from_slice(&restore_a.left.to_le_bytes());
            unaligned_rest[5..9].copy_from_slice(&restore_a.top.to_le_bytes());
            unaligned_rest[9..13].copy_from_slice(&restore_a.right.to_le_bytes());
            unaligned_rest[13..17].copy_from_slice(&restore_a.bottom.to_le_bytes());

            set_error(0x2940_0003);
            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    unaligned_arr.as_ptr().add(1).cast::<RECT>(),
                    unaligned_rest.as_ptr().add(1).cast::<RECT>(),
                    SWA_NOACTIVATE
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2940_0003);
            let _ = pump();

            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), left_half);
            assert_eq!(get_normal_screen_rect(target, work), restore_a);
            assert_eq!(input::GetActiveWindow(), anchor);

            // Overflowing arranged_rect or restore_rect is rejected safely without panicking.
            assert_eq!(NtUserSetWindowArrangement(target, &overflow_rc, null(), SWA_NOACTIVATE), TRUE);
            let _ = pump();
            assert_eq!(get_rect(target), left_half);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            assert_eq!(NtUserSetWindowArrangement(target, &right_half, &overflow_rc, SWA_NOACTIVATE), TRUE);
            let _ = pump();
            assert_eq!(get_rect(target), left_half);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            // Floating interior rect & full work area (0xd903) are rejected by xxxEndSetWindowArrangement.
            let floating = RECT::new(work.left + 40, work.top + 40, work.left + 200, work.top + 180);
            assert_eq!(NtUserSetWindowArrangement(target, &floating, null(), SWA_NOACTIVATE), TRUE);
            let _ = pump();
            assert_eq!(get_rect(target), left_half);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            assert_eq!(NtUserSetWindowArrangement(target, &work, null(), SWA_NOACTIVATE), TRUE);
            let _ = pump();
            assert_eq!(get_rect(target), left_half);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            // Non-WS_THICKFRAME window is rejected by ArrangeActionCompatibleWithStyle.
            assert_eq!(NtUserSetWindowArrangement(fixed, &left_half, null(), SWA_NOACTIVATE), TRUE);
            let _ = pump();
            assert_eq!(window::IsWindowArranged(fixed), FALSE);

            // 5. Arrange right-half WITH activation (flags == 0).
            assert_eq!(NtUserSetWindowArrangement(target, &right_half, null(), 0), TRUE);
            let _ = pump();
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), right_half);
            assert_eq!(input::GetForegroundWindow(), target);

            // 6. NtUserSetWindowShowState restore from arranged state (show_state = 2, NOACTIVATE).
            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);
            assert_eq!(NtUserSetWindowShowState(target, 2, 0, &restore_b), TRUE);
            let _ = pump();
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(window::IsIconic(target), FALSE);
            assert_eq!(get_rect(target), restore_b);
            assert_eq!(input::GetForegroundWindow(), anchor);

            // Normal window restore short-circuits TRUE without overwriting normal rect.
            assert_eq!(NtUserSetWindowShowState(target, 2, 0, &restore_a), TRUE);
            let _ = pump();
            assert_eq!(get_rect(target), restore_b);
            assert_eq!(get_normal_screen_rect(target, work), restore_b);

            // 7. Maximize NOACTIVATE | NOZORDER (show_state = 5) with explicit restore_rect.
            window::SetWindowPos(
                anchor,
                window::HWND_TOP as HWND,
                0,
                0,
                0,
                0,
                window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
            );
            assert!(is_above(anchor, target));
            assert_eq!(NtUserSetWindowShowState(target, 5, 0, &restore_a), TRUE);
            let _ = pump();
            assert_eq!(window::IsZoomed(target), TRUE);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_normal_screen_rect(target, work), restore_a);
            assert_eq!(input::GetForegroundWindow(), anchor);
            // NOZORDER kept anchor above target.
            assert!(is_above(anchor, target));

            // Already maximized with show_state = 3 still updates checkpoint rcNormal.
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, &restore_b), TRUE);
            let _ = pump();
            assert_eq!(window::IsZoomed(target), TRUE);
            assert_eq!(get_normal_screen_rect(target, work), restore_b);

            // 8. Minimize target (cross-thread ShowWindow executes when worker pumps),
            //    verify retail show_state 1 target-side ERROR_INVALID_SHOWWIN_COMMAND +
            //    checkpoint update, then restore with show_state = 4 (NOACTIVATE | NOZORDER).
            assert_eq!(window::ShowWindow(target, window::SW_MINIMIZE), TRUE);
            let _ = pump();
            assert_eq!(window::IsIconic(target), TRUE);
            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);

            assert_eq!(NtUserSetWindowShowState(target, 1, 0, &restore_b), TRUE);
            let target_err = pump();
            assert_eq!(target_err, ERROR_INVALID_SHOWWIN_COMMAND);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(window::IsIconic(target), TRUE);
            assert_eq!(get_normal_screen_rect(target, work), restore_b);

            assert_eq!(NtUserSetWindowShowState(target, 4, 0, &restore_a), TRUE);
            let _ = pump();
            assert_eq!(window::IsIconic(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(get_rect(target), restore_a);
            assert_eq!(input::GetForegroundWindow(), anchor);

            // 9. Vertical semi-maximize toggle (SWA_NOACTIVATE vs activating) and restore.
            let pre_vert = get_rect(target);
            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);
            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    null(),
                    null(),
                    SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE
                ),
                TRUE
            );
            let _ = pump();
            let vert_rc = get_rect(target);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(vert_rc.left, pre_vert.left);
            assert_eq!(vert_rc.right, pre_vert.right);
            assert_eq!(vert_rc.top, work.top);
            assert_eq!(vert_rc.bottom, work.bottom);
            assert_eq!(input::GetForegroundWindow(), anchor);

            // Second toggle with activation restores back to pre_vert and clears arranged state.
            assert_eq!(
                NtUserSetWindowArrangement(target, null(), null(), SWA_TOGGLE_VERTICAL),
                TRUE
            );
            let _ = pump();
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_rect(target), pre_vert);
            assert_eq!(input::GetForegroundWindow(), target);

            // 10. Unregistering callout denies both syscalls with ERROR_ACCESS_DENIED.
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            set_error(0);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            set_error(0);
            assert_eq!(NtUserSetWindowArrangement(target, &left_half, null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            tx_cmd.send(0).unwrap();
            pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(anchor), TRUE);
            assert_eq!(window::DestroyWindow(owner_win), TRUE);
            assert_eq!(window::DestroyWindow(callout), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stale_iam_grant_and_queued_state_revalidation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("arrange294_reval_cls");
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            let callout = create_win(&cls, 0, 0, 0, 0, 0, 0, window::HWND_MESSAGE as HWND);
            assert!(!shell.is_null() && !callout.is_null());

            let cls_w = cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel::<usize>();
            // Commands: 0 = quit, 1 = pump sent, 2 = hide target then pump, 3 = show target then pump,
            //           4 = maximize target then pump.
            let (tx_cmd, rx_cmd) = mpsc::channel::<u32>();
            let (tx_ack, rx_ack) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let q = message::current_queue();
                let w_target = create_win(
                    &cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    50,
                    50,
                    300,
                    220,
                    null_mut(),
                );
                assert!(!w_target.is_null());
                tx_ready.send(w_target as usize).unwrap();

                while let Ok(cmd) = rx_cmd.recv() {
                    match cmd {
                        0 => break,
                        1 => {
                            message::process_sent(&q);
                            tx_ack.send(()).unwrap();
                        }
                        2 => {
                            window::ShowWindow(w_target, window::SW_HIDE);
                            message::process_sent(&q);
                            tx_ack.send(()).unwrap();
                        }
                        3 => {
                            window::ShowWindow(w_target, window::SW_SHOW);
                            message::process_sent(&q);
                            tx_ack.send(()).unwrap();
                        }
                        4 => {
                            window::ShowWindow(w_target, window::SW_MAXIMIZE);
                            message::process_sent(&q);
                            tx_ack.send(()).unwrap();
                        }
                        _ => {}
                    }
                }
                assert_eq!(window::DestroyWindow(w_target), TRUE);
            });

            let target_raw = pump_until(|| rx_ready.try_recv().ok());
            let target = target_raw as HWND;
            let main_q = message::current_queue();
            let run_cmd = |cmd: u32| {
                tx_cmd.send(cmd).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    message::process_sent(&main_q);
                    match rx_ack.try_recv() {
                        Ok(()) => {
                            message::process_sent(&main_q);
                            return;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            assert!(std::time::Instant::now() < deadline, "worker timed out");
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            panic!("worker exited unexpectedly");
                        }
                    }
                }
            };

            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

            let work = monitor::work_area_for_window(target_raw);
            let mid_x = work.left + (work.right - work.left) / 2;
            let left_half = RECT::new(work.left, work.top, mid_x, work.bottom);
            let restore_b = RECT::new(
                work.left + 60,
                work.top + 45,
                (work.left + 320).min(work.right - 10),
                (work.top + 235).min(work.bottom - 10),
            );
            let initial_rect = get_rect(target);

            // 1. Revoking caller IAM grant while work is queued aborts both queued callbacks.
            assert_eq!(
                NtUserSetWindowArrangement(target, &left_half, null(), SWA_NOACTIVATE),
                TRUE
            );
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, FALSE), TRUE);
            run_cmd(1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(get_rect(target), initial_rect);

            // Re-enable IAM grant; verify unregistering callout while queued also aborts.
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            run_cmd(1);
            assert_eq!(window::IsZoomed(target), FALSE);

            // Re-register callout for stale-grant and queued app-state revalidation checks.
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

            // Reusing an HWND cannot revive work, even without SWMB_SIZING.
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
            run_cmd(1);
            assert_eq!(window::IsZoomed(target), FALSE);

            // 1b. Re-registering the same callout HWND under SWMB_SIZING expires queued callbacks.
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);
            assert_eq!(
                NtUserSetWindowArrangement(target, &left_half, null(), SWA_NOACTIVATE),
                TRUE
            );
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);
            run_cmd(1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(get_rect(target), initial_rect);
            assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0), TRUE);

            // 1c. Replacing the desktop shell window expires queued callbacks even after re-granting.
            assert_eq!(
                NtUserSetWindowArrangement(target, &left_half, null(), SWA_NOACTIVATE),
                TRUE
            );
            assert_eq!(NtUserSetWindowShowState(target, 3, 0, null()), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            let shell2 = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            assert!(!shell2.is_null());
            assert_eq!(window::SetShellWindowEx(shell2, shell2), TRUE);
            let mut key2 = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key2), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key2, TRUE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
            run_cmd(1);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(get_rect(target), initial_rect);

            // 2. Hiding target before queued arrangement runs causes target-side rejection.
            assert_eq!(
                NtUserSetWindowArrangement(target, &left_half, null(), SWA_NOACTIVATE),
                TRUE
            );
            run_cmd(2);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            run_cmd(3);

            // 3. Vertically arranged window that is later maximized must not be corrupted by
            //    a queued SWA_TOGGLE_VERTICAL, and SetWindowShowState restore un-maximizes it.
            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    null(),
                    null(),
                    SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE
                ),
                TRUE
            );
            run_cmd(1);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    null(),
                    null(),
                    SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE
                ),
                TRUE
            );
            run_cmd(4);
            assert_eq!(window::IsZoomed(target), TRUE);

            assert_eq!(NtUserSetWindowShowState(target, 2, 0, &restore_b), TRUE);
            run_cmd(1);
            assert_eq!(window::IsZoomed(target), FALSE);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_rect(target), restore_b);

            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            tx_cmd.send(0).unwrap();
            pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(callout), TRUE);
            assert_eq!(window::DestroyWindow(shell2), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn veto_preserves_arranged_normal_and_skips_activation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("arrange294_veto_cls");
            let veto_proc = register_typed_host_wndproc(veto_wndproc);
            let veto_cls = register_class_proc("arrange294_veto_cb_cls", veto_proc);
            let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(-4);

            let shell = create_win(&cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
            let callout = create_win(&cls, 0, 0, 0, 0, 0, 0, window::HWND_MESSAGE as HWND);
            let anchor = create_win(
                &cls,
                0,
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                60,
                60,
                220,
                160,
                null_mut(),
            );
            assert!(!shell.is_null() && !callout.is_null() && !anchor.is_null());

            let veto_cls_w = veto_cls.clone();
            let (tx_ready, rx_ready) = mpsc::channel::<usize>();
            let (tx_cmd, rx_cmd) = mpsc::channel::<u32>();
            let (tx_ack, rx_ack) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let q = message::current_queue();
                let w_target = create_win(
                    &veto_cls_w,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    50,
                    50,
                    300,
                    220,
                    null_mut(),
                );
                assert!(!w_target.is_null());
                tx_ready.send(w_target as usize).unwrap();
                while let Ok(cmd) = rx_cmd.recv() {
                    if cmd == 0 {
                        break;
                    }
                    message::process_sent(&q);
                    tx_ack.send(()).unwrap();
                }
                assert_eq!(window::DestroyWindow(w_target), TRUE);
            });

            let target_raw = pump_until(|| rx_ready.try_recv().ok());
            let target = target_raw as HWND;
            let main_q = message::current_queue();
            let pump = || {
                tx_cmd.send(1).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    message::process_sent(&main_q);
                    match rx_ack.try_recv() {
                        Ok(()) => {
                            message::process_sent(&main_q);
                            return;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            assert!(std::time::Instant::now() < deadline, "worker timed out");
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            panic!("worker exited unexpectedly");
                        }
                    }
                }
            };

            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut key), TRUE);
            assert_eq!(NtUserEnableIAMAccess(&key, TRUE), TRUE);
            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

            let work = monitor::work_area_for_window(target_raw);
            let mid_x = work.left + (work.right - work.left) / 2;
            let left_half = RECT::new(work.left, work.top, mid_x, work.bottom);
            let right_half = RECT::new(mid_x, work.top, work.right, work.bottom);
            let restore_a = RECT::new(
                work.left + 30,
                work.top + 30,
                (work.left + 290).min(work.right - 10),
                (work.top + 210).min(work.bottom - 10),
            );
            let restore_b = RECT::new(
                work.left + 60,
                work.top + 45,
                (work.left + 320).min(work.right - 10),
                (work.top + 235).min(work.bottom - 10),
            );

            VETO_MODE.store(0, Ordering::Release);
            VETO_TARGET.store(target_raw, Ordering::Release);

            // 1. Vetoing snap re-arrangement preserves prior arranged/normal state and skips activation.
            assert_eq!(
                NtUserSetWindowArrangement(target, &left_half, &restore_a, SWA_NOACTIVATE),
                TRUE
            );
            pump();
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), left_half);
            assert_eq!(get_normal_screen_rect(target, work), restore_a);

            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);
            VETO_HITS.store(0, Ordering::Release);
            VETO_MODE.store(1, Ordering::Release);
            assert_eq!(
                NtUserSetWindowArrangement(target, &right_half, &restore_b, 0),
                TRUE
            );
            pump();
            VETO_MODE.store(0, Ordering::Release);
            assert!(VETO_HITS.load(Ordering::Acquire) > 0);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), left_half);
            assert_eq!(get_normal_screen_rect(target, work), restore_a);
            assert_eq!(input::GetForegroundWindow(), anchor);

            // 2. Vetoing SetWindowShowState restore from arranged preserves arranged state.
            VETO_HITS.store(0, Ordering::Release);
            VETO_MODE.store(1, Ordering::Release);
            assert_eq!(NtUserSetWindowShowState(target, 2, 0, null()), TRUE);
            pump();
            VETO_MODE.store(0, Ordering::Release);
            assert!(VETO_HITS.load(Ordering::Acquire) > 0);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), left_half);

            // 3. Vetoing vertical unarrange preserves arranged state and skips activation.
            assert_eq!(NtUserSetWindowShowState(target, 2, 0, &restore_a), TRUE);
            pump();
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_rect(target), restore_a);

            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    null(),
                    null(),
                    SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE
                ),
                TRUE
            );
            pump();
            let vert_rc = get_rect(target);
            assert_eq!(window::IsWindowArranged(target), TRUE);

            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);
            VETO_HITS.store(0, Ordering::Release);
            VETO_MODE.store(1, Ordering::Release);
            assert_eq!(
                NtUserSetWindowArrangement(target, null(), null(), SWA_TOGGLE_VERTICAL),
                TRUE
            );
            pump();
            VETO_MODE.store(0, Ordering::Release);
            assert!(VETO_HITS.load(Ordering::Acquire) > 0);
            assert_eq!(window::IsWindowArranged(target), TRUE);
            assert_eq!(get_rect(target), vert_rc);
            assert_eq!(input::GetForegroundWindow(), anchor);

            // 4. Vetoing vertical arrange on a normal window preserves normal state and skips activation.
            assert_eq!(
                NtUserSetWindowArrangement(
                    target,
                    null(),
                    null(),
                    SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE
                ),
                TRUE
            );
            pump();
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_rect(target), restore_a);

            input::SetActiveWindow(anchor);
            assert_eq!(input::GetForegroundWindow(), anchor);
            VETO_HITS.store(0, Ordering::Release);
            VETO_MODE.store(1, Ordering::Release);
            assert_eq!(
                NtUserSetWindowArrangement(target, null(), null(), SWA_TOGGLE_VERTICAL),
                TRUE
            );
            pump();
            VETO_MODE.store(0, Ordering::Release);
            assert!(VETO_HITS.load(Ordering::Acquire) > 0);
            assert_eq!(window::IsWindowArranged(target), FALSE);
            assert_eq!(get_rect(target), restore_a);
            assert_eq!(get_normal_screen_rect(target, work), restore_a);
            assert_eq!(input::GetForegroundWindow(), anchor);

            assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
            tx_cmd.send(0).unwrap();
            pump_until(|| worker.is_finished().then_some(()));
            worker.join().unwrap();

            assert_eq!(window::DestroyWindow(anchor), TRUE);
            assert_eq!(window::DestroyWindow(callout), TRUE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
            assert_eq!(class::UnregisterClassW(veto_cls.as_ptr(), null_mut()), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }
}
