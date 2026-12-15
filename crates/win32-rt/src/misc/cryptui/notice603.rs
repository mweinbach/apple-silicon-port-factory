//! Verified retail Windows 7 SP1 x64 `cryptui.dll!I_CryptUIProtectFailure`
//! guest-local modal warning notice implementation.
//!
//! # Verified static ABI evidence
//! Read-only static inspection against official Microsoft Windows 7 SP1 AMD64
//! `cryptui.dll` (SHA-256
//! `34e079a6ab2d41d1e0b3887b6ae31c43941061b7176fff2801c3f465c2c89578`, export
//! ordinal `#52`, RVA `0x23f4`, body `0x23f4..0x24b6`):
//! - Signature: `DWORD WINAPI I_CryptUIProtectFailure(PCRYPTPROTECT_PROMPTSTRUCT pPromptStruct, DWORD dwFlags)`.
//! - `CRYPTPROTECT_PROMPTSTRUCT` is 24 bytes (`0x18`) on Win64:
//!   - `+0x00`: `cbSize` (must equal `0x18`; see sibling `I_CryptUIProtect` at RVA `0x21bc`, `0x220f..0x2217`)
//!   - `+0x04`: `dwPromptFlags` (bit 0 `CRYPTPROTECT_PROMPT_ON_UNPROTECT = 0x1`)
//!   - `+0x08`: `hwndApp` (optional owner `HWND`)
//!   - `+0x10`: `szPrompt` (`LPCWSTR`, never dereferenced or inspected by `I_CryptUIProtectFailure`)
//! - Control flow (`0x2418..0x2496`):
//!   - CommonInit failure yields 87. Retail assumes a valid prompt.
//!     This provider also rejects unreadable or incorrectly sized records.
//!   - If `(pPromptStruct->dwPromptFlags & CRYPTPROTECT_PROMPT_ON_UNPROTECT) == 0`,
//!     returns `ERROR_SUCCESS` (`0`) without displaying UI.
//!   - If `(dwFlags & CRYPTPROTECT_UI_FORBIDDEN) != 0`, returns
//!     `ERROR_PASSWORD_RESTRICTION` (`0x52d` / `1325`).
//!   - Otherwise presents an OK-only warning modal dialog (`MB_OK | MB_ICONWARNING`)
//!     owned by `pPromptStruct->hwndApp`. We use local English text in
//!     place of resources 0xd4d and 0xd4e and require explicit dismissal.
//!
//! # Scope and invariants
//! - Genuine Win32 modal dialog via `user32::dialog::DialogBoxIndirectParamW`
//!   and standard guest dialog controls (`Static` warning icon, `Static` text,
//!   single `Button` `IDOK`), avoiding `MessageBoxW`'s synthetic headless OK.
//! - Zero headless auto-acceptance: in non-interactive headless sessions without
//!   an active same-thread guest modal hook driver (`user32::misc::has_modal_driver`),
//!   fails honestly with `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Zero secrets touched or logged (`szPrompt` is never read), strict owner
//!   validation, bounded nesting and interaction counts, and zero locks held
//!   across Win32 dispatch or callbacks.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::mgr290::TemplateBuilder;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, FALSE, HWND, LPCWSTR};
use crate::user32::{
    self, controls, cursor, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

const CRYPTPROTECT_PROMPT_ON_UNPROTECT: u32 = 0x0000_0001;
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x0000_0001;

const ERROR_NESTING_NOT_ALLOWED: u32 = 215;
const ERROR_CANCELLED: u32 = 1223;
const ERROR_PASSWORD_RESTRICTION: u32 = 0x052D; // 1325
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const SS_ICON: u32 = 0x0000_0003;
const SS_NOPREFIX: u32 = 0x0000_0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_NOTICE_ICON: i32 = 20;
const IDC_NOTICE_TEXT: i32 = 0xFFFF;
const IDI_WARNING: usize = 32515;

const MAX_NESTED_DIALOGS: usize = 8;
const MAX_IGNORED_INTERACTIONS: u32 = 64;

const NOTICE_CAPTION: &str = "Data protection";
const NOTICE_TEXT: &str = "Windows could not unprotect the data.";
const NOTICE_OK_LABEL: &str = "OK";

// ---------------------------------------------------------------------------
// Verified Win64 ABI structure
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptProtectPromptStruct {
    cb_size: u32,
    dw_prompt_flags: u32,
    hwnd_app: HWND,
    _sz_prompt: LPCWSTR,
}
const _: () = assert!(size_of::<CryptProtectPromptStruct>() == 24);

// ---------------------------------------------------------------------------
// Helpers: interactive check, owner validation, checked prompt parsing
// ---------------------------------------------------------------------------

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn normalize_owner(hwnd: HWND) -> Result<HWND, u32> {
    if hwnd.is_null() || hwnd == window::GetDesktopWindow() {
        return Ok(null_mut());
    }
    let Some(w) = window::get(hwnd as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.data().destroying {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(hwnd)
}

unsafe fn parse_prompt(prompt: *const u8) -> Result<CryptProtectPromptStruct, u32> {
    let bytes =
        crate::kernel32::guest::read::<24>(prompt).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let record = bytes
        .as_ptr()
        .cast::<CryptProtectPromptStruct>()
        .read_unaligned();
    if record.cb_size != size_of::<CryptProtectPromptStruct>() as u32 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(record)
}

fn build_notice_template(caption: &str, text: &str) -> Vec<u8> {
    let lines = text
        .lines()
        .map(|s| s.encode_utf16().count().div_ceil(40).max(1))
        .sum::<usize>();
    let height = 72 + 10 * lines.saturating_sub(2).min(24) as u16;
    let mut b = TemplateBuilder::new(caption, 240, height);
    b.control(CLASS_STATIC, IDC_NOTICE_ICON, SS_ICON, [10, 12, 20, 20], "");
    b.control(
        CLASS_STATIC,
        IDC_NOTICE_TEXT,
        SS_NOPREFIX,
        [38, 14, 192, height - 46],
        text,
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::GROUP | ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [92, height - 24, 56, 15],
        NOTICE_OK_LABEL,
    );
    b.finish()
}

// ---------------------------------------------------------------------------
// Modal session state & dialog procedure
// ---------------------------------------------------------------------------

struct NoticeSession {
    token: usize,
    hwnd: Cell<usize>,
    dismissed: Cell<bool>,
    ended: Cell<bool>,
    ignored_interactions: Cell<u32>,
    error: Cell<u32>,
}

impl NoticeSession {
    unsafe fn record_ignored_interaction(&self, hwnd: HWND) -> LRESULT {
        let next = self.ignored_interactions.get().saturating_add(1);
        self.ignored_interactions.set(next);
        if next >= MAX_IGNORED_INTERACTIONS && !self.ended.get() {
            self.error.set(ERROR_CANCELLED);
            self.ended.set(true);
            dialog::EndDialog(hwnd, -1);
        }
        1
    }
}

static NEXT_SESSION_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_NOTICES: RefCell<Vec<Rc<NoticeSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct NoticeSessionGuard(usize);

impl Drop for NoticeSessionGuard {
    fn drop(&mut self) {
        ACTIVE_NOTICES.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

unsafe extern "win64" fn protect_failure_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_NOTICES.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0)
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            session.hwnd.set(hwnd as usize);
            if let Some(w) = window::get(hwnd as usize) {
                w.data().is_msgbox = true;
            }
            if interactive() {
                let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
                if !window::get(ok_btn as usize).is_some_and(|w| w.data().native_control) {
                    session.error.set(err::ERROR_NOT_SUPPORTED);
                    session.ended.set(true);
                    dialog::EndDialog(hwnd, -1);
                    return 1;
                }
            }
            let icon = cursor::LoadIconW(null_mut(), IDI_WARNING as LPCWSTR);
            if icon != 0 {
                dialog::SendDlgItemMessageW(hwnd, IDC_NOTICE_ICON, wm::STM_SETICON, icon, 0);
            }
            let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
            if !ok_btn.is_null() {
                input::SetFocus(ok_btn);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            if session.ended.get() {
                return 1;
            }
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 {
                return session.record_ignored_interaction(hwnd);
            }
            match id {
                IDOK => {
                    let target = dialog::GetDlgItem(hwnd, IDOK);
                    if target.is_null()
                        || (lp != 0 && lp as HWND != target)
                        || window::IsWindowEnabled(target) == FALSE
                    {
                        return session.record_ignored_interaction(hwnd);
                    }
                    session.dismissed.set(true);
                    session.ended.set(true);
                    dialog::EndDialog(hwnd, IDOK as isize);
                    1
                }
                IDCANCEL => {
                    let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
                    if ok_btn.is_null() || lp != 0 || window::IsWindowEnabled(ok_btn) == FALSE {
                        return session.record_ignored_interaction(hwnd);
                    }
                    session.dismissed.set(true);
                    session.ended.set(true);
                    dialog::EndDialog(hwnd, IDOK as isize);
                    1
                }
                _ => session.record_ignored_interaction(hwnd),
            }
        }
        wm::CLOSE => {
            if session.ended.get() {
                return 1;
            }
            let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
            if !ok_btn.is_null() && window::IsWindowEnabled(ok_btn) != FALSE {
                session.dismissed.set(true);
                session.ended.set(true);
                dialog::EndDialog(hwnd, IDOK as isize);
                return 1;
            }
            session.record_ignored_interaction(hwnd)
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

/// Retail `cryptui.dll!I_CryptUIProtectFailure` (Win7 SP1 AMD64 ordinal `#52`, RVA `0x23f4`).
///
/// Validates the 24-byte `CRYPTPROTECT_PROMPTSTRUCT` without reading `szPrompt`,
/// honors `CRYPTPROTECT_PROMPT_ON_UNPROTECT` (`0x1`) and `CRYPTPROTECT_UI_FORBIDDEN`
/// (`0x1` -> `ERROR_PASSWORD_RESTRICTION`), validates the owner `HWND`, and displays
/// a real OK-only warning modal dialog backed by standard guest dialog controls.
pub unsafe extern "win64" fn I_CryptUIProtectFailure(prompt: *const u8, flags: u32) -> u32 {
    // CommonInit (0x3d30): both dependencies are built into this runtime.
    crate::misc::riched32::ensure_richedit10_class();
    crate::misc::comctl32::InitCommonControlsEx([8u32, 0xe003].as_ptr().cast());
    let record = match parse_prompt(prompt) {
        Ok(r) => r,
        Err(code) => {
            set_last_error(code);
            return code;
        }
    };

    if (record.dw_prompt_flags & CRYPTPROTECT_PROMPT_ON_UNPROTECT) == 0 {
        return err::ERROR_SUCCESS;
    }

    if (flags & CRYPTPROTECT_UI_FORBIDDEN) != 0 {
        return ERROR_PASSWORD_RESTRICTION;
    }

    let owner = match normalize_owner(record.hwnd_app) {
        Ok(h) => h,
        Err(code) => {
            set_last_error(code);
            return code;
        }
    };

    show_warning(owner, NOTICE_CAPTION, NOTICE_TEXT)
}

/// OK-only MB_ICONWARNING for validated owners. Both callers require a
/// real modal dismissal, including when driven by an installed guest hook.
pub(in crate::misc) unsafe fn show_warning(owner: HWND, caption: &str, text: &str) -> u32 {
    if ACTIVE_NOTICES.with(|stack| stack.borrow().len() >= MAX_NESTED_DIALOGS) {
        set_last_error(ERROR_NESTING_NOT_ALLOWED);
        return ERROR_NESTING_NOT_ALLOWED;
    }

    if !interactive() && !misc::has_modal_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION;
    }

    let template = build_notice_template(caption, text);
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(NoticeSession {
        token,
        hwnd: Cell::new(0),
        dismissed: Cell::new(false),
        ended: Cell::new(false),
        ignored_interactions: Cell::new(0),
        error: Cell::new(0),
    });

    ACTIVE_NOTICES.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = NoticeSessionGuard(token);

    let proc = user32::register_typed_host_wndproc(protect_failure_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );

    let session_err = session.error.get();
    if session_err != 0 {
        set_last_error(session_err);
        return session_err;
    }
    if res == -1 {
        let le = last_error();
        let code = if le != 0 { le } else { err::ERROR_GEN_FAILURE };
        set_last_error(code);
        return code;
    }
    if !session.dismissed.get() || res != IDOK as isize {
        set_last_error(ERROR_CANCELLED);
        return ERROR_CANCELLED;
    }

    err::ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, read_unaligned, write_unaligned};
    use std::sync::{Arc, Barrier};

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::strings::to_wide_z;
    use crate::types::TRUE;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use crate::user32::{message, MSG};

    const PAGE_STRIDE: usize = 0x4000;

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    enum HookAction {
        ClickOk,
        SendClose,
        SendEscape,
        PostQuit,
        SpamInvalidThenOk,
        SpamExceedsBound,
    }

    struct HookState {
        action: HookAction,
        owner: HWND,
        fired: bool,
        caption: String,
        body: String,
        ok_label: String,
        has_cancel_btn: bool,
        icon_handle: isize,
        owner_disabled: bool,
        stayed_open_after_invalid: bool,
    }

    impl HookState {
        fn new(action: HookAction, owner: HWND) -> Self {
            Self {
                action,
                owner,
                fired: false,
                caption: String::new(),
                body: String::new(),
                ok_label: String::new(),
                has_cancel_btn: false,
                icon_handle: 0,
                owner_disabled: false,
                stayed_open_after_invalid: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_notice_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let h_text = dialog::GetDlgItem(hdlg, IDC_NOTICE_TEXT);
                let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                if !h_text.is_null() && !h_ok.is_null() {
                    let info = TEST_HOOK.with(|slot| {
                        slot.borrow_mut().as_mut().and_then(|st| {
                            if st.fired {
                                None
                            } else {
                                st.fired = true;
                                let tag = match st.action {
                                    HookAction::ClickOk => 0u8,
                                    HookAction::SendClose => 1,
                                    HookAction::SendEscape => 2,
                                    HookAction::PostQuit => 3,
                                    HookAction::SpamInvalidThenOk => 4,
                                    HookAction::SpamExceedsBound => 5,
                                };
                                Some((tag, st.owner))
                            }
                        })
                    });
                    if let Some((tag, owner)) = info {
                        let caption = read_window_text(hdlg);
                        let body = read_window_text(h_text);
                        let ok_label = read_window_text(h_ok);
                        let has_cancel_btn = !dialog::GetDlgItem(hdlg, IDCANCEL).is_null();
                        let icon_handle = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_NOTICE_ICON,
                            wm::STM_GETICON,
                            0,
                            0,
                        );
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;
                        let mut stayed_open_after_invalid = false;

                        match tag {
                            0 => {
                                message::PostMessageW(h_ok, wm::BM_CLICK, 0, 0);
                            }
                            1 => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            2 => {
                                message::PostMessageW(hdlg, wm::COMMAND, IDCANCEL as WPARAM, 0);
                            }
                            3 => {
                                message::PostQuitMessage(0);
                            }
                            4 => {
                                message::SendMessageW(hdlg, wm::COMMAND, 999, 0);
                                message::SendMessageW(hdlg, wm::COMMAND, (1usize << 16) | 1, 0);
                                message::SendMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0x1234);
                                stayed_open_after_invalid = window::exists(hdlg as usize)
                                    && ACTIVE_NOTICES.with(|stack| {
                                        stack
                                            .borrow()
                                            .iter()
                                            .rev()
                                            .find(|s| s.hwnd.get() == hdlg as usize)
                                            .is_some_and(|s| !s.ended.get())
                                    });
                                message::PostMessageW(h_ok, wm::BM_CLICK, 0, 0);
                            }
                            5 => {
                                for _ in 0..MAX_IGNORED_INTERACTIONS {
                                    message::SendMessageW(hdlg, wm::COMMAND, 999, 0);
                                }
                            }
                            _ => unreachable!(),
                        }

                        TEST_HOOK.with(|slot| {
                            if let Some(st) = slot.borrow_mut().as_mut() {
                                st.caption = caption;
                                st.body = body;
                                st.ok_label = ok_label;
                                st.has_cancel_btn = has_cancel_btn;
                                st.icon_handle = icon_handle;
                                st.owner_disabled = owner_disabled;
                                st.stayed_open_after_invalid = stayed_open_after_invalid;
                            }
                        });
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe extern "win64" fn noop_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn run_with_hook<F: FnOnce() -> u32>(state: HookState, f: F) -> (u32, HookState) {
        TEST_HOOK.with(|s| *s.borrow_mut() = Some(state));
        let hook_ptr = test_notice_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(
            misc::WH_CALLWNDPROC,
            hook_ptr,
            null_mut(),
            GetCurrentThreadId(),
        );
        assert_ne!(hhk, 0);
        let ret = f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        let final_state = TEST_HOOK.with(|s| s.borrow_mut().take().unwrap());
        (ret, final_state)
    }

    unsafe fn create_test_owner() -> HWND {
        let cls = to_wide_z("Static");
        let title = to_wide_z("ProtectFailureOwner");
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            ws::POPUP,
            0,
            0,
            100,
            40,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn protect_failure_validation_flags_and_guard_pages() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard as *mut c_void,
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );

            // Null and low/unreadable prompt pointers are rejected.
            assert_eq!(
                I_CryptUIProtectFailure(null(), 0),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_CryptUIProtectFailure(0x100usize as *const u8, 0),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_CryptUIProtectFailure(guard, 0),
                err::ERROR_INVALID_PARAMETER
            );

            // Wrong cbSize right before guard page (no over-read).
            let short_ptr = guard.sub(4) as *mut u32;
            write_unaligned(short_ptr, 16);
            assert_eq!(
                I_CryptUIProtectFailure(short_ptr as *const u8, 0),
                err::ERROR_INVALID_PARAMETER
            );

            // Valid cbSize=24 truncated into PAGE_NOACCESS guard page.
            let trunc_ptr = guard.sub(16) as *mut u32;
            write_unaligned(trunc_ptr, size_of::<CryptProtectPromptStruct>() as u32);
            assert_eq!(
                I_CryptUIProtectFailure(trunc_ptr as *const u8, 0),
                err::ERROR_INVALID_PARAMETER
            );

            // Non-24 cbSize in readable memory.
            let bad_size = CryptProtectPromptStruct {
                cb_size: 20,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: null_mut(),
                _sz_prompt: guard as LPCWSTR,
            };
            assert_eq!(
                I_CryptUIProtectFailure(&bad_size as *const _ as *const u8, 0),
                err::ERROR_INVALID_PARAMETER
            );

            // PROMPT_ON_UNPROTECT clear -> immediate ERROR_SUCCESS even with UI_FORBIDDEN
            // and an unreadable szPrompt (never inspected).
            let no_prompt = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: 0x2,
                hwnd_app: 0xDEADusize as HWND,
                _sz_prompt: guard as LPCWSTR,
            };
            assert_eq!(
                I_CryptUIProtectFailure(
                    &no_prompt as *const _ as *const u8,
                    CRYPTPROTECT_UI_FORBIDDEN,
                ),
                err::ERROR_SUCCESS
            );

            // PROMPT_ON_UNPROTECT set + CRYPTPROTECT_UI_FORBIDDEN -> ERROR_PASSWORD_RESTRICTION.
            let forbidden = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: null_mut(),
                _sz_prompt: guard as LPCWSTR,
            };
            assert_eq!(
                I_CryptUIProtectFailure(
                    &forbidden as *const _ as *const u8,
                    CRYPTPROTECT_UI_FORBIDDEN,
                ),
                ERROR_PASSWORD_RESTRICTION
            );

            // Invalid owner HWND -> ERROR_INVALID_WINDOW_HANDLE.
            let bad_owner = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: 0xDEAD_BEEFusize as HWND,
                _sz_prompt: guard as LPCWSTR,
            };
            assert_eq!(
                I_CryptUIProtectFailure(&bad_owner as *const _ as *const u8, 0),
                err::ERROR_INVALID_WINDOW_HANDLE
            );

            assert_eq!(VirtualFree(pages as *mut c_void, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn protect_failure_rejects_cross_thread_owner_and_headless_without_same_thread_hook() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let prompt = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: null_mut(),
                _sz_prompt: 0xDEAD_BEEFusize as LPCWSTR,
            };

            // Headless without any guest hook must fail honestly (no synthetic OK).
            assert_eq!(
                I_CryptUIProtectFailure(&prompt as *const _ as *const u8, 0),
                ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            );

            // A hook installed only on another thread and an owner window owned by
            // another thread must both fail honestly.
            let ready = Arc::new(Barrier::new(2));
            let done = Arc::new(Barrier::new(2));
            let other_hwnd = Arc::new(AtomicUsize::new(0));
            let r2 = ready.clone();
            let d2 = done.clone();
            let h2 = other_hwnd.clone();

            let worker = std::thread::spawn(move || {
                let owner = create_test_owner();
                h2.store(owner as usize, Ordering::Release);
                let hook_ptr = noop_hook as *const () as usize;
                crate::register_native_va(hook_ptr as u64, hook_ptr);
                let hhk = SetWindowsHookExW(
                    misc::WH_CALLWNDPROC,
                    hook_ptr,
                    null_mut(),
                    GetCurrentThreadId(),
                );
                assert_ne!(hhk, 0);
                r2.wait();
                d2.wait();
                assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
                assert_eq!(window::DestroyWindow(owner), TRUE);
            });

            ready.wait();
            let foreign = other_hwnd.load(Ordering::Acquire) as HWND;
            let foreign_prompt = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: foreign,
                _sz_prompt: null(),
            };
            assert_eq!(
                I_CryptUIProtectFailure(&foreign_prompt as *const _ as *const u8, 0),
                ERROR_WINDOW_OF_OTHER_THREAD
            );
            assert_eq!(
                I_CryptUIProtectFailure(&prompt as *const _ as *const u8, 0),
                ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            );
            done.wait();
            worker.join().unwrap();
        }
    }

    #[test]
    fn protect_failure_modal_warning_dialog_dispatch_and_bounds() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = create_test_owner();

            // 1. Odd (+1) unaligned struct with invalid szPrompt (never read), real owner,
            //    and same-thread hook verifying caption/text/icon/OK-only + owner disable.
            let mut raw = [0xAAu8; size_of::<CryptProtectPromptStruct>() + 4];
            let rec = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: owner,
                _sz_prompt: 0xDEAD_BEEFusize as LPCWSTR,
            };
            write_unaligned(
                raw.as_mut_ptr().add(1) as *mut CryptProtectPromptStruct,
                rec,
            );

            let (code, st) = run_with_hook(HookState::new(HookAction::ClickOk, owner), || {
                I_CryptUIProtectFailure(raw.as_ptr().add(1), 0x10)
            });
            assert_eq!(code, err::ERROR_SUCCESS);
            assert!(st.fired);
            assert_eq!(st.caption, NOTICE_CAPTION);
            assert_eq!(st.body, NOTICE_TEXT);
            assert_eq!(st.ok_label, NOTICE_OK_LABEL);
            assert!(!st.has_cancel_btn);
            assert_ne!(st.icon_handle, 0);
            assert!(st.owner_disabled);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(raw[0], 0xAA);

            // 2. Desktop owner normalizes cleanly and WM_CLOSE / Escape dismiss OK-only notice.
            let desktop_rec = CryptProtectPromptStruct {
                cb_size: size_of::<CryptProtectPromptStruct>() as u32,
                dw_prompt_flags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
                hwnd_app: window::GetDesktopWindow(),
                _sz_prompt: null(),
            };
            let (code_close, st_close) =
                run_with_hook(HookState::new(HookAction::SendClose, null_mut()), || {
                    I_CryptUIProtectFailure(&desktop_rec as *const _ as *const u8, 0)
                });
            assert_eq!(code_close, err::ERROR_SUCCESS);
            assert!(st_close.fired);

            let (code_esc, st_esc) =
                run_with_hook(HookState::new(HookAction::SendEscape, null_mut()), || {
                    I_CryptUIProtectFailure(&desktop_rec as *const _ as *const u8, 0)
                });
            assert_eq!(code_esc, err::ERROR_SUCCESS);
            assert!(st_esc.fired);

            // 3. WM_QUIT without dismissal must not default-accept -> ERROR_CANCELLED.
            let (code_quit, st_quit) =
                run_with_hook(HookState::new(HookAction::PostQuit, null_mut()), || {
                    I_CryptUIProtectFailure(&desktop_rec as *const _ as *const u8, 0)
                });
            assert_eq!(code_quit, ERROR_CANCELLED);
            assert!(st_quit.fired);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, null_mut(), wm::QUIT, wm::QUIT, message::PM_REMOVE),
                TRUE
            );

            // 4. Invalid commands are ignored without dismissing, then real OK succeeds;
            //    exceeding MAX_IGNORED_INTERACTIONS aborts boundedly with ERROR_CANCELLED.
            let (code_inv, st_inv) = run_with_hook(
                HookState::new(HookAction::SpamInvalidThenOk, null_mut()),
                || I_CryptUIProtectFailure(&desktop_rec as *const _ as *const u8, 0),
            );
            assert_eq!(code_inv, err::ERROR_SUCCESS);
            assert!(st_inv.fired && st_inv.stayed_open_after_invalid);

            let (code_bound, st_bound) = run_with_hook(
                HookState::new(HookAction::SpamExceedsBound, null_mut()),
                || I_CryptUIProtectFailure(&desktop_rec as *const _ as *const u8, 0),
            );
            assert_eq!(code_bound, ERROR_CANCELLED);
            assert!(st_bound.fired);

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }
}
