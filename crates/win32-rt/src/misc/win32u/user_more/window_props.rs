//! Verified Win64 `NtUser*` window property, feedback, dialog, DPI, band,
//! desktop-affinity, and min/max syscalls (`user_more::window_props`).
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, MIT/CC0) for live-verified
//!   Win10/Win11 x64 signatures and remarks (`NtUserGetWindowFeedbackSetting`,
//!   `NtUserSetWindowFeedbackSetting`, `NtUserSetDialogControlDpiChangeBehavior`,
//!   `NtUserSetDialogPointer`, `NtUserSetMsgBox`,
//!   `NtUserCheckWindowThreadDesktop`, `NtUserMinMaximize`,
//!   `NtUserSetWindowBand`, `NtUserSetForegroundWindowForApplication`,
//!   `NtUserForceWindowToDpiForTest`, `NtUserSetDpiForWindow`,
//!   `NtUserDeferWindowDpiChanges`, `NtUserRestoreWindowDpiChanges`,
//!   `NtUserEnsureDpiDepSysMetCacheForPlateau`).
//! - ReactOS (`win32ss/include/ntuser.h`, `win32ss/user/ntuser/{simplecall,
//!   winpos}.c`, GPL/LGPL) for `HWNDPARAM_ROUTINE_SETDIALOGPOINTER`,
//!   `HWND_ROUTINE_SETMSGBOX`, and `NtUserMinMaximize`.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   arity cross-checks.
//! - Microsoft Learn Win32 SDK & Wine 12 `include/winuser.h` (`FEEDBACK_TYPE`,
//!   `GWFS_INCLUDE_ANCESTORS`, `DIALOG_CONTROL_DPI_CHANGE_BEHAVIORS`,
//!   LGPL-2.1-or-later).

use crate::types::*;
use crate::user32::{e, guest, input, message, misc as u32_misc, window};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;

const FEEDBACK_MIN: u32 = 1; // FEEDBACK_TOUCH_CONTACTVISUALIZATION
const FEEDBACK_MAX_VALID: u32 = 11; // FEEDBACK_GESTURE_PRESSANDTAP
const GWFS_INCLUDE_ANCESTORS: u32 = 0x0000_0001;

const DCDC_VALID_MASK: u32 = 0x0003; // DCDC_DISABLE_FONT_UPDATE | DCDC_DISABLE_RELAYOUT
const DLGWINDOWEXTRA: usize = 30;

const ZBID_DESKTOP: u32 = 1;
const ZBID_MAX: u32 = 18;

const SW_HIDE: i32 = 0;
const SW_MINIMIZE: u32 = 6;
const SW_MAX: u32 = 11;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;

const DPI_MIN: u32 = 96;
const DPI_MAX: u32 = 480;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn is_zorder_sentinel(h: usize) -> bool {
    matches!(h, 0 | 1 | usize::MAX) || h == (-2isize as usize)
}

// ===========================================================================
// Window Feedback Settings (NtUserGetWindowFeedbackSetting / Set)
// ===========================================================================

/// Retrieves a per-window (or ancestor-inherited) touch/pen visual feedback
/// configuration (`FEEDBACK_TYPE` 1..=11).
///
/// Partial: stores and inherits guest per-window feedback flags; no native
/// touch-contact visualization ring renderer is active on macOS.
pub unsafe extern "win64" fn NtUserGetWindowFeedbackSetting(
    hwnd: HWND,
    feedback: u32,
    flags: u32,
    p_size: *mut u32,
    config: *mut u8,
) -> BOOL {
    let h = hwnd as usize;
    if !window::exists(h) {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    if !(FEEDBACK_MIN..=FEEDBACK_MAX_VALID).contains(&feedback)
        || (flags & !GWFS_INCLUDE_ANCESTORS) != 0
        || p_size.is_null()
    {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(p_size as usize, 4, true) {
        return fail_bool(err::ERROR_NOACCESS);
    }

    let slot = feedback as usize;
    let include_ancestors = (flags & GWFS_INCLUDE_ANCESTORS) != 0;
    let mut cur = h;
    let mut found: Option<bool> = None;
    for _ in 0..64 {
        let Some(w) = window::get(cur) else {
            break;
        };
        let (val, parent) = {
            let d = w.data();
            (d.feedback_settings[slot], d.parent)
        };
        if let Some(enabled) = val {
            found = Some(enabled);
            break;
        }
        if !include_ancestors || parent == 0 || parent == cur || parent == window::DESKTOP_HWND {
            break;
        }
        cur = parent;
    }

    let Some(enabled) = found else {
        return FALSE;
    };

    const CONFIG_BYTES: u32 = 4;
    if config.is_null() {
        p_size.write_unaligned(CONFIG_BYTES);
        return TRUE;
    }
    let cap = p_size.read_unaligned();
    p_size.write_unaligned(CONFIG_BYTES);
    if cap < CONFIG_BYTES {
        return fail_bool(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::valid(config as usize, CONFIG_BYTES as usize, true) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let out_val: BOOL = if enabled { TRUE } else { FALSE };
    config.cast::<BOOL>().write_unaligned(out_val);
    TRUE
}

/// Sets or resets (`configuration == NULL && size == 0`) a per-window
/// touch/pen visual feedback configuration (`FEEDBACK_TYPE` 1..=11).
///
/// Partial: stores per-window guest feedback state observable via
/// `NtUserGetWindowFeedbackSetting`; no native touch-ring renderer exists.
pub unsafe extern "win64" fn NtUserSetWindowFeedbackSetting(
    hwnd: HWND,
    feedback: u32,
    flags: u32,
    size: u32,
    configuration: *const u8,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    if !(FEEDBACK_MIN..=FEEDBACK_MAX_VALID).contains(&feedback) || flags != 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let slot = feedback as usize;
    if configuration.is_null() {
        if size != 0 {
            return fail_bool(err::ERROR_INVALID_PARAMETER);
        }
        w.data().feedback_settings[slot] = None;
        return TRUE;
    }
    if size != 4 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(configuration as usize, 4, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let val = configuration.cast::<BOOL>().read_unaligned();
    w.data().feedback_settings[slot] = Some(val != FALSE);
    TRUE
}

// ===========================================================================
// Dialog DPI Change Behavior, Dialog Pointer & MsgBox Flag
// ===========================================================================

/// Configures per-monitor DPI scaling overrides (`DCDC_DISABLE_FONT_UPDATE`,
/// `DCDC_DISABLE_RELAYOUT`) for a dialog child control. Honored during parent
/// DPI relayout (`user32::window::dpi_changes::notify_with_relayout`).
pub unsafe extern "win64" fn NtUserSetDialogControlDpiChangeBehavior(
    hwnd: HWND,
    mask: u32,
    values: u32,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    if (mask & !DCDC_VALID_MASK) != 0 || (values & !DCDC_VALID_MASK) != 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let mut d = w.data();
    d.dialog_ctrl_dpi_behavior = (d.dialog_ctrl_dpi_behavior & !mask) | (values & mask);
    TRUE
}

/// Associates a dialog state pointer with a window whose class reserves at
/// least `DLGWINDOWEXTRA` (30) extra bytes, marking `builtin_class` as dialog
/// (`#32770`) when non-zero (ReactOS `HWNDPARAM_ROUTINE_SETDIALOGPOINTER`).
pub unsafe extern "win64" fn NtUserSetDialogPointer(hwnd: HWND, ptr: usize) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let mut d = w.data();
    if d.extra.len() < DLGWINDOWEXTRA {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    d.dialog_pointer = ptr;
    if ptr != 0 {
        if d.builtin_class.is_none() {
            d.builtin_class = Some("#32770");
        }
    }
    TRUE
}

/// Marks a live window with the Win32 `WFMSGBOX` flag so default processing
/// handles `WM_COPY` by copying the window caption/text to the clipboard.
pub unsafe extern "win64" fn NtUserSetMsgBox(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    w.data().is_msgbox = true;
    TRUE
}

// ===========================================================================
// Desktop Affinity, Min/Max, Z-Order Band & Application Foreground
// ===========================================================================

/// Verifies that `hwnd` is a live window whose owner thread resides on the
/// same desktop as `thread_id` (Win10/11 2-arg `NtUserCheckWindowThreadDesktop`).
pub unsafe extern "win64" fn NtUserCheckWindowThreadDesktop(hwnd: HWND, thread_id: u32) -> BOOL {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    if thread_id == 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let caller_tid = crate::teb::thread_id();
    let tid_known = thread_id == caller_tid
        || message::has_queue(thread_id)
        || !window::windows_of_thread(thread_id).is_empty();
    if !tid_known {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if u32_misc::same_desktop(w.tid, thread_id) {
        TRUE
    } else {
        fail_bool(err::ERROR_ACCESS_DENIED)
    }
}

/// Minimizes, maximizes, or restores a non-desktop, non-message-only window
/// (`SW_*` commands `0..=11`). Returns `STATUS_SUCCESS` (0) on success.
///
/// Partial: animation flags beyond hide modifier are not animated on macOS.
pub unsafe extern "win64" fn NtUserMinMaximize(
    hwnd: HWND,
    show_command: u32,
    flags: i32,
) -> NTSTATUS {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return STATUS_INVALID_HANDLE;
    }
    let Some(w) = window::get(h) else {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return STATUS_INVALID_HANDLE;
    };
    let (message_only, destroying) = {
        let d = w.data();
        (d.message_only, d.destroying)
    };
    if message_only || destroying {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return STATUS_INVALID_HANDLE;
    }
    if show_command > SW_MAX {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return STATUS_INVALID_PARAMETER;
    }
    let effective_cmd = if flags != 0 && show_command == SW_MINIMIZE {
        SW_HIDE
    } else {
        show_command as i32
    };
    let _ = window::ShowWindow(hwnd, effective_cmd);
    STATUS_SUCCESS
}

/// Sets the Z-order window band for a top-level window and updates its Z-order
/// relative to `insert_after`.
///
/// Switching bands requires IAM even when the process can create a
/// topmost UIAccess window (win32kfull 26100.863, RVAs f974c and f9785).
pub unsafe extern "win64" fn NtUserSetWindowBand(
    hwnd: HWND,
    insert_after: HWND,
    band: u32,
) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let current = {
        let d = w.data();
        if d.style & crate::user32::ws::CHILD != 0 || d.message_only || d.destroying {
            return fail_bool(err::ERROR_ACCESS_DENIED);
        }
        d.window_band
    };
    let tid = crate::teb::thread_id();
    let desktop = if current != ZBID_DESKTOP || band == window::ZBID_UIACCESS {
        let Some(access) = super::super::iam284::iam_access(tid) else {
            return fail_bool(err::ERROR_ACCESS_DENIED);
        };
        Some(access.desktop_gen())
    } else {
        None
    };
    if band == 0 || band > ZBID_MAX {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if band != ZBID_DESKTOP && (band != window::ZBID_UIACCESS
        || !window::UIACCESS_ZORDER.load(std::sync::atomic::Ordering::Acquire))
    {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let after = if is_zorder_sentinel(insert_after as usize) {
        None
    } else {
        let Some(other) = window::get(insert_after as usize) else {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        };
        Some(other)
    };
    if !insert_after.is_null() {
        // A foreign queue only acknowledges enqueue, not successful placement.
        if current != band && w.tid != tid {
            return fail_bool(err::ERROR_ACCESS_DENIED);
        }
        // WM_WINDOWPOSCHANGING may revoke IAM, destroy either window, or
        // change the band itself. Never expose a speculative band to it.
        if window::SetWindowPos(hwnd, insert_after, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) == FALSE {
            return FALSE;
        }
    }
    let changed = window::with_position_targets(&w, after.as_ref(), |live| {
        let mut d = live.data();
        if d.window_band != current || d.destroying || d.message_only
            || d.style & crate::user32::ws::CHILD != 0
        {
            return false;
        }
        // Serialize publication with both window destruction and IAM revocation.
        let _grant = if let Some(generation) = desktop {
            let Some(access) = super::super::iam284::iam_access(tid) else {
                return false;
            };
            if access.desktop_gen() != generation {
                return false;
            }
            Some(access)
        } else {
            None
        };
        d.window_band = band;
        true
    });
    if changed != Some(true) {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    TRUE
}

/// Brings a guest application top-level window to the foreground.
///
/// Partial: operates within the guest process's virtual desktop only.
pub unsafe extern "win64" fn NtUserSetForegroundWindowForApplication(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND || !window::exists(h) {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    input::SetForegroundWindow(hwnd)
}

// ===========================================================================
// Per-Window DPI Overrides, Deferral & Plateau System Metrics Cache
// ===========================================================================

/// Forces a window's reported DPI (`GetDpiForWindow`) to a test DPI (`96..=480`).
pub unsafe extern "win64" fn NtUserForceWindowToDpiForTest(hwnd: HWND, dpi: u32) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    if !(DPI_MIN..=DPI_MAX).contains(&dpi) {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    w.data().override_dpi = Some(dpi);
    TRUE
}

/// Explicitly sets a window's DPI (`96..=480`) and dispatches `WM_DPICHANGED`
/// plus PMv2 child-control relayout (honoring `DCDC_DISABLE_RELAYOUT`) unless
/// DPI changes are deferred via `NtUserDeferWindowDpiChanges`.
pub unsafe extern "win64" fn NtUserSetDpiForWindow(hwnd: HWND, dpi: u32) -> NTSTATUS {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return STATUS_INVALID_HANDLE;
    }
    let Some(w) = window::get(h) else {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return STATUS_INVALID_HANDLE;
    };
    if !(DPI_MIN..=DPI_MAX).contains(&dpi) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return STATUS_INVALID_PARAMETER;
    }
    let old_dpi = window::GetDpiForWindow(hwnd);
    let deferred = {
        let mut d = w.data();
        if d.dpi_changes_deferred {
            d.deferred_dpi = Some(dpi);
            true
        } else {
            d.override_dpi = Some(dpi);
            false
        }
    };
    if !deferred && old_dpi != dpi {
        window::apply_dpi_change(h, old_dpi, dpi);
    }
    STATUS_SUCCESS
}

/// Defers DPI change notifications and overrides for `hwnd` until
/// `NtUserRestoreWindowDpiChanges` is called.
pub unsafe extern "win64" fn NtUserDeferWindowDpiChanges(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let mut d = w.data();
    if !d.dpi_changes_deferred {
        d.pre_defer_dpi = d.override_dpi;
        d.dpi_changes_deferred = true;
    }
    TRUE
}

/// Ends DPI change deferral for `hwnd` and either applies a deferred DPI
/// transition (emitting `WM_DPICHANGED`) or restores the pre-override DPI.
pub unsafe extern "win64" fn NtUserRestoreWindowDpiChanges(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let old_dpi = window::GetDpiForWindow(hwnd);
    let pending_apply = {
        let mut d = w.data();
        if !d.dpi_changes_deferred && d.override_dpi.is_none() {
            return fail_bool(err::ERROR_INVALID_PARAMETER);
        }
        d.dpi_changes_deferred = false;
        if let Some(target) = d.deferred_dpi.take() {
            d.override_dpi = Some(target);
            Some(target)
        } else {
            d.override_dpi = d.pre_defer_dpi.take();
            None
        }
    };
    if let Some(new_dpi) = pending_apply {
        if old_dpi != new_dpi {
            window::apply_dpi_change(h, old_dpi, new_dpi);
        }
    }
    TRUE
}

const PLATEAU_METRICS: [i32; 12] = [2, 3, 4, 11, 12, 15, 20, 21, 30, 31, 49, 50];

fn dpi_plateau_cache() -> &'static Mutex<HashMap<u32, [i32; PLATEAU_METRICS.len()]>> {
    static CACHE: OnceLock<Mutex<HashMap<u32, [i32; PLATEAU_METRICS.len()]>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Ensures the DPI-dependent system metrics cache is populated for a valid
/// Windows DPI plateau (`96..=480`, multiple of 24 = 25% scaling increments).
pub unsafe extern "win64" fn NtUserEnsureDpiDepSysMetCacheForPlateau(dpi: u32) -> BOOL {
    if !(DPI_MIN..=DPI_MAX).contains(&dpi) || (dpi % 24) != 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let mut vals = [0i32; PLATEAU_METRICS.len()];
    for (slot, &sm) in vals.iter_mut().zip(&PLATEAU_METRICS) {
        *slot = u32_misc::GetSystemMetricsForDpi(sm, dpi);
    }
    dpi_plateau_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dpi, vals);
    TRUE
}
