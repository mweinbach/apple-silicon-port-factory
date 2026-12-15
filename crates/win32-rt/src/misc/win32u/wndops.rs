//! Verified Win64 `NtUser*` syscalls adapted against the current `user32` and
//! `win32u` runtime (window GDI-scaled DPI & mouse-in-pointer delegation,
//! process ghosting enforcement, CallProcData thunks, foreground permission,
//! queue wake/readonly/input-event/SendMessage receiver, thread input blocking,
//! double-click reset, mousewheel routing, per-window AppImeLevel & IMEINFOEX,
//! cursor content replacement, and SoundSentry).
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, MIT/CC0) for Win10/Win11
//!   `win32u.dll` direct syscall signatures, `SFI_*` promotions, and live x64
//!   validation notes (`NtUserGetSendMessageReceiver`,
//!   `NtUserSetThreadInputBlocked`).
//! - ReactOS (`win32ss/include/ntuser.h`, `sdk/include/reactos/imm32_undoc.h`,
//!   `win32ss/user/ntuser/{ime,callproc,focus,msgqueue,simplecall}.c`,
//!   GPL/LGPL) for Win32k syscall contracts (`NtUserGetAppImeLevel`,
//!   `NtUserSetAppImeLevel`, `NtUserGetImeInfoEx`, `NtUserSetImeInfoEx`,
//!   `NtUserGetCPD`, `NtUserClearWakeMask`, `NtUserGetInputEvent`,
//!   `NtUserAllowSetForegroundWindow`, `NtUserSetCursorContents`,
//!   `NtUserSoundSentry`).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for
//!   empirical x64 syscall arity and return-type cross-checks.
//! - Microsoft Learn Win32 SDK (`AllowSetForegroundWindow`,
//!   `DisableProcessWindowsGhosting`, `SoundSentry`, `SOUNDSENTRYW`,
//!   `SPI_SETSOUNDSENTRY`, `MOUSEWHEEL_ROUTING_*`, `IME_SETLEVEL`) and Wine 12
//!   (`include/winuser.h`, `dlls/user32/user32.spec`, LGPL-2.1-or-later).

use super::*;
use crate::user32::{dialog, guest};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const ERROR_INVALID_CURSOR_HANDLE: u32 = 1402;

// GETCPD flags from ReactOS win32ss/include/ntuser.h.
const CPD_ANSI_TO_UNICODE: u32 = 0x01;
const CPD_UNICODE_TO_ANSI: u32 = 0x02;
const CPD_CLASS: u32 = 0x10;
const CPD_DIALOG: u32 = 0x40;
const CPD_VALID_MASK: u32 = 0xF3;

// IMEINFOEX Win64 layout (ReactOS sdk/include/reactos/imm32_undoc.h):
//   0x000: HKL hkl (8 bytes)
//   0x008: IMEINFO ImeInfo (7 * DWORD = 28 bytes)
//   0x024: WCHAR wszUIClass[16] (32 bytes)
//   0x044: ULONG fdwInitConvMode (4)
//   0x048: INT fInitOpen (4)
//   0x04C: INT fLoadFlag (4)
//   0x050: DWORD dwProdVersion (4)
//   0x054: DWORD dwImeWinVersion (4)
//   0x058: WCHAR wszImeDescription[50] (100 bytes)
//   0x0BC: WCHAR wszImeFile[80] (160 bytes)
//   0x15C: struct { INT fSysWow64Only:1; INT fCUASLayer:1; } (4 bytes)
// Total size = 0x160 (352 bytes).
const IMEINFOEX_SIZE: usize = 352;
const IMEINFOEX_LOAD_FLAG_OFF: usize = 0x04C;
const IMEINFOEX_FILE_OFF: usize = 0x0BC;
const IMEINFOEX_FILE_CHARS: usize = 80;

const IME_INFO_EX_KEYBOARD_LAYOUT: u32 = 0;
const IME_INFO_EX_KEYBOARD_LAYOUT_TFS: u32 = 1;
const IME_INFO_EX_IME_WINDOW: u32 = 2;
const IME_INFO_EX_IME_FILE_NAME: u32 = 3;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

// ===========================================================================
// Guest-local IMEINFOEX registry (shared between NtUserSetImeInfoEx and
// NtUserGetImeInfoEx)
// ===========================================================================

#[derive(Default)]
struct ImeInfoStore {
    by_hkl: HashMap<usize, [u8; IMEINFOEX_SIZE]>,
}

fn ime_info_store() -> &'static Mutex<ImeInfoStore> {
    static STORE: OnceLock<Mutex<ImeInfoStore>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

fn extract_wide_z_lower(raw: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(IMEINFOEX_FILE_CHARS);
    for chunk in raw.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        let lower = if (b'A' as u16..=b'Z' as u16).contains(&u) {
            u + 32
        } else {
            u
        };
        out.push(lower);
    }
    out
}

// ===========================================================================
// Group 1: Window DPI/Pointer Opt-In, Process Ghosting & CallProcData
// ===========================================================================

/// Enables or disables GDI-scaled DPI message delivery for a window created
/// under `DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED`, sharing `user32!#2709` and
/// gated by `user32::window::dpi_changes::notify` (`phnt/include/ntuser.h`,
/// Wine `user32.spec` #2709).
pub unsafe extern "win64" fn NtUserEnableWindowGDIScaledDpiMessage(
    hwnd: HWND,
    enable: BOOL,
) -> BOOL {
    input::enable_window_gdi_scaled_dpi_message(hwnd, enable)
}

/// Enables or disables per-window mouse-in-pointer promotion on `hwnd`,
/// sharing `user32!#2656` and consulted by `user32::input::pointer::promote`
/// (`phnt/include/ntuser.h`, Wine `user32.spec` #2656).
pub unsafe extern "win64" fn NtUserEnableMouseInPointerForWindow(
    hwnd: HWND,
    enable: BOOL,
) -> BOOL {
    input::enable_mouse_in_pointer_for_window(hwnd, enable)
}

/// Disables hung-window ghosting for the current guest process, sharing state
/// with `user32!DisableProcessWindowsGhosting` and enforced by
/// `user32::window::register_ghost_window` (`NtUserRegisterGhostWindow`)
/// (`phnt/include/ntuser.h` `SFI_DISABLEPROCESSWINDOWSGHOSTING`, Microsoft
/// Learn `DisableProcessWindowsGhosting`).
pub unsafe extern "win64" fn NtUserDisableProcessWindowsGhosting() -> BOOL {
    u32_misc::disable_process_windows_ghosting();
    TRUE
}

/// Creates or retrieves a deduplicated CallProcData (CPD) thunk handle for
/// cross-encoding `CallWindowProcA/W` dispatch (`phnt/include/ntuser.h`,
/// ReactOS `callproc.c` `NtUserGetCPD`, Dr. Memory).
pub unsafe extern "win64" fn NtUserGetCPD(hwnd: HWND, flags: u32, proc_: usize) -> usize {
    let h = hwnd as usize;
    if !window::exists(h) {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let dir = flags & (CPD_ANSI_TO_UNICODE | CPD_UNICODE_TO_ANSI);
    let kind = flags & !(CPD_ANSI_TO_UNICODE | CPD_UNICODE_TO_ANSI);
    if (flags & !CPD_VALID_MASK) != 0
        || (dir != CPD_ANSI_TO_UNICODE && dir != CPD_UNICODE_TO_ANSI)
        || kind == CPD_CLASS
        || proc_ == 0
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    // ReactOS callproc.c: UserGetCPDA2U means underlying proc is Unicode,
    // UserGetCPDU2A means underlying proc is ANSI.
    let target_ansi = dir == CPD_UNICODE_TO_ANSI;
    let is_dialog = (flags & CPD_DIALOG) != 0;
    dialog::proc_alias(h, proc_, target_ansi, is_dialog)
}

// ===========================================================================
// Group 2: Foreground, Queue, Wake/Input Event, SendMessage, Input & Wheel
// ===========================================================================

/// Grants foreground activation permission to `pid` (`ASFW_ANY` or the current
/// guest process ID) when the caller holds foreground authority, sharing state
/// with `user32!AllowSetForegroundWindow` and `user32::input::foreground`
/// (`phnt/include/ntuser.h` `SFI_ALLOWSETFOREGROUNDWINDOW`, ReactOS `focus.c`,
/// Microsoft Learn `AllowSetForegroundWindow`).
pub unsafe extern "win64" fn NtUserAllowSetForegroundWindow(pid: u32) -> BOOL {
    input::allow_set_foreground_window(pid)
}

/// Win11 26100 win32kfull!xxxClearWakeMask (RVA 0x6e500) disarms
/// future wakes without acknowledging changes or resetting the event.
pub unsafe extern "win64" fn NtUserClearWakeMask() -> BOOL {
    message::clear_wake_mask()
}

/// Queries the calling thread's queue status bitmask without clearing wake
/// flags, sharing `user32!#2541` (`phnt/include/ntuser.h`, Dr. Memory, Wine
/// `user32.spec` #2541).
pub unsafe extern "win64" fn NtUserGetQueueStatusReadonly(flags: usize) -> u32 {
    if flags > u32::MAX as usize {
        crate::teb::set_last_error(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    message::get_queue_status_readonly(flags as u32)
}

/// Returns the target `HWND` receiving a synchronous cross-thread `SendMessage`
/// currently being sent by `tid`, or NULL if none (`phnt/include/ntuser.h`
/// `SFI_GETSENDMESSAGERECEIVER`).
pub unsafe extern "win64" fn NtUserGetSendMessageReceiver(tid: u32) -> HWND {
    message::get_send_message_receiver(tid)
}

/// Sets the calling thread's queue input-event wake mask and returns a
/// protected waitable guest event `HANDLE` signaled when matching messages
/// arrive (`phnt/include/ntuser.h` `SFI_GETINPUTEVENT`, ReactOS `msgqueue.c`
/// `IntMsqSetWakeMask`).
pub unsafe extern "win64" fn NtUserGetInputEvent(wake_mask: u32) -> HANDLE {
    message::get_input_event(wake_mask)
}

/// Blocks or unblocks hardware/synthetic input packet delivery to a
/// current-process GUI thread's message queue (`phnt/include/ntuser.h`
/// `NtUserSetThreadInputBlocked` / `SetThreadInputBlocked`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetThreadInputBlocked(tid: u32, blocked: BOOL) -> BOOL {
    message::set_thread_input_blocked(tid, blocked)
}

/// Resets double-click sequence tracking (`QState.last_click`) on the calling
/// thread's message queue (`phnt/include/ntuser.h` `SFI_RESETDBLCLK`).
pub unsafe extern "win64" fn NtUserResetDblClk() -> BOOL {
    message::reset_double_click()
}

/// Configures the calling process's mouse wheel routing mode
/// (`MOUSEWHEEL_ROUTING_FOCUS = 0`, `MOUSEWHEEL_ROUTING_HYBRID = 1`,
/// `MOUSEWHEEL_ROUTING_MOUSE_POS = 2`), consulted by `user32::input` wheel
/// dispatch (`phnt/include/ntuser.h`, Wine `user32.spec` #2657, Microsoft
/// Learn `MOUSEWHEEL_ROUTING_*`).
pub unsafe extern "win64" fn NtUserSetProcessMousewheelRoutingMode(mode: u32) -> BOOL {
    input::set_wheel_routing_mode(mode)
}

// ===========================================================================
// Group 3: IME Compatibility Level & Extended IME Layout Metadata
// ===========================================================================

/// Retrieves the application IME compatibility level stored on `hwnd`
/// (`phnt/include/ntuser.h`, ReactOS `ime.c` `NtUserGetAppImeLevel`, Dr. Memory,
/// Microsoft Learn `IME_SETLEVEL`).
pub unsafe extern "win64" fn NtUserGetAppImeLevel(hwnd: HWND) -> u32 {
    let Some(w) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    let level = w.data().app_ime_level;
    level
}

/// Stores the application IME compatibility level on `hwnd`
/// (`phnt/include/ntuser.h`, ReactOS `ime.c` `NtUserSetAppImeLevel`, Dr. Memory,
/// Microsoft Learn `IME_SETLEVEL`).
pub unsafe extern "win64" fn NtUserSetAppImeLevel(hwnd: HWND, level: u32) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    w.data().app_ime_level = level;
    TRUE
}

/// Queries extended IME layout metadata (`IMEINFOEX`, 352 bytes on Win64) by
/// `HKL` or case-insensitive `wszImeFile` (`phnt/include/ntuser.h`, ReactOS
/// `ime.c` `NtUserGetImeInfoEx` & `imm32_undoc.h`, Dr. Memory).
pub unsafe extern "win64" fn NtUserGetImeInfoEx(info: *mut u8, search_type: u32) -> BOOL {
    if !super::imm463::require_imm() {
        return FALSE;
    }
    if info.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(info as usize, IMEINFOEX_SIZE, false)
        || !guest::valid(info as usize, IMEINFOEX_SIZE, true)
    {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let mut query = [0u8; IMEINFOEX_SIZE];
    std::ptr::copy_nonoverlapping(info, query.as_mut_ptr(), IMEINFOEX_SIZE);
    let st = ime_info_store().lock().unwrap_or_else(|e| e.into_inner());
    let found = match search_type {
        IME_INFO_EX_KEYBOARD_LAYOUT | IME_INFO_EX_KEYBOARD_LAYOUT_TFS => {
            let hkl = usize::from_le_bytes(query[0..8].try_into().unwrap());
            st.by_hkl.get(&hkl).copied()
        }
        IME_INFO_EX_IME_WINDOW => None,
        IME_INFO_EX_IME_FILE_NAME => {
            let needle = extract_wide_z_lower(
                &query[IMEINFOEX_FILE_OFF..IMEINFOEX_FILE_OFF + IMEINFOEX_FILE_CHARS * 2],
            );
            if needle.is_empty() {
                None
            } else {
                st.by_hkl
                    .values()
                    .find(|entry| {
                        extract_wide_z_lower(
                            &entry[IMEINFOEX_FILE_OFF..IMEINFOEX_FILE_OFF + IMEINFOEX_FILE_CHARS * 2],
                        ) == needle
                    })
                    .copied()
            }
        }
        _ => {
            drop(st);
            return fail_bool(err::ERROR_INVALID_PARAMETER);
        }
    };
    drop(st);
    let Some(matched) = found else {
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(matched.as_ptr(), info, IMEINFOEX_SIZE);
    TRUE
}

/// Registers extended IME layout metadata (`IMEINFOEX`, 352 bytes on Win64) in
/// the guest IME table, preserving records once `fLoadFlag != 0`
/// (`phnt/include/ntuser.h`, ReactOS `ime.c` `NtUserSetImeInfoEx`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetImeInfoEx(info: *const u8) -> BOOL {
    if !super::imm463::require_imm() {
        return FALSE;
    }
    if info.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(info as usize, IMEINFOEX_SIZE, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let mut record = [0u8; IMEINFOEX_SIZE];
    std::ptr::copy_nonoverlapping(info, record.as_mut_ptr(), IMEINFOEX_SIZE);
    let hkl = usize::from_le_bytes(record[0..8].try_into().unwrap());
    if hkl == 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let mut st = ime_info_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = st.by_hkl.get(&hkl) {
        let loaded = i32::from_le_bytes(
            existing[IMEINFOEX_LOAD_FLAG_OFF..IMEINFOEX_LOAD_FLAG_OFF + 4]
                .try_into()
                .unwrap(),
        );
        if loaded != 0 {
            // ReactOS ime.c UserSetImeInfoEx: once fLoadFlag is non-zero,
            // preserve the loaded record and still report TRUE.
            return TRUE;
        }
    }
    st.by_hkl.insert(hkl, record);
    TRUE
}

// ===========================================================================
// Group 4: Cursor Contents & SoundSentry
// ===========================================================================

/// Replaces the bitmap and hotspot contents of an existing mutable custom
/// cursor or icon handle in-place (`ReactOS win32ss/include/ntuser.h`
/// `NtUserSetCursorContents`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetCursorContents(
    handle: HANDLE,
    icon_info: *const ICONINFO,
) -> BOOL {
    if handle.is_null() {
        return fail_bool(ERROR_INVALID_CURSOR_HANDLE);
    }
    if icon_info.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(icon_info as usize, std::mem::size_of::<ICONINFO>(), false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    cursor::set_cursor_contents(handle as usize, icon_info)
}

/// Triggers the guest SoundSentry visual-flash notification when SoundSentry
/// is enabled via `SystemParametersInfo(SPI_SETSOUNDSENTRY)`
/// (`phnt/include/ntuser.h`, ReactOS `ntuser.h`, Dr. Memory, Microsoft Learn
/// `SoundSentry`).
pub unsafe extern "win64" fn NtUserSoundSentry() -> BOOL {
    u32_misc::trigger_sound_sentry()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{class, wm, ws};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const CS_DBLCLKS: u32 = 0x0008;
    const SPI_GETSOUNDSENTRY: u32 = 0x0040;
    const SPI_SETSOUNDSENTRY: u32 = 0x0041;
    const SSF_SOUNDSENTRYON: u32 = 0x0001;
    const SSF_AVAILABLE: u32 = 0x0002;
    const SSWF_TITLE: u32 = 1;
    const SSWF_DISPLAY: u32 = 3;
    const SOUNDSENTRY_SIZE: usize = 56;
    const SOUNDSENTRY_WIN_EFFECT_OFF: usize = 32;

    static CPD_WIDE_TEXT_LEN: AtomicU32 = AtomicU32::new(0);
    static WHEEL_TARGET: AtomicUsize = AtomicUsize::new(0);
    static SEND_OBSERVER_TID: AtomicU32 = AtomicU32::new(0);
    static SEND_OBSERVED_RECV: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::SETTEXT => {
                if lp != 0 {
                    let mut n = 0usize;
                    let p = lp as *const u16;
                    while n < 64 && p.add(n).read_unaligned() != 0 {
                        n += 1;
                    }
                    CPD_WIDE_TEXT_LEN.store(n as u32, Ordering::Relaxed);
                }
                return 1;
            }
            wm::MOUSEWHEEL => {
                WHEEL_TARGET.store(hwnd as usize, Ordering::Relaxed);
                return 0;
            }
            m if m == wm::USER + 91 => {
                let sender_tid = SEND_OBSERVER_TID.load(Ordering::Acquire);
                let recv = NtUserGetSendMessageReceiver(sender_tid);
                SEND_OBSERVED_RECV.store(recv as usize, Ordering::Release);
                return 42;
            }
            _ => {}
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe fn make_test_window(
        name: &str,
        cls_style: u32,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
    ) -> HWND {
        let mut cls_w: Vec<u16> = name.encode_utf16().collect();
        cls_w.push(0);
        let proc_h = crate::user32::register_typed_host_wndproc(test_wndproc);
        let mut wc = std::mem::zeroed::<class::WNDCLASSEX>();
        wc.cb_size = std::mem::size_of::<class::WNDCLASSEX>() as u32;
        wc.style = cls_style;
        wc.wndproc = proc_h;
        wc.class_name = cls_w.as_ptr() as usize;
        let _ = class::RegisterClassExW(&wc);
        let hwnd = window::CreateWindowExW(
            0,
            cls_w.as_ptr(),
            cls_w.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn dpi_pointer_ghosting_and_cpd() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let parent = make_test_window("wndops_p1", 0, ws::POPUP, 10, 10, 160, 120, null_mut());
            let child = make_test_window("wndops_c1", 0, ws::CHILD, 4, 4, 40, 20, parent);

            // GDI-scaled DPI message opt-in shares user32!#2709 and requires UNAWARE_GDISCALED.
            assert_eq!(NtUserEnableWindowGDIScaledDpiMessage(parent, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let prev_ctx = u32_misc::SetThreadDpiAwarenessContext(-5);
            let gdi_w = make_test_window("wndops_gdi1", 0, ws::POPUP, 0, 0, 80, 60, null_mut());
            let _ = u32_misc::SetThreadDpiAwarenessContext(prev_ctx);
            assert_eq!(NtUserEnableWindowGDIScaledDpiMessage(gdi_w, TRUE), TRUE);
            assert_eq!(
                super::super::ntuser_b::NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_w),
                TRUE
            );
            assert_eq!(NtUserEnableWindowGDIScaledDpiMessage(gdi_w, FALSE), TRUE);
            assert_eq!(
                super::super::ntuser_b::NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_w),
                FALSE
            );
            let _ = window::DestroyWindow(gdi_w);

            // Per-window mouse-in-pointer shares user32!#2656.
            assert_eq!(NtUserEnableMouseInPointerForWindow(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserEnableMouseInPointerForWindow(parent, TRUE), TRUE);
            assert!(window::get(parent as usize).unwrap().data().mouse_in_pointer);
            assert_eq!(NtUserEnableMouseInPointerForWindow(parent, FALSE), TRUE);
            assert!(!window::get(parent as usize).unwrap().data().mouse_in_pointer);

            // CallProcData handle deduplication + ANSI->Wide conversion dispatch.
            let proc_h = window::get(parent as usize).unwrap().data().wndproc;
            assert_eq!(NtUserGetCPD(null_mut(), CPD_ANSI_TO_UNICODE, proc_h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserGetCPD(parent, CPD_CLASS | CPD_ANSI_TO_UNICODE, proc_h), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let cpd1 = NtUserGetCPD(parent, CPD_ANSI_TO_UNICODE | 0x20, proc_h);
            let cpd2 = NtUserGetCPD(parent, CPD_ANSI_TO_UNICODE | 0x20, proc_h);
            assert_ne!(cpd1, 0);
            assert_eq!(cpd1, cpd2);
            CPD_WIDE_TEXT_LEN.store(0, Ordering::Relaxed);
            let ansi_text = b"hello\0";
            assert_eq!(
                message::CallWindowProcA(cpd1, parent, wm::SETTEXT, 0, ansi_text.as_ptr() as LPARAM),
                1
            );
            assert_eq!(CPD_WIDE_TEXT_LEN.load(Ordering::Relaxed), 5);

            // Process ghosting toggle enforced in user32::window::register_ghost_window.
            let prev_ghost = u32_misc::is_process_windows_ghosting_disabled();
            u32_misc::tests::set_process_windows_ghosting_disabled_for_test(false);
            assert_eq!(
                super::super::ntuser_b::NtUserRegisterGhostWindow(child, parent),
                TRUE
            );
            assert_eq!(NtUserDisableProcessWindowsGhosting(), TRUE);
            assert!(u32_misc::is_process_windows_ghosting_disabled());
            assert_eq!(
                super::super::ntuser_b::NtUserRegisterGhostWindow(child, parent),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            u32_misc::tests::set_process_windows_ghosting_disabled_for_test(prev_ghost);

            let _ = window::DestroyWindow(child);
            let _ = window::DestroyWindow(parent);
        }
    }

    #[test]
    fn foreground_queue_wake_event_send_receiver_dblclk_and_wheel() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w1 = make_test_window("wndops_fg1", CS_DBLCLKS, ws::POPUP | ws::VISIBLE, 10, 10, 100, 100, null_mut());
            let w2 = make_test_window("wndops_fg2", 0, ws::POPUP | ws::VISIBLE, 200, 10, 100, 100, null_mut());

            // Foreground permission wired to LockSetForegroundWindow + SetForegroundWindow.
            let pid = crate::kernel32::process::GetCurrentProcessId();
            assert_eq!(NtUserAllowSetForegroundWindow(0x7FFF_1234), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(input::SetForegroundWindow(w1), TRUE);
            if !input::GetForegroundWindow().is_null() {
                assert_eq!(input::LockSetForegroundWindow(1), TRUE);
                assert_eq!(input::SetForegroundWindow(w2), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(NtUserAllowSetForegroundWindow(pid), TRUE);
                assert_eq!(input::SetForegroundWindow(w2), TRUE);
                assert_eq!(input::LockSetForegroundWindow(1), TRUE);
                assert_eq!(NtUserAllowSetForegroundWindow(u32::MAX), TRUE);
                assert_eq!(input::SetForegroundWindow(w1), TRUE);
            } else {
                assert_eq!(NtUserAllowSetForegroundWindow(pid), TRUE);
                assert_eq!(NtUserAllowSetForegroundWindow(u32::MAX), TRUE);
            }

            // Readonly queue status, GetInputEvent, ClearWakeMask.
            let tid = crate::teb::thread_id();
            assert_eq!(NtUserGetQueueStatusReadonly(usize::MAX), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(NtUserGetInputEvent(0xFFFF_FFFF), null_mut());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);

            let ev = NtUserGetInputEvent(message::QS_POSTMESSAGE);
            assert!(!ev.is_null());
            assert_eq!(message::PostThreadMessageW(tid, wm::USER + 33, 0, 0), TRUE);
            assert_eq!(
                NtUserGetQueueStatusReadonly(message::QS_POSTMESSAGE as usize),
                (message::QS_POSTMESSAGE << 16) | message::QS_POSTMESSAGE
            );
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), 0);
            assert_eq!(NtUserClearWakeMask(), TRUE);
            assert_eq!(
                NtUserGetQueueStatusReadonly(message::QS_POSTMESSAGE as usize),
                (message::QS_POSTMESSAGE << 16) | message::QS_POSTMESSAGE
            );
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), 258);
            let mut m = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut m, null_mut(), wm::USER + 33, wm::USER + 33, message::PM_REMOVE),
                TRUE
            );

            // Cross-thread SendMessage receiver tracking.
            assert_eq!(NtUserGetSendMessageReceiver(0), null_mut());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserGetSendMessageReceiver(tid), null_mut());

            SEND_OBSERVER_TID.store(tid, Ordering::Release);
            SEND_OBSERVED_RECV.store(0, Ordering::Release);
            let (ready, receive) = std::sync::mpsc::channel();
            let (done, stop) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let hw = make_test_window("wndops_recv", 0, ws::POPUP, 0, 0, 40, 40, null_mut());
                ready.send(hw as usize).unwrap();
                let mut wm_msg = MSG::default();
                while matches!(stop.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    let _ = message::PeekMessageW(&mut wm_msg, null_mut(), 0, 0, message::PM_REMOVE);
                    std::thread::yield_now();
                }
                let _ = window::DestroyWindow(hw);
            });
            let recv_hw = receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert_ne!(recv_hw, 0);
            let result = message::send_message(recv_hw, wm::USER + 91, 0, 0);
            drop(done);
            worker.join().unwrap();
            assert_eq!(result, 42);
            assert_eq!(SEND_OBSERVED_RECV.load(Ordering::Acquire), recv_hw);
            assert_eq!(NtUserGetSendMessageReceiver(tid), null_mut());

            // Thread input blocking drops queued input while active.
            assert_eq!(NtUserSetThreadInputBlocked(0, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetThreadInputBlocked(tid, TRUE), TRUE);
            message::current_queue().post_input(message::InputMsg {
                msg: MSG { hwnd: w1 as usize, message: wm::KEYDOWN, wparam: b'A' as usize, ..Default::default() },
                ..Default::default()
            });
            assert_eq!(message::PeekMessageW(&mut m, null_mut(), wm::KEYDOWN, wm::KEYDOWN, message::PM_REMOVE), FALSE);
            assert_eq!(NtUserSetThreadInputBlocked(tid, FALSE), TRUE);

            // ResetDblClk prevents CS_DBLCLKS double-click synthesis.
            let click = |time: u32| MSG {
                hwnd: w1 as usize,
                message: wm::LBUTTONDOWN,
                wparam: 1,
                lparam: 0x0014_0014,
                time,
                pt: POINT { x: 20, y: 20 },
                l_private: 0,
            };
            assert_eq!(NtUserResetDblClk(), TRUE);
            message::current_queue().post_input(message::InputMsg { msg: click(1000), ..Default::default() });
            assert_eq!(message::PeekMessageW(&mut m, null_mut(), wm::LBUTTONDOWN, wm::LBUTTONDBLCLK, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::LBUTTONDOWN);
            message::current_queue().post_input(message::InputMsg { msg: click(1050), ..Default::default() });
            assert_eq!(message::PeekMessageW(&mut m, null_mut(), wm::LBUTTONDOWN, wm::LBUTTONDBLCLK, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::LBUTTONDBLCLK);

            assert_eq!(NtUserResetDblClk(), TRUE);
            message::current_queue().post_input(message::InputMsg { msg: click(2000), ..Default::default() });
            assert_eq!(message::PeekMessageW(&mut m, null_mut(), wm::LBUTTONDOWN, wm::LBUTTONDBLCLK, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::LBUTTONDOWN);
            assert_eq!(NtUserResetDblClk(), TRUE);
            message::current_queue().post_input(message::InputMsg { msg: click(2050), ..Default::default() });
            assert_eq!(message::PeekMessageW(&mut m, null_mut(), wm::LBUTTONDOWN, wm::LBUTTONDBLCLK, message::PM_REMOVE), TRUE);
            assert_eq!(m.message, wm::LBUTTONDOWN);

            // Mousewheel routing mode switches real wheel delivery between focus (w1) and cursor (w2).
            assert_eq!(NtUserSetProcessMousewheelRoutingMode(9), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let _ = input::SetFocus(w1);
            let _ = cursor::SetCursorPos(240, 50);

            assert_eq!(NtUserSetProcessMousewheelRoutingMode(0), TRUE);
            WHEEL_TARGET.store(0, Ordering::Relaxed);
            assert!(input::inject::mouse(0, 0, 120, 0x0800 /* MOUSEEVENTF_WHEEL */, 0, 0));
            assert_eq!(
                message::PeekMessageW(&mut m, null_mut(), wm::MOUSEWHEEL, wm::MOUSEWHEEL, message::PM_REMOVE),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(WHEEL_TARGET.load(Ordering::Relaxed), w1 as usize);

            assert_eq!(NtUserSetProcessMousewheelRoutingMode(2), TRUE);
            WHEEL_TARGET.store(0, Ordering::Relaxed);
            assert!(input::inject::mouse(0, 0, 120, 0x0800, 0, 0));
            assert_eq!(
                message::PeekMessageW(&mut m, null_mut(), wm::MOUSEWHEEL, wm::MOUSEWHEEL, message::PM_REMOVE),
                TRUE
            );
            message::DispatchMessageW(&m);
            assert_eq!(WHEEL_TARGET.load(Ordering::Relaxed), w2 as usize);
            assert_eq!(NtUserSetProcessMousewheelRoutingMode(0), TRUE);

            let _ = window::DestroyWindow(w2);
            let _ = window::DestroyWindow(w1);
        }
    }

    #[test]
    fn ime_level_ime_info_cursor_contents_and_sound_sentry() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = make_test_window("wndops_ime1", 0, ws::POPUP | ws::VISIBLE, 10, 10, 120, 80, null_mut());

            // AppImeLevel getter/setter on WinData.
            assert_eq!(NtUserGetAppImeLevel(null_mut()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetAppImeLevel(hwnd, 3), TRUE);
            assert_eq!(NtUserGetAppImeLevel(hwnd), 3);

            // IMEINFOEX round-trip by HKL and case-insensitive wszImeFile (unaligned) + fLoadFlag lock.
            assert_eq!(NtUserSetImeInfoEx(null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut rec_buf = [0u8; IMEINFOEX_SIZE + 2];
            let rec = rec_buf.as_mut_ptr().add(1);
            let test_hkl: usize = 0xE001_0411;
            rec.cast::<usize>().write_unaligned(test_hkl);
            rec.add(8).cast::<u32>().write_unaligned(64);
            let fname: [u16; 9] = [
                b'T' as u16, b'e' as u16, b's' as u16, b't' as u16,
                b'.' as u16, b'i' as u16, b'm' as u16, b'e' as u16, 0,
            ];
            for (i, &u) in fname.iter().enumerate() {
                rec.add(IMEINFOEX_FILE_OFF + i * 2).cast::<u16>().write_unaligned(u);
            }
            assert_eq!(NtUserSetImeInfoEx(rec), TRUE);
            // Set fLoadFlag = 1 and verify subsequent overwrite is preserved.
            rec.add(IMEINFOEX_LOAD_FLAG_OFF).cast::<i32>().write_unaligned(1);
            assert_eq!(NtUserSetImeInfoEx(rec), TRUE);
            rec.add(8).cast::<u32>().write_unaligned(999);
            assert_eq!(NtUserSetImeInfoEx(rec), TRUE);

            let mut q_buf = [0u8; IMEINFOEX_SIZE + 2];
            let q = q_buf.as_mut_ptr().add(1);
            q.cast::<usize>().write_unaligned(test_hkl);
            assert_eq!(NtUserGetImeInfoEx(q, IME_INFO_EX_KEYBOARD_LAYOUT), TRUE);
            assert_eq!(q.add(8).cast::<u32>().read_unaligned(), 64);
            assert_eq!(NtUserGetImeInfoEx(q, 99), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            std::ptr::write_bytes(q, 0, IMEINFOEX_SIZE);
            let fname_lo: [u16; 9] = [
                b't' as u16, b'e' as u16, b's' as u16, b't' as u16,
                b'.' as u16, b'I' as u16, b'M' as u16, b'E' as u16, 0,
            ];
            for (i, &u) in fname_lo.iter().enumerate() {
                q.add(IMEINFOEX_FILE_OFF + i * 2).cast::<u16>().write_unaligned(u);
            }
            assert_eq!(NtUserGetImeInfoEx(q, IME_INFO_EX_IME_FILE_NAME), TRUE);
            assert_eq!(q.cast::<usize>().read_unaligned(), test_hkl);

            // SetCursorContents replaces mutable custom cursor in place and rejects stock cursor.
            let stock_arrow = cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR);
            let and = [0xFFu8; 16];
            let xor = [0u8; 16];
            let c1 = cursor::CreateCursor(null_mut(), 1, 2, 16, 8, and.as_ptr(), xor.as_ptr());
            let c2 = cursor::CreateCursor(null_mut(), 5, 6, 16, 8, and.as_ptr(), xor.as_ptr());
            assert!(c1 != 0 && c2 != 0);
            let mut ii = std::mem::zeroed::<ICONINFO>();
            assert_eq!(cursor::GetIconInfo(c2, &mut ii), TRUE);
            assert_eq!(NtUserSetCursorContents(stock_arrow as HANDLE, &ii), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_CURSOR_HANDLE);
            assert_eq!(NtUserSetCursorContents(c1 as HANDLE, &ii), TRUE);
            let mut ii_after = std::mem::zeroed::<ICONINFO>();
            assert_eq!(cursor::GetIconInfo(c1, &mut ii_after), TRUE);
            assert_eq!((ii_after.x_hotspot, ii_after.y_hotspot), (5, 6));
            if ii.hbm_mask != 0 { gdi32::DeleteObject(ii.hbm_mask); }
            if ii.hbm_color != 0 { gdi32::DeleteObject(ii.hbm_color); }
            if ii_after.hbm_mask != 0 { gdi32::DeleteObject(ii_after.hbm_mask); }
            if ii_after.hbm_color != 0 { gdi32::DeleteObject(ii_after.hbm_color); }
            let _ = cursor::DestroyCursor(c1);
            let _ = cursor::DestroyCursor(c2);

            // SoundSentry with real Win64 56-byte SOUNDSENTRYW layout (iWindowsEffect at offset 32).
            let mut ss = [0u8; SOUNDSENTRY_SIZE];
            ss[0..4].copy_from_slice(&(SOUNDSENTRY_SIZE as u32).to_le_bytes());
            ss[4..8].copy_from_slice(&SSF_SOUNDSENTRYON.to_le_bytes());
            ss[SOUNDSENTRY_WIN_EFFECT_OFF..SOUNDSENTRY_WIN_EFFECT_OFF + 4]
                .copy_from_slice(&SSWF_DISPLAY.to_le_bytes());
            assert_eq!(u32_misc::SystemParametersInfoW(SPI_SETSOUNDSENTRY, SOUNDSENTRY_SIZE as u32, ss.as_mut_ptr(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            ss[SOUNDSENTRY_WIN_EFFECT_OFF..SOUNDSENTRY_WIN_EFFECT_OFF + 4]
                .copy_from_slice(&SSWF_TITLE.to_le_bytes());
            assert_eq!(u32_misc::SystemParametersInfoW(SPI_SETSOUNDSENTRY, SOUNDSENTRY_SIZE as u32, ss.as_mut_ptr(), 0), TRUE);
            let mut got = [0u8; SOUNDSENTRY_SIZE];
            got[0..4].copy_from_slice(&(SOUNDSENTRY_SIZE as u32).to_le_bytes());
            assert_eq!(u32_misc::SystemParametersInfoW(SPI_GETSOUNDSENTRY, SOUNDSENTRY_SIZE as u32, got.as_mut_ptr(), 0), TRUE);
            assert_eq!(u32::from_le_bytes(got[4..8].try_into().unwrap()), SSF_SOUNDSENTRYON | SSF_AVAILABLE);
            assert_eq!(
                u32::from_le_bytes(got[SOUNDSENTRY_WIN_EFFECT_OFF..SOUNDSENTRY_WIN_EFFECT_OFF + 4].try_into().unwrap()),
                SSWF_TITLE
            );
            let _ = input::SetForegroundWindow(hwnd);
            let fg = input::GetForegroundWindow();
            let serial_before = if !fg.is_null() {
                window::get(fg as usize).map_or(0, |w| w.data().flash_serial)
            } else {
                0
            };
            assert_eq!(NtUserSoundSentry(), TRUE);
            if !fg.is_null() {
                let serial_after = window::get(fg as usize).map_or(0, |w| w.data().flash_serial);
                assert!(serial_after > serial_before);
            }
            // Restore SoundSentry off.
            ss[4..8].copy_from_slice(&0u32.to_le_bytes());
            ss[SOUNDSENTRY_WIN_EFFECT_OFF..SOUNDSENTRY_WIN_EFFECT_OFF + 4].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(u32_misc::SystemParametersInfoW(SPI_SETSOUNDSENTRY, SOUNDSENTRY_SIZE as u32, ss.as_mut_ptr(), 0), TRUE);

            let _ = window::DestroyWindow(hwnd);
        }
    }
}
