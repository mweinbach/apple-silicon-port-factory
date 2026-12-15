//! Verified Windows SDK guest-local `setupapi.dll!SetupDiAskForOEMDisk`
//! implementation replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `SetupDiAskForOEMDisk` (Wine 12 `setupapi.spec` line 286:
//!   `@ stub SetupDiAskForOEMDisk`, named-only `-`; Windows SDK `setupapi.h`:
//!   `WINSETUPAPI BOOL WINAPI SetupDiAskForOEMDisk(HDEVINFO DeviceInfoSet, PSP_DEVINFO_DATA DeviceInfoData)`).
//!
//! # Verified SDK behavioral contract
//! - Validates `DeviceInfoSet` (`ERROR_INVALID_HANDLE` on invalid/destroyed
//!   sets) and optional `DeviceInfoData` (`ERROR_INVALID_PARAMETER` on
//!   inaccessible buffers, wrong `cbSize != 32`, or foreign/deleted cookies)
//!   using checked unaligned guest reads.
//! - Uses `SP_DEVINSTALL_PARAMS` for the device element (`DeviceInfoData != NULL`)
//!   or global device information set (`DeviceInfoData == NULL`):
//!   - Anchors modal UI to `hwndParent` (validating window existence and thread
//!     ownership when non-NULL).
//!   - Pre-populates the path field from `DriverPath` when non-empty, or the
//!     first mounted local guest drive root otherwise.
//!   - Honors `DI_NOBROWSE` (`0x0000_0200`) by disabling the `Browse...` button
//!     and refusing browse invocation.
//!   - Honors `SetupGetNonInteractiveMode()` and `DI_QUIETINSTALL`
//!     (`0x0080_0000`) by refusing UI with
//!     `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Displays a genuine local Win32 modal `"Install From Disk"` dialog
//!   (`DialogBoxIndirectParamW`) with standard USER32 controls (`Static`,
//!   `Edit`, `Button`) and an optional nested `"Locate File"` guest-VFS browser
//!   dialog (`ListBox`, `ComboBox`, `Edit`, `Button`) listing local guest
//!   drives, subdirectories, and `*.inf` files.
//! - On acceptance (`IDOK`), validates the path against the guest VFS
//!   (`inf::store::mapped`, rejecting UNC paths, `%` expansions, symlinks,
//!   non-`.inf` files, directories containing no `.inf` files, and paths
//!   exceeding `MAX_PATH - 1` UTF-16 code units), revalidates `DeviceInfoSet`
//!   and `DeviceInfoData`, updates `SP_DEVINSTALL_PARAMS.DriverPath` and
//!   `DI_ENUMSINGLEINF` (set for an explicit `.inf` file, cleared for a
//!   directory), and returns `TRUE`.
//! - On cancellation (`IDCANCEL` / `WM_CLOSE`), leaves `SP_DEVINSTALL_PARAMS`
//!   untouched, sets `ERROR_CANCELLED` (`1223`), and returns `FALSE`.
//!
//! # Scope and invariants
//! - Strictly guest-local VFS only: never opens a host file picker, touches
//!   unmounted host paths, follows symlinks below a mount, or accesses network
//!   shares.
//! - Zero headless auto-acceptance: in non-interactive headless sessions
//!   without an active guest Win32 hook driver, fails honestly with `FALSE`
//!   and `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Never holds the `HDEVINFO` set mutex or any `RefCell` borrow across
//!   `DialogBoxIndirectParamW` or Win32 message dispatch; passes monotonic
//!   integer session tokens (never Rust pointers) in `lParam`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::misc::shlwapi::wine_complete::{guest_children, guest_drives, local_drive};
use crate::strings::to_wide_z;
use crate::teb::{last_error, thread_id};
use crate::types::{err, BOOL, FALSE, HANDLE, HWND};
use crate::user32::{
    self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

use super::devices::{finish, with_driver_scope};
use super::inf::store::{component, mapped};
use super::strings::SetupGetNonInteractiveMode;

const MAX_PATH_UNITS: usize = 260;
const MAX_EDIT_UNITS: usize = 4096;
const MAX_DIR_SCAN: usize = 4096;
const MAX_DIALOG_STR_CCH: usize = 4095;

const DI_NOBROWSE: u32 = 0x0000_0200;
const DI_ENUMSINGLEINF: u32 = 0x0001_0000;
const DI_QUIETINSTALL: u32 = 0x0080_0000;

const ERROR_CANCELLED: u32 = 1223;
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;
const LBS_NOTIFY: u32 = 0x0000_0001;
const CBS_DROPDOWNLIST: u32 = 0x0000_0003;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_EDIT: u16 = 0x0081;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;
const CLASS_COMBOBOX: u16 = 0x0085;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;

const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;
const CBN_SELCHANGE: u16 = 1;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;

// Main "Install From Disk" dialog control IDs.
const IDC_PROMPT_LABEL: i32 = 100;
const IDC_PATH_LABEL: i32 = 101;
const IDC_PATH_EDIT: i32 = 102;
const IDC_BROWSE: i32 = 103;
const IDC_STATUS: i32 = 104;

// Nested "Locate File" guest-VFS browser dialog control IDs.
const IDC_BROWSE_DIR: i32 = 200;
const IDC_BROWSE_DRIVE: i32 = 201;
const IDC_BROWSE_FOLDERS: i32 = 202;
const IDC_BROWSE_FILES: i32 = 203;
const IDC_BROWSE_EDIT: i32 = 204;
const IDC_BROWSE_UP: i32 = 205;
const IDC_BROWSE_STATUS: i32 = 206;

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn validate_owner(hwnd: HWND) -> Result<(), u32> {
    if hwnd.is_null() {
        return Ok(());
    }
    let Some(w) = window::get(hwnd as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Guest VFS path normalization and OEM .inf validation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum ValidatedOem {
    Directory(String),
    SingleInf(String),
}

impl ValidatedOem {
    fn path(&self) -> &str {
        match self {
            Self::Directory(p) | Self::SingleInf(p) => p,
        }
    }

    fn is_single_inf(&self) -> bool {
        matches!(self, Self::SingleInf(_))
    }
}

fn is_inf_name(name: &str) -> bool {
    name.len() > 4 && name.to_ascii_lowercase().ends_with(".inf") && component(name)
}

fn trim_guest_input(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].trim()
    } else {
        s
    }
}

fn strip_trailing_slashes(mut path: String) -> String {
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    path
}

fn parent_dir(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('\\');
    if trimmed.len() <= 2 {
        return None;
    }
    let idx = trimmed.rfind('\\')?;
    if idx <= 2 {
        Some(format!("{}\\", &trimmed[..2]))
    } else {
        Some(trimmed[..idx].to_string())
    }
}

fn join_guest(dir: &str, leaf: &str) -> String {
    format!(r"{}\{leaf}", dir.trim_end_matches('\\'))
}

fn normalize_guest_path(raw: &str) -> Result<String, &'static str> {
    let trimmed = trim_guest_input(raw);
    if trimmed.is_empty() {
        return Err("Specify a local folder or .inf file path.");
    }
    if trimmed.contains(['\0', '%']) || trimmed.chars().any(char::is_control) {
        return Err("The specified path contains invalid characters.");
    }
    if crate::path::is_unc_path(trimmed) {
        return Err("Only local guest filesystem paths are supported.");
    }
    let abs = strip_trailing_slashes(crate::path::absolute(trimmed));
    if crate::path::is_unc_path(&abs) || !local_drive(&abs) {
        return Err("Only local guest filesystem paths are supported.");
    }
    if abs.encode_utf16().count() >= MAX_PATH_UNITS {
        return Err("The specified path exceeds MAX_PATH.");
    }
    Ok(abs)
}

fn dir_has_inf(guest_dir: &str, host_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(host_dir) else {
        return false;
    };
    for (seen, entry) in entries.enumerate() {
        if seen >= MAX_DIR_SCAN {
            break;
        }
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        if !kind.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_inf_name(name) {
            continue;
        }
        let child = join_guest(guest_dir, name);
        if crate::path::to_host(&child).as_deref() == Some(entry.path().as_path()) {
            return true;
        }
    }
    false
}

fn validate_oem_path(raw: &str) -> Result<ValidatedOem, &'static str> {
    let norm = normalize_guest_path(raw)?;
    let host = mapped(&norm).map_err(|_| "The specified path could not be found.")?;
    let meta = std::fs::symlink_metadata(&host)
        .map_err(|_| "The specified path could not be found.")?;
    if meta.is_symlink() {
        return Err("The specified path is not a valid local folder or .inf file.");
    }
    if meta.is_dir() {
        if !dir_has_inf(&norm, &host) {
            return Err("The specified location does not contain information about your hardware.");
        }
        return Ok(ValidatedOem::Directory(norm));
    }
    if meta.is_file() {
        let leaf = norm.rsplit('\\').next().unwrap_or("");
        if !is_inf_name(leaf) {
            return Err("Select a folder containing .inf files or a valid .inf file.");
        }
        return Ok(ValidatedOem::SingleInf(norm));
    }
    Err("The specified path is not a valid local folder or .inf file.")
}

fn resolve_browse_start(initial_text: &str, drives: &[String]) -> Option<String> {
    if let Ok(norm) = normalize_guest_path(initial_text) {
        if let Ok(host) = mapped(&norm) {
            if let Ok(meta) = std::fs::symlink_metadata(&host) {
                if !meta.is_symlink() {
                    if meta.is_dir() {
                        return Some(norm);
                    }
                    if meta.is_file() {
                        if let Some(parent) = parent_dir(&norm) {
                            return Some(parent);
                        }
                    }
                }
            }
        }
        if list_browse_dir(&norm).is_some() {
            return Some(norm);
        }
    }
    drives.first().cloned()
}

fn list_browse_dir(dir: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let ok = guest_children(dir, |name, is_dir| {
        if !component(name) {
            return;
        }
        if is_dir {
            if folders.len() < MAX_DIR_SCAN {
                folders.push(name.to_string());
            }
        } else if is_inf_name(name) && files.len() < MAX_DIR_SCAN {
            let child = join_guest(dir, name);
            if mapped(&child).is_ok() {
                files.push(name.to_string());
            }
        }
    });
    if !ok {
        return None;
    }
    folders.sort_by_cached_key(|s| s.to_lowercase());
    files.sort_by_cached_key(|s| s.to_lowercase());
    if parent_dir(dir).is_some() {
        folders.insert(0, "..".to_string());
    }
    Some((folders, files))
}

// ---------------------------------------------------------------------------
// Standard Win32 in-memory DLGTEMPLATE builder
// ---------------------------------------------------------------------------

struct TemplateBuilder {
    bytes: Vec<u8>,
    count: u16,
}

impl TemplateBuilder {
    // Omit WS_VISIBLE so DialogBoxIndirectParamW completes WM_INITDIALOG before
    // ShowWindow emits WM_SHOWWINDOW.
    fn new(title: &str, width: u16, height: u16) -> Self {
        let mut builder = Self {
            bytes: Vec::with_capacity(512),
            count: 0,
        };
        let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
        builder.bytes.extend_from_slice(&style.to_le_bytes());
        builder
            .bytes
            .extend_from_slice(&ws::EX_DLGMODALFRAME.to_le_bytes());
        builder.push_words(&[0, 0, 0, width, height, 0, 0]);
        builder.push_wide_z(title);
        builder
    }

    fn push_words(&mut self, words: &[u16]) {
        for &w in words {
            self.bytes.extend_from_slice(&w.to_le_bytes());
        }
    }

    fn push_wide_z(&mut self, text: &str) {
        let mut emitted = 0usize;
        for u in text.encode_utf16() {
            if u == 0 || emitted >= MAX_DIALOG_STR_CCH {
                break;
            }
            self.bytes.extend_from_slice(&u.to_le_bytes());
            emitted += 1;
        }
        self.bytes.extend_from_slice(&0u16.to_le_bytes());
    }

    fn control(&mut self, class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str) {
        self.bytes.resize((self.bytes.len() + 3) & !3, 0);
        let style = ws::CHILD | ws::VISIBLE | extra_style;
        self.bytes.extend_from_slice(&style.to_le_bytes());
        self.bytes.extend_from_slice(&0u32.to_le_bytes());
        self.push_words(&rect);
        self.push_words(&[id as u16, 0xFFFF, class_atom]);
        if title.starts_with('\u{ffff}') {
            self.push_words(&[0x200B]);
        }
        self.push_wide_z(title);
        self.push_words(&[0]);
        self.count += 1;
        self.bytes[8..10].copy_from_slice(&self.count.to_le_bytes());
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

fn build_oem_disk_template(no_browse: bool) -> Vec<u8> {
    let mut b = TemplateBuilder::new("Install From Disk", 270, 126);
    b.control(
        CLASS_STATIC,
        IDC_PROMPT_LABEL,
        SS_NOPREFIX,
        [10, 10, 250, 24],
        "Insert the manufacturer's installation disk, and then make sure that the correct drive is selected below.",
    );
    b.control(
        CLASS_STATIC,
        IDC_PATH_LABEL,
        SS_NOPREFIX,
        [10, 40, 250, 10],
        "Copy manufacturer's files from:",
    );
    b.control(
        CLASS_EDIT,
        IDC_PATH_EDIT,
        ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
        [10, 52, 190, 14],
        "",
    );
    let browse_style = ws::TABSTOP | if no_browse { ws::DISABLED } else { 0 };
    b.control(CLASS_BUTTON, IDC_BROWSE, browse_style, [206, 51, 54, 16], "&Browse...");
    b.control(
        CLASS_STATIC,
        IDC_STATUS,
        SS_NOPREFIX,
        [10, 72, 250, 24],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [148, 102, 52, 16],
        "OK",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP,
        [208, 102, 52, 16],
        "Cancel",
    );
    b.finish()
}

fn build_browse_template() -> Vec<u8> {
    let mut b = TemplateBuilder::new("Locate File", 316, 178);
    b.control(
        CLASS_STATIC,
        IDC_BROWSE_DIR,
        SS_NOPREFIX,
        [8, 8, 248, 12],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDC_BROWSE_UP,
        ws::TABSTOP,
        [262, 6, 46, 15],
        "&Up",
    );
    b.control(
        CLASS_LISTBOX,
        IDC_BROWSE_FOLDERS,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY,
        [8, 24, 144, 78],
        "",
    );
    b.control(
        CLASS_LISTBOX,
        IDC_BROWSE_FILES,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY,
        [160, 24, 148, 78],
        "",
    );
    b.control(
        CLASS_COMBOBOX,
        IDC_BROWSE_DRIVE,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | CBS_DROPDOWNLIST,
        [8, 108, 92, 64],
        "",
    );
    b.control(
        CLASS_EDIT,
        IDC_BROWSE_EDIT,
        ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
        [108, 108, 200, 14],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_BROWSE_STATUS,
        SS_NOPREFIX,
        [8, 128, 300, 18],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [196, 152, 52, 16],
        "&Open",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP,
        [256, 152, 52, 16],
        "Cancel",
    );
    b.finish()
}

unsafe fn set_dlg_text(hwnd: HWND, id: i32, text: &str) {
    dialog::SetDlgItemTextW(hwnd, id, to_wide_z(text).as_ptr());
}

unsafe fn get_dlg_text(hwnd: HWND, id: i32) -> Option<String> {
    let child = dialog::GetDlgItem(hwnd, id);
    if child.is_null() {
        return None;
    }
    // A hook can change the edit between WM_GETTEXTLENGTH and WM_GETTEXT.
    // Read once with room to distinguish truncation from a valid path.
    let mut buf = vec![0u16; MAX_EDIT_UNITS + 2];
    let n = dialog::GetDlgItemTextW(hwnd, id, buf.as_mut_ptr(), buf.len() as i32);
    let copied = usize::try_from(n).ok().filter(|&n| n <= MAX_EDIT_UNITS)?;
    String::from_utf16(&buf[..copied]).ok()
}

// ---------------------------------------------------------------------------
// Nested "Locate File" guest-VFS modal browser dialog
// ---------------------------------------------------------------------------

struct BrowseSession {
    token: usize,
    hwnd: Cell<usize>,
    drives: Vec<String>,
    current_dir: RefCell<String>,
    folders: RefCell<Vec<String>>,
    files: RefCell<Vec<String>>,
    selected_dir: RefCell<Option<String>>,
    error: Cell<u32>,
}

static NEXT_SESSION_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_BROWSE: RefCell<Vec<Rc<BrowseSession>>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_OEM: RefCell<Vec<Rc<OemSession>>> = const { RefCell::new(Vec::new()) };
}

struct BrowseGuard(usize);

impl Drop for BrowseGuard {
    fn drop(&mut self) {
        ACTIVE_BROWSE.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl BrowseSession {
    unsafe fn refresh(&self, hwnd: HWND, dir: String) -> bool {
        let Some((folders, files)) = list_browse_dir(&dir) else {
            return false;
        };
        let first_inf = files.first().cloned().unwrap_or_default();
        let has_parent = parent_dir(&dir).is_some();
        let drive_idx = self.drives.iter().position(|d| {
            dir.get(..d.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(d))
        });

        *self.current_dir.borrow_mut() = dir.clone();
        *self.folders.borrow_mut() = folders.clone();
        *self.files.borrow_mut() = files.clone();

        set_dlg_text(hwnd, IDC_BROWSE_DIR, &dir);
        set_dlg_text(hwnd, IDC_BROWSE_EDIT, &first_inf);
        set_dlg_text(hwnd, IDC_BROWSE_STATUS, "");

        let up_btn = dialog::GetDlgItem(hwnd, IDC_BROWSE_UP);
        if !up_btn.is_null() {
            window::EnableWindow(up_btn, has_parent as BOOL);
        }

        dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FOLDERS, LB_RESETCONTENT, 0, 0);
        for folder in &folders {
            let w = to_wide_z(folder);
            dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FOLDERS, LB_ADDSTRING, 0, w.as_ptr() as LPARAM);
        }

        dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FILES, LB_RESETCONTENT, 0, 0);
        for file in &files {
            let w = to_wide_z(file);
            dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FILES, LB_ADDSTRING, 0, w.as_ptr() as LPARAM);
        }

        if let Some(idx) = drive_idx {
            dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_DRIVE, CB_SETCURSEL, idx, 0);
        }
        true
    }

    unsafe fn accept(&self, hwnd: HWND) {
        let current = self.current_dir.borrow().clone();
        let raw_edit = get_dlg_text(hwnd, IDC_BROWSE_EDIT).unwrap_or_default();
        let trimmed = trim_guest_input(&raw_edit);

        let candidate = if trimmed.is_empty() {
            current.clone()
        } else if trimmed.contains(['\0', '%'])
            || trimmed.chars().any(char::is_control)
            || crate::path::is_unc_path(trimmed)
        {
            set_dlg_text(
                hwnd,
                IDC_BROWSE_STATUS,
                "Only local guest filesystem paths are supported.",
            );
            return;
        } else if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
            trimmed.to_string()
        } else {
            join_guest(&current, trimmed)
        };

        let norm = match normalize_guest_path(&candidate) {
            Ok(n) => n,
            Err(msg) => {
                set_dlg_text(hwnd, IDC_BROWSE_STATUS, msg);
                return;
            }
        };

        if let Ok(host) = mapped(&norm) {
            if let Ok(meta) = std::fs::symlink_metadata(&host) {
                if !meta.is_symlink() {
                    if meta.is_file() {
                        let leaf = norm.rsplit('\\').next().unwrap_or("");
                        if is_inf_name(leaf) {
                            if let Some(dir) = parent_dir(&norm) {
                                *self.selected_dir.borrow_mut() = Some(dir);
                                dialog::EndDialog(hwnd, IDOK as isize);
                                return;
                            }
                        }
                        set_dlg_text(hwnd, IDC_BROWSE_STATUS, "Select a valid .inf file.");
                        return;
                    }
                    if meta.is_dir() {
                        if !trimmed.is_empty() && !norm.eq_ignore_ascii_case(&current) {
                            if self.refresh(hwnd, norm.clone()) {
                                return;
                            }
                        }
                        if dir_has_inf(&norm, &host) {
                            *self.selected_dir.borrow_mut() = Some(norm);
                            dialog::EndDialog(hwnd, IDOK as isize);
                            return;
                        }
                        set_dlg_text(
                            hwnd,
                            IDC_BROWSE_STATUS,
                            "The selected folder does not contain any .inf files.",
                        );
                        return;
                    }
                }
            }
        } else if !trimmed.is_empty() && list_browse_dir(&norm).is_some() {
            let _ = self.refresh(hwnd, norm);
            return;
        }

        set_dlg_text(hwnd, IDC_BROWSE_STATUS, "The specified file could not be found.");
    }
}

unsafe extern "win64" fn browse_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_BROWSE.with(|stack| {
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
            if interactive() {
                let ok = dialog::GetDlgItem(hwnd, IDOK);
                if !window::get(ok as usize).is_some_and(|w| w.data().native_control) {
                    session.error.set(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, -1);
                    return 1;
                }
            }
            for drive in &session.drives {
                let w = to_wide_z(drive);
                dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_BROWSE_DRIVE,
                    CB_ADDSTRING,
                    0,
                    w.as_ptr() as LPARAM,
                );
            }
            let initial = session.current_dir.borrow().clone();
            if !session.refresh(hwnd, initial) {
                if let Some(first) = session.drives.first().cloned() {
                    let _ = session.refresh(hwnd, first);
                }
            }
            let edit = dialog::GetDlgItem(hwnd, IDC_BROWSE_EDIT);
            if !edit.is_null() {
                input::SetFocus(edit);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            match (id, notify) {
                (IDOK, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDOK);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    session.accept(hwnd);
                    1
                }
                (IDCANCEL, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDCANCEL);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    dialog::EndDialog(hwnd, IDCANCEL as isize);
                    1
                }
                (IDC_BROWSE_UP, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDC_BROWSE_UP);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    let cur = session.current_dir.borrow().clone();
                    if let Some(parent) = parent_dir(&cur) {
                        let _ = session.refresh(hwnd, parent);
                    }
                    1
                }
                (IDC_BROWSE_DRIVE, CBN_SELCHANGE) => {
                    let sel = dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_DRIVE, CB_GETCURSEL, 0, 0);
                    if let Ok(idx) = usize::try_from(sel) {
                        if let Some(drive) = session.drives.get(idx).cloned() {
                            let _ = session.refresh(hwnd, drive);
                        }
                    }
                    1
                }
                (IDC_BROWSE_FOLDERS, LBN_DBLCLK) => {
                    let sel = dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FOLDERS, LB_GETCURSEL, 0, 0);
                    if let Ok(idx) = usize::try_from(sel) {
                        let entry = session.folders.borrow().get(idx).cloned();
                        if let Some(name) = entry {
                            let cur = session.current_dir.borrow().clone();
                            let next = if name == ".." {
                                parent_dir(&cur)
                            } else {
                                Some(join_guest(&cur, &name))
                            };
                            if let Some(target) = next {
                                let _ = session.refresh(hwnd, target);
                            }
                        }
                    }
                    1
                }
                (IDC_BROWSE_FILES, LBN_SELCHANGE | LBN_DBLCLK) => {
                    let sel = dialog::SendDlgItemMessageW(hwnd, IDC_BROWSE_FILES, LB_GETCURSEL, 0, 0);
                    if let Ok(idx) = usize::try_from(sel) {
                        let entry = session.files.borrow().get(idx).cloned();
                        if let Some(name) = entry {
                            set_dlg_text(hwnd, IDC_BROWSE_EDIT, &name);
                            if notify == LBN_DBLCLK {
                                session.accept(hwnd);
                            }
                        }
                    }
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            dialog::EndDialog(hwnd, IDCANCEL as isize);
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

unsafe fn run_browse_dialog(owner: HWND, initial_text: &str) -> Option<String> {
    let drives = guest_drives();
    let start = resolve_browse_start(initial_text, &drives)?;
    let template = build_browse_template();
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(BrowseSession {
        token,
        hwnd: Cell::new(0),
        drives,
        current_dir: RefCell::new(start),
        folders: RefCell::new(Vec::new()),
        files: RefCell::new(Vec::new()),
        selected_dir: RefCell::new(None),
        error: Cell::new(0),
    });

    ACTIVE_BROWSE.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = BrowseGuard(token);

    let proc = user32::register_typed_host_wndproc(browse_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );
    if res == IDOK as isize && session.error.get() == 0 {
        session.selected_dir.borrow_mut().take()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Main "Install From Disk" modal dialog
// ---------------------------------------------------------------------------

struct OemSession {
    token: usize,
    hwnd: Cell<usize>,
    flags: u32,
    initial_path: String,
    browse_open: Cell<bool>,
    accepted: RefCell<Option<ValidatedOem>>,
    error: Cell<u32>,
}

struct OemGuard(usize);

impl Drop for OemGuard {
    fn drop(&mut self) {
        ACTIVE_OEM.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

unsafe extern "win64" fn oem_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_OEM.with(|stack| {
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
            if interactive() {
                let ok = dialog::GetDlgItem(hwnd, IDOK);
                if !window::get(ok as usize).is_some_and(|w| w.data().native_control) {
                    session.error.set(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, -1);
                    return 1;
                }
            }
            set_dlg_text(hwnd, IDC_PATH_EDIT, &session.initial_path);
            if session.flags & DI_NOBROWSE != 0 {
                let browse = dialog::GetDlgItem(hwnd, IDC_BROWSE);
                if !browse.is_null() {
                    window::EnableWindow(browse, FALSE);
                }
            }
            let edit = dialog::GetDlgItem(hwnd, IDC_PATH_EDIT);
            if !edit.is_null() {
                input::SetFocus(edit);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 {
                return 0;
            }
            match id {
                IDOK => {
                    let target = dialog::GetDlgItem(hwnd, IDOK);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    let entered = get_dlg_text(hwnd, IDC_PATH_EDIT).unwrap_or_default();
                    match validate_oem_path(&entered) {
                        Ok(valid) => {
                            *session.accepted.borrow_mut() = Some(valid);
                            dialog::EndDialog(hwnd, IDOK as isize);
                        }
                        Err(reason) => {
                            set_dlg_text(hwnd, IDC_STATUS, reason);
                        }
                    }
                    1
                }
                IDCANCEL => {
                    let target = dialog::GetDlgItem(hwnd, IDCANCEL);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    dialog::EndDialog(hwnd, IDCANCEL as isize);
                    1
                }
                IDC_BROWSE => {
                    let target = dialog::GetDlgItem(hwnd, IDC_BROWSE);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if session.flags & DI_NOBROWSE != 0 || session.browse_open.replace(true) {
                        return 1;
                    }
                    let current = get_dlg_text(hwnd, IDC_PATH_EDIT).unwrap_or_default();
                    let picked = run_browse_dialog(hwnd, &current);
                    session.browse_open.set(false);
                    if let Some(dir) = picked {
                        if window::exists(hwnd as usize) {
                            set_dlg_text(hwnd, IDC_PATH_EDIT, &dir);
                            set_dlg_text(hwnd, IDC_STATUS, "");
                        }
                    }
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            dialog::EndDialog(hwnd, IDCANCEL as isize);
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

pub(super) unsafe fn prompt(
    flags: u32,
    parent: HWND,
    initial_path: &str,
) -> Result<(String, bool), u32> {
    if ACTIVE_OEM.with(|stack| !stack.borrow().is_empty()) {
        return Err(170); // ERROR_BUSY
    }
    validate_owner(parent)?;

    if SetupGetNonInteractiveMode() != FALSE || (flags & DI_QUIETINSTALL) != 0 {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    if !interactive() && !misc::has_modal_driver() {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let initial_text = if !initial_path.is_empty() {
        initial_path.to_owned()
    } else {
        guest_drives().into_iter().next().unwrap_or_default()
    };

    let template = build_oem_disk_template(flags & DI_NOBROWSE != 0);
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(OemSession {
        token,
        hwnd: Cell::new(0),
        flags,
        initial_path: initial_text,
        browse_open: Cell::new(false),
        accepted: RefCell::new(None),
        error: Cell::new(0),
    });

    ACTIVE_OEM.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = OemGuard(token);

    let proc = user32::register_typed_host_wndproc(oem_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        parent,
        proc,
        token as LPARAM,
    );

    if session.error.get() != 0 {
        return Err(session.error.get());
    }
    if res < 0 {
        let code = last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_INVALID_WINDOW_HANDLE
        });
    }
    if res != IDOK as isize {
        return Err(ERROR_CANCELLED);
    }

    let Some(valid) = session.accepted.borrow_mut().take() else {
        return Err(ERROR_CANCELLED);
    };

    // Revalidate the selected path and target HDEVINFO/SP_DEVINFO_DATA after
    // modal dispatch before mutating install parameters.
    let validated = validate_oem_path(valid.path()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    validate_owner(parent)?;
    if SetupGetNonInteractiveMode() != FALSE {
        return Err(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }
    if validated.is_single_inf() != valid.is_single_inf() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok((validated.path().to_owned(), validated.is_single_inf()))
}

unsafe fn ask_for_oem_disk(set: HANDLE, data: *mut u8) -> Result<(), u32> {
    let (flags, parent, initial, record) = with_driver_scope(set, data, |state, _, device| {
        let record = device.map(|_| data.cast::<[u8; 32]>().read_unaligned());
        Ok((state.flags, state.parent, state.driver_path.clone(), record))
    })?;
    let (path, single) = prompt(flags, parent as HWND, &String::from_utf16_lossy(&initial))?;
    with_driver_scope(set, data, |state, _, device| {
        if record != device.map(|_| data.cast::<[u8; 32]>().read_unaligned())
            || state.flags != flags || state.parent != parent || state.driver_path != initial
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        state.driver_path = path.encode_utf16().collect();
        if single {
            state.flags |= DI_ENUMSINGLEINF;
        } else {
            state.flags &= !DI_ENUMSINGLEINF;
        }
        Ok(())
    })
}

/// `BOOL WINAPI SetupDiAskForOEMDisk(HDEVINFO DeviceInfoSet, PSP_DEVINFO_DATA DeviceInfoData)`
pub unsafe extern "win64" fn SetupDiAskForOEMDisk(
    device_info_set: HANDLE,
    device_info_data: *mut u8,
) -> BOOL {
    finish(ask_for_oem_disk(device_info_set, device_info_data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use crate::types::TRUE;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::setupapi::devices::{
        SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDeleteDeviceInfo,
        SetupDiDestroyDeviceInfoList,
    };
    use crate::misc::setupapi::drivers::{
        SetupDiBuildDriverInfoList, SetupDiEnumDriverInfoW,
    };
    use crate::misc::setupapi::install::{
        SetupDiGetDeviceInstallParamsA, SetupDiGetDeviceInstallParamsW,
        SetupDiSetDeviceInstallParamsW,
    };
    use crate::misc::setupapi::strings::SetupSetNonInteractiveMode;
    use crate::misc::setupapi::GUID_DEVCLASS_DISPLAY;
    use crate::strings::{from_ansi, from_wide};
    use crate::types::INVALID_HANDLE_VALUE;
    use crate::user32::message::{PostMessageW, SendMessageW};
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const WM_SHOWWINDOW: u32 = 0x0018;
    const BM_CLICK: u32 = 0x00F5;
    const LB_SETCURSEL: u32 = 0x0186;
    const LB_GETCOUNT: u32 = 0x018B;
    const SPDIT_CLASSDRIVER: u32 = 1;
    const DICD_GENERATE_ID: u32 = 1;
    const PAGE_STRIDE: usize = 0x4000;

    struct RestoreNonInteractive(BOOL);
    impl Drop for RestoreNonInteractive {
        fn drop(&mut self) {
            unsafe {
                SetupSetNonInteractiveMode(self.0);
            }
        }
    }

    struct TempOemMount {
        dir: std::path::PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl TempOemMount {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pf_oemdisk269_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("Empty")).unwrap();
            std::fs::create_dir_all(dir.join("Oem").join("Sub")).unwrap();
            std::fs::write(dir.join("Oem").join("readme.txt"), b"not an inf").unwrap();
            std::fs::write(
                dir.join("Oem").join("alpha.inf"),
                sample_inf("Alpha Display", "Alpha Corp"),
            )
            .unwrap();
            std::fs::write(
                dir.join("Oem").join("Sub").join("beta.inf"),
                sample_inf("Beta Display", "Beta Corp"),
            )
            .unwrap();
            #[cfg(unix)]
            {
                std::fs::create_dir_all(dir.join("LinkOnly")).unwrap();
                let _ = std::os::unix::fs::symlink(
                    dir.join("Oem").join("alpha.inf"),
                    dir.join("LinkOnly").join("link.inf"),
                );
            }
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &dir);
            Self { dir, _mount: mount }
        }
    }

    impl Drop for TempOemMount {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn sample_inf(desc: &str, mfg: &str) -> String {
        format!(
            "[Version]\r\n\
             Signature=\"$Windows NT$\"\r\n\
             Class=Display\r\n\
             ClassGuid={{4d36e968-e325-11ce-bfc1-08002be10318}}\r\n\
             Provider=%Prov%\r\n\
             DriverVer=01/15/2025,2.3.4.5\r\n\
             [Manufacturer]\r\n\
             %Mfg%=Models,NTamd64\r\n\
             [Models.NTamd64]\r\n\
             %Desc%=InstallSec,PCI\\VEN_106B&DEV_OEM1\r\n\
             [Strings]\r\n\
             Prov=\"{mfg}\"\r\n\
             Mfg=\"{mfg}\"\r\n\
             Desc=\"{desc}\"\r\n"
        )
    }

    #[derive(Clone)]
    enum HookScenario {
        CancelClick,
        CloseMessage,
        EnterAndOk(String),
        RejectThenAccept { bad_paths: Vec<String>, good_path: String },
        VerifyNoBrowseThenCancel,
        BrowseSelectSubThenOk { cancel_browse: bool },
        DestroySetThenOk { set: usize, path: String },
        DeleteDevThenOk { set: usize, dev: [u8; 32], path: String },
    }

    struct HookState {
        scenario: HookScenario,
        owner: usize,
        main_hwnd: usize,
        browse_hwnd: usize,
        fired: bool,
        saw_owner_disabled: bool,
        saw_browse_enabled: bool,
        saw_browse_dialog: bool,
        saw_main_disabled_during_browse: bool,
        saw_status_errors: Vec<String>,
        initial_edit: String,
        post_browse_edit: String,
        focus_id: i32,
        reject_step: usize,
        browse_done: bool,
    }

    impl HookState {
        fn new(scenario: HookScenario, owner: HWND) -> Self {
            Self {
                scenario,
                owner: owner as usize,
                main_hwnd: 0,
                browse_hwnd: 0,
                fired: false,
                saw_owner_disabled: false,
                saw_browse_enabled: false,
                saw_browse_dialog: false,
                saw_main_disabled_during_browse: false,
                saw_status_errors: Vec::new(),
                initial_edit: String::new(),
                post_browse_edit: String::new(),
                focus_id: 0,
                reject_step: 0,
                browse_done: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_cwp_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const CWPSTRUCT).read_unaligned();
            let msg = cwp.message;
            let hwnd = cwp.hwnd as HWND;
            let wparam = cwp.wparam;
            let lparam = cwp.lparam;

            // Dispatch actions without holding TEST_HOOK borrow across Win32 calls.
            enum Action {
                None,
                Click(HWND),
                Close(HWND),
                SetTextAndClick { hdlg: HWND, text: String, btn_id: i32 },
                VerifyNoBrowse { hdlg: HWND },
                DriveBrowse { hdlg: HWND, cancel: bool },
                DestroyAndAccept { hdlg: HWND, set: HANDLE, path: String },
                DeleteAndAccept { hdlg: HWND, set: HANDLE, dev: [u8; 32], path: String },
                FinishAfterBrowse { hdlg: HWND },
            }

            let mut action = Action::None;

            let initial = if msg == WM_SHOWWINDOW && wparam != 0 {
                get_dlg_text(hwnd, IDC_PATH_EDIT)
            } else {
                None
            };
            TEST_HOOK.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(st) = guard.as_mut() else { return };

                if msg == WM_SHOWWINDOW && wparam != 0 {
                    if !dialog::GetDlgItem(hwnd, IDC_PATH_EDIT).is_null()
                        && !dialog::GetDlgItem(hwnd, IDC_BROWSE).is_null()
                        && !st.fired
                    {
                        st.fired = true;
                        st.main_hwnd = hwnd as usize;
                        st.initial_edit = initial.unwrap_or_default();
                        let hfocus = input::GetFocus();
                        st.focus_id = if hfocus.is_null() {
                            0
                        } else {
                            dialog::GetDlgCtrlID(hfocus)
                        };
                        if st.owner != 0 {
                            st.saw_owner_disabled = window::IsWindowEnabled(st.owner as HWND) == FALSE;
                        }
                        let browse_btn = dialog::GetDlgItem(hwnd, IDC_BROWSE);
                        st.saw_browse_enabled =
                            !browse_btn.is_null() && window::IsWindowEnabled(browse_btn) != FALSE;

                        action = match &st.scenario {
                            HookScenario::CancelClick => {
                                Action::Click(dialog::GetDlgItem(hwnd, IDCANCEL))
                            }
                            HookScenario::CloseMessage => Action::Close(hwnd),
                            HookScenario::EnterAndOk(path) => Action::SetTextAndClick {
                                hdlg: hwnd,
                                text: path.clone(),
                                btn_id: IDOK,
                            },
                            HookScenario::RejectThenAccept { bad_paths, good_path } => {
                                let text = bad_paths
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| good_path.clone());
                                Action::SetTextAndClick {
                                    hdlg: hwnd,
                                    text,
                                    btn_id: IDOK,
                                }
                            }
                            HookScenario::VerifyNoBrowseThenCancel => {
                                Action::VerifyNoBrowse { hdlg: hwnd }
                            }
                            HookScenario::BrowseSelectSubThenOk { .. } => {
                                Action::Click(dialog::GetDlgItem(hwnd, IDC_BROWSE))
                            }
                            HookScenario::DestroySetThenOk { set, path } => {
                                Action::DestroyAndAccept {
                                    hdlg: hwnd,
                                    set: *set as HANDLE,
                                    path: path.clone(),
                                }
                            }
                            HookScenario::DeleteDevThenOk { set, dev, path } => {
                                Action::DeleteAndAccept {
                                    hdlg: hwnd,
                                    set: *set as HANDLE,
                                    dev: *dev,
                                    path: path.clone(),
                                }
                            }
                        };
                    } else if !dialog::GetDlgItem(hwnd, IDC_BROWSE_FILES).is_null()
                        && !dialog::GetDlgItem(hwnd, IDC_BROWSE_FOLDERS).is_null()
                        && st.browse_hwnd == 0
                    {
                        st.browse_hwnd = hwnd as usize;
                        st.saw_browse_dialog = true;
                        if st.main_hwnd != 0 {
                            st.saw_main_disabled_during_browse =
                                window::IsWindowEnabled(st.main_hwnd as HWND) == FALSE;
                        }
                        if let HookScenario::BrowseSelectSubThenOk { cancel_browse } = st.scenario {
                            action = Action::DriveBrowse {
                                hdlg: hwnd,
                                cancel: cancel_browse,
                            };
                        }
                    }
                } else if msg == wm::ENABLE
                    && wparam != 0
                    && st.main_hwnd == hwnd as usize
                    && st.saw_browse_dialog
                    && !st.browse_done
                {
                    st.browse_done = true;
                    action = Action::FinishAfterBrowse { hdlg: hwnd };
                } else if msg == wm::SETTEXT && st.main_hwnd != 0 {
                    let status_ctrl = dialog::GetDlgItem(st.main_hwnd as HWND, IDC_STATUS);
                    let edit_ctrl = dialog::GetDlgItem(st.main_hwnd as HWND, IDC_PATH_EDIT);
                    if hwnd == status_ctrl && lparam != 0 {
                        let text = from_wide(lparam as *const u16);
                        if !text.is_empty() {
                            st.saw_status_errors.push(text);
                            if let HookScenario::RejectThenAccept { bad_paths, good_path } =
                                &st.scenario
                            {
                                st.reject_step += 1;
                                let next = if st.reject_step < bad_paths.len() {
                                    bad_paths[st.reject_step].clone()
                                } else {
                                    good_path.clone()
                                };
                                action = Action::SetTextAndClick {
                                    hdlg: st.main_hwnd as HWND,
                                    text: next,
                                    btn_id: IDOK,
                                };
                            }
                        }
                    } else if hwnd == edit_ctrl && st.browse_done && lparam != 0 {
                        st.post_browse_edit = from_wide(lparam as *const u16);
                    }
                }
            });

            match action {
                Action::None => {}
                Action::Click(btn) => {
                    if !btn.is_null() {
                        PostMessageW(btn, BM_CLICK, 0, 0);
                    }
                }
                Action::Close(hdlg) => {
                    PostMessageW(hdlg, wm::CLOSE, 0, 0);
                }
                Action::SetTextAndClick { hdlg, text, btn_id } => {
                    set_dlg_text(hdlg, IDC_PATH_EDIT, &text);
                    let btn = dialog::GetDlgItem(hdlg, btn_id);
                    if !btn.is_null() {
                        PostMessageW(btn, BM_CLICK, 0, 0);
                    }
                }
                Action::VerifyNoBrowse { hdlg } => {
                    // Attempt direct WM_COMMAND(IDC_BROWSE); DI_NOBROWSE must ignore it.
                    SendMessageW(hdlg, wm::COMMAND, IDC_BROWSE as WPARAM, 0);
                    let cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                    if !cancel.is_null() {
                        PostMessageW(cancel, BM_CLICK, 0, 0);
                    }
                }
                Action::DriveBrowse { hdlg, cancel } => {
                    if cancel {
                        let btn = dialog::GetDlgItem(hdlg, IDCANCEL);
                        if !btn.is_null() {
                            PostMessageW(btn, BM_CLICK, 0, 0);
                        }
                    } else {
                        // Currently in Q:\Oem; double-click "Sub" (index 1 after ".."),
                        // then verify beta.inf is listed and double-click it to accept.
                        let folder_count = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_BROWSE_FOLDERS,
                            LB_GETCOUNT,
                            0,
                            0,
                        );
                        assert!(folder_count >= 2);
                        dialog::SendDlgItemMessageW(hdlg, IDC_BROWSE_FOLDERS, LB_SETCURSEL, 1, 0);
                        SendMessageW(
                            hdlg,
                            wm::COMMAND,
                            (IDC_BROWSE_FOLDERS as usize) | ((LBN_DBLCLK as usize) << 16),
                            0,
                        );
                        let file_count = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_BROWSE_FILES,
                            LB_GETCOUNT,
                            0,
                            0,
                        );
                        assert_eq!(file_count, 1);
                        dialog::SendDlgItemMessageW(hdlg, IDC_BROWSE_FILES, LB_SETCURSEL, 0, 0);
                        PostMessageW(
                            hdlg,
                            wm::COMMAND,
                            (IDC_BROWSE_FILES as usize) | ((LBN_DBLCLK as usize) << 16),
                            0,
                        );
                    }
                }
                Action::DestroyAndAccept { hdlg, set, path } => {
                    assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
                    set_dlg_text(hdlg, IDC_PATH_EDIT, &path);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    PostMessageW(ok, BM_CLICK, 0, 0);
                }
                Action::DeleteAndAccept { hdlg, set, dev, path } => {
                    assert_eq!(SetupDiDeleteDeviceInfo(set, dev.as_ptr()), TRUE);
                    set_dlg_text(hdlg, IDC_PATH_EDIT, &path);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    PostMessageW(ok, BM_CLICK, 0, 0);
                }
                Action::FinishAfterBrowse { hdlg } => {
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    if !ok.is_null() {
                        PostMessageW(ok, BM_CLICK, 0, 0);
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    unsafe fn with_hook<F: FnOnce()>(scenario: HookScenario, owner: HWND, f: F) -> HookState {
        TEST_HOOK.with(|s| *s.borrow_mut() = Some(HookState::new(scenario, owner)));
        let hook_ptr = test_cwp_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, hook_ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK.with(|s| s.borrow_mut().take().unwrap())
    }

    unsafe fn get_install_params_w(set: HANDLE, dev: *const u8) -> (u32, String) {
        let mut buf = [0u8; 586];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(584);
        assert_eq!(SetupDiGetDeviceInstallParamsW(set, dev, p), TRUE);
        let flags = p.add(4).cast::<u32>().read_unaligned();
        let path = from_wide(p.add(60).cast::<u16>());
        (flags, path)
    }

    unsafe fn get_install_params_a(set: HANDLE, dev: *const u8) -> (u32, String) {
        let mut buf = [0u8; 322];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(320);
        assert_eq!(SetupDiGetDeviceInstallParamsA(set, dev, p), TRUE);
        let flags = p.add(4).cast::<u32>().read_unaligned();
        let path = from_ansi(p.add(60));
        (flags, path)
    }

    unsafe fn set_install_params_w(
        set: HANDLE,
        dev: *const u8,
        flags: u32,
        parent: HWND,
        path: &str,
    ) {
        let mut buf = [0u8; 586];
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(584);
        p.add(4).cast::<u32>().write_unaligned(flags);
        p.add(16).cast::<usize>().write_unaligned(parent as usize);
        let wide = to_wide_z(path);
        assert!(wide.len() <= 260);
        for (i, &u) in wide.iter().enumerate() {
            p.add(60 + i * 2).cast::<u16>().write_unaligned(u);
        }
        assert_eq!(SetupDiSetDeviceInstallParamsW(set, dev, p), TRUE);
    }

    #[test]
    fn negative_validation_headless_refusal_and_noninteractive_gates() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _restore = RestoreNonInteractive(SetupSetNonInteractiveMode(FALSE));
            let _mount = TempOemMount::new();

            // Invalid HDEVINFO handles.
            assert_eq!(SetupDiAskForOEMDisk(null_mut(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SetupDiAskForOEMDisk(INVALID_HANDLE_VALUE, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            let set = SetupDiCreateDeviceInfoList(GUID_DEVCLASS_DISPLAY.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            // Bad SP_DEVINFO_DATA (wrong cbSize, foreign cookie, guard page).
            let mut bad_dev = [0u8; 32];
            bad_dev[..4].copy_from_slice(&28u32.to_le_bytes());
            assert_eq!(SetupDiAskForOEMDisk(set, bad_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            bad_dev[..4].copy_from_slice(&32u32.to_le_bytes());
            assert_eq!(SetupDiAskForOEMDisk(set, bad_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(SetupDiAskForOEMDisk(set, guard), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetupDiAskForOEMDisk(set, guard.sub(16)), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            // Invalid hwndParent in SP_DEVINSTALL_PARAMS.
            set_install_params_w(set, null(), 0, 0xDEAD_BEEFusize as HWND, r"Q:\Oem");
            assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Valid NULL parent, headless without any guest hook -> honest refusal.
            set_install_params_w(set, null(), 0, null_mut(), r"Q:\Oem");
            assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            let (_, unchanged) = get_install_params_w(set, null());
            assert_eq!(unchanged, r"Q:\Oem");

            // SetupSetNonInteractiveMode(TRUE) must refuse even with an active guest hook.
            SetupSetNonInteractiveMode(TRUE);
            let st = with_hook(HookScenario::EnterAndOk(r"Q:\Oem".into()), null_mut(), || {
                assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            });
            assert!(!st.fired);
            SetupSetNonInteractiveMode(FALSE);

            // DI_QUIETINSTALL must refuse even with an active guest hook.
            set_install_params_w(set, null(), DI_QUIETINSTALL, null_mut(), r"Q:\Oem");
            let st = with_hook(HookScenario::EnterAndOk(r"Q:\Oem".into()), null_mut(), || {
                assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            });
            assert!(!st.fired);

            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            // Destroyed handle fails with ERROR_INVALID_HANDLE.
            assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn interactive_modal_selection_browse_validation_and_driver_list_integration() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _restore = RestoreNonInteractive(SetupSetNonInteractiveMode(FALSE));
            let _mount = TempOemMount::new();

            let owner = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                to_wide_z("OEM Owner").as_ptr(),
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
            assert!(!owner.is_null());

            let set = SetupDiCreateDeviceInfoList(GUID_DEVCLASS_DISPLAY.as_ptr(), owner);
            assert_ne!(set, INVALID_HANDLE_VALUE);

            // 1. Cancel and WM_CLOSE preserve existing DriverPath & Flags, disable/re-enable owner.
            set_install_params_w(set, null(), DI_ENUMSINGLEINF, owner, r"Q:\Initial");
            let st = with_hook(HookScenario::CancelClick, owner, || {
                assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_CANCELLED);
            });
            assert!(st.fired && st.saw_owner_disabled && st.saw_browse_enabled);
            assert_eq!(st.initial_edit, r"Q:\Initial");
            assert_eq!(st.focus_id, IDC_PATH_EDIT);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            let (flags, path) = get_install_params_w(set, null());
            assert_eq!(flags & DI_ENUMSINGLEINF, DI_ENUMSINGLEINF);
            assert_eq!(path, r"Q:\Initial");

            let st = with_hook(HookScenario::CloseMessage, owner, || {
                assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_CANCELLED);
            });
            assert!(st.fired);

            // 2. DI_NOBROWSE disables Browse button and refuses browse dialog.
            set_install_params_w(set, null(), DI_NOBROWSE, owner, r"Q:\Oem");
            let st = with_hook(HookScenario::VerifyNoBrowseThenCancel, owner, || {
                assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                assert_eq!(last_error(), ERROR_CANCELLED);
            });
            assert!(st.fired && !st.saw_browse_enabled && !st.saw_browse_dialog);

            // 3. In-dialog validation rejects empty/missing/empty-dir/non-inf/UNC/overlong,
            //    keeps dialog open, then accepts valid directory with trailing slash.
            set_install_params_w(set, null(), DI_ENUMSINGLEINF, owner, "");
            let too_long = format!(r"Q:\{}", "a".repeat(260));
            let st = with_hook(
                HookScenario::RejectThenAccept {
                    bad_paths: vec![
                        "".into(),
                        r"Q:\DoesNotExist".into(),
                        r"Q:\Empty".into(),
                        r"Q:\Oem\readme.txt".into(),
                        r"Q:\LinkOnly".into(),
                        r"Q:\LinkOnly\link.inf".into(),
                        r"\\server\share\drv".into(),
                        too_long,
                    ],
                    good_path: r"Q:\Oem\".into(),
                },
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), TRUE);
                    assert_eq!(last_error(), 0);
                },
            );
            assert!(st.fired);
            assert_eq!(st.saw_status_errors.len(), 8);
            let (flags, path_w) = get_install_params_w(set, null());
            let (_, path_a) = get_install_params_a(set, null());
            assert_eq!(flags & DI_ENUMSINGLEINF, 0);
            assert_eq!(path_w, r"Q:\Oem");
            assert_eq!(path_a, r"Q:\Oem");

            // End-to-end: SetupDiBuildDriverInfoList immediately reads the chosen OEM directory.
            assert_eq!(SetupDiBuildDriverInfoList(set, null_mut(), SPDIT_CLASSDRIVER), TRUE);
            let mut drv = [0u8; 1568];
            drv[..4].copy_from_slice(&1568u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDriverInfoW(set, null_mut(), SPDIT_CLASSDRIVER, 0, drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(drv[16..].as_ptr().cast()), "Alpha Display");

            // 4. Device-element scope with odd (+1) unaligned SP_DEVINFO_DATA selecting a single .inf.
            let mut dev_buf = [0xAAu8; 34];
            let dev_ptr = dev_buf.as_mut_ptr().add(1);
            dev_ptr.cast::<u32>().write_unaligned(32);
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    to_wide_z("Display").as_ptr(),
                    GUID_DEVCLASS_DISPLAY.as_ptr(),
                    to_wide_z("Test OEM GPU").as_ptr(),
                    owner,
                    DICD_GENERATE_ID,
                    dev_ptr,
                ),
                TRUE
            );
            assert_eq!(dev_buf[0], 0xAA);
            assert_eq!(dev_buf[33], 0xAA);

            let st = with_hook(
                HookScenario::EnterAndOk(r"Q:\Oem\Sub\beta.inf".into()),
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, dev_ptr), TRUE);
                    assert_eq!(last_error(), 0);
                },
            );
            assert!(st.fired);
            let (dev_flags, dev_path) = get_install_params_w(set, dev_ptr);
            assert_eq!(dev_flags & DI_ENUMSINGLEINF, DI_ENUMSINGLEINF);
            assert_eq!(dev_path, r"Q:\Oem\Sub\beta.inf");
            // Global set DriverPath remains separate.
            let (_, set_path) = get_install_params_w(set, null());
            assert_eq!(set_path, r"Q:\Oem");

            assert_eq!(SetupDiBuildDriverInfoList(set, dev_ptr, SPDIT_CLASSDRIVER), TRUE);
            drv.fill(0);
            drv[..4].copy_from_slice(&1568u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDriverInfoW(set, dev_ptr, SPDIT_CLASSDRIVER, 0, drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(drv[16..].as_ptr().cast()), "Beta Display");

            // 5. Nested Browse ("Locate File") dialog: cancel leaves edit unchanged, accept navigates
            //    Q:\Oem -> Sub -> beta.inf and populates Q:\Oem\Sub.
            set_install_params_w(set, null(), 0, owner, r"Q:\Oem");
            let st_cancel = with_hook(
                HookScenario::BrowseSelectSubThenOk { cancel_browse: true },
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), TRUE);
                },
            );
            assert!(st_cancel.saw_browse_dialog && st_cancel.saw_main_disabled_during_browse);
            let (_, after_cancel) = get_install_params_w(set, null());
            assert_eq!(after_cancel, r"Q:\Oem");

            let st_pick = with_hook(
                HookScenario::BrowseSelectSubThenOk { cancel_browse: false },
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), TRUE);
                },
            );
            assert!(st_pick.saw_browse_dialog && st_pick.saw_main_disabled_during_browse);
            assert_eq!(st_pick.post_browse_edit, r"Q:\Oem\Sub");
            let (picked_flags, picked_path) = get_install_params_w(set, null());
            assert_eq!(picked_flags & DI_ENUMSINGLEINF, 0);
            assert_eq!(picked_path, r"Q:\Oem\Sub");

            // 6. Re-entrant deletion of device element and destruction of set during modal dialog.
            let mut dev_copy = [0u8; 32];
            dev_copy.copy_from_slice(&dev_buf[1..33]);
            let st_del = with_hook(
                HookScenario::DeleteDevThenOk {
                    set: set as usize,
                    dev: dev_copy,
                    path: r"Q:\Oem".into(),
                },
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, dev_ptr), FALSE);
                    assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
                },
            );
            assert!(st_del.fired);

            let st_dest = with_hook(
                HookScenario::DestroySetThenOk {
                    set: set as usize,
                    path: r"Q:\Oem".into(),
                },
                owner,
                || {
                    assert_eq!(SetupDiAskForOEMDisk(set, null_mut()), FALSE);
                    assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
                },
            );
            assert!(st_dest.fired);

            assert_eq!(window::DestroyWindow(owner), TRUE);
            ACTIVE_OEM.with(|s| assert!(s.borrow().is_empty()));
            ACTIVE_BROWSE.with(|s| assert!(s.borrow().is_empty()));
        }
    }
}
