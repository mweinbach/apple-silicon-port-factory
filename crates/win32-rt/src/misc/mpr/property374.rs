//! Verified Win64 `mpr.dll!WNetPropertyDialogA` implementation presenting a
//! genuine guest-local modal interactive read-only Network Properties dialog
//! for live mapped drives and live deviceless UNC connections.
//!
//! # Verified static Win64 ABI & behavioral evidence
//! - Retail Windows 10 x64 `mpr.dll` (`SHA-256
//!   0dba272d925a1989a420709524fa91a086f2ac98250494383ac6e9591a753558`,
//!   ordinal `#71`, RVA `0xe1f0`) and retail Windows 11 x64 `mpr.dll` (`SHA-256
//!   91822b23346e911c0ce964aa754112a3443b7984814a944860a3bb2dfe550dab`,
//!   ordinal `#73`, RVA `0x11b80`):
//!   - Signature:
//!     `DWORD WINAPI WNetPropertyDialogA(HWND hwndParent, DWORD iButtonDlg,
//!       DWORD nPropSel, LPSTR lpszName, DWORD nType)`
//!   - Converts `lpszName` from ANSI to Unicode (`InputParmsToUnicode("S")`),
//!     forwards all 5 parameters (`rcx`, `edx`, `r8d`, `r9`, `[rsp+0x28]`) to
//!     `WNetPropertyDialogW`, calls `SetLastError(rc)` only when `rc != 0`, and
//!     returns `rc`.
//! - `npapi.h` / Microsoft Learn (`NPPropertyDialog`, `NPGetPropertyText`):
//!   - `nType` must be `WNTYPE_FILE` (`2`).
//!   - `nPropSel` must be `WNPS_FILE` (`0`), `WNPS_DIR` (`1`), or `WNPS_MULT` (`2`).
//!   - Valid File Manager button slots are `1..=6` for `WNPS_FILE`/`WNPS_DIR`
//!     and `11..=16` for `WNPS_MULT`. Button `1` (single) and button `11`
//!     (multi) match the `"Network..."` button advertised by `WNetGetPropertyTextA`
//!     and `WNNC_DLG_PROPERTYDIALOG` (`0x20`) in `WNetGetCapabilities(WNNC_DIALOG)`.
//!
//! # Scope and invariants
//! - Operates strictly on live `RESOURCETYPE_DISK` mapped drives and live
//!   deviceless UNC connections in guest-local `mpr_state().active`.
//! - Zero host filesystem queries, zero network I/O, zero credentials,
//!   passwords, or host user accounts.
//! - Presents a genuine modal interactive read-only Win32 dialog via
//!   `DialogBoxIndirectParamW` (`IDC_PROP_SUMMARY` static header,
//!   `IDC_PROP_DETAILS` read-only `ListBox`, `IDOK`, `IDCANCEL`).
//! - Zero headless auto-acceptance and zero simulated cancellation: refuses
//!   headless execution without a live interactive window station or an active
//!   guest Win32 hook driver with `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION`
//!   (`1459`).
//! - Revalidates owner window identity/thread/callback and every live drive/UNC
//!   connection across modal callbacks (in `WM_INITDIALOG`, on `IDOK`
//!   confirmation, and after `DialogBoxIndirectParamW` returns).

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::metadata::{
    classify_property_button, read_guest_ansi_name, resolve_property_targets, ResolvedNetworkDisk,
    WNPS_DIR, WNPS_FILE, WNPS_MULT, WNTYPE_FILE,
};
use super::*;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threadpool::valid_callback;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::err;
use crate::user32::{self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM};

pub(super) const ERROR_BUSY: DWORD = 170;
const ERROR_WINDOW_OF_OTHER_THREAD: DWORD = 1408;
pub(super) const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: DWORD = 1459;

// `user32::dialog::TemplateCursor` caps template strings at 4096 code units incl. NUL.
pub(super) const MAX_DIALOG_STR_CCH: usize = 4095;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;
const LBS_NOTIFY: u32 = 0x0000_0001;
const LBS_USETABSTOPS: u32 = 0x0000_0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;

const LB_ADDSTRING: u32 = 0x0180;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCOUNT: u32 = 0x018B;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_PROP_SUMMARY: i32 = 0x0401;
const IDC_PROP_DETAILS: i32 = 0x0402;

// ---------------------------------------------------------------------------
// Reentrancy, interactive/hook driver, owner, and live target helpers
// ---------------------------------------------------------------------------

thread_local! {
    static IN_PROPERTY_DIALOG: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_PROPERTY_DIALOG.set(false);
    }
}

pub(super) fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

pub(super) fn span_readable(addr: usize, len: usize) -> bool {
    len == 0 || (addr != 0 && inaccessible(addr, len, false).is_none())
}

pub(super) unsafe fn validate_owner(owner: HWND) -> Result<Option<Arc<window::Window>>, DWORD> {
    if owner.is_null() {
        return Ok(None);
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(WN_BAD_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    let d = w.data();
    if d.destroying {
        return Err(WN_BAD_HANDLE);
    }
    let wndproc = d.wndproc;
    if wndproc != 0 && user32::resolve_typed_wndproc(wndproc).is_none() && !valid_callback(wndproc)
    {
        return Err(WN_BAD_HANDLE);
    }
    drop(d);
    Ok(Some(w))
}

pub(super) unsafe fn revalidate_owner(
    owner: HWND,
    original: Option<&Arc<window::Window>>,
) -> Result<(), DWORD> {
    match (original, validate_owner(owner)) {
        (None, Ok(None)) => Ok(()),
        (Some(before), Ok(Some(after))) if Arc::ptr_eq(before, &after) => Ok(()),
        (_, Err(code)) => Err(code),
        _ => Err(WN_BAD_HANDLE),
    }
}

fn revalidate_targets(targets: &[ResolvedNetworkDisk]) -> Result<(), DWORD> {
    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    for target in targets {
        let Some(current) = state.active.get(&target.canonical_key) else {
            return Err(if state.remembered.contains_key(&target.canonical_key) {
                WN_CONNECTION_CLOSED
            } else {
                WN_NOT_CONNECTED
            });
        };
        if !Arc::ptr_eq(&current.lifetime, &target.lifetime) {
            return Err(WN_NOT_CONNECTED);
        }
    }
    Ok(())
}

pub(super) fn sanitize_dialog_text(raw: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_units));
    let mut units = 0usize;
    for ch in raw.chars() {
        let out_ch = if ch == '\t' {
            '\t'
        } else if ch.is_control() {
            ' '
        } else {
            ch
        };
        let need = out_ch.len_utf16();
        if units + need > max_units {
            break;
        }
        out.push(out_ch);
        units += need;
    }
    out
}

fn dialog_caption_and_summary(
    n_prop_sel: DWORD,
    targets: &[ResolvedNetworkDisk],
) -> (&'static str, String) {
    let provider = targets
        .first()
        .map(|t| t.provider.as_str())
        .unwrap_or("Microsoft Windows Network");
    match n_prop_sel {
        WNPS_FILE => (
            "Network File Properties",
            sanitize_dialog_text(
                &format!("Network File - {provider} (Connected, Read-Only)"),
                MAX_DIALOG_STR_CCH,
            ),
        ),
        WNPS_DIR => (
            "Network Directory Properties",
            sanitize_dialog_text(
                &format!("Network Directory - {provider} (Connected, Read-Only)"),
                MAX_DIALOG_STR_CCH,
            ),
        ),
        _ => (
            "Network Selection Properties",
            sanitize_dialog_text(
                &format!(
                    "Network Selection ({} items) - {provider} (Connected, Read-Only)",
                    targets.len()
                ),
                MAX_DIALOG_STR_CCH,
            ),
        ),
    }
}

fn build_property_rows(n_prop_sel: DWORD, targets: &[ResolvedNetworkDisk]) -> Vec<String> {
    let mut rows = Vec::new();
    if n_prop_sel != WNPS_MULT {
        if let Some(item) = targets.first() {
            let local_disp = item.local_name.as_deref().unwrap_or("(None)");
            rows.push(sanitize_dialog_text(
                &format!("Path:\t{}", item.input_path),
                MAX_DIALOG_STR_CCH,
            ));
            rows.push(sanitize_dialog_text(
                &format!("Local Device:\t{local_disp}"),
                MAX_DIALOG_STR_CCH,
            ));
            rows.push(sanitize_dialog_text(
                &format!("Remote Share:\t{}", item.remote_name),
                MAX_DIALOG_STR_CCH,
            ));
            rows.push(sanitize_dialog_text(
                &format!("Provider:\t{}", item.provider),
                MAX_DIALOG_STR_CCH,
            ));
            rows.push("Resource Type:\tDisk".to_string());
            rows.push("Status:\tConnected".to_string());
            if !item.comment.is_empty() {
                rows.push(sanitize_dialog_text(
                    &format!("Comment:\t{}", item.comment),
                    MAX_DIALOG_STR_CCH,
                ));
            }
        }
    } else {
        let provider = targets
            .first()
            .map(|t| t.provider.as_str())
            .unwrap_or("Microsoft Windows Network");
        rows.push(format!("Selection:\t{} network item(s)", targets.len()));
        rows.push(sanitize_dialog_text(
            &format!("Provider:\t{provider}"),
            MAX_DIALOG_STR_CCH,
        ));
        rows.push("Resource Type:\tDisk".to_string());
        rows.push("Status:\tConnected".to_string());
        for (idx, item) in targets.iter().enumerate() {
            let local_disp = item.local_name.as_deref().unwrap_or("UNC");
            rows.push(sanitize_dialog_text(
                &format!(
                    "Item {}:\t{} -> {} ({local_disp})",
                    idx + 1,
                    item.input_path,
                    item.remote_name
                ),
                MAX_DIALOG_STR_CCH,
            ));
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// Dialog template builder and genuine Win32 modal Network Properties dialog
// ---------------------------------------------------------------------------

pub(super) struct TemplateBuilder {
    bytes: Vec<u8>,
    count: u16,
}

impl TemplateBuilder {
    // Omit WS_VISIBLE so DialogBoxIndirectParamW completes WM_INITDIALOG before
    // ShowWindow emits WM_SHOWWINDOW.
    pub(super) fn new(title: &str, width: u16, height: u16) -> Self {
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
        builder.push_wide_z_bounded(title, MAX_DIALOG_STR_CCH);
        builder
    }

    fn push_words(&mut self, words: &[u16]) {
        for &w in words {
            self.bytes.extend_from_slice(&w.to_le_bytes());
        }
    }

    fn push_wide_z_bounded(&mut self, text: &str, max_units: usize) {
        let mut emitted = 0usize;
        for ch in text.chars() {
            if ch == '\0' {
                break;
            }
            let need = ch.len_utf16();
            if emitted + need > max_units {
                break;
            }
            let mut buf = [0u16; 2];
            for &u in ch.encode_utf16(&mut buf).iter() {
                self.bytes.extend_from_slice(&u.to_le_bytes());
            }
            emitted += need;
        }
        self.bytes.extend_from_slice(&0u16.to_le_bytes());
    }

    pub(super) fn control(&mut self, class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str) {
        self.bytes.resize((self.bytes.len() + 3) & !3, 0);
        let style = ws::CHILD | ws::VISIBLE | extra_style;
        self.bytes.extend_from_slice(&style.to_le_bytes());
        self.bytes.extend_from_slice(&0u32.to_le_bytes());
        self.push_words(&rect);
        self.push_words(&[id as u16, 0xFFFF, class_atom]);
        let max_units = if title.starts_with('\u{ffff}') {
            self.push_words(&[0x200B]);
            MAX_DIALOG_STR_CCH - 1
        } else {
            MAX_DIALOG_STR_CCH
        };
        self.push_wide_z_bounded(title, max_units);
        self.push_words(&[0]);
        self.count += 1;
        self.bytes[8..10].copy_from_slice(&self.count.to_le_bytes());
    }

    pub(super) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

fn build_property_template(caption: &str, summary: &str) -> Vec<u8> {
    let mut b = TemplateBuilder::new(caption, 288, 172);
    b.control(
        CLASS_STATIC,
        IDC_PROP_SUMMARY,
        SS_NOPREFIX,
        [10, 10, 268, 16],
        summary,
    );
    b.control(
        CLASS_LISTBOX,
        IDC_PROP_DETAILS,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS,
        [10, 30, 268, 112],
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

struct PropertyDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    list_win: RefCell<Option<Arc<window::Window>>>,
    ok_win: RefCell<Option<Arc<window::Window>>>,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    confirmed: Cell<bool>,
    error: Cell<DWORD>,
    owner_hwnd: HWND,
    original_owner: Option<Arc<window::Window>>,
    targets: Vec<ResolvedNetworkDisk>,
    rows: Vec<String>,
}

static NEXT_DIALOG_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_PROPERTY_DLGS: RefCell<Vec<Rc<PropertyDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct DialogSessionGuard(usize);

impl Drop for DialogSessionGuard {
    fn drop(&mut self) {
        ACTIVE_PROPERTY_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl PropertyDialogSession {
    fn disarm(&self) {
        if self.phase.replace(DialogPhase::Closed) != DialogPhase::Closed {
            self.confirmed.set(false);
        }
    }

    unsafe fn cancel(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
        } else if !self.ended_by_us.get() {
            // A prior SW_HIDE disarmed confirmation without ending the dialog;
            // still allow explicit IDCANCEL / WM_CLOSE to exit cleanly.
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

    fn dialog_is_visible(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() || self.hwnd.get() != hwnd as usize {
            return false;
        }
        let Some(expected_dlg) = self.dlg_win.borrow().clone() else {
            return false;
        };
        let Some(live_dlg) = window::get(hwnd as usize) else {
            return false;
        };
        if !Arc::ptr_eq(&live_dlg, &expected_dlg) || live_dlg.tid != thread_id() {
            return false;
        }
        let d = live_dlg.data();
        d.visible && !d.destroying
    }

    unsafe fn verify_listbox(&self, hwnd: HWND) -> Option<HWND> {
        if hwnd.is_null() || self.hwnd.get() != hwnd as usize {
            return None;
        }
        let expected_dlg = self.dlg_win.borrow().clone()?;
        let live_dlg = window::get(hwnd as usize)?;
        if !Arc::ptr_eq(&live_dlg, &expected_dlg)
            || live_dlg.tid != thread_id()
            || live_dlg.data().destroying
        {
            return None;
        }
        let expected_list = self.list_win.borrow().clone()?;
        let list_hwnd = dialog::GetDlgItem(hwnd, IDC_PROP_DETAILS);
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
            || d.id != IDC_PROP_DETAILS as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_DEFAULT_CTRL
        {
            return None;
        }
        Some(list_hwnd)
    }

    unsafe fn verify_ok_button(&self, hwnd: HWND) -> Option<HWND> {
        if hwnd.is_null() || self.hwnd.get() != hwnd as usize {
            return None;
        }
        let expected_ok = self.ok_win.borrow().clone()?;
        let ok_hwnd = dialog::GetDlgItem(hwnd, IDOK);
        if ok_hwnd.is_null() || ok_hwnd as usize != expected_ok.hwnd {
            return None;
        }
        let live_ok = window::get(ok_hwnd as usize)?;
        if !Arc::ptr_eq(&live_ok, &expected_ok)
            || live_ok.tid != thread_id()
            || !live_ok.class.system
            || !live_ok.class.name.eq_ignore_ascii_case("Button")
        {
            return None;
        }
        let d = live_ok.data();
        if d.parent != hwnd as usize
            || d.id != IDOK as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_BUTTON
        {
            return None;
        }
        Some(ok_hwnd)
    }

    unsafe fn confirm(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Confirming || self.verify_listbox(hwnd).is_none() {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        }
        let count = dialog::SendDlgItemMessageW(hwnd, IDC_PROP_DETAILS, LB_GETCOUNT, 0, 0);
        if self.phase.get() != DialogPhase::Confirming || self.hwnd.get() != hwnd as usize {
            return;
        }
        if !self
            .verify_listbox(hwnd)
            .is_some_and(|list| controls::list_rows_match(list as usize, &self.rows))
            || self.verify_ok_button(hwnd).is_none()
            || !self.dialog_is_visible(hwnd)
            || count != self.rows.len() as isize
        {
            self.fail(hwnd, err::ERROR_INVALID_DATA);
            return;
        }
        if let Err(code) = revalidate_owner(self.owner_hwnd, self.original_owner.as_ref()) {
            self.fail(hwnd, code);
            return;
        }
        if let Err(code) = revalidate_targets(&self.targets) {
            self.fail(hwnd, code);
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.confirmed.set(true);
        self.ended_by_us.set(true);
        dialog::EndDialog(hwnd, IDOK as isize);
    }
}

unsafe extern "win64" fn property_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_PROPERTY_DLGS.with(|stack| {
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
            let Some(dlg_win) = window::get(hwnd as usize) else {
                session.disarm();
                return 1;
            };
            session.hwnd.set(hwnd as usize);
            *session.dlg_win.borrow_mut() = Some(dlg_win);

            let list_hwnd = dialog::GetDlgItem(hwnd, IDC_PROP_DETAILS);
            let Some(list_win) = window::get(list_hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && w.class.system
                    && w.class.name.eq_ignore_ascii_case("ListBox")
                    && d.parent == hwnd as usize
                    && d.id == IDC_PROP_DETAILS as usize
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEFAULT_CTRL
            }) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            *session.list_win.borrow_mut() = Some(list_win);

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

            for (index, row) in session.rows.iter().enumerate() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                let wide = to_wide_z(row);
                let added = dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_PROP_DETAILS,
                    LB_ADDSTRING,
                    0,
                    wide.as_ptr() as LPARAM,
                );
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if added != index as isize || session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            if !session.rows.is_empty() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                dialog::SendDlgItemMessageW(hwnd, IDC_PROP_DETAILS, LB_SETCURSEL, 0, 0);
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            let ret = if let Some(ok_target) = session.verify_ok_button(hwnd) {
                input::SetFocus(ok_target);
                0
            } else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            if session.phase.get() != DialogPhase::Init {
                return 1;
            }
            if session.verify_listbox(hwnd).is_none() || session.verify_ok_button(hwnd).is_none() {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            }
            if let Err(code) = revalidate_owner(session.owner_hwnd, session.original_owner.as_ref())
            {
                session.fail(hwnd, code);
                return 1;
            }
            if let Err(code) = revalidate_targets(&session.targets) {
                session.fail(hwnd, code);
                return 1;
            }
            session.phase.set(DialogPhase::Open);
            ret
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
                    let target = dialog::GetDlgItem(hwnd, IDCANCEL);
                    if lp != 0 && lp as HWND != target {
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
                session.disarm();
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
                    session.disarm();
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

// ---------------------------------------------------------------------------
// Exported Win64 entry point: mpr.dll!WNetPropertyDialogA
// ---------------------------------------------------------------------------

/// `mpr.dll!WNetPropertyDialogA` (retail Win10 `#71`, Win11 `#73`):
/// Displays a genuine guest-local modal interactive read-only Network
/// Properties dialog for live mapped drives and live deviceless UNC paths.
pub unsafe extern "win64" fn WNetPropertyDialogA(
    hwnd_parent: HWND,
    i_button_dlg: DWORD,
    n_prop_sel: DWORD,
    lpsz_name: LPSTR,
    n_type: DWORD,
) -> DWORD {
    if IN_PROPERTY_DIALOG.replace(true) {
        return finish_wnet(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    if n_type != WNTYPE_FILE {
        return finish_wnet(WN_NOT_SUPPORTED);
    }
    let has_button = match classify_property_button(n_prop_sel, i_button_dlg) {
        Ok(has) => has,
        Err(code) => return finish_wnet(code),
    };
    let original_owner = match validate_owner(hwnd_parent) {
        Ok(owner) => owner,
        Err(code) => return finish_wnet(code),
    };
    let raw_name = match read_guest_ansi_name(lpsz_name) {
        Ok(name) => name,
        Err(code) => return finish_wnet(code),
    };
    let targets = match resolve_property_targets(n_prop_sel, &raw_name) {
        Ok(list) => list,
        Err(code) => return finish_wnet(code),
    };
    if !has_button {
        return finish_wnet(WN_NOT_SUPPORTED);
    }

    // Zero headless auto-acceptance and zero simulated cancellation: refuse
    // modal UI without an interactive window station or active guest hook driver.
    if !interactive() && !misc::has_modal_driver() {
        return finish_wnet(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let (caption, summary) = dialog_caption_and_summary(n_prop_sel, &targets);
    let rows = build_property_rows(n_prop_sel, &targets);
    let template = build_property_template(caption, &summary);

    let token = NEXT_DIALOG_TOKEN.fetch_add(1, Ordering::Relaxed);
    let dlg_session = Rc::new(PropertyDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        list_win: RefCell::new(None),
        ok_win: RefCell::new(None),
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        confirmed: Cell::new(false),
        error: Cell::new(0),
        owner_hwnd: hwnd_parent,
        original_owner,
        targets,
        rows,
    });

    ACTIVE_PROPERTY_DLGS.with(|stack| stack.borrow_mut().push(dlg_session.clone()));
    let _dlg_guard = DialogSessionGuard(token);

    let saved_last_error = last_error();
    set_last_error(0);
    let proc = user32::register_typed_host_wndproc(property_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        ptr::null_mut(),
        template.as_ptr(),
        hwnd_parent,
        proc,
        token as LPARAM,
    );

    // Destroying an owner also destroys its owned dialog, before a queued
    // confirmation can run. Check the owner even on this modal exit path.
    if let Err(code) = revalidate_owner(hwnd_parent, dlg_session.original_owner.as_ref()) {
        return finish_wnet(code);
    }
    let dlg_err = dlg_session.error.get();
    if dlg_err != 0 {
        return finish_wnet(dlg_err);
    }
    if res == -1 {
        let le = last_error();
        return finish_wnet(if le != 0 { le } else { WN_NOT_SUPPORTED });
    }
    if res == IDCANCEL as isize && dlg_session.ended_by_us.get() {
        return finish_wnet(WN_CANCEL);
    }
    if res != IDOK as isize || !dlg_session.confirmed.get() || !dlg_session.ended_by_us.get() {
        return finish_wnet(err::ERROR_INVALID_DATA);
    }

    if let Err(code) = revalidate_targets(&dlg_session.targets) {
        return finish_wnet(code);
    }

    set_last_error(saved_last_error);
    WN_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::user32::message;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use std::sync::mpsc;

    const WNNC_DLG_PROPERTYDIALOG_BIT: DWORD = 0x0000_0020;
    const WNNC_DLG_PERMISSIONEDITOR_BIT: DWORD = 0x0000_0100;
    const PAGE_STRIDE: usize = 0x4000;
    const BM_CLICK: u32 = 0x00F5;
    const LB_GETTEXT: u32 = 0x0189;
    const LB_GETTEXTLEN: u32 = 0x018A;

    static PROPERTY_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ConnGuard(&'static str);

    impl Drop for ConnGuard {
        fn drop(&mut self) {
            let w = wide(self.0);
            unsafe {
                let _ = WNetCancelConnection2W(w.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE);
            }
        }
    }

    struct WindowGuard(HWND);

    impl Drop for WindowGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = window::DestroyWindow(self.0);
                }
            }
        }
    }

    struct HookGuard(usize);

    impl Drop for HookGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = UnhookWindowsHookEx(self.0);
                }
            }
        }
    }

    unsafe fn create_test_owner() -> HWND {
        let cls = wide("Static");
        let title = wide("Property374 Owner");
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            ws::POPUP,
            0,
            0,
            120,
            40,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn map_drive_with_creds(
        drive: &str,
        remote: &str,
        res_type: DWORD,
        flags: DWORD,
        user: Option<&str>,
        pass: Option<&str>,
    ) {
        let mut local_w = wide(drive);
        let mut remote_w = wide(remote);
        let user_w = user.map(wide);
        let pass_w = pass.map(wide);
        let mut nr = NetResourceW {
            dw_scope: 0,
            dw_type: res_type,
            dw_display_type: 0,
            dw_usage: 0,
            lp_local_name: if drive.is_empty() {
                ptr::null_mut()
            } else {
                local_w.as_mut_ptr()
            },
            lp_remote_name: remote_w.as_mut_ptr(),
            lp_comment: ptr::null_mut(),
            lp_provider: ptr::null_mut(),
        };
        assert_eq!(
            WNetAddConnection2W(
                &mut nr,
                pass_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                user_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                flags,
            ),
            WN_SUCCESS
        );
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HookAction {
        ClickOk,
        ClickCancel,
        SendClose,
        Reentrant,
        DestroyOwnerThenOk,
        DisconnectDriveThenOk,
        UnmapDriveThenOk,
        RemapDriveThenOk,
        ReplaceListInInit,
        ReplaceListThenOk,
        HideThenOkSpoof,
        CancelInInit,
        ForgeEndDialogOk,
    }

    struct HookState {
        armed: bool,
        fired: bool,
        nested_fired: bool,
        action: Option<HookAction>,
        owner_check: HWND,
        title: String,
        summary: String,
        rows: Vec<String>,
        owner_disabled: bool,
        reentrant_rc: DWORD,
    }

    impl Default for HookState {
        fn default() -> Self {
            Self {
                armed: false,
                fired: false,
                nested_fired: false,
                action: None,
                owner_check: ptr::null_mut(),
                title: String::new(),
                summary: String::new(),
                rows: Vec::new(),
                owner_disabled: false,
                reentrant_rc: u32::MAX,
            }
        }
    }

    thread_local! {
        static HOOK_STATE: RefCell<HookState> = RefCell::new(HookState::default());
    }

    fn arm_hook(action: HookAction, owner_check: HWND) {
        HOOK_STATE.with(|s| {
            *s.borrow_mut() = HookState {
                armed: true,
                action: Some(action),
                owner_check,
                ..HookState::default()
            };
        });
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
        }
    }

    unsafe fn replace_guest_listbox(hdlg: HWND) {
        let old = dialog::GetDlgItem(hdlg, IDC_PROP_DETAILS);
        if !old.is_null() {
            let _ = window::DestroyWindow(old);
        }
        let cls = wide("ListBox");
        let empty = wide("");
        let nl = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            empty.as_ptr(),
            ws::CHILD | ws::VISIBLE | LBS_NOTIFY,
            10,
            30,
            268,
            112,
            hdlg,
            IDC_PROP_DETAILS as usize,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if !nl.is_null() {
            let fake = wide("Spoofed Row");
            let _ = message::SendMessageW(nl, LB_ADDSTRING, 0, fake.as_ptr() as LPARAM);
        }
    }

    unsafe extern "win64" fn test_property_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = ptr::read_unaligned(lp as *const CWPSTRUCT);
            let (armed, fired, nested_fired, action, owner_check) = HOOK_STATE.with(|s| {
                let st = s.borrow();
                (
                    st.armed,
                    st.fired,
                    st.nested_fired,
                    st.action,
                    st.owner_check,
                )
            });

            if armed && !nested_fired {
                match (action, cwp.message) {
                    (Some(HookAction::HideThenOkSpoof), wm::SHOWWINDOW)
                        if fired && cwp.wparam == 0 =>
                    {
                        let hdlg = cwp.hwnd as HWND;
                        let hok = dialog::GetDlgItem(hdlg, IDOK);
                        HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                        if !hok.is_null() {
                            let _ = message::SendMessageW(
                                hdlg,
                                wm::COMMAND,
                                IDOK as WPARAM,
                                hok as LPARAM,
                            );
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::CancelInInit), LB_ADDSTRING) => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                            let hok = dialog::GetDlgItem(hdlg, IDOK);
                            HOOK_STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.fired = true;
                                st.nested_fired = true;
                            });
                            let _ = message::SendMessageW(
                                hdlg,
                                wm::COMMAND,
                                IDCANCEL as WPARAM,
                                hcancel as LPARAM,
                            );
                            if !hok.is_null() {
                                let _ = message::SendMessageW(
                                    hdlg,
                                    wm::COMMAND,
                                    IDOK as WPARAM,
                                    hok as LPARAM,
                                );
                            }
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::ReplaceListInInit), LB_ADDSTRING) => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.fired = true;
                                st.nested_fired = true;
                            });
                            replace_guest_listbox(hdlg);
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    _ => {}
                }
            }

            if armed && !fired && cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let hlist = dialog::GetDlgItem(hdlg, IDC_PROP_DETAILS);
                if !hlist.is_null() {
                    let title = read_window_text(hdlg);
                    let hsum = dialog::GetDlgItem(hdlg, IDC_PROP_SUMMARY);
                    let summary = if hsum.is_null() {
                        String::new()
                    } else {
                        read_window_text(hsum)
                    };
                    let count = message::SendMessageW(hlist, LB_GETCOUNT, 0, 0).max(0) as usize;
                    let mut rows = Vec::with_capacity(count);
                    for i in 0..count {
                        let tlen = message::SendMessageW(hlist, LB_GETTEXTLEN, i, 0);
                        if tlen > 0 && tlen < 512 {
                            let mut buf = vec![0u16; tlen as usize + 1];
                            let _ = message::SendMessageW(
                                hlist,
                                LB_GETTEXT,
                                i,
                                buf.as_mut_ptr() as LPARAM,
                            );
                            rows.push(read_wide_z(buf.as_ptr(), buf.len()));
                        }
                    }
                    let owner_disabled = if owner_check.is_null() {
                        false
                    } else {
                        window::IsWindowEnabled(owner_check) == FALSE
                    };
                    HOOK_STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.fired = true;
                        st.title = title;
                        st.summary = summary;
                        st.rows = rows;
                        st.owner_disabled = owner_disabled;
                    });

                    let hok = dialog::GetDlgItem(hdlg, IDOK);
                    let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                    match action {
                        Some(HookAction::ClickOk) => {
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::ClickCancel) | Some(HookAction::HideThenOkSpoof) => {
                            let _ = message::PostMessageW(hcancel, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::SendClose) => {
                            let _ = message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                        }
                        Some(HookAction::Reentrant) => {
                            let mut p = *b"V:\\docs\\notes.txt\0";
                            let rc = WNetPropertyDialogA(
                                ptr::null_mut(),
                                1,
                                WNPS_FILE,
                                p.as_mut_ptr(),
                                WNTYPE_FILE,
                            );
                            HOOK_STATE.with(|s| s.borrow_mut().reentrant_rc = rc);
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::DestroyOwnerThenOk) => {
                            if !owner_check.is_null() {
                                let _ = window::DestroyWindow(owner_check);
                            }
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::DisconnectDriveThenOk) => {
                            let v = wide("V:");
                            let _ = WNetCancelConnectionW(v.as_ptr(), TRUE);
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::UnmapDriveThenOk) => {
                            let v = wide("V:");
                            let _ =
                                WNetCancelConnection2W(v.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE);
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::RemapDriveThenOk) => {
                            let v = wide("V:");
                            let _ =
                                WNetCancelConnection2W(v.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE);
                            map_drive_with_creds(
                                "V:",
                                r"\\prop374srv\remapped",
                                RESOURCETYPE_DISK,
                                CONNECT_UPDATE_PROFILE,
                                None,
                                None,
                            );
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::ReplaceListThenOk) => {
                            replace_guest_listbox(hdlg);
                            let _ = message::PostMessageW(hok, BM_CLICK, 0, 0);
                        }
                        Some(HookAction::ForgeEndDialogOk) => {
                            let _ = dialog::EndDialog(hdlg, IDOK as isize);
                        }
                        _ => {}
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    #[test]
    fn property_dialog_a_capabilities_validation_and_modal_interactions() {
        let _lock = PROPERTY_TEST_LOCK.lock().unwrap();
        let _g_v = ConnGuard("V:");
        let _g_unc = ConnGuard(r"\\prop374srv\deviceless");
        let _g_lpt = ConnGuard("LPT2");

        unsafe {
            // 1. Export resolution & matching WNNC_DIALOG capabilities.
            let target = crate::lookup("mpr.dll", "WNetPropertyDialogA")
                .expect("WNetPropertyDialogA export");
            assert!(!crate::is_wine_stub(target));
            let dlg_caps = WNetGetCapabilities(WNNC_DIALOG);
            assert_eq!(WNetGetCaps(WNNC_DIALOG), dlg_caps);
            assert_ne!(dlg_caps & WNNC_DLG_PROPERTYDIALOG_BIT, 0);
            assert_eq!(dlg_caps & WNNC_DLG_PERMISSIONEDITOR_BIT, 0);

            // 2. Establish live mapped drive (with credentials that must never leak),
            //    live deviceless UNC share, and a print mapping (must be rejected).
            map_drive_with_creds(
                "V:",
                r"\\prop374srv\alpha",
                RESOURCETYPE_DISK,
                CONNECT_UPDATE_PROFILE,
                Some("SecretUser374"),
                Some("SecretPass374"),
            );
            map_drive_with_creds(
                "",
                r"\\prop374srv\deviceless",
                RESOURCETYPE_DISK,
                0,
                None,
                None,
            );
            map_drive_with_creds(
                "LPT2",
                r"\\prop374srv\printer",
                RESOURCETYPE_PRINT,
                0,
                None,
                None,
            );

            // 3. Pre-flight validation & headless refusal (no hook installed yet).
            let mut path_v = *b"V:\\docs\\report.txt\0";
            let mut path_unc = *b"\\\\prop374srv\\deviceless\\sub\0";
            let mut path_mult = *b"\"V:\\docs\\a b.txt\" \\\\prop374srv\\deviceless\\c.txt\0";
            let mut path_q = *b"Q:\\local.txt\0";
            let mut path_unconn = *b"\\\\nosuch374\\share\\file.txt\0";
            let mut path_rel = *b"relative\\file.txt\0";
            let mut path_escape = *b"\\\\prop374srv\\alpha\\..\\secret\0";
            let mut path_unclosed = *b"\"V:\\docs\\a.txt\0";
            let mut path_print_dev = *b"LPT2\0";
            let mut path_print_unc = *b"\\\\prop374srv\\printer\\job.txt\0";

            assert_eq!(
                WNetPropertyDialogA(ptr::null_mut(), 1, WNPS_FILE, path_v.as_mut_ptr(), 1),
                WN_NOT_SUPPORTED
            );
            assert_eq!(last_error(), WN_NOT_SUPPORTED);

            assert_eq!(
                WNetPropertyDialogA(ptr::null_mut(), 1, 9, path_v.as_mut_ptr(), WNTYPE_FILE),
                WN_BAD_VALUE
            );
            for (sel, btn) in [
                (WNPS_FILE, 0),
                (WNPS_FILE, 7),
                (WNPS_FILE, 11),
                (WNPS_MULT, 0),
                (WNPS_MULT, 1),
                (WNPS_MULT, 17),
            ] {
                assert_eq!(
                    WNetPropertyDialogA(
                        ptr::null_mut(),
                        btn,
                        sel,
                        path_v.as_mut_ptr(),
                        WNTYPE_FILE
                    ),
                    WN_BAD_VALUE
                );
            }

            assert_eq!(
                WNetPropertyDialogA(
                    0x1234_5678usize as HWND,
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_BAD_HANDLE
            );
            assert_eq!(last_error(), WN_BAD_HANDLE);

            // Cross-thread owner HWND must be rejected with ERROR_WINDOW_OF_OTHER_THREAD.
            let (tx_h, rx_h) = mpsc::channel::<usize>();
            let (tx_done, rx_done) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let h = create_test_owner();
                tx_h.send(h as usize).unwrap();
                let _ = rx_done.recv();
                let _ = window::DestroyWindow(h);
            });
            let other_hwnd = rx_h.recv().unwrap() as HWND;
            assert_eq!(
                WNetPropertyDialogA(other_hwnd, 1, WNPS_FILE, path_v.as_mut_ptr(), WNTYPE_FILE),
                ERROR_WINDOW_OF_OTHER_THREAD
            );
            assert_eq!(last_error(), ERROR_WINDOW_OF_OTHER_THREAD);
            let _ = tx_done.send(());
            worker.join().unwrap();

            // NULL and guard-page straddling lpszName -> WN_BAD_POINTER.
            assert_eq!(
                WNetPropertyDialogA(ptr::null_mut(), 1, WNPS_FILE, ptr::null_mut(), WNTYPE_FILE),
                WN_BAD_POINTER
            );
            let guard_block = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!guard_block.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    guard_block.cast::<u8>().add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let straddle = guard_block.cast::<u8>().add(PAGE_STRIDE - 4);
            ptr::copy_nonoverlapping(b"V:\\a".as_ptr(), straddle, 4);
            assert_eq!(
                WNetPropertyDialogA(ptr::null_mut(), 1, WNPS_FILE, straddle, WNTYPE_FILE),
                WN_BAD_POINTER
            );
            assert_ne!(VirtualFree(guard_block, 0, MEM_RELEASE), 0);

            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_rel.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_escape.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    11,
                    WNPS_MULT,
                    path_unclosed.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_q.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_unconn.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_print_dev.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_print_unc.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    2,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_SUPPORTED
            );
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    12,
                    WNPS_MULT,
                    path_mult.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_SUPPORTED
            );

            // Headless without active guest hook MUST refuse (no auto-accept / no simulated cancel).
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // 4. Install genuine WH_CALLWNDPROC guest driver for real modal interactions.
            let hook_ptr = test_property_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let _hook = HookGuard(SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                ptr::null_mut(),
                GetCurrentThreadId(),
            ));
            assert_ne!(_hook.0, 0);

            // 4a. Single mapped drive with real owner HWND + IDOK confirmation.
            let owner = WindowGuard(create_test_owner());
            arm_hook(HookAction::ClickOk, owner.0);
            set_last_error(0x374);
            assert_eq!(
                WNetPropertyDialogA(owner.0, 1, WNPS_FILE, path_v.as_mut_ptr(), WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(last_error(), 0x374);
            assert_ne!(window::IsWindowEnabled(owner.0), FALSE);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                assert!(st.owner_disabled);
                assert_eq!(st.title, "Network File Properties");
                assert!(st.summary.contains("Microsoft Windows Network"));
                assert!(st.rows.iter().any(|r| r.contains("V:\\docs\\report.txt")));
                assert!(st.rows.iter().any(|r| r.contains("Local Device:\tV:")));
                assert!(st.rows.iter().any(|r| r.contains(r"\\prop374srv\alpha")));
                assert!(st.rows.iter().any(|r| r.contains("Status:\tConnected")));
                assert!(!st.rows.iter().any(|r| r.contains("SecretUser374")));
                assert!(!st.rows.iter().any(|r| r.contains("SecretPass374")));
            });

            // 4b. Live deviceless UNC directory (WNPS_DIR) + IDOK.
            arm_hook(HookAction::ClickOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_DIR,
                    path_unc.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_SUCCESS
            );
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                assert_eq!(st.title, "Network Directory Properties");
                assert!(st.rows.iter().any(|r| r.contains("Local Device:\t(None)")));
                assert!(st
                    .rows
                    .iter()
                    .any(|r| r.contains(r"\\prop374srv\deviceless")));
            });

            // 4c. Multi-selection (WNPS_MULT, button 11) + IDOK.
            arm_hook(HookAction::ClickOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    11,
                    WNPS_MULT,
                    path_mult.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_SUCCESS
            );
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                assert_eq!(st.title, "Network Selection Properties");
                assert!(st.rows.iter().any(|r| r.contains("2 network item(s)")));
                assert!(st.rows.iter().any(|r| r.contains("V:\\docs\\a b.txt")));
                assert!(st
                    .rows
                    .iter()
                    .any(|r| r.contains(r"\\prop374srv\deviceless\c.txt")));
            });

            // 4d. Genuine cancellation via IDCANCEL and WM_CLOSE.
            arm_hook(HookAction::ClickCancel, owner.0);
            assert_eq!(
                WNetPropertyDialogA(owner.0, 1, WNPS_FILE, path_v.as_mut_ptr(), WNTYPE_FILE),
                WN_CANCEL
            );
            assert_eq!(last_error(), WN_CANCEL);

            arm_hook(HookAction::SendClose, owner.0);
            assert_eq!(
                WNetPropertyDialogA(owner.0, 1, WNPS_FILE, path_v.as_mut_ptr(), WNTYPE_FILE),
                WN_CANCEL
            );
            assert_eq!(last_error(), WN_CANCEL);

            // 4e. Same-thread reentrancy returns ERROR_BUSY while outer completes.
            arm_hook(HookAction::Reentrant, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_SUCCESS
            );
            HOOK_STATE.with(|s| assert_eq!(s.borrow().reentrant_rc, ERROR_BUSY));

            // 4f. Owner destroyed during modal callback -> WN_BAD_HANDLE.
            let doomed_owner = create_test_owner();
            arm_hook(HookAction::DestroyOwnerThenOk, doomed_owner);
            assert_eq!(
                WNetPropertyDialogA(doomed_owner, 1, WNPS_FILE, path_v.as_mut_ptr(), WNTYPE_FILE),
                WN_BAD_HANDLE
            );
            assert_eq!(last_error(), WN_BAD_HANDLE);

            // 4g. Drive disconnected (remembered kept) during callback -> WN_CONNECTION_CLOSED.
            arm_hook(HookAction::DisconnectDriveThenOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(last_error(), WN_CONNECTION_CLOSED);
            // Restore V: for next test.
            let v_w = wide("V:");
            assert_eq!(
                WNetRestoreConnectionW(ptr::null_mut(), v_w.as_ptr()),
                WN_SUCCESS
            );

            // 4h. Drive unmapped during callback -> WN_NOT_CONNECTED.
            arm_hook(HookAction::UnmapDriveThenOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(last_error(), WN_NOT_CONNECTED);

            // Re-map V: to alpha, then remap to a different share during callback -> WN_NOT_CONNECTED.
            map_drive_with_creds(
                "V:",
                r"\\prop374srv\alpha",
                RESOURCETYPE_DISK,
                CONNECT_UPDATE_PROFILE,
                None,
                None,
            );
            arm_hook(HookAction::RemapDriveThenOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(last_error(), WN_NOT_CONNECTED);

            // 4i. Hardening: listbox tampering, hide+IDOK spoof, cancel in init, forged EndDialog.
            arm_hook(HookAction::ReplaceListInInit, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                err::ERROR_INVALID_DATA
            );

            arm_hook(HookAction::ReplaceListThenOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                err::ERROR_INVALID_DATA
            );

            arm_hook(HookAction::HideThenOkSpoof, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_CANCEL
            );

            arm_hook(HookAction::CancelInInit, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                WN_CANCEL
            );

            arm_hook(HookAction::ForgeEndDialogOk, ptr::null_mut());
            assert_eq!(
                WNetPropertyDialogA(
                    ptr::null_mut(),
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    WNTYPE_FILE
                ),
                err::ERROR_INVALID_DATA
            );
        }
    }
}
