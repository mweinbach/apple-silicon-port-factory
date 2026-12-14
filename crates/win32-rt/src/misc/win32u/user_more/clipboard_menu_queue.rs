//! Verified Win64 `NtUser*` clipboard, menu, queue, pump-hook, handle/timer
//! validation, DDE, theme broadcast, BSDR, auto-rotation, monitor paint, and
//! GUI thread-information syscalls (`user_more::clipboard_menu_queue`).
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, MIT/CC0) for live-verified
//!   Win10/Win11 x64 signatures, `USERTHREADINFOCLASS`, `NtUserDdeInitialize`
//!   error-code contract (`0` / `16399`), `NtUserValidateHandleSecure`,
//!   `NtUserValidateTimerCallback`, `NtUserRegisterBSDRWindow`,
//!   `NtUserQueryBSDRWindow`, `NtUserGetClipboardAccessToken`,
//!   `NtUserMNDragLeave`, `NtUserSendEventMessage`,
//!   `NtUserBroadcastThemeChangeEvent`, `NtUserSetAutoRotation`,
//!   `NtUserPaintMonitor`, `NtUserQueryInformationThread`, and
//!   `NtUserSetInformationThread`.
//! - ReactOS (`win32ss/user/ntuser/{message,misc,object,timer}.c`,
//!   `msgqueue.h`, GPL/LGPL) for `IntInitMessagePumpHook`,
//!   `IntUninitMessagePumpHook`, `NtUserSetThreadState` (`QF_*` mask),
//!   `NtUserValidateHandleSecure`, and `NtUserValidateTimerCallback`.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   arity cross-checks.

use crate::advapi32;
use crate::kernel32::{module as k32_module, threads as k32_threads};
use crate::misc::{gdi32, imm32};
use crate::types::*;
use crate::user32::{
    cursor, e, guest, input, message, misc as u32_misc, monitor, window, LPARAM, RECT, WPARAM,
};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xc000_0003u32 as NTSTATUS;
const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xc000_0004u32 as NTSTATUS;
const STATUS_ACCESS_VIOLATION_LOCAL: NTSTATUS = 0xc000_0005u32 as NTSTATUS;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as NTSTATUS;

const CURRENT_PROCESS_PSEUDO: HANDLE = (-1isize) as HANDLE;
const CURRENT_THREAD_PSEUDO: HANDLE = (-2isize) as HANDLE;

const DMLERR_NO_ERROR: u32 = 0;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_SYS_ERROR: u32 = 0x400F; // 16399 per System Informer ntuser.h

const WM_THEMECHANGED: u32 = 0x031A;
const WM_BSDR_NOTIFY: u32 = 0x0329;

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;
const COLOR_DESKTOP: i32 = 1;

const USER_THREAD_FLAGS: u32 = 1;
const USER_THREAD_TASK_NAME: u32 = 2;
const USER_THREAD_HUNG_STATUS: u32 = 4;
const USER_THREAD_SET_CONVERTIBLE_STATE: u32 = 15;
const USER_THREAD_SET_DOCK_STATE: u32 = 16;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

// ===========================================================================
// Clipboard Access Token
// ===========================================================================

/// Opens a token handle representing the clipboard owner's process when the
/// clipboard currently holds data or an owner (`NtUserGetClipboardAccessToken`).
///
/// Partial: single-process guest runtime opens the current guest process token;
/// cross-process UIPI/AppContainer clipboard isolation is unavailable.
pub unsafe extern "win64" fn NtUserGetClipboardAccessToken(
    token_handle: *mut HANDLE,
    desired_access: u32,
) -> BOOL {
    if token_handle.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(token_handle as usize, std::mem::size_of::<HANDLE>(), true) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    if desired_access == 0 {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    if !u32_misc::clipboard_has_data_or_owner() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let mut tok: HANDLE = null_mut();
    if advapi32::OpenProcessToken(CURRENT_PROCESS_PSEUDO, desired_access, &mut tok) == FALSE {
        return FALSE;
    }
    token_handle.write_unaligned(tok);
    TRUE
}

// ===========================================================================
// Menu Scaling & Drag Leave
// ===========================================================================

/// Enables per-monitor DPI scaling of menu bar metrics for the calling process.
pub unsafe extern "win64" fn NtUserEnablePerMonitorMenuScaling() -> BOOL {
    u32_misc::enable_per_monitor_menu_scaling()
}

/// Notifies an active popup menu tracking session on the calling thread that
/// a drag pointer has left the menu surface.
pub unsafe extern "win64" fn NtUserMNDragLeave() -> BOOL {
    u32_misc::mn_drag_leave()
}

// ===========================================================================
// Queue Attachment, Message Pump Hooks & Thread State Flags
// ===========================================================================

/// Returns `TRUE` if the calling thread's message queue is currently attached
/// to another thread via `AttachThreadInput`.
pub unsafe extern "win64" fn NtUserIsQueueAttached() -> BOOL {
    input::IsThreadMessageQueueAttached(0)
}

/// Increments the calling thread's message-pump hook reference count.
pub unsafe extern "win64" fn NtUserDoInitMessagePumpHook() -> BOOL {
    message::do_init_message_pump_hook()
}

/// Decrements the calling thread's message-pump hook reference count; returns
/// `FALSE` if no hook is active on the calling thread.
pub unsafe extern "win64" fn NtUserDoUninitMessagePumpHook() -> BOOL {
    message::do_uninit_message_pump_hook()
}

/// Updates user-modifiable per-thread queue flags (`QF_FMENUSTATUSBREAK`,
/// `QF_FMENUSTATUS`, `QF_FF10STATUS`, `QF_TABSWITCHING`, `QF_DIALOGACTIVE`)
/// and returns the previous flags bitmask.
pub unsafe extern "win64" fn NtUserSetThreadState(state: i32, mask: i32) -> u32 {
    message::set_thread_state(state, mask)
}

// ===========================================================================
// Handle & Timer Callback Validation, Direct Event Message
// ===========================================================================

/// Validates whether `handle` refers to a live guest USER object (`HWND`,
/// `HMENU`, `HICON`/`HCURSOR`, `HACCEL`, `HHOOK`, `HDWP`, `HIMC`, `HWINSTA`,
/// or `HDESK`). Returns `1` (`TRUE`) when valid, `0` (`FALSE`, with
/// `ERROR_INVALID_HANDLE`) otherwise.
pub unsafe extern "win64" fn NtUserValidateHandleSecure(handle: HANDLE) -> BOOL {
    let h = handle as usize;
    if h == 0 {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let valid = h == window::DESKTOP_HWND
        || window::exists(h)
        || u32_misc::IsMenu(h) != FALSE
        || cursor::is_valid_cursor_or_icon(h)
        || u32_misc::is_valid_accel(h)
        || u32_misc::is_valid_hook(h)
        || window::is_valid_dwp(h)
        || imm32::context_owner(h).is_some()
        || u32_misc::is_station_or_desktop(h);
    if valid {
        TRUE
    } else {
        fail_bool(err::ERROR_INVALID_HANDLE)
    }
}

/// Validates whether `timer_proc` is registered as the callback of an active
/// non-system timer (`WM_TIMER`) in the current guest process.
pub unsafe extern "win64" fn NtUserValidateTimerCallback(timer_proc: isize) -> BOOL {
    message::validate_timer_callback(timer_proc as usize)
}

/// Synchronously dispatches an event message directly to a live window's
/// window procedure without queuing.
pub unsafe extern "win64" fn NtUserSendEventMessage(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND || !window::exists(h) {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let _ = message::send_message(h, msg, wp, lp);
    TRUE
}

// ===========================================================================
// Kernel-Side DDE Service Instance Lifecycle
// ===========================================================================

#[derive(Clone, Copy)]
struct DdeKernelInst {
    hwnd: usize,
    _flags: i32,
    _client_ctx: usize,
}

fn dde_instances() -> &'static Mutex<HashMap<usize, DdeKernelInst>> {
    static INSTS: OnceLock<Mutex<HashMap<usize, DdeKernelInst>>> = OnceLock::new();
    INSTS.get_or_init(Default::default)
}

static NEXT_DDE_INST: AtomicUsize = AtomicUsize::new(0x6D00_0010);

/// Creates a guest-local DDE instance handle and its hidden service window.
/// Returns a DDE error code (`DMLERR_NO_ERROR = 0` on success,
/// `DMLERR_INVALIDPARAMETER = 0x4006` or `DMLERR_SYS_ERROR = 0x400F` on error).
pub unsafe extern "win64" fn NtUserDdeInitialize(
    instance: *mut HANDLE,
    instance_window: *mut HWND,
    monitor_flags: *mut u32,
    flags: i32,
    client_ctx: usize,
) -> u32 {
    if instance.is_null() || instance_window.is_null() || monitor_flags.is_null() {
        return DMLERR_INVALIDPARAMETER;
    }
    if !guest::valid(instance as usize, std::mem::size_of::<HANDLE>(), true)
        || !guest::valid(instance_window as usize, std::mem::size_of::<HWND>(), true)
        || !guest::valid(monitor_flags as usize, 4, true)
    {
        return DMLERR_SYS_ERROR;
    }
    // Create a hidden service window on the calling thread (`STATIC` class).
    let class_w: [u16; 7] = [b'S' as u16, b'T' as u16, b'A' as u16, b'T' as u16, b'I' as u16, b'C' as u16, 0];
    let hwnd = window::CreateWindowExW(
        0,
        class_w.as_ptr(),
        null(),
        0,
        0,
        0,
        0,
        0,
        null_mut(),
        0,
        null_mut(),
        null_mut(),
    );
    if hwnd.is_null() {
        return DMLERR_SYS_ERROR;
    }
    let handle = NEXT_DDE_INST.fetch_add(4, Ordering::Relaxed);
    dde_instances()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            handle,
            DdeKernelInst {
                hwnd: hwnd as usize,
                _flags: flags,
                _client_ctx: client_ctx,
            },
        );
    instance.write_unaligned(handle as HANDLE);
    instance_window.write_unaligned(hwnd);
    monitor_flags.write_unaligned(0);
    DMLERR_NO_ERROR
}

/// Destroys a DDE instance created by `NtUserDdeInitialize` and tears down its
/// hidden service window.
pub unsafe extern "win64" fn NtUserCsDdeUninitialize(inst: HANDLE) -> BOOL {
    let key = inst as usize;
    if key == 0 {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let removed = dde_instances()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    let Some(entry) = removed else {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    };
    if window::exists(entry.hwnd) {
        let _ = window::DestroyWindow(entry.hwnd as HWND);
    }
    TRUE
}

// ===========================================================================
// Theme Broadcast, BSDR Window, Auto-Rotation & Monitor Painting
// ===========================================================================

/// Posts `WM_THEMECHANGED` (`0x031A`) with `(wp, lp)` to every live top-level
/// guest window.
pub unsafe extern "win64" fn NtUserBroadcastThemeChangeEvent(wp: WPARAM, lp: LPARAM) -> BOOL {
    for h in window::top_level_windows() {
        if window::exists(h) {
            message::post_message(h, WM_THEMECHANGED, wp, lp);
        }
    }
    TRUE
}

static BSDR_WINDOW: AtomicUsize = AtomicUsize::new(0);

/// Registers the guest-local BSDR (Blocked Shutdown Resolver) window handle
/// and, when `notification_code != 0`, posts internal notification `0x0329`
/// (`wParam = notification_code`, `lParam = -1`) to the registered window.
///
/// Partial: single-process guest-local scope; does not enforce `SeTcbPrivilege`.
pub unsafe extern "win64" fn NtUserRegisterBSDRWindow(
    hwnd: HWND,
    notification_code: u32,
) -> BOOL {
    let h = hwnd as usize;
    if h != 0 {
        if h == window::DESKTOP_HWND || !window::exists(h) {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
        BSDR_WINDOW.store(h, Ordering::Release);
    }
    if notification_code != 0 {
        let target = BSDR_WINDOW.load(Ordering::Acquire);
        if target != 0 && window::exists(target) {
            message::post_message(
                target,
                WM_BSDR_NOTIFY,
                notification_code as WPARAM,
                (-1isize) as LPARAM,
            );
        }
    }
    TRUE
}

/// Returns the registered guest-local BSDR window handle, or `NULL` if none is
/// registered or the previously registered window has been destroyed.
pub unsafe extern "win64" fn NtUserQueryBSDRWindow() -> HWND {
    let h = BSDR_WINDOW.load(Ordering::Acquire);
    if h != 0 && window::exists(h) {
        h as HWND
    } else {
        if h != 0 {
            let _ = BSDR_WINDOW.compare_exchange(h, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        null_mut()
    }
}

/// Toggles guest display auto-rotation enablement (`AR_DISABLED` bit observed
/// through `GetAutoRotationState` / `NtUserGetAutoRotationState`).
///
/// Partial: updates guest rotation state without rotating host hardware displays.
pub unsafe extern "win64" fn NtUserSetAutoRotation(enable: u32) -> BOOL {
    u32_misc::set_auto_rotation(enable != 0)
}

/// Paints the desktop background (`COLOR_DESKTOP`) for a validated `HMONITOR`
/// into `hdc`, clipped to `*rect` (or the monitor's full rectangle when `rect`
/// is null).
pub unsafe extern "win64" fn NtUserPaintMonitor(
    hmonitor: usize,
    hdc: usize,
    rect: *const RECT,
) -> BOOL {
    let mut mi = [0u8; 40];
    mi[0..4].copy_from_slice(&40u32.to_le_bytes());
    if monitor::GetMonitorInfoW(hmonitor, mi.as_mut_ptr()) == FALSE {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let obj_type = gdi32::GetObjectType(hdc);
    if obj_type != OBJ_DC && obj_type != OBJ_MEMDC {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let paint_rc = if rect.is_null() {
        RECT {
            left: i32::from_le_bytes([mi[4], mi[5], mi[6], mi[7]]),
            top: i32::from_le_bytes([mi[8], mi[9], mi[10], mi[11]]),
            right: i32::from_le_bytes([mi[12], mi[13], mi[14], mi[15]]),
            bottom: i32::from_le_bytes([mi[16], mi[17], mi[18], mi[19]]),
        }
    } else {
        if !guest::valid(rect as usize, std::mem::size_of::<RECT>(), false) {
            return fail_bool(err::ERROR_NOACCESS);
        }
        rect.read_unaligned()
    };
    let brush = u32_misc::GetSysColorBrush(COLOR_DESKTOP);
    if brush == 0 {
        return FALSE;
    }
    (u32_misc::FillRect(hdc, &paint_rc, brush) != 0) as BOOL
}

// ===========================================================================
// GUI Thread Information (NtUserQueryInformationThread / SetInformationThread)
// ===========================================================================

unsafe fn resolve_thread_tid(handle: HANDLE) -> Option<u32> {
    if handle == CURRENT_THREAD_PSEUDO {
        return Some(crate::teb::thread_id());
    }
    if handle.is_null() {
        return None;
    }
    let tid = k32_threads::GetThreadId(handle);
    (tid != 0).then_some(tid)
}

/// Queries per-thread GUI information (`USERTHREADINFOCLASS`:
/// `UserThreadFlags = 1`, `UserThreadTaskName = 2`,
/// `UserThreadHungStatus = 4`).
///
/// Partial: CSRSS desktop/shutdown-list classes (`0`, `11`) return
/// `STATUS_INVALID_INFO_CLASS`.
pub unsafe extern "win64" fn NtUserQueryInformationThread(
    thread_handle: HANDLE,
    info_class: u32,
    info: *mut u8,
    info_len: u32,
) -> NTSTATUS {
    let Some(tid) = resolve_thread_tid(thread_handle) else {
        return STATUS_INVALID_HANDLE;
    };
    if info.is_null() || info_len == 0 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !guest::valid(info as usize, info_len as usize, true) {
        return STATUS_ACCESS_VIOLATION_LOCAL;
    }
    match info_class {
        USER_THREAD_FLAGS => {
            if info_len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let flags = message::query_thread_user_flags(tid);
            info.cast::<u32>().write_unaligned(flags);
            STATUS_SUCCESS
        }
        USER_THREAD_TASK_NAME => {
            if info_len < 2 || (info_len & 1) != 0 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut path_buf = [0u16; 260];
            let written = k32_module::GetModuleFileNameW(
                null_mut(),
                path_buf.as_mut_ptr(),
                path_buf.len() as u32,
            ) as usize;
            let full = &path_buf[..written.min(path_buf.len())];
            let start = full
                .iter()
                .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
                .map_or(0, |i| i + 1);
            let name = if start < full.len() {
                &full[start..]
            } else {
                &[b'g' as u16, b'u' as u16, b'e' as u16, b's' as u16, b't' as u16]
            };
            let needed_bytes = (name.len() + 1) * 2;
            if (info_len as usize) < needed_bytes {
                return STATUS_BUFFER_TOO_SMALL;
            }
            for (i, &unit) in name.iter().enumerate() {
                info.cast::<u16>().add(i).write_unaligned(unit);
            }
            info.cast::<u16>().add(name.len()).write_unaligned(0);
            STATUS_SUCCESS
        }
        USER_THREAD_HUNG_STATUS => {
            if info_len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let timeout_ms = info.cast::<u32>().read_unaligned();
            let hung = message::thread_is_hung(tid, timeout_ms) as u32;
            info.cast::<u32>().write_unaligned(hung);
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

/// Updates per-thread GUI information (`USERTHREADINFOCLASS`:
/// `UserThreadFlags = 1` with 8-byte payload and settable bit `0x20000`,
/// `UserThreadSetConvertibleState = 15`, `UserThreadSetDockState = 16`).
///
/// Partial: CSRSS desktop/shutdown/shell classes return
/// `STATUS_INVALID_INFO_CLASS`.
pub unsafe extern "win64" fn NtUserSetInformationThread(
    thread_handle: HANDLE,
    info_class: u32,
    info: *const u8,
    info_len: u32,
) -> NTSTATUS {
    let Some(tid) = resolve_thread_tid(thread_handle) else {
        return STATUS_INVALID_HANDLE;
    };
    if info.is_null() || info_len == 0 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !guest::valid(info as usize, info_len as usize, false) {
        return STATUS_ACCESS_VIOLATION_LOCAL;
    }
    match info_class {
        USER_THREAD_FLAGS => {
            if info_len != 8 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let val = info.cast::<u64>().read_unaligned();
            if !message::set_thread_user_flags(tid, val) {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_SUCCESS
        }
        USER_THREAD_SET_CONVERTIBLE_STATE => {
            if info_len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let val = info.cast::<u32>().read_unaligned();
            u32_misc::set_convertible_slate_override(if val != 0 { 1 } else { 0 });
            STATUS_SUCCESS
        }
        USER_THREAD_SET_DOCK_STATE => {
            if info_len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let val = info.cast::<u32>().read_unaligned();
            u32_misc::set_system_docked_override(if val != 0 { 1 } else { 0 });
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}
