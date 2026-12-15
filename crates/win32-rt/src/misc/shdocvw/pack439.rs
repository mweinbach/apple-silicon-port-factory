//! Verified historical Windows Server 2003 SP2 x64 `shdocvw.dll` ordinal-only
//! (`-noname`) packager security-prompt export:
//! - `#229` `SafeOpenPromptForPackager`
//!
//! # Retail PE/PDB verification
//! Verified statically against Windows Server 2003 SP2 QFE x64 `shdocvw.dll`
//! `6.00.3790.5662` (KB3065822, SHA-256
//! `17ea7a0abaf1417babaeee46f72ab0cd174a4f4f44e0502e3730ae5def786ede`,
//! `shdocvw.pdb` RSDS `F9D86C68FE0C4F86A53FCE957B1E68F62`, SHA-256
//! `ac1b70a0c912d8395dbfc83c306df08ea4c54799a7a42aeb4a0041322c80ddd1`):
//!
//! - Export `#229` (ordinal-only `-noname` in both WS03 SP2 x64 `shdocvw.dll`
//!   and Wine 12 `dlls/shdocvw/shdocvw.spec`), RVA `0xb00c0`:
//!   `BOOL WINAPI SafeOpenPromptForPackager(HWND hwnd, LPCWSTR pszCommandLine)`.
//! - Extracts the leading executable token into `WCHAR[0x104]` via
//!   `FindExecutableName` (inlined at `0xb00d9..0xb015f`, standalone at
//!   `0xaeec0`: skips leading ASCII spaces `0x20`, then scans until an unquoted
//!   space or NUL while toggling quote state on `'"'`), resolves its extension
//!   via `PathFindExtensionW`, and classifies dangerous file types via
//!   `AssocIsDangerous`.
//! - Loads `xpsp2res.dll` via `LoadLibraryExA("xpsp2res.dll", NULL, 0)`,
//!   loads base title string `0x280e` (`96`-WCHAR buffer), and displays modal
//!   dialog resource `0x1140` (`4416`) with `SafeOpenDlgProc` (RVA `0xaef60`),
//!   returning `TRUE` iff the modal dialog ends with `IDOK` (`1`).
//! - `SafeOpenDlgProc` (`0xaef60`) and helpers (`SetDialogFileName` `0xad9f0`,
//!   `SetDialogPublisher` `0xadb20`, `SetDialogFileTypeAndSize` `0xade10`,
//!   `SetDialogFrom` `0xae0b0`, `InitUI` `0xae280`, `AllowDownloadCommand`
//!   `0xaee72`, `HideResourceAndResize` `0xad910`, `CleanupDialogParam`
//!   `0xaedd0`, `FitTextToWindowWithEllipsifiedString` `0x157660`,
//!   `SetBoldFontOnControl` `0x152940`, `SHMoveControls` `0x152a30`):
//!   - Applies `SHSetDefaultDialogFont` (`shlwapi!#220`) to `0x1143`, `0x1145`,
//!     `0x1146`, `0x1144` and cleans up via `SHRemoveDefaultDialogFont`
//!     (`shlwapi!#221`) on `WM_DESTROY`.
//!   - Checks `0x1149` ("Always ask") then disables/hides it (Packager sets
//!     `dwPromptFlags = 0 != 1`) and shifts `[0x114a, 0x114b, 0x114c]`.
//!   - Displays the caller command line in `0x1143` via
//!     `FitTextToWindowWithEllipsifiedString(GetDlgItem(0x1145), cmd, 0x58, NULL, FALSE)`
//!     (front-ellipsifying `"..." + tail`; empty string or `hr != S_OK` ends
//!     the dialog with `IDCANCEL`).
//!   - Hides Publisher (`0x2811`/`0x1144`) and From (`0x280f`/`0x1146`) since
//!     Packager supplies `pSigInfo = NULL` and `pszFrom = NULL`.
//!   - Populates Type (`0x1145`) via `AssocQueryStringW(0, ASSOCSTR_FRIENDLYDOCNAME, ext)`
//!     with `0x280a` fallback and end-ellipsis fitting (`0x5f` max, `TRUE`)
//!     against `GetDlgItem(0x1146)`.
//!   - Focuses `IDCANCEL` (`2`), disables/hides Save (`0x1148`), moves Run/Open
//!     (`0x1147`) to `0x1148`'s position, and classifies via
//!     `AssocGetPerceivedType`:
//!     - `PERCEIVED_TYPE_APPLICATION (8)`: header `0x27ef`, footer `0x27f5`,
//!       button `0x1147` updated to `0x27f1` (`"&Run"`), title formatted with
//!       `0x280c` (`"%s - Security Warning"`), warning icon `0x17db`, help
//!       topic `L"DLG_Dang.htm"`.
//!     - Dangerous non-application: header `0x27ed`, footer `0x27f6`, title
//!       formatted with `0x280c`, warning icon `0x17db`, help topic
//!       `L"DLG_Dang.htm"`.
//!     - Non-dangerous: header `0x27ed`, footer `0x27fb`, raw title `0x280e`,
//!       info icon `0x17dd`, help topic `L"DLG_non_dang.htm"`.
//!   - Enforces `DownloadActivationDelay` (`HKCU\Software\Microsoft\Internet
//!     Explorer\Download`, default `max(GetDoubleClickTime(), 300)`) tracked on
//!     `WM_NCACTIVATE` before accepting `0x1147` (`EndDialog(IDOK)`) or `0x1148`
//!     (`EndDialog(0x1106)`), while `IDCANCEL` (`2`) / `WM_CLOSE` always
//!     dismiss immediately with `IDCANCEL`.
//!   - Dispatches `WM_NOTIFY` `NM_CLICK`/`NM_RETURN` on `0x114c` to
//!     `SHHtmlHelpOnDemandW` (`shlwapi!#414`) with `L"iexplore.chm > iedefault"`
//!     and the selected topic.
//!
//! Strictly guest-local and genuinely modal: requires an interactive macOS GUI
//! window station or an active guest Win32 hook driver (never auto-accepts or
//! auto-cancels in headless sessions).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::advapi32::RegGetValueW;
use crate::kernel32::{guest, module, time};
use crate::misc::gdi32;
use crate::misc::shell32;
use crate::misc::shlwapi::{self, AssocGetPerceivedType, AssocIsDangerous, AssocQueryStringW};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, HMODULE, HRESULT, HWND, LPCWSTR, TRUE};
use crate::user32::{
    cursor, dialog, input, message, misc as ui, register_typed_host_wndproc, window, wm, ws,
    LPARAM, LRESULT, POINT, RECT, WPARAM,
};

const IDD_SAFEOPEN: u16 = 0x1140;
const RT_DIALOG: usize = 5;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_HEADER: i32 = 0x1141;
const IDC_FILE_ICON: i32 = 0x1142;
const IDC_NAME: i32 = 0x1143;
const IDC_PUBLISHER: i32 = 0x1144;
const IDC_TYPE: i32 = 0x1145;
const IDC_FROM: i32 = 0x1146;
const IDC_RUN: i32 = 0x1147;
const IDC_SAVE: i32 = 0x1148;
const IDC_ALWAYS_ASK: i32 = 0x1149;
const IDC_SEPARATOR: i32 = 0x114a;
const IDC_WARN_ICON: i32 = 0x114b;
const IDC_FOOTER: i32 = 0x114c;
const IDC_FROM_LABEL: i32 = 0x280f;
const IDC_TYPE_LABEL: i32 = 0x2810;
const IDC_PUBLISHER_LABEL: i32 = 0x2811;
const IDC_STATIC_LABEL: i32 = -1;

const IDC_SAVE_END_RESULT: isize = 0x1106;

const IDS_HEADER_OPEN: u32 = 0x27ed;
const IDS_HEADER_RUN: u32 = 0x27ef;
const IDS_BTN_RUN: u32 = 0x27f1;
const IDS_FOOTER_APP: u32 = 0x27f5;
const IDS_FOOTER_DANGEROUS: u32 = 0x27f6;
const IDS_FOOTER_NONDANGEROUS: u32 = 0x27fb;
const IDS_UNKNOWN_TYPE: u32 = 0x280a;
const IDS_TITLE_SECURITY_FMT: u32 = 0x280c;
const IDS_TITLE_OPEN_FILE: u32 = 0x280e;

const IDI_WARN_SHIELD: u16 = 0x17db;
const IDI_INFO_SHIELD: u16 = 0x17dd;

const ASSOCSTR_FRIENDLYDOCNAME: u32 = 3;
const PERCEIVED_TYPE_APPLICATION: i32 = 8;

const MIN_ACTIVATE_DELAY_MS: u32 = 300;
const NAME_ELLIPSIS_MAX_CCH: usize = 0x58; // 88
const TYPE_ELLIPSIS_MAX_CCH: usize = 0x5f; // 95
const TEXT_BUF_CCH: usize = 0x60; // 96 incl. NUL
const MAX_PATH_CCH: usize = 0x104; // 260 incl. NUL
const MAX_CMDLINE_SCAN: usize = 32768;

const DWLP_USER: i32 = 16;
const WM_NOTIFY: u32 = 0x004e;
const NM_CLICK: i32 = -2;
const NM_RETURN: i32 = -4;
const BST_CHECKED: u32 = 1;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;

const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const SS_ICON: u32 = 0x0003;
const SS_ETCHEDHORZ: u32 = 0x0010;
const SS_NOPREFIX: u32 = 0x0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const SHGFI_ICON: u32 = 0x0000_0100;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x0000_0010;
const SHFILEINFOW_SIZE: usize = 0x2b8;

const LOGFONTW_SIZE: usize = 92;
const LF_WEIGHT_OFFSET: usize = 16;
const FW_BOLD: i32 = 700; // 0x2bc

const HH_DISPLAY_TOPIC: u32 = 0;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const MOVE_AFTER_ALWAYS_ASK: &[i32] = &[IDC_SEPARATOR, IDC_WARN_ICON, IDC_FOOTER];
const MOVE_AFTER_PUBLISHER: &[i32] = &[
    IDC_TYPE_LABEL,
    IDC_TYPE,
    IDC_FROM_LABEL,
    IDC_FROM,
    IDC_SAVE,
    IDC_RUN,
    IDCANCEL,
    IDC_ALWAYS_ASK,
    IDC_SEPARATOR,
    IDC_WARN_ICON,
    IDC_FOOTER,
];
const MOVE_AFTER_FROM: &[i32] = &[
    IDC_SAVE,
    IDC_RUN,
    IDCANCEL,
    IDC_ALWAYS_ASK,
    IDC_SEPARATOR,
    IDC_WARN_ICON,
    IDC_FOOTER,
];

const TOPIC_DANGEROUS: &str = "DLG_Dang.htm";
const TOPIC_NON_DANGEROUS: &str = "DLG_non_dang.htm";
const HELP_FILE_DEFAULT: &str = "iexplore.chm > iedefault";

type FnSetDefaultDialogFont = unsafe extern "win64" fn(HWND, i32) -> HRESULT;
type FnRemoveDefaultDialogFont = unsafe extern "win64" fn(HWND) -> HANDLE;
type FnHtmlHelpOnDemandW = unsafe extern "win64" fn(HWND, LPCWSTR, u32, usize, u32, BOOL) -> HWND;

struct PackagerDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    cmd_units: Vec<u16>,
    exe_units: Vec<u16>,
    ext_units: Option<Vec<u16>>,
    base_title_units: Vec<u16>,
    is_dangerous: bool,
    hmod_xpsp2res: HMODULE,
    use_xpsp2res: bool,
    prompt_flags: Cell<u32>,
    activate_tick: Cell<u32>,
    activate_delay: Cell<u32>,
    help_topic: Cell<&'static str>,
    file_icon: Cell<usize>,
    bold_font: Cell<usize>,
}

static NEXT_PACKAGER_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_PACKAGER_DLGS: RefCell<Vec<Rc<PackagerDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_PACKAGER_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

struct ModuleGuard(HMODULE);

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && crate::try_loader().is_some() {
            let saved = teb::last_error();
            unsafe {
                module::FreeLibrary(self.0);
            }
            teb::set_last_error(saved);
        }
    }
}

fn is_interactive_gui() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

/// Retail `FindExecutableName` (`0xaeec0` and inlined in `SafeOpenPromptForPackager`
/// `0xb00d9..0xb015f`): skips leading ASCII spaces (`0x20`), then scans until an
/// unquoted ASCII space or NUL while toggling quote state on `'"'` (`0x22`).
/// Returned length includes any leading spaces and quotes.
fn find_executable_name_len(units: &[u16]) -> usize {
    let mut i = 0usize;
    while i < units.len() && units[i] == b' ' as u16 {
        i += 1;
    }
    let mut in_quotes = false;
    while i < units.len() {
        let ch = units[i];
        if ch == b' ' as u16 {
            if !in_quotes {
                break;
            }
        } else if ch == b'"' as u16 {
            in_quotes = !in_quotes;
        }
        i += 1;
    }
    i
}

fn units_to_wide_z(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len() + 1);
    for &u in units {
        if u == 0 {
            break;
        }
        out.push(u);
    }
    out.push(0);
    out
}

fn units_to_wide_z_capped(units: &[u16], max_without_nul: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len().min(max_without_nul) + 1);
    for &u in units {
        if u == 0 || out.len() >= max_without_nul {
            break;
        }
        out.push(u);
    }
    out.push(0);
    out
}

fn fallback_xpsp2res_string(id: u32) -> Option<&'static str> {
    match id {
        IDS_HEADER_OPEN => Some("Do you want to open this file?"),
        IDS_HEADER_RUN => Some("Do you want to run this file?"),
        IDS_BTN_RUN => Some("&Run"),
        IDS_FOOTER_APP => Some(
            "While files from the Internet can be useful, this file type can potentially harm \
             your computer. Only run software from publishers you trust. What's the risk?",
        ),
        IDS_FOOTER_DANGEROUS => Some(
            "While files from the Internet can be useful, this file type can potentially harm \
             your computer. If you do not trust the source, do not open this software. What's the risk?",
        ),
        IDS_FOOTER_NONDANGEROUS => Some(
            "While files from the Internet can be useful, this file type can potentially harm \
             your computer. If you do not trust the source, do not open this file. What's the risk?",
        ),
        IDS_UNKNOWN_TYPE => Some("Unknown File Type"),
        IDS_TITLE_SECURITY_FMT => Some("%s - Security Warning"),
        IDS_TITLE_OPEN_FILE => Some("Open File"),
        _ => None,
    }
}

unsafe fn load_xpsp2res_string(
    hmod: HMODULE,
    use_xpsp2res: bool,
    id: u32,
    cap_incl_nul: usize,
) -> Option<Vec<u16>> {
    if cap_incl_nul == 0 {
        return None;
    }
    if use_xpsp2res && !hmod.is_null() {
        let mut buf = vec![0u16; cap_incl_nul];
        let n = ui::LoadStringW(hmod, id, buf.as_mut_ptr(), cap_incl_nul as i32);
        if n <= 0 {
            return None;
        }
        let len = (n as usize).min(cap_incl_nul - 1);
        buf.truncate(len);
        return Some(buf);
    }
    let s = fallback_xpsp2res_string(id)?;
    let units: Vec<u16> = s.encode_utf16().take(cap_incl_nul - 1).collect();
    Some(units)
}

/// Formats a single `%s` substitution matching `StringCchPrintfW(dst, cap, fmt, arg)`
/// (`InitUI` `0xaea25`) without C varargs.
fn format_single_percent_s(fmt: &[u16], arg: &[u16], cap_incl_nul: usize) -> Vec<u16> {
    if cap_incl_nul <= 1 {
        return Vec::new();
    }
    let max_units = cap_incl_nul - 1;
    let mut out = Vec::with_capacity(max_units);
    let mut i = 0usize;
    let mut substituted = false;
    while i < fmt.len() && out.len() < max_units {
        if fmt[i] == b'%' as u16 && i + 1 < fmt.len() {
            let next = fmt[i + 1];
            if next == b'%' as u16 {
                out.push(b'%' as u16);
                i += 2;
                continue;
            }
            if next == b's' as u16 && !substituted {
                substituted = true;
                for &u in arg {
                    if u == 0 || out.len() >= max_units {
                        break;
                    }
                    out.push(u);
                }
                i += 2;
                continue;
            }
        }
        out.push(fmt[i]);
        i += 1;
    }
    out
}

unsafe fn lookup_shlwapi_extra(name: &str) -> Option<*const ()> {
    shlwapi::EXTRA_EXPORTS
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.ptr.0)
}

unsafe fn sh_set_default_dialog_font(hdlg: HWND, id: i32) {
    if let Some(raw) = lookup_shlwapi_extra("#220") {
        let f: FnSetDefaultDialogFont = std::mem::transmute(raw);
        let _ = f(hdlg, id);
    }
}

unsafe fn sh_remove_default_dialog_font(hdlg: HWND) {
    if let Some(raw) = lookup_shlwapi_extra("#221") {
        let f: FnRemoveDefaultDialogFont = std::mem::transmute(raw);
        let _ = f(hdlg);
    }
}

unsafe fn sh_html_help_on_demand_w(hdlg: HWND, topic: &str) {
    if let Some(raw) = lookup_shlwapi_extra("#414") {
        let f: FnHtmlHelpOnDemandW = std::mem::transmute(raw);
        let file_w = to_wide_z(HELP_FILE_DEFAULT);
        let topic_w = to_wide_z(topic);
        let _ = f(
            hdlg,
            file_w.as_ptr(),
            HH_DISPLAY_TOPIC,
            topic_w.as_ptr() as usize,
            2,
            TRUE,
        );
    }
}

unsafe fn read_activation_delay_ms() -> u32 {
    let default_delay = window::GetDoubleClickTime().max(MIN_ACTIVATE_DELAY_MS);
    let subkey = to_wide_z(r"Software\Microsoft\Internet Explorer\Download");
    let value = to_wide_z("DownloadActivationDelay");
    let mut reg_val = 0u32;
    let mut cb = std::mem::size_of::<u32>() as u32;
    let saved = teb::last_error();
    let status = RegGetValueW(
        HKEY_CURRENT_USER,
        subkey.as_ptr(),
        value.as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        std::ptr::addr_of_mut!(reg_val).cast(),
        &mut cb,
    );
    teb::set_last_error(saved);
    if status == err::ERROR_SUCCESS && cb == std::mem::size_of::<u32>() as u32 {
        reg_val
    } else {
        default_delay
    }
}

unsafe fn try_load_xpsp2res() -> HMODULE {
    if crate::try_loader().is_none() {
        return null_mut();
    }
    let saved = teb::last_error();
    let h = module::LoadLibraryExA(c"xpsp2res.dll".as_ptr().cast(), null_mut(), 0);
    teb::set_last_error(saved);
    h
}

/// Retail `SHMoveControls` (`0x152a30`): shifts each existing child control in
/// `ids` by `(dx, dy)` in dialog client coordinates.
unsafe fn sh_move_controls(hdlg: HWND, ids: &[i32], dx: i32, dy: i32) {
    for &id in ids {
        let ctrl = dialog::GetDlgItem(hdlg, id);
        if ctrl.is_null() {
            continue;
        }
        let mut rc = RECT::default();
        if window::GetWindowRect(ctrl, &mut rc) == FALSE {
            continue;
        }
        let mut pts = [
            POINT {
                x: rc.left,
                y: rc.top,
            },
            POINT {
                x: rc.right,
                y: rc.bottom,
            },
        ];
        window::MapWindowPoints(null_mut(), hdlg, pts.as_mut_ptr(), 2);
        window::SetWindowPos(
            ctrl,
            null_mut(),
            pts[0].x.saturating_add(dx),
            pts[0].y.saturating_add(dy),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        );
    }
}

/// Retail `HideResourceAndResize` (`0xad910`): disables and hides `hctrl`,
/// shifts `move_ids` upward by `hctrl`'s height, and shrinks the dialog height.
unsafe fn hide_resource_and_resize(hdlg: HWND, hctrl: HWND, move_ids: &[i32]) {
    if hctrl.is_null() {
        return;
    }
    window::EnableWindow(hctrl, FALSE);
    window::ShowWindow(hctrl, window::SW_HIDE);

    let mut rc = RECT::default();
    if window::GetWindowRect(hctrl, &mut rc) == FALSE {
        return;
    }
    let mut pts = [
        POINT {
            x: rc.left,
            y: rc.top,
        },
        POINT {
            x: rc.right,
            y: rc.bottom,
        },
    ];
    window::MapWindowPoints(null_mut(), hdlg, pts.as_mut_ptr(), 2);
    let dy = pts[0].y.saturating_sub(pts[1].y);

    sh_move_controls(hdlg, move_ids, 0, dy);

    let mut dlg_rc = RECT::default();
    if window::GetWindowRect(hdlg, &mut dlg_rc) != FALSE {
        let w = dlg_rc.right.saturating_sub(dlg_rc.left).max(1);
        let h = dlg_rc
            .bottom
            .saturating_sub(dlg_rc.top)
            .saturating_add(dy)
            .max(1);
        window::SetWindowPos(hdlg, null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER);
    }
}

/// Retail `FitTextToWindowWithEllipsifiedString` (`0x157660..0x157a4b`).
///
/// Returns:
/// - `Ok((true, fitted))` for `S_OK` (fitted within `hwnd`'s client width).
/// - `Ok((false, fallback))` for `S_FALSE` (could not fit even at 4 chars).
/// - `Err(())` for `E_INVALIDARG` (`hwnd.is_null()`).
unsafe fn fit_text_to_window_ellipsified(
    hwnd: HWND,
    text: &[u16],
    max_cch: usize,
    end_ellipsis: bool,
) -> Result<(bool, Vec<u16>), ()> {
    if hwnd.is_null() {
        return Err(());
    }
    const ELLIPSIS: [u16; 3] = [b'.' as u16, b'.' as u16, b'.' as u16];

    let orig_len = text.len();
    let mut start_idx = 0usize;
    let mut prefix_len = orig_len;
    let mut candidate = if max_cch != 0 && orig_len > max_cch {
        if end_ellipsis {
            prefix_len = max_cch;
            let mut v = Vec::with_capacity(max_cch + 3);
            v.extend_from_slice(&text[..max_cch]);
            v.extend_from_slice(&ELLIPSIS);
            v
        } else {
            start_idx = orig_len - max_cch;
            let mut v = Vec::with_capacity(max_cch + 3);
            v.extend_from_slice(&ELLIPSIS);
            v.extend_from_slice(&text[start_idx..]);
            v
        }
    } else {
        text.to_vec()
    };

    let max_start = orig_len.saturating_sub(4);

    loop {
        let mut fits = false;
        let hdc = window::GetDC(hwnd);
        if hdc != 0 {
            let ctrl_font = message::SendMessageW(hwnd, wm::GETFONT, 0, 0) as usize;
            let old_font = if ctrl_font != 0 {
                gdi32::SelectObject(hdc, ctrl_font)
            } else {
                0
            };
            let mut sz = gdi32::SIZE { cx: 0, cy: 0 };
            if gdi32::GetTextExtentPoint32W(hdc, candidate.as_ptr(), candidate.len() as i32, &mut sz)
                != FALSE
            {
                let mut rc = RECT::default();
                if window::GetClientRect(hwnd, &mut rc) != FALSE {
                    fits = sz.cx < rc.right;
                }
            }
            if old_font != 0 {
                gdi32::SelectObject(hdc, old_font);
            }
            window::ReleaseDC(hwnd, hdc);
        }

        if fits {
            return Ok((true, candidate));
        }

        if prefix_len <= 4 || start_idx > max_start {
            let take = if max_cch != 0 {
                orig_len.min(max_cch)
            } else {
                orig_len
            };
            return Ok((false, text[..take].to_vec()));
        }

        if end_ellipsis {
            prefix_len -= 1;
            candidate.clear();
            candidate.extend_from_slice(&text[..prefix_len]);
            candidate.extend_from_slice(&ELLIPSIS);
        } else {
            start_idx += 1;
            candidate.clear();
            candidate.extend_from_slice(&ELLIPSIS);
            candidate.extend_from_slice(&text[start_idx..]);
        }
    }
}

/// Retail `SetDialogFileName` (`0xad9f0`): fits `cmd_units` against `0x1145`'s
/// width with front-ellipsis (`0x58` max), requires `S_OK`, and writes `0x1143`.
unsafe fn set_dialog_file_name(hdlg: HWND, cmd_units: &[u16]) -> bool {
    if cmd_units.is_empty() || cmd_units[0] == 0 {
        return false;
    }
    let hwnd_ref = dialog::GetDlgItem(hdlg, IDC_TYPE);
    let Ok((true, fitted)) =
        fit_text_to_window_ellipsified(hwnd_ref, cmd_units, NAME_ELLIPSIS_MAX_CCH, false)
    else {
        return false;
    };
    let text_z = units_to_wide_z_capped(&fitted, TEXT_BUF_CCH - 1);
    dialog::SetDlgItemTextW(hdlg, IDC_NAME, text_z.as_ptr()) != FALSE
}

/// Retail `SetDialogPublisher` (`0xadb20`) for `pSigInfo == NULL`: hides
/// `0x2811` and `0x1144` and shifts `MOVE_AFTER_PUBLISHER` upward.
unsafe fn set_dialog_publisher_hidden(hdlg: HWND) {
    let lbl = dialog::GetDlgItem(hdlg, IDC_PUBLISHER_LABEL);
    if !lbl.is_null() {
        window::ShowWindow(lbl, window::SW_HIDE);
    }
    let val = dialog::GetDlgItem(hdlg, IDC_PUBLISHER);
    if !val.is_null() {
        hide_resource_and_resize(hdlg, val, MOVE_AFTER_PUBLISHER);
    }
}

/// Retail `SetDialogFileTypeAndSize` (`0xade10`) with `cbFileSize == 0`:
/// resolves friendly type via `AssocQueryStringW(0, ASSOCSTR_FRIENDLYDOCNAME)`,
/// falls back to `0x280a`, end-ellipsifies against `0x1146` (`0x5f` max), and
/// writes `0x1145`.
unsafe fn set_dialog_file_type(hdlg: HWND, session: &PackagerDialogSession) -> bool {
    let mut type_units: Option<Vec<u16>> = None;

    if let Some(ext) = session.ext_units.as_deref() {
        if !ext.is_empty() {
            let ext_z = units_to_wide_z(ext);
            let mut buf = [0u16; TEXT_BUF_CCH];
            let mut cch = TEXT_BUF_CCH as u32;
            let hr = AssocQueryStringW(
                0,
                ASSOCSTR_FRIENDLYDOCNAME,
                ext_z.as_ptr(),
                null(),
                buf.as_mut_ptr(),
                &mut cch,
            );
            if hr >= 0 {
                let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
                type_units = Some(buf[..len].to_vec());
            }
        }
    }

    let mut resolved = type_units.unwrap_or_else(|| {
        load_xpsp2res_string(
            session.hmod_xpsp2res,
            session.use_xpsp2res,
            IDS_UNKNOWN_TYPE,
            TEXT_BUF_CCH,
        )
        .unwrap_or_default()
    });

    let hwnd_ref = dialog::GetDlgItem(hdlg, IDC_FROM);
    if let Ok((_, fitted)) =
        fit_text_to_window_ellipsified(hwnd_ref, &resolved, TYPE_ELLIPSIS_MAX_CCH, true)
    {
        resolved = fitted;
    }

    let text_z = units_to_wide_z_capped(&resolved, TEXT_BUF_CCH - 1);
    dialog::SetDlgItemTextW(hdlg, IDC_TYPE, text_z.as_ptr()) != FALSE
}

/// Retail `SetDialogFrom` (`0xae0b0`) for `pszFrom == NULL`: hides `0x280f`
/// and `0x1146` and shifts `MOVE_AFTER_FROM` upward.
unsafe fn set_dialog_from_hidden(hdlg: HWND) {
    let lbl = dialog::GetDlgItem(hdlg, IDC_FROM_LABEL);
    if !lbl.is_null() {
        window::ShowWindow(lbl, window::SW_HIDE);
    }
    let val = dialog::GetDlgItem(hdlg, IDC_FROM);
    if !val.is_null() {
        hide_resource_and_resize(hdlg, val, MOVE_AFTER_FROM);
    }
}

/// Retail `SetBoldFontOnControl` (`0x152940`): clones the control or parent
/// font with `lfWeight = FW_BOLD (700)` and applies `WM_SETFONT`.
unsafe fn set_bold_font_on_control(ctrl: HWND) -> usize {
    if ctrl.is_null() {
        return 0;
    }
    let mut cur = ctrl;
    let mut hfont = 0usize;
    while !cur.is_null() {
        hfont = message::SendMessageW(cur, wm::GETFONT, 0, 0) as usize;
        if hfont != 0 {
            break;
        }
        cur = window::GetParent(cur);
    }
    if hfont == 0 {
        return 0;
    }
    let mut lf = [0u8; LOGFONTW_SIZE];
    if gdi32::GetObjectW(hfont, LOGFONTW_SIZE as i32, lf.as_mut_ptr()) == 0 {
        return 0;
    }
    lf[LF_WEIGHT_OFFSET..LF_WEIGHT_OFFSET + 4].copy_from_slice(&FW_BOLD.to_le_bytes());
    let bold = gdi32::CreateFontIndirectW(lf.as_ptr());
    if bold != 0 {
        message::SendMessageW(ctrl, wm::SETFONT, bold, 1);
    }
    bold
}

/// Retail `InitUI` (`0xae280`) specialized for Packager (`client == 2`,
/// `prompt == 2`, `fForceGenericIcon == 1`, `sigState == 1`, `dwFlags == 0`).
unsafe fn init_ui(hdlg: HWND, session: &PackagerDialogSession) -> bool {
    let cancel_btn = dialog::GetDlgItem(hdlg, IDCANCEL);
    if !cancel_btn.is_null() {
        input::SetFocus(cancel_btn);
    }

    // `prompt == 2` (`ATTACHMENT_PROMPT_EXEC`): disable & hide Save (`0x1148`)
    // and reposition Run/Open (`0x1147`) to `0x1148`'s origin (`0xae33e..0xae3d4`).
    let save_btn = dialog::GetDlgItem(hdlg, IDC_SAVE);
    if !save_btn.is_null() {
        window::EnableWindow(save_btn, FALSE);
        window::ShowWindow(save_btn, window::SW_HIDE);
        let mut rc = RECT::default();
        if window::GetWindowRect(save_btn, &mut rc) != FALSE {
            let mut pts = [
                POINT {
                    x: rc.left,
                    y: rc.top,
                },
                POINT {
                    x: rc.right,
                    y: rc.bottom,
                },
            ];
            window::MapWindowPoints(null_mut(), hdlg, pts.as_mut_ptr(), 2);
            let run_btn = dialog::GetDlgItem(hdlg, IDC_RUN);
            if !run_btn.is_null() {
                window::SetWindowPos(
                    run_btn,
                    null_mut(),
                    pts[0].x,
                    pts[0].y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER,
                );
            }
        }
    }

    // Load generic file icon (`SHGetFileInfoW(L"filename", FILE_ATTRIBUTE_NORMAL, ..., 0x110)`).
    let mut shfi = [0u8; SHFILEINFOW_SIZE];
    let generic_name = to_wide_z("filename");
    if shell32::SHGetFileInfoW(
        generic_name.as_ptr(),
        FILE_ATTRIBUTE_NORMAL,
        shfi.as_mut_ptr(),
        SHFILEINFOW_SIZE as u32,
        SHGFI_ICON | SHGFI_USEFILEATTRIBUTES,
    ) != 0
    {
        let hicon = usize::from_le_bytes([
            shfi[0], shfi[1], shfi[2], shfi[3], shfi[4], shfi[5], shfi[6], shfi[7],
        ]);
        if hicon != 0 {
            session.file_icon.set(hicon);
            let prev = dialog::SendDlgItemMessageW(hdlg, IDC_FILE_ICON, wm::STM_SETICON, hicon, 0)
                as usize;
            if prev != 0 {
                cursor::DestroyIcon(prev);
            }
        }
    }

    // Perceived type check on `PathFindExtensionW(szExe)` (`0xae66a..0xae6ad`).
    let mut is_application = false;
    if !session.exe_units.is_empty() {
        let exe_z = units_to_wide_z(&session.exe_units);
        let ext_ptr = shell32::PathFindExtensionW(exe_z.as_ptr());
        if !ext_ptr.is_null() && std::ptr::read_unaligned(ext_ptr) != 0 {
            let mut perceived = 0i32;
            let mut flags = 0u32;
            let hr = AssocGetPerceivedType(ext_ptr, &mut perceived, &mut flags, null_mut());
            if hr >= 0 && perceived == PERCEIVED_TYPE_APPLICATION {
                is_application = true;
            }
        }
    }

    let (header_id, footer_id, warn_icon_id, title_fmt_id, topic) = if is_application {
        // Retail `0xae82e..0xae889`: update `0x1147` text to `0x27f1` ("&Run").
        let Some(run_text) = load_xpsp2res_string(
            session.hmod_xpsp2res,
            session.use_xpsp2res,
            IDS_BTN_RUN,
            0x100,
        ) else {
            return false;
        };
        let run_z = units_to_wide_z(&run_text);
        if dialog::SetDlgItemTextW(hdlg, IDC_RUN, run_z.as_ptr()) == FALSE {
            return false;
        }
        (
            IDS_HEADER_RUN,
            IDS_FOOTER_APP,
            IDI_WARN_SHIELD,
            Some(IDS_TITLE_SECURITY_FMT),
            TOPIC_DANGEROUS,
        )
    } else if session.is_dangerous {
        (
            IDS_HEADER_OPEN,
            IDS_FOOTER_DANGEROUS,
            IDI_WARN_SHIELD,
            Some(IDS_TITLE_SECURITY_FMT),
            TOPIC_DANGEROUS,
        )
    } else {
        (
            IDS_HEADER_OPEN,
            IDS_FOOTER_NONDANGEROUS,
            IDI_INFO_SHIELD,
            None,
            TOPIC_NON_DANGEROUS,
        )
    };
    session.help_topic.set(topic);

    // Header text (`0x1141`, `0xae89e..0xae902`).
    let Some(header_units) =
        load_xpsp2res_string(session.hmod_xpsp2res, session.use_xpsp2res, header_id, 0x100)
    else {
        return false;
    };
    let header_z = units_to_wide_z(&header_units);
    if dialog::SetDlgItemTextW(hdlg, IDC_HEADER, header_z.as_ptr()) == FALSE {
        return false;
    }

    // Footer text (`0x114c`, `0xae90a..0xae9a7`).
    let Some(footer_units) =
        load_xpsp2res_string(session.hmod_xpsp2res, session.use_xpsp2res, footer_id, 0x100)
    else {
        return false;
    };
    let footer_z = units_to_wide_z(&footer_units);
    if dialog::SetDlgItemTextW(hdlg, IDC_FOOTER, footer_z.as_ptr()) == FALSE {
        return false;
    }

    // Dialog caption (`0xae9af..0aeb0c`).
    let caption_units = if let Some(fmt_id) = title_fmt_id {
        if let Some(fmt_units) =
            load_xpsp2res_string(session.hmod_xpsp2res, session.use_xpsp2res, fmt_id, 0x100)
        {
            format_single_percent_s(&fmt_units, &session.base_title_units, TEXT_BUF_CCH)
        } else {
            session.base_title_units.clone()
        }
    } else {
        session.base_title_units.clone()
    };
    let caption_z = units_to_wide_z(&caption_units);
    if window::SetWindowTextW(hdlg, caption_z.as_ptr()) == FALSE {
        return false;
    }

    // Warning / info footer icon (`0x114b`, `0xaeb14..0xaeb87`).
    if session.use_xpsp2res && !session.hmod_xpsp2res.is_null() {
        let hicon = cursor::LoadIconW(session.hmod_xpsp2res, warn_icon_id as usize as LPCWSTR);
        if hicon != 0 {
            let prev =
                dialog::SendDlgItemMessageW(hdlg, IDC_WARN_ICON, wm::STM_SETICON, hicon, 0)
                    as usize;
            if prev != 0 {
                cursor::DestroyIcon(prev);
            }
        }
    }

    // Bold font on header control (`0x1141`, `0xaec52..0xaec6d`).
    let header_ctrl = dialog::GetDlgItem(hdlg, IDC_HEADER);
    let bold = set_bold_font_on_control(header_ctrl);
    if bold != 0 {
        session.bold_font.set(bold);
    }

    true
}

/// Retail `AllowDownloadCommand` (`0xaee72`): enforces `DownloadActivationDelay`
/// after `WM_NCACTIVATE(TRUE)` to prevent premature clickjacking of Run/Save.
unsafe fn allow_download_command(session: &PackagerDialogSession) -> bool {
    let delay = session.activate_delay.get();
    if delay == 0 {
        return true;
    }
    let tick = session.activate_tick.get();
    if tick == 0 {
        return false;
    }
    time::GetTickCount().wrapping_sub(tick) > delay
}

/// Retail `SafeOpenDlgProc` (`0xaef60`) for `xpsp2res.dll` dialog `0x1140`.
unsafe extern "win64" fn safe_open_dlg_proc(
    hdlg: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_PACKAGER_DLGS.with(|stack| {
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
            window::SetWindowLongPtrW(hdlg, DWLP_USER, session.token as isize);

            for id in [IDC_NAME, IDC_TYPE, IDC_FROM, IDC_PUBLISHER] {
                sh_set_default_dialog_font(hdlg, id);
            }

            dialog::CheckDlgButton(hdlg, IDC_ALWAYS_ASK, BST_CHECKED);
            session.activate_delay.set(read_activation_delay_ms());

            // Packager sets `dwPromptFlags = 0 != 1`: hide "Always ask" checkbox.
            if session.prompt_flags.get() != 1 {
                let chk = dialog::GetDlgItem(hdlg, IDC_ALWAYS_ASK);
                if !chk.is_null() {
                    hide_resource_and_resize(hdlg, chk, MOVE_AFTER_ALWAYS_ASK);
                }
            }

            if !set_dialog_file_name(hdlg, &session.cmd_units) {
                dialog::EndDialog(hdlg, IDCANCEL as isize);
                return 0;
            }
            set_dialog_publisher_hidden(hdlg);
            if !set_dialog_file_type(hdlg, &session) {
                dialog::EndDialog(hdlg, IDCANCEL as isize);
                return 0;
            }
            set_dialog_from_hidden(hdlg);
            if !init_ui(hdlg, &session) {
                dialog::EndDialog(hdlg, IDCANCEL as isize);
                return 0;
            }

            // Return FALSE so Dialog Manager preserves focus on `IDCANCEL` (`0xaf31d`).
            0
        }
        wm::NCACTIVATE => {
            if wp != 0 {
                session.activate_tick.set(time::GetTickCount());
            } else {
                session.activate_tick.set(0);
            }
            0
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            match id {
                IDCANCEL => {
                    dialog::EndDialog(hdlg, IDCANCEL as isize);
                }
                IDC_RUN => {
                    if allow_download_command(&session) {
                        if dialog::IsDlgButtonChecked(hdlg, IDC_ALWAYS_ASK) == 0 {
                            session.prompt_flags.set(2);
                        }
                        dialog::EndDialog(hdlg, IDOK as isize);
                    }
                }
                IDC_SAVE => {
                    if allow_download_command(&session) {
                        if dialog::IsDlgButtonChecked(hdlg, IDC_ALWAYS_ASK) == 0 {
                            session.prompt_flags.set(2);
                        }
                        dialog::EndDialog(hdlg, IDC_SAVE_END_RESULT);
                    }
                }
                _ => {}
            }
            1
        }
        WM_NOTIFY => {
            if let Ok(nmhdr) = guest::read::<24>(lp as *const u8) {
                let id_from = u64::from_le_bytes([
                    nmhdr[8], nmhdr[9], nmhdr[10], nmhdr[11], nmhdr[12], nmhdr[13], nmhdr[14],
                    nmhdr[15],
                ]);
                let code = i32::from_le_bytes([nmhdr[16], nmhdr[17], nmhdr[18], nmhdr[19]]);
                if (code == NM_CLICK || code == NM_RETURN) && id_from == IDC_FOOTER as u64 {
                    sh_html_help_on_demand_w(hdlg, session.help_topic.get());
                }
            }
            1
        }
        wm::DESTROY => {
            sh_remove_default_dialog_font(hdlg);
            let font = session.bold_font.replace(0);
            if font != 0 {
                gdi32::DeleteObject(font);
            }
            let icon = session.file_icon.replace(0);
            if icon != 0 {
                cursor::DestroyIcon(icon);
            }
            0
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}

fn push_str_z(bytes: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        if unit != 0 {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

/// Builds an in-memory Win32 `DLGTEMPLATE` matching `xpsp2res.dll` dialog
/// `0x1140` (`4416`) with all 17 controls (`0x1141..=0x114c`, `0x280f..=0x2811`,
/// `IDCANCEL`, and the `"Name:"` static label).
///
/// Omits `WS_VISIBLE` so `DialogBoxIndirectParamW` finishes `WM_INITDIALOG`
/// before `ShowWindow` fires `WM_SHOWWINDOW` and `WM_NCACTIVATE`.
fn build_safe_open_dialog_template() -> Vec<u8> {
    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
    let ex_style = ws::EX_DLGMODALFRAME;
    let cdit = 17u16;

    let mut bytes = Vec::with_capacity(1024);
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, 294, 176, 0, 0]);
    push_str_z(&mut bytes, "Open File");

    let mut add_item = |class: u16, id: i32, extra: u32, rect: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xffff, class]);
        push_str_z(&mut bytes, title);
        push_words(&mut bytes, &[0]);
    };

    // Header icon & bold question
    add_item(CLASS_STATIC, IDC_FILE_ICON, SS_ICON, [7, 7, 20, 20], "");
    add_item(
        CLASS_STATIC,
        IDC_HEADER,
        SS_NOPREFIX,
        [36, 7, 248, 18],
        "Do you want to open this file?",
    );
    // Name row
    add_item(CLASS_STATIC, IDC_STATIC_LABEL, 0, [36, 30, 28, 10], "Name:");
    add_item(CLASS_STATIC, IDC_NAME, SS_NOPREFIX, [66, 30, 220, 10], "");
    // Publisher row (hidden for Packager)
    add_item(
        CLASS_STATIC,
        IDC_PUBLISHER_LABEL,
        0,
        [36, 44, 34, 10],
        "Publisher:",
    );
    add_item(
        CLASS_STATIC,
        IDC_PUBLISHER,
        SS_NOPREFIX,
        [72, 44, 214, 10],
        "",
    );
    // Type row
    add_item(CLASS_STATIC, IDC_TYPE_LABEL, 0, [36, 58, 28, 10], "Type:");
    add_item(CLASS_STATIC, IDC_TYPE, SS_NOPREFIX, [66, 58, 220, 10], "");
    // From row (hidden for Packager)
    add_item(CLASS_STATIC, IDC_FROM_LABEL, 0, [36, 72, 28, 10], "From:");
    add_item(CLASS_STATIC, IDC_FROM, SS_NOPREFIX, [66, 72, 220, 10], "");
    // Action buttons (Save hidden; Run/Open repositioned to Save's spot; Cancel focused)
    add_item(
        CLASS_BUTTON,
        IDC_RUN,
        ws::TABSTOP | BS_PUSHBUTTON,
        [128, 92, 50, 14],
        "&Open",
    );
    add_item(
        CLASS_BUTTON,
        IDC_SAVE,
        ws::TABSTOP | BS_PUSHBUTTON,
        [182, 92, 50, 14],
        "&Save",
    );
    add_item(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP | BS_DEFPUSHBUTTON,
        [236, 92, 50, 14],
        "Cancel",
    );
    // Always-ask checkbox (hidden for Packager)
    add_item(
        CLASS_BUTTON,
        IDC_ALWAYS_ASK,
        ws::TABSTOP | BS_AUTOCHECKBOX,
        [7, 112, 270, 10],
        "&Always ask before opening this file",
    );
    // Footer separator, shield icon, and risk notice
    add_item(
        CLASS_STATIC,
        IDC_SEPARATOR,
        SS_ETCHEDHORZ,
        [7, 128, 280, 1],
        "",
    );
    add_item(CLASS_STATIC, IDC_WARN_ICON, SS_ICON, [7, 136, 20, 20], "");
    add_item(CLASS_STATIC, IDC_FOOTER, SS_NOPREFIX, [36, 136, 248, 30], "");

    bytes
}

/// Historical WS03 SP2 x64 `shdocvw.dll` ordinal `#229`
/// (`SafeOpenPromptForPackager`, RVA `0xb00c0`, ordinal-only `-noname`).
///
/// `BOOL WINAPI SafeOpenPromptForPackager(HWND hwnd, LPCWSTR pszCommandLine)`
pub(super) unsafe extern "win64" fn safe_open_prompt_for_packager(
    hwnd: HWND,
    psz_command_line: LPCWSTR,
) -> BOOL {
    if !hwnd.is_null() {
        let Some(w) = window::get(hwnd as usize) else {
            teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        if w.tid != teb::thread_id() {
            teb::set_last_error(ERROR_WINDOW_OF_OTHER_THREAD);
            return FALSE;
        }
    }

    let cmd_units = match guest::wide(psz_command_line, MAX_CMDLINE_SCAN) {
        Ok(units) => units,
        Err(code) => {
            teb::set_last_error(code);
            return FALSE;
        }
    };

    // Retail `SetDialogFileName` (`0xada09..0xada22`) immediately returns FALSE
    // for an empty command line and ends the dialog with `IDCANCEL` before it
    // ever becomes visible.
    if cmd_units.is_empty() {
        return FALSE;
    }

    if !is_interactive_gui() && !ui::has_modal_driver() {
        log::warn!(
            "SafeOpenPromptForPackager: non-interactive headless session -> FALSE (ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)"
        );
        teb::set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return FALSE;
    }

    // Retail `0xb00d9..0xb01fe`: extract leading executable token (`WCHAR[0x104]`),
    // locate extension via `PathFindExtensionW`, and classify via `AssocIsDangerous`.
    let exe_len = find_executable_name_len(&cmd_units).min(MAX_PATH_CCH - 1);
    let exe_units = cmd_units[..exe_len].to_vec();

    let (ext_units, is_dangerous) = if exe_units.is_empty() {
        (None, false)
    } else {
        let exe_z = units_to_wide_z(&exe_units);
        let ext_ptr = shell32::PathFindExtensionW(exe_z.as_ptr());
        if ext_ptr.is_null() || std::ptr::read_unaligned(ext_ptr) == 0 {
            (Some(Vec::new()), false)
        } else {
            let offset = (ext_ptr as usize - exe_z.as_ptr() as usize) / 2;
            let ext_slice = &exe_units[offset.min(exe_units.len())..];
            let dangerous =
                AssocIsDangerous(ext_ptr) != FALSE || AssocIsDangerous(exe_z.as_ptr()) != FALSE;
            (Some(ext_slice.to_vec()), dangerous)
        }
    };

    // Load guest `xpsp2res.dll` when present (`0xb01fe..0xb021c`).
    let hmod_xpsp2res = try_load_xpsp2res();
    let _mod_guard = ModuleGuard(hmod_xpsp2res);
    let use_xpsp2res = !hmod_xpsp2res.is_null();

    if use_xpsp2res {
        let saved = teb::last_error();
        let has_dlg = !module::FindResourceW(
            hmod_xpsp2res,
            IDD_SAFEOPEN as usize as LPCWSTR,
            RT_DIALOG as usize as LPCWSTR,
        )
        .is_null();
        teb::set_last_error(saved);
        if !has_dlg {
            return FALSE;
        }
    }

    let base_title_units =
        load_xpsp2res_string(hmod_xpsp2res, use_xpsp2res, IDS_TITLE_OPEN_FILE, TEXT_BUF_CCH)
            .unwrap_or_default();

    let token = NEXT_PACKAGER_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(PackagerDialogSession {
        token,
        hwnd: Cell::new(0),
        cmd_units,
        exe_units,
        ext_units,
        base_title_units,
        is_dangerous,
        hmod_xpsp2res,
        use_xpsp2res,
        prompt_flags: Cell::new(0),
        activate_tick: Cell::new(0),
        activate_delay: Cell::new(MIN_ACTIVATE_DELAY_MS),
        help_topic: Cell::new(TOPIC_DANGEROUS),
        file_icon: Cell::new(0),
        bold_font: Cell::new(0),
    });

    ACTIVE_PACKAGER_DLGS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _session_guard = SessionGuard(token);

    let proc = register_typed_host_wndproc(safe_open_dlg_proc);
    let dlg_ret = if use_xpsp2res {
        dialog::DialogBoxParamW(
            hmod_xpsp2res,
            IDD_SAFEOPEN as usize as LPCWSTR,
            hwnd,
            proc,
            token as LPARAM,
        )
    } else {
        let template = build_safe_open_dialog_template();
        dialog::DialogBoxIndirectParamW(null_mut(), template.as_ptr(), hwnd, proc, token as LPARAM)
    };

    // Retail `0xb0343..0xb0352`: returns TRUE iff dialog returned IDOK (1).
    if dlg_ret == IDOK as isize {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::user32::{class, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;

    thread_local! {
        static DRIVER_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const {
            RefCell::new(Vec::new())
        };
    }

    unsafe extern "win64" fn test_driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const ui::CWPSTRUCT).read_unaligned();
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDC_NAME).is_null() {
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

    struct HookGuard(usize);
    impl Drop for HookGuard {
        fn drop(&mut self) {
            DRIVER_STEPS.with(|q| q.borrow_mut().clear());
            if self.0 != 0 {
                unsafe {
                    ui::UnhookWindowsHookEx(self.0);
                }
            }
        }
    }

    struct OwnerWindow {
        hwnd: HWND,
        class_name: Vec<u16>,
    }

    impl OwnerWindow {
        unsafe fn create(class_name: &str) -> Self {
            let cls = to_wide_z(class_name);
            let wc = class::WNDCLASSEX {
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            class::RegisterClassExW(&wc);
            let title = to_wide_z("Pack439Owner");
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                160,
                80,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            Self {
                hwnd,
                class_name: cls,
            }
        }
    }

    impl Drop for OwnerWindow {
        fn drop(&mut self) {
            unsafe {
                if !self.hwnd.is_null() && window::exists(self.hwnd as usize) {
                    window::DestroyWindow(self.hwnd);
                }
                class::UnregisterClassW(self.class_name.as_ptr(), null_mut());
            }
        }
    }

    struct DelayOverrideGuard {
        existed: bool,
        old_val: u32,
    }

    impl DelayOverrideGuard {
        unsafe fn set(delay_ms: u32) -> Self {
            let subkey = to_wide_z(r"Software\Microsoft\Internet Explorer\Download");
            let value = to_wide_z("DownloadActivationDelay");
            let mut old_val = 0u32;
            let mut cb = 4u32;
            let existed = RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                std::ptr::addr_of_mut!(old_val).cast(),
                &mut cb,
            ) == err::ERROR_SUCCESS
                && cb == 4;
            let mut hk: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hk,
                    value.as_ptr(),
                    0,
                    REG_DWORD,
                    std::ptr::addr_of!(delay_ms).cast(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
            RegCloseKey(hk);
            Self { existed, old_val }
        }
    }

    impl Drop for DelayOverrideGuard {
        fn drop(&mut self) {
            unsafe {
                let subkey = to_wide_z(r"Software\Microsoft\Internet Explorer\Download");
                let value = to_wide_z("DownloadActivationDelay");
                let mut hk: HANDLE = null_mut();
                let mut disp = 0u32;
                if RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ) == err::ERROR_SUCCESS
                {
                    if self.existed {
                        let _ = RegSetValueExW(
                            hk,
                            value.as_ptr(),
                            0,
                            REG_DWORD,
                            std::ptr::addr_of!(self.old_val).cast(),
                            4,
                        );
                    } else {
                        let _ = RegDeleteValueW(hk, value.as_ptr());
                    }
                    RegCloseKey(hk);
                }
            }
        }
    }

    struct HkcrKeyGuard(Vec<Vec<u16>>);
    impl HkcrKeyGuard {
        fn new() -> Self {
            Self(Vec::new())
        }
        unsafe fn set_sz(&mut self, subkey: &str, name: Option<&str>, val: &str) {
            let sub_w = to_wide_z(subkey);
            let mut hk: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CLASSES_ROOT,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            let val_w = to_wide_z(val);
            let name_w = name.map(to_wide_z);
            let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
            assert_eq!(
                RegSetValueExW(
                    hk,
                    name_ptr,
                    0,
                    REG_SZ,
                    val_w.as_ptr().cast(),
                    (val_w.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            RegCloseKey(hk);
            if !self.0.iter().any(|k| k == &sub_w) {
                self.0.push(sub_w);
            }
        }
    }

    impl Drop for HkcrKeyGuard {
        fn drop(&mut self) {
            for k in self.0.iter().rev() {
                unsafe {
                    RegDeleteTreeW(HKEY_CLASSES_ROOT, k.as_ptr());
                }
            }
        }
    }

    unsafe fn dlg_item_text(hdlg: HWND, id: i32) -> String {
        let mut buf = [0u16; 512];
        let n = dialog::GetDlgItemTextW(hdlg, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    unsafe fn window_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
    }

    #[test]
    fn find_executable_name_matches_ws03_tokenization() {
        let check = |s: &str, expected: &str| {
            let units: Vec<u16> = s.encode_utf16().collect();
            let n = find_executable_name_len(&units);
            assert_eq!(String::from_utf16_lossy(&units[..n]), expected);
        };
        check("", "");
        check("   ", "   ");
        check("  tool.exe /silent", "  tool.exe");
        check("\"C:\\Program Files\\app.exe\" /v", "\"C:\\Program Files\\app.exe\"");
        check("foo\"bar baz\"qux arg2", "foo\"bar baz\"qux");
    }

    #[test]
    fn validation_and_headless_refusal_no_autoaccept() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = OwnerWindow::create("Pack439ValCls");
            let demo = to_wide_z(r"C:\Tools\demo.txt");

            // Invalid owner HWND
            teb::set_last_error(0);
            assert_eq!(
                safe_open_prompt_for_packager(0xDEAD_BEEFusize as HWND, demo.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // NULL command line
            teb::set_last_error(0);
            assert_eq!(safe_open_prompt_for_packager(owner.hwnd, null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Empty command line -> FALSE without modal UI
            let empty = to_wide_z("");
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, empty.as_ptr()),
                FALSE
            );

            // Headless without hook driver -> must refuse with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            teb::set_last_error(0);
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, demo.as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        }
    }

    #[test]
    fn modal_interaction_nondangerous_dangerous_app_and_ellipsis() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = OwnerWindow::create("Pack439ModalCls");
            let _delay = DelayOverrideGuard::set(0);
            let mut reg = HkcrKeyGuard::new();
            reg.set_sz(".app439native", None, "Pack439NativeApp");
            reg.set_sz(".app439native", Some("PerceivedType"), "application");
            reg.set_sz("Pack439NativeApp", None, "Pack439 Native Application");

            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            // 1. Non-dangerous .txt -> user clicks IDC_RUN (0x1147) -> IDOK -> TRUE
            let owner_hwnd = owner.hwnd;
            let captured = Rc::new(RefCell::new((
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0i32,
                false,
            )));
            let cap1 = Rc::clone(&captured);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let focus = input::GetFocus();
                    let focus_id = if focus.is_null() {
                        0
                    } else {
                        dialog::GetDlgCtrlID(focus)
                    };
                    *cap1.borrow_mut() = (
                        window_text(hdlg),
                        dlg_item_text(hdlg, IDC_HEADER),
                        dlg_item_text(hdlg, IDC_NAME),
                        dlg_item_text(hdlg, IDC_RUN),
                        focus_id,
                        window::IsWindowEnabled(owner_hwnd) == FALSE,
                    );
                    // Hidden Packager rows/controls
                    assert_eq!(window::IsWindowVisible(dialog::GetDlgItem(hdlg, IDC_SAVE)), FALSE);
                    assert_eq!(window::IsWindowVisible(dialog::GetDlgItem(hdlg, IDC_ALWAYS_ASK)), FALSE);
                    assert_eq!(window::IsWindowVisible(dialog::GetDlgItem(hdlg, IDC_PUBLISHER)), FALSE);
                    assert_eq!(window::IsWindowVisible(dialog::GetDlgItem(hdlg, IDC_FROM)), FALSE);
                    let run_btn = dialog::GetDlgItem(hdlg, IDC_RUN);
                    message::PostMessageW(run_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let txt_cmd = to_wide_z(r"C:\Tools\readme.txt /view");
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, txt_cmd.as_ptr()),
                TRUE
            );
            assert_ne!(window::IsWindowEnabled(owner.hwnd), FALSE);
            let (title, header, name, btn_text, focus_id, owner_disabled) =
                captured.borrow().clone();
            assert_eq!(title, "Open File");
            assert_eq!(header, "Do you want to open this file?");
            assert_eq!(name, r"C:\Tools\readme.txt /view");
            assert_eq!(btn_text, "&Open");
            assert_eq!(focus_id, IDCANCEL);
            assert!(owner_disabled);

            // 2. Dangerous .exe -> Security Warning caption; IDCANCEL -> FALSE
            let cap2 = Rc::clone(&captured);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    *cap2.borrow_mut() = (
                        window_text(hdlg),
                        dlg_item_text(hdlg, IDC_HEADER),
                        dlg_item_text(hdlg, IDC_NAME),
                        dlg_item_text(hdlg, IDC_RUN),
                        0,
                        true,
                    );
                    let cancel_btn = dialog::GetDlgItem(hdlg, IDCANCEL);
                    message::PostMessageW(cancel_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let exe_cmd = to_wide_z(r"C:\Tools\installer.exe /q");
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, exe_cmd.as_ptr()),
                FALSE
            );
            assert_eq!(captured.borrow().0, "Open File - Security Warning");
            assert_eq!(captured.borrow().1, "Do you want to open this file?");

            // 3. Perceived application extension -> "&Run" button + "Do you want to run this file?"
            let cap3 = Rc::clone(&captured);
            let type_cap = Rc::new(RefCell::new(String::new()));
            let type_cap_inner = Rc::clone(&type_cap);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    *cap3.borrow_mut() = (
                        window_text(hdlg),
                        dlg_item_text(hdlg, IDC_HEADER),
                        dlg_item_text(hdlg, IDC_NAME),
                        dlg_item_text(hdlg, IDC_RUN),
                        0,
                        true,
                    );
                    *type_cap_inner.borrow_mut() = dlg_item_text(hdlg, IDC_TYPE);
                    let run_btn = dialog::GetDlgItem(hdlg, IDC_RUN);
                    message::PostMessageW(run_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let app_cmd = to_wide_z(r"  C:\Tools\run.app439native --go");
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, app_cmd.as_ptr()),
                TRUE
            );
            assert_eq!(captured.borrow().0, "Open File - Security Warning");
            assert_eq!(captured.borrow().1, "Do you want to run this file?");
            assert_eq!(captured.borrow().2, r"  C:\Tools\run.app439native --go");
            assert_eq!(captured.borrow().3, "&Run");
            assert_eq!(type_cap.borrow().as_str(), "Pack439 Native Application");

            // 4. Long command line (> 88 WCHARs) front-ellipsified with "..." prefix
            let cap4 = Rc::clone(&captured);
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    cap4.borrow_mut().2 = dlg_item_text(hdlg, IDC_NAME);
                    let run_btn = dialog::GetDlgItem(hdlg, IDC_RUN);
                    message::PostMessageW(run_btn, wm::BM_CLICK, 0, 0);
                }));
            });
            let long_str = format!(
                r"C:\{}\tail_marker_439.txt",
                "deep_folder_segment_".repeat(6)
            );
            assert!(long_str.len() > NAME_ELLIPSIS_MAX_CCH);
            let long_cmd = to_wide_z(&long_str);
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, long_cmd.as_ptr()),
                TRUE
            );
            let displayed = captured.borrow().2.clone();
            assert!(displayed.starts_with("..."), "displayed={displayed:?}");
            assert!(
                displayed.ends_with(r"\tail_marker_439.txt"),
                "displayed={displayed:?}"
            );
            assert!(displayed.len() < TEXT_BUF_CCH);
        }
    }

    #[test]
    fn activation_delay_blocks_unactivated_run_but_allows_cancel() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = OwnerWindow::create("Pack439DelayCls");
            let _delay = DelayOverrideGuard::set(60_000);

            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    // Deactivate and try clicking Run -> must be ignored while delay > 0.
                    message::SendMessageW(hdlg, wm::NCACTIVATE, 0, 0);
                    message::SendMessageW(hdlg, wm::COMMAND, IDC_RUN as WPARAM, 0);
                    message::PostMessageW(hdlg, wm::COMMAND, IDC_RUN as WPARAM, 0);
                    // Cancel always dismisses immediately regardless of delay/activation.
                    message::PostMessageW(hdlg, wm::COMMAND, IDCANCEL as WPARAM, 0);
                }));
            });
            let cmd = to_wide_z(r"C:\Tools\delayed.exe");
            assert_eq!(
                safe_open_prompt_for_packager(owner.hwnd, cmd.as_ptr()),
                FALSE
            );
        }
    }
}
