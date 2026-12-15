//! Guest-local Win64 `win32u.dll` asynchronous window tracking info and custom
//! dock-target registration syscalls (`win32u::async298`), with matching USER32
//! exports (`#2581` `-noname` `GetWindowTrackInfoAsync`, and named export
//! `RegisterForCustomDockTargets` `#2667`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls, wired to 2 USER32 exports)
//! - `win32u!NtUserGetWindowTrackInfoAsync(hwnd: HWND) -> BOOL`
//!   (also `user32!#2581` `-noname` `GetWindowTrackInfoAsync`):
//!   Validates `hwnd` first (`ERROR_INVALID_WINDOW_HANDLE = 1400`), enforces
//!   live `IAMThreadAccessGranted` (`ERROR_ACCESS_DENIED = 5`), rejects
//!   same-thread windows (`ERROR_ACCESS_DENIED = 5`), hung target threads
//!   (`ERROR_ACCESS_DENIED = 5`), and windows not subject to desktop SWM
//!   behavior `0x40` (`WindowSubjectToBehavior(pwnd, 0x40, 1, 1)` ->
//!   `BehaviorEnabled(0x40)` + `IsTrayWindow(pwnd, 2)`,
//!   `ERROR_ACCESS_DENIED = 5`), then queues asynchronous target-thread
//!   `xxxEndGetWidnowTrackInfoAsync` (`QEVENT 9`, `0x342`, `wParam = 1`).
//!   On the target thread, revalidates target/callout `Weak` identities, live
//!   IAM grant, same callout generation, and PM-aware context before and after
//!   `WM_GETMINMAXINFO (0x0024)`, validates `ptMinTrackSize`, scales
//!   `ptMinTrackSize`/`ptMaxTrackSize` from window DPI to monitor DPI with
//!   overflow rejection (`TransformWindowTrackInfo`, direction `0`), and
//!   asynchronously delivers `WM_SHELLWINDOWMANAGEMENTNOTIFY (0x0342)` (`0x50`
//!   bytes, `notification_type = 1`) to the same live desktop arrangement
//!   callout window (`rpdesk->spwndSwmCallout`) if its thread is not hung.
//! - `win32u!NtUserRegisterForCustomDockTargets(hwnd: HWND) -> BOOL`
//!   (also `user32!RegisterForCustomDockTargets` `#2667`):
//!   Enforces `IAMThreadAccessGranted` first (`ERROR_ACCESS_DENIED = 5`), then
//!   `ValidateHwnd` (`ERROR_INVALID_PARAMETER = 87`), requires a live foreground
//!   window whose owning thread is in an active mouse caption move drag
//!   (`cmd == 9`, `fMoveWithArrangement` bit `0x200`, `(flags & 0x8008) == 0x8000`),
//!   and enforces `SHData_SetCustomDockTargetWindow` (`ERROR_INVALID_STATE = 5023`):
//!   `IsMessageOnlyWindow(hwnd)`, owned by the calling thread, Per-Monitor DPI
//!   aware (`GetAwarenessFromDpiAwarenessContext == 2`), different thread from
//!   the dragged window, and no other live custom dock target window already
//!   registered on the live `Drag` (same-window re-registration or
//!   re-registration after prior target destruction/invalidation succeeds).
//!   During move motion, revalidates IAM grant, callout generation, `Weak`
//!   identities, and PM-aware context, invokes
//!   `CallShell::xxxArrangementInfoHandler` (`WM_SHELLWINDOWMANAGEMENTCALLOUT`,
//!   `0x0341`, `0x68` bytes, `message_type = 0`, 2000ms recipient-stack
//!   callout), honors `out_has_hit_region`/`out_hit_rect` re-query suppression,
//!   sends `NotifyShell::ResetArrangement` (`WM_SHELLWINDOWMANAGEMENTNOTIFY`,
//!   `0x0342`, `notification_type = 3`) on transition to a monitor snap edge,
//!   validates and clamps shell-provided `out_rect` against the monitor work
//!   area and drag min/max bounds rejecting overflows, and revalidates before
//!   applying the resulting custom dock target rect on drop.
//!
//! # Primary factual ABI, consumer & non-reuse evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA1`), corroborated in Windows 10
//!   `10.0.19041.329` (`EEB95C9DABEA359AD2AAC0227B24AF701`) and Windows 11
//!   `10.0.22000.194` (`0E4E8B01F7167A60959DC0F32707024D1`):
//!   - `NtUserGetWindowTrackInfoAsync` (`26100` `0x2a1470..0x2a158c`, `22000`
//!     `0x101e80`, `19041` `_GetWindowTrackInfoAsync` `0x69d30`):
//!     `ValidateHwnd` (`1400`) -> `IAMThreadAccessGranted` (`5`) ->
//!     `pwnd->pti != gptiCurrent` (`5`) -> `!(pti->TIF & 0x20)` & `!IsThreadHung`
//!     (`5`) -> `WindowSubjectToBehavior(pwnd, 0x40, 1, 1)` (`0x8452c`:
//!     `BehaviorEnabled(0x40)` + `IsTrayWindow(pwnd, 2)` at `0x85074`) ->
//!     `PostEventMessageEx(pti, pq, 9, pwnd, 0x342, 1, 0, NULL)`.
//!   - `xxxProcessEventMessage` (`0xd0d43`) -> `xxxEndGetWidnowTrackInfoAsync`
//!     (`26100` `0x2d2b9c`, `22000` `0x1003bc`, `19041` `0x110f10`) ->
//!     `xxxInitSendValidateMinMaxInfoEx` (`0x1d7ec`, sends `WM_GETMINMAXINFO`) ->
//!     `NotifyShell::TrackedWindowTrackingInfo` (`26100` `0x2c55c8`, `22000`
//!     `0x100420`, `19041` `0x110f74`: identical `0x50`-byte payload,
//!     `+0x00=hwnd`, `+0x08=1`, `+0x10=min_track`, `+0x18=max_track`,
//!     `+0x20=u16 monitor_dpi`) -> `TransformWindowTrackInfo(..., dir=0)`
//!     (`0x2c5690`) -> `SendNotifyMessageAlways(callout, 0x342, 0, &payload, 3)`
//!     (`0x188d80` -> `0x86028`).
//!   - `NtUserRegisterForCustomDockTargets` (`26100` `0x189980..0x189d26`):
//!     `IAMThreadAccessGranted` (`5`) -> `ValidateHwnd` (`0x57 = 87`) ->
//!     `gpqForeground->spwndActive->pti->pMoveSizeData` (`0x139f = 5023`) ->
//!     `MOVESIZEDATA::SHData_SetCustomDockTargetWindow` (`0x189d2c..0x18a28a`:
//!     `IsMessageOnlyWindow`, `pwnd->pti == gptiCurrent`, `(dpi & 0xf) == 2`,
//!     `pmsd->spwnd->pti != pwnd->pti`, `cmd == 9`, `flags & 0x200`,
//!     `(flags & 0x8008) == 0x8000`, duplicate check via
//!     `SHData_GetCustomDockTargetWindow` `0x18a4c0`; sets `+0x140 = hwnd`,
//!     `+0x149 = 1`).
//!   - Live consumer in `26100`: `xxxSizeOrMoveRect` (`0x2afb65`) ->
//!     `SHData_NeedsArrangementCallout` (`0x21bd7c`) ->
//!     `xxxUpdateArrangeDataForMove` (`0x18a294`) ->
//!     `xxxGetArrangeRectFromHitTarget` (`0x27d140`) ->
//!     `xxxGetArrangeRectFromShell` (`0x188380`) ->
//!     `CallShell::xxxArrangementInfoHandler` (`0x1888e8` -> `0x188a78`:
//!     `WM_SHELLWINDOWMANAGEMENTCALLOUT = 0x341`, `0x68` bytes, `2000ms`),
//!     `ArrangementStyleFromOverlap` (`0x25e950`: includes `0x5` and `0xa`),
//!     `TransformShellProvidedRectangle` (`0x26f60c`),
//!     `SHData_StoreShellArrangeInfo` (`0x1892e4`), and
//!     `NotifyShell::ResetArrangement` (`0x186d20`, `0x342` subtype `3`).
//! - Retail `user32.dll` + `user32.pdb` non-reuse verification:
//!   - `10.0.10240.18394` (`C8B24324E0A0473D81F3C7C9ABA2064D`):
//!     `#2581` (`0x27110`) `-noname` `GetWindowTrackInfoAsync` (`NtUserCallHwndLock(_, 0x71)`).
//!   - `10.0.26100.712` (`20E5AE406791F46E08CB670A76AD4B7B`) &
//!     `10.0.28000.1516` (`A5B0C75DF61B7F59C22DF9AE5F2D1C85`):
//!     `#2581` (`0x63f40` / `0x63fb0`) `-noname` `jmp [win32u!NtUserGetWindowTrackInfoAsync]`;
//!     `#2667` (`0x74160` / `0x75410`) named `RegisterForCustomDockTargets`
//!     `jmp [win32u!NtUserRegisterForCustomDockTargets]`.
//!   - Zero ordinal reuse across `10240`, `26100`, and `28000`.
//!
//! # Lock ordering
//! Strictly `window::table() -> IAM_STATE -> Window::data()`. None of these
//! locks is held across `message::*`, `user32::monitor::*`, `user32::input::*`,
//! `user32::misc::*`, or guest WndProc callbacks.

use crate::kernel32::process;
use crate::misc::gdi32::SIZE;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{
    e, input, message, misc as u32_misc, monitor, set_error, window, wm, ws, LPARAM, LRESULT,
    POINT, RECT,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// `ERROR_INVALID_STATE` (`0x139F`).
const ERROR_INVALID_STATE: u32 = 5023;
/// Desktop SWM sizing/tracking behavior flag (`0x40`).
const SWMB_SIZING: u32 = 0x40;
/// `WS_EX_APPWINDOW` (`0x0004_0000`).
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
/// `DPI_AWARENESS_PER_MONITOR_AWARE`.
const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;
/// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
const DPI_CTX_PER_MONITOR_V2: isize = -4;
/// `MONITOR_DEFAULTTONULL`.
const MONITOR_DEFAULTTONULL: u32 = 0;
/// `MONITOR_DEFAULTTONEAREST`.
const MONITOR_DEFAULTTONEAREST: u32 = 2;
/// Kernel-to-shell SWM arrangement callout window message (`0x0341`).
const WM_SHELLWINDOWMANAGEMENTCALLOUT: u32 = 0x0341;
/// Kernel-to-shell SWM async notification window message (`0x0342`).
const WM_SHELLWINDOWMANAGEMENTNOTIFY: u32 = 0x0342;
/// `CallShell::xxxArrangementInfoHandler` callout subtype (`+0x08 = 0`).
const SWM_CALLOUT_ARRANGEMENT_INFO: u32 = 0;
/// `NotifyShell::TrackedWindowTrackingInfo` notification subtype (`+0x08 = 1`).
const SWM_NOTIFY_WINDOW_TRACKING_INFO: u32 = 1;
/// `NotifyShell::ResetArrangement` notification subtype (`+0x08 = 3`).
const SWM_NOTIFY_RESET_ARRANGEMENT: u32 = 3;
/// Retail `xxxSendTransformableMessageTimeout` timeout (`0x7d0 = 2000ms`).
const CALLOUT_TIMEOUT_MS: u32 = 2000;
/// Retail hung-thread threshold (`5000ms`).
const HUNG_TIMEOUT_MS: u32 = 5000;

static NEXT_DOCK_REG_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_dock_reg_seq() -> u64 {
    NEXT_DOCK_REG_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Wire payload delivered in `lParam` of `WM_SHELLWINDOWMANAGEMENTNOTIFY` (`0x0342`),
/// matching `win32kfull!NotifyShell::TrackedWindowTrackingInfo` (`10.0.19041`
/// `0x110f74`, `10.0.22000` `0x100420`, `10.0.26100.863` `0x2c55c8`) and
/// `user32!__fnSHELLWINDOWMANAGEMENTNOTIFY` (`0x5bc80`, `0x50` bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ShellWindowManagementNotifyInfo {
    pub hwnd: usize,
    pub notification_type: u32,
    pub reserved_0c: u32,
    pub min_track: SIZE,
    pub max_track: SIZE,
    pub dpi: u16,
    pub reserved_22: [u8; 0x2e],
}
const _: () = assert!(std::mem::size_of::<ShellWindowManagementNotifyInfo>() == 0x50);

/// Wire payload delivered in `lParam` of `WM_SHELLWINDOWMANAGEMENTCALLOUT` (`0x0341`)
/// for `CallShell::xxxArrangementInfoHandler` (`10.0.26100.863` RVAs `0x1888e8`,
/// `0x188380`, `0x1892e4`; `user32!__fnSHELLWINDOWMANAGEMENTCALLOUT` `0x615c0`,
/// `0x68` bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ShellArrangementCalloutInfo {
    pub hwnd: usize,
    pub message_type: u32,
    pub reserved_0c: u32,
    pub pt: POINT,
    pub modifiers: u32,
    pub input_device_type: u32,
    pub out_result: u32,
    pub out_rect: RECT,
    pub out_has_hit_region: u32,
    pub out_hit_rect: RECT,
    pub out_shrink_width: u32,
    pub reserved_4c: u32,
    pub out_insert_after: usize,
    pub out_arrange_flags: u32,
    pub reserved_5c: [u8; 0x0c],
}
const _: () = assert!(std::mem::size_of::<ShellArrangementCalloutInfo>() == 0x68);

struct DpiContextGuard(isize);

impl DpiContextGuard {
    unsafe fn enter(ctx: isize) -> Option<Self> {
        let saved_err = teb::last_error();
        let prev = u32_misc::SetThreadDpiAwarenessContext(ctx);
        teb::set_last_error(saved_err);
        (prev != 0).then_some(Self(prev))
    }
}

impl Drop for DpiContextGuard {
    fn drop(&mut self) {
        unsafe {
            let saved_err = teb::last_error();
            let _ = u32_misc::SetThreadDpiAwarenessContext(self.0);
            teb::set_last_error(saved_err);
        }
    }
}

fn live_same_window(weak: &Weak<window::Window>) -> Option<Arc<window::Window>> {
    let orig = weak.upgrade()?;
    let cur = window::get(orig.hwnd)?;
    Arc::ptr_eq(&cur, &orig).then_some(cur)
}

unsafe fn live_pm_message_only_window(
    weak: &Weak<window::Window>,
    expected_tid: Option<u32>,
) -> Option<(Arc<window::Window>, isize)> {
    let cur = live_same_window(weak)?;
    let h = cur.hwnd;
    if h == 0
        || h == window::DESKTOP_HWND
        || !process::job_allows_session_handle(h)
        || expected_tid.is_some_and(|tid| cur.tid != tid)
    {
        return None;
    }
    {
        let d = cur.data();
        if d.destroying || !d.message_only {
            return None;
        }
    }
    let saved_err = teb::last_error();
    let dpi_ctx = u32_misc::GetWindowDpiAwarenessContext(h as HWND);
    let awareness = u32_misc::GetAwarenessFromDpiAwarenessContext(dpi_ctx);
    teb::set_last_error(saved_err);
    if awareness != DPI_AWARENESS_PER_MONITOR_AWARE {
        return None;
    }
    let cur2 = live_same_window(weak)?;
    if cur2.data().destroying {
        return None;
    }
    Some((cur2, dpi_ctx))
}

fn checked_mul_div_round(value: i32, numer: u32, denom: u32) -> Option<i32> {
    if denom == 0 {
        return None;
    }
    if numer == denom {
        return Some(value);
    }
    let prod = i128::from(value).checked_mul(i128::from(numer))?;
    let d = i128::from(denom);
    let half = d / 2;
    let rounded = if prod >= 0 {
        prod.checked_add(half)? / d
    } else {
        prod.checked_sub(half)? / d
    };
    i32::try_from(rounded).ok()
}

fn checked_scale_size(sz: SIZE, numer: u32, denom: u32) -> Option<SIZE> {
    if numer == 0 || denom == 0 {
        return None;
    }
    if numer == denom {
        return Some(sz);
    }
    Some(SIZE {
        cx: checked_mul_div_round(sz.cx, numer, denom)?,
        cy: checked_mul_div_round(sz.cy, numer, denom)?,
    })
}

fn checked_scale_rect(r: RECT, numer: u32, denom: u32) -> Option<RECT> {
    if numer == 0 || denom == 0 {
        return None;
    }
    if numer == denom {
        return Some(r);
    }
    Some(RECT {
        left: checked_mul_div_round(r.left, numer, denom)?,
        top: checked_mul_div_round(r.top, numer, denom)?,
        right: checked_mul_div_round(r.right, numer, denom)?,
        bottom: checked_mul_div_round(r.bottom, numer, denom)?,
    })
}

#[inline]
fn checked_rect_size(r: RECT) -> Option<(i32, i32)> {
    let w = r.right.checked_sub(r.left)?;
    let h = r.bottom.checked_sub(r.top)?;
    (w > 0 && h > 0).then_some((w, h))
}

#[inline]
fn rect_contained_in(inner: RECT, outer: RECT) -> bool {
    checked_rect_size(inner).is_some()
        && checked_rect_size(outer).is_some()
        && inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

#[inline]
fn pt_in_rect(r: RECT, p: POINT) -> bool {
    checked_rect_size(r).is_some()
        && p.x >= r.left
        && p.x < r.right
        && p.y >= r.top
        && p.y < r.bottom
}

/// Retail `win32kfull!IsTrayWindow(pwnd, TrayCheckOption=2)` (`10.0.26100.863`
/// RVA `0x85074`, `10.0.22000.194` RVA `0x54a00`, `10.0.19041.329` RVA `0xcf904`).
fn is_tray_window_track_eligible(w: &window::Window) -> bool {
    let d = w.data();
    if w.hwnd == window::DESKTOP_HWND
        || d.destroying
        || d.message_only
        || (d.style & ws::CHILD) != 0
        || (d.parent != 0 && d.parent != window::DESKTOP_HWND)
        || (d.style & ws::MAXIMIZEBOX) == 0
    {
        return false;
    }
    if (d.exstyle & WS_EX_APPWINDOW) != 0 {
        return true;
    }
    (d.exstyle & ws::EX_TOOLWINDOW) == 0 && (d.exstyle & ws::EX_NOACTIVATE) == 0 && d.owner == 0
}

fn pack_point_u64(pt: POINT) -> u64 {
    (pt.x as u32 as u64) | ((pt.y as u32 as u64) << 32)
}

unsafe fn monitor_rects_for_point(pt: POINT) -> Option<(RECT, RECT)> {
    let hmon = monitor::MonitorFromPoint(pack_point_u64(pt), MONITOR_DEFAULTTONEAREST);
    if hmon == 0 {
        return None;
    }
    let mut info = [0u8; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if monitor::GetMonitorInfoW(hmon, info.as_mut_ptr()) == FALSE {
        return None;
    }
    let mon = (info.as_ptr().add(4) as *const RECT).read_unaligned();
    let work = (info.as_ptr().add(20) as *const RECT).read_unaligned();
    checked_rect_size(mon)?;
    checked_rect_size(work)?;
    Some((mon, work))
}

unsafe fn monitor_work_area_for_rect(rect: RECT) -> Option<RECT> {
    checked_rect_size(rect)?;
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
    checked_rect_size(work)?;
    Some(work)
}

/// Retail `win32kfull!GetOverlapCoordinatesForArrangement` (`10.0.26100.863`
/// inlined in `xxxGetArrangeRectFromShell` `0x188663..0x1886c2`).
fn overlap_coordinates(work: RECT, rect: RECT) -> u32 {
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

/// Retail `win32kfull!ArrangementStyleFromOverlap` (`10.0.26100.863` RVA
/// `0x25e950`, accepting corner/half pairs plus center horizontal `0x5` and
/// center vertical `0xa`).
fn arrangement_style_from_overlap_26100(overlap: u32) -> u32 {
    let mut style = 0u32;
    if (overlap & 0x3) == 0x3 || (overlap & 0x9) == 0x9 {
        style |= 1;
    }
    if (overlap & 0x6) == 0x6 || (overlap & 0xc) == 0xc {
        style |= 2;
    }
    if style == 0 && (overlap == 0x5 || overlap == 0xa) {
        style = 3;
    }
    style
}

/// Retail `win32kfull!TransformShellProvidedRectangle` (`10.0.26100.863` RVA
/// `0x26f60c`): transforms from monitor DPI to window DPI and clamps to
/// `[min, max]` anchored on the overlapping work-area edge, rejecting any
/// arithmetic overflow.
unsafe fn transform_shell_provided_rect(
    hwnd: usize,
    mut rect: RECT,
    min: POINT,
    max: POINT,
    overlap: u32,
) -> Option<RECT> {
    checked_rect_size(rect)?;
    if min.x <= 0 || min.y <= 0 || max.x < min.x || max.y < min.y {
        return None;
    }
    let window_dpi = window::GetDpiForWindow(hwnd as HWND);
    let monitor_dpi = monitor::dpi_for_window(hwnd);
    if window_dpi != 0 && monitor_dpi != 0 && window_dpi != monitor_dpi {
        rect = checked_scale_rect(rect, window_dpi, monitor_dpi)?;
    }

    let (w, h) = checked_rect_size(rect)?;
    if (overlap & 0x1) != 0 {
        if w < min.x {
            rect.right = rect.left.checked_add(min.x)?;
        } else if w > max.x {
            rect.right = rect.left.checked_add(max.x)?;
        }
    } else if (overlap & 0x4) != 0 {
        if w < min.x {
            rect.left = rect.right.checked_sub(min.x)?;
        } else if w > max.x {
            rect.left = rect.right.checked_sub(max.x)?;
        }
    } else if w < min.x {
        rect.right = rect.left.checked_add(min.x)?;
    } else if w > max.x {
        rect.right = rect.left.checked_add(max.x)?;
    }

    if h < min.y {
        if (overlap & 0x2) != 0 {
            rect.bottom = rect.top.checked_add(min.y)?;
        } else {
            rect.top = rect.bottom.checked_sub(min.y)?;
        }
    } else if h > max.y {
        if (overlap & 0x2) != 0 {
            rect.bottom = rect.top.checked_add(max.y)?;
        } else {
            rect.top = rect.bottom.checked_sub(max.y)?;
        }
    }

    let (fw, fh) = checked_rect_size(rect)?;
    if fw < min.x || fw > max.x || fh < min.y || fh > max.y {
        return None;
    }
    Some(rect)
}

unsafe fn current_callout_modifiers() -> u32 {
    // Retail CallShell::xxxArrangementInfoHandler (0x188956..0x188991):
    // bit 0 = Shift (VK_SHIFT 0x10), bit 1 = Ctrl (VK_CONTROL 0x11),
    // bit 2 = Alt (VK_MENU 0x12).
    let mut mods = 0u32;
    if (input::GetAsyncKeyState(0x10) as u16 & 0x8000) != 0 {
        mods |= 1;
    }
    if (input::GetAsyncKeyState(0x11) as u16 & 0x8000) != 0 {
        mods |= 2;
    }
    if (input::GetAsyncKeyState(0x12) as u16 & 0x8000) != 0 {
        mods |= 4;
    }
    mods
}

enum NotifyGate {
    TrackInfo {
        target: Weak<window::Window>,
        caller_tid: u32,
        desktop_gen: u64,
        callout_hwnd: usize,
        callout_gen: u64,
    },
    CustomDockReset {
        drag: Weak<window::Window>,
        registrar_tid: u32,
        desktop_gen: u64,
        callout_gen: u64,
    },
}

/// Posts `WM_SHELLWINDOWMANAGEMENTNOTIFY` (`0x0342`) asynchronously to
/// `recipient` (`SendNotifyMessageAlways`), moving `payload` by value onto the
/// recipient thread's stack and revalidating IAM grant, callout generation,
/// `Weak` window identities, and PM-aware context on delivery.
unsafe fn post_swm_notify(
    recipient: Weak<window::Window>,
    payload: ShellWindowManagementNotifyInfo,
    gate: NotifyGate,
) {
    let expected_tid = match &gate {
        NotifyGate::CustomDockReset { registrar_tid, .. } => Some(*registrar_tid),
        NotifyGate::TrackInfo { .. } => None,
    };
    let Some((rec_arc, _)) = live_pm_message_only_window(&recipient, expected_tid) else {
        return;
    };
    if message::thread_is_hung(rec_arc.tid, HUNG_TIMEOUT_MS) {
        return;
    }
    let Some(q) = message::queue_of(rec_arc.tid) else {
        return;
    };
    q.call(move || unsafe {
        let (expected_hwnd, expected_rec_tid) = match &gate {
            NotifyGate::TrackInfo {
                target,
                caller_tid,
                desktop_gen,
                callout_hwnd,
                callout_gen,
            } => {
                if !super::iam284::same_track_callout_active(
                    *caller_tid,
                    *desktop_gen,
                    *callout_hwnd,
                    *callout_gen,
                    SWMB_SIZING,
                ) {
                    return;
                }
                if !live_same_window(target).is_some_and(|w| !w.data().destroying) {
                    return;
                }
                (Some(*callout_hwnd), teb::thread_id())
            }
            NotifyGate::CustomDockReset {
                drag,
                registrar_tid,
                desktop_gen,
                callout_gen,
            } => {
                if teb::thread_id() != *registrar_tid
                    || !super::iam284::custom_dock_grant_valid(
                        *registrar_tid,
                        *desktop_gen,
                        *callout_gen,
                    )
                {
                    return;
                }
                if !live_same_window(drag).is_some_and(|w| !w.data().destroying) {
                    return;
                }
                (None, *registrar_tid)
            }
        };

        let Some((rec_live, dpi_ctx)) =
            live_pm_message_only_window(&recipient, Some(expected_rec_tid))
        else {
            return;
        };
        if expected_hwnd.is_some_and(|h| rec_live.hwnd != h) {
            return;
        }
        let _dpi_guard = DpiContextGuard::enter(dpi_ctx);
        let local = payload;
        let _ = message::send_message(
            rec_live.hwnd,
            WM_SHELLWINDOWMANAGEMENTNOTIFY,
            0,
            std::ptr::addr_of!(local) as LPARAM,
        );
    });
}

/// Target-thread handler matching `win32kfull!xxxEndGetWidnowTrackInfoAsync`
/// (`10.0.26100.863` RVA `0x2d2b9c`, `10.0.22000.194` RVA `0x1003bc`,
/// `10.0.19041.329` RVA `0x110f10`).
unsafe fn run_end_get_window_track_info_async(
    target_weak: Weak<window::Window>,
    caller_tid: u32,
    desktop_gen: u64,
    callout_weak: Weak<window::Window>,
    callout_hwnd: usize,
    callout_gen: u64,
) {
    let Some(w) = live_same_window(&target_weak) else {
        return;
    };
    if w.tid != teb::thread_id()
        || !process::job_allows_session_handle(w.hwnd)
        || !is_tray_window_track_eligible(&w)
    {
        return;
    }
    if !super::iam284::same_track_callout_active(
        caller_tid,
        desktop_gen,
        callout_hwnd,
        callout_gen,
        SWMB_SIZING,
    ) || live_pm_message_only_window(&callout_weak, None)
        .map_or(true, |(cw, _)| cw.hwnd != callout_hwnd)
    {
        return;
    }

    let (style, exstyle) = {
        let d = w.data();
        if d.destroying {
            return;
        }
        (d.style, d.exstyle)
    };
    let hwnd = w.hwnd;
    let mut mmi = window::default_minmax(style, exstyle);
    let _ = message::send_message(
        hwnd,
        wm::GETMINMAXINFO,
        0,
        std::ptr::addr_of_mut!(mmi) as LPARAM,
    );

    // Post-callback revalidation: WM_GETMINMAXINFO may have destroyed hwnd,
    // mutated eligibility, revoked IAM, or changed the callout generation.
    let Some(w_after) = live_same_window(&target_weak) else {
        return;
    };
    if w_after.tid != teb::thread_id()
        || !process::job_allows_session_handle(w_after.hwnd)
        || !is_tray_window_track_eligible(&w_after)
    {
        return;
    }
    if !super::iam284::same_track_callout_active(
        caller_tid,
        desktop_gen,
        callout_hwnd,
        callout_gen,
        SWMB_SIZING,
    ) || live_pm_message_only_window(&callout_weak, None)
        .map_or(true, |(cw, _)| cw.hwnd != callout_hwnd)
    {
        return;
    }

    // Retail xxxInitSendValidateMinMaxInfoEx (0x1c001dad5..0x1c001daf7) clamps
    // ptMinTrackSize components to at least 2 while leaving ptMaxTrackSize intact.
    let mut min_track = SIZE {
        cx: mmi.min_track.x.max(2),
        cy: mmi.min_track.y.max(2),
    };
    let mut max_track = SIZE {
        cx: mmi.max_track.x,
        cy: mmi.max_track.y,
    };

    // Retail ShellWindowManagement::TransformWindowTrackInfo(..., dir=0)
    // (0x2c5690): scales from window DPI to monitor DPI, rejecting overflows.
    let window_dpi = window::GetDpiForWindow(hwnd as HWND);
    let monitor_dpi = monitor::dpi_for_window(hwnd);
    if window_dpi != 0 && monitor_dpi != 0 && window_dpi != monitor_dpi {
        let Some(scaled_max) = checked_scale_size(max_track, monitor_dpi, window_dpi) else {
            return;
        };
        let Some(scaled_min) = checked_scale_size(min_track, monitor_dpi, window_dpi) else {
            return;
        };
        max_track = scaled_max;
        min_track = scaled_min;
    }
    let raw_dpi = if monitor_dpi != 0 {
        monitor_dpi
    } else {
        window_dpi.max(96)
    };
    let Ok(notify_dpi) = u16::try_from(raw_dpi) else {
        return;
    };

    let payload = ShellWindowManagementNotifyInfo {
        hwnd,
        notification_type: SWM_NOTIFY_WINDOW_TRACKING_INFO,
        reserved_0c: 0,
        min_track,
        max_track,
        dpi: notify_dpi,
        reserved_22: [0u8; 0x2e],
    };
    post_swm_notify(
        callout_weak,
        payload,
        NotifyGate::TrackInfo {
            target: target_weak,
            caller_tid,
            desktop_gen,
            callout_hwnd,
            callout_gen,
        },
    );
}

struct CalloutExchangeState {
    done: bool,
    cancelled: bool,
    reply: Option<(LRESULT, ShellArrangementCalloutInfo)>,
}

struct CalloutExchange {
    state: Mutex<CalloutExchangeState>,
    cv: Condvar,
}

struct CalloutFinishGuard(Arc<CalloutExchange>);

impl Drop for CalloutFinishGuard {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.done {
            st.done = true;
            self.0.cv.notify_all();
        }
    }
}

/// Dispatches `WM_SHELLWINDOWMANAGEMENTCALLOUT` (`0x0341`) on the recipient
/// thread using a stack-local payload owned by the recipient thread itself,
/// eliminating stale caller-stack pointers and heap leaks on timeout while
/// still pumping incoming sent messages on the caller thread.
unsafe fn invoke_arrangement_callout_with_timeout(
    drag_weak: Weak<window::Window>,
    drag_id: usize,
    custom_weak: Weak<window::Window>,
    custom_tid: u32,
    registrar_tid: u32,
    desktop_gen: u64,
    callout_gen: u64,
    info: ShellArrangementCalloutInfo,
    timeout_ms: u32,
) -> Option<ShellArrangementCalloutInfo> {
    let Some(target_q) = message::queue_of(custom_tid) else {
        return None;
    };
    let exchange = Arc::new(CalloutExchange {
        state: Mutex::new(CalloutExchangeState {
            done: false,
            cancelled: false,
            reply: None,
        }),
        cv: Condvar::new(),
    });
    let worker_ex = exchange.clone();
    target_q.call(move || unsafe {
        let _guard = CalloutFinishGuard(worker_ex.clone());
        {
            let st = worker_ex.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.cancelled {
                return;
            }
        }
        if teb::thread_id() != registrar_tid
            || !super::iam284::custom_dock_grant_valid(registrar_tid, desktop_gen, callout_gen)
        {
            return;
        }
        let Some((rec_arc, dpi_ctx)) =
            live_pm_message_only_window(&custom_weak, Some(registrar_tid))
        else {
            return;
        };
        if !live_same_window(&drag_weak)
            .is_some_and(|dw| window::is_active_move_drag(dw.hwnd, drag_id))
        {
            return;
        }
        let _dpi_guard = DpiContextGuard::enter(dpi_ctx);
        let mut local = info;
        let res = message::send_message(
            rec_arc.hwnd,
            WM_SHELLWINDOWMANAGEMENTCALLOUT,
            0,
            std::ptr::addr_of_mut!(local) as LPARAM,
        );
        let mut st = worker_ex.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.cancelled {
            st.reply = Some((res, local));
        }
        st.done = true;
        worker_ex.cv.notify_all();
    });

    let mine = message::current_queue();
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        message::process_sent(&mine);
        let mut st = exchange.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.done {
            return st
                .reply
                .take()
                .and_then(|(res, out)| (res == 1).then_some(out));
        }
        let now = Instant::now();
        if now >= deadline || message::thread_is_hung(custom_tid, HUNG_TIMEOUT_MS) {
            st.cancelled = true;
            return None;
        }
        let slice = (deadline - now).min(Duration::from_millis(2));
        let (mut guard, _) = exchange
            .cv
            .wait_timeout(st, slice)
            .unwrap_or_else(|e| e.into_inner());
        if guard.done {
            return guard
                .reply
                .take()
                .and_then(|(res, out)| (res == 1).then_some(out));
        }
    }
}

fn clear_matching_custom_dock(drag_win: &window::Window, drag_id: usize, reg_seq: u64) {
    let _ = window::update_custom_dock_session(drag_win, drag_id, |slot| {
        if slot.as_ref().is_some_and(|s| s.reg_seq == reg_seq) {
            *slot = None;
        }
    });
}

/// Nonclient hook invoked from `user32::window::nonclient::motion` on each
/// mouse-move update during a mouse caption move drag (`edge == 0 && !keyboard`),
/// matching `win32kfull!xxxSizeOrMoveRect` -> `SHData_NeedsArrangementCallout`
/// -> `xxxUpdateArrangeDataForMove` -> `xxxGetArrangeRectFromShell` ->
/// `CallShell::xxxArrangementInfoHandler`.
pub(crate) unsafe fn on_move_drag_motion(
    drag_win: &Arc<window::Window>,
    drag_id: usize,
    pt: POINT,
    min: POINT,
    max: POINT,
) {
    let Some(session) = window::custom_dock_session(drag_win, drag_id) else {
        return;
    };
    let drag_hwnd = drag_win.hwnd;
    let drag_weak = Arc::downgrade(drag_win);

    // Revalidate IAM grant, callout generation, Weak identity, and PM-aware context.
    if !super::iam284::custom_dock_grant_valid(
        session.registrar_tid,
        session.desktop_gen,
        session.callout_gen,
    ) {
        clear_matching_custom_dock(drag_win, drag_id, session.reg_seq);
        return;
    }
    let Some((custom_arc, _)) =
        live_pm_message_only_window(&session.custom_target, Some(session.registrar_tid))
    else {
        clear_matching_custom_dock(drag_win, drag_id, session.reg_seq);
        return;
    };
    if custom_arc.hwnd != session.custom_hwnd || custom_arc.tid == drag_win.tid {
        clear_matching_custom_dock(drag_win, drag_id, session.reg_seq);
        return;
    }

    let Some((mon_rect, work_rect)) = ({
        let _dpi_guard = DpiContextGuard::enter(DPI_CTX_PER_MONITOR_V2);
        monitor_rects_for_point(pt)
    }) else {
        return;
    };
    let on_edge = mon_rect
        .right
        .checked_sub(1)
        .is_some_and(|r_edge| pt.x <= mon_rect.left || pt.x == r_edge);

    if on_edge {
        // Retail xxxUpdateArrangeDataForMove (0x18a3b3..0x18a3d0): transitioning
        // onto a monitor snap edge resets custom dock runtime state and sends
        // NotifyShell::ResetArrangement (0x0342, subtype 3) when previously called.
        let was_called = window::update_custom_dock_session(drag_win, drag_id, |slot| {
            let Some(entry) = slot.as_mut().filter(|s| s.reg_seq == session.reg_seq) else {
                return false;
            };
            let prev = entry.called;
            entry.pending_query = false;
            entry.called = false;
            entry.has_hit_region = false;
            entry.inside_hit_region = false;
            entry.preview_rect = None;
            prev
        })
        .unwrap_or(false);
        if was_called {
            let packed_pt = ((pt.y as u16 as u32) << 16) | (pt.x as u16 as u32);
            let payload = ShellWindowManagementNotifyInfo {
                hwnd: drag_hwnd,
                notification_type: SWM_NOTIFY_RESET_ARRANGEMENT,
                reserved_0c: 0,
                min_track: SIZE { cx: 0, cy: 0 },
                max_track: SIZE {
                    cx: packed_pt as i32,
                    cy: if (packed_pt as i32) < 0 { -1 } else { 0 },
                },
                dpi: 0,
                reserved_22: [0u8; 0x2e],
            };
            post_swm_notify(
                session.custom_target.clone(),
                payload,
                NotifyGate::CustomDockReset {
                    drag: drag_weak,
                    registrar_tid: session.registrar_tid,
                    desktop_gen: session.desktop_gen,
                    callout_gen: session.callout_gen,
                },
            );
        }
        return;
    }

    // Retail SHData_NeedsArrangementCallout (0x21bd7c): query if initial
    // pending_query is set OR cursor crossed in/out of the shell hit region.
    let needs_callout = session.pending_query
        || (session.has_hit_region
            && (pt_in_rect(session.hit_rect, pt) != session.inside_hit_region));
    if !needs_callout {
        return;
    }

    if custom_arc.tid == teb::thread_id() || message::thread_is_hung(custom_arc.tid, HUNG_TIMEOUT_MS)
    {
        return;
    }

    let info = ShellArrangementCalloutInfo {
        hwnd: drag_hwnd,
        message_type: SWM_CALLOUT_ARRANGEMENT_INFO,
        reserved_0c: 0,
        pt,
        modifiers: current_callout_modifiers(),
        input_device_type: 1, // mouse
        out_result: 0,
        out_rect: RECT::default(),
        out_has_hit_region: 0,
        out_hit_rect: RECT::default(),
        out_shrink_width: 0,
        reserved_4c: 0,
        out_insert_after: 0,
        out_arrange_flags: 0,
        reserved_5c: [0u8; 0x0c],
    };

    let reply_info = invoke_arrangement_callout_with_timeout(
        drag_weak.clone(),
        drag_id,
        session.custom_target.clone(),
        custom_arc.tid,
        session.registrar_tid,
        session.desktop_gen,
        session.callout_gen,
        info,
        CALLOUT_TIMEOUT_MS,
    );

    // Post-callback revalidation: verify the move drag, Weak identities, IAM
    // grant, callout generation, and PM-aware custom target are all still valid.
    let Some(cur_drag) = live_same_window(&drag_weak) else {
        return;
    };
    if !window::is_active_move_drag(drag_hwnd, drag_id) {
        return;
    }
    if !super::iam284::custom_dock_grant_valid(
        session.registrar_tid,
        session.desktop_gen,
        session.callout_gen,
    ) || live_pm_message_only_window(&session.custom_target, Some(session.registrar_tid))
        .map_or(true, |(cw, _)| {
            cw.hwnd != session.custom_hwnd || cw.tid == cur_drag.tid
        })
    {
        clear_matching_custom_dock(&cur_drag, drag_id, session.reg_seq);
        return;
    }

    let Some(reply) = reply_info else {
        let _ = window::with_live_window(drag_hwnd, |live| {
            if !std::ptr::eq(live, &*cur_drag)
                || !super::iam284::custom_dock_grant_valid(
                    session.registrar_tid,
                    session.desktop_gen,
                    session.callout_gen,
                )
            {
                return;
            }
            let _ = window::update_custom_dock_session(live, drag_id, |slot| {
                if let Some(entry) = slot.as_mut().filter(|s| {
                    s.reg_seq == session.reg_seq && s.custom_target.ptr_eq(&session.custom_target)
                }) {
                    entry.pending_query = false;
                    entry.has_hit_region = false;
                    entry.inside_hit_region = false;
                    entry.preview_rect = None;
                }
            });
        });
        return;
    };

    let (accepted_rect, store_hit) = {
        let _dpi_guard = DpiContextGuard::enter(DPI_CTX_PER_MONITOR_V2);
        match reply.out_result {
            0 | 2 => (None, true),
            1 => {
                if checked_rect_size(reply.out_rect).is_some() {
                    let target_work =
                        monitor_work_area_for_rect(reply.out_rect).unwrap_or(work_rect);
                    let overlap = overlap_coordinates(target_work, reply.out_rect);
                    if rect_contained_in(reply.out_rect, target_work)
                        && arrangement_style_from_overlap_26100(overlap) != 0
                    {
                        let clamped = transform_shell_provided_rect(
                            drag_hwnd,
                            reply.out_rect,
                            min,
                            max,
                            overlap,
                        );
                        (clamped, clamped.is_some())
                    } else {
                        (None, false)
                    }
                } else {
                    (None, false)
                }
            }
            _ => (None, false),
        }
    };
    let hit_rect_valid =
        (reply.out_has_hit_region & 1) != 0 && checked_rect_size(reply.out_hit_rect).is_some();

    // Commit strictly under table() -> IAM_STATE -> Window::data().
    let _ = window::with_live_window(drag_hwnd, |live| {
        if !std::ptr::eq(live, &*cur_drag) {
            return;
        }
        let valid_grant = super::iam284::custom_dock_grant_valid(
            session.registrar_tid,
            session.desktop_gen,
            session.callout_gen,
        );
        let _ = window::update_custom_dock_session(live, drag_id, |slot| {
            let matches = slot.as_ref().is_some_and(|s| {
                s.reg_seq == session.reg_seq && s.custom_target.ptr_eq(&session.custom_target)
            });
            if !matches {
                return;
            }
            if !valid_grant {
                *slot = None;
                return;
            }
            let entry = slot.as_mut().unwrap();
            entry.pending_query = false;
            entry.preview_rect = accepted_rect;
            if store_hit {
                entry.called = true;
                if hit_rect_valid {
                    entry.has_hit_region = true;
                    entry.hit_rect = reply.out_hit_rect;
                    entry.inside_hit_region = pt_in_rect(reply.out_hit_rect, pt);
                } else {
                    entry.has_hit_region = false;
                    entry.inside_hit_region = false;
                }
            } else {
                entry.has_hit_region = false;
                entry.inside_hit_region = false;
            }
        });
    });
}

/// Nonclient hook invoked from `user32::window::nonclient::finish` on
/// `Finish::Accept`. Revalidates live drag identity, IAM grant, callout
/// generation, `Weak` custom target identity, PM-aware context, and overflow-free
/// bounds before allowing the shell-provided custom dock rect to apply on drop.
pub(crate) unsafe fn validate_custom_dock_drop(
    drag_win: &Arc<window::Window>,
    session: &window::CustomDockSession,
    min: POINT,
    max: POINT,
) -> Option<RECT> {
    let rect = session.preview_rect?;
    let (w, h) = checked_rect_size(rect)?;
    if min.x <= 0 || min.y <= 0 || max.x < min.x || max.y < min.y {
        return None;
    }
    if w < min.x || w > max.x || h < min.y || h > max.y {
        return None;
    }
    let drag_weak = Arc::downgrade(drag_win);
    let cur_drag = live_same_window(&drag_weak)?;
    if cur_drag.data().destroying {
        return None;
    }
    if !super::iam284::custom_dock_grant_valid(
        session.registrar_tid,
        session.desktop_gen,
        session.callout_gen,
    ) {
        return None;
    }
    let (custom_arc, _) =
        live_pm_message_only_window(&session.custom_target, Some(session.registrar_tid))?;
    if custom_arc.hwnd != session.custom_hwnd || custom_arc.tid == cur_drag.tid {
        return None;
    }
    Some(rect)
}

#[derive(Clone, Copy)]
enum TrackGate {
    Ok {
        target_tid: u32,
        desktop_gen: u64,
        callout_hwnd: usize,
        callout_gen: u64,
    },
    InvalidHandle,
    AccessDenied,
}

/// Queries a guest window's `WM_GETMINMAXINFO` tracking bounds asynchronously
/// and delivers the DPI-transformed result via `WM_SHELLWINDOWMANAGEMENTNOTIFY`
/// (`0x0342`, `notification_type = 1`) to the live desktop arrangement callout
/// window (`win32kfull!NtUserGetWindowTrackInfoAsync`, `10.0.26100.863` RVA
/// `0x2a1470`, `10.0.22000.194` RVA `0x101e80`, `10.0.19041.329` RVA `0x69d30`;
/// also `user32!#2581` `-noname` `GetWindowTrackInfoAsync`).
pub unsafe extern "win64" fn NtUserGetWindowTrackInfoAsync(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || !process::job_allows_session_handle(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }

    let caller_tid = teb::thread_id();
    if h == window::DESKTOP_HWND {
        // ValidateHwnd succeeds for desktop, then IAM / WindowSubjectToBehavior
        // rejects with ERROR_ACCESS_DENIED (5).
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let Some(target_arc) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };

    let gate = window::with_live_window(h, |live| {
        if !std::ptr::eq(live, &*target_arc) || live.data().destroying {
            return TrackGate::InvalidHandle;
        }
        // Strict lock order: window::table() -> IAM_STATE.
        let Some(iam) = super::iam284::iam_access(caller_tid) else {
            return TrackGate::AccessDenied;
        };
        if live.tid == caller_tid || !iam.behavior_enabled(SWMB_SIZING) {
            return TrackGate::AccessDenied;
        }
        let desktop_gen = iam.desktop_gen();
        let callout_hwnd = iam.callout_hwnd();
        let callout_gen = iam.callout_generation();
        drop(iam);
        if !is_tray_window_track_eligible(live) {
            return TrackGate::AccessDenied;
        }
        TrackGate::Ok {
            target_tid: live.tid,
            desktop_gen,
            callout_hwnd,
            callout_gen,
        }
    })
    .unwrap_or(TrackGate::InvalidHandle);

    let (target_tid, desktop_gen, callout_hwnd, callout_gen) = match gate {
        TrackGate::Ok {
            target_tid,
            desktop_gen,
            callout_hwnd,
            callout_gen,
        } => (target_tid, desktop_gen, callout_hwnd, callout_gen),
        TrackGate::InvalidHandle => {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
        TrackGate::AccessDenied => {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
    };

    let Some(callout_arc) = window::get(callout_hwnd) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };
    let callout_weak = Arc::downgrade(&callout_arc);
    if live_pm_message_only_window(&callout_weak, None).is_none() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    if message::thread_is_hung(target_tid, HUNG_TIMEOUT_MS) {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let Some(q) = message::queue_of(target_tid) else {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    };
    let target_weak = Arc::downgrade(&target_arc);
    q.call(move || unsafe {
        run_end_get_window_track_info_async(
            target_weak,
            caller_tid,
            desktop_gen,
            callout_weak,
            callout_hwnd,
            callout_gen,
        );
    });
    TRUE
}

/// Registers a Per-Monitor-DPI-aware message-only window owned by the calling
/// IAM thread to receive `WM_SHELLWINDOWMANAGEMENTCALLOUT` (`0x0341`) custom
/// dock-target arrangement queries for the active foreground mouse move drag
/// (`win32kfull!NtUserRegisterForCustomDockTargets`, `10.0.26100.863` RVA
/// `0x189980` -> `MOVESIZEDATA::SHData_SetCustomDockTargetWindow` `0x189d2c`;
/// also `user32!RegisterForCustomDockTargets` `#2667`).
pub unsafe extern "win64" fn NtUserRegisterForCustomDockTargets(hwnd: HWND) -> BOOL {
    let caller_tid = teb::thread_id();

    // 1. Retail 0x189a08: IAMThreadAccessGranted runs BEFORE ValidateHwnd.
    if super::iam284::iam_access(caller_tid).is_none() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }

    // 2. Retail 0x189a18..0x189c4d: ValidateHwnd failure maps to ERROR_INVALID_PARAMETER (87).
    let h = hwnd as usize;
    if h == 0 || !process::job_allows_session_handle(h) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let custom_arc = if h == window::DESKTOP_HWND {
        None
    } else {
        let Some(w) = window::get(h) else {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if w.data().destroying {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Some(w)
    };

    // 3. Retail 0x189a30..0x189a93: gpqForeground->spwndActive->pti->pMoveSizeData.
    let fg = input::GetForegroundWindow() as usize;
    let Some(fg_tid) =
        window::with_live_window(fg, |w| (!w.data().destroying).then_some(w.tid)).flatten()
    else {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    };
    let Some(drag) = window::active_move_drag_for_thread(fg_tid) else {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    };

    // 4. Retail SHData_SetCustomDockTargetWindow (0x189d2c..0x18a1e5):
    //    message-only, owned by caller thread, PM DPI aware, different thread
    //    from dragged window, mouse caption move (cmd == 9), arrange-eligible.
    let Some(custom_arc) = custom_arc else {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    };
    let custom_weak = Arc::downgrade(&custom_arc);
    if live_pm_message_only_window(&custom_weak, Some(caller_tid)).is_none()
        || drag.tid == caller_tid
        || !drag.is_mouse_move
        || !drag.move_with_arrangement
    {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }

    // 5. Reject if a distinct live custom dock target is already registered on the drag.
    let mut prev_dead: Option<Weak<window::Window>> = None;
    if let Some(prev) = drag.custom_dock.as_ref() {
        if !prev.custom_target.ptr_eq(&custom_weak) {
            let prev_live =
                live_pm_message_only_window(&prev.custom_target, Some(prev.registrar_tid))
                    .is_some()
                    && super::iam284::custom_dock_grant_valid(
                        prev.registrar_tid,
                        prev.desktop_gen,
                        prev.callout_gen,
                    );
            if prev_live {
                set_error(ERROR_INVALID_STATE);
                return FALSE;
            }
            prev_dead = Some(prev.custom_target.clone());
        }
    }

    // 6. Revalidate custom target and commit atomically under table() -> IAM_STATE -> Window::data().
    if live_pm_message_only_window(&custom_weak, Some(caller_tid)).is_none() {
        set_error(ERROR_INVALID_STATE);
        return FALSE;
    }
    enum BindResult {
        Ok,
        AccessDenied,
        InvalidState,
    }
    let reg_seq = next_dock_reg_seq();
    let res = window::with_live_window(drag.hwnd, |live| {
        if !std::ptr::eq(live, &*drag.window) {
            return BindResult::InvalidState;
        }
        let Some(iam) = super::iam284::iam_access(caller_tid) else {
            return BindResult::AccessDenied;
        };
        let session = window::CustomDockSession {
            reg_seq,
            custom_target: custom_weak.clone(),
            custom_hwnd: h,
            registrar_tid: caller_tid,
            desktop_gen: iam.desktop_gen(),
            callout_gen: iam.callout_generation(),
            pending_query: true,
            called: false,
            has_hit_region: false,
            inside_hit_region: false,
            hit_rect: RECT::default(),
            preview_rect: None,
        };
        if window::bind_custom_dock(live, drag.drag_id, session, prev_dead.as_ref()) {
            BindResult::Ok
        } else {
            BindResult::InvalidState
        }
    })
    .unwrap_or(BindResult::InvalidState);

    match res {
        BindResult::Ok => TRUE,
        BindResult::AccessDenied => {
            set_error(err::ERROR_ACCESS_DENIED);
            FALSE
        }
        BindResult::InvalidState => {
            set_error(ERROR_INVALID_STATE);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::iam284::{
        NtUserAcquireIAMKey, NtUserEnableIAMAccess, NtUserEnableShellWindowManagementBehavior,
        NtUserRegisterWindowArrangementCallout,
    };
    use super::super::tests::pump_until;
    use super::*;
    use crate::types::LPCWSTR;
    use crate::user32::{
        class, cursor, defproc, make_long, register_typed_host_wndproc,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize};
    use std::sync::mpsc;

    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const HTCAPTION: WPARAM = 2;
    const HTRIGHT: WPARAM = 11;
    const VK_ESCAPE: WPARAM = 0x1B;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    static MMI_COUNT: AtomicU32 = AtomicU32::new(0);
    static MMI_MIN_X: AtomicI32 = AtomicI32::new(240);
    static MMI_MIN_Y: AtomicI32 = AtomicI32::new(160);
    static MMI_MAX_X: AtomicI32 = AtomicI32::new(920);
    static MMI_MAX_Y: AtomicI32 = AtomicI32::new(680);
    static MMI_DESTROY_SELF: AtomicBool = AtomicBool::new(false);

    static NOTIFY_COUNT: AtomicU32 = AtomicU32::new(0);
    static NOTIFY_LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    static NOTIFY_LAST_TYPE: AtomicU32 = AtomicU32::new(0);
    static NOTIFY_LAST_MIN_X: AtomicI32 = AtomicI32::new(0);
    static NOTIFY_LAST_MIN_Y: AtomicI32 = AtomicI32::new(0);
    static NOTIFY_LAST_MAX_X: AtomicI32 = AtomicI32::new(0);
    static NOTIFY_LAST_MAX_Y: AtomicI32 = AtomicI32::new(0);
    static NOTIFY_LAST_DPI: AtomicU32 = AtomicU32::new(0);

    static DOCK_CALLOUT_COUNT: AtomicU32 = AtomicU32::new(0);
    static DOCK_LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    static DOCK_LAST_TYPE: AtomicU32 = AtomicU32::new(0);
    static DOCK_LAST_PT_X: AtomicI32 = AtomicI32::new(0);
    static DOCK_LAST_PT_Y: AtomicI32 = AtomicI32::new(0);
    static DOCK_RESET_COUNT: AtomicU32 = AtomicU32::new(0);
    static DOCK_RETURN_CODE: AtomicI32 = AtomicI32::new(1);
    static DOCK_OUT_RESULT: AtomicU32 = AtomicU32::new(1);
    static DOCK_OUT_LEFT: AtomicI32 = AtomicI32::new(0);
    static DOCK_OUT_TOP: AtomicI32 = AtomicI32::new(0);
    static DOCK_OUT_RIGHT: AtomicI32 = AtomicI32::new(0);
    static DOCK_OUT_BOTTOM: AtomicI32 = AtomicI32::new(0);
    static DOCK_USE_HIT: AtomicBool = AtomicBool::new(false);
    static DOCK_HIT_LEFT: AtomicI32 = AtomicI32::new(0);
    static DOCK_HIT_TOP: AtomicI32 = AtomicI32::new(0);
    static DOCK_HIT_RIGHT: AtomicI32 = AtomicI32::new(0);
    static DOCK_HIT_BOTTOM: AtomicI32 = AtomicI32::new(0);
    static DOCK_HOLD: AtomicBool = AtomicBool::new(false);
    static DOCK_ENTERED: AtomicBool = AtomicBool::new(false);
    static DOCK_SLOW_COMPLETED: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn mmi_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == wm::GETMINMAXINFO && lparam != 0 {
            MMI_COUNT.fetch_add(1, Ordering::AcqRel);
            if MMI_DESTROY_SELF.swap(false, Ordering::AcqRel) {
                let _ = window::DestroyWindow(hwnd);
                return 0;
            }
            let p = lparam as *mut window::MINMAXINFO;
            let mut info = p.read_unaligned();
            info.min_track = POINT {
                x: MMI_MIN_X.load(Ordering::Acquire),
                y: MMI_MIN_Y.load(Ordering::Acquire),
            };
            info.max_track = POINT {
                x: MMI_MAX_X.load(Ordering::Acquire),
                y: MMI_MAX_Y.load(Ordering::Acquire),
            };
            p.write_unaligned(info);
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe extern "win64" fn global_callout_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SHELLWINDOWMANAGEMENTNOTIFY && wparam == 0 && lparam != 0 {
            let info = (lparam as *const ShellWindowManagementNotifyInfo).read_unaligned();
            NOTIFY_LAST_HWND.store(info.hwnd, Ordering::Release);
            NOTIFY_LAST_TYPE.store(info.notification_type, Ordering::Release);
            NOTIFY_LAST_MIN_X.store(info.min_track.cx, Ordering::Release);
            NOTIFY_LAST_MIN_Y.store(info.min_track.cy, Ordering::Release);
            NOTIFY_LAST_MAX_X.store(info.max_track.cx, Ordering::Release);
            NOTIFY_LAST_MAX_Y.store(info.max_track.cy, Ordering::Release);
            NOTIFY_LAST_DPI.store(u32::from(info.dpi), Ordering::Release);
            NOTIFY_COUNT.fetch_add(1, Ordering::AcqRel);
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe extern "win64" fn custom_dock_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SHELLWINDOWMANAGEMENTCALLOUT && wparam == 0 && lparam != 0 {
            let held = DOCK_HOLD.load(Ordering::Acquire);
            if held {
                DOCK_ENTERED.store(true, Ordering::Release);
                let deadline = Instant::now() + Duration::from_secs(2);
                while DOCK_HOLD.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let p = lparam as *mut ShellArrangementCalloutInfo;
            let mut info = p.read_unaligned();
            DOCK_LAST_HWND.store(info.hwnd, Ordering::Release);
            DOCK_LAST_TYPE.store(info.message_type, Ordering::Release);
            DOCK_LAST_PT_X.store(info.pt.x, Ordering::Release);
            DOCK_LAST_PT_Y.store(info.pt.y, Ordering::Release);
            DOCK_CALLOUT_COUNT.fetch_add(1, Ordering::AcqRel);

            info.out_result = DOCK_OUT_RESULT.load(Ordering::Acquire);
            info.out_rect = RECT {
                left: DOCK_OUT_LEFT.load(Ordering::Acquire),
                top: DOCK_OUT_TOP.load(Ordering::Acquire),
                right: DOCK_OUT_RIGHT.load(Ordering::Acquire),
                bottom: DOCK_OUT_BOTTOM.load(Ordering::Acquire),
            };
            if DOCK_USE_HIT.load(Ordering::Acquire) {
                info.out_has_hit_region = 1;
                info.out_hit_rect = RECT {
                    left: DOCK_HIT_LEFT.load(Ordering::Acquire),
                    top: DOCK_HIT_TOP.load(Ordering::Acquire),
                    right: DOCK_HIT_RIGHT.load(Ordering::Acquire),
                    bottom: DOCK_HIT_BOTTOM.load(Ordering::Acquire),
                };
            } else {
                info.out_has_hit_region = 0;
            }
            p.write_unaligned(info);
            if held {
                DOCK_SLOW_COMPLETED.fetch_add(1, Ordering::AcqRel);
            }
            return DOCK_RETURN_CODE.load(Ordering::Acquire) as LRESULT;
        }
        if msg == WM_SHELLWINDOWMANAGEMENTNOTIFY && wparam == 0 && lparam != 0 {
            let info = (lparam as *const ShellWindowManagementNotifyInfo).read_unaligned();
            if info.notification_type == SWM_NOTIFY_RESET_ARRANGEMENT {
                DOCK_RESET_COUNT.fetch_add(1, Ordering::AcqRel);
            }
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(name: &str, wndproc: usize) -> Vec<u16> {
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

    fn drain_sent() {
        message::process_sent(&message::current_queue());
    }

    unsafe fn client_xy(hwnd: HWND, sx: i32, sy: i32) -> LPARAM {
        let mut pt = POINT { x: sx, y: sy };
        assert_eq!(window::ScreenToClient(hwnd, &mut pt), TRUE);
        make_long(pt.x, pt.y)
    }

    #[test]
    fn checked_scaling_and_rect_helpers_reject_overflows() {
        assert_eq!(checked_mul_div_round(100, 144, 96), Some(150));
        assert_eq!(checked_mul_div_round(100, 96, 0), None);
        assert_eq!(checked_mul_div_round(i32::MAX, 2, 1), None);
        assert_eq!(checked_mul_div_round(i32::MIN, 2, 1), None);
        assert_eq!(
            checked_scale_size(SIZE { cx: i32::MAX, cy: 10 }, 192, 96),
            None
        );
        assert_eq!(
            checked_rect_size(RECT::new(i32::MIN, 0, 100, 100)),
            None
        );
        assert_eq!(
            checked_rect_size(RECT::new(0, i32::MIN, 100, 100)),
            None
        );
        assert_eq!(checked_rect_size(RECT::new(10, 10, 10, 20)), None);
        assert!(!rect_contained_in(
            RECT::new(i32::MIN, 0, 100, 100),
            RECT::new(i32::MIN, 0, 200, 200)
        ));
    }

    #[test]
    fn get_window_track_info_async_dispatches_minmaxinfo_and_notifies_callout() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            crate::macos::with_single_surface_mode(false, || {
                MMI_COUNT.store(0, Ordering::Release);
                MMI_MIN_X.store(245, Ordering::Release);
                MMI_MIN_Y.store(165, Ordering::Release);
                MMI_MAX_X.store(915, Ordering::Release);
                MMI_MAX_Y.store(675, Ordering::Release);
                MMI_DESTROY_SELF.store(false, Ordering::Release);
                NOTIFY_COUNT.store(0, Ordering::Release);
                NOTIFY_LAST_HWND.store(0, Ordering::Release);
                NOTIFY_LAST_TYPE.store(0, Ordering::Release);

                let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                let plain_cls = register_class("async298_plain_cls", WNDPROC_HANDLE_DEF_WINDOW_W);
                let mmi_proc = register_typed_host_wndproc(mmi_wndproc);
                let mmi_cls = register_class("async298_mmi_cls", mmi_proc);
                let callout_proc = register_typed_host_wndproc(global_callout_wndproc);
                let callout_cls = register_class("async298_callout_cls", callout_proc);

                let shell = create_win(&plain_cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
                let callout = create_win(
                    &callout_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                let same_thread_win = create_win(
                    &mmi_cls,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    20,
                    20,
                    320,
                    240,
                    null_mut(),
                );
                assert!(!shell.is_null() && !callout.is_null() && !same_thread_win.is_null());

                let (ready_tx, ready_rx) = mpsc::channel();
                let (cmd_tx, cmd_rx) = mpsc::channel::<u32>();
                let (ack_tx, ack_rx) = mpsc::channel::<()>();
                let mmi_cls_w = mmi_cls.clone();
                let plain_cls_w = plain_cls.clone();
                let worker = std::thread::spawn(move || {
                    let prev = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                    drain_sent();
                    let target = create_win(
                        &mmi_cls_w,
                        0,
                        WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                        60,
                        60,
                        360,
                        260,
                        null_mut(),
                    );
                    let no_max = create_win(
                        &mmi_cls_w,
                        0,
                        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::VISIBLE,
                        80,
                        80,
                        280,
                        200,
                        null_mut(),
                    );
                    let tool = create_win(
                        &mmi_cls_w,
                        ws::EX_TOOLWINDOW,
                        WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                        90,
                        90,
                        280,
                        200,
                        null_mut(),
                    );
                    let app_tool = create_win(
                        &mmi_cls_w,
                        ws::EX_TOOLWINDOW | WS_EX_APPWINDOW,
                        WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                        100,
                        100,
                        280,
                        200,
                        null_mut(),
                    );
                    let suicide = create_win(
                        &mmi_cls_w,
                        0,
                        WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                        110,
                        110,
                        280,
                        200,
                        null_mut(),
                    );
                    let msg_win = create_win(
                        &plain_cls_w,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        window::HWND_MESSAGE as HWND,
                    );
                    ready_tx
                        .send((
                            target as usize,
                            no_max as usize,
                            tool as usize,
                            app_tool as usize,
                            suicide as usize,
                            msg_win as usize,
                        ))
                        .unwrap();

                    while let Ok(cmd) = cmd_rx.recv_timeout(Duration::from_secs(5)) {
                        drain_sent();
                        if cmd == 0 {
                            break;
                        }
                        let _ = ack_tx.send(());
                    }
                    let _ = window::DestroyWindow(msg_win);
                    if window::exists(suicide as usize) {
                        let _ = window::DestroyWindow(suicide);
                    }
                    let _ = window::DestroyWindow(app_tool);
                    let _ = window::DestroyWindow(tool);
                    let _ = window::DestroyWindow(no_max);
                    let _ = window::DestroyWindow(target);
                    u32_misc::SetThreadDpiAwarenessContext(prev);
                });

                let (t_raw, nm_raw, tool_raw, appt_raw, suic_raw, msg_raw) =
                    pump_until(|| ready_rx.try_recv().ok());
                let target = t_raw as HWND;
                let no_max = nm_raw as HWND;
                let tool = tool_raw as HWND;
                let app_tool = appt_raw as HWND;
                let suicide = suic_raw as HWND;
                let msg_win = msg_raw as HWND;

                let pump_worker = || {
                    cmd_tx.send(1).unwrap();
                    pump_until(|| ack_rx.try_recv().ok());
                    drain_sent();
                };

                // 1. ValidateHwnd runs BEFORE IAM check -> ERROR_INVALID_WINDOW_HANDLE (1400).
                set_error(0);
                assert_eq!(NtUserGetWindowTrackInfoAsync(null_mut()), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                set_error(0);
                assert_eq!(
                    NtUserGetWindowTrackInfoAsync(0xDEAD_1234usize as HWND),
                    FALSE
                );
                assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

                // 2. Live windows & desktop before IAM -> ERROR_ACCESS_DENIED (5).
                for h in [target, window::GetDesktopWindow()] {
                    set_error(0);
                    assert_eq!(NtUserGetWindowTrackInfoAsync(h), FALSE);
                    assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                }

                // 3. Establish shell + IAM + callout, but BEFORE enabling SWM 0x40 -> denied.
                assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
                let mut iam_key = 0u64;
                assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

                set_error(0);
                assert_eq!(NtUserGetWindowTrackInfoAsync(target), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                // 4. Enable SWM 0x40. Same-thread and non-tray windows remain denied (5).
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);
                for bad in [
                    same_thread_win,
                    no_max,
                    tool,
                    msg_win,
                    window::GetDesktopWindow(),
                ] {
                    set_error(0);
                    assert_eq!(NtUserGetWindowTrackInfoAsync(bad), FALSE);
                    assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                }

                // 5. Genuine cross-thread eligible window succeeds, preserves LastError,
                //    runs WM_GETMINMAXINFO on target thread, and notifies callout with 0x0342.
                let mmi_before = MMI_COUNT.load(Ordering::Acquire);
                let notify_before = NOTIFY_COUNT.load(Ordering::Acquire);
                set_error(0x2980_0001);
                assert_eq!(NtUserGetWindowTrackInfoAsync(target), TRUE);
                assert_eq!(teb::last_error(), 0x2980_0001);

                pump_worker();

                assert_eq!(MMI_COUNT.load(Ordering::Acquire), mmi_before + 1);
                assert_eq!(NOTIFY_COUNT.load(Ordering::Acquire), notify_before + 1);
                assert_eq!(NOTIFY_LAST_HWND.load(Ordering::Acquire), target as usize);
                assert_eq!(
                    NOTIFY_LAST_TYPE.load(Ordering::Acquire),
                    SWM_NOTIFY_WINDOW_TRACKING_INFO
                );
                assert_eq!(NOTIFY_LAST_MIN_X.load(Ordering::Acquire), 245);
                assert_eq!(NOTIFY_LAST_MIN_Y.load(Ordering::Acquire), 165);
                assert_eq!(NOTIFY_LAST_MAX_X.load(Ordering::Acquire), 915);
                assert_eq!(NOTIFY_LAST_MAX_Y.load(Ordering::Acquire), 675);
                assert!(NOTIFY_LAST_DPI.load(Ordering::Acquire) >= 96);

                // 6. WS_EX_APPWINDOW overrides WS_EX_TOOLWINDOW in IsTrayWindow(pwnd, 2).
                MMI_MIN_X.store(190, Ordering::Release);
                MMI_MIN_Y.store(130, Ordering::Release);
                MMI_MAX_X.store(740, Ordering::Release);
                MMI_MAX_Y.store(520, Ordering::Release);
                assert_eq!(NtUserGetWindowTrackInfoAsync(app_tool), TRUE);
                pump_worker();
                assert_eq!(NOTIFY_COUNT.load(Ordering::Acquire), notify_before + 2);
                assert_eq!(NOTIFY_LAST_HWND.load(Ordering::Acquire), app_tool as usize);
                assert_eq!(NOTIFY_LAST_MIN_X.load(Ordering::Acquire), 190);
                assert_eq!(NOTIFY_LAST_MAX_X.load(Ordering::Acquire), 740);

                // 7. Same-HWND callout re-registration bumps callout_generation and
                //    suppresses already-queued stale async work.
                let n_before_gen = NOTIFY_COUNT.load(Ordering::Acquire);
                assert_eq!(NtUserGetWindowTrackInfoAsync(target), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0x40), TRUE);
                pump_worker();
                assert_eq!(NOTIFY_COUNT.load(Ordering::Acquire), n_before_gen);

                // 8. Revoking IAM before target thread pumps suppresses queued async work.
                let n_before_revoke = NOTIFY_COUNT.load(Ordering::Acquire);
                assert_eq!(NtUserGetWindowTrackInfoAsync(target), TRUE);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                pump_worker();
                assert_eq!(NOTIFY_COUNT.load(Ordering::Acquire), n_before_revoke);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);

                // 9. Callback revalidation: destroying hwnd inside WM_GETMINMAXINFO suppresses notify.
                MMI_DESTROY_SELF.store(true, Ordering::Release);
                let n_before_suic = NOTIFY_COUNT.load(Ordering::Acquire);
                assert_eq!(NtUserGetWindowTrackInfoAsync(suicide), TRUE);
                pump_worker();
                assert!(!window::exists(suicide as usize));
                assert_eq!(NOTIFY_COUNT.load(Ordering::Acquire), n_before_suic);

                // 10. Disabling 0x40 revokes access.
                assert_eq!(NtUserEnableShellWindowManagementBehavior(0x40, 0), TRUE);
                set_error(0);
                assert_eq!(NtUserGetWindowTrackInfoAsync(target), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                cmd_tx.send(0).unwrap();
                pump_until(|| worker.is_finished().then_some(()));
                worker.join().unwrap();
                assert_eq!(window::DestroyWindow(same_thread_win), TRUE);
                assert_eq!(window::DestroyWindow(callout), TRUE);
                assert_eq!(window::DestroyWindow(shell), TRUE);
                u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
                let _ = class::UnregisterClassW(callout_cls.as_ptr(), null_mut());
                let _ = class::UnregisterClassW(mmi_cls.as_ptr(), null_mut());
                let _ = class::UnregisterClassW(plain_cls.as_ptr(), null_mut());
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn register_for_custom_dock_targets_enforces_gates_revalidation_and_timeout_safety() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            crate::macos::with_single_surface_mode(false, || {
                DOCK_CALLOUT_COUNT.store(0, Ordering::Release);
                DOCK_LAST_HWND.store(0, Ordering::Release);
                DOCK_LAST_TYPE.store(99, Ordering::Release);
                DOCK_RESET_COUNT.store(0, Ordering::Release);
                DOCK_RETURN_CODE.store(1, Ordering::Release);
                DOCK_OUT_RESULT.store(1, Ordering::Release);
                DOCK_USE_HIT.store(false, Ordering::Release);
                DOCK_HOLD.store(false, Ordering::Release);
                DOCK_ENTERED.store(false, Ordering::Release);
                DOCK_SLOW_COMPLETED.store(0, Ordering::Release);

                let saved_dpi = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                let plain_cls =
                    register_class("async298_dock_plain", WNDPROC_HANDLE_DEF_WINDOW_W);
                let dock_proc = register_typed_host_wndproc(custom_dock_wndproc);
                let dock_cls = register_class("async298_dock_cls", dock_proc);

                let shell = create_win(&plain_cls, 0, ws::POPUP, 0, 0, 64, 64, null_mut());
                let callout = create_win(
                    &plain_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                let dock1 = create_win(
                    &dock_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                let dock2 = create_win(
                    &dock_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                let dock3 = create_win(
                    &dock_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                u32_misc::SetThreadDpiAwarenessContext(-1);
                let dock_unaware = create_win(
                    &dock_cls,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    window::HWND_MESSAGE as HWND,
                );
                u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                let same_drag = create_win(
                    &plain_cls,
                    0,
                    WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                    40,
                    40,
                    320,
                    220,
                    null_mut(),
                );
                assert!(
                    !shell.is_null()
                        && !callout.is_null()
                        && !dock1.is_null()
                        && !dock2.is_null()
                        && !dock3.is_null()
                        && !dock_unaware.is_null()
                        && !same_drag.is_null()
                );

                // 1. Pre-IAM fails ERROR_ACCESS_DENIED (5) even on NULL HWND.
                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Establish live shell + IAM access + global callout.
                assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
                let mut iam_key = 0u64;
                assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);

                // 2. With IAM: invalid HWND -> ERROR_INVALID_PARAMETER (87).
                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                set_error(0);
                assert_eq!(
                    NtUserRegisterForCustomDockTargets(0xCAFE_1234usize as HWND),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                // 3. No active move/size drag -> ERROR_INVALID_STATE (5023).
                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                // 4. Same-thread mouse move drag -> ERROR_INVALID_STATE (5023).
                let mut sr = RECT::default();
                assert_eq!(window::GetWindowRect(same_drag, &mut sr), TRUE);
                message::send_message(
                    same_drag as usize,
                    WM_NCLBUTTONDOWN,
                    HTCAPTION,
                    make_long(sr.left + 40, sr.top + 8),
                );
                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                message::send_message(same_drag as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                // 5. Cross-thread worker driving resize, keyboard move, fixed-size move,
                //    and genuine mouse caption move drags.
                #[derive(Clone, Copy)]
                enum WorkerOp {
                    StartResize,
                    StartKeyboardMove,
                    StartFixedMove,
                    StartMouseMove,
                    MoveTo(i32, i32),
                    DropAt(i32, i32),
                    Cancel,
                    Quit,
                }
                let (ready_tx, ready_rx) = mpsc::channel();
                let (op_tx, op_rx) = mpsc::channel::<WorkerOp>();
                let (done_tx, done_rx) = mpsc::channel::<()>();
                let plain_cls_w = plain_cls.clone();
                let worker = std::thread::spawn(move || {
                    let prev = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                    drain_sent();
                    let dragged = create_win(
                        &plain_cls_w,
                        0,
                        WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                        100,
                        100,
                        320,
                        220,
                        null_mut(),
                    );
                    let fixed = create_win(
                        &plain_cls_w,
                        0,
                        ws::CAPTION | ws::SYSMENU | ws::VISIBLE,
                        140,
                        140,
                        260,
                        180,
                        null_mut(),
                    );
                    let other_msg = create_win(
                        &plain_cls_w,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        window::HWND_MESSAGE as HWND,
                    );
                    ready_tx
                        .send((dragged as usize, fixed as usize, other_msg as usize))
                        .unwrap();

                    let mut active_hwnd = dragged;
                    while let Ok(op) = op_rx.recv_timeout(Duration::from_secs(5)) {
                        match op {
                            WorkerOp::StartResize => {
                                active_hwnd = dragged;
                                let mut r = RECT::default();
                                assert_eq!(window::GetWindowRect(dragged, &mut r), TRUE);
                                message::send_message(
                                    dragged as usize,
                                    WM_NCLBUTTONDOWN,
                                    HTRIGHT,
                                    make_long(r.right - 1, (r.top + r.bottom) / 2),
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::StartKeyboardMove => {
                                active_hwnd = dragged;
                                assert_eq!(input::SetForegroundWindow(dragged), TRUE);
                                message::send_message(
                                    dragged as usize,
                                    wm::SYSCOMMAND,
                                    defproc::SC_MOVE,
                                    0,
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::StartFixedMove => {
                                active_hwnd = fixed;
                                let mut r = RECT::default();
                                assert_eq!(window::GetWindowRect(fixed, &mut r), TRUE);
                                message::send_message(
                                    fixed as usize,
                                    WM_NCLBUTTONDOWN,
                                    HTCAPTION,
                                    make_long(r.left + 40, r.top + 8),
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::StartMouseMove => {
                                active_hwnd = dragged;
                                let mut r = RECT::default();
                                assert_eq!(window::GetWindowRect(dragged, &mut r), TRUE);
                                message::send_message(
                                    dragged as usize,
                                    WM_NCLBUTTONDOWN,
                                    HTCAPTION,
                                    make_long(r.left + 40, r.top + 8),
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::MoveTo(sx, sy) => {
                                message::send_message(
                                    active_hwnd as usize,
                                    wm::MOUSEMOVE,
                                    1,
                                    client_xy(active_hwnd, sx, sy),
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::DropAt(sx, sy) => {
                                message::send_message(
                                    active_hwnd as usize,
                                    wm::LBUTTONUP,
                                    0,
                                    client_xy(active_hwnd, sx, sy),
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::Cancel => {
                                message::send_message(
                                    active_hwnd as usize,
                                    wm::KEYDOWN,
                                    VK_ESCAPE,
                                    1,
                                );
                                let _ = done_tx.send(());
                            }
                            WorkerOp::Quit => break,
                        }
                    }
                    let _ = window::DestroyWindow(other_msg);
                    let _ = window::DestroyWindow(fixed);
                    let _ = window::DestroyWindow(dragged);
                    u32_misc::SetThreadDpiAwarenessContext(prev);
                });

                let (drag_raw, _fixed_raw, other_msg_raw) =
                    pump_until(|| ready_rx.try_recv().ok());
                let dragged = drag_raw as HWND;
                let other_msg = other_msg_raw as HWND;

                let run_op = |op: WorkerOp| {
                    op_tx.send(op).unwrap();
                    pump_until(|| done_rx.try_recv().ok());
                    drain_sent();
                };

                // Resize, keyboard move, and fixed-size move -> ERROR_INVALID_STATE.
                for start_op in [
                    WorkerOp::StartResize,
                    WorkerOp::StartKeyboardMove,
                    WorkerOp::StartFixedMove,
                ] {
                    run_op(start_op);
                    set_error(0);
                    assert_eq!(NtUserRegisterForCustomDockTargets(dock1), FALSE);
                    assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                    run_op(WorkerOp::Cancel);
                }

                // Genuine mouse caption move drag on cross-thread arrangeable foreground window.
                run_op(WorkerOp::StartMouseMove);

                // Reject non-message-only, desktop, wrong-thread, and DPI-unaware windows.
                for bad in [shell, window::GetDesktopWindow(), other_msg, dock_unaware] {
                    set_error(0);
                    assert_eq!(NtUserRegisterForCustomDockTargets(bad), FALSE);
                    assert_eq!(teb::last_error(), ERROR_INVALID_STATE);
                }

                // Register genuine PMv2 message-only dock1 -> TRUE preserving LastError.
                set_error(0x2981_0001);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), TRUE);
                assert_eq!(teb::last_error(), 0x2981_0001);

                // Same-HWND re-registration succeeds idempotently; distinct dock2 fails.
                set_error(0x2981_0002);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), TRUE);
                assert_eq!(teb::last_error(), 0x2981_0002);

                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock2), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                let work = monitor::work_area_for_window(dragged as usize);
                let custom_w = 360.min((work.right - work.left) / 2 - 20).max(200);
                let custom_rect = RECT::new(work.left, work.top, work.left + custom_w, work.bottom);
                let mid_x = work.left + 260;
                let mid_y = (work.top + work.bottom) / 2;

                DOCK_OUT_RESULT.store(1, Ordering::Release);
                DOCK_OUT_LEFT.store(custom_rect.left, Ordering::Release);
                DOCK_OUT_TOP.store(custom_rect.top, Ordering::Release);
                DOCK_OUT_RIGHT.store(custom_rect.right, Ordering::Release);
                DOCK_OUT_BOTTOM.store(custom_rect.bottom, Ordering::Release);
                DOCK_USE_HIT.store(true, Ordering::Release);
                DOCK_HIT_LEFT.store(mid_x - 20, Ordering::Release);
                DOCK_HIT_TOP.store(mid_y - 20, Ordering::Release);
                DOCK_HIT_RIGHT.store(mid_x + 20, Ordering::Release);
                DOCK_HIT_BOTTOM.store(mid_y + 20, Ordering::Release);

                // Move to interior point -> invokes WM_SHELLWINDOWMANAGEMENTCALLOUT (0x0341).
                run_op(WorkerOp::MoveTo(mid_x, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 1);
                assert_eq!(DOCK_LAST_HWND.load(Ordering::Acquire), dragged as usize);
                assert_eq!(
                    DOCK_LAST_TYPE.load(Ordering::Acquire),
                    SWM_CALLOUT_ARRANGEMENT_INFO
                );
                assert_eq!(DOCK_LAST_PT_X.load(Ordering::Acquire), mid_x);
                assert_eq!(DOCK_LAST_PT_Y.load(Ordering::Acquire), mid_y);

                // Move within hit rect -> suppressed (no redundant callout).
                run_op(WorkerOp::MoveTo(mid_x + 5, mid_y + 5));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 1);

                // Move outside hit rect -> re-queries callout with center-column rect (overlap 0xa).
                let center_rect = RECT::new(
                    work.left + 120,
                    work.top,
                    work.left + 120 + custom_w,
                    work.bottom,
                );
                DOCK_OUT_LEFT.store(center_rect.left, Ordering::Release);
                DOCK_OUT_TOP.store(center_rect.top, Ordering::Release);
                DOCK_OUT_RIGHT.store(center_rect.right, Ordering::Release);
                DOCK_OUT_BOTTOM.store(center_rect.bottom, Ordering::Release);
                DOCK_USE_HIT.store(false, Ordering::Release);

                run_op(WorkerOp::MoveTo(mid_x + 60, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 2);

                // Drop at interior non-edge point -> snaps window to shell-provided center_rect.
                run_op(WorkerOp::DropAt(mid_x + 60, mid_y));

                let mut final_rc = RECT::default();
                assert_eq!(window::GetWindowRect(dragged, &mut final_rc), TRUE);
                assert_eq!(final_rc, center_rect);
                assert_eq!(window::IsWindowArranged(dragged), TRUE);

                // Post-drop: drag ended -> registration fails ERROR_INVALID_STATE.
                set_error(0);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_STATE);

                // Overflowing out_rect is rejected safely without snapping on drop.
                run_op(WorkerOp::StartMouseMove);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), TRUE);
                DOCK_OUT_LEFT.store(i32::MIN, Ordering::Release);
                DOCK_OUT_TOP.store(work.top, Ordering::Release);
                DOCK_OUT_RIGHT.store(work.left + custom_w, Ordering::Release);
                DOCK_OUT_BOTTOM.store(work.bottom, Ordering::Release);
                DOCK_USE_HIT.store(false, Ordering::Release);
                run_op(WorkerOp::MoveTo(mid_x, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 3);
                run_op(WorkerOp::DropAt(mid_x, mid_y));
                assert_eq!(window::IsWindowArranged(dragged), FALSE);

                // Destroying dock1 AFTER preview_rect is recorded prevents stale drop snap.
                run_op(WorkerOp::StartMouseMove);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock1), TRUE);
                DOCK_OUT_LEFT.store(custom_rect.left, Ordering::Release);
                DOCK_OUT_TOP.store(custom_rect.top, Ordering::Release);
                DOCK_OUT_RIGHT.store(custom_rect.right, Ordering::Release);
                DOCK_OUT_BOTTOM.store(custom_rect.bottom, Ordering::Release);
                run_op(WorkerOp::MoveTo(mid_x + 20, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 4);
                assert_eq!(window::DestroyWindow(dock1), TRUE);
                run_op(WorkerOp::DropAt(mid_x + 20, mid_y));
                assert_eq!(window::IsWindowArranged(dragged), FALSE);

                // Revoking IAM after valid preview_rect suppresses drop snap.
                run_op(WorkerOp::StartMouseMove);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock2), TRUE);
                run_op(WorkerOp::MoveTo(mid_x + 40, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 5);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);
                run_op(WorkerOp::DropAt(mid_x + 40, mid_y));
                assert_eq!(window::IsWindowArranged(dragged), FALSE);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);

                // Changing callout generation mid-drag invalidates preview_rect on drop.
                run_op(WorkerOp::StartMouseMove);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock2), TRUE);
                run_op(WorkerOp::MoveTo(mid_x + 60, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 6);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, FALSE), TRUE);
                assert_eq!(NtUserRegisterWindowArrangementCallout(callout, TRUE), TRUE);
                run_op(WorkerOp::DropAt(mid_x + 60, mid_y));
                assert_eq!(window::IsWindowArranged(dragged), FALSE);

                // Destroying dock2 mid-drag lets dock3 register; edge transition emits ResetArrangement.
                run_op(WorkerOp::StartMouseMove);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock2), TRUE);
                assert_eq!(window::DestroyWindow(dock2), TRUE);
                assert_eq!(NtUserRegisterForCustomDockTargets(dock3), TRUE);
                run_op(WorkerOp::MoveTo(mid_x + 10, mid_y));
                assert_eq!(DOCK_CALLOUT_COUNT.load(Ordering::Acquire), 7);

                let mon = monitor::monitor_rect_for_window(dragged as usize);
                run_op(WorkerOp::MoveTo(mon.left, mid_y));
                assert_eq!(DOCK_RESET_COUNT.load(Ordering::Acquire), 1);

                run_op(WorkerOp::Cancel);

                op_tx.send(WorkerOp::Quit).unwrap();
                pump_until(|| worker.is_finished().then_some(()));
                worker.join().unwrap();

                // Timeout safety: a slow recipient WndProc completing after the caller
                // times out writes only to its own stack buffer (zero UAF / zero leak).
                let (slow_ready_tx, slow_ready_rx) = mpsc::channel();
                let (slow_stop_tx, slow_stop_rx) = mpsc::channel::<()>();
                let dock_cls_slow = dock_cls.clone();
                let slow_thread = std::thread::spawn(move || {
                    let prev = u32_misc::SetThreadDpiAwarenessContext(DPI_CTX_PER_MONITOR_V2);
                    let _ = message::current_queue();
                    assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                    let slow_dock = create_win(
                        &dock_cls_slow,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        window::HWND_MESSAGE as HWND,
                    );
                    assert!(!slow_dock.is_null());
                    let tid = teb::thread_id();
                    slow_ready_tx.send((slow_dock as usize, tid)).unwrap();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while slow_stop_rx.try_recv().is_err() && Instant::now() < deadline {
                        drain_sent();
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    drain_sent();
                    let _ = NtUserEnableIAMAccess(&iam_key, FALSE);
                    let _ = window::DestroyWindow(slow_dock);
                    u32_misc::SetThreadDpiAwarenessContext(prev);
                });

                let (slow_dock_raw, slow_tid) = pump_until(|| slow_ready_rx.try_recv().ok());
                let mut drag_rc = RECT::default();
                assert_eq!(window::GetWindowRect(same_drag, &mut drag_rc), TRUE);
                message::send_message(
                    same_drag as usize,
                    WM_NCLBUTTONDOWN,
                    HTCAPTION,
                    make_long(drag_rc.left + 40, drag_rc.top + 8),
                );
                let active_drag =
                    window::active_move_drag_for_thread(teb::thread_id()).expect("active drag");
                let slow_arc = window::get(slow_dock_raw).expect("slow dock");
                let (desk_gen, call_gen) = {
                    let iam = super::super::iam284::iam_access(teb::thread_id()).unwrap();
                    (iam.desktop_gen(), iam.callout_generation())
                };
                DOCK_HOLD.store(true, Ordering::Release);
                DOCK_ENTERED.store(false, Ordering::Release);
                DOCK_SLOW_COMPLETED.store(0, Ordering::Release);
                let timed_out = invoke_arrangement_callout_with_timeout(
                    Arc::downgrade(&active_drag.window),
                    active_drag.drag_id,
                    Arc::downgrade(&slow_arc),
                    slow_tid,
                    slow_tid,
                    desk_gen,
                    call_gen,
                    ShellArrangementCalloutInfo {
                        hwnd: same_drag as usize,
                        message_type: SWM_CALLOUT_ARRANGEMENT_INFO,
                        reserved_0c: 0,
                        pt: POINT { x: mid_x, y: mid_y },
                        modifiers: 0,
                        input_device_type: 1,
                        out_result: 0,
                        out_rect: RECT::default(),
                        out_has_hit_region: 0,
                        out_hit_rect: RECT::default(),
                        out_shrink_width: 0,
                        reserved_4c: 0,
                        out_insert_after: 0,
                        out_arrange_flags: 0,
                        reserved_5c: [0u8; 0x0c],
                    },
                    100,
                );
                assert!(timed_out.is_none());
                assert!(DOCK_ENTERED.load(Ordering::Acquire));
                assert_eq!(DOCK_SLOW_COMPLETED.load(Ordering::Acquire), 0);
                DOCK_HOLD.store(false, Ordering::Release);
                pump_until(|| (DOCK_SLOW_COMPLETED.load(Ordering::Acquire) == 1).then_some(()));
                message::send_message(same_drag as usize, wm::KEYDOWN, VK_ESCAPE, 1);

                let _ = slow_stop_tx.send(());
                pump_until(|| slow_thread.is_finished().then_some(()));
                slow_thread.join().unwrap();

                assert_eq!(window::DestroyWindow(same_drag), TRUE);
                assert_eq!(window::DestroyWindow(dock_unaware), TRUE);
                assert_eq!(window::DestroyWindow(dock3), TRUE);
                assert_eq!(window::DestroyWindow(callout), TRUE);
                assert_eq!(window::DestroyWindow(shell), TRUE);
                u32_misc::SetThreadDpiAwarenessContext(saved_dpi);
                let _ = class::UnregisterClassW(dock_cls.as_ptr(), null_mut());
                let _ = class::UnregisterClassW(plain_cls.as_ptr(), null_mut());
            });
        })
        .join()
        .unwrap();
    }
}
