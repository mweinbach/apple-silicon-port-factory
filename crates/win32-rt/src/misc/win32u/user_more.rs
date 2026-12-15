//! Verified guest-local Win64 `NtUser*` window, menu, input, cursor, IME,
//! clipboard, DDE, queue, timer, handle, and thread-information syscalls
//! (`win32u::user_more`), converting 48 remaining `win32u.dll` Wine 12
//! `-syscall` exceptions into working native providers.
//!
//! # Submodules
//! - `window_props`: feedback settings, dialog DPI behavior / pointer / msgbox
//!   marker, desktop affinity, min/max, Z-order band, app foreground, per-window
//!   DPI override/defer/restore, and DPI plateau system-metrics cache (14).
//! - `oem_bitmaps`: `NtUserGetOemBitmapSize` and 5-arg `NtUserBitBltSysBmp` (2).
//! - `ime_input`: IME show-status triad, NLS keyboard IME notification, thread
//!   keyboard layout handles, numpad translation forcing, mouse-in-pointer
//!   auto-promotion / promotion, cursor visibility / clipping / DPI cursor
//!   linking, and foreground activation unlock (13).
//! - `clipboard_menu_queue`: clipboard access token, per-monitor menu scaling,
//!   menu drag leave, queue attachment, message-pump hook refcount, queue thread
//!   state flags, USER handle and timer-callback validation, direct event
//!   message dispatch, DDE service window lifecycle, theme broadcast, BSDR
//!   window registration/query, auto-rotation state, monitor background paint,
//!   and GUI thread info query/set (19).
//!
//! # Primary sources
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   MIT/CC0) for live-verified Win10/Win11 x64 signatures, arities, and
//!   `USERTHREADINFOCLASS` / `OBI_*` / `NtUserDdeInitialize` contracts.
//! - ReactOS (`win32ss/include/ntuser.h`, `win32ss/user/ntuser/{ime,message,
//!   misc,msgqueue.h,object,simplecall,timer,winpos}.c`, GPL/LGPL).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD).
//! - Microsoft Learn Win32 SDK & Wine 12 `include/winuser.h` (LGPL-2.1-or-later).

mod clipboard_menu_queue;
mod ime_input;
mod oem_bitmaps;
mod window_props;

pub(crate) use clipboard_menu_queue::{
    dde_error_subscribed, dispatch_dde_error, register_dde_client, retire_dde_thread,
    retire_dde_window, update_dde_client,
};
pub use clipboard_menu_queue::{
    NtUserBroadcastThemeChangeEvent, NtUserCsDdeUninitialize, NtUserDdeInitialize,
    NtUserDoInitMessagePumpHook, NtUserDoUninitMessagePumpHook,
    NtUserEnablePerMonitorMenuScaling, NtUserEvent, NtUserGetClipboardAccessToken, NtUserIsQueueAttached,
    NtUserMNDragLeave, NtUserPaintMonitor, NtUserQueryBSDRWindow, NtUserQueryInformationThread,
    NtUserRegisterBSDRWindow, NtUserSendEventMessage, NtUserSetAutoRotation,
    NtUserSetInformationThread, NtUserSetThreadState, NtUserValidateHandleSecure,
    NtUserUpdateInstance, NtUserValidateTimerCallback,
};
pub use ime_input::{
    NtUserAllowForegroundActivation, NtUserAutoPromoteMouseInPointer,
    NtUserBroadcastImeShowStatusChange, NtUserCheckImeShowStatusInThread,
    NtUserForceEnableNumpadTranslation, NtUserGetIMEShowStatus, NtUserHideCursorNoCapture,
    NtUserLinkDpiCursor, NtUserLockCursor, NtUserNlsKbdSendIMENotification,
    NtUserPromoteMouseInPointer, NtUserSetThreadLayoutHandles, NtUserShowSystemCursor,
};
pub use oem_bitmaps::{NtUserBitBltSysBmp, NtUserGetOemBitmapSize};
pub use window_props::{
    NtUserCheckWindowThreadDesktop, NtUserDeferWindowDpiChanges,
    NtUserEnsureDpiDepSysMetCacheForPlateau, NtUserForceWindowToDpiForTest,
    NtUserGetWindowFeedbackSetting, NtUserMinMaximize, NtUserRestoreWindowDpiChanges,
    NtUserSetDialogControlDpiChangeBehavior, NtUserSetDialogPointer, NtUserSetDpiForWindow,
    NtUserSetForegroundWindowForApplication, NtUserSetMsgBox, NtUserSetWindowBand,
    NtUserSetWindowFeedbackSetting,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::{gdi32, imm32};
    use crate::types::*;
    use crate::user32::{
        class, cursor, e, input, message, misc as u32_misc, monitor, window, ws, LPARAM, LRESULT,
        MSG, RECT, WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;

    const STATUS_SUCCESS: NTSTATUS = 0;
    const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, style: u32, parent: HWND, extra: i32, wndproc: usize) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: extra,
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
            10,
            10,
            200,
            120,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn feedback_settings_roundtrip_inheritance_and_unaligned() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let parent = make_window("um_fb_parent", WS_OVERLAPPEDWINDOW, null_mut(), 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            let child = make_window("um_fb_child", ws::CHILD | ws::VISIBLE, parent, 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert!(!parent.is_null() && !child.is_null());

            // Negative checks: invalid hwnd, invalid feedback type, bad flags, bad size
            let mut sz = 4u32;
            let mut val = 0i32;
            assert_eq!(NtUserGetWindowFeedbackSetting(null_mut(), 1, 0, &mut sz, (&mut val as *mut i32).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 0, 0, &mut sz, (&mut val as *mut i32).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 12, 0, &mut sz, (&mut val as *mut i32).cast()), FALSE);
            assert_eq!(NtUserSetWindowFeedbackSetting(parent, 1, 1, 4, (&val as *const i32).cast()), FALSE);
            assert_eq!(NtUserSetWindowFeedbackSetting(parent, 1, 0, 2, (&val as *const i32).cast()), FALSE);

            // Unconfigured initially
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 1, 0, &mut sz, (&mut val as *mut i32).cast()), FALSE);

            // Set via unaligned input buffer on parent
            let mut raw_in = [0u8; 8];
            let unaligned_in = raw_in.as_mut_ptr().add(1);
            unaligned_in.cast::<BOOL>().write_unaligned(TRUE);
            assert_eq!(NtUserSetWindowFeedbackSetting(parent, 1, 0, 4, unaligned_in), TRUE);

            // Size query (config == NULL)
            let mut qsz = 0u32;
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 1, 0, &mut qsz, null_mut()), TRUE);
            assert_eq!(qsz, 4);

            // Buffer too small
            let mut small = 2u32;
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 1, 0, &mut small, (&mut val as *mut i32).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(small, 4);

            // Child does not see parent without GWFS_INCLUDE_ANCESTORS, does see it with flag
            let mut raw_out = [0u8; 8];
            let unaligned_out = raw_out.as_mut_ptr().add(1);
            let mut out_sz = 4u32;
            assert_eq!(NtUserGetWindowFeedbackSetting(child, 1, 0, &mut out_sz, unaligned_out), FALSE);
            assert_eq!(NtUserGetWindowFeedbackSetting(child, 1, 1, &mut out_sz, unaligned_out), TRUE);
            assert_eq!(unaligned_out.cast::<BOOL>().read_unaligned(), TRUE);

            // Reset on parent
            assert_eq!(NtUserSetWindowFeedbackSetting(parent, 1, 0, 0, null()), TRUE);
            assert_eq!(NtUserGetWindowFeedbackSetting(parent, 1, 0, &mut out_sz, unaligned_out), FALSE);

            assert_eq!(window::DestroyWindow(parent), TRUE);
        }
    }

    #[test]
    fn dialog_dpi_behavior_pointer_and_msgbox_copy() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let parent = make_window("um_dlg_parent", WS_OVERLAPPEDWINDOW, null_mut(), 32, WNDPROC_HANDLE_DEF_WINDOW_W);
            let child_scale = make_window("um_dlg_c1", ws::CHILD | ws::VISIBLE, parent, 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            let child_fixed = make_window("um_dlg_c2", ws::CHILD | ws::VISIBLE, parent, 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert!(!parent.is_null() && !child_scale.is_null() && !child_fixed.is_null());

            // SetDialogPointer requires >= DLGWINDOWEXTRA (30)
            assert_eq!(NtUserSetDialogPointer(child_scale, 0x1234), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetDialogPointer(parent, 0x5678), TRUE);
            assert_eq!(window::get(parent as usize).unwrap().data().dialog_pointer, 0x5678);
            // FNID_DIALOG (0x02A4) accepted, conflicting FNID_BUTTON (0x02A0) rejected
            assert_eq!(super::super::NtUserSetWindowFNID(parent, 0x02A4), TRUE);
            assert_eq!(super::super::NtUserSetWindowFNID(parent, 0x02A0), FALSE);

            // SetDialogControlDpiChangeBehavior + SetDpiForWindow relayout
            assert_eq!(NtUserSetDialogControlDpiChangeBehavior(child_fixed, 0x80, 0), FALSE);
            assert_eq!(NtUserSetDialogControlDpiChangeBehavior(child_fixed, 0x2, 0x2), TRUE);
            assert_eq!(window::get(child_fixed as usize).unwrap().data().dialog_ctrl_dpi_behavior, 0x2);

            let orig_fixed = window::get(child_fixed as usize).unwrap().data().rect;
            let orig_scale = window::get(child_scale as usize).unwrap().data().rect;
            assert_eq!(NtUserForceWindowToDpiForTest(parent, 96), TRUE);
            assert_eq!(window::GetDpiForWindow(parent), 96);
            assert_eq!(NtUserSetDpiForWindow(parent, 192), STATUS_SUCCESS);
            assert_eq!(window::GetDpiForWindow(parent), 192);
            let after_fixed = window::get(child_fixed as usize).unwrap().data().rect;
            let after_scale = window::get(child_scale as usize).unwrap().data().rect;
            assert_eq!(after_fixed.right - after_fixed.left, orig_fixed.right - orig_fixed.left);
            assert_eq!(after_scale.right - after_scale.left, (orig_scale.right - orig_scale.left) * 2);

            // Defer + Restore DPI changes
            assert_eq!(NtUserDeferWindowDpiChanges(parent), TRUE);
            assert_eq!(NtUserSetDpiForWindow(parent, 144), STATUS_SUCCESS);
            assert_eq!(window::GetDpiForWindow(parent), 192); // still deferred
            assert_eq!(NtUserRestoreWindowDpiChanges(parent), TRUE);
            assert_eq!(window::GetDpiForWindow(parent), 144); // flushed on restore

            // Plateau cache validation
            assert_eq!(NtUserEnsureDpiDepSysMetCacheForPlateau(0), FALSE);
            assert_eq!(NtUserEnsureDpiDepSysMetCacheForPlateau(100), FALSE);
            assert_eq!(NtUserEnsureDpiDepSysMetCacheForPlateau(144), TRUE);

            // SetMsgBox -> WM_COPY copies caption text to clipboard
            let title = wide_z("MsgBox Copy Test");
            assert_eq!(window::SetWindowTextW(parent, title.as_ptr()), TRUE);
            assert_eq!(NtUserSetMsgBox(null_mut()), FALSE);
            assert_eq!(NtUserSetMsgBox(parent), TRUE);
            let _ = message::send_message(parent as usize, 0x0301, 0, 0);
            assert_eq!(u32_misc::clipboard_get_text().as_deref(), Some("MsgBox Copy Test"));

            assert_eq!(window::DestroyWindow(parent), TRUE);
        }
    }

    #[test]
    fn desktop_affinity_minmax_band_and_foreground() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w1 = make_window("um_w1", WS_OVERLAPPEDWINDOW, null_mut(), 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            let w2 = make_window("um_w2", WS_OVERLAPPEDWINDOW, null_mut(), 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert!(!w1.is_null() && !w2.is_null());

            // CheckWindowThreadDesktop
            let tid = crate::teb::thread_id();
            assert_eq!(NtUserCheckWindowThreadDesktop(w1, tid), TRUE);
            assert_eq!(NtUserCheckWindowThreadDesktop(null_mut(), tid), FALSE);
            assert_eq!(NtUserCheckWindowThreadDesktop(w1, 0), FALSE);
            assert_eq!(NtUserCheckWindowThreadDesktop(w1, 0x0BAD_F00D), FALSE);

            // MinMaximize
            assert_ne!(NtUserMinMaximize(null_mut(), 6, 0), STATUS_SUCCESS);
            assert_ne!(NtUserMinMaximize(w1, 99, 0), STATUS_SUCCESS);
            assert_eq!(NtUserMinMaximize(w1, 6 /* SW_MINIMIZE */, 0), STATUS_SUCCESS);
            assert_eq!(window::IsIconic(w1), TRUE);
            assert_eq!(NtUserMinMaximize(w1, 3 /* SW_MAXIMIZE */, 0), STATUS_SUCCESS);
            assert_eq!(window::IsZoomed(w1), TRUE);
            assert_eq!(NtUserMinMaximize(w1, 9 /* SW_RESTORE */, 0), STATUS_SUCCESS);
            assert_eq!(window::IsZoomed(w1), FALSE);

            // SetWindowBand
            assert_eq!(NtUserSetWindowBand(w1, null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetWindowBand(w1, null_mut(), 2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(NtUserSetWindowBand(w1, w2, 1), TRUE);

            // SetForegroundWindowForApplication + AllowForegroundActivation
            assert_eq!(NtUserSetForegroundWindowForApplication(null_mut()), FALSE);
            assert_eq!(NtUserSetForegroundWindowForApplication(w1), TRUE);
            assert_eq!(NtUserAllowForegroundActivation(), TRUE);

            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
    }

    #[test]
    fn oem_bitmap_size_and_bitblt_sys_bmp() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut raw = [0u8; 16];
            let unaligned = raw.as_mut_ptr().add(1).cast::<gdi32::SIZE>();
            assert_eq!(NtUserGetOemBitmapSize(93, unaligned), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserGetOemBitmapSize(0, null_mut()), FALSE);
            assert_eq!(NtUserGetOemBitmapSize(0, unaligned), TRUE);
            let sz = unaligned.read_unaligned();
            assert!(sz.cx > 0 && sz.cy > 0);

            assert_eq!(NtUserBitBltSysBmp(0, 0, 0, 0, 0x00CC_0020), FALSE);
            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 64, 64);
            let prev = gdi32::SelectObject(dc, bmp);
            assert_eq!(NtUserBitBltSysBmp(dc, 2, 2, 93, 0x00CC_0020), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserBitBltSysBmp(dc, 2, 2, 0, 0x00CC_0020), TRUE);
            let px = gdi32::GetPixel(dc, 2, 2);
            assert_ne!(px, 0xFFFF_FFFF);
            let _ = gdi32::SelectObject(dc, prev);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);
        }
    }

    static IME_EVENTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    unsafe extern "win64" fn ime_watch(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == 0x0282 {
            IME_EVENTS.lock().unwrap().push(wp);
        }
        crate::user32::defproc::DefWindowProcW(h, msg, wp, lp)
    }

    #[test]
    fn ime_show_status_layout_numpad_pointer_and_cursor() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::misc::win32u::suppress293::reset_cursor_suppression_for_test();
        unsafe {
            let proc = crate::user32::register_typed_host_wndproc(ime_watch);
            let w1 = make_window("um_ime1", WS_OVERLAPPEDWINDOW, null_mut(), 0, proc);
            let w2 = make_window("um_ime2", WS_OVERLAPPEDWINDOW, null_mut(), 0, proc);
            IME_EVENTS.lock().unwrap().clear();

            assert_eq!(NtUserBroadcastImeShowStatusChange(null_mut(), FALSE), FALSE);
            assert_eq!(NtUserBroadcastImeShowStatusChange(w1, FALSE), TRUE);
            assert_eq!(NtUserGetIMEShowStatus(), FALSE);
            assert_eq!(NtUserCheckImeShowStatusInThread(w2), TRUE);
            assert_eq!(NtUserBroadcastImeShowStatusChange(w1, TRUE), TRUE);
            assert_eq!(NtUserGetIMEShowStatus(), TRUE);
            assert_eq!(*IME_EVENTS.lock().unwrap(), vec![1, 1, 2]);

            // NlsKbdSendIMENotification
            let himc = imm32::default_input_context();
            assert_eq!(NtUserNlsKbdSendIMENotification(1, 0x0003), TRUE);
            assert_eq!(imm32::ImmGetOpenStatus(himc), TRUE);
            let mut conv = 0u32;
            let mut sent = 0u32;
            assert_eq!(imm32::ImmGetConversionStatus(himc, &mut conv, &mut sent), TRUE);
            assert_eq!(conv, 0x0003);
            assert_eq!(NtUserNlsKbdSendIMENotification(0, 0), TRUE);

            // SetThreadLayoutHandles
            let cur_hkl = input::GetKeyboardLayout(0);
            assert_eq!(NtUserSetThreadLayoutHandles(cur_hkl, cur_hkl), TRUE);
            assert_eq!(NtUserSetThreadLayoutHandles(0x0BAD_F00D, cur_hkl), FALSE);

            // ForceEnableNumpadTranslation
            let ks = [0u8; 256];
            let mut buf = [0u16; 4];
            let prev_np = NtUserForceEnableNumpadTranslation(FALSE);
            assert_eq!(input::ToUnicode(0x24 /* VK_HOME */, 0x47, ks.as_ptr(), buf.as_mut_ptr(), 4, 0), 0);
            assert_eq!(NtUserForceEnableNumpadTranslation(TRUE), 0);
            assert_eq!(input::ToUnicode(0x24 /* VK_HOME */, 0x47, ks.as_ptr(), buf.as_mut_ptr(), 4, 0), 1);
            assert_eq!(buf[0], b'7' as u16);
            let _ = NtUserForceEnableNumpadTranslation(prev_np as BOOL);

            // AutoPromoteMouseInPointer + PromoteMouseInPointer
            assert_eq!(NtUserAutoPromoteMouseInPointer(1), TRUE);
            assert_eq!(input::IsMouseInPointerEnabled(), TRUE);
            assert_eq!(NtUserPromoteMouseInPointer(0), TRUE);
            assert_eq!(NtUserAutoPromoteMouseInPointer(0), TRUE);

            // ShowSystemCursor + HideCursorNoCapture + LockCursor + LinkDpiCursor
            assert_eq!(NtUserShowSystemCursor(1), TRUE);
            assert_eq!(NtUserShowSystemCursor(0), TRUE);
            assert_eq!(NtUserHideCursorNoCapture(), 1);
            let mut ci = cursor::CURSORINFO {
                cb_size: std::mem::size_of::<cursor::CURSORINFO>() as u32,
                flags: 0,
                cursor: 0,
                pos: crate::user32::POINT { x: 0, y: 0 },
            };
            assert_eq!(cursor::GetCursorInfo(&mut ci), TRUE);
            assert_eq!(ci.flags, 0);
            assert_eq!(NtUserShowSystemCursor(1), TRUE);
            assert_eq!(NtUserShowSystemCursor(0), TRUE);

            let clip_in = RECT::new(10, 20, 110, 120);
            assert_eq!(NtUserLockCursor(&clip_in), TRUE);
            let mut clip_out = RECT::default();
            assert_eq!(cursor::GetClipCursor(&mut clip_out), TRUE);
            assert_eq!(clip_out, clip_in);
            assert_eq!(NtUserLockCursor(null()), TRUE);

            let arrow = cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR);
            let ibeam = cursor::LoadCursorW(null_mut(), 32513 as LPCWSTR);
            assert_eq!(NtUserLinkDpiCursor(arrow, ibeam, 144), TRUE);
            assert_eq!(cursor::dpi_cursor_for(arrow, 144), Some(ibeam));
            assert_eq!(NtUserLinkDpiCursor(0, ibeam, 144), FALSE);
            assert_eq!(NtUserLinkDpiCursor(arrow, ibeam, 0), FALSE);

            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
    }

    #[test]
    fn clipboard_menu_queue_dde_handles_and_thread_info() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let w = make_window("um_cmq", WS_OVERLAPPEDWINDOW, null_mut(), 0, WNDPROC_HANDLE_DEF_WINDOW_W);
            assert!(!w.is_null());

            // Clipboard access token
            let mut tok: HANDLE = null_mut();
            assert_eq!(NtUserGetClipboardAccessToken(null_mut(), 0x0008), FALSE);
            u32_misc::clipboard_set_text("token-test");
            assert_eq!(NtUserGetClipboardAccessToken(&mut tok, 0), FALSE);
            assert_eq!(NtUserGetClipboardAccessToken(&mut tok, 0x0008 /* TOKEN_QUERY */), TRUE);
            assert!(!tok.is_null());
            assert_eq!(crate::kernel32::threads::CloseHandle(tok), TRUE);

            // Menu scaling & drag leave
            assert_eq!(NtUserEnablePerMonitorMenuScaling(), TRUE);
            assert_eq!(NtUserMNDragLeave(), FALSE);

            // Queue attached, pump hooks, thread state
            assert_eq!(NtUserIsQueueAttached(), FALSE);
            assert_eq!(NtUserDoUninitMessagePumpHook(), FALSE);
            assert_eq!(NtUserDoInitMessagePumpHook(), TRUE);
            assert_eq!(NtUserDoUninitMessagePumpHook(), TRUE);
            assert_eq!(NtUserDoUninitMessagePumpHook(), FALSE);

            assert_eq!(NtUserSetThreadState(0x0010, 0x0010), 0);
            assert_eq!(NtUserSetThreadState(0, 0x0010), 0x0010);
            assert_eq!(NtUserSetThreadState(0xFFFF, 0xFFFF), 0); // disallowed bits rejected

            // ValidateHandleSecure & ValidateTimerCallback
            assert_eq!(NtUserValidateHandleSecure(null_mut()), FALSE);
            assert_eq!(NtUserValidateHandleSecure(0x1234_5678usize as HANDLE), FALSE);
            assert_eq!(NtUserValidateHandleSecure(w), TRUE);
            let menu = u32_misc::CreatePopupMenu();
            assert_eq!(NtUserValidateHandleSecure(menu as HANDLE), TRUE);
            assert_eq!(u32_misc::DestroyMenu(menu), TRUE);
            assert_eq!(NtUserValidateHandleSecure(menu as HANDLE), FALSE);

            let cb_addr = 0x1000_2000usize;
            assert_eq!(NtUserValidateTimerCallback(cb_addr as isize), FALSE);
            let tid_ev = message::SetTimer(w, 77, 1000, cb_addr);
            assert_ne!(tid_ev, 0);
            assert_eq!(NtUserValidateTimerCallback(cb_addr as isize), TRUE);
            assert_eq!(message::KillTimer(w, 77), TRUE);
            assert_eq!(NtUserValidateTimerCallback(cb_addr as isize), FALSE);

            // SendEventMessage & BroadcastThemeChangeEvent
            assert_eq!(NtUserSendEventMessage(null_mut(), 0, 0, 0), FALSE);
            assert_eq!(NtUserSendEventMessage(w, 0x0000, 0, 0), TRUE);
            assert_eq!(NtUserBroadcastThemeChangeEvent(1, 2), TRUE);
            let mut msg = std::mem::zeroed::<MSG>();
            let mut got_theme = false;
            while message::PeekMessageW(&mut msg, w, 0x031A, 0x031A, 1) != FALSE {
                if msg.wparam == 1 && msg.lparam == 2 {
                    got_theme = true;
                }
            }
            assert!(got_theme);

            // DdeInitialize + CsDdeUninitialize
            let mut inst: HANDLE = null_mut();
            let mut dde_hwnd: HWND = null_mut();
            let mut mon_flags = 0xDEADu32;
            assert_ne!(NtUserDdeInitialize(null_mut(), &mut dde_hwnd, &mut mon_flags, 0, 0), 0);
            assert_eq!(NtUserDdeInitialize(&mut inst, &mut dde_hwnd, &mut mon_flags, 0, 0x42), 0);
            assert!(!inst.is_null() && window::exists(dde_hwnd as usize));
            let mut out = [0xffu8; 6];
            let mask = out.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(NtUserUpdateInstance(inst, mask, u32::MAX), 0);
            assert_eq!(mask.read_unaligned(), 0xff18_0000);
            assert_eq!(NtUserUpdateInstance(inst, mask, 0x1100_0000), 0);
            assert_eq!(mask.read_unaligned(), 0x1100_0000);
            assert_eq!((out[0], out[5]), (0xff, 0xff));
            let mut other = null_mut();
            let mut second = null_mut();
            assert_eq!(NtUserDdeInitialize(&mut other, &mut second, &mut mon_flags, 0x4100_0000, 0), 0);
            assert_eq!(mon_flags, 0x5100_0000);
            assert_eq!(NtUserUpdateInstance(inst, null_mut(), 0), 0x4006);
            assert_eq!(window::DestroyWindow(second), TRUE);
            assert_eq!(NtUserUpdateInstance(other, mask, 0), 0x4006);
            assert_eq!(NtUserUpdateInstance(inst, mask, 0x0100_0000), 0);
            assert_eq!(mask.read_unaligned(), 0x0100_0000);
            assert_eq!(NtUserCsDdeUninitialize(inst), TRUE);
            assert!(!window::exists(dde_hwnd as usize));
            assert_eq!(NtUserCsDdeUninitialize(inst), FALSE);

            // BSDR window + AutoRotation + PaintMonitor
            assert_eq!(NtUserRegisterBSDRWindow(w, 0x11), TRUE);
            assert_eq!(NtUserQueryBSDRWindow(), w);
            assert_eq!(NtUserSetAutoRotation(0), TRUE);
            let mut ar = 0u32;
            assert_eq!(u32_misc::GetAutoRotationState(&mut ar), TRUE);
            assert_ne!(ar & 0x01, 0);
            assert_eq!(NtUserSetAutoRotation(1), TRUE);

            let hmon = monitor::MonitorFromPoint(0, 1);
            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 32, 32);
            let prev = gdi32::SelectObject(dc, bmp);
            let prc = RECT::new(0, 0, 16, 16);
            assert_eq!(NtUserPaintMonitor(0, dc, &prc), FALSE);
            assert_eq!(NtUserPaintMonitor(hmon, dc, &prc), TRUE);
            let _ = gdi32::SelectObject(dc, prev);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);

            // QueryInformationThread & SetInformationThread
            let cur_th = (-2isize) as HANDLE;
            let set_flag = 0x0002_0000u64;
            assert_eq!(
                NtUserSetInformationThread(cur_th, 1, (&set_flag as *const u64).cast(), 8),
                STATUS_SUCCESS
            );
            let mut q_flag = 0u32;
            assert_eq!(
                NtUserQueryInformationThread(cur_th, 1, (&mut q_flag as *mut u32).cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(q_flag, 0x0002_0000);
            let clear_flag = 0u64;
            assert_eq!(
                NtUserSetInformationThread(cur_th, 1, (&clear_flag as *const u64).cast(), 8),
                STATUS_SUCCESS
            );
            let mut task_buf = [0u16; 64];
            assert_eq!(
                NtUserQueryInformationThread(cur_th, 2, task_buf.as_mut_ptr().cast(), 128),
                STATUS_SUCCESS
            );
            assert_ne!(task_buf[0], 0);
            let mut hung_val = 5000u32;
            assert_eq!(
                NtUserQueryInformationThread(cur_th, 4, (&mut hung_val as *mut u32).cast(), 4),
                STATUS_SUCCESS
            );
            let docked = 1u32;
            assert_eq!(
                NtUserSetInformationThread(cur_th, 16, (&docked as *const u32).cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(u32_misc::GetSystemMetrics(0x2004), 1);
            let undocked = 0u32;
            assert_eq!(
                NtUserSetInformationThread(cur_th, 16, (&undocked as *const u32).cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(NtUserQueryInformationThread(cur_th, 99, (&mut q_flag as *mut u32).cast(), 4), 0xc000_0003u32 as NTSTATUS);

            assert_eq!(window::DestroyWindow(w), TRUE);
            assert!(NtUserQueryBSDRWindow().is_null());
        }
    }
}
