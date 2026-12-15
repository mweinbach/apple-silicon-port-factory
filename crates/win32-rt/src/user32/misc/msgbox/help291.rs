//! Genuine guest modal `MB_HELP` dialog surface for `MessageBoxIndirectA/W` and
//! `MessageBoxExA/W`, backing `WM_HELP` / `lpfnMsgBoxCallback` delivery,
//! `IDHELP` button interaction, and `VK_F1` key integration without headless
//! auto-acceptance.
//!
//! # Retail PE/PDB verification
//! Verified via read-only disassembly and exact CodeView RSDS / PDB symbol
//! matching against retail Windows x64 `user32.dll`
//! (`RSDS 5DC7B0A51BF6597FC22DF9AE5F2D1C851`, `user32.pdb`):
//! - `MessageBoxIndirectW` (`0x8f800`) / `MessageBoxIndirectA` (`0x634f0`) ->
//!   `MessageBoxWorker` (`0x63704`) -> `SoftModalMessageBox` (`0x30ae0`):
//!   - Button count is `base_count + ((dwStyle >> 14) & 1)` (`MB_HELP` appends
//!     `IDHELP = 9`).
//!   - Default button index is `((dwStyle >> 8) & 0xF)` if `< button_count`,
//!     else `0` (allowing `MB_DEFBUTTON2`..`MB_DEFBUTTON4` to select `IDHELP`).
//! - `MB_DlgProc` (`0x56310`, cold tail `0xa89b0`):
//!   - `WM_INITDIALOG`: if `dwContextHelpId != 0`, calls
//!     `SetWindowContextHelpId(hwnd, (DWORD)dwContextHelpId)` (`0x5640b..0x565db`).
//!   - `WM_COMMAND` with `LOWORD(wParam) == IDHELP (9)` jumps directly to the
//!     `WM_HELP` handler (`0xa89fb -> 0x566c5`) and returns `TRUE` without
//!     ending the modal dialog.
//!   - `WM_HELP` (`0x53`, `0x566c5 -> 0xa8a10`): if `lpfnMsgBoxCallback != NULL`,
//!     calls `SendHelpMessage(NULL, HELPINFO_WINDOW, IDHELP, hwnd, GetWindowContextHelpId(hwnd), lpfnMsgBoxCallback)`;
//!     otherwise resolves `hwndOwner = GetWindow(hwnd, GW_OWNER)` and, if non-NULL,
//!     calls `SendHelpMessage(hwndOwner, HELPINFO_WINDOW, IDHELP, hwnd, GetWindowContextHelpId(hwnd), NULL)`.
//! - `SendHelpMessage` (`0x8f274`):
//!   - Populates 40-byte (`0x28`) `HELPINFO`:
//!     `cbSize = 0x28`, `iContextType = HELPINFO_WINDOW (1)`, `iCtrlId = IDHELP (9)`,
//!     `hItemHandle = hwnd`, `dwContextId = (DWORD_PTR)dwContextId`,
//!     `MousePos = sign-extended GetMessagePos()`.
//!   - Invokes `lpfnCallback(&hi)` when non-NULL, else
//!     `SendMessageW(hwndOwner, WM_HELP, 0, (LPARAM)&hi)`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const IDHELP: i32 = 9;
const IDICON: i32 = 20;
const IDTEXT: i32 = 0xffff;
const WM_HELP: u32 = 0x0053;
const VK_F1: usize = 0x70;
const HELPINFO_WINDOW: i32 = 1;
const GW_OWNER: u32 = 4;
const MAX_DIALOG_STR_CCH: usize = 4095;

const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const SS_NOPREFIX: u32 = 0x0080;
const SS_RIGHT: u32 = 0x0002;
const WS_EX_TOPMOST: u32 = 0x0008;
const WS_EX_RTLREADING: u32 = 0x2000;

/// Win64 `HELPINFO` (`0x28` = 40 bytes), matching retail `user32!SendHelpMessage`.
#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HelpInfo {
    cb_size: u32,
    i_context_type: i32,
    i_ctrl_id: i32,
    _pad: u32,
    h_item_handle: usize,
    dw_context_id: usize,
    mouse_pos: POINT,
}

const _: () = assert!(std::mem::size_of::<HelpInfo>() == 40);

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn has_active_guest_driver() -> bool {
    has_modal_driver()
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_wide_z_capped(bytes: &mut Vec<u8>, text: &str, max_units: usize) {
    let mut written = 0usize;
    for unit in text.encode_utf16() {
        if unit == 0 {
            continue;
        }
        if written >= max_units {
            break;
        }
        bytes.extend_from_slice(&unit.to_le_bytes());
        written += 1;
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

fn build_buttons(style: u32) -> Vec<(&'static str, i32)> {
    let mut buttons = box_buttons(style).to_vec();
    if style & MB_HELP != 0 {
        buttons.push(("Help", IDHELP));
    }
    buttons
}

fn build_template(text: &str, caption: &str, style: u32) -> (Vec<u8>, i32, u32, Vec<i32>) {
    let buttons = build_buttons(style);
    // Retail MessageBoxWorker (0x1800637c7..0x1800637d4): 4-bit MB_DEFMASK index,
    // clamping back to button 0 when >= button count (including IDHELP).
    let def_index = ((style >> 8) & 0xF) as usize;
    let default_button = buttons.get(def_index).unwrap_or(&buttons[0]).1;
    let icon = match style & MB_ICONMASK {
        0x10 => 32513, // IDI_ERROR
        0x20 => 32514, // IDI_QUESTION
        0x30 => 32515, // IDI_WARNING
        0x40 => 32516, // IDI_INFORMATION
        _ => 0u32,
    };

    let (mut columns, mut rows) = (0u16, 0usize);
    for line in text.lines() {
        let units = line.encode_utf16().count();
        columns = columns.max(units.min(72) as u16);
        rows += units.max(1).div_ceil(72);
    }
    let inset = if icon != 0 { 32u16 } else { 8u16 };
    let width = (columns * 4 + inset + 10)
        .max(64 * buttons.len() as u16 + 12)
        .max(140);
    let height = (rows.clamp(2, 24) as u16 * 10 + 42).max(68);

    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
    let mut ex_style = ws::EX_DLGMODALFRAME;
    if style & (0x40000 | 0x1000) != 0 {
        ex_style |= WS_EX_TOPMOST;
    }
    if style & 0x100000 != 0 {
        ex_style |= WS_EX_RTLREADING;
    }

    let cdit = buttons.len() as u16 + 1 + u16::from(icon != 0);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, width, height, 0, 0]);
    push_wide_z_capped(&mut bytes, caption, MAX_DIALOG_STR_CCH);

    let mut add_item = |kind: u16, id: i32, extra: u32, rect: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xffff, kind]);
        // A leading 0xFFFF in DLGITEMTEMPLATE title is decoded as an ordinal resource ID.
        if title.starts_with('\u{ffff}') {
            push_words(&mut bytes, &[0x200b]);
            push_wide_z_capped(&mut bytes, title, MAX_DIALOG_STR_CCH - 1);
        } else {
            push_wide_z_capped(&mut bytes, title, MAX_DIALOG_STR_CCH);
        }
        push_words(&mut bytes, &[0]);
    };

    if icon != 0 {
        add_item(0x0082, IDICON, controls::SS_ICON, [8, 10, 20, 20], "");
    }
    let align = if style & 0x80000 != 0 { SS_RIGHT } else { 0 };
    add_item(
        0x0082,
        IDTEXT,
        SS_NOPREFIX | align,
        [inset, 10, width - inset - 8, height - 38],
        text,
    );

    let mut left = (width - buttons.len() as u16 * 64) / 2;
    let mut button_ids = Vec::with_capacity(buttons.len());
    for &(label, id) in &buttons {
        let def_style = if id == default_button {
            controls::BS_DEFPUSHBUTTON
        } else {
            0
        };
        add_item(
            0x0080,
            id,
            ws::TABSTOP | def_style,
            [left + 2, height - 22, 60, 15],
            label,
        );
        button_ids.push(id);
        left += 64;
    }

    (bytes, default_button, icon, button_ids)
}

struct HelpDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    default_button: i32,
    icon: u32,
    is_mb_ok: bool,
    has_help_button: bool,
    context_help_id: usize,
    help_callback: usize,
    button_ids: Vec<i32>,
    full_caption: Option<Vec<u16>>,
    full_text: Option<Vec<u16>>,
}

static NEXT_HELP_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_HELP_DIALOGS: RefCell<Vec<Rc<HelpDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_HELP_DIALOGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

unsafe fn forward_child_f1(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    if msg == wm::KEYDOWN && wp == VK_F1 && ((lp as usize) & (1 << 30)) == 0 {
        if !window::exists(hwnd as usize) {
            return;
        }
        let parent = window::GetParent(hwnd);
        if !parent.is_null() && window::exists(parent as usize) {
            message::send_message(parent as usize, WM_HELP, 0, 0);
        }
    }
}

unsafe extern "win64" fn help_button_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let ret = controls::button_wndproc(hwnd, msg, wp, lp);
    forward_child_f1(hwnd, msg, wp, lp);
    ret
}

unsafe extern "win64" fn help_static_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let ret = controls::static_wndproc(hwnd, msg, wp, lp);
    forward_child_f1(hwnd, msg, wp, lp);
    ret
}

unsafe fn dispatch_help_callback(cb: usize, info: &mut HelpInfo) {
    if !can_invoke_guest_hooks_on_this_thread() {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    if crate::has_guest_dispatcher() {
        // Re-validate executable guest code immediately before invocation so
        // VirtualFree / VirtualProtect / FreeLibrary during the modal loop
        // never jumps into unmapped or non-executable memory.
        if !is_validated_guest_wndproc_target(cb) {
            log::warn!("MessageBox MB_HELP: rejected invalid/revoked callback {cb:#x}");
            set_error(e::INVALID_PARAMETER);
            return;
        }
        let _ = crate::call_guest8(cb, (info as *mut HelpInfo) as u64, 0, 0, 0, 0, 0, 0, 0);
        return;
    }
    #[cfg(test)]
    if let Some(f) = tests::resolve_test_callback(cb) {
        f(info as *mut HelpInfo);
        return;
    }
    log::warn!("MessageBox MB_HELP: rejected unauthorized callback {cb:#x}");
    set_error(e::INVALID_PARAMETER);
}

unsafe fn send_help_message(hwnd: HWND, session: &HelpDialogSession) {
    let h = hwnd as usize;
    if !window::exists(h) {
        return;
    }
    let context_id = window::GetWindowContextHelpId(hwnd) as usize;
    let pos = message::GetMessagePos();
    let mouse_pos = POINT {
        x: (pos & 0xFFFF) as u16 as i16 as i32,
        y: ((pos >> 16) & 0xFFFF) as u16 as i16 as i32,
    };
    let mut info = HelpInfo {
        cb_size: std::mem::size_of::<HelpInfo>() as u32,
        i_context_type: HELPINFO_WINDOW,
        i_ctrl_id: IDHELP,
        _pad: 0,
        h_item_handle: h,
        dw_context_id: context_id,
        mouse_pos,
    };
    if session.help_callback != 0 {
        dispatch_help_callback(session.help_callback, &mut info);
    } else {
        let owner = window::GetWindow(hwnd, GW_OWNER);
        if !owner.is_null() && window::exists(owner as usize) {
            message::send_message(
                owner as usize,
                WM_HELP,
                0,
                (&mut info as *mut HelpInfo) as LPARAM,
            );
        }
    }
}

unsafe extern "win64" fn help_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_HELP_DIALOGS.with(|stack| {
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
                let def_btn = dialog::GetDlgItem(hwnd, session.default_button);
                if !window::get(def_btn as usize).is_some_and(|w| w.data().native_control) {
                    set_error(e::NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, 0);
                    return 1;
                }
            }
            if session.context_help_id != 0 {
                window::SetWindowContextHelpId(hwnd, session.context_help_id as u32);
            }
            if let Some(ref full) = session.full_caption {
                window::SetWindowTextW(hwnd, full.as_ptr());
            }
            if let Some(ref full) = session.full_text {
                let text_ctrl = dialog::GetDlgItem(hwnd, IDTEXT);
                if !text_ctrl.is_null() {
                    window::SetWindowTextW(text_ctrl, full.as_ptr());
                }
            }
            if session.icon != 0 {
                let image = cursor::LoadIconW(std::ptr::null_mut(), session.icon as usize as LPCWSTR);
                let target = dialog::GetDlgItem(hwnd, IDICON);
                if image != 0 && !target.is_null() {
                    message::send_message(target as usize, wm::STM_SETICON, image, 0);
                }
            }
            let btn_proc = register_typed_host_wndproc(help_button_subclass_proc) as isize;
            for &id in &session.button_ids {
                let btn = dialog::GetDlgItem(hwnd, id);
                if !btn.is_null() {
                    window::SetWindowLongPtrW(btn, window::GWLP_WNDPROC, btn_proc);
                }
            }
            let static_proc = register_typed_host_wndproc(help_static_subclass_proc) as isize;
            for id in [IDTEXT, IDICON] {
                let ctrl = dialog::GetDlgItem(hwnd, id);
                if !ctrl.is_null() {
                    window::SetWindowLongPtrW(ctrl, window::GWLP_WNDPROC, static_proc);
                }
            }
            let button = dialog::GetDlgItem(hwnd, session.default_button);
            if !button.is_null() {
                input::SetFocus(button);
                return 0;
            }
            1
        }
        WM_HELP => {
            send_help_message(hwnd, &session);
            1
        }
        wm::KEYDOWN if wp == VK_F1 && ((lp as usize) & (1 << 30)) == 0 => {
            message::send_message(hwnd as usize, WM_HELP, 0, 0);
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 {
                return 1;
            }
            if id == IDHELP && session.has_help_button {
                let target = dialog::GetDlgItem(hwnd, IDHELP);
                if !target.is_null() && (lp == 0 || lp as HWND == target) {
                    send_help_message(hwnd, &session);
                }
                return 1;
            }
            if !matches!(id, IDOK..=IDNO | IDTRYAGAIN | IDCONTINUE) {
                return 1;
            }
            let target = dialog::GetDlgItem(hwnd, id);
            if target.is_null() {
                if id == IDCANCEL && session.is_mb_ok && !dialog::GetDlgItem(hwnd, IDOK).is_null() {
                    dialog::EndDialog(hwnd, IDOK as isize);
                }
                return 1;
            }
            if lp != 0 && lp as HWND != target {
                return 1;
            }
            dialog::EndDialog(hwnd, id as isize);
            1
        }
        wm::CLOSE => {
            if !dialog::GetDlgItem(hwnd, IDCANCEL).is_null() {
                dialog::EndDialog(hwnd, IDCANCEL as isize);
            } else if session.is_mb_ok && !dialog::GetDlgItem(hwnd, IDOK).is_null() {
                dialog::EndDialog(hwnd, IDOK as isize);
            }
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

pub(super) unsafe fn show_modal_help(request: Request) -> i32 {
    if !interactive() && !has_active_guest_driver() {
        log::warn!(
            "MessageBox MB_HELP style {:#x}: non-interactive headless session -> 0 (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)",
            request.style
        );
        set_error(e::REQUIRES_INTERACTIVE_WINDOWSTATION);
        return 0;
    }

    let owner_usize = request.owner;
    if owner_usize != 0 {
        let Some(w) = window::get(owner_usize) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return 0;
        };
        if w.tid != crate::teb::thread_id() {
            set_error(e::WINDOW_OF_OTHER_THREAD);
            return 0;
        }
    }

    let owner = owner_usize as HWND;
    let context_help_id = request.context_help_id;
    let help_callback = request.help_callback;

    request.present(move |text, caption, style| {
        let text_str = text.as_deref().unwrap_or("");
        let caption_str = caption.as_deref().unwrap_or("Error");
        let (template, default_button, icon, button_ids) =
            build_template(text_str, caption_str, style);

        let full_text = (text_str.encode_utf16().count() > MAX_DIALOG_STR_CCH)
            .then(|| crate::strings::to_wide_z(text_str));
        let full_caption = (caption_str.encode_utf16().count() > MAX_DIALOG_STR_CCH)
            .then(|| crate::strings::to_wide_z(caption_str));

        let token = NEXT_HELP_TOKEN.fetch_add(1, Ordering::Relaxed);
        let session = Rc::new(HelpDialogSession {
            token,
            hwnd: Cell::new(0),
            default_button,
            icon,
            is_mb_ok: (style & MB_TYPEMASK) == 0,
            has_help_button: (style & MB_HELP) != 0,
            context_help_id,
            help_callback,
            button_ids,
            full_caption,
            full_text,
        });

        ACTIVE_HELP_DIALOGS.with(|stack| stack.borrow_mut().push(session));
        let _guard = SessionGuard(token);

        let result = dialog::run_modal_dialog(
            std::ptr::null_mut(),
            template.as_ptr(),
            Some(template.len()),
            owner,
            register_typed_host_wndproc(help_dialog_proc),
            token as LPARAM,
            false,
        );
        result.max(0) as i32
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::GetCurrentThreadId;
    use std::sync::Mutex;

    type TestHelpCallback = unsafe extern "win64" fn(*mut HelpInfo);

    static TEST_CALLBACKS: Mutex<Vec<TestHelpCallback>> = Mutex::new(Vec::new());

    fn register_test_callback(f: TestHelpCallback) -> usize {
        let mut reg = TEST_CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        if !reg.iter().any(|&p| p as usize == f as usize) {
            reg.push(f);
        }
        f as usize
    }

    pub(super) fn resolve_test_callback(addr: usize) -> Option<TestHelpCallback> {
        let reg = TEST_CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        reg.iter().copied().find(|&p| p as usize == addr)
    }

    unsafe fn make_unaligned_params(
        buf: &mut [u8; 82],
        owner: HWND,
        text: usize,
        caption: usize,
        style: u32,
        context_help_id: usize,
        callback: usize,
        language: u32,
    ) -> *const u8 {
        buf.fill(0xA5);
        let p = buf.as_mut_ptr().add(1);
        std::ptr::write_bytes(p, 0, MSGBOXPARAMS_SIZE);
        p.cast::<u32>().write_unaligned(MSGBOXPARAMS_SIZE as u32);
        p.add(8).cast::<usize>().write_unaligned(owner as usize);
        p.add(24).cast::<usize>().write_unaligned(text);
        p.add(32).cast::<usize>().write_unaligned(caption);
        p.add(40).cast::<u32>().write_unaligned(style);
        p.add(56).cast::<usize>().write_unaligned(context_help_id);
        p.add(64).cast::<usize>().write_unaligned(callback);
        p.add(72).cast::<u32>().write_unaligned(language);
        p
    }

    #[derive(Clone, Debug, Default)]
    struct RecordedHelp {
        cb_size: u32,
        context_type: i32,
        ctrl_id: i32,
        item: usize,
        context_id: usize,
    }

    thread_local! {
        static OWNER_HELPS: RefCell<Vec<RecordedHelp>> = const { RefCell::new(Vec::new()) };
        static CB_HELPS: RefCell<Vec<RecordedHelp>> = const { RefCell::new(Vec::new()) };
        static DESTROY_OWNER_ON_HELP: Cell<bool> = const { Cell::new(false) };
        static END_DIALOG_FROM_CB: Cell<Option<isize>> = const { Cell::new(None) };
        static NESTED_PARAMS_OWNER: Cell<usize> = const { Cell::new(0) };
        static NESTED_RESULT: Cell<i32> = const { Cell::new(0) };
        static HOOK_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn owner_help_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_HELP && lp != 0 {
            let hi = (lp as *const HelpInfo).read_unaligned();
            OWNER_HELPS.with(|v| {
                v.borrow_mut().push(RecordedHelp {
                    cb_size: hi.cb_size,
                    context_type: hi.i_context_type,
                    ctrl_id: hi.i_ctrl_id,
                    item: hi.h_item_handle,
                    context_id: hi.dw_context_id,
                });
            });
            if DESTROY_OWNER_ON_HELP.with(|c| c.replace(false)) {
                window::DestroyWindow(hwnd);
            }
            return 1;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe extern "win64" fn sample_help_callback(lp_info: *mut HelpInfo) {
        let hi = lp_info.read_unaligned();
        CB_HELPS.with(|v| {
            v.borrow_mut().push(RecordedHelp {
                cb_size: hi.cb_size,
                context_type: hi.i_context_type,
                ctrl_id: hi.i_ctrl_id,
                item: hi.h_item_handle,
                context_id: hi.dw_context_id,
            });
        });
        if let Some(code) = END_DIALOG_FROM_CB.with(|c| c.replace(None)) {
            dialog::EndDialog(hi.h_item_handle as HWND, code);
            return;
        }
        let nested_owner = NESTED_PARAMS_OWNER.with(|c| c.replace(0));
        if nested_owner != 0 {
            let text = crate::strings::to_wide_z("Inner");
            let cap = crate::strings::to_wide_z("Nested");
            let mut raw = [0u8; 82];
            let p = make_unaligned_params(
                &mut raw,
                nested_owner as HWND,
                text.as_ptr() as usize,
                cap.as_ptr() as usize,
                0x303 | MB_HELP, // MB_YESNOCANCEL | MB_DEFBUTTON4 | MB_HELP
                0x9999,
                0,
                0x409,
            );
            let r = MessageBoxIndirectW(p);
            NESTED_RESULT.with(|c| c.set(r));
            // Dismiss outer dialog only after inner nested modal dialog finishes.
            message::PostMessageW(hi.h_item_handle as HWND, wm::CLOSE, 0, 0);
        }
    }

    unsafe extern "win64" fn driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const CWPSTRUCT).read_unaligned();
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDTEXT).is_null() {
                    let step = HOOK_STEPS.with(|q| {
                        let mut list = q.borrow_mut();
                        if list.is_empty() {
                            None
                        } else {
                            Some(list.remove(0))
                        }
                    });
                    if let Some(action) = step {
                        action(hdlg);
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    unsafe fn with_driver_hook<R>(f: impl FnOnce() -> R) -> R {
        let ptr = driver_hook as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        let hhk = SetWindowsHookExW(WH_CALLWNDPROC, ptr, std::ptr::null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        let out = f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        HOOK_STEPS.with(|q| q.borrow_mut().clear());
        out
    }

    #[test]
    fn headless_without_driver_refuses_mb_help_without_autoaccept() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let text = crate::strings::to_wide_z("Need help");
            let cap = crate::strings::to_wide_z("Cap");
            let mut raw = [0u8; 82];
            let p = make_unaligned_params(
                &mut raw,
                std::ptr::null_mut(),
                text.as_ptr() as usize,
                cap.as_ptr() as usize,
                MB_HELP, // MB_OK | MB_HELP
                0x1111,
                0,
                0x409,
            );
            assert_eq!(MessageBoxIndirectW(p), 0);
            assert_eq!(crate::teb::last_error(), e::REQUIRES_INTERACTIVE_WINDOWSTATION);

            let p_a = make_unaligned_params(
                &mut raw,
                std::ptr::null_mut(),
                c"Ansi".as_ptr() as usize,
                c"Title".as_ptr() as usize,
                1 | MB_HELP,
                0,
                0,
                0,
            );
            assert_eq!(MessageBoxIndirectA(p_a), 0);
            assert_eq!(crate::teb::last_error(), e::REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                MessageBoxExW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    cap.as_ptr(),
                    MB_HELP,
                    0x409
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::REQUIRES_INTERACTIVE_WINDOWSTATION);
        }
    }

    #[test]
    fn modal_mb_help_wm_help_to_owner_via_button_f1_and_child_routing() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        OWNER_HELPS.with(|v| v.borrow_mut().clear());
        DESTROY_OWNER_ON_HELP.with(|c| c.set(false));

        unsafe {
            let proc_handle = register_typed_host_wndproc(owner_help_wndproc);
            let owner = window::create_virtual_dialog_hwnd("HelpOwner", "Owner", 0, proc_handle) as HWND;
            let text = crate::strings::to_wide_z("Choose Yes or No");
            let cap = crate::strings::to_wide_z("Help Test");
            let mut raw = [0u8; 82];
            let p = make_unaligned_params(
                &mut raw,
                owner,
                text.as_ptr() as usize,
                cap.as_ptr() as usize,
                4 | 0x200 | MB_HELP, // MB_YESNO | MB_DEFBUTTON3 (selects IDHELP) | MB_HELP
                0x1337,
                0,
                0x409,
            );

            let captured_dlg = Rc::new(Cell::new(0usize));
            let captured_focus = Rc::new(Cell::new(0i32));
            let owner_disabled = Rc::new(Cell::new(false));
            let dlg_ref = captured_dlg.clone();
            let focus_ref = captured_focus.clone();
            let dis_ref = owner_disabled.clone();

            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    dlg_ref.set(hdlg as usize);
                    dis_ref.set(window::IsWindowEnabled(owner) == FALSE);
                    let focus = input::GetFocus();
                    focus_ref.set(dialog::GetDlgCtrlID(focus));

                    let help_btn = dialog::GetDlgItem(hdlg, IDHELP);
                    let yes_btn = dialog::GetDlgItem(hdlg, IDYES);
                    let no_btn = dialog::GetDlgItem(hdlg, IDNO);
                    assert!(!help_btn.is_null() && !yes_btn.is_null() && !no_btn.is_null());

                    // 1. Verify initial dwContextHelpId (0x1337) via child WM_HELP bubbling.
                    assert_eq!(window::GetWindowContextHelpId(hdlg), 0x1337);
                    message::SendMessageW(no_btn, WM_HELP, 0, 0);
                    // 2. Dynamically update context help ID to 0xCAFE_BABE.
                    assert_eq!(window::SetWindowContextHelpId(hdlg, 0xCAFE_BABE), TRUE);
                    // 3. Click Help button -> WM_HELP to owner, modal stays open.
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                    // 4. F1 on child button -> WM_HELP to owner, modal stays open.
                    message::PostMessageW(yes_btn, wm::KEYDOWN, VK_F1, 1);
                    // 5. F1 autorepeat (bit 30 set) -> ignored.
                    message::PostMessageW(yes_btn, wm::KEYDOWN, VK_F1, 0x4000_0001);
                    // 6. WM_CLOSE on MB_YESNO must be ignored.
                    message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                    // 7. Click IDNO -> closes modal returning IDNO.
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });

            let result = with_driver_hook(|| MessageBoxIndirectW(p));
            assert_eq!(result, IDNO);
            assert_eq!(captured_focus.get(), IDHELP);
            assert!(owner_disabled.get());
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!((raw[0], raw[81]), (0xA5, 0xA5));

            OWNER_HELPS.with(|v| {
                let helps = v.borrow();
                assert_eq!(helps.len(), 3);
                assert_eq!(helps[0].cb_size, 40);
                assert_eq!(helps[0].context_type, HELPINFO_WINDOW);
                assert_eq!(helps[0].ctrl_id, IDHELP);
                assert_eq!(helps[0].item, captured_dlg.get());
                assert_eq!(helps[0].context_id, 0x1337);
                assert_eq!(helps[1].context_id, 0xCAFE_BABE);
                assert_eq!(helps[2].context_id, 0xCAFE_BABE);
            });

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }

    #[test]
    fn modal_mb_help_callback_ansi_nested_and_lifetime_checks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        OWNER_HELPS.with(|v| v.borrow_mut().clear());
        CB_HELPS.with(|v| v.borrow_mut().clear());
        END_DIALOG_FROM_CB.with(|c| c.set(None));
        NESTED_PARAMS_OWNER.with(|c| c.set(0));
        NESTED_RESULT.with(|c| c.set(0));

        unsafe {
            let owner_proc = register_typed_host_wndproc(owner_help_wndproc);
            let owner = window::create_virtual_dialog_hwnd("CbOwner", "Owner", 0, owner_proc) as HWND;
            let cb_addr = register_test_callback(sample_help_callback);

            // 1. ANSI unaligned MessageBoxIndirectA with callback + nested modal dialog + MB_OK WM_CLOSE -> IDOK.
            let mut raw = [0u8; 82];
            let p = make_unaligned_params(
                &mut raw,
                owner,
                c"Outer ANSI".as_ptr() as usize,
                c"Outer Cap".as_ptr() as usize,
                MB_HELP, // MB_OK | MB_HELP
                0x4242,
                cb_addr,
                0x409,
            );
            NESTED_PARAMS_OWNER.with(|c| c.set(owner as usize));

            HOOK_STEPS.with(|q| {
                // Step 1 (outer): trigger Help button (callback opens inner, then posts WM_CLOSE -> IDOK).
                q.borrow_mut().push(Box::new(|outer_hdlg| {
                    let help_btn = dialog::GetDlgItem(outer_hdlg, IDHELP);
                    assert!(!help_btn.is_null());
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                }));
                // Step 2 (inner): verify MB_DEFBUTTON4 focuses IDHELP, press F1 on hdlg, click IDYES.
                q.borrow_mut().push(Box::new(|inner_hdlg| {
                    assert_eq!(dialog::GetDlgCtrlID(input::GetFocus()), IDHELP);
                    message::PostMessageW(inner_hdlg, wm::KEYDOWN, VK_F1, 0);
                    let yes_btn = dialog::GetDlgItem(inner_hdlg, IDYES);
                    message::PostMessageW(yes_btn, wm::BM_CLICK, 0, 0);
                }));
            });

            let outer_res = with_driver_hook(|| MessageBoxIndirectA(p));
            assert_eq!(outer_res, IDOK);
            assert_eq!(NESTED_RESULT.with(|c| c.get()), IDYES);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            CB_HELPS.with(|v| {
                let list = v.borrow();
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].context_id, 0x4242);
                assert_eq!(list[0].ctrl_id, IDHELP);
            });
            OWNER_HELPS.with(|v| {
                let list = v.borrow();
                // Outer used callback (did not send WM_HELP to owner); inner sent WM_HELP to owner.
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].context_id, 0x9999);
            });

            // 2. Callback calls EndDialog directly during MB_ABORTRETRYIGNORE | MB_HELP.
            END_DIALOG_FROM_CB.with(|c| c.set(Some(IDRETRY as isize)));
            let p2 = make_unaligned_params(
                &mut raw,
                owner,
                c"EndFromCb".as_ptr() as usize,
                c"Title".as_ptr() as usize,
                2 | MB_HELP,
                0x7777,
                cb_addr,
                0,
            );
            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    message::PostMessageW(hdlg, wm::KEYDOWN, VK_F1, 0);
                }));
            });
            assert_eq!(with_driver_hook(|| MessageBoxIndirectA(p2)), IDRETRY);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);

            // 3. Invalid/unregistered callback rejected cleanly without crashing or falling back to owner.
            OWNER_HELPS.with(|v| v.borrow_mut().clear());
            let p3 = make_unaligned_params(
                &mut raw,
                owner,
                c"BadCb".as_ptr() as usize,
                c"Title".as_ptr() as usize,
                MB_HELP,
                0x1111,
                0xDEAD_BEEF,
                0,
            );
            let bad_err = Rc::new(Cell::new(0u32));
            let bad_err_ref = bad_err.clone();
            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    set_error(0);
                    message::SendMessageW(hdlg, WM_HELP, 0, 0);
                    bad_err_ref.set(crate::teb::last_error());
                    message::PostMessageW(dialog::GetDlgItem(hdlg, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(with_driver_hook(|| MessageBoxIndirectA(p3)), IDOK);
            assert_eq!(bad_err.get(), e::INVALID_PARAMETER);
            OWNER_HELPS.with(|v| assert!(v.borrow().is_empty()));

            // Destroying the owner also destroys the modal dialog before
            // it can receive an IDOK command.
            DESTROY_OWNER_ON_HELP.with(|c| c.set(true));
            let p4 = make_unaligned_params(
                &mut raw,
                owner,
                c"DestroyOwner".as_ptr() as usize,
                c"Title".as_ptr() as usize,
                MB_HELP,
                0x5555,
                0,
                0,
            );
            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    message::SendMessageW(hdlg, WM_HELP, 0, 0);
                    message::SendMessageW(hdlg, WM_HELP, 0, 0);
                    assert!(!window::exists(hdlg as usize));
                }));
            });
            assert_eq!(with_driver_hook(|| MessageBoxIndirectA(p4)), 0);
            assert!(!window::exists(owner as usize));
            OWNER_HELPS.with(|v| assert_eq!(v.borrow().len(), 1));
        }
    }
}
