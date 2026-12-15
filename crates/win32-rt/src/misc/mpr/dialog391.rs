//! Verified Win64 `mpr.dll` interactive network connection/disconnection
//! dialogs (`WNetConnectionDialog`, `WNetConnectionDialog1A/W`,
//! `WNetDisconnectDialog`, retail Win10/Win11 ordinals `#8` and `#9`, and
//! `shell32.dll!SHNetConnectionDialog` `#160`).
//!
//! # Scope and invariants
//! - Operates strictly on guest-local disk drive mappings (`D:`..=`Z:`) in
//!   `mpr_state()`; zero host filesystem queries, zero physical drive changes,
//!   zero network I/O, and zero credentials.
//! - Presents a genuine modal Win32 dialog via `DialogBoxIndirectParamW`:
//!   - `IDC_DRIVE_LIST` (`0x401`): `ListBox` of free drives `D:`..=`Z:`
//!     (connect) or live mapped disk drives (disconnect).
//!   - `IDC_REMOTE_EDIT` (`0x402`, connect only): `Edit` control for the
//!     remote UNC share path (`ES_READONLY` when `CONNDLG_RO_PATH` is set).
//!   - `IDOK` (`1`) and `IDCANCEL` (`2`) push buttons.
//! - User cancellation returns `0xFFFF_FFFF` (`-1i32 as DWORD`).
//! - Headless invocation without an interactive macOS window station or an
//!   active guest Win32 hook driver fails with
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Revalidates owner, dialog, controls, listbox rows, selected drive /
//!   mapping generation, and `CONNECTDLGSTRUCT::dwDevNum` `OutputSpan` across
//!   modal callbacks and NPS pre-notifications, and rejects stale/same-thread
//!   reentry.

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::property374::{
    interactive, revalidate_owner, sanitize_dialog_text, span_readable,
    validate_owner, TemplateBuilder, ERROR_BUSY, ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION,
    MAX_DIALOG_STR_CCH,
};
use super::*;
use crate::heap::OutputSpan;
use crate::kernel32::guest;
use crate::kernel32::memory::inaccessible;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::err;
use crate::user32::{self, controls, dialog, input, window, wm, ws, LPARAM, LRESULT, WPARAM};

const DIALOG_CANCELLED: DWORD = 0xFFFF_FFFF;

const CONNECTDLGSTRUCT_SIZE: usize = 32;
const CONNECTDLG_DEV_NUM_OFFSET: usize = 28;
const NETRESOURCE_SIZE: usize = 48;

const CONNDLG_RO_PATH: DWORD = 0x0000_0001;
const CONNDLG_CONN_POINT: DWORD = 0x0000_0002;
const CONNDLG_USE_MRU: DWORD = 0x0000_0004;
const CONNDLG_HIDE_BOX: DWORD = 0x0000_0008;
const CONNDLG_PERSIST: DWORD = 0x0000_0010;
const CONNDLG_NOT_PERSIST: DWORD = 0x0000_0020;
const CONNDLG_KNOWN_MASK: DWORD = CONNDLG_RO_PATH
    | CONNDLG_CONN_POINT
    | CONNDLG_USE_MRU
    | CONNDLG_HIDE_BOX
    | CONNDLG_PERSIST
    | CONNDLG_NOT_PERSIST;

const SS_NOPREFIX: u32 = 0x0000_0080;
const LBS_NOTIFY: u32 = 0x0000_0001;
const LBS_USETABSTOPS: u32 = 0x0000_0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_EDIT: u16 = 0x0081;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;

const LB_ADDSTRING: u32 = 0x0180;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETCOUNT: u32 = 0x018B;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_DRIVE_LIST: i32 = 0x0401;
const IDC_REMOTE_EDIT: i32 = 0x0402;
const IDC_LABEL_PRIMARY: i32 = 0x0403;
const IDC_LABEL_SECONDARY: i32 = 0x0404;

const _: () = {
    assert!(size_of::<NetResourceA>() == NETRESOURCE_SIZE);
    assert!(size_of::<NetResourceW>() == NETRESOURCE_SIZE);
    assert!(CONNECTDLG_DEV_NUM_OFFSET + size_of::<DWORD>() == CONNECTDLGSTRUCT_SIZE);
};

// ---------------------------------------------------------------------------
// Reentrancy, mapping identity, memory, and UNC helpers
// ---------------------------------------------------------------------------

thread_local! {
    static IN_NET_DIALOG: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_NET_DIALOG.set(false);
    }
}

fn writable_span(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, true).is_none())
}

fn validate_resource_type(kind: DWORD) -> Result<(), DWORD> {
    match kind {
        RESOURCETYPE_DISK => Ok(()),
        RESOURCETYPE_PRINT => Err(WN_NOT_SUPPORTED),
        _ => Err(WN_BAD_DEV_TYPE),
    }
}

fn suffix_stays_within_root(suffix: &str) -> bool {
    let mut depth: isize = 0;
    for seg in suffix.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => depth += 1,
        }
    }
    true
}

fn validate_unc_disk_remote(raw: &str) -> Result<String, DWORD> {
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || raw.encode_utf16().count() > MAX_DIALOG_STR_CCH
    {
        return Err(WN_BAD_NETNAME);
    }
    let unc = UncPath::parse(raw).ok_or(WN_BAD_NETNAME)?;
    if unc.share.is_none() || !suffix_stays_within_root(unc.suffix) {
        return Err(WN_BAD_NETNAME);
    }
    Ok(raw.to_string())
}

unsafe fn read_optional_net_str(ptr: usize, wide: bool) -> Result<Option<String>, DWORD> {
    if ptr == 0 {
        return Ok(None);
    }
    match guest::text(ptr as *const u8, wide, DEFAULT_MAX_STR_LEN) {
        Ok(units) => Ok(Some(String::from_utf16_lossy(&units))),
        Err(code) if code == err::ERROR_INVALID_PARAMETER => Err(WN_BAD_VALUE),
        Err(_) => Err(WN_BAD_POINTER),
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_usize(bytes: &[u8], offset: usize) -> usize {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ]) as usize
}

fn collect_free_drives(ro_remote: Option<&str>) -> Vec<String> {
    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut drives = Vec::with_capacity(23);
    for letter in b'D'..=b'Z' {
        let drive = format!("{}:", letter as char);
        if state.active.contains_key(&drive) {
            continue;
        }
        if let Some(remote) = ro_remote {
            if state
                .remembered
                .get(&drive)
                .is_some_and(|saved| !saved.remote_name.eq_ignore_ascii_case(remote))
            {
                continue;
            }
        }
        drives.push(drive);
    }
    drives
}

struct DisconnectEntry {
    local: String,
    lifetime: Arc<()>,
    label: String,
}

fn collect_live_disk_drives() -> Vec<DisconnectEntry> {
    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = Vec::new();
    for conn in state.active.values() {
        if conn.resource_type != RESOURCETYPE_DISK {
            continue;
        }
        let Some(local_raw) = conn.local_name.as_deref() else {
            continue;
        };
        if !is_valid_drive_device(local_raw) {
            continue;
        }
        let local = canonical_key(local_raw);
        let label = sanitize_dialog_text(
            &format!("{local}\t{}", conn.remote_name),
            MAX_DIALOG_STR_CCH,
        );
        entries.push(DisconnectEntry {
            local,
            lifetime: conn.lifetime.clone(),
            label,
        });
    }
    entries
}

// ---------------------------------------------------------------------------
// Dialog templates and modal session state
// ---------------------------------------------------------------------------

fn build_connect_template(initial_remote: &str, ro_path: bool) -> Vec<u8> {
    let mut b = TemplateBuilder::new("Map Network Drive", 288, 176);
    b.control(
        CLASS_STATIC,
        IDC_LABEL_PRIMARY,
        SS_NOPREFIX,
        [10, 10, 268, 12],
        "Drive:",
    );
    b.control(
        CLASS_LISTBOX,
        IDC_DRIVE_LIST,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS,
        [10, 24, 268, 84],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_LABEL_SECONDARY,
        SS_NOPREFIX,
        [10, 112, 268, 12],
        "Folder:",
    );
    let edit_style = ws::TABSTOP
        | ws::BORDER
        | controls::ES_AUTOHSCROLL
        | if ro_path { controls::ES_READONLY } else { 0 };
    b.control(
        CLASS_EDIT,
        IDC_REMOTE_EDIT,
        edit_style,
        [10, 126, 268, 16],
        initial_remote,
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [164, 150, 54, 16],
        "OK",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP,
        [224, 150, 54, 16],
        "Cancel",
    );
    b.finish()
}

fn build_disconnect_template() -> Vec<u8> {
    let mut b = TemplateBuilder::new("Disconnect Network Drives", 288, 172);
    b.control(
        CLASS_STATIC,
        IDC_LABEL_PRIMARY,
        SS_NOPREFIX,
        [10, 10, 268, 14],
        "Select a network drive to disconnect:",
    );
    b.control(
        CLASS_LISTBOX,
        IDC_DRIVE_LIST,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS,
        [10, 28, 268, 114],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [164, 148, 54, 16],
        "OK",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP,
        [224, 148, 54, 16],
        "Cancel",
    );
    b.finish()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPhase {
    Init,
    Open,
    Confirming,
    Closed,
}

enum DialogMode {
    Connect {
        drives: Vec<String>,
        initial_remote: Option<String>,
        ro_path: bool,
    },
    Disconnect {
        entries: Vec<DisconnectEntry>,
    },
}

enum ConfirmedChoice {
    Connect { local: String, remote: String },
    Disconnect(usize),
}

struct NetDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    list_win: RefCell<Option<Arc<window::Window>>>,
    edit_win: RefCell<Option<Arc<window::Window>>>,
    ok_win: RefCell<Option<Arc<window::Window>>>,
    cancel_win: RefCell<Option<Arc<window::Window>>>,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    confirmed: Cell<bool>,
    error: Cell<DWORD>,
    owner_hwnd: HWND,
    original_owner: Option<Arc<window::Window>>,
    rows: Vec<String>,
    mode: DialogMode,
    choice: RefCell<Option<ConfirmedChoice>>,
}

static NEXT_DIALOG_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_NET_DLGS: RefCell<Vec<Rc<NetDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct DialogSessionGuard(usize);

impl Drop for DialogSessionGuard {
    fn drop(&mut self) {
        ACTIVE_NET_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl NetDialogSession {
    fn has_edit(&self) -> bool {
        matches!(self.mode, DialogMode::Connect { .. })
    }

    fn disarm(&self) {
        if self.phase.replace(DialogPhase::Closed) != DialogPhase::Closed {
            self.confirmed.set(false);
            *self.choice.borrow_mut() = None;
        }
    }

    unsafe fn cancel(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
        } else if !self.ended_by_us.get() {
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
        }
    }

    unsafe fn fail(&self, hwnd: HWND, code: DWORD) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
            self.error.set(code);
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, -1);
        } else if !self.ended_by_us.get() {
            self.error.set(code);
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, -1);
        }
    }

    fn verify_dialog_live(&self, hwnd: HWND) -> Option<Arc<window::Window>> {
        if hwnd.is_null() || self.hwnd.get() != hwnd as usize {
            return None;
        }
        let expected_dlg = self.dlg_win.borrow().clone()?;
        let live_dlg = window::get(hwnd as usize)?;
        if !Arc::ptr_eq(&live_dlg, &expected_dlg) || live_dlg.tid != thread_id() {
            return None;
        }
        let d = live_dlg.data();
        if d.destroying || d.wndproc != user32::WNDPROC_HANDLE_DEF_DLG_W {
            return None;
        }
        drop(d);
        Some(live_dlg)
    }

    fn dialog_is_visible(&self, hwnd: HWND) -> bool {
        self.verify_dialog_live(hwnd)
            .is_some_and(|w| w.data().visible)
    }

    unsafe fn verify_listbox(&self, hwnd: HWND) -> Option<HWND> {
        self.verify_dialog_live(hwnd)?;
        let expected_list = self.list_win.borrow().clone()?;
        let list_hwnd = dialog::GetDlgItem(hwnd, IDC_DRIVE_LIST);
        if list_hwnd.is_null() || list_hwnd as usize != expected_list.hwnd {
            return None;
        }
        let live_list = window::get(list_hwnd as usize)?;
        if !Arc::ptr_eq(&live_list, &expected_list)
            || live_list.tid != thread_id()
            || !live_list.class.system
            || !live_list.class.name.eq_ignore_ascii_case("ListBox")
        {
            return None;
        }
        let d = live_list.data();
        if d.parent != hwnd as usize
            || d.id != IDC_DRIVE_LIST as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_DEFAULT_CTRL
        {
            return None;
        }
        Some(list_hwnd)
    }

    unsafe fn verify_edit(&self, hwnd: HWND) -> Option<Arc<window::Window>> {
        self.verify_dialog_live(hwnd)?;
        let expected_edit = self.edit_win.borrow().clone()?;
        let edit_hwnd = dialog::GetDlgItem(hwnd, IDC_REMOTE_EDIT);
        if edit_hwnd.is_null() || edit_hwnd as usize != expected_edit.hwnd {
            return None;
        }
        let live_edit = window::get(edit_hwnd as usize)?;
        if !Arc::ptr_eq(&live_edit, &expected_edit)
            || live_edit.tid != thread_id()
            || !live_edit.class.system
            || !live_edit.class.name.eq_ignore_ascii_case("Edit")
        {
            return None;
        }
        let d = live_edit.data();
        if d.parent != hwnd as usize
            || d.id != IDC_REMOTE_EDIT as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_EDIT
        {
            return None;
        }
        drop(d);
        Some(live_edit)
    }

    unsafe fn verify_button(
        &self,
        hwnd: HWND,
        id: i32,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_dialog_live(hwnd)?;
        let expected = slot.borrow().clone()?;
        let btn_hwnd = dialog::GetDlgItem(hwnd, id);
        if btn_hwnd.is_null() || btn_hwnd as usize != expected.hwnd {
            return None;
        }
        let live = window::get(btn_hwnd as usize)?;
        if !Arc::ptr_eq(&live, &expected)
            || live.tid != thread_id()
            || !live.class.system
            || !live.class.name.eq_ignore_ascii_case("Button")
        {
            return None;
        }
        let d = live.data();
        if d.parent != hwnd as usize
            || d.id != id as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_BUTTON
        {
            return None;
        }
        Some(btn_hwnd)
    }

    unsafe fn verify_ok_button(&self, hwnd: HWND) -> Option<HWND> {
        self.verify_button(hwnd, IDOK, &self.ok_win)
    }

    unsafe fn verify_cancel_button(&self, hwnd: HWND) -> Option<HWND> {
        self.verify_button(hwnd, IDCANCEL, &self.cancel_win)
    }

    unsafe fn verify_all_controls(&self, hwnd: HWND) -> Option<HWND> {
        let list_hwnd = self.verify_listbox(hwnd)?;
        self.verify_ok_button(hwnd)?;
        self.verify_cancel_button(hwnd)?;
        if self.has_edit() {
            let edit_win = self.verify_edit(hwnd)?;
            if let DialogMode::Connect {
                initial_remote: Some(ref expected),
                ro_path: true,
                ..
            } = self.mode
            {
                let d = edit_win.data();
                if (d.style & controls::ES_READONLY) == 0 {
                    return None;
                }
                if String::from_utf16_lossy(&d.text) != *expected {
                    return None;
                }
            }
        }
        Some(list_hwnd)
    }

    unsafe fn confirm(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Confirming || self.verify_all_controls(hwnd).is_none() {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        }
        let count = dialog::SendDlgItemMessageW(hwnd, IDC_DRIVE_LIST, LB_GETCOUNT, 0, 0);
        if self.phase.get() != DialogPhase::Confirming || self.hwnd.get() != hwnd as usize {
            return;
        }
        if self.verify_all_controls(hwnd).is_none() {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        }
        let sel = dialog::SendDlgItemMessageW(hwnd, IDC_DRIVE_LIST, LB_GETCURSEL, 0, 0);
        if self.phase.get() != DialogPhase::Confirming || self.hwnd.get() != hwnd as usize {
            return;
        }
        let Some(list_hwnd) = self.verify_all_controls(hwnd) else {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        };
        if !controls::list_rows_match(list_hwnd as usize, &self.rows)
            || !self.dialog_is_visible(hwnd)
            || count != self.rows.len() as isize
            || sel < 0
            || (sel as usize) >= self.rows.len()
        {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        }
        if let Err(code) = revalidate_owner(self.owner_hwnd, self.original_owner.as_ref()) {
            self.fail(hwnd, code);
            return;
        }

        let sel_idx = sel as usize;
        let confirmed_choice = match &self.mode {
            DialogMode::Connect {
                drives,
                initial_remote,
                ro_path,
            } => {
                let Some(edit_win) = self.verify_edit(hwnd) else {
                    self.fail(hwnd, err::ERROR_INVALID_DATA);
                    return;
                };
                let (style, raw_remote) = {
                    let d = edit_win.data();
                    (d.style, String::from_utf16_lossy(&d.text))
                };
                if *ro_path
                    && ((style & controls::ES_READONLY) == 0
                        || initial_remote.as_deref() != Some(raw_remote.as_str()))
                {
                    self.fail(hwnd, err::ERROR_INVALID_DATA);
                    return;
                }
                let remote = match validate_unc_disk_remote(&raw_remote) {
                    Ok(r) => r,
                    Err(code) => {
                        self.fail(hwnd, code);
                        return;
                    }
                };
                let local = &drives[sel_idx];
                let conflict = {
                    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
                    if state.active.contains_key(local) {
                        Some(WN_ALREADY_CONNECTED)
                    } else if state
                        .remembered
                        .get(local)
                        .is_some_and(|saved| !saved.remote_name.eq_ignore_ascii_case(&remote))
                    {
                        Some(WN_DEVICE_ALREADY_REMEMBERED)
                    } else {
                        None
                    }
                };
                if let Some(code) = conflict {
                    self.fail(hwnd, code);
                    return;
                }
                ConfirmedChoice::Connect {
                    local: local.clone(),
                    remote,
                }
            }
            DialogMode::Disconnect { entries } => {
                let entry = &entries[sel_idx];
                let conflict = {
                    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
                    match state.active.get(&entry.local) {
                        Some(current)
                            if current.resource_type == RESOURCETYPE_DISK
                                && Arc::ptr_eq(&current.lifetime, &entry.lifetime) => None,
                        None if state.remembered.contains_key(&entry.local) => Some(WN_CONNECTION_CLOSED),
                        _ => Some(WN_NOT_CONNECTED),
                    }
                };
                if let Some(code) = conflict {
                    self.fail(hwnd, code);
                    return;
                }
                ConfirmedChoice::Disconnect(sel_idx)
            }
        };

        *self.choice.borrow_mut() = Some(confirmed_choice);
        self.phase.set(DialogPhase::Closed);
        self.confirmed.set(true);
        self.ended_by_us.set(true);
        dialog::EndDialog(hwnd, IDOK as isize);
    }
}

unsafe extern "win64" fn net_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_NET_DLGS.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0 && s.phase.get() == DialogPhase::Init)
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
            let Some(dlg_win) = window::get(hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEF_DLG_W
            }) else {
                session.disarm();
                return 1;
            };
            session.hwnd.set(hwnd as usize);
            *session.dlg_win.borrow_mut() = Some(dlg_win);

            let list_hwnd = dialog::GetDlgItem(hwnd, IDC_DRIVE_LIST);
            let Some(list_win) = window::get(list_hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && w.class.system
                    && w.class.name.eq_ignore_ascii_case("ListBox")
                    && d.parent == hwnd as usize
                    && d.id == IDC_DRIVE_LIST as usize
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEFAULT_CTRL
            }) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            *session.list_win.borrow_mut() = Some(list_win);

            if session.has_edit() {
                let edit_hwnd = dialog::GetDlgItem(hwnd, IDC_REMOTE_EDIT);
                let Some(edit_win) = window::get(edit_hwnd as usize).filter(|w| {
                    let d = w.data();
                    w.tid == thread_id()
                        && w.class.system
                        && w.class.name.eq_ignore_ascii_case("Edit")
                        && d.parent == hwnd as usize
                        && d.id == IDC_REMOTE_EDIT as usize
                        && !d.destroying
                        && d.wndproc == user32::WNDPROC_HANDLE_EDIT
                }) else {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                };
                if interactive() && !edit_win.data().native_control {
                    session.fail(hwnd, WN_NOT_SUPPORTED);
                    return 1;
                }
                *session.edit_win.borrow_mut() = Some(edit_win);
            }

            let ok_hwnd = dialog::GetDlgItem(hwnd, IDOK);
            let Some(ok_win) = window::get(ok_hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && w.class.system
                    && w.class.name.eq_ignore_ascii_case("Button")
                    && d.parent == hwnd as usize
                    && d.id == IDOK as usize
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_BUTTON
            }) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            if interactive() && !ok_win.data().native_control {
                session.fail(hwnd, WN_NOT_SUPPORTED);
                return 1;
            }
            *session.ok_win.borrow_mut() = Some(ok_win);

            let cancel_hwnd = dialog::GetDlgItem(hwnd, IDCANCEL);
            let Some(cancel_win) = window::get(cancel_hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && w.class.system
                    && w.class.name.eq_ignore_ascii_case("Button")
                    && d.parent == hwnd as usize
                    && d.id == IDCANCEL as usize
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_BUTTON
            }) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            if interactive() && !cancel_win.data().native_control {
                session.fail(hwnd, WN_NOT_SUPPORTED);
                return 1;
            }
            *session.cancel_win.borrow_mut() = Some(cancel_win);

            for (index, row) in session.rows.iter().enumerate() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_all_controls(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                let wide = to_wide_z(row);
                let added = dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_DRIVE_LIST,
                    LB_ADDSTRING,
                    0,
                    wide.as_ptr() as LPARAM,
                );
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if added != index as isize || session.verify_all_controls(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            if !session.rows.is_empty() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_all_controls(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                dialog::SendDlgItemMessageW(hwnd, IDC_DRIVE_LIST, LB_SETCURSEL, 0, 0);
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_all_controls(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            let focus_target = match &session.mode {
                DialogMode::Connect { ro_path: false, .. } => {
                    session.verify_edit(hwnd).map(|w| w.hwnd as HWND)
                }
                _ => session.verify_listbox(hwnd),
            };
            let Some(focus_hwnd) = focus_target else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            input::SetFocus(focus_hwnd);
            if session.phase.get() != DialogPhase::Init {
                return 1;
            }
            let Some(list_hwnd) = session.verify_all_controls(hwnd) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            if !controls::list_rows_match(list_hwnd as usize, &session.rows) {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            }
            if let Err(code) = revalidate_owner(session.owner_hwnd, session.original_owner.as_ref())
            {
                session.fail(hwnd, code);
                return 1;
            }
            session.phase.set(DialogPhase::Open);
            0
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            match (id, notify) {
                (IDOK, 0) => {
                    let Some(target) = session.verify_ok_button(hwnd) else {
                        if session.phase.get() == DialogPhase::Open {
                            session.fail(hwnd, err::ERROR_INVALID_DATA);
                        }
                        return 1;
                    };
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if window::IsWindowEnabled(target) == FALSE
                        || session.phase.get() != DialogPhase::Open
                        || !session.dialog_is_visible(hwnd)
                    {
                        return 1;
                    }
                    session.phase.set(DialogPhase::Confirming);
                    session.confirm(hwnd);
                    1
                }
                (IDCANCEL, 0) => {
                    if lp != 0
                        && session
                            .verify_cancel_button(hwnd)
                            .is_none_or(|target| lp as HWND != target)
                    {
                        return 1;
                    }
                    session.cancel(hwnd);
                    1
                }
                _ => 0,
            }
        }
        wm::SHOWWINDOW => {
            if wp == 0 && session.phase.get() != DialogPhase::Closed {
                session.cancel(hwnd);
            }
            0
        }
        wm::WINDOWPOSCHANGING | wm::WINDOWPOSCHANGED => {
            if lp != 0
                && session.phase.get() != DialogPhase::Closed
                && span_readable(lp as usize, size_of::<window::WINDOWPOS>())
            {
                let wpos = ptr::read_unaligned(lp as *const window::WINDOWPOS);
                if (wpos.flags & window::SWP_HIDEWINDOW) != 0 {
                    session.cancel(hwnd);
                }
            }
            0
        }
        wm::CLOSE => {
            session.cancel(hwnd);
            1
        }
        wm::DESTROY => {
            session.disarm();
            0
        }
        wm::NCDESTROY => {
            session.disarm();
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

unsafe fn run_modal_dialog(
    owner: HWND,
    original_owner: Option<Arc<window::Window>>,
    template: &[u8],
    rows: Vec<String>,
    mode: DialogMode,
) -> Result<(Rc<NetDialogSession>, DWORD), DWORD> {
    let token = NEXT_DIALOG_TOKEN.fetch_add(1, Ordering::Relaxed);
    let dlg_session = Rc::new(NetDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        list_win: RefCell::new(None),
        edit_win: RefCell::new(None),
        ok_win: RefCell::new(None),
        cancel_win: RefCell::new(None),
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        confirmed: Cell::new(false),
        error: Cell::new(0),
        owner_hwnd: owner,
        original_owner,
        rows,
        mode,
        choice: RefCell::new(None),
    });

    ACTIVE_NET_DLGS.with(|stack| stack.borrow_mut().push(dlg_session.clone()));
    let _dlg_guard = DialogSessionGuard(token);

    let saved_last_error = last_error();
    set_last_error(0);
    let proc = user32::register_typed_host_wndproc(net_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        ptr::null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );

    if let Err(code) = revalidate_owner(owner, dlg_session.original_owner.as_ref()) {
        return Err(finish_wnet(code));
    }
    let dlg_err = dlg_session.error.get();
    if dlg_err != 0 {
        return Err(finish_wnet(dlg_err));
    }
    if res == -1 {
        let le = last_error();
        return Err(finish_wnet(if le != 0 { le } else { WN_NOT_SUPPORTED }));
    }
    if res == IDCANCEL as isize && dlg_session.ended_by_us.get() {
        set_last_error(saved_last_error);
        return Err(DIALOG_CANCELLED);
    }
    if res != IDOK as isize || !dlg_session.confirmed.get() || !dlg_session.ended_by_us.get() {
        return Err(finish_wnet(err::ERROR_INVALID_DATA));
    }

    Ok((dlg_session, saved_last_error))
}

unsafe fn run_connect_dialog(
    owner: HWND,
    original_owner: Option<Arc<window::Window>>,
    initial_remote: Option<String>,
    ro_path: bool,
    persist: bool,
    dev_num_out: Option<(OutputSpan, *mut DWORD)>,
) -> DWORD {
    let drives = collect_free_drives(if ro_path {
        initial_remote.as_deref()
    } else {
        None
    });
    if drives.is_empty() {
        return finish_wnet(WN_NO_MORE_DEVICES);
    }
    if !interactive() && !user32::misc::has_modal_driver() {
        return finish_wnet(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let template = build_connect_template(initial_remote.as_deref().unwrap_or(""), ro_path);
    let rows = drives.clone();
    let mode = DialogMode::Connect {
        drives,
        initial_remote,
        ro_path,
    };

    let (dlg_session, saved_last_error) =
        match run_modal_dialog(owner, original_owner, &template, rows, mode) {
            Ok(pair) => pair,
            Err(code) => return code,
        };

    let choice = dlg_session.choice.borrow_mut().take();
    let Some(ConfirmedChoice::Connect { local, remote }) = choice else {
        return finish_wnet(err::ERROR_INVALID_DATA);
    };
    let Some((dev_num, RESOURCETYPE_DISK)) = local_device_number(&local) else {
        return finish_wnet(err::ERROR_INVALID_DATA);
    };

    if let Some((span, _)) = dev_num_out.as_ref() {
        if !span.publish(None, || {}) {
            return finish_wnet(WN_BAD_POINTER);
        }
    }

    let validate_err = Cell::new(0u32);
    let result = super::dialog_add(owner, &local, &remote, persist, || {
        if let Err(code) = revalidate_owner(owner, dlg_session.original_owner.as_ref()) {
            validate_err.set(code);
            return false;
        }
        if let Some((span, _)) = dev_num_out.as_ref() {
            if !span.publish(None, || {}) {
                validate_err.set(WN_BAD_POINTER);
                return false;
            }
        }
        true
    });
    let lifetime = match result {
        Ok(lifetime) => lifetime,
        Err(rc) => {
            let code = validate_err.get();
            return finish_wnet(if code != 0 { code } else { rc });
        }
    };

    // POST notifications can replace the mapping (even with identical text)
    // or destroy the owner. Only report the drive we actually connected.
    if let Err(code) = revalidate_owner(owner, dlg_session.original_owner.as_ref()) {
        return finish_wnet(code);
    }
    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.active.get(&local).is_some_and(|c| Arc::ptr_eq(&c.lifetime, &lifetime)) {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    if let Some((span, dev_num_ptr)) = dev_num_out {
        if !span.publish(None, || ptr::write_unaligned(dev_num_ptr, dev_num)) {
            return finish_wnet(WN_BAD_POINTER);
        }
    }
    drop(state);

    set_last_error(saved_last_error);
    WN_SUCCESS
}

// ---------------------------------------------------------------------------
// Entry points wired by mpr.rs
// ---------------------------------------------------------------------------

pub(super) unsafe fn connect(owner: HWND, kind: DWORD) -> DWORD {
    if IN_NET_DIALOG.replace(true) {
        return finish_wnet(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    if let Err(code) = validate_resource_type(kind) {
        return finish_wnet(code);
    }
    let original_owner = match validate_owner(owner) {
        Ok(w) => w,
        Err(code) => return finish_wnet(code),
    };

    run_connect_dialog(owner, original_owner, None, false, false, None)
}

pub(super) unsafe fn connect1(packet: LPVOID, wide: bool) -> DWORD {
    if IN_NET_DIALOG.replace(true) {
        return finish_wnet(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    if packet.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(raw) = guest::read::<CONNECTDLGSTRUCT_SIZE>(packet.cast()) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let cb_structure = read_u32(&raw, 0);
    if cb_structure as usize != CONNECTDLGSTRUCT_SIZE {
        return finish_wnet(WN_BAD_VALUE);
    }

    let Some(dev_num_addr) = (packet as usize).checked_add(CONNECTDLG_DEV_NUM_OFFSET) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let Some(dev_num_span) =
        OutputSpan::capture(dev_num_addr, size_of::<DWORD>(), writable_span)
    else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let dev_num_ptr = dev_num_addr as *mut DWORD;

    let owner = read_usize(&raw, 8) as HWND;
    let conn_res_ptr = read_usize(&raw, 16);
    let flags = read_u32(&raw, 24);

    if (flags & !CONNDLG_KNOWN_MASK) != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if (flags & (CONNDLG_PERSIST | CONNDLG_NOT_PERSIST)) == (CONNDLG_PERSIST | CONNDLG_NOT_PERSIST)
    {
        return finish_wnet(WN_BAD_VALUE);
    }
    if (flags & (CONNDLG_RO_PATH | CONNDLG_USE_MRU)) == (CONNDLG_RO_PATH | CONNDLG_USE_MRU) {
        return finish_wnet(WN_BAD_VALUE);
    }

    if conn_res_ptr == 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(nr_raw) = guest::read::<NETRESOURCE_SIZE>(conn_res_ptr as *const u8) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let res_type = read_u32(&nr_raw, 4);
    if let Err(code) = validate_resource_type(res_type) {
        return finish_wnet(code);
    }

    let remote_ptr = read_usize(&nr_raw, 24);
    let initial_remote = match read_optional_net_str(remote_ptr, wide) {
        Ok(opt) => opt,
        Err(code) => return finish_wnet(code),
    };

    let ro_path = (flags & CONNDLG_RO_PATH) != 0;
    let validated_remote = match initial_remote {
        Some(s) if !s.is_empty() => {
            if ro_path {
                match validate_unc_disk_remote(&s) {
                    Ok(valid) => Some(valid),
                    Err(code) => return finish_wnet(code),
                }
            } else if s.chars().any(char::is_control)
                || s.starts_with('\u{ffff}')
                || s.encode_utf16().count() > MAX_DIALOG_STR_CCH
            {
                return finish_wnet(WN_BAD_VALUE);
            } else {
                Some(s)
            }
        }
        _ if ro_path => return finish_wnet(WN_BAD_VALUE),
        _ => None,
    };

    let original_owner = match validate_owner(owner) {
        Ok(w) => w,
        Err(code) => return finish_wnet(code),
    };

    let persist = (flags & CONNDLG_PERSIST) != 0;
    run_connect_dialog(
        owner,
        original_owner,
        validated_remote,
        ro_path,
        persist,
        Some((dev_num_span, dev_num_ptr)),
    )
}

pub(super) unsafe fn disconnect(owner: HWND, kind: DWORD) -> DWORD {
    if IN_NET_DIALOG.replace(true) {
        return finish_wnet(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    if let Err(code) = validate_resource_type(kind) {
        return finish_wnet(code);
    }
    let original_owner = match validate_owner(owner) {
        Ok(w) => w,
        Err(code) => return finish_wnet(code),
    };

    let entries = collect_live_disk_drives();
    if entries.is_empty() {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    if !interactive() && !user32::misc::has_modal_driver() {
        return finish_wnet(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let template = build_disconnect_template();
    let rows: Vec<String> = entries.iter().map(|e| e.label.clone()).collect();
    let mode = DialogMode::Disconnect { entries };

    let (dlg_session, saved_last_error) =
        match run_modal_dialog(owner, original_owner, &template, rows, mode) {
            Ok(pair) => pair,
            Err(code) => return code,
        };

    let choice = dlg_session.choice.borrow_mut().take();
    let Some(ConfirmedChoice::Disconnect(sel_idx)) = choice else {
        return finish_wnet(err::ERROR_INVALID_DATA);
    };
    let DialogMode::Disconnect { ref entries } = dlg_session.mode else {
        return finish_wnet(err::ERROR_INVALID_DATA);
    };
    let entry = &entries[sel_idx];

    let validate_err = Cell::new(0u32);
    let rc = super::dialog_cancel(&entry.local, &entry.lifetime, CONNECT_UPDATE_PROFILE, || {
        if let Err(code) = revalidate_owner(owner, dlg_session.original_owner.as_ref()) {
            validate_err.set(code);
            return false;
        }
        true
    });
    if rc != WN_SUCCESS {
        let code = validate_err.get();
        return finish_wnet(if code != 0 { code } else { rc });
    }

    set_last_error(saved_last_error);
    WN_SUCCESS
}

// winnetwk.h: DISCDLGSTRUCT supplies the target. Unlike the drive picker,
// WNetDisconnectDialog1 attempts a non-forced disconnect first. Only an
// ERROR_OPEN_FILES result requires confirmation; guest disk mappings have
// no file transport and never have outstanding remote file handles.
pub(super) unsafe fn disconnect1(packet: LPVOID, wide: bool) -> DWORD {
    const DISC_NO_FORCE: DWORD = 0x40;
    if IN_NET_DIALOG.replace(true) {
        return finish_wnet(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;
    let Ok(raw) = guest::read::<40>(packet.cast()) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let flags = read_u32(&raw, 32);
    if read_u32(&raw, 0) != 40 || flags & !(CONNECT_UPDATE_PROFILE | DISC_NO_FORCE) != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    let owner = read_usize(&raw, 8) as HWND;
    let original = match validate_owner(owner) {
        Ok(w) => w,
        Err(code) => return finish_wnet(code),
    };
    let local = read_usize(&raw, 16);
    let remote = read_usize(&raw, 24);
    let target = match read_optional_net_str(if local != 0 { local } else { remote }, wide) {
        Ok(Some(name)) => name,
        Ok(None) => return finish_wnet(WN_BAD_VALUE),
        Err(code) => return finish_wnet(code),
    };
    if local != 0 {
        if !is_valid_drive_device(&target) {
            return finish_wnet(WN_BAD_LOCALNAME);
        }
    } else if flags & CONNECT_UPDATE_PROFILE != 0 {
        return finish_wnet(WN_BAD_VALUE);
    } else if validate_unc_disk_remote(&target).is_err() {
        return finish_wnet(WN_BAD_NETNAME);
    }
    let key = canonical_key(&target);
    let lifetime = {
        let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = state.active.get(&key) else {
            return finish_wnet(WN_NOT_CONNECTED);
        };
        if conn.resource_type != RESOURCETYPE_DISK || conn.use_count != 1 {
            return finish_wnet(WN_NOT_SUPPORTED);
        }
        conn.lifetime.clone()
    };
    finish_wnet(super::dialog_cancel(&target, &lifetime, flags & CONNECT_UPDATE_PROFILE, || {
        revalidate_owner(owner, original.as_ref()).is_ok()
    }))
}
