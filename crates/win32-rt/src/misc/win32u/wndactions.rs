//! Verified guest-local Win64 `win32u.dll` window-action positioning syscall
//! (`win32u::wndactions`).
//!
//! # Implemented export (1)
//! - `NtUserApplyWindowAction` (also native entry point for
//!   `user32!ApplyWindowAction`, Wine 12 ordinal `#2681`): applies a validated
//!   96-byte `WINDOW_ACTION` descriptor (`WAK_*` kinds, `WAM_*` modifiers,
//!   `WPS_*` placement state) to a live top-level guest window owned by the
//!   calling thread under Per-Monitor DPI awareness.
//!
//! # Primary factual sources
//! - Microsoft Learn Win32 SDK (`ApplyWindowAction`, `WINDOW_ACTION`,
//!   `WINDOW_ACTION_KINDS`, `WINDOW_ACTION_MODIFIERS`,
//!   `WINDOW_PLACEMENT_STATE`) for exact Win64 struct layout (96 bytes), enum
//!   values, top-level / owner-thread / Per-Monitor DPI requirements, and
//!   flag-interaction rules (`WAM_RESTORE_TO_*` requires `WPS_MINIMIZED`;
//!   `WPS_ARRANGED` requires `WAK_POSITION | WAK_SIZE`; `WAK_SYSTEM_OPERATION`
//!   is system/intercept-only).
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   MIT/CC0) for `NtUserApplyWindowAction(HWND, WINDOW_ACTION *) -> BOOL`
//!   and remarks confirming direct `USER32!ApplyWindowAction` forwarding, plus
//!   live-verified signatures/remarks for audited candidates below.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for
//!   empirical x64 syscall arity cross-checks.
//! - Wine 12 (`dlls/win32u/win32u.spec`, `dlls/user32/user32.spec`,
//!   LGPL-2.1-or-later) for syscall names and fixed ordinal `#2681`.
//!
//! # Documented limits
//! - Limited Access Feature (`Remote App Windowing APIs`) store unlock tokens
//!   are not enforced because `win32-rt` has no LAF subsystem; callers are
//!   strictly confined to live top-level windows owned by the calling thread
//!   within the guest process, with zero cross-process or host side effects.
//! - `WAK_SYSTEM_OPERATION` (intercept-only) is rejected with
//!   `ERROR_INVALID_PARAMETER`.
//! - `WAM_FRAME_BOUNDS` uses the guest window's outer rect directly (virtual
//!   guest frames have no invisible DWM drop-shadow margin).
//! - `WPS_ARRANGED` restores from minimized/maximized state and applies the
//!   required explicit `position` and `size`, while `WAM_RESTORE_TO_ARRANGED`
//!   fails with `ERROR_NOT_SUPPORTED` because `WinData.arranged` is private to
//!   `user32::window` and not externally writable from `win32u::wndactions`.
//!
//! # Audited positioning / window-action candidates intentionally left untouched
//! - `NtUserSetWindowShowState` (`user32!#2579`): conflicting ABI across public
//!   sources (`phnt` 4-arg `(HWND, ULONG ShowState, LONG Flags, PRECT)` with
//!   undocumented `ShowState`/`Flags` contract vs Dr. Memory 2-arg `WIN10`
//!   entry; Wine bare `@ stub -syscall`).
//! - `NtUserSetCoveredWindowStates` (`user32!SetCoveredWindowStates` #2542):
//!   opaque `PVOID WindowStates` element struct layout undocumented in `phnt`,
//!   and `win32-rt` has no occlusion/covered-state consumer.
//! - `NtUserRaiseLowerShellWindow` (`user32!RaiseLowerShellWindow` #2687):
//!   boolean polarity of `SetWithOptions` (raise vs lower) is unverified in
//!   public sources and requires shell caller context per `phnt`.
//! - `NtUserShellSetWindowPos`: opaque in-out `PVOID Param3` and unnamed
//!   `Param4`/`Param5`/`Param6` parameters undocumented in `phnt`.
//! - `NtUserShellMigrateWindow` (`user32!ShellMigrateWindow` #2664): unnamed
//!   `Param3` flags undocumented and no virtual-desktop migration subsystem.
//! - `NtUserSetWindowArrangement`, `NtUserSuppressWindowActions`,
//!   `NtUserGetSuppressedWindowActions`, `NtUserRequestMoveSizeOperation`,
//!   `NtUserInternalStartMoveSize`, `NtUserSetFallbackForeground`,
//!   `NtUserCreateWindowGroup`, `NtUserDeleteWindowGroup`,
//!   `NtUserSetWindowGroup`, `NtUserGetWindowGroupId`,
//!   `NtUserEnableWindowGroupPolicy`: absent from `phnt`, ReactOS, and
//!   Microsoft Learn; no verified ABI.
//! - `NtUserEnableShellWindowManagementBehavior`,
//!   `NtUserEnableWindowShellWindowManagementBehavior`,
//!   `NtUserSetActivationFilter`, `NtUserShellForegroundBoostProcess`,
//!   `NtUserSetSystemContentRects`, `NtUserUpdateWindowTrackingInfo` (also
//!   1-arg Dr. Memory vs 3-arg `phnt`), `NtUserSetProcessLaunchForegroundPolicy`,
//!   `NtUserSetProcessUIAccessZorder`: require IAM / registered shell window
//!   management / `windowManagementSystem` capability / shell process /
//!   UIAccess context (implementing without those would be failure-only or a
//!   privilege bypass).
//! - `NtUserGetOwnerTransformedMonitorRect`: `Flags` bitmask and coordinate
//!   transform rules undocumented in `phnt`.
//! - `NtUserSetMonitorWorkArea`: `WorkArea` typed as opaque `PVOID` in `phnt`,
//!   and `user32::monitor` exposes no per-monitor work-area mutator.
//! - `NtUserClearForeground`: `phnt` confirms kernel returns 0 without
//!   changing foreground state (pure no-op).
//! - `NtUserEnableWindowResizeOptimization`: `phnt` marks parameter meanings
//!   and units unconfirmed.
//! - `NtUserGetSysMenuOffset`, `NtUserDWP_GetEnabledPopupOffset`: return
//!   Win32k shared desktop-heap client-delta offsets (`win32-rt` has no shared
//!   kernel desktop heap).
//! - `NtUserGetWindowTrackInfoAsync`, `NtUserRegisterWindowArrangementCallout`,
//!   `NtUserNotifyOverlayWindow`, `NtUserSetCancelRotationDelayHintWindow`,
//!   `NtUserDisableImmersiveOwner`, `NtUserDisableProcessWindowFiltering`,
//!   `NtUserSetActiveProcessForMonitor`, `NtUserSetBridgeWindowChild`,
//!   `NtUserSetCoreWindow`, `NtUserSetCoreWindowPartner`, `NtUserShowStartGlass`:
//!   no observable guest consumer or unverified return encoding.

use crate::types::*;
use crate::user32::{e, guest, input, misc as u32_misc, monitor, window, ws, POINT, RECT};
use std::ptr::null_mut;

const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const WPF_RESTORETOMAXIMIZED: u32 = 0x0002;
const DPI_MIN: u32 = 96;
const DPI_MAX: u32 = 480;

// WINDOW_ACTION_KINDS (Microsoft Learn winuser.h)
const WAK_VISIBILITY: u32 = 0x0001;
const WAK_POSITION: u32 = 0x0002;
const WAK_SIZE: u32 = 0x0004;
const WAK_INSERT_AFTER: u32 = 0x0008;
const WAK_ACTIVATE: u32 = 0x0010;
const WAK_PLACEMENT_STATE: u32 = 0x0020;
const WAK_NORMAL_RECT: u32 = 0x0040;
const WAK_MOVE_TO_MONITOR: u32 = 0x0080;
const WAK_FIT_TO_MONITOR: u32 = 0x0100;
const WAK_DISPLAY_CHANGE: u32 = 0x0200;
const WAK_SYSTEM_OPERATION: u32 = 0x0400;
const WAK_VALID_MASK: u32 = WAK_VISIBILITY
    | WAK_POSITION
    | WAK_SIZE
    | WAK_INSERT_AFTER
    | WAK_ACTIVATE
    | WAK_PLACEMENT_STATE
    | WAK_NORMAL_RECT
    | WAK_MOVE_TO_MONITOR
    | WAK_FIT_TO_MONITOR
    | WAK_DISPLAY_CHANGE
    | WAK_SYSTEM_OPERATION;

// WINDOW_ACTION_MODIFIERS (Microsoft Learn winuser.h)
const WAM_FRAME_BOUNDS: u32 = 0x0001;
const WAM_ACTIVATE_FOREGROUND: u32 = 0x0002;
const WAM_ACTIVATE_INPUT: u32 = 0x0004;
const WAM_ACTIVATE_NO_ZORDER: u32 = 0x0008;
const WAM_INSERT_AFTER_NO_OWNER: u32 = 0x0010;
const WAM_RESTORE_TO_NORMAL: u32 = 0x0020;
const WAM_RESTORE_TO_MAXIMIZED: u32 = 0x0040;
const WAM_RESTORE_TO_ARRANGED: u32 = 0x0080;
const WAM_WORK_AREA: u32 = 0x0100;
const WAM_DPI: u32 = 0x0200;
const WAM_SCALED_TO_MONITOR: u32 = 0x0400;
const WAM_RESTORE_MASK: u32 =
    WAM_RESTORE_TO_NORMAL | WAM_RESTORE_TO_MAXIMIZED | WAM_RESTORE_TO_ARRANGED;
const WAM_VALID_MASK: u32 = WAM_FRAME_BOUNDS
    | WAM_ACTIVATE_FOREGROUND
    | WAM_ACTIVATE_INPUT
    | WAM_ACTIVATE_NO_ZORDER
    | WAM_INSERT_AFTER_NO_OWNER
    | WAM_RESTORE_MASK
    | WAM_WORK_AREA
    | WAM_DPI
    | WAM_SCALED_TO_MONITOR;

// WINDOW_PLACEMENT_STATE (Microsoft Learn winuser.h)
const WPS_NORMAL: u32 = 0;
const WPS_MAXIMIZED: u32 = 1;
const WPS_MINIMIZED: u32 = 2;
const WPS_ARRANGED: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Size {
    cx: i32,
    cy: i32,
}

/// Win64 `WINDOW_ACTION` layout (Microsoft Learn `winuser.h`, 96 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowAction {
    kinds: u32,
    modifiers: u32,
    visible: BOOL,
    position: POINT,
    size: Size,
    insert_after: usize,
    placement_state: u32,
    normal_rect: RECT,
    work_area: RECT,
    dpi: u32,
    point_on_monitor: POINT,
    monitor_topology_id: u32,
}

const _: () = assert!(std::mem::size_of::<HWND>() == std::mem::size_of::<usize>());
const _: () = assert!(std::mem::size_of::<WindowAction>() == 96);
const _: () = assert!(std::mem::offset_of!(WindowAction, kinds) == 0x00);
const _: () = assert!(std::mem::offset_of!(WindowAction, modifiers) == 0x04);
const _: () = assert!(std::mem::offset_of!(WindowAction, visible) == 0x08);
const _: () = assert!(std::mem::offset_of!(WindowAction, position) == 0x0C);
const _: () = assert!(std::mem::offset_of!(WindowAction, size) == 0x14);
const _: () = assert!(std::mem::offset_of!(WindowAction, insert_after) == 0x20);
const _: () = assert!(std::mem::offset_of!(WindowAction, placement_state) == 0x28);
const _: () = assert!(std::mem::offset_of!(WindowAction, normal_rect) == 0x2C);
const _: () = assert!(std::mem::offset_of!(WindowAction, work_area) == 0x3C);
const _: () = assert!(std::mem::offset_of!(WindowAction, dpi) == 0x4C);
const _: () = assert!(std::mem::offset_of!(WindowAction, point_on_monitor) == 0x50);
const _: () = assert!(std::mem::offset_of!(WindowAction, monitor_topology_id) == 0x58);

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn valid_rect_extent(r: RECT) -> bool {
    r.right.checked_sub(r.left).is_some_and(|w| w >= 0)
        && r.bottom.checked_sub(r.top).is_some_and(|h| h >= 0)
}

fn normalize_insert_after(raw: usize) -> usize {
    match raw {
        0xFFFF => window::HWND_TOPMOST,
        0xFFFE => window::HWND_NOTOPMOST,
        other => other,
    }
}

fn is_zorder_sentinel(h: usize) -> bool {
    matches!(
        h,
        window::HWND_TOP | window::HWND_BOTTOM | window::HWND_TOPMOST | window::HWND_NOTOPMOST
    )
}

fn pack_point(pt: POINT) -> u64 {
    (pt.x as u32 as u64) | ((pt.y as u32 as u64) << 32)
}

unsafe fn work_area_for_point(pt: POINT) -> RECT {
    let hmon = monitor::MonitorFromPoint(pack_point(pt), MONITOR_DEFAULTTONEAREST);
    if hmon != 0 {
        let mut info = [0u8; 40];
        info[..4].copy_from_slice(&40u32.to_le_bytes());
        if monitor::GetMonitorInfoW(hmon, info.as_mut_ptr()) != FALSE {
            return info.as_ptr().add(20).cast::<RECT>().read_unaligned();
        }
    }
    monitor::primary_work_area()
}

unsafe fn validate_action(h: usize, action: &WindowAction) -> Result<usize, u32> {
    if (action.kinds & !WAK_VALID_MASK) != 0
        || (action.kinds & WAK_SYSTEM_OPERATION) != 0
        || (action.modifiers & !WAM_VALID_MASK) != 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if action.kinds == 0 && action.modifiers != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    let restore_bits = action.modifiers & WAM_RESTORE_MASK;
    if restore_bits != 0 {
        if (action.kinds & WAK_PLACEMENT_STATE) == 0
            || action.placement_state != WPS_MINIMIZED
            || restore_bits.count_ones() != 1
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if restore_bits == WAM_RESTORE_TO_ARRANGED {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }

    if (action.kinds & WAK_PLACEMENT_STATE) != 0 {
        if action.placement_state > WPS_ARRANGED {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if action.placement_state == WPS_ARRANGED
            && (action.kinds & (WAK_POSITION | WAK_SIZE)) != (WAK_POSITION | WAK_SIZE)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    }

    if (action.kinds & WAK_SIZE) != 0 && (action.size.cx < 0 || action.size.cy < 0) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    if (action.kinds & WAK_NORMAL_RECT) != 0 && !valid_rect_extent(action.normal_rect) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    if (action.modifiers & WAM_WORK_AREA) != 0 && !valid_rect_extent(action.work_area) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    if (action.modifiers & WAM_DPI) != 0 && !(DPI_MIN..=DPI_MAX).contains(&action.dpi) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    let mut after = window::HWND_TOP;
    if (action.kinds & WAK_INSERT_AFTER) != 0 {
        after = normalize_insert_after(action.insert_after);
        if !is_zorder_sentinel(after) {
            if after == h {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let Some(target) = window::get(after) else {
                return Err(e::INVALID_WINDOW_HANDLE);
            };
            let (destroying, message_only, style, parent) = {
                let d = target.data();
                (d.destroying, d.message_only, d.style, d.parent)
            };
            if destroying || message_only {
                return Err(e::INVALID_WINDOW_HANDLE);
            }
            if (style & ws::CHILD) != 0 || (parent != 0 && parent != window::DESKTOP_HWND) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
        }
    }

    Ok(after)
}

/// Applies a batched `WINDOW_ACTION` descriptor to a top-level guest window
/// owned by the calling thread under Per-Monitor DPI awareness
/// (`phnt/include/ntuser.h`, Microsoft Learn `ApplyWindowAction`).
pub unsafe extern "win64" fn NtUserApplyWindowAction(hwnd: HWND, source: *const u8) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let (style, parent, message_only, destroying, was_visible, was_minimized, was_maximized) = {
        let d = w.data();
        (
            d.style,
            d.parent,
            d.message_only,
            d.destroying,
            d.visible,
            d.minimized,
            d.maximized,
        )
    };
    if destroying || message_only {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    if (style & ws::CHILD) != 0 || (parent != 0 && parent != window::DESKTOP_HWND) {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if w.tid != crate::teb::thread_id() {
        return fail_bool(e::WINDOW_OF_OTHER_THREAD);
    }

    let win_awareness =
        u32_misc::GetAwarenessFromDpiAwarenessContext(u32_misc::GetWindowDpiAwarenessContext(hwnd));
    let thr_awareness =
        u32_misc::GetAwarenessFromDpiAwarenessContext(u32_misc::GetThreadDpiAwarenessContext());
    if win_awareness != DPI_AWARENESS_PER_MONITOR_AWARE
        || thr_awareness != DPI_AWARENESS_PER_MONITOR_AWARE
    {
        return fail_bool(err::ERROR_NOT_SUPPORTED);
    }

    if source.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(source as usize, std::mem::size_of::<WindowAction>(), false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let action = source.cast::<WindowAction>().read_unaligned();

    let after = match validate_action(h, &action) {
        Ok(a) => a,
        Err(code) => return fail_bool(code),
    };
    // Single-topology virtual guest desktop: preserve ABI field without
    // cross-topology remapping.
    let _ = action.monitor_topology_id;

    if action.kinds == 0 {
        return TRUE;
    }

    // 1. Apply per-window DPI override if requested via WAM_DPI.
    if (action.modifiers & WAM_DPI) != 0 {
        let status = super::NtUserSetDpiForWindow(hwnd, action.dpi);
        if status != 0 {
            return FALSE;
        }
        if !window::exists(h) {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
    }

    // 2. Pre-stage normal restore rect before placement transitions so
    //    WPS_NORMAL restores directly to the requested normalRect.
    if (action.kinds & WAK_NORMAL_RECT) != 0 {
        if let Some(cur_w) = window::get(h) {
            cur_w.data().normal = action.normal_rect;
        } else {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
    }

    // 3. Apply placement state transitions (normal / maximized / minimized / arranged).
    let mut restored_via_show = false;
    if (action.kinds & WAK_PLACEMENT_STATE) != 0 {
        match action.placement_state {
            WPS_MAXIMIZED => {
                let _ = window::ShowWindow(hwnd, window::SW_MAXIMIZE);
            }
            WPS_MINIMIZED => {
                if was_maximized && (action.modifiers & WAM_RESTORE_TO_NORMAL) != 0 {
                    let _ = window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
                }
                let cmd = if (action.kinds & WAK_ACTIVATE) != 0 {
                    window::SW_SHOWMINIMIZED
                } else {
                    window::SW_SHOWMINNOACTIVE
                };
                let _ = window::ShowWindow(hwnd, cmd);
                if (action.modifiers & WAM_RESTORE_TO_MAXIMIZED) != 0 && window::exists(h) {
                    let mut wp = window::WINDOWPLACEMENT {
                        length: std::mem::size_of::<window::WINDOWPLACEMENT>() as u32,
                        flags: 0,
                        show_cmd: 0,
                        min_pos: POINT::default(),
                        max_pos: POINT::default(),
                        normal: RECT::default(),
                    };
                    if window::GetWindowPlacement(hwnd, &mut wp) != FALSE {
                        wp.flags |= WPF_RESTORETOMAXIMIZED;
                        let _ = window::SetWindowPlacement(hwnd, &wp);
                    }
                }
            }
            WPS_NORMAL | WPS_ARRANGED => {
                if was_minimized || was_maximized {
                    let cmd = if (action.kinds & WAK_ACTIVATE) != 0 {
                        window::SW_RESTORE
                    } else {
                        window::SW_SHOWNOACTIVATE
                    };
                    let _ = window::ShowWindow(hwnd, cmd);
                    restored_via_show = true;
                }
            }
            _ => {}
        }

        if !window::exists(h) {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }

        // Preserve explicit WAK_NORMAL_RECT across ShowWindow snapshots.
        if (action.kinds & WAK_NORMAL_RECT) != 0
            && matches!(action.placement_state, WPS_MINIMIZED | WPS_MAXIMIZED)
        {
            if let Some(cur_w) = window::get(h) {
                cur_w.data().normal = action.normal_rect;
            }
        }
    }

    // 4. Apply geometry, monitor move/fit, Z-order, visibility, and activation.
    let Some(cur_w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let cur_rect = cur_w.data().rect;
    let mut x = cur_rect.left;
    let mut y = cur_rect.top;
    let mut cx = cur_rect.width();
    let mut cy = cur_rect.height();
    let mut swp_flags =
        window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOZORDER | window::SWP_NOACTIVATE;

    if (action.kinds & WAK_NORMAL_RECT) != 0
        && (action.kinds & WAK_PLACEMENT_STATE) != 0
        && action.placement_state == WPS_NORMAL
        && !restored_via_show
        && (action.kinds & (WAK_POSITION | WAK_SIZE)) == 0
    {
        x = action.normal_rect.left;
        y = action.normal_rect.top;
        cx = action.normal_rect.width();
        cy = action.normal_rect.height();
        swp_flags &= !(window::SWP_NOMOVE | window::SWP_NOSIZE);
    }

    if (action.kinds & WAK_POSITION) != 0 {
        x = action.position.x;
        y = action.position.y;
        swp_flags &= !window::SWP_NOMOVE;
    }
    if (action.kinds & WAK_SIZE) != 0 {
        cx = action.size.cx;
        cy = action.size.cy;
        swp_flags &= !window::SWP_NOSIZE;
    }

    if (action.kinds & (WAK_MOVE_TO_MONITOR | WAK_FIT_TO_MONITOR)) != 0 {
        let target_work = if (action.modifiers & WAM_WORK_AREA) != 0
            && action.work_area.width() > 0
            && action.work_area.height() > 0
        {
            action.work_area
        } else {
            work_area_for_point(action.point_on_monitor)
        };

        if (action.kinds & WAK_MOVE_TO_MONITOR) != 0 && (action.kinds & WAK_POSITION) == 0 {
            let cur_work = monitor::work_area_for_window(h);
            x = target_work
                .left
                .saturating_add(x.saturating_sub(cur_work.left));
            y = target_work
                .top
                .saturating_add(y.saturating_sub(cur_work.top));
            swp_flags &= !window::SWP_NOMOVE;
        }

        if (action.kinds & (WAK_FIT_TO_MONITOR | WAK_MOVE_TO_MONITOR)) != 0
            && target_work.width() > 0
            && target_work.height() > 0
        {
            let fitted_cx = if (action.kinds & WAK_FIT_TO_MONITOR) != 0 {
                cx.min(target_work.width())
            } else {
                cx
            };
            let fitted_cy = if (action.kinds & WAK_FIT_TO_MONITOR) != 0 {
                cy.min(target_work.height())
            } else {
                cy
            };
            if fitted_cx != cx || fitted_cy != cy {
                cx = fitted_cx;
                cy = fitted_cy;
                swp_flags &= !window::SWP_NOSIZE;
            }
            let max_x = target_work.right.saturating_sub(cx).max(target_work.left);
            let max_y = target_work.bottom.saturating_sub(cy).max(target_work.top);
            let clamped_x = x.clamp(target_work.left, max_x);
            let clamped_y = y.clamp(target_work.top, max_y);
            if clamped_x != x || clamped_y != y {
                x = clamped_x;
                y = clamped_y;
                swp_flags &= !window::SWP_NOMOVE;
            }
        }
    }

    if (action.kinds & WAK_INSERT_AFTER) != 0 {
        swp_flags &= !window::SWP_NOZORDER;
        if (action.modifiers & WAM_INSERT_AFTER_NO_OWNER) != 0 {
            swp_flags |= window::SWP_NOOWNERZORDER;
        }
    }

    if (action.kinds & WAK_VISIBILITY) != 0 {
        if action.visible != FALSE {
            swp_flags |= window::SWP_SHOWWINDOW;
        } else {
            swp_flags |= window::SWP_HIDEWINDOW;
        }
    } else if (action.kinds & WAK_PLACEMENT_STATE) != 0 && !was_visible {
        swp_flags |= window::SWP_HIDEWINDOW;
    }

    if (action.kinds & WAK_ACTIVATE) != 0 {
        if (action.modifiers & WAM_ACTIVATE_NO_ZORDER) == 0 {
            swp_flags &= !window::SWP_NOACTIVATE;
        }
    }

    let swp_noop =
        window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOZORDER | window::SWP_NOACTIVATE;
    if swp_flags != swp_noop {
        let insert_arg = if (swp_flags & window::SWP_NOZORDER) == 0 {
            after as HWND
        } else {
            null_mut()
        };
        if window::SetWindowPos(hwnd, insert_arg, x, y, cx, cy, swp_flags) == FALSE {
            return FALSE;
        }
        if !window::exists(h) {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
    }

    if (action.kinds & WAK_ACTIVATE) != 0 && window::IsWindowVisible(hwnd) != FALSE {
        if (action.modifiers & WAM_ACTIVATE_FOREGROUND) != 0 {
            let _ = input::SetForegroundWindow(hwnd);
        } else if (action.modifiers & (WAM_ACTIVATE_INPUT | WAM_ACTIVATE_NO_ZORDER)) != 0 {
            let _ = input::SetActiveWindow(hwnd);
        }
    }

    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
    const DPI_CONTEXT_SYSTEM_AWARE: isize = -2;
    const DPI_CONTEXT_PER_MONITOR_V2: isize = -4;
    const GW_HWNDNEXT: u32 = 2;
    const GW_HWNDPREV: u32 = 3;

    struct DpiGuard(isize);
    impl Drop for DpiGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = u32_misc::SetThreadDpiAwarenessContext(self.0);
                }
            }
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, style: u32, parent: HWND) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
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
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            20,
            20,
            220,
            140,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn apply_window_action_validation_and_negative_paths() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _dpi = DpiGuard(u32_misc::SetThreadDpiAwarenessContext(
                DPI_CONTEXT_SYSTEM_AWARE,
            ));
            let sys_win = make_window("wa_neg_sys", WS_OVERLAPPEDWINDOW | ws::VISIBLE, null_mut());
            assert!(!sys_win.is_null());

            // Non-PM thread and window rejected with ERROR_NOT_SUPPORTED.
            let ok_action = WindowAction {
                kinds: WAK_POSITION,
                position: POINT { x: 40, y: 40 },
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(sys_win, (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Switch thread to PMv2; system-aware window must still be rejected.
            let _ = u32_misc::SetThreadDpiAwarenessContext(DPI_CONTEXT_PER_MONITOR_V2);
            assert_eq!(
                NtUserApplyWindowAction(sys_win, (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            let pm_win = make_window("wa_neg_pm", WS_OVERLAPPEDWINDOW | ws::VISIBLE, null_mut());
            let child = make_window("wa_neg_child", ws::CHILD | ws::VISIBLE, pm_win);
            let msg_only = make_window("wa_neg_msg", 0, window::HWND_MESSAGE as HWND);
            assert!(!pm_win.is_null() && !child.is_null() && !msg_only.is_null());

            // Invalid / desktop / message-only handles.
            assert_eq!(
                NtUserApplyWindowAction(null_mut(), (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserApplyWindowAction(
                    0xDEADusize as HWND,
                    (&ok_action as *const WindowAction).cast()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserApplyWindowAction(
                    window::DESKTOP_HWND as HWND,
                    (&ok_action as *const WindowAction).cast()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserApplyWindowAction(msg_only, (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // Child window rejected.
            assert_eq!(
                NtUserApplyWindowAction(child, (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Foreign-thread access rejected with ERROR_WINDOW_OF_OTHER_THREAD.
            let target_h = pm_win as usize;
            let foreign = std::thread::spawn(move || {
                let _ = u32_misc::SetThreadDpiAwarenessContext(DPI_CONTEXT_PER_MONITOR_V2);
                let act = WindowAction {
                    kinds: WAK_POSITION,
                    position: POINT { x: 1, y: 1 },
                    ..WindowAction::default()
                };
                let ok =
                    NtUserApplyWindowAction(target_h as HWND, (&act as *const WindowAction).cast());
                (ok, crate::teb::last_error())
            });
            assert_eq!(foreign.join().unwrap(), (FALSE, e::WINDOW_OF_OTHER_THREAD));

            // Null and inaccessible source pointers.
            assert_eq!(NtUserApplyWindowAction(pm_win, null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserApplyWindowAction(pm_win, 0x10usize as *const u8),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // Switch thread back to system-aware briefly -> PM window on non-PM thread fails.
            let _ = u32_misc::SetThreadDpiAwarenessContext(DPI_CONTEXT_SYSTEM_AWARE);
            assert_eq!(
                NtUserApplyWindowAction(pm_win, (&ok_action as *const WindowAction).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let _ = u32_misc::SetThreadDpiAwarenessContext(DPI_CONTEXT_PER_MONITOR_V2);

            // Invalid flag / field combinations must fail atomically without moving pm_win.
            let mut before = RECT::default();
            assert_eq!(window::GetWindowRect(pm_win, &mut before), TRUE);

            let bad_cases: &[(WindowAction, u32)] = &[
                (
                    WindowAction {
                        kinds: 0x8000,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_SYSTEM_OPERATION,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_POSITION,
                        modifiers: 0x8000,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: 0,
                        modifiers: WAM_FRAME_BOUNDS,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_PLACEMENT_STATE,
                        placement_state: 4,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_PLACEMENT_STATE,
                        placement_state: WPS_ARRANGED,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_PLACEMENT_STATE,
                        modifiers: WAM_RESTORE_TO_MAXIMIZED,
                        placement_state: WPS_NORMAL,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_PLACEMENT_STATE,
                        modifiers: WAM_RESTORE_TO_NORMAL | WAM_RESTORE_TO_MAXIMIZED,
                        placement_state: WPS_MINIMIZED,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_PLACEMENT_STATE,
                        modifiers: WAM_RESTORE_TO_ARRANGED,
                        placement_state: WPS_MINIMIZED,
                        ..WindowAction::default()
                    },
                    err::ERROR_NOT_SUPPORTED,
                ),
                (
                    WindowAction {
                        kinds: WAK_POSITION | WAK_SIZE,
                        position: POINT { x: 99, y: 99 },
                        size: Size { cx: -1, cy: 100 },
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_NORMAL_RECT,
                        normal_rect: RECT::new(200, 10, 100, 50),
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_FIT_TO_MONITOR,
                        modifiers: WAM_WORK_AREA,
                        work_area: RECT::new(10, 50, 100, 20),
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_DISPLAY_CHANGE,
                        modifiers: WAM_DPI,
                        dpi: 48,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_INSERT_AFTER,
                        insert_after: pm_win as usize,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_INSERT_AFTER,
                        insert_after: child as usize,
                        ..WindowAction::default()
                    },
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    WindowAction {
                        kinds: WAK_INSERT_AFTER,
                        insert_after: 0xBEEF,
                        ..WindowAction::default()
                    },
                    e::INVALID_WINDOW_HANDLE,
                ),
            ];
            for (bad, expected_err) in bad_cases {
                crate::teb::set_last_error(0);
                assert_eq!(
                    NtUserApplyWindowAction(pm_win, (bad as *const WindowAction).cast()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), *expected_err);
            }
            let mut after = RECT::default();
            assert_eq!(window::GetWindowRect(pm_win, &mut after), TRUE);
            assert_eq!(after, before);

            assert_eq!(window::DestroyWindow(msg_only), TRUE);
            assert_eq!(window::DestroyWindow(pm_win), TRUE);
            assert_eq!(window::DestroyWindow(sys_win), TRUE);
        }
    }

    #[test]
    fn apply_window_action_unaligned_geometry_zorder_activation_placement_fit_and_dpi() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _dpi = DpiGuard(u32_misc::SetThreadDpiAwarenessContext(
                DPI_CONTEXT_PER_MONITOR_V2,
            ));
            let w1 = make_window("wa_pos_1", WS_OVERLAPPEDWINDOW, null_mut());
            let w2 = make_window("wa_pos_2", WS_OVERLAPPEDWINDOW | ws::VISIBLE, null_mut());
            assert!(!w1.is_null() && !w2.is_null());

            // 1. Empty valid action (WAK_NONE) succeeds without showing hidden w1.
            let empty = WindowAction::default();
            assert_eq!(
                NtUserApplyWindowAction(w1, (&empty as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsWindowVisible(w1), FALSE);

            // 2. Unaligned input buffer: position + size + show + foreground activate.
            let mut raw = [0u8; 104];
            let unaligned = raw.as_mut_ptr().add(1);
            let show_move = WindowAction {
                kinds: WAK_VISIBILITY | WAK_POSITION | WAK_SIZE | WAK_ACTIVATE,
                modifiers: WAM_FRAME_BOUNDS | WAM_ACTIVATE_FOREGROUND,
                visible: TRUE,
                position: POINT { x: 85, y: 95 },
                size: Size { cx: 310, cy: 205 },
                ..WindowAction::default()
            };
            unaligned.cast::<WindowAction>().write_unaligned(show_move);
            assert_eq!(NtUserApplyWindowAction(w1, unaligned), TRUE);
            assert_eq!(window::IsWindowVisible(w1), TRUE);
            assert_eq!(input::GetForegroundWindow(), w1);
            let mut rc = RECT::default();
            assert_eq!(window::GetWindowRect(w1, &mut rc), TRUE);
            assert_eq!(rc, RECT::new(85, 95, 395, 300));

            // 3. Z-order placement via WAK_INSERT_AFTER (place w1 directly after w2).
            let place_after = WindowAction {
                kinds: WAK_INSERT_AFTER,
                modifiers: WAM_INSERT_AFTER_NO_OWNER,
                insert_after: w2 as usize,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&place_after as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::GetWindow(w2, GW_HWNDNEXT), w1);
            assert_eq!(window::GetWindow(w1, GW_HWNDPREV), w2);

            // Activate input without altering Z-order (WAM_ACTIVATE_NO_ZORDER).
            let act_no_z = WindowAction {
                kinds: WAK_ACTIVATE,
                modifiers: WAM_ACTIVATE_INPUT | WAM_ACTIVATE_NO_ZORDER,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&act_no_z as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(input::GetActiveWindow(), w1);
            assert_eq!(window::GetWindow(w2, GW_HWNDNEXT), w1);

            // 4. Placement transitions: maximize -> minimize with restore-to-maximized + normalRect -> restore.
            let max_act = WindowAction {
                kinds: WAK_PLACEMENT_STATE,
                placement_state: WPS_MAXIMIZED,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&max_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsZoomed(w1), TRUE);

            let custom_normal = RECT::new(60, 70, 340, 260);
            let min_restore_max = WindowAction {
                kinds: WAK_PLACEMENT_STATE | WAK_NORMAL_RECT,
                modifiers: WAM_RESTORE_TO_MAXIMIZED,
                placement_state: WPS_MINIMIZED,
                normal_rect: custom_normal,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&min_restore_max as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsIconic(w1), TRUE);
            let mut wp = window::WINDOWPLACEMENT {
                length: std::mem::size_of::<window::WINDOWPLACEMENT>() as u32,
                flags: 0,
                show_cmd: 0,
                min_pos: POINT::default(),
                max_pos: POINT::default(),
                normal: RECT::default(),
            };
            assert_eq!(window::GetWindowPlacement(w1, &mut wp), TRUE);
            assert_ne!(wp.flags & WPF_RESTORETOMAXIMIZED, 0);
            let mut internal_rc = RECT::default();
            let _ = window::GetInternalWindowPos(w1, &mut internal_rc, null_mut());
            assert_eq!(internal_rc, custom_normal);

            // Restore to normal -> clears iconic/zoomed and restores custom_normal.
            let restore_act = WindowAction {
                kinds: WAK_PLACEMENT_STATE,
                placement_state: WPS_NORMAL,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&restore_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsIconic(w1), FALSE);
            assert_eq!(window::IsZoomed(w1), FALSE);
            assert_eq!(window::GetWindowRect(w1, &mut rc), TRUE);
            assert_eq!(rc, custom_normal);

            // Maximize then minimize with WAM_RESTORE_TO_NORMAL -> clears WPF_RESTORETOMAXIMIZED.
            assert_eq!(
                NtUserApplyWindowAction(w1, (&max_act as *const WindowAction).cast()),
                TRUE
            );
            let min_restore_norm = WindowAction {
                kinds: WAK_PLACEMENT_STATE,
                modifiers: WAM_RESTORE_TO_NORMAL,
                placement_state: WPS_MINIMIZED,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&min_restore_norm as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsIconic(w1), TRUE);
            assert_eq!(window::GetWindowPlacement(w1, &mut wp), TRUE);
            assert_eq!(wp.flags & WPF_RESTORETOMAXIMIZED, 0);

            // WPS_ARRANGED with explicit position + size clears iconic and sets arranged bounds.
            let arranged_act = WindowAction {
                kinds: WAK_PLACEMENT_STATE | WAK_POSITION | WAK_SIZE,
                placement_state: WPS_ARRANGED,
                position: POINT { x: 40, y: 50 },
                size: Size { cx: 300, cy: 200 },
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&arranged_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsIconic(w1), FALSE);
            assert_eq!(window::IsZoomed(w1), FALSE);
            assert_eq!(window::GetWindowRect(w1, &mut rc), TRUE);
            assert_eq!(rc, RECT::new(40, 50, 340, 250));

            // 5. Fit-to-monitor with explicit work area clamps oversized & out-of-bounds rect.
            let fit_act = WindowAction {
                kinds: WAK_POSITION | WAK_SIZE | WAK_FIT_TO_MONITOR,
                modifiers: WAM_WORK_AREA,
                position: POINT { x: 600, y: 500 },
                size: Size { cx: 500, cy: 150 },
                work_area: RECT::new(50, 60, 450, 360),
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&fit_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::GetWindowRect(w1, &mut rc), TRUE);
            assert_eq!(rc, RECT::new(50, 210, 450, 360));

            // 6. Display change with WAM_DPI updates reported window DPI.
            let dpi_act = WindowAction {
                kinds: WAK_DISPLAY_CHANGE,
                modifiers: WAM_DPI | WAM_SCALED_TO_MONITOR,
                dpi: 144,
                monitor_topology_id: 1,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&dpi_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::GetDpiForWindow(w1), 144);

            // 7. Hide via WAK_VISIBILITY and ensure placement change on hidden window stays hidden.
            let hide_act = WindowAction {
                kinds: WAK_VISIBILITY,
                visible: FALSE,
                ..WindowAction::default()
            };
            assert_eq!(
                NtUserApplyWindowAction(w1, (&hide_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsWindowVisible(w1), FALSE);
            assert_eq!(
                NtUserApplyWindowAction(w1, (&max_act as *const WindowAction).cast()),
                TRUE
            );
            assert_eq!(window::IsZoomed(w1), TRUE);
            assert_eq!(window::IsWindowVisible(w1), FALSE);

            assert_eq!(window::DestroyWindow(w1), TRUE);
            assert_eq!(window::DestroyWindow(w2), TRUE);
        }
    }
}
