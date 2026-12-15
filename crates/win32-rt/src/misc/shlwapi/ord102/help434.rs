//! Verified `shlwapi.dll` ordinal-only (`-noname`) help message-box exports:
//! - `#482` `SHMessageBoxHelpA`
//! - `#483` `SHMessageBoxHelpW`
//!
//! # Retail PE/PDB verification
//! Verified against retail Windows Server 2003 SP2 x64 `shlwapi.dll`
//! `6.0.3790.4603` matching `shlwapi.pdb` (`EA1B523D743A47C193C1EE9094F33D8B2`):
//! - `#482` `SHMessageBoxHelpA` (`0x6ba60`):
//!   `int WINAPI SHMessageBoxHelpA(HWND hwndOwner, LPCSTR pszText, LPCSTR pszCaption, UINT uType, HRESULT hr, const HRESULTHELPMAPPING *pMap, DWORD cMap)`.
//!   Converts `pszText` into `WCHAR[1024]` and `pszCaption` into `WCHAR[256]`
//!   (leaving each buffer empty `""` on NULL or conversion failure/overflow),
//!   then delegates to `SHMessageBoxHelpW`.
//! - `#483` `SHMessageBoxHelpW` (`0x6bc20`):
//!   `int WINAPI SHMessageBoxHelpW(HWND hwndOwner, LPCWSTR pszText, LPCWSTR pszCaption, UINT uType, HRESULT hr, const HRESULTHELPMAPPING *pMap, DWORD cMap)`.
//!   Scans caller `pMap[0..cMap]` with 24-byte Win64 stride
//!   `{ HRESULT hr; DWORD pad; LPCSTR pszFile; LPCSTR pszTopic; }` (ANSI
//!   pointers even for `W`) for the first matching `hr`, falling back to the
//!   built-in default entry `HRESULT_FROM_WIN32(ERROR_NO_NETWORK)`
//!   (`0x800704c6`) -> `"tshoot00.chm>windefault"` / `"w0networking.htm"`.
//!   Runs an empty `#0x131` modal wrapper dialog (`DialogBoxParamA` when
//!   `shlwapi.dll` supplies resource `#0x131`, else `DialogBoxIndirectParamA`
//!   with the matching empty `#0x131` template) whose `WM_INITDIALOG` displays
//!   the modal message box owned by the wrapper dialog and ends the wrapper
//!   with the chosen button ID. When `hr` matched, the helper at `0x6b800`
//!   appends `"\n\nFor more information, click Help."` and enables
//!   `MB_HELP`; otherwise strips `MB_HELP`. On `WM_HELP`, invokes guest
//!   `HtmlHelpA` (`hhctrl.ocx` ordinal `#14`, command `HH_DISPLAY_TOPIC = 0`)
//!   via `ord102::dispatch_html_help`.
//!
//! Strictly guest-local and genuinely modal: even when unmatched and headless
//! (including `MB_OK`), requires an actual interactive user or active guest
//! modal driver choice rather than auto-accepting or auto-cancelling.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{dispatch_html_help, GuestHtmlHelpLoader, HtmlHelpLoader, MAX_STR_SCAN};
use crate::kernel32::{guest, module, string};
use crate::teb;
use crate::types::{err, FALSE, HRESULT, HWND, LPCSTR, LPCWSTR, TRUE};
use crate::user32::{
    controls, cursor, dialog, input, message, misc as ui, register_typed_host_wndproc, window, wm,
    ws, LPARAM, LRESULT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const ANSI_TEXT_WCHAR_CAP: usize = 1024;
const ANSI_CAPTION_WCHAR_CAP: usize = 256;
const MAX_WIDE_SCAN: usize = 65536;
const MAX_HELP_MAP_ENTRIES: usize = 4096;
const HELP_MAP_STRIDE: usize = 24;

const HR_ERROR_NO_NETWORK: HRESULT = 0x8007_04c6_u32 as i32;
const DEFAULT_HELP_FILE: &[u8] = b"tshoot00.chm>windefault\0";
const DEFAULT_HELP_TOPIC: &[u8] = b"w0networking.htm\0";
const HELP_TEXT_SUFFIX: &str = "\n\nFor more information, click Help.";

const RT_DIALOG: usize = 5;
const IDD_MSGBOXHELP: usize = 0x131;
const HH_DISPLAY_TOPIC: u32 = 0;

const WM_HELP: u32 = 0x0053;
const MB_TYPEMASK: u32 = 0x0000_000f;
const MB_ICONMASK: u32 = 0x0000_00f0;
const MB_USERICON: u32 = 0x0000_0080;
const MB_TASKMODAL: u32 = 0x0000_2000;
const MB_HELP: u32 = 0x0000_4000;
const MB_DEFAULT_DESKTOP_ONLY: u32 = 0x0002_0000;
const MB_SERVICE_NOTIFICATION: u32 = 0x0020_0000;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDABORT: i32 = 3;
const IDRETRY: i32 = 4;
const IDIGNORE: i32 = 5;
const IDYES: i32 = 6;
const IDNO: i32 = 7;
const IDTRYAGAIN: i32 = 10;
const IDCONTINUE: i32 = 11;
const IDICON: i32 = 20;
const IDTEXT: i32 = 0xffff;

const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const SS_NOPREFIX: u32 = 0x0080;
const SS_RIGHT: u32 = 0x0002;
const WS_EX_TOPMOST: u32 = 0x0008;
const WS_EX_RTLREADING: u32 = 0x2000;
const MAX_DIALOG_STR_CCH: usize = 4095;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

/// Empty Win32 `DLGTEMPLATE` matching `shlwapi.dll` resource `#0x131`:
/// `WS_POPUP`, zero extended styles, zero controls, default `#32770` class,
/// empty title.
const EMPTY_WRAPPER_TEMPLATE: [u8; 24] = [
    // style = WS_POPUP (0x8000_0000)
    0x00, 0x00, 0x00, 0x80,
    // dwExtendedStyle = 0
    0x00, 0x00, 0x00, 0x00,
    // cdit = 0
    0x00, 0x00,
    // x = 0, y = 0, cx = 0, cy = 0
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    // menu = 0, class = 0 (default dialog), title = 0 (empty)
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

struct HelpTarget {
    file_a: Option<Vec<u8>>,
    topic_a: Option<Vec<u8>>,
}

struct HelpWrapperSession {
    token: usize,
    hwnd: Cell<usize>,
    text_w: Vec<u16>,
    caption_w: Option<Vec<u16>>,
    effective_type: u32,
    show_help: bool,
    help_file_a: Option<Vec<u8>>,
    help_topic_a: Option<Vec<u8>>,
    loader: Rc<dyn HtmlHelpLoader>,
    ran_msgbox: Cell<bool>,
    msgbox_result: Cell<i32>,
    msgbox_error: Cell<u32>,
}

struct UnmatchedDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    default_button: i32,
    icon: u32,
    is_mb_ok: bool,
    full_caption: Option<Vec<u16>>,
    full_text: Option<Vec<u16>>,
}

static NEXT_WRAPPER_TOKEN: AtomicUsize = AtomicUsize::new(1);
static NEXT_UNMATCHED_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_WRAPPERS: RefCell<Vec<Rc<HelpWrapperSession>>> = const {
        RefCell::new(Vec::new())
    };
    static ACTIVE_UNMATCHED_DIALOGS: RefCell<Vec<Rc<UnmatchedDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct WrapperSessionGuard(usize);

impl Drop for WrapperSessionGuard {
    fn drop(&mut self) {
        ACTIVE_WRAPPERS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

struct UnmatchedSessionGuard(usize);

impl Drop for UnmatchedSessionGuard {
    fn drop(&mut self) {
        ACTIVE_UNMATCHED_DIALOGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

struct DisabledTopLevels(Vec<usize>);

impl Drop for DisabledTopLevels {
    fn drop(&mut self) {
        let saved_err = teb::last_error();
        for &h in self.0.iter().rev() {
            if window::exists(h) {
                unsafe {
                    window::EnableWindow(h as HWND, TRUE);
                }
            }
        }
        teb::set_last_error(saved_err);
    }
}

fn is_interactive_gui() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn box_buttons(style: u32) -> &'static [(&'static str, i32)] {
    match style & MB_TYPEMASK {
        0 => &[("OK", IDOK)],
        1 => &[("OK", IDOK), ("Cancel", IDCANCEL)],
        2 => &[("Abort", IDABORT), ("Retry", IDRETRY), ("Ignore", IDIGNORE)],
        3 => &[("Yes", IDYES), ("No", IDNO), ("Cancel", IDCANCEL)],
        4 => &[("Yes", IDYES), ("No", IDNO)],
        5 => &[("Retry", IDRETRY), ("Cancel", IDCANCEL)],
        6 => &[
            ("Cancel", IDCANCEL),
            ("Try Again", IDTRYAGAIN),
            ("Continue", IDCONTINUE),
        ],
        _ => &[("OK", IDOK)],
    }
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_wide_units_z_capped(bytes: &mut Vec<u8>, units: &[u16], max_units: usize) {
    let mut written = 0usize;
    for &unit in units {
        if unit == 0 {
            break;
        }
        if written >= max_units {
            break;
        }
        bytes.extend_from_slice(&unit.to_le_bytes());
        written += 1;
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

fn push_str_z(bytes: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        if unit != 0 {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

fn build_unmatched_template(
    text_units: &[u16],
    caption_units: &[u16],
    style: u32,
) -> (Vec<u8>, i32, u32) {
    let buttons = box_buttons(style);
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
    let mut line_len = 0usize;
    for &unit in text_units {
        if unit == b'\n' as u16 {
            columns = columns.max(line_len.min(72) as u16);
            rows += line_len.max(1).div_ceil(72);
            line_len = 0;
        } else {
            line_len += 1;
        }
    }
    if line_len > 0 || rows == 0 {
        columns = columns.max(line_len.min(72) as u16);
        rows += line_len.max(1).div_ceil(72);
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
    push_wide_units_z_capped(&mut bytes, caption_units, MAX_DIALOG_STR_CCH);

    let mut add_item_units = |kind: u16, id: i32, extra: u32, rect: [u16; 4], title: &[u16]| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xffff, kind]);
        // A leading 0xFFFF in DLGITEMTEMPLATE title is decoded as an ordinal resource ID;
        // defer exact text to WM_INITDIALOG SetWindowTextW when leading with 0xFFFF.
        if title.first() == Some(&0xffff) {
            push_words(&mut bytes, &[0]);
        } else {
            push_wide_units_z_capped(&mut bytes, title, MAX_DIALOG_STR_CCH);
        }
        push_words(&mut bytes, &[0]);
    };

    if icon != 0 {
        add_item_units(0x0082, IDICON, controls::SS_ICON, [8, 10, 20, 20], &[]);
    }
    let align = if style & 0x80000 != 0 { SS_RIGHT } else { 0 };
    add_item_units(
        0x0082,
        IDTEXT,
        SS_NOPREFIX | align,
        [inset, 10, width - inset - 8, height - 38],
        text_units,
    );

    let mut left = (width - buttons.len() as u16 * 64) / 2;
    for &(label, id) in buttons {
        let def_style = if id == default_button {
            controls::BS_DEFPUSHBUTTON
        } else {
            0
        };
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | ws::TABSTOP | def_style).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &[left + 2, height - 22, 60, 15]);
        push_words(&mut bytes, &[id as u16, 0xffff, 0x0080]);
        push_str_z(&mut bytes, label);
        push_words(&mut bytes, &[0]);
        left += 64;
    }

    (bytes, default_button, icon)
}

unsafe extern "win64" fn unmatched_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_UNMATCHED_DIALOGS.with(|stack| {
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
            if is_interactive_gui() {
                let def_btn = dialog::GetDlgItem(hwnd, session.default_button);
                if !window::get(def_btn as usize).is_some_and(|w| w.data().native_control) {
                    teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, 0);
                    return 1;
                }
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
                let image = cursor::LoadIconW(null_mut(), session.icon as usize as LPCWSTR);
                let target = dialog::GetDlgItem(hwnd, IDICON);
                if image != 0 && !target.is_null() {
                    message::send_message(target as usize, wm::STM_SETICON, image, 0);
                }
            }
            let button = dialog::GetDlgItem(hwnd, session.default_button);
            if !button.is_null() {
                input::SetFocus(button);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 {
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

/// Genuine modal dialog surface for unmatched `SHMessageBoxHelp` invocations
/// (where `MB_HELP` is stripped). Avoids `user32::misc::message_box`'s headless
/// `MB_OK -> IDOK` auto-acceptance and ensures both interactive GUI sessions
/// and guest-driven headless sessions go through a real modal dialog loop
/// owned by the `#0x131` wrapper dialog.
unsafe fn show_unmatched_modal_msgbox(owner: HWND, session: &HelpWrapperSession) -> i32 {
    if !is_interactive_gui() && !ui::has_modal_driver() {
        log::warn!(
            "SHMessageBoxHelp unmatched style {:#x}: non-interactive headless session -> 0 (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)",
            session.effective_type
        );
        teb::set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return 0;
    }

    let text_no_nul = &session.text_w[..session.text_w.len().saturating_sub(1)];
    let default_cap: Vec<u16> = "Error".encode_utf16().collect();
    let cap_no_nul: &[u16] = match session.caption_w {
        Some(ref v) => &v[..v.len().saturating_sub(1)],
        None => &default_cap,
    };

    let (template, default_button, icon) =
        build_unmatched_template(text_no_nul, cap_no_nul, session.effective_type);

    let full_text = (text_no_nul.len() > MAX_DIALOG_STR_CCH
        || text_no_nul.first() == Some(&0xffff))
        .then(|| session.text_w.clone());
    let full_caption = (cap_no_nul.len() > MAX_DIALOG_STR_CCH).then(|| {
        let mut v = cap_no_nul.to_vec();
        v.push(0);
        v
    });

    let token = NEXT_UNMATCHED_TOKEN.fetch_add(1, Ordering::Relaxed);
    let dlg_session = Rc::new(UnmatchedDialogSession {
        token,
        hwnd: Cell::new(0),
        default_button,
        icon,
        is_mb_ok: (session.effective_type & MB_TYPEMASK) == 0,
        full_caption,
        full_text,
    });
    ACTIVE_UNMATCHED_DIALOGS.with(|stack| stack.borrow_mut().push(dlg_session));
    let _guard = UnmatchedSessionGuard(token);

    let result = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        owner,
        register_typed_host_wndproc(unmatched_dialog_proc),
        token as LPARAM,
    );
    result.max(0) as i32
}

unsafe extern "win64" fn wrapper_dlg_proc(
    hdlg: HWND,
    msg: u32,
    _wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_WRAPPERS.with(|stack| {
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
                .find(|s| s.hwnd.get() == hdlg as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            session.hwnd.set(hdlg as usize);
            let ret = if session.show_help {
                let cap_ptr = session
                    .caption_w
                    .as_ref()
                    .map_or(null(), |v| v.as_ptr());
                ui::MessageBoxExW(
                    hdlg,
                    session.text_w.as_ptr(),
                    cap_ptr,
                    session.effective_type,
                    0,
                )
            } else {
                show_unmatched_modal_msgbox(hdlg, &session)
            };
            let err_after = if ret == 0 { teb::last_error() } else { 0 };
            session.ran_msgbox.set(true);
            session.msgbox_result.set(ret);
            session.msgbox_error.set(err_after);
            if window::exists(hdlg as usize) {
                dialog::EndDialog(hdlg, ret as isize);
            }
            0
        }
        WM_HELP => {
            if !session.show_help {
                return 0;
            }
            if !window::exists(hdlg as usize) {
                return 1;
            }
            let file_ptr = session
                .help_file_a
                .as_ref()
                .map_or(0, |v| v.as_ptr() as usize);
            let topic_ptr = session
                .help_topic_a
                .as_ref()
                .map_or(0, |v| v.as_ptr() as usize);
            let _ = dispatch_html_help(
                session.loader.as_ref(),
                hdlg,
                file_ptr,
                HH_DISPLAY_TOPIC,
                topic_ptr,
                false,
            );
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

unsafe fn run_wrapper_dialog(hwnd_owner: HWND, wrapper_proc: usize, token: LPARAM) -> isize {
    let prior = teb::last_error();
    let shlwapi_w = crate::strings::to_wide_z("shlwapi.dll");
    let hinst = module::GetModuleHandleW(shlwapi_w.as_ptr());
    let has_resource = !hinst.is_null()
        && !module::FindResourceA(hinst, IDD_MSGBOXHELP as LPCSTR, RT_DIALOG as LPCSTR).is_null();
    teb::set_last_error(prior);

    if has_resource {
        dialog::DialogBoxParamA(
            hinst,
            IDD_MSGBOXHELP as LPCSTR,
            hwnd_owner,
            wrapper_proc,
            token,
        )
    } else {
        dialog::DialogBoxIndirectParamA(
            hinst,
            EMPTY_WRAPPER_TEMPLATE.as_ptr(),
            hwnd_owner,
            wrapper_proc,
            token,
        )
    }
}

/// Converts an optional ANSI string into a bounded `WCHAR[CAP]` buffer,
/// matching WS03 SP2 x64 `SHMessageBoxHelpA` (`0x6ba60`): NULL or conversion
/// failure/overflow yields an empty wide string `[0]`, while inaccessible
/// non-null guest memory returns `Err(ERROR_NOACCESS)`.
unsafe fn convert_ansi_to_wide_buf<const CAP: usize>(ptr: LPCSTR) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Ok(vec![0u16]);
    }
    let bytes = match guest::ansi(ptr, CAP * 4) {
        Ok(b) => b,
        Err(err::ERROR_NOACCESS) => return Err(err::ERROR_NOACCESS),
        Err(_) => return Ok(vec![0u16]),
    };
    match string::mb_to_wide(0, 0, &bytes) {
        Ok(mut units) if units.len() < CAP => {
            units.push(0);
            Ok(units)
        }
        _ => Ok(vec![0u16]),
    }
}

/// Scans `p_map[0..c_map]` using checked unaligned 24-byte Win64 stride
/// `{ hr: i32, pad: u32, file: LPCSTR, topic: LPCSTR }` (ANSI pointers even
/// for `SHMessageBoxHelpW`), stopping at the first matching `hr` and copying
/// matched ANSI strings into owned buffers. Falls back to the built-in default
/// entry for `ERROR_NO_NETWORK` (`0x800704c6`).
unsafe fn lookup_help_mapping(
    hr: HRESULT,
    p_map: *const c_void,
    c_map: u32,
) -> Result<Option<HelpTarget>, u32> {
    if c_map > 0 {
        if p_map.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let base = p_map as usize;
        let scan_limit = (c_map as usize).min(MAX_HELP_MAP_ENTRIES);
        for i in 0..scan_limit {
            let offset = i
                .checked_mul(HELP_MAP_STRIDE)
                .ok_or(err::ERROR_INVALID_PARAMETER)?;
            let addr = base.checked_add(offset).ok_or(err::ERROR_NOACCESS)?;
            let raw = guest::read::<HELP_MAP_STRIDE>(addr as *const u8)?;
            let entry_hr = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if entry_hr == hr {
                let file_ptr = usize::from_le_bytes([
                    raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
                ]);
                let topic_ptr = usize::from_le_bytes([
                    raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
                ]);
                let file_a = if file_ptr == 0 {
                    None
                } else {
                    let mut bytes = guest::ansi(file_ptr as LPCSTR, MAX_STR_SCAN)?;
                    bytes.push(0);
                    Some(bytes)
                };
                let topic_a = if topic_ptr == 0 {
                    None
                } else {
                    let mut bytes = guest::ansi(topic_ptr as LPCSTR, MAX_STR_SCAN)?;
                    bytes.push(0);
                    Some(bytes)
                };
                return Ok(Some(HelpTarget { file_a, topic_a }));
            }
        }
        if (c_map as usize) > MAX_HELP_MAP_ENTRIES {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    }

    if hr == HR_ERROR_NO_NETWORK {
        return Ok(Some(HelpTarget {
            file_a: Some(DEFAULT_HELP_FILE.to_vec()),
            topic_a: Some(DEFAULT_HELP_TOPIC.to_vec()),
        }));
    }

    Ok(None)
}

unsafe fn message_box_help_w_with_loader(
    hwnd_owner: HWND,
    psz_text: LPCWSTR,
    psz_caption: LPCWSTR,
    u_type: u32,
    hr: HRESULT,
    p_map: *const c_void,
    c_map: u32,
    loader: Rc<dyn HtmlHelpLoader>,
) -> i32 {
    if u_type & MB_TYPEMASK > 6 || u_type & 0x3000 == 0x3000 {
        teb::set_last_error(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    if u_type & (MB_DEFAULT_DESKTOP_ONLY | MB_SERVICE_NOTIFICATION) != 0
        || u_type & MB_ICONMASK == MB_USERICON
    {
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if !hwnd_owner.is_null() {
        let Some(w) = window::get(hwnd_owner as usize) else {
            teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return 0;
        };
        if w.tid != teb::thread_id() {
            teb::set_last_error(ERROR_WINDOW_OF_OTHER_THREAD);
            return 0;
        }
    }
    if !ui::can_invoke_guest_hooks_on_this_thread() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    let mut text_w = if psz_text.is_null() {
        Vec::new()
    } else {
        match guest::wide(psz_text, MAX_WIDE_SCAN) {
            Ok(units) => units,
            Err(code) => {
                teb::set_last_error(code);
                return 0;
            }
        }
    };
    let caption_w = if psz_caption.is_null() {
        None
    } else {
        match guest::wide(psz_caption, MAX_WIDE_SCAN) {
            Ok(mut units) => {
                units.push(0);
                Some(units)
            }
            Err(code) => {
                teb::set_last_error(code);
                return 0;
            }
        }
    };

    let target = match lookup_help_mapping(hr, p_map, c_map) {
        Ok(target) => target,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };

    // WS03 x64 6b82f tests the resolved entry, then BTS at 6b85f or
    // BTR at 6b8c5 overrides the caller's bit in either direction.
    let show_help = target.is_some();
    let effective_type = if show_help {
        u_type | MB_HELP
    } else {
        u_type & !MB_HELP
    };
    if show_help {
        text_w.extend(HELP_TEXT_SUFFIX.encode_utf16());
    }
    text_w.push(0);

    if !is_interactive_gui() && !ui::has_modal_driver() {
        log::warn!(
            "SHMessageBoxHelp style {effective_type:#x} (show_help={show_help}): non-interactive headless session -> 0 (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)"
        );
        teb::set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return 0;
    }

    let mut restore_top = DisabledTopLevels(Vec::new());
    if hwnd_owner.is_null() && (effective_type & MB_TASKMODAL) != 0 {
        let tid = teb::thread_id();
        for h in window::top_level_windows() {
            let Some(w) = window::get(h) else { continue };
            if w.tid != tid || w.data().message_only {
                continue;
            }
            if window::IsWindowEnabled(h as HWND) != FALSE
                && window::EnableWindow(h as HWND, FALSE) == FALSE
            {
                restore_top.0.push(h);
            }
        }
    }

    let (help_file_a, help_topic_a) = match target {
        Some(t) => (t.file_a, t.topic_a),
        None => (None, None),
    };

    let token = NEXT_WRAPPER_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(HelpWrapperSession {
        token,
        hwnd: Cell::new(0),
        text_w,
        caption_w,
        effective_type,
        show_help,
        help_file_a,
        help_topic_a,
        loader,
        ran_msgbox: Cell::new(false),
        msgbox_result: Cell::new(0),
        msgbox_error: Cell::new(0),
    });

    ACTIVE_WRAPPERS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _guard = WrapperSessionGuard(token);

    let dlg_ret = run_wrapper_dialog(
        hwnd_owner,
        register_typed_host_wndproc(wrapper_dlg_proc),
        token as LPARAM,
    );

    if session.ran_msgbox.get() {
        let result = if dlg_ret > 0 {
            dlg_ret as i32
        } else {
            session.msgbox_result.get().max(0)
        };
        if result == 0 && session.msgbox_error.get() != 0 {
            teb::set_last_error(session.msgbox_error.get());
        }
        result
    } else {
        dlg_ret.max(0) as i32
    }
}

unsafe fn message_box_help_a_with_loader(
    hwnd_owner: HWND,
    psz_text: LPCSTR,
    psz_caption: LPCSTR,
    u_type: u32,
    hr: HRESULT,
    p_map: *const c_void,
    c_map: u32,
    loader: Rc<dyn HtmlHelpLoader>,
) -> i32 {
    let text_w = match convert_ansi_to_wide_buf::<ANSI_TEXT_WCHAR_CAP>(psz_text) {
        Ok(buf) => buf,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };
    let caption_w = match convert_ansi_to_wide_buf::<ANSI_CAPTION_WCHAR_CAP>(psz_caption) {
        Ok(buf) => buf,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };
    message_box_help_w_with_loader(
        hwnd_owner,
        text_w.as_ptr(),
        caption_w.as_ptr(),
        u_type,
        hr,
        p_map,
        c_map,
        loader,
    )
}

/// `SHLWAPI` ordinal `#482` (`SHMessageBoxHelpA`, ordinal-only).
///
/// Verified against Windows Server 2003 SP2 x64 `shlwapi.dll` `6.0.3790.4603`
/// (`0x6ba60`, PDB `EA1B523D743A47C193C1EE9094F33D8B2`).
pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHMessageBoxHelpA(
    hwnd_owner: HWND,
    psz_text: LPCSTR,
    psz_caption: LPCSTR,
    u_type: u32,
    hr: HRESULT,
    p_map: *const c_void,
    c_map: u32,
) -> i32 {
    message_box_help_a_with_loader(
        hwnd_owner,
        psz_text,
        psz_caption,
        u_type,
        hr,
        p_map,
        c_map,
        Rc::new(GuestHtmlHelpLoader),
    )
}

/// `SHLWAPI` ordinal `#483` (`SHMessageBoxHelpW`, ordinal-only).
///
/// Verified against Windows Server 2003 SP2 x64 `shlwapi.dll` `6.0.3790.4603`
/// (`0x6bc20`, PDB `EA1B523D743A47C193C1EE9094F33D8B2`).
pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHMessageBoxHelpW(
    hwnd_owner: HWND,
    psz_text: LPCWSTR,
    psz_caption: LPCWSTR,
    u_type: u32,
    hr: HRESULT,
    p_map: *const c_void,
    c_map: u32,
) -> i32 {
    message_box_help_w_with_loader(
        hwnd_owner,
        psz_text,
        psz_caption,
        u_type,
        hr,
        p_map,
        c_map,
        Rc::new(GuestHtmlHelpLoader),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::strings::to_wide_z;
    use crate::types::E_FAIL;
    use crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W;
    use std::sync::Mutex;

    const IDHELP: i32 = 9;
    const GW_OWNER: u32 = 4;
    const VK_F1: usize = 0x70;
    const ORD_HTML_HELP_A: u16 = 14;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedHtmlHelp {
        dll_path: String,
        ordinal: u16,
        hwnd: usize,
        file: Option<Vec<u8>>,
        command: u32,
        topic: Option<Vec<u8>>,
    }

    struct MockHelpLoader {
        calls: Mutex<Vec<RecordedHtmlHelp>>,
        on_invoke: RefCell<Vec<Box<dyn FnOnce(HWND)>>>,
    }

    impl MockHelpLoader {
        fn new() -> Rc<Self> {
            Rc::new(Self {
                calls: Mutex::new(Vec::new()),
                on_invoke: RefCell::new(Vec::new()),
            })
        }

        fn push_action(&self, action: impl FnOnce(HWND) + 'static) {
            self.on_invoke.borrow_mut().push(Box::new(action));
        }

        fn take_calls(&self) -> Vec<RecordedHtmlHelp> {
            std::mem::take(&mut *self.calls.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl HtmlHelpLoader for MockHelpLoader {
        unsafe fn invoke(
            &self,
            dll_path: &str,
            ordinal: u16,
            hwnd: HWND,
            file: usize,
            command: u32,
            data: usize,
        ) -> Option<HWND> {
            let file_bytes = if file != 0 {
                guest::ansi(file as LPCSTR, MAX_STR_SCAN).ok()
            } else {
                None
            };
            let topic_bytes = if data != 0 {
                guest::ansi(data as LPCSTR, MAX_STR_SCAN).ok()
            } else {
                None
            };
            self.calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(RecordedHtmlHelp {
                    dll_path: dll_path.to_owned(),
                    ordinal,
                    hwnd: hwnd as usize,
                    file: file_bytes,
                    command,
                    topic: topic_bytes,
                });
            let step = {
                let mut q = self.on_invoke.borrow_mut();
                if q.is_empty() {
                    None
                } else {
                    Some(q.remove(0))
                }
            };
            if let Some(action) = step {
                action(hwnd);
            }
            Some(0x2040usize as HWND)
        }
    }

    thread_local! {
        static DRIVER_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const {
            RefCell::new(Vec::new())
        };
        static UNHOOK_ON_INITDIALOG: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "win64" fn test_driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const ui::CWPSTRUCT).read_unaligned();
            if cwp.message == wm::INITDIALOG {
                let hhk = UNHOOK_ON_INITDIALOG.with(|c| c.replace(0));
                if hhk != 0 {
                    ui::UnhookWindowsHookEx(hhk);
                }
            }
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDTEXT).is_null() {
                    let step = DRIVER_STEPS.with(|q| {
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
        ui::CallNextHookEx(0, code, wp, lp)
    }

    unsafe fn with_driver_hook<R>(f: impl FnOnce(usize) -> R) -> R {
        let ptr = test_driver_hook as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        let hhk = ui::SetWindowsHookExW(ui::WH_CALLWNDPROC, ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        let out = f(hhk);
        let saved_error = teb::last_error();
        let _ = ui::UnhookWindowsHookEx(hhk);
        DRIVER_STEPS.with(|q| q.borrow_mut().clear());
        UNHOOK_ON_INITDIALOG.with(|c| c.set(0));
        teb::set_last_error(saved_error);
        out
    }

    fn build_unaligned_map(entries: &[(HRESULT, u32, usize, usize)]) -> Vec<u8> {
        // Offset by +1 byte to prove unaligned 24-byte stride reads.
        let mut buf = vec![0xA5u8; 1 + entries.len() * HELP_MAP_STRIDE + 1];
        for (i, &(hr, pad, file, topic)) in entries.iter().enumerate() {
            let off = 1 + i * HELP_MAP_STRIDE;
            buf[off..off + 4].copy_from_slice(&hr.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&pad.to_le_bytes());
            buf[off + 8..off + 16].copy_from_slice(&file.to_le_bytes());
            buf[off + 16..off + 24].copy_from_slice(&topic.to_le_bytes());
        }
        buf
    }

    unsafe fn read_dlg_item_text(hdlg: HWND, id: i32) -> String {
        let mut buf = vec![0u16; 2048];
        let n = dialog::GetDlgItemTextW(hdlg, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let mut buf = vec![0u16; 1024];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    #[test]
    fn abi_and_headless_rejections_without_autoaccept_or_autocancel() {
        let _u32_serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _: unsafe extern "win64" fn(
            HWND,
            LPCSTR,
            LPCSTR,
            u32,
            HRESULT,
            *const c_void,
            u32,
        ) -> i32 = SHMessageBoxHelpA;
        let _: unsafe extern "win64" fn(
            HWND,
            LPCWSTR,
            LPCWSTR,
            u32,
            HRESULT,
            *const c_void,
            u32,
        ) -> i32 = SHMessageBoxHelpW;

        unsafe {
            let text_w = to_wide_z("Failed to connect");
            let cap_w = to_wide_z("Network");

            // Headless without guest driver must reject ALL modal boxes (including
            // unmatched MB_OK) with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (no IDOK).
            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0, // MB_OK
                    HR_ERROR_NO_NETWORK,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0, // unmatched MB_OK must NOT auto-accept IDOK
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    4, // unmatched MB_YESNO
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    MB_HELP, // unmatched MB_OK | MB_HELP
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                SHMessageBoxHelpA(
                    null_mut(),
                    b"Ansi unmatched\0".as_ptr(),
                    b"Cap\0".as_ptr(),
                    0,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // Flag, owner, and checked-memory validation happen before headless check.
            assert_eq!(
                SHMessageBoxHelpW(null_mut(), text_w.as_ptr(), cap_w.as_ptr(), 7, E_FAIL, null(), 0),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    MB_DEFAULT_DESKTOP_ONLY,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    MB_USERICON,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                SHMessageBoxHelpW(
                    usize::MAX as HWND,
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    1usize as LPCWSTR,
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                SHMessageBoxHelpA(
                    null_mut(),
                    1usize as LPCSTR,
                    b"Cap\0".as_ptr(),
                    0,
                    E_FAIL,
                    null(),
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    null(),
                    1,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    1usize as *const c_void,
                    1,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // c_map == 0 must not dereference p_map.
            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    1usize as *const c_void,
                    0,
                ),
                0
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // Matched entry with invalid ANSI file/topic pointers fails with ERROR_NOACCESS.
            let bad_file_map = build_unaligned_map(&[(E_FAIL, 0xDEAD_BEEF, 1, 0)]);
            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    bad_file_map.as_ptr().add(1).cast(),
                    1,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let ok_file = b"ok.chm\0";
            let bad_topic_map =
                build_unaligned_map(&[(E_FAIL, 0x1234_5678, ok_file.as_ptr() as usize, 1)]);
            assert_eq!(
                SHMessageBoxHelpW(
                    null_mut(),
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    0,
                    E_FAIL,
                    bad_topic_map.as_ptr().add(1).cast(),
                    1,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn modal_matched_unaligned_map_default_network_override_and_explicit_mb_help() {
        let _u32_serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = window::create_virtual_dialog_hwnd(
                "SHMsgBoxHelpOwner",
                "Owner",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;

            // 1. Unaligned 24-byte map with duplicate HR entries (first wins),
            //    non-zero padding, ANSI strings even for W, wrapper owns MessageBox,
            //    IDHELP + F1 both dispatch HtmlHelpA #14 cmd 0, returns IDNO.
            let file1 = b"first.chm\0";
            let topic1 = b"first.htm\0";
            let file2 = b"second.chm\0";
            let topic2 = b"second.htm\0";
            let map = build_unaligned_map(&[
                (0x8007_0005_u32 as i32, 0xAAAA_AAAA, file2.as_ptr() as usize, topic2.as_ptr() as usize),
                (E_FAIL, 0xDEAD_C0DE, file1.as_ptr() as usize, topic1.as_ptr() as usize),
                (E_FAIL, 0xBEEF_FACE, file2.as_ptr() as usize, topic2.as_ptr() as usize),
            ]);
            let loader = MockHelpLoader::new();
            let text_w = to_wide_z("Operation failed");
            let cap_w = to_wide_z("Custom Help");

            let seen_wrapper = Rc::new(Cell::new(0usize));
            let seen_text = Rc::new(RefCell::new(String::new()));
            let seen_cap = Rc::new(RefCell::new(String::new()));
            let owner_disabled = Rc::new(Cell::new(false));
            let w_ref = Rc::clone(&seen_wrapper);
            let t_ref = Rc::clone(&seen_text);
            let c_ref = Rc::clone(&seen_cap);
            let d_ref = Rc::clone(&owner_disabled);

            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hmsgbox| {
                    let wrapper = window::GetWindow(hmsgbox, GW_OWNER);
                    assert!(!wrapper.is_null());
                    assert_ne!(wrapper, owner);
                    assert_eq!(window::GetWindow(wrapper, GW_OWNER), owner);
                    w_ref.set(wrapper as usize);
                    d_ref.set(window::IsWindowEnabled(owner) == FALSE);
                    *t_ref.borrow_mut() = read_dlg_item_text(hmsgbox, IDTEXT);
                    *c_ref.borrow_mut() = read_window_text(hmsgbox);

                    let help_btn = dialog::GetDlgItem(hmsgbox, IDHELP);
                    let no_btn = dialog::GetDlgItem(hmsgbox, IDNO);
                    assert!(!help_btn.is_null() && !no_btn.is_null());
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                    message::PostMessageW(hmsgbox, wm::KEYDOWN, VK_F1, 1);
                    message::PostMessageW(no_btn, wm::BM_CLICK, 0, 0);
                }));
            });

            let res = with_driver_hook(|_| {
                message_box_help_w_with_loader(
                    owner,
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    4, // MB_YESNO (no MB_HELP; added because HR matched)
                    E_FAIL,
                    map.as_ptr().add(1).cast(),
                    3,
                    loader.clone(),
                )
            });
            assert_eq!(res, IDNO);
            assert!(owner_disabled.get());
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(
                *seen_text.borrow(),
                "Operation failed\n\nFor more information, click Help."
            );
            assert_eq!(*seen_cap.borrow(), "Custom Help");
            let calls = loader.take_calls();
            assert_eq!(calls.len(), 2);
            for call in &calls {
                assert!(!call.dll_path.is_empty());
                assert_eq!(call.ordinal, ORD_HTML_HELP_A);
                assert_eq!(call.hwnd, seen_wrapper.get());
                assert_eq!(call.command, HH_DISPLAY_TOPIC);
                assert_eq!(call.file.as_deref(), Some(b"first.chm".as_slice()));
                assert_eq!(call.topic.as_deref(), Some(b"first.htm".as_slice()));
            }
            assert_eq!((map[0], *map.last().unwrap()), (0xA5, 0xA5));

            // 2. Default ERROR_NO_NETWORK (0x800704c6) fallback when pMap is NULL.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    let help_btn = dialog::GetDlgItem(hmsgbox, IDHELP);
                    let ok_btn = dialog::GetDlgItem(hmsgbox, IDOK);
                    assert!(!help_btn.is_null() && !ok_btn.is_null());
                    assert_eq!(
                        read_dlg_item_text(hmsgbox, IDTEXT),
                        "Offline\n\nFor more information, click Help."
                    );
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                    message::PostMessageW(ok_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let net_text = to_wide_z("Offline");
            let res_net = with_driver_hook(|_| {
                message_box_help_w_with_loader(
                    owner,
                    net_text.as_ptr(),
                    null(),
                    0, // MB_OK
                    HR_ERROR_NO_NETWORK,
                    null(),
                    0,
                    loader.clone(),
                )
            });
            assert_eq!(res_net, IDOK);
            let net_calls = loader.take_calls();
            assert_eq!(net_calls.len(), 1);
            assert_eq!(net_calls[0].ordinal, ORD_HTML_HELP_A);
            assert_eq!(net_calls[0].command, HH_DISPLAY_TOPIC);
            assert_eq!(
                net_calls[0].file.as_deref(),
                Some(b"tshoot00.chm>windefault".as_slice())
            );
            assert_eq!(
                net_calls[0].topic.as_deref(),
                Some(b"w0networking.htm".as_slice())
            );

            // 3. Caller map overrides ERROR_NO_NETWORK default.
            let ov_file = b"override.chm\0";
            let ov_map =
                build_unaligned_map(&[(HR_ERROR_NO_NETWORK, 0, ov_file.as_ptr() as usize, 0)]);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDHELP), wm::BM_CLICK, 0, 0);
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(
                with_driver_hook(|_| {
                    message_box_help_w_with_loader(
                        owner,
                        net_text.as_ptr(),
                        cap_w.as_ptr(),
                        0,
                        HR_ERROR_NO_NETWORK,
                        ov_map.as_ptr().add(1).cast(),
                        1,
                        loader.clone(),
                    )
                }),
                IDOK
            );
            let ov_calls = loader.take_calls();
            assert_eq!(ov_calls.len(), 1);
            assert_eq!(ov_calls[0].file.as_deref(), Some(b"override.chm".as_slice()));
            assert_eq!(ov_calls[0].topic, None);

            // 4. Explicit MB_HELP cannot select a missing mapping.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    assert_eq!(
                        read_dlg_item_text(hmsgbox, IDTEXT),
                        "Explicit help"
                    );
                    let help_btn = dialog::GetDlgItem(hmsgbox, IDHELP);
                    let cancel_btn = dialog::GetDlgItem(hmsgbox, IDCANCEL);
                    assert!(help_btn.is_null() && !cancel_btn.is_null());
                    message::PostMessageW(cancel_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let exp_text = to_wide_z("Explicit help");
            assert_eq!(
                with_driver_hook(|_| {
                    message_box_help_w_with_loader(
                        owner,
                        exp_text.as_ptr(),
                        cap_w.as_ptr(),
                        1 | MB_HELP, // MB_OKCANCEL | MB_HELP
                        E_FAIL,
                        null(),
                        0,
                        loader.clone(),
                    )
                }),
                IDCANCEL
            );
            assert!(loader.take_calls().is_empty());

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }

    #[test]
    fn modal_unmatched_strips_mb_help_and_requires_actual_guest_choice() {
        let _u32_serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = window::create_virtual_dialog_hwnd(
                "UnmatchedOwner",
                "Owner",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let text_w = to_wide_z("Plain error");
            let cap_w = to_wide_z("Plain cap");
            let loader = MockHelpLoader::new();

            // 1. Unmatched MB_YESNO via real modal dialog: no suffix, no IDHELP,
            //    WM_CLOSE ignored, returns guest-selected IDYES.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hmsgbox| {
                    let wrapper = window::GetWindow(hmsgbox, GW_OWNER);
                    assert!(!wrapper.is_null() && wrapper != owner);
                    assert_eq!(window::GetWindow(wrapper, GW_OWNER), owner);
                    assert_eq!(window::IsWindowEnabled(owner), FALSE);
                    assert_eq!(read_dlg_item_text(hmsgbox, IDTEXT), "Plain error");
                    assert_eq!(read_window_text(hmsgbox), "Plain cap");
                    assert!(dialog::GetDlgItem(hmsgbox, IDHELP).is_null());
                    // Direct WM_HELP to unmatched wrapper must not invoke HtmlHelpA.
                    message::SendMessageW(wrapper, WM_HELP, 0, 0);
                    // WM_CLOSE on MB_YESNO must be ignored.
                    message::PostMessageW(hmsgbox, wm::CLOSE, 0, 0);
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDYES), wm::BM_CLICK, 0, 0);
                }));
            });
            let res = with_driver_hook(|_| {
                message_box_help_w_with_loader(
                    owner,
                    text_w.as_ptr(),
                    cap_w.as_ptr(),
                    4, // MB_YESNO
                    E_FAIL,
                    null(),
                    0,
                    loader.clone(),
                )
            });
            assert_eq!(res, IDYES);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert!(loader.take_calls().is_empty());

            // 2. Unmatched MB_OK through public SHMessageBoxHelpW with NULL caption -> "Error".
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    assert_eq!(read_dlg_item_text(hmsgbox, IDTEXT), "Plain error");
                    assert_eq!(read_window_text(hmsgbox), "Error");
                    assert!(dialog::GetDlgItem(hmsgbox, IDHELP).is_null());
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(
                with_driver_hook(|_| {
                    SHMessageBoxHelpW(owner, text_w.as_ptr(), null(), 0, E_FAIL, null(), 0)
                }),
                IDOK
            );

            // 3. If the guest driver unhooks before the inner unmatched modal opens,
            //    show_unmatched_modal_msgbox still refuses headless auto-accept.
            let unhooked_res = with_driver_hook(|hhk| {
                UNHOOK_ON_INITDIALOG.with(|c| c.set(hhk));
                SHMessageBoxHelpW(owner, text_w.as_ptr(), cap_w.as_ptr(), 0, E_FAIL, null(), 0)
            });
            assert_eq!(unhooked_res, 0);
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }

    #[test]
    fn ansi_bounds_null_reentrant_help_and_owner_destroy() {
        let _u32_serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = window::create_virtual_dialog_hwnd(
                "AnsiReentrantOwner",
                "Owner",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let loader = MockHelpLoader::new();

            // 1. Exact ANSI WCHAR[1024]/[256] boundaries: 1023/255 succeed; 1024/256 become empty.
            let mut max_text = vec![b'T'; 1023];
            max_text.push(0);
            let mut max_cap = vec![b'C'; 255];
            max_cap.push(0);
            let expected_max_text = "T".repeat(1023);
            let expected_max_cap = "C".repeat(255);

            DRIVER_STEPS.with(|q| {
                let exp_t = expected_max_text.clone();
                let exp_c = expected_max_cap.clone();
                q.borrow_mut().push(Box::new(move |hmsgbox| {
                    assert_eq!(read_dlg_item_text(hmsgbox, IDTEXT), exp_t);
                    assert_eq!(read_window_text(hmsgbox), exp_c);
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(
                with_driver_hook(|_| {
                    SHMessageBoxHelpA(
                        owner,
                        max_text.as_ptr(),
                        max_cap.as_ptr(),
                        0,
                        E_FAIL,
                        null(),
                        0,
                    )
                }),
                IDOK
            );

            let mut over_text = vec![b'X'; 1024];
            over_text.push(0);
            let mut over_cap = vec![b'Y'; 256];
            over_cap.push(0);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    // Overflow yields empty text + suffix for matched HR, and empty caption.
                    assert_eq!(
                        read_dlg_item_text(hmsgbox, IDTEXT),
                        "\n\nFor more information, click Help."
                    );
                    assert_eq!(read_window_text(hmsgbox), "");
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(
                with_driver_hook(|_| {
                    message_box_help_a_with_loader(
                        owner,
                        over_text.as_ptr(),
                        over_cap.as_ptr(),
                        0,
                        HR_ERROR_NO_NETWORK,
                        null(),
                        0,
                        loader.clone(),
                    )
                }),
                IDOK
            );

            // NULL text and NULL caption in SHMessageBoxHelpA both become empty "".
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    assert_eq!(read_dlg_item_text(hmsgbox, IDTEXT), "");
                    assert_eq!(read_window_text(hmsgbox), "");
                    message::PostMessageW(dialog::GetDlgItem(hmsgbox, IDOK), wm::BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(
                with_driver_hook(|_| {
                    SHMessageBoxHelpA(owner, null(), null(), 0, E_FAIL, null(), 0)
                }),
                IDOK
            );

            // 2. Reentrant nested SHMessageBoxHelpW inside WM_HELP + caller buffer mutation.
            let mut outer_file = b"outer.chm\0".to_vec();
            let mut outer_topic = b"outer.htm\0".to_vec();
            let mut outer_map = build_unaligned_map(&[(
                E_FAIL,
                0,
                outer_file.as_ptr() as usize,
                outer_topic.as_ptr() as usize,
            )]);
            let outer_file_ptr = outer_file.as_mut_ptr();
            let outer_topic_ptr = outer_topic.as_mut_ptr();
            let outer_map_ptr = outer_map.as_mut_ptr();
            let outer_map_len = outer_map.len();

            let outer_msgbox_cell = Rc::new(Cell::new(0usize));
            let outer_msgbox_for_hook = Rc::clone(&outer_msgbox_cell);
            let outer_msgbox_for_cb = Rc::clone(&outer_msgbox_cell);
            let inner_res = Rc::new(Cell::new(0i32));
            let inner_res_ref = Rc::clone(&inner_res);
            let inner_loader = loader.clone();
            loader.push_action(move |_| {
                // Corrupt caller-owned buffers while outer modal is active to prove snapshot safety.
                {
                    std::ptr::write_bytes(outer_file_ptr, b'Z', 5);
                    std::ptr::write_bytes(outer_topic_ptr, b'Q', 5);
                    std::ptr::write_bytes(outer_map_ptr, 0xFF, outer_map_len);

                    let in_file = b"inner.chm\0";
                    let in_topic = b"inner.htm\0";
                    let in_map = build_unaligned_map(&[(
                        0x8007_0002_u32 as i32,
                        0,
                        in_file.as_ptr() as usize,
                        in_topic.as_ptr() as usize,
                    )]);
                    let in_text = to_wide_z("Inner");
                    let in_cap = to_wide_z("Nested");
                    let r = message_box_help_w_with_loader(
                        owner,
                        in_text.as_ptr(),
                        in_cap.as_ptr(),
                        4, // MB_YESNO
                        0x8007_0002_u32 as i32,
                        in_map.as_ptr().add(1).cast(),
                        1,
                        inner_loader,
                    );
                    inner_res_ref.set(r);

                    // After the nested modal completes, trigger a second Help click on the
                    // outer dialog (proving the outer snapshot survived buffer corruption)
                    // and then cancel the outer dialog.
                    let outer_hdlg = outer_msgbox_for_cb.get() as HWND;
                    assert!(!outer_hdlg.is_null());
                    message::PostMessageW(
                        dialog::GetDlgItem(outer_hdlg, IDHELP),
                        wm::BM_CLICK,
                        0,
                        0,
                    );
                    message::PostMessageW(
                        dialog::GetDlgItem(outer_hdlg, IDCANCEL),
                        wm::BM_CLICK,
                        0,
                        0,
                    );
                }
            });

            DRIVER_STEPS.with(|q| {
                // Outer dialog: post only the first Help click so the thread queue stays
                // empty while the nested modal runs.
                q.borrow_mut().push(Box::new(move |outer_msgbox| {
                    outer_msgbox_for_hook.set(outer_msgbox as usize);
                    let help_btn = dialog::GetDlgItem(outer_msgbox, IDHELP);
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                }));
                // Inner dialog: click Help once, then click Yes.
                q.borrow_mut().push(Box::new(|inner_msgbox| {
                    let help_btn = dialog::GetDlgItem(inner_msgbox, IDHELP);
                    let yes_btn = dialog::GetDlgItem(inner_msgbox, IDYES);
                    message::PostMessageW(help_btn, wm::BM_CLICK, 0, 0);
                    message::PostMessageW(yes_btn, wm::BM_CLICK, 0, 0);
                }));
            });

            let outer_text = to_wide_z("Outer");
            let outer_cap = to_wide_z("OuterCap");
            let outer_res = with_driver_hook(|_| {
                message_box_help_w_with_loader(
                    owner,
                    outer_text.as_ptr(),
                    outer_cap.as_ptr(),
                    1, // MB_OKCANCEL
                    E_FAIL,
                    outer_map.as_ptr().add(1).cast(),
                    1,
                    loader.clone(),
                )
            });
            drop((outer_file, outer_topic, outer_map));
            assert_eq!(outer_res, IDCANCEL);
            assert_eq!(inner_res.get(), IDYES);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);

            let calls = loader.take_calls();
            assert_eq!(calls.len(), 3);
            assert_eq!(calls[0].file.as_deref(), Some(b"outer.chm".as_slice()));
            assert_eq!(calls[0].topic.as_deref(), Some(b"outer.htm".as_slice()));
            assert_eq!(calls[1].file.as_deref(), Some(b"inner.chm".as_slice()));
            assert_eq!(calls[1].topic.as_deref(), Some(b"inner.htm".as_slice()));
            assert_eq!(calls[2].file.as_deref(), Some(b"outer.chm".as_slice()));
            assert_eq!(calls[2].topic.as_deref(), Some(b"outer.htm".as_slice()));

            // 3. Destroying owner inside HtmlHelpA unwinds cleanly returning 0.
            loader.push_action(move |_| {
                window::DestroyWindow(owner);
            });
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hmsgbox| {
                    message::SendMessageW(
                        dialog::GetDlgItem(hmsgbox, IDHELP),
                        wm::BM_CLICK,
                        0,
                        0,
                    );
                }));
            });
            let destroyed_res = with_driver_hook(|_| {
                message_box_help_w_with_loader(
                    owner,
                    outer_text.as_ptr(),
                    outer_cap.as_ptr(),
                    0,
                    HR_ERROR_NO_NETWORK,
                    null(),
                    0,
                    loader.clone(),
                )
            });
            assert_eq!(destroyed_res, 0);
            assert!(!window::exists(owner as usize));
            assert_eq!(loader.take_calls().len(), 1);
        }
    }
}
