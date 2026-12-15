//! Guest-local Win64 `win32u.dll` console control syscall (`win32u::con294`)
//! and its real guest-only console consumers backed by the `bitmap282`
//! `"ConsoleWindowClass"` console window.
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserConsoleControl(command: u32, info: *mut c_void, info_len: u32) -> NTSTATUS`:
//!   dispatches Windows `CONSOLECONTROL` commands `0..=6` on a 24-byte
//!   2-byte-aligned read/write guest struct buffer:
//!   - `command > 6`: sets `LastError = ERROR_INVALID_PARAMETER (87)` via
//!     `UserSetLastStatus(STATUS_INVALID_PARAMETER, TRUE)` and returns
//!     `STATUS_UNSUCCESSFUL (0xC0000001)`.
//!   - `info.is_null() || info_len == 0 || info_len > 24`: returns
//!     `STATUS_INVALID_PARAMETER (0xC000000D)` preserving `LastError`.
//!   - Odd-aligned or inaccessible/read-only `info`: returns
//!     `STATUS_UNSUCCESSFUL (0xC0000001)` (matching `ProbeForRead`/`ProbeForWrite`
//!     alignment `2` SEH catch).
//!   - `0` (reserved): returns `STATUS_INVALID_PARAMETER (0xC000000D)`.
//!   - `1` (`ConsoleNotifyConsoleApplication`, 8-byte `CONSOLE_PROCESS_INFO`):
//!     validates `dwProcessId` against the current process, rejects unsupported
//!     flag bits (`dwFlags & !CPI_NEWPROCESSWINDOW != 0`) with
//!     `STATUS_NOT_SUPPORTED`, and when `CPI_NEWPROCESSWINDOW (0x1)` is set,
//!     grants foreground activation via `user32::input::allow_foreground_activation()`.
//!   - `2` (`ConsoleFullscreenSwitch`, 24 bytes): matches retail Win11
//!     `10.0.26100.863` (`0x12f64b..0x12f681`): returns `STATUS_NOT_SUPPORTED`
//!     (`0xC00000BB`) for `info_len == 24` and `STATUS_INVALID_PARAMETER`
//!     otherwise.
//!   - `3` (`ConsoleSetCaretInfo`, 24-byte `CONSOLE_CARET_INFO { hwnd, rc }`):
//!     validates `hwnd` under `window::with_live_window`; on invalid/destroying
//!     `hwnd` sets `LastError = ERROR_INVALID_PARAMETER` and returns
//!     `STATUS_SUCCESS` without updating state or firing WinEvent (matching both
//!     Win10 `19041` and Win11 `26100`). On valid `hwnd`, stores desktop console
//!     caret `(hwnd, w.tid, rc)` (consumed by `GetGUIThreadInfo` while
//!     `ConsoleSetForeground` is active and no regular Win32 caret exists) and
//!     dispatches `EVENT_OBJECT_LOCATIONCHANGE (0x800B)` with `OBJID_CARET (-8)`,
//!     `CHILDID_SELF (0)` to live `SetWinEventHook` subscribers, revalidating the
//!     guest `info` buffer before write-back.
//!   - `4` (`ConsoleReserveKeys`, 16-byte `CONSOLE_RESERVE_KEYS { hwnd, dwReserveKeys }`):
//!     validates `hwnd` under `window::with_live_window` (`ERROR_INVALID_WINDOW_HANDLE`
//!     + `STATUS_INVALID_PARAMETER` on invalid handle), rejects unsupported reserve
//!     bits (`dwReserveKeys & !(CONSOLE_ALTPRTSC | CONSOLE_PRTSC) != 0`) with
//!     `STATUS_NOT_SUPPORTED` without mutating existing reservations, and records
//!     the supported PrintScreen reservation bits (`0x10 = CONSOLE_ALTPRTSC`,
//!     `0x20 = CONSOLE_PRTSC`) on the window's owning thread (consumed by
//!     `console_key_reserved` in `user32::input` to bypass `RegisterHotKey`
//!     interception of `VK_SNAPSHOT` for the focused console window, matching
//!     `win32kfull!xxxScanSysQueue`).
//!   - `5` (`ConsoleSetForeground`, 16-byte `CONSOLE_SETFOREGROUND { hProcess, bForeground }`):
//!     validates `hProcess` as a process handle with `PROCESS_SET_INFORMATION (0x200)`
//!     (`STATUS_INVALID_HANDLE`, `STATUS_OBJECT_TYPE_MISMATCH`, `STATUS_ACCESS_DENIED`)
//!     and toggles the process `W32PF_CONSOLEHOST | W32PF_CONSOLEFOREGROUND (0x04080000)`
//!     state consumed by `GetGUIThreadInfo` (`console_caret_for_gui_thread`).
//!   - `6` (`ConsoleSetWindowOwner`, 16-byte `CONSOLE_SETWINDOWOWNER { hwnd, pid, tid }`):
//!     matches Win11 `10.0.26100.863` (`0x12f324..0x12f41f`): validates live
//!     current-process `hwnd` under `window::with_live_window`
//!     (`ERROR_INVALID_WINDOW_HANDLE` + `STATUS_ACCESS_DENIED`), current `pid`,
//!     and live `tid` belonging to the process (`STATUS_ACCESS_DENIED`), and
//!     stores `(pid, tid)` as the window's console owner (consumed by
//!     `GetWindowThreadProcessId` and `NtUserQueryWindow` classes `0` and `2`,
//!     while class `1` continues returning the real creating PID).
//!
//! # Internal hooks
//! - `console_caret_for_gui_thread(no_active_foreground: bool)`: supplies the
//!   live console caret to `user32!GetGUIThreadInfo` when `ConsoleSetForeground`
//!   is active and no regular Win32 caret exists.
//! - `console_key_reserved(target_hwnd: usize, vk: u8, alt: bool)`: reports
//!   active PrintScreen reservations to `user32::input` hotkey dispatch.
//! - `console_window_owner(hwnd: usize)`: supplies active console owner
//!   overrides to `user32!GetWindowThreadProcessId` and `NtUserQueryWindow`.
//! - `retire_console_window(hwnd: usize)`: clears owner overrides, key
//!   reservations, and desktop console caret tied to `hwnd` on window teardown.
//! - `retire_console_thread(tid: u32)`: clears key reservations, owner
//!   overrides targeting `tid`, and any console caret owned by `tid` on thread
//!   exit.
//!
//! # Investigation & withheld items (static retail PE/PDB analysis)
//! - **USER32 `#` counterpart**: None. Retail `user32.dll` (`10.0.19041`/`10.0.26100`)
//!   exports `ConsoleControl` as a **named** export (`#1594` Win10/11, `#1589` Win7;
//!   `cmd != 7` -> `NtUserConsoleControl`, `cmd == 7` -> CSRSS `UserpEndTask`), not an
//!   unnamed `#` ordinal, and `user32!ConsoleControl` is absent from Wine 12's
//!   `user32.spec` / `db/wine12_exports.tsv`.
//! - **`kernel32!ConsoleSubst`**: Absent from retail Win7/10/11 x64 `kernel32.dll`
//!   and `kernelbase.dll`; remains withheld.
//! - **`kernel32!SetConsoleLocalEUDC`**: Retail `#1333` (Win10/11 RVA `0x730a0`,
//!   Win7 `#1257` RVA `0x65510`, L3 call `0x03000021` -> `conhostv1!SrvSetConsoleLocalEUDC`
//!   -> `RegisterLocalEUDC` / `GetFitLocalEUDCFont`) registers 1bpp DBCS EUDC glyph
//!   bitmaps consumed by the VDM text-cell rasterizer in `kernel32::console::eudc369`.
//!
//! # Primary factual ABI & consumer evidence
//! Verified with `llvm-objdump -d` and PDB symbol inspection against retail
//! Microsoft images and public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`:
//!   `NtUserConsoleControl` (`0x62d50`), `xxxConsoleControl` (`0x62e68`),
//!   `xxxUserNotifyConsoleApplication` (`0x631b8`), `xxxSetConsoleCaretInfo` (`0x63874`).
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb`:
//!   `NtUserConsoleControl` (`0xabca0`), `xxxConsoleControl` (`0xabdb8`),
//!   `xxxUserNotifyConsoleApplication` (`0xac0d0`), `xxxSetConsoleCaretInfo` (`0xaf5b8`).
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserConsoleControl` (`0x12f190`, error paths `0x12f29f`, `0x12f2b3`)
//!   - `xxxConsoleControl` (`0x12f2c0`: cmd 1 `0x12f683`, cmd 2 `0x12f64b` -> `0xC00000BB`,
//!     cmd 3 `0x12f63c`, cmd 4 `0x12f614` -> `pti+0x39c`, cmd 5 `0x12f424` ->
//!     `ppi+0x0c |= / &= ~0x04080000`, cmd 6 `0x12f324` -> `pWnd+0x148 / +0x14c`)
//!   - `_GetGUIThreadInfo` (`0x1d28f8`: `0x1d29e8` tests `ppi+0x0c & 0x04000000`,
//!     `0x1d2b41..0x1d2b66` copies `rpdesk+0x88` `hwndCaret` & `+0x90` `rcCaret`)
//!   - `NtUserQueryWindow` (`0x188f10`: class 0 `0x189039` reads `pWnd+0x14c`,
//!     class 1 `0x189065` reads real `PsGetThreadProcessId`, class 2 `0x1890cc`
//!     reads `pWnd+0x148`)
//!   - `xxxScanSysQueue` (`0x28d5a7..0x28d5d2`: tests `VK_SNAPSHOT (0x2C)` against
//!     `pti+0x39c` bits `0x10` with Alt and `0x20` without Alt)
//! - Retail `user32.dll` (`GetWindowThreadProcessId` `0x3b65c..0x3b665`): reads
//!   `pWnd+0x14c` (`*lpdwProcessId`) and `pWnd+0x148` (return `tid`).
//!
//! # Lock ordering
//! Strictly `window::table() -> CON_STATE` (with `Window::data()` always
//! released before taking `CON_STATE`). Never call `user32::window` table
//! helpers inside `window::with_live_window`, and never hold `CON_STATE` while
//! calling into `user32::window`, `user32::input`, `user32::message`,
//! `user32::misc`, `kernel32::process`, `ntdll`, or `thread`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::handles;
use crate::kernel32::{memory, process};
use crate::ntdll::{
    self, STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::thread;
use crate::types::{err, HANDLE, NTSTATUS};
use crate::user32::{input, message, misc as u32_misc, set_error, window, RECT};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

const MAX_CONSOLE_CONTROL_CMD: u32 = 6;
const MAX_CONSOLE_CONTROL_INFO: usize = 24;
const MAX_RESERVE_KEY_ENTRIES: usize = 65_536;
const MAX_WINDOW_OWNER_ENTRIES: usize = 65_536;

const CONSOLE_NOTIFY_APPLICATION: u32 = 1;
const CONSOLE_FULLSCREEN_SWITCH: u32 = 2;
const CONSOLE_SET_CARET_INFO: u32 = 3;
const CONSOLE_RESERVE_KEYS: u32 = 4;
const CONSOLE_SET_FOREGROUND: u32 = 5;
const CONSOLE_SET_WINDOW_OWNER: u32 = 6;

const CPI_NEWPROCESSWINDOW: u32 = 0x0000_0001;
const PROCESS_SET_INFORMATION: u32 = 0x0000_0200;

const VK_SNAPSHOT: u8 = 0x2C;
const CONSOLE_ALTPRTSC: u32 = 0x0000_0010;
const CONSOLE_PRTSC: u32 = 0x0000_0020;
const CONSOLE_RESERVE_KEYS_SUPPORTED: u32 = CONSOLE_ALTPRTSC | CONSOLE_PRTSC;

const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
const OBJID_CARET: i32 = -8;
const CHILDID_SELF: i32 = 0;

const OBJECT_BASIC_INFO_SIZE: usize = 56;

#[derive(Clone, Copy)]
struct ConsoleCaret {
    hwnd: usize,
    tid: u32,
    rc: RECT,
}

#[derive(Clone, Copy)]
struct ReserveKeysEntry {
    hwnd: usize,
    bits: u32,
}

#[derive(Default)]
struct ConsoleControlState {
    /// Process `W32PF_CONSOLEHOST | W32PF_CONSOLEFOREGROUND` (`0x04080000`),
    /// toggled by `ConsoleSetForeground (5)` and consulted by `GetGUIThreadInfo`.
    console_host_foreground: bool,
    /// Desktop console caret (`rpdesk+0x88` in Win11 26100), updated by
    /// `ConsoleSetCaretInfo (3)` and cleared on window or thread teardown.
    caret: Option<ConsoleCaret>,
    /// Per-thread `fsReserveKeys` (`pti+0x39c` in Win11 26100), updated by
    /// `ConsoleReserveKeys (4)`, consulted for `VK_SNAPSHOT`, and cleared on
    /// reserving window teardown or thread exit.
    reserve_keys: HashMap<u32, ReserveKeysEntry>,
    /// Per-window `(dwProcessId, dwThreadId)` (`pWnd+0x14c / +0x148` in Win11 26100),
    /// updated by `ConsoleSetWindowOwner (6)` and cleared on window or thread teardown.
    window_owners: HashMap<usize, (u32, u32)>,
}

fn state() -> &'static Mutex<ConsoleControlState> {
    static CON_STATE: OnceLock<Mutex<ConsoleControlState>> = OnceLock::new();
    CON_STATE.get_or_init(|| Mutex::new(ConsoleControlState::default()))
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
fn read_i32_le(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
fn read_usize_le(buf: &[u8], off: usize) -> usize {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap()) as usize
}

/// Validates a non-desktop, live, non-destroying guest HWND allowed by job UI
/// restrictions, returning its owning thread ID. Must not be called inside
/// `window::with_live_window` or while holding `CON_STATE`.
fn validate_live_hwnd(h: usize) -> Option<u32> {
    if h == 0 || h == window::DESKTOP_HWND || !process::job_allows_session_handle(h) {
        return None;
    }
    window::get(h).and_then(|w| (!w.data().destroying).then_some(w.tid))
}

/// Checks whether `tid` is a live thread in the current process without
/// entering `user32::window::table()`.
fn is_live_process_thread(tid: u32) -> bool {
    if tid == 0 {
        return false;
    }
    if tid == teb::thread_id() {
        return true;
    }
    if let Some(t) = thread::find_by_tid(tid) {
        return t.exit_code().is_none();
    }
    message::has_queue(tid)
}

/// Resolves a `ConsoleSetForeground` process handle with `PROCESS_SET_INFORMATION`
/// (`0x200`), matching `ObReferenceObjectByHandle` + `PsGetProcessWin32Process`
/// in Win11 `10.0.26100.863` (`0x12f42d..0x12f4be`).
unsafe fn validate_console_foreground_process(h: HANDLE) -> Result<(), NTSTATUS> {
    if h == handles::CURRENT_PROCESS {
        return Ok(());
    }
    if h == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let Some(obj) = handles::get(h) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    if obj.type_name() != "Process" {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let mut basic = [0u8; OBJECT_BASIC_INFO_SIZE];
    let st = ntdll::NtQueryObject(
        h,
        0, // ObjectBasicInformation
        basic.as_mut_ptr(),
        OBJECT_BASIC_INFO_SIZE as u32,
        std::ptr::null_mut(),
    );
    if st != STATUS_SUCCESS {
        return Err(STATUS_INVALID_HANDLE);
    }
    let granted = read_u32_le(&basic, 4);
    if (granted & PROCESS_SET_INFORMATION) != PROCESS_SET_INFORMATION {
        return Err(STATUS_ACCESS_DENIED);
    }
    // Only the current guest process has a Win32 PROCESSINFO in this runtime;
    // retail returns STATUS_INVALID_HANDLE when PsGetProcessWin32Process is NULL.
    if !process::is_self(h) {
        return Err(STATUS_INVALID_HANDLE);
    }
    Ok(())
}

/// Clears per-window console owner overrides, key reservations tied to `hwnd`,
/// and desktop console caret state when `hwnd` is destroyed
/// (`user32::window::free_window`).
pub(crate) fn retire_console_window(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.window_owners.remove(&hwnd);
    g.reserve_keys.retain(|_, entry| entry.hwnd != hwnd);
    if g.caret.is_some_and(|c| c.hwnd == hwnd) {
        g.caret = None;
    }
}

/// Clears per-thread console key reservations, console window owner overrides
/// targeting `tid`, and any console caret owned by `tid` when a guest thread
/// exits (`user32::message::detach_queue`).
pub(crate) fn retire_console_thread(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.reserve_keys.remove(&tid);
    g.window_owners.retain(|_, &mut (_, owner_tid)| owner_tid != tid);
    if g.caret.is_some_and(|c| c.tid == tid) {
        g.caret = None;
    }
}

/// Consumer hook for `user32!GetGUIThreadInfo` (matching Win11 `10.0.26100.863`
/// `_GetGUIThreadInfo` `0x1d29dc..0x1d29ef`, `0x1d2b41..0x1d2b66`).
///
/// Exposed only when no regular Win32 caret is active, a target thread exists,
/// `ConsoleSetForeground` (`W32PF_CONSOLEHOST`) is active, and the stored
/// console caret HWND and owning thread are still live. Does not set
/// `GUI_CARETBLINKING`.
pub(crate) fn console_caret_for_gui_thread(no_active_foreground: bool) -> Option<(usize, RECT, bool)> {
    if no_active_foreground {
        return None;
    }
    let caret = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        if !g.console_host_foreground {
            return None;
        }
        g.caret?
    };
    if validate_live_hwnd(caret.hwnd) == Some(caret.tid) && is_live_process_thread(caret.tid) {
        Some((caret.hwnd, caret.rc, false))
    } else {
        retire_console_window(caret.hwnd);
        None
    }
}

/// Consumer hook for `user32!GetWindowThreadProcessId` and
/// `win32u!NtUserQueryWindow` classes `0` (`UniqueProcessId`) and `2`
/// (`UniqueThreadId`).
pub(crate) fn console_window_owner(hwnd: usize) -> Option<(u32, u32)> {
    if hwnd == 0 {
        return None;
    }
    let owner = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        g.window_owners.get(&hwnd).copied()?
    };
    if is_live_process_thread(owner.1) {
        Some(owner)
    } else {
        retire_console_thread(owner.1);
        None
    }
}

/// Consumer hook for `user32::input` (`native_key_with_target` and
/// `inject::keyboard`), matching `win32kfull!xxxScanSysQueue` (`0x28d5a7..0x28d5d2`).
///
/// Returns `true` when `vk == VK_SNAPSHOT` and the focused window's thread
/// reserved the corresponding PrintScreen key (`CONSOLE_ALTPRTSC = 0x10` with
/// Alt, `CONSOLE_PRTSC = 0x20` without Alt), allowing the key to bypass
/// `RegisterHotKey` interception and reach the console window directly.
pub(crate) fn console_key_reserved(target_hwnd: usize, vk: u8, alt: bool) -> bool {
    if vk != VK_SNAPSHOT
        || target_hwnd == 0
        || target_hwnd == window::DESKTOP_HWND
        || !process::job_allows_session_handle(target_hwnd)
    {
        return false;
    }
    let mask = if alt { CONSOLE_ALTPRTSC } else { CONSOLE_PRTSC };
    let matched = window::with_live_window(target_hwnd, |w| {
        if w.data().destroying {
            return None;
        }
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        let entry = g.reserve_keys.get(&w.tid).copied()?;
        ((entry.bits & mask) != 0).then_some((w.tid, entry.hwnd))
    })
    .flatten();
    let Some((tid, src_hwnd)) = matched else {
        return false;
    };
    if !is_live_process_thread(tid) {
        retire_console_thread(tid);
        return false;
    }
    if src_hwnd == target_hwnd {
        return true;
    }
    if validate_live_hwnd(src_hwnd).is_some() {
        true
    } else {
        retire_console_window(src_hwnd);
        false
    }
}

unsafe fn xxx_console_control(command: u32, buf: &[u8]) -> NTSTATUS {
    match command {
        CONSOLE_NOTIFY_APPLICATION => {
            if buf.len() != 8 {
                return STATUS_INVALID_PARAMETER;
            }
            let pid = read_u32_le(buf, 0);
            let flags = read_u32_le(buf, 4);
            if pid != std::process::id() {
                return STATUS_INVALID_PARAMETER;
            }
            if (flags & !CPI_NEWPROCESSWINDOW) != 0 {
                return STATUS_NOT_SUPPORTED;
            }
            if (flags & CPI_NEWPROCESSWINDOW) != 0 {
                let _ = input::allow_foreground_activation();
            }
            STATUS_SUCCESS
        }
        CONSOLE_FULLSCREEN_SWITCH => {
            if buf.len() != 24 {
                return STATUS_INVALID_PARAMETER;
            }
            // Exact Win11 10.0.26100.863 behavior (`0x12f66f..0x12f681`):
            // legacy VGA fullscreen switch was removed and returns STATUS_NOT_SUPPORTED.
            STATUS_NOT_SUPPORTED
        }
        CONSOLE_SET_CARET_INFO => {
            if buf.len() != 24 {
                return STATUS_INVALID_PARAMETER;
            }
            let hwnd = read_usize_le(buf, 0);
            let rc = RECT {
                left: read_i32_le(buf, 8),
                top: read_i32_le(buf, 12),
                right: read_i32_le(buf, 16),
                bottom: read_i32_le(buf, 20),
            };
            let job_ok = hwnd != 0
                && hwnd != window::DESKTOP_HWND
                && process::job_allows_session_handle(hwnd);
            let updated = job_ok
                && window::with_live_window(hwnd, |w| {
                    if w.data().destroying {
                        return false;
                    }
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    g.caret = Some(ConsoleCaret { hwnd, tid: w.tid, rc });
                    true
                })
                .unwrap_or(false);
            if !updated {
                // Retail Win10 19041 (`0x62fa8..0x62fbb`) & Win11 26100
                // (`0x12f644..0x12f649`, `0x23ddf8`): sets LastError = 87 and
                // still returns STATUS_SUCCESS without mutating caret or firing WinEvent.
                set_error(err::ERROR_INVALID_PARAMETER);
                return STATUS_SUCCESS;
            }
            u32_misc::dispatch_win_event(
                EVENT_OBJECT_LOCATIONCHANGE,
                hwnd,
                OBJID_CARET,
                CHILDID_SELF,
            );
            STATUS_SUCCESS
        }
        CONSOLE_RESERVE_KEYS => {
            if buf.len() != 16 {
                return STATUS_INVALID_PARAMETER;
            }
            let hwnd = read_usize_le(buf, 0);
            let raw_bits = read_u32_le(buf, 8);
            let job_ok = hwnd != 0
                && hwnd != window::DESKTOP_HWND
                && process::job_allows_session_handle(hwnd);
            let res = if job_ok {
                window::with_live_window(hwnd, |w| {
                    if w.data().destroying {
                        return Err((
                            Some(err::ERROR_INVALID_WINDOW_HANDLE),
                            STATUS_INVALID_PARAMETER,
                        ));
                    }
                    if (raw_bits & !CONSOLE_RESERVE_KEYS_SUPPORTED) != 0 {
                        return Err((None, STATUS_NOT_SUPPORTED));
                    }
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    if raw_bits == 0 {
                        g.reserve_keys.remove(&w.tid);
                    } else {
                        if !g.reserve_keys.contains_key(&w.tid)
                            && (g.reserve_keys.len() >= MAX_RESERVE_KEY_ENTRIES
                                || g.reserve_keys.try_reserve(1).is_err())
                        {
                            return Err((None, STATUS_NO_MEMORY));
                        }
                        g.reserve_keys
                            .insert(w.tid, ReserveKeysEntry { hwnd, bits: raw_bits });
                    }
                    Ok(w.tid)
                })
                .unwrap_or(Err((
                    Some(err::ERROR_INVALID_WINDOW_HANDLE),
                    STATUS_INVALID_PARAMETER,
                )))
            } else {
                Err((
                    Some(err::ERROR_INVALID_WINDOW_HANDLE),
                    STATUS_INVALID_PARAMETER,
                ))
            };
            match res {
                Ok(owner_tid) => {
                    if raw_bits != 0
                        && owner_tid != teb::thread_id()
                        && !is_live_process_thread(owner_tid)
                    {
                        retire_console_thread(owner_tid);
                    }
                    STATUS_SUCCESS
                }
                Err((last_err, status)) => {
                    if let Some(code) = last_err {
                        set_error(code);
                    }
                    status
                }
            }
        }
        CONSOLE_SET_FOREGROUND => {
            if buf.len() != 16 {
                return STATUS_INVALID_PARAMETER;
            }
            let h_proc = read_usize_le(buf, 0) as HANDLE;
            let fg = read_u32_le(buf, 8) != 0;
            if let Err(st) = validate_console_foreground_process(h_proc) {
                return st;
            }
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            g.console_host_foreground = fg;
            STATUS_SUCCESS
        }
        CONSOLE_SET_WINDOW_OWNER => {
            if buf.len() != 16 {
                return STATUS_INVALID_PARAMETER;
            }
            let hwnd = read_usize_le(buf, 0);
            let pid = read_u32_le(buf, 8);
            let tid = read_u32_le(buf, 12);
            let job_ok = hwnd != 0
                && hwnd != window::DESKTOP_HWND
                && process::job_allows_session_handle(hwnd);
            let owner_live = pid == std::process::id() && is_live_process_thread(tid);
            let res = if job_ok {
                window::with_live_window(hwnd, |w| {
                    if w.data().destroying {
                        return Err((
                            Some(err::ERROR_INVALID_WINDOW_HANDLE),
                            STATUS_ACCESS_DENIED,
                        ));
                    }
                    if !owner_live {
                        return Err((None, STATUS_ACCESS_DENIED));
                    }
                    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                    if tid == w.tid {
                        g.window_owners.remove(&hwnd);
                    } else {
                        if !g.window_owners.contains_key(&hwnd)
                            && (g.window_owners.len() >= MAX_WINDOW_OWNER_ENTRIES
                                || g.window_owners.try_reserve(1).is_err())
                        {
                            return Err((None, STATUS_NO_MEMORY));
                        }
                        g.window_owners.insert(hwnd, (pid, tid));
                    }
                    Ok(())
                })
                .unwrap_or(Err((
                    Some(err::ERROR_INVALID_WINDOW_HANDLE),
                    STATUS_ACCESS_DENIED,
                )))
            } else {
                Err((
                    Some(err::ERROR_INVALID_WINDOW_HANDLE),
                    STATUS_ACCESS_DENIED,
                ))
            };
            match res {
                Ok(()) => {
                    if tid != teb::thread_id() && !is_live_process_thread(tid) {
                        retire_console_thread(tid);
                        return STATUS_ACCESS_DENIED;
                    }
                    STATUS_SUCCESS
                }
                Err((last_err, status)) => {
                    if let Some(code) = last_err {
                        set_error(code);
                    }
                    status
                }
            }
        }
        _ => STATUS_INVALID_PARAMETER,
    }
}

/// Dispatches Win32k console control commands (`win32kfull!NtUserConsoleControl`,
/// Win10 `10.0.19041.329` RVA `0x62d50`, Win11 `10.0.22000.194` RVA `0xabca0`,
/// Win11 `10.0.26100.863` RVA `0x12f190`).
pub unsafe extern "win64" fn NtUserConsoleControl(
    command: u32,
    info: *mut c_void,
    info_len: u32,
) -> NTSTATUS {
    if command > MAX_CONSOLE_CONTROL_CMD {
        set_error(err::ERROR_INVALID_PARAMETER);
        return STATUS_UNSUCCESSFUL;
    }
    let len = info_len as usize;
    if len > MAX_CONSOLE_CONTROL_INFO || info.is_null() || len == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let addr = info as usize;
    if (addr & 1) != 0 || !memory::guest_io_accessible(addr, len, true) {
        return STATUS_UNSUCCESSFUL;
    }
    let mut buf = [0u8; MAX_CONSOLE_CONTROL_INFO];
    if memory::read_guest_io_bytes(info.cast::<u8>(), &mut buf[..len]).is_err() {
        return STATUS_UNSUCCESSFUL;
    }
    let status = xxx_console_control(command, &buf[..len]);
    // Revalidate guest output writability after command execution: ConsoleSetCaretInfo
    // dispatches SetWinEventHook callbacks that may VirtualProtect or VirtualFree `info`.
    if !memory::guest_io_accessible(addr, len, true)
        || memory::write_guest_io_bytes(info.cast::<u8>(), &buf[..len]).is_err()
    {
        return STATUS_UNSUCCESSFUL;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::{file, threads};
    use crate::types::{FALSE, HWND, TRUE};
    use crate::user32::{class, controls, defproc, wm, ws, MSG, TEST_SERIAL};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const VK_MENU: u16 = 0x12;
    const MOD_ALT: u32 = 0x0001;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    static TEST_WEVT_COUNT: AtomicU32 = AtomicU32::new(0);
    static TEST_WEVT_DESTROY_HWND: AtomicUsize = AtomicUsize::new(0);
    static TEST_WEVT_PROTECT_PAGE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_caret_win_event_cb(
        _hook: usize,
        event: u32,
        hwnd: usize,
        id_object: i32,
        id_child: i32,
        _tid: u32,
        _time: u32,
    ) {
        if event == EVENT_OBJECT_LOCATIONCHANGE
            && id_object == OBJID_CARET
            && id_child == CHILDID_SELF
        {
            TEST_WEVT_COUNT.fetch_add(1, Ordering::AcqRel);
            let destroy = TEST_WEVT_DESTROY_HWND.swap(0, Ordering::AcqRel);
            if destroy != 0 && destroy == hwnd {
                let _ = window::DestroyWindow(destroy as HWND);
            }
            let page = TEST_WEVT_PROTECT_PAGE.swap(0, Ordering::AcqRel);
            if page != 0 {
                let mut old_prot = 0u32;
                let _ = memory::VirtualProtect(
                    page as *mut c_void,
                    4096,
                    PAGE_READONLY,
                    &mut old_prot,
                );
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleProcessInfo {
        pid: u32,
        flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleCaretInfo {
        hwnd: HWND,
        rc: RECT,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleReserveKeys {
        hwnd: HWND,
        reserve_keys: u32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleSetForeground {
        h_process: HANDLE,
        foreground: i32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleSetWindowOwner {
        hwnd: HWND,
        pid: u32,
        tid: u32,
    }

    const _: () = assert!(std::mem::size_of::<ConsoleProcessInfo>() == 8);
    const _: () = assert!(std::mem::size_of::<ConsoleCaretInfo>() == 24);
    const _: () = assert!(std::mem::size_of::<ConsoleReserveKeys>() == 16);
    const _: () = assert!(std::mem::size_of::<ConsoleSetForeground>() == 16);
    const _: () = assert!(std::mem::size_of::<ConsoleSetWindowOwner>() == 16);

    unsafe fn make_test_window(cls: &[u16]) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null_mut(),
            ws::POPUP,
            10,
            10,
            64,
            64,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn console_control_abi_and_real_consumers() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Reset clean console control state before starting.
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                *g = ConsoleControlState::default();
            }
            TEST_WEVT_COUNT.store(0, Ordering::Release);
            TEST_WEVT_DESTROY_HWND.store(0, Ordering::Release);
            TEST_WEVT_PROTECT_PAGE.store(0, Ordering::Release);

            let cls = crate::strings::to_wide_z("Con294NativeTestCls");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);

            let mut con = file::GetConsoleWindow();
            if con.is_null() {
                let _ = file::AllocConsole();
                con = file::GetConsoleWindow();
            }
            assert!(!con.is_null());
            assert_eq!(window::IsWindow(con), TRUE);

            let w1 = make_test_window(&cls);
            let w2 = make_test_window(&cls);
            assert!(!w1.is_null() && !w2.is_null());

            let cur_pid = process::GetCurrentProcessId();
            let cur_tid = teb::thread_id();

            // 1. Outer validation: cmd > 6 sets LastError = 87 & returns STATUS_UNSUCCESSFUL.
            #[repr(C, align(8))]
            struct Aligned32([u8; 32]);
            let mut dummy = Aligned32([0u8; 32]);
            set_error(0x2940_0001);
            assert_eq!(
                NtUserConsoleControl(7, dummy.0.as_mut_ptr().cast(), 8),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // cmd 0, NULL, len 0, len 25 -> STATUS_INVALID_PARAMETER preserving LastError.
            set_error(0x2940_0002);
            assert_eq!(
                NtUserConsoleControl(0, dummy.0.as_mut_ptr().cast(), 8),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(NtUserConsoleControl(1, null_mut(), 8), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtUserConsoleControl(1, dummy.0.as_mut_ptr().cast(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUserConsoleControl(1, dummy.0.as_mut_ptr().cast(), 25),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), 0x2940_0002);

            // Odd-aligned pointer -> STATUS_UNSUCCESSFUL.
            assert_eq!(
                NtUserConsoleControl(1, dummy.0.as_mut_ptr().add(1).cast(), 8),
                STATUS_UNSUCCESSFUL
            );

            // 2. Command 2 (ConsoleFullscreenSwitch): Win11 26100 -> STATUS_NOT_SUPPORTED.
            assert_eq!(
                NtUserConsoleControl(CONSOLE_FULLSCREEN_SWITCH, dummy.0.as_mut_ptr().cast(), 16),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUserConsoleControl(CONSOLE_FULLSCREEN_SWITCH, dummy.0.as_mut_ptr().cast(), 24),
                STATUS_NOT_SUPPORTED
            );

            // 3. Command 1 (ConsoleNotifyConsoleApplication): unlocks LockSetForegroundWindow
            //    only when CPI_NEWPROCESSWINDOW (1) is set; rejects unsupported flag bits.
            let mut bad_pi = ConsoleProcessInfo { pid: 0x7FFF_9999, flags: 1 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_NOTIFY_APPLICATION,
                    (&mut bad_pi as *mut ConsoleProcessInfo).cast(),
                    8,
                ),
                STATUS_INVALID_PARAMETER
            );
            window::ShowWindow(w1, window::SW_SHOW);
            window::ShowWindow(w2, window::SW_SHOW);
            assert_eq!(input::SetForegroundWindow(w1), TRUE);
            assert_eq!(input::GetForegroundWindow(), w1);
            assert_eq!(input::LockSetForegroundWindow(1), TRUE);
            assert_eq!(input::SetForegroundWindow(w2), FALSE);

            for bad_flags in [0x2u32, 0x3, 0x8000_0000] {
                let mut pi_bad_flags = ConsoleProcessInfo { pid: cur_pid, flags: bad_flags };
                assert_eq!(
                    NtUserConsoleControl(
                        CONSOLE_NOTIFY_APPLICATION,
                        (&mut pi_bad_flags as *mut ConsoleProcessInfo).cast(),
                        8,
                    ),
                    STATUS_NOT_SUPPORTED
                );
                assert_eq!(input::SetForegroundWindow(w2), FALSE);
            }

            let mut pi_no_flag = ConsoleProcessInfo { pid: cur_pid, flags: 0 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_NOTIFY_APPLICATION,
                    (&mut pi_no_flag as *mut ConsoleProcessInfo).cast(),
                    8,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(input::SetForegroundWindow(w2), FALSE);

            // 2-byte-aligned (non-4/8-byte-aligned) buffer succeeds via byte-level IO.
            let unaligned_pi = dummy.0.as_mut_ptr().add(2);
            let pi_allow = ConsoleProcessInfo { pid: cur_pid, flags: CPI_NEWPROCESSWINDOW };
            std::ptr::copy_nonoverlapping(
                (&pi_allow as *const ConsoleProcessInfo).cast::<u8>(),
                unaligned_pi,
                8,
            );
            assert_eq!(
                NtUserConsoleControl(CONSOLE_NOTIFY_APPLICATION, unaligned_pi.cast(), 8),
                STATUS_SUCCESS
            );
            assert_eq!(input::SetForegroundWindow(w2), TRUE);
            assert_eq!(input::GetForegroundWindow(), w2);

            // 4. Commands 3 (ConsoleSetCaretInfo) & 5 (ConsoleSetForeground) -> GetGUIThreadInfo.
            let ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null_mut());
            assert!(!ev.is_null());
            let mut fg_bad = ConsoleSetForeground { h_process: null_mut(), foreground: 1, pad: 0 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_bad as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_INVALID_HANDLE
            );
            fg_bad.h_process = ev;
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_bad as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            let h_ro = process::OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, FALSE, cur_pid);
            assert!(!h_ro.is_null());
            fg_bad.h_process = h_ro;
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_bad as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_ACCESS_DENIED
            );
            threads::CloseHandle(h_ro);
            threads::CloseHandle(ev);

            // Invalid HWND in ConsoleSetCaretInfo sets LastError = 87 & returns STATUS_SUCCESS.
            let mut caret_bad = ConsoleCaretInfo {
                hwnd: 0xDEAD_BEEFusize as HWND,
                rc: RECT { left: 1, top: 2, right: 3, bottom: 4 },
            };
            set_error(0);
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_CARET_INFO,
                    (&mut caret_bad as *mut ConsoleCaretInfo).cast(),
                    24,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid 2-byte-aligned caret on bitmap282 console window, hidden until ConsoleSetForeground(TRUE).
            let caret_ok = ConsoleCaretInfo {
                hwnd: con,
                rc: RECT { left: 8, top: 16, right: 16, bottom: 32 },
            };
            let unaligned_caret = dummy.0.as_mut_ptr().add(2);
            std::ptr::copy_nonoverlapping(
                (&caret_ok as *const ConsoleCaretInfo).cast::<u8>(),
                unaligned_caret,
                24,
            );
            assert_eq!(
                NtUserConsoleControl(CONSOLE_SET_CARET_INFO, unaligned_caret.cast(), 24),
                STATUS_SUCCESS
            );
            assert!(console_caret_for_gui_thread(false).is_none());

            let h_set = process::OpenProcess(PROCESS_SET_INFORMATION, FALSE, cur_pid);
            assert!(!h_set.is_null());
            let mut fg_on = ConsoleSetForeground { h_process: h_set, foreground: 1, pad: 0 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_on as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            threads::CloseHandle(h_set);

            assert_eq!(
                console_caret_for_gui_thread(false),
                Some((con as usize, RECT { left: 8, top: 16, right: 16, bottom: 32 }, false))
            );
            let mut gti: input::GUITHREADINFO = std::mem::zeroed();
            gti.cb_size = std::mem::size_of::<input::GUITHREADINFO>() as u32;
            assert_eq!(input::GetGUIThreadInfo(cur_tid, &mut gti), TRUE);
            assert_eq!(gti.caret, con as usize);
            assert_eq!(gti.rc_caret, RECT { left: 8, top: 16, right: 16, bottom: 32 });
            assert_eq!(gti.flags & 1, 0);

            // Callback revalidation: WinEvent callback destroying target window leaves no stale caret,
            // and write-protecting caller `info` page fails cleanly with STATUS_UNSUCCESSFUL.
            let h_wevt = u32_misc::SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                null_mut(),
                test_caret_win_event_cb as *const () as usize,
                cur_pid,
                cur_tid,
                0,
            );
            assert_ne!(h_wevt, 0);

            let w_cb = make_test_window(&cls);
            assert!(!w_cb.is_null());
            let mut caret_cb = ConsoleCaretInfo {
                hwnd: w_cb,
                rc: RECT { left: 2, top: 4, right: 6, bottom: 8 },
            };
            TEST_WEVT_COUNT.store(0, Ordering::Release);
            TEST_WEVT_DESTROY_HWND.store(w_cb as usize, Ordering::Release);
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_CARET_INFO,
                    (&mut caret_cb as *mut ConsoleCaretInfo).cast(),
                    24,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(TEST_WEVT_COUNT.load(Ordering::Acquire), 1);
            assert_eq!(window::IsWindow(w_cb), FALSE);
            assert!(console_caret_for_gui_thread(false).is_none());
            gti = std::mem::zeroed();
            gti.cb_size = std::mem::size_of::<input::GUITHREADINFO>() as u32;
            assert_eq!(input::GetGUIThreadInfo(cur_tid, &mut gti), TRUE);
            assert_eq!(gti.caret, 0);

            let cb_page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!cb_page.is_null());
            std::ptr::copy_nonoverlapping(
                (&caret_ok as *const ConsoleCaretInfo).cast::<u8>(),
                cb_page.cast::<u8>(),
                24,
            );
            TEST_WEVT_PROTECT_PAGE.store(cb_page as usize, Ordering::Release);
            assert_eq!(
                NtUserConsoleControl(CONSOLE_SET_CARET_INFO, cb_page, 24),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(TEST_WEVT_COUNT.load(Ordering::Acquire), 2);
            assert_eq!(memory::VirtualFree(cb_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(u32_misc::UnhookWinEvent(h_wevt), TRUE);

            // Regular Win32 caret takes precedence over console caret.
            assert_eq!(controls::CreateCaret(w1, 0, 2, 12), TRUE);
            assert_eq!(controls::SetCaretPos(3, 4), TRUE);
            gti = std::mem::zeroed();
            gti.cb_size = std::mem::size_of::<input::GUITHREADINFO>() as u32;
            assert_eq!(input::GetGUIThreadInfo(cur_tid, &mut gti), TRUE);
            assert_eq!(gti.caret, w1 as usize);
            assert_eq!(controls::DestroyCaret(), TRUE);

            // Toggling ConsoleSetForeground(FALSE) hides console caret again.
            let mut fg_off = ConsoleSetForeground {
                h_process: process::GetCurrentProcess(),
                foreground: 0,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_off as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            gti = std::mem::zeroed();
            gti.cb_size = std::mem::size_of::<input::GUITHREADINFO>() as u32;
            assert_eq!(input::GetGUIThreadInfo(cur_tid, &mut gti), TRUE);
            assert_eq!(gti.caret, 0);

            // 5. Command 4 (ConsoleReserveKeys): honest rejection of unsupported bits and
            //    real VK_SNAPSHOT / Alt+VK_SNAPSHOT RegisterHotKey bypass.
            let mut rk_bad = ConsoleReserveKeys {
                hwnd: 0xDEADusize as HWND,
                reserve_keys: CONSOLE_PRTSC,
                pad: 0,
            };
            set_error(0);
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_bad as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(u32_misc::RegisterHotKey(w1, 2941, 0, VK_SNAPSHOT as u32), TRUE);
            assert_eq!(u32_misc::RegisterHotKey(w1, 2942, MOD_ALT, VK_SNAPSHOT as u32), TRUE);
            window::ShowWindow(con, window::SW_SHOW);
            input::SetFocus(con);

            let mut rk_on = ConsoleReserveKeys {
                hwnd: con,
                reserve_keys: CONSOLE_PRTSC,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_on as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(console_key_reserved(con as usize, VK_SNAPSHOT, false));
            assert!(!console_key_reserved(con as usize, VK_SNAPSHOT, true));

            // Unsupported reserve bits fail STATUS_NOT_SUPPORTED without disturbing CONSOLE_PRTSC.
            for bad_bits in [0x01u32, 0x02, 0x04, 0x08, 0x40, 0x80, CONSOLE_PRTSC | 0x01] {
                let mut rk_unsup = ConsoleReserveKeys {
                    hwnd: con,
                    reserve_keys: bad_bits,
                    pad: 0,
                };
                assert_eq!(
                    NtUserConsoleControl(
                        CONSOLE_RESERVE_KEYS,
                        (&mut rk_unsup as *mut ConsoleReserveKeys).cast(),
                        16,
                    ),
                    STATUS_NOT_SUPPORTED
                );
            }
            assert!(console_key_reserved(con as usize, VK_SNAPSHOT, false));

            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 0, 0, 0));
            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 2 /* KEYEVENTF_KEYUP */, 0, 0));
            let mut saw_con_keydown = false;
            let mut saw_hotkey = false;
            let mut msg: MSG = std::mem::zeroed();
            while message::PeekMessageW(&mut msg, null_mut(), 0, 0, 1 /* PM_REMOVE */) != FALSE {
                if msg.message == wm::HOTKEY && msg.wparam == 2941 {
                    saw_hotkey = true;
                }
                if msg.hwnd == con as usize && msg.message == wm::KEYDOWN && msg.wparam == VK_SNAPSHOT as usize {
                    saw_con_keydown = true;
                }
                defproc::DefWindowProcW(msg.hwnd as HWND, msg.message, msg.wparam, msg.lparam);
            }
            assert!(saw_con_keydown && !saw_hotkey);

            // Reserve CONSOLE_ALTPRTSC -> Alt+VK_SNAPSHOT bypasses MOD_ALT hotkey.
            let mut rk_alt = ConsoleReserveKeys {
                hwnd: con,
                reserve_keys: CONSOLE_ALTPRTSC,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_alt as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(!console_key_reserved(con as usize, VK_SNAPSHOT, false));
            assert!(console_key_reserved(con as usize, VK_SNAPSHOT, true));
            assert!(input::inject::keyboard(VK_MENU, 0, 0, 0, 0));
            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 0, 0, 0));
            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 2, 0, 0));
            assert!(input::inject::keyboard(VK_MENU, 0, 2, 0, 0));
            let mut saw_con_syskd = false;
            let mut saw_alt_hotkey = false;
            while message::PeekMessageW(&mut msg, null_mut(), 0, 0, 1) != FALSE {
                if msg.message == wm::HOTKEY && msg.wparam == 2942 {
                    saw_alt_hotkey = true;
                }
                if msg.hwnd == con as usize
                    && msg.message == wm::SYSKEYDOWN
                    && msg.wparam == VK_SNAPSHOT as usize
                {
                    saw_con_syskd = true;
                }
                defproc::DefWindowProcW(msg.hwnd as HWND, msg.message, msg.wparam, msg.lparam);
            }
            assert!(saw_con_syskd && !saw_alt_hotkey);

            // Clearing reservation restores RegisterHotKey interception.
            let mut rk_off = ConsoleReserveKeys { hwnd: con, reserve_keys: 0, pad: 0 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_off as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(!console_key_reserved(con as usize, VK_SNAPSHOT, false));
            assert!(!console_key_reserved(con as usize, VK_SNAPSHOT, true));
            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 0, 0, 0));
            assert!(input::inject::keyboard(VK_SNAPSHOT as u16, 0, 2, 0, 0));
            let mut saw_hotkey2 = false;
            while message::PeekMessageW(&mut msg, null_mut(), 0, 0, 1) != FALSE {
                if msg.message == wm::HOTKEY && msg.wparam == 2941 {
                    saw_hotkey2 = true;
                }
                defproc::DefWindowProcW(msg.hwnd as HWND, msg.message, msg.wparam, msg.lparam);
            }
            assert!(saw_hotkey2);
            assert_eq!(u32_misc::UnregisterHotKey(w1, 2942), TRUE);
            assert_eq!(u32_misc::UnregisterHotKey(w1, 2941), TRUE);

            // 6. Command 6 (ConsoleSetWindowOwner) & retire_console_thread cleanup.
            let mut own_bad = ConsoleSetWindowOwner {
                hwnd: 0xDEADusize as HWND,
                pid: cur_pid,
                tid: cur_tid,
            };
            set_error(0);
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own_bad as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            own_bad = ConsoleSetWindowOwner { hwnd: con, pid: cur_pid, tid: 0xDEAD_1234 };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own_bad as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_ACCESS_DENIED
            );

            let cls_clone = cls.clone();
            let (tx_info, rx_info) = std::sync::mpsc::channel();
            let (tx_stop, rx_stop) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let ww = make_test_window(&cls_clone);
                assert!(!ww.is_null());
                tx_info.send((teb::thread_id(), ww as usize)).unwrap();
                rx_stop.recv().unwrap();
                assert_eq!(window::DestroyWindow(ww), TRUE);
            });
            let (worker_tid, worker_hwnd_raw) = rx_info.recv().unwrap();
            let worker_hwnd = worker_hwnd_raw as HWND;
            assert_ne!(worker_tid, cur_tid);

            let mut own_ok = ConsoleSetWindowOwner {
                hwnd: con,
                pid: cur_pid,
                tid: worker_tid,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own_ok as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            let mut qpid = 0u32;
            assert_eq!(window::GetWindowThreadProcessId(con, &mut qpid), worker_tid);
            assert_eq!(qpid, cur_pid);
            assert_eq!(super::super::NtUserQueryWindow(con, 0) as usize, cur_pid as usize);
            assert_eq!(super::super::NtUserQueryWindow(con, 1) as usize, cur_pid as usize);
            assert_eq!(super::super::NtUserQueryWindow(con, 2) as usize, worker_tid as usize);

            // Direct retire_console_thread(worker_tid) cleans up reservations, caret, and owner overrides.
            let mut rk_worker = ConsoleReserveKeys {
                hwnd: worker_hwnd,
                reserve_keys: CONSOLE_PRTSC,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_worker as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            let mut caret_worker = ConsoleCaretInfo {
                hwnd: worker_hwnd,
                rc: RECT { left: 1, top: 2, right: 9, bottom: 10 },
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_CARET_INFO,
                    (&mut caret_worker as *mut ConsoleCaretInfo).cast(),
                    24,
                ),
                STATUS_SUCCESS
            );
            let mut fg_re = ConsoleSetForeground {
                h_process: process::GetCurrentProcess(),
                foreground: 1,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_re as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(console_key_reserved(worker_hwnd as usize, VK_SNAPSHOT, false));
            assert!(console_caret_for_gui_thread(false).is_some());

            retire_console_thread(0);
            assert!(console_key_reserved(worker_hwnd as usize, VK_SNAPSHOT, false));
            retire_console_thread(worker_tid);
            assert!(!console_key_reserved(worker_hwnd as usize, VK_SNAPSHOT, false));
            assert!(console_caret_for_gui_thread(false).is_none());
            assert!(console_window_owner(con as usize).is_none());
            assert_eq!(window::GetWindowThreadProcessId(con, &mut qpid), cur_tid);

            // Re-establish owner override + reservation on worker, then let worker exit.
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own_ok as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_worker as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            tx_stop.send(()).unwrap();
            worker.join().unwrap();

            // Dead worker_tid is retired (no stale owner override or reservation) and rejected.
            assert!(console_window_owner(con as usize).is_none());
            assert_eq!(window::GetWindowThreadProcessId(con, &mut qpid), cur_tid);
            assert_eq!(super::super::NtUserQueryWindow(con, 2) as usize, cur_tid as usize);
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own_ok as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_ACCESS_DENIED
            );

            // 7. Teardown via FreeConsole destroys con and clears caret, reservation, & owner state.
            let mut caret_con_final = ConsoleCaretInfo {
                hwnd: con,
                rc: RECT { left: 4, top: 8, right: 12, bottom: 16 },
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_CARET_INFO,
                    (&mut caret_con_final as *mut ConsoleCaretInfo).cast(),
                    24,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk_on as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(console_key_reserved(w1 as usize, VK_SNAPSHOT, false));
            assert!(console_caret_for_gui_thread(false).is_some());

            assert_eq!(file::FreeConsole(), TRUE);
            assert_eq!(window::IsWindow(con), FALSE);
            assert!(console_caret_for_gui_thread(false).is_none());
            assert!(console_window_owner(con as usize).is_none());
            assert!(!console_key_reserved(w1 as usize, VK_SNAPSHOT, false));

            // Clean up process state and re-attach console for subsequent tests.
            let mut fg_clean = ConsoleSetForeground {
                h_process: process::GetCurrentProcess(),
                foreground: 0,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_FOREGROUND,
                    (&mut fg_clean as *mut ConsoleSetForeground).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            let _ = file::AllocConsole();
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn bounded_maps_reject_overflow_and_allow_updates() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                *g = ConsoleControlState::default();
            }

            let cls = crate::strings::to_wide_z("Con294BoundsTestCls");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let w1 = make_test_window(&cls);
            assert!(!w1.is_null());

            let cur_pid = process::GetCurrentProcessId();
            let cur_tid = teb::thread_id();

            let cls_clone = cls.clone();
            let (tx_tid, rx_tid) = std::sync::mpsc::channel();
            let (tx_stop, rx_stop) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let ww = make_test_window(&cls_clone);
                assert!(!ww.is_null());
                tx_tid.send(teb::thread_id()).unwrap();
                rx_stop.recv().unwrap();
                assert_eq!(window::DestroyWindow(ww), TRUE);
            });
            let worker_tid = rx_tid.recv().unwrap();
            assert_ne!(worker_tid, cur_tid);

            // 1. reserve_keys map enforces MAX_RESERVE_KEY_ENTRIES while permitting updates/clears.
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                for i in 0..MAX_RESERVE_KEY_ENTRIES {
                    let fake_tid = 0x8000_0000u32.wrapping_add(i as u32);
                    g.reserve_keys.insert(
                        fake_tid,
                        ReserveKeysEntry {
                            hwnd: 0x9000_0000usize + i,
                            bits: CONSOLE_PRTSC,
                        },
                    );
                }
            }
            let mut rk = ConsoleReserveKeys {
                hwnd: w1,
                reserve_keys: CONSOLE_PRTSC,
                pad: 0,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_NO_MEMORY
            );
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                g.reserve_keys.remove(&0x8000_0000u32);
            }
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            rk.reserve_keys = CONSOLE_ALTPRTSC;
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            rk.reserve_keys = 0;
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_RESERVE_KEYS,
                    (&mut rk as *mut ConsoleReserveKeys).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );

            // 2. window_owners map enforces MAX_WINDOW_OWNER_ENTRIES while permitting updates/restores.
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                g.reserve_keys.clear();
                for i in 0..MAX_WINDOW_OWNER_ENTRIES {
                    let fake_hwnd = 0x8000_0000usize + i * 4;
                    g.window_owners.insert(fake_hwnd, (cur_pid, worker_tid));
                }
            }
            let mut own = ConsoleSetWindowOwner {
                hwnd: w1,
                pid: cur_pid,
                tid: worker_tid,
            };
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_NO_MEMORY
            );
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                g.window_owners.remove(&0x8000_0000usize);
            }
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            // Restoring real owner tid removes override cleanly even at full capacity.
            own.tid = cur_tid;
            assert_eq!(
                NtUserConsoleControl(
                    CONSOLE_SET_WINDOW_OWNER,
                    (&mut own as *mut ConsoleSetWindowOwner).cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            assert!(console_window_owner(w1 as usize).is_none());

            tx_stop.send(()).unwrap();
            worker.join().unwrap();
            {
                let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
                *g = ConsoleControlState::default();
            }
            assert_eq!(window::DestroyWindow(w1), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
