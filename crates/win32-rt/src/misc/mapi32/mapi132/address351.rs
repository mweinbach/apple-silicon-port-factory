//! Verified Win64 Basic MAPI `BMAPIAddress` (ordinal 225) and `BMAPIGetAddress`
//! (ordinal 226) implementation for `mapi32.dll` and `mapistub.dll`.
//!
//! # Verified static Win64 ABI & behavioral evidence
//! - Retail Windows 10/11 x64 `mapi32.dll` (`1.0.2536.0`):
//!   - `BMAPIAddress` (ord 225, RVA `0xc790`): forwards 10 arguments
//!     `(ULONG_PTR *lplInfo, LHANDLE lhSession, ULONG ulUIParam, BSTR *lpszCaption,
//!       ULONG nEditFields, BSTR *lpszLabels, ULONG *lpnRecipients,
//!       SAFEARRAY **lppRecips, ULONG flFlags, ULONG ulReserved)`.
//!   - `BMAPIGetAddress` (ord 226, RVA `0xc8b0`): forwards 3 arguments
//!     `(ULONG ulRecipientData, ULONG cRecipients, SAFEARRAY **lppRecips)`.
//! - Retail Windows 10 x64 `msoe.dll` (`10.0.14393.2273`, SHA-256
//!   `0b37e1c31ff6f593fdb1dfe77b01a91915c8f56b1a846086df47e97aebe5c6de`,
//!   `msoe.pdb` public symbols):
//!   - `BMAPIAddress` (RVA `0x375e0`,
//!     `?BMAPIAddress@@YAKPEA_KK_KPEAPEAGK2PEAKPEAPEAUtagSAFEARRAY@@KK@Z`):
//!     dereferences `BSTR *` for both `lpszCaption` (`r9`) and `lpszLabels`
//!     (`[rsp+0x30]`) and reads ANSI byte-BSTRs via `LpstrFromBstrA`; reads
//!     `*lpnRecipients` initial `VB_Recip` (`0x28`-byte) records with UTF-16
//!     BSTRs from `*lppRecips` (`VB2Mapi` flag `0x1001`); writes `*lpnRecipients`
//!     and `*lplInfo` only on `SUCCESS_SUCCESS`. `MAPIAddress` (`0x47810`)
//!     rejects `nEditFields > 4` with `MAPI_E_INVALID_EDITFIELDS` (`24`),
//!     rejects `nRecips != 0 && lpRecips == NULL` with `MAPI_E_INVALID_RECIPS`
//!     (`25`), and returns `MAPI_USER_ABORT` (`1`) on cancel.
//!   - `BMAPIGetAddress` (RVA `0x377c0`,
//!     `?BMAPIGetAddress@@YAKKKPEAPEAUtagSAFEARRAY@@@Z`):
//!     when `cRecipients == 0`, frees the result handle and returns
//!     `SUCCESS_SUCCESS` (`0`) without touching `lppRecips`; otherwise unpacks
//!     `VB_Recip` records with UTF-16 BSTRs (`Mapi2VB` flag `0x1001`, returning
//!     `MAPI_E_INVALID_RECIPS` when the `SAFEARRAY` is undersized) and
//!     unconditionally frees the one-shot handle even on failure.
//!
//! # Scope and invariants
//! - Selectable entries are strictly live guest Simple MAPI / CMC session
//!   `QueryIdentity` identities (`session::make_local_entry_id(4, sid)`).
//!   Draft headers/recipients are never consulted, and host contacts/accounts
//!   are never read.
//! - Presents a genuine modal Win32 dialog via `DialogBoxIndirectParamW` with a
//!   standard `ListBox` (`IDC_ADDRESS_LIST`) and `OK`/`Cancel` controls.
//!   Refuses headless execution without an active guest Win32 hook driver with
//!   `MAPI_E_NOT_SUPPORTED` (`LastError = ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION`).
//! - Revalidates caller output memory, owner window/callback, caller session,
//!   and every selected target session after modal callbacks complete.
//! - Stores returned recipient arrays in a bounded, one-shot 32-bit handle
//!   table (`MAX_ADDRESS_HANDLES`, `MAX_RETAINED_ADDRESS_BYTES`) zero-extended
//!   into `*lplInfo` and consumed/freed on first `BMAPIGetAddress` call.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use super::super::session::make_local_entry_id;
use super::*;
use crate::kernel32::memory;
use crate::kernel32::threadpool::valid_callback;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, HWND};
use crate::user32::{self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM};

const MAPI_USER_ABORT: ULONG = 1;
const MAPI_E_INVALID_EDITFIELDS: ULONG = 24;

const MAPI_TO: ULONG = 1;
const MAPI_BCC: ULONG = 3;

const MAPI_LOGON_UI: ULONG = 0x0000_0001;
const MAPI_DIALOG: ULONG = 0x0000_0008;
const MAPI_AB_NOMODIFY: ULONG = 0x0000_0400;
const SUPPORTED_FLAGS: ULONG = MAPI_LOGON_UI | MAPI_DIALOG | MAPI_AB_NOMODIFY;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const MAX_ADDRESS_HANDLES: usize = MAX_READ_HANDLES;
const MAX_RETAINED_ADDRESS_BYTES: usize = MAX_RETAINED_HANDLE_BYTES;
// `user32::dialog::TemplateCursor` caps template strings at 4096 code units incl. NUL.
const MAX_DIALOG_STR_CCH: usize = 4095;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;
const LBS_NOTIFY: u32 = 0x0000_0001;
const LBS_MULTIPLESEL: u32 = 0x0000_0008;
const LBS_USETABSTOPS: u32 = 0x0000_0080;
const LBS_EXTENDEDSEL: u32 = 0x0000_0800;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;

const LB_ADDSTRING: u32 = 0x0180;
const LB_SETSEL: u32 = 0x0185;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETSEL: u32 = 0x0187;
const LB_GETCOUNT: u32 = 0x018B;
const LB_GETITEMDATA: u32 = 0x0199;
const LB_SETITEMDATA: u32 = 0x019A;
const LB_GETCARETINDEX: u32 = 0x019F;

const LBN_DBLCLK: u16 = 2;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_ADDRESS_LABEL: i32 = 0x0401;
const IDC_ADDRESS_LIST: i32 = 0x0402;

const DEFAULT_CAPTION: &str = "Address Book";

// ---------------------------------------------------------------------------
// Bounded one-shot 32-bit handle table for BMAPIAddress -> BMAPIGetAddress
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct AddressEntry {
    recip_class: ULONG,
    name: Vec<u8>,      // NUL-terminated CP_ACP ANSI
    address: Vec<u8>,   // NUL-terminated CP_ACP ANSI
    entry_id: [u8; 28], // session::make_local_entry_id(4, sid)
}

struct AddressHandleEntry {
    recips: Vec<AddressEntry>,
    bytes: usize,
}

struct AddressHandleTable {
    next_id: u32,
    total_bytes: usize,
    entries: HashMap<u32, AddressHandleEntry>,
}

impl Default for AddressHandleTable {
    fn default() -> Self {
        Self {
            next_id: 0x8000_0001,
            total_bytes: 0,
            entries: HashMap::new(),
        }
    }
}

fn address_handles() -> &'static Mutex<AddressHandleTable> {
    static TABLE: OnceLock<Mutex<AddressHandleTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(AddressHandleTable::default()))
}

fn entry_retained_bytes(recips: &[AddressEntry]) -> usize {
    let mut total = 0usize;
    for r in recips {
        total = total
            .saturating_add(size_of::<MapiRecipDesc>())
            .saturating_add(r.name.len())
            .saturating_add(r.address.len())
            .saturating_add(r.entry_id.len());
    }
    total.max(size_of::<MapiRecipDesc>())
}

fn insert_address_handle_in(
    table: &mut AddressHandleTable,
    recips: Vec<AddressEntry>,
    bytes: usize,
) -> Result<u32, ULONG> {
    if table.entries.len() >= MAX_ADDRESS_HANDLES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let next_total = table
        .total_bytes
        .checked_add(bytes)
        .filter(|&t| t <= MAX_RETAINED_ADDRESS_BYTES)
        .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    let mut id = table.next_id;
    let mut attempts = 0usize;
    while id == 0 || table.entries.contains_key(&id) {
        id = id.wrapping_add(1) | 0x8000_0000;
        attempts += 1;
        if attempts > MAX_ADDRESS_HANDLES + 2 {
            return Err(MAPI_E_INSUFFICIENT_MEMORY);
        }
    }
    if table.entries.try_reserve(1).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    table.next_id = id.wrapping_add(1) | 0x8000_0000;
    table.total_bytes = next_total;
    table
        .entries
        .insert(id, AddressHandleEntry { recips, bytes });
    Ok(id)
}

fn insert_address_handle(recips: Vec<AddressEntry>) -> Result<u32, ULONG> {
    let bytes = entry_retained_bytes(&recips);
    let mut table = address_handles().lock().unwrap_or_else(|e| e.into_inner());
    insert_address_handle_in(&mut table, recips, bytes)
}

fn take_address_handle(token: u32) -> Option<AddressHandleEntry> {
    if token == 0 {
        return None;
    }
    let mut table = address_handles().lock().unwrap_or_else(|e| e.into_inner());
    table.entries.remove(&token).map(|entry| {
        table.total_bytes = table.total_bytes.saturating_sub(entry.bytes);
        entry
    })
}

// ---------------------------------------------------------------------------
// Owner, interactive/hook driver, and text helpers
// ---------------------------------------------------------------------------

thread_local! {
    static IN_ADDRESS: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_ADDRESS.set(false);
    }
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn validate_owner(owner: HWND) -> Result<Option<std::sync::Arc<window::Window>>, u32> {
    if owner.is_null() {
        return Ok(None);
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    let wndproc = w.data().wndproc;
    if wndproc != 0 && user32::resolve_typed_wndproc(wndproc).is_none() && !valid_callback(wndproc)
    {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    Ok(Some(w))
}

unsafe fn read_bstr_ptr_ansi(
    pbstr: *mut BSTR,
    budget: &mut ByteBudget,
) -> Result<Option<Vec<u8>>, ULONG> {
    if pbstr.is_null() || !span_readable(pbstr as usize, size_of::<BSTR>()) {
        return Err(MAPI_E_FAILURE);
    }
    let bstr = ptr::read_unaligned(pbstr);
    read_bstr_ansi(bstr, budget)
}

unsafe fn ansi_to_dialog_text(bytes_opt: Option<&[u8]>) -> Option<String> {
    let raw = bytes_opt?;
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let slice = &raw[..end];
    if slice.is_empty() {
        return None;
    }
    let capped = &slice[..slice.len().min(MAX_DIALOG_STR_CCH * 4)];
    let needed = MultiByteToWideChar(
        0, // CP_ACP
        0,
        capped.as_ptr(),
        capped.len() as i32,
        ptr::null_mut(),
        0,
    );
    let text = if needed > 0 {
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            0,
            0,
            capped.as_ptr(),
            capped.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written > 0 {
            String::from_utf16_lossy(&wide[..(written as usize).min(wide.len())])
        } else {
            String::from_utf8_lossy(capped).into_owned()
        }
    } else {
        String::from_utf8_lossy(capped).into_owned()
    };
    let mut sanitized = String::with_capacity(text.len().min(MAX_DIALOG_STR_CCH));
    let mut units = 0usize;
    for ch in text.chars() {
        let out_ch = if ch.is_control() { ' ' } else { ch };
        let ch_units = out_ch.len_utf16();
        if units + ch_units > MAX_DIALOG_STR_CCH {
            break;
        }
        sanitized.push(out_ch);
        units += ch_units;
    }
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

fn default_label_for_edit_fields(edit_fields: ULONG) -> &'static str {
    match edit_fields {
        0 => "Address Book (Browse Only):",
        1 => "To:",
        2 => "To / Cc:",
        _ => "To / Cc / Bcc:",
    }
}

fn parse_live_identity_sid(entry_id: &[u8]) -> Option<LHANDLE> {
    let tag = entry_id.get(24..28)?;
    let sid = u32::from_le_bytes(tag.try_into().ok()?) as usize;
    if sid != 0 && entry_id == make_local_entry_id(4, sid) {
        Some(sid)
    } else {
        None
    }
}

fn session_identity_name(sid: LHANDLE) -> Vec<u8> {
    let mut v = format!("Session {sid}").into_bytes();
    v.push(0);
    v
}

fn session_identity_address(sid: LHANDLE) -> Vec<u8> {
    let mut v = format!("LOCAL:SESSION-{sid}").into_bytes();
    v.push(0);
    v
}

// ---------------------------------------------------------------------------
// Dialog template builder and genuine Win32 modal Address Book dialog
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DirectoryRow {
    sid: LHANDLE,
    recip_class: ULONG,
    name: Vec<u8>,
    address: Vec<u8>,
    entry_id: [u8; 28],
    initially_selected: bool,
}

impl DirectoryRow {
    fn display_row(&self) -> String {
        let name = String::from_utf8_lossy(&self.name[..self.name.len().saturating_sub(1)]);
        let addr = String::from_utf8_lossy(&self.address[..self.address.len().saturating_sub(1)]);
        format!("{name}\t{addr}")
    }

    fn into_address_entry(self) -> AddressEntry {
        AddressEntry {
            recip_class: self.recip_class,
            name: self.name,
            address: self.address,
            entry_id: self.entry_id,
        }
    }
}

struct TemplateBuilder {
    bytes: Vec<u8>,
    count: u16,
}

impl TemplateBuilder {
    // Omit WS_VISIBLE so DialogBoxIndirectParamW finishes WM_INITDIALOG before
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

    fn control(&mut self, class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str) {
        self.bytes.resize((self.bytes.len() + 3) & !3, 0);
        let style = ws::CHILD | ws::VISIBLE | extra_style;
        self.bytes.extend_from_slice(&style.to_le_bytes());
        self.bytes.extend_from_slice(&0u32.to_le_bytes());
        self.push_words(&rect);
        self.push_words(&[id as u16, 0xFFFF, class_atom]);
        // Keep the U+200B escape prefix + title within MAX_DIALOG_STR_CCH (4095)
        // UTF-16 code units so TemplateCursor::read_sz_or_ord (4096 incl. NUL) accepts it.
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

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

fn build_address_template(caption: &str, label: &str, edit_fields: ULONG) -> Vec<u8> {
    let mut b = TemplateBuilder::new(caption, 280, 176);
    b.control(
        CLASS_STATIC,
        IDC_ADDRESS_LABEL,
        SS_NOPREFIX,
        [10, 10, 260, 16],
        label,
    );
    let mut list_style =
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS;
    if edit_fields > 0 {
        list_style |= LBS_MULTIPLESEL | LBS_EXTENDEDSEL;
    }
    b.control(
        CLASS_LISTBOX,
        IDC_ADDRESS_LIST,
        list_style,
        [10, 30, 260, 116],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [156, 152, 54, 16],
        "OK",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP,
        [216, 152, 54, 16],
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

struct AddressDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    list_win: RefCell<Option<Arc<window::Window>>>,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    edit_fields: ULONG,
    rows: Vec<DirectoryRow>,
    selected: RefCell<Option<Vec<DirectoryRow>>>,
    error: Cell<u32>,
}

static NEXT_DIALOG_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_ADDRESS_DLGS: RefCell<Vec<Rc<AddressDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct DialogSessionGuard(usize);

impl Drop for DialogSessionGuard {
    fn drop(&mut self) {
        ACTIVE_ADDRESS_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl AddressDialogSession {
    fn disarm(&self) {
        // A successful EndDialog also delivers DESTROY and NCDESTROY.
        // Those notifications must not erase an already committed selection.
        if self.phase.replace(DialogPhase::Closed) != DialogPhase::Closed {
            *self.selected.borrow_mut() = None;
        }
    }

    unsafe fn cancel(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
        } else if !self.ended_by_us.get() {
            // A prior SW_HIDE disarmed confirmation without us calling EndDialog;
            // still let IDCANCEL/WM_CLOSE exit the modal loop cleanly.
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, IDCANCEL as isize);
        }
    }

    unsafe fn fail(&self, hwnd: HWND, code: u32) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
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
        let list_hwnd = dialog::GetDlgItem(hwnd, IDC_ADDRESS_LIST);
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
            || d.id != IDC_ADDRESS_LIST as usize
            || d.destroying
            || d.wndproc != user32::WNDPROC_HANDLE_DEFAULT_CTRL
        {
            return None;
        }
        Some(list_hwnd)
    }

    unsafe fn collect_selected(&self, hwnd: HWND) -> Option<Vec<DirectoryRow>> {
        if self.phase.get() != DialogPhase::Confirming || self.verify_listbox(hwnd).is_none() {
            return None;
        }
        let count = dialog::SendDlgItemMessageW(hwnd, IDC_ADDRESS_LIST, LB_GETCOUNT, 0, 0);
        if self.phase.get() != DialogPhase::Confirming
            || self.verify_listbox(hwnd).is_none()
            || count != self.rows.len() as isize
        {
            return None;
        }
        let mut chosen = Vec::new();
        for (idx, row) in self.rows.iter().enumerate() {
            let item_data =
                dialog::SendDlgItemMessageW(hwnd, IDC_ADDRESS_LIST, LB_GETITEMDATA, idx, 0);
            if self.phase.get() != DialogPhase::Confirming
                || self.verify_listbox(hwnd).is_none()
                || item_data as usize != row.sid
            {
                return None;
            }
            if self.edit_fields > 0 {
                let sel = dialog::SendDlgItemMessageW(hwnd, IDC_ADDRESS_LIST, LB_GETSEL, idx, 0);
                if self.phase.get() != DialogPhase::Confirming
                    || self.verify_listbox(hwnd).is_none()
                    || sel < 0
                {
                    return None;
                }
                if sel != 0 {
                    chosen.push(row.clone());
                }
            }
        }
        if self.phase.get() != DialogPhase::Confirming || self.verify_listbox(hwnd).is_none() {
            return None;
        }
        Some(chosen)
    }

    unsafe fn confirm(&self, hwnd: HWND) {
        let chosen = self.collect_selected(hwnd);
        if self.phase.get() != DialogPhase::Confirming || self.hwnd.get() != hwnd as usize {
            return;
        }
        match chosen {
            Some(rows) if self.verify_listbox(hwnd).is_some() && self.dialog_is_visible(hwnd) => {
                self.phase.set(DialogPhase::Closed);
                self.ended_by_us.set(true);
                *self.selected.borrow_mut() = Some(rows);
                dialog::EndDialog(hwnd, IDOK as isize);
            }
            _ => {
                self.fail(hwnd, err::ERROR_INVALID_DATA);
            }
        }
    }
}

unsafe extern "win64" fn address_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_ADDRESS_DLGS.with(|stack| {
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

            let list_hwnd = dialog::GetDlgItem(hwnd, IDC_ADDRESS_LIST);
            let Some(list_win) = window::get(list_hwnd as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && w.class.system
                    && w.class.name.eq_ignore_ascii_case("ListBox")
                    && d.parent == hwnd as usize
                    && d.id == IDC_ADDRESS_LIST as usize
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEFAULT_CTRL
            }) else {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
                return 1;
            };
            *session.list_win.borrow_mut() = Some(list_win);

            if interactive() {
                let ok = dialog::GetDlgItem(hwnd, IDOK);
                if !window::get(ok as usize).is_some_and(|w| w.data().native_control) {
                    session.fail(hwnd, err::ERROR_NOT_SUPPORTED);
                    return 1;
                }
            }

            for (index, row) in session.rows.iter().enumerate() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                let wide = to_wide_z(&row.display_row());
                let added = dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_ADDRESS_LIST,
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
                let set_data = dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_ADDRESS_LIST,
                    LB_SETITEMDATA,
                    added as WPARAM,
                    row.sid as LPARAM,
                );
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if set_data < 0 || session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            if session.edit_fields > 0 {
                for (idx, row) in session.rows.iter().enumerate() {
                    if row.initially_selected {
                        if session.phase.get() != DialogPhase::Init {
                            return 1;
                        }
                        if session.verify_listbox(hwnd).is_none() {
                            session.fail(hwnd, err::ERROR_INVALID_DATA);
                            return 1;
                        }
                        dialog::SendDlgItemMessageW(
                            hwnd,
                            IDC_ADDRESS_LIST,
                            LB_SETSEL,
                            1,
                            idx as LPARAM,
                        );
                        if session.phase.get() != DialogPhase::Init {
                            return 1;
                        }
                        if session.verify_listbox(hwnd).is_none() {
                            session.fail(hwnd, err::ERROR_INVALID_DATA);
                            return 1;
                        }
                    }
                }
            } else if !session.rows.is_empty() {
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
                dialog::SendDlgItemMessageW(hwnd, IDC_ADDRESS_LIST, LB_SETCURSEL, 0, 0);
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
                if session.verify_listbox(hwnd).is_none() {
                    session.fail(hwnd, err::ERROR_INVALID_DATA);
                    return 1;
                }
            }

            let focus_target = if session.edit_fields > 0 {
                session.verify_listbox(hwnd).unwrap_or(ptr::null_mut())
            } else {
                dialog::GetDlgItem(hwnd, IDOK)
            };
            let ret = if !focus_target.is_null() {
                input::SetFocus(focus_target);
                0
            } else {
                1
            };
            if session.phase.get() != DialogPhase::Init {
                return 1;
            }
            if session.verify_listbox(hwnd).is_none() {
                session.fail(hwnd, err::ERROR_INVALID_DATA);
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
                    let target = dialog::GetDlgItem(hwnd, IDOK);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if target.is_null()
                        || window::IsWindowEnabled(target) == FALSE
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
                (IDC_ADDRESS_LIST, LBN_DBLCLK) => {
                    if session.edit_fields > 0
                        && lp != 0
                        && session.phase.get() == DialogPhase::Open
                        && session.dialog_is_visible(hwnd)
                        && session.verify_listbox(hwnd) == Some(lp as HWND)
                    {
                        session.phase.set(DialogPhase::Confirming);
                        let idx = dialog::SendDlgItemMessageW(
                            hwnd,
                            IDC_ADDRESS_LIST,
                            LB_GETCARETINDEX,
                            0,
                            0,
                        );
                        if session.phase.get() != DialogPhase::Confirming
                            || session.hwnd.get() != hwnd as usize
                        {
                            return 1;
                        }
                        if session.verify_listbox(hwnd).is_none() {
                            session.fail(hwnd, err::ERROR_INVALID_DATA);
                            return 1;
                        }
                        if usize::try_from(idx)
                            .ok()
                            .is_some_and(|i| i < session.rows.len())
                        {
                            dialog::SendDlgItemMessageW(
                                hwnd,
                                IDC_ADDRESS_LIST,
                                LB_SETSEL,
                                1,
                                idx as LPARAM,
                            );
                            if session.phase.get() != DialogPhase::Confirming
                                || session.hwnd.get() != hwnd as usize
                            {
                                return 1;
                            }
                            if session.verify_listbox(hwnd).is_none() {
                                session.fail(hwnd, err::ERROR_INVALID_DATA);
                                return 1;
                            }
                        }
                        session.confirm(hwnd);
                    }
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
        wm::WINDOWPOSCHANGED => {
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
// Output backing identity pinning & revalidation across modal callbacks
// ---------------------------------------------------------------------------

struct OutputSlotAnchor {
    addr: usize,
    len: usize,
    watch: crate::heap::OutputWatch,
    reservation: Option<memory::GuestReservation>,
}

impl OutputSlotAnchor {
    unsafe fn capture(addr: usize, len: usize) -> Result<Self, ULONG> {
        let watch = crate::heap::OutputWatch::new(addr, len).ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        if !span_rw(addr, len) {
            return Err(MAPI_E_FAILURE);
        }
        let reservation = crate::heap::private_output_reservation(addr, len)
            .map_err(|_| MAPI_E_FAILURE)?;
        Ok(Self { addr, len, watch, reservation })
    }
}

unsafe fn commit_outputs(
    info: &OutputSlotAnchor,
    count: &OutputSlotAnchor,
    info_val: ULONG_PTR,
    count_val: ULONG,
) -> bool {
    // Invalidation follows the containing allocation even for interior
    // pointers. Pin VM generations together with the retirement watches.
    info.watch.with_pair(&count.watch, || {
        let mut spans = Vec::with_capacity(2);
        for slot in [info, count] {
            if let Some(res) = slot.reservation {
                spans.push((res, slot.addr, slot.len, true));
            } else if !readable(slot.addr, slot.len) || !writable(slot.addr, slot.len) {
                return false;
            }
        }
        memory::with_heap_spans(&spans, || {
            ptr::write_unaligned(count.addr as *mut ULONG, count_val);
            ptr::write_unaligned(info.addr as *mut ULONG_PTR, info_val);
        }).is_some()
    }).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Input snapshot helper
// ---------------------------------------------------------------------------

unsafe fn snapshot_initial_recips(
    in_count: usize,
    pp_recips: *mut *mut u8,
    budget: &mut ByteBudget,
) -> Result<Vec<(LHANDLE, ULONG)>, ULONG> {
    if in_count == 0 {
        if !pp_recips.is_null() && !span_readable(pp_recips as usize, size_of::<usize>()) {
            return Err(MAPI_E_FAILURE);
        }
        return Ok(Vec::new());
    }
    if pp_recips.is_null() {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    let sa = SafeArrayAccess::open(
        pp_recips,
        in_count,
        size_of::<VbRecip>(),
        false,
        MAPI_E_INVALID_RECIPS,
    )?
    .ok_or(MAPI_E_INVALID_RECIPS)?;

    let mut out = Vec::new();
    if out.try_reserve_exact(in_count).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    for i in 0..in_count {
        let r = ptr::read_unaligned(sa.data.cast::<VbRecip>().add(i));
        if r.ul_reserved != 0 || !(MAPI_TO..=MAPI_BCC).contains(&r.ul_recip_class) {
            return Err(MAPI_E_INVALID_RECIPS);
        }
        // Validate BSTR readability/bounds on name and address without trusting
        // self-asserted text to override QueryIdentity EntryIDs.
        let _ = read_bstr_wide_to_ansi(r.name, budget).map_err(map_recip_bstr_err)?;
        let _ = read_bstr_wide_to_ansi(r.address, budget).map_err(map_recip_bstr_err)?;
        if r.ul_eid_size == 0 {
            return Err(MAPI_E_UNKNOWN_RECIPIENT);
        }
        let encoded = read_bstr_wide_to_ansi(r.eid, budget)
            .map_err(map_recip_bstr_err)?
            .ok_or(MAPI_E_INVALID_RECIPS)?;
        if encoded.len() * 2 != r.ul_eid_size as usize {
            return Err(MAPI_E_INVALID_RECIPS);
        }
        let entry_id = decode_ascii_to_eid(&encoded, budget)?;
        let sid = parse_live_identity_sid(&entry_id).ok_or(MAPI_E_UNKNOWN_RECIPIENT)?;
        out.push((sid, r.ul_recip_class));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Exported Basic MAPI operations (ordinals 225, 226)
// ---------------------------------------------------------------------------

// flFlags and ulReserved are separate eight-byte Win64 stack slots.
crate::win64_bridge!(fn BMAPIAddress(
    *mut ULONG_PTR, LHANDLE, ULONG, *mut BSTR, ULONG, *mut BSTR, *mut ULONG, *mut *mut u8,
    ULONG, ULONG
) -> ULONG);
pub(crate) const ADDRESS_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(BMAPIAddress));

/// `BMAPIAddress` (ord 225 in `mapi32.dll` and `mapistub.dll`):
/// Displays a genuine modal Win32 address picker (`DialogBoxIndirectParamW` +
/// `ListBox`) populated strictly with live guest session `QueryIdentity`
/// identities (`session::make_local_entry_id(4, sid)`), returning a one-shot
/// 32-bit handle token (zero-extended into `*lpl_info`) and recipient count in
/// `*lpn_recipients` to be unpacked and freed by `BMAPIGetAddress`.
pub(crate) unsafe extern "win64" fn BMAPIAddress(
    lpl_info: *mut ULONG_PTR,
    session: LHANDLE,
    ui_param: ULONG,
    pbstr_caption: *mut BSTR,
    edit_fields: ULONG,
    pbstr_label: *mut BSTR,
    lpn_recipients: *mut ULONG,
    pp_recips: *mut *mut u8,
    flags: ULONG,
    reserved: ULONG,
) -> ULONG {
    if IN_ADDRESS.replace(true) {
        return MAPI_E_FAILURE;
    }
    let _guard = ReentrancyGuard;

    if reserved != 0 {
        return MAPI_E_FAILURE;
    }
    if edit_fields > 4 {
        return MAPI_E_INVALID_EDITFIELDS;
    }
    if (flags & !SUPPORTED_FLAGS) != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }
    if session == 0 && (flags & MAPI_LOGON_UI) != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }

    if lpl_info.is_null()
        || lpn_recipients.is_null()
        || ranges_overlap(
            lpl_info as usize,
            size_of::<ULONG_PTR>(),
            lpn_recipients as usize,
            size_of::<ULONG>(),
        )
    {
        return MAPI_E_FAILURE;
    }
    let info_anchor = match OutputSlotAnchor::capture(lpl_info as usize, size_of::<ULONG_PTR>()) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let count_anchor = match OutputSlotAnchor::capture(lpn_recipients as usize, size_of::<ULONG>())
    {
        Ok(a) => a,
        Err(e) => return e,
    };

    let owner = ui_param as usize as HWND;
    let original_owner = match validate_owner(owner) {
        Ok(w) => w,
        Err(code) => {
            set_last_error(code);
            return MAPI_E_FAILURE;
        }
    };

    let mut budget = ByteBudget::new(MAX_MESSAGE_BYTES);
    let caption_raw = match read_bstr_ptr_ansi(pbstr_caption, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let label_raw = match read_bstr_ptr_ansi(pbstr_label, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let in_count = ptr::read_unaligned(lpn_recipients) as usize;
    if in_count > MAX_RECIPIENTS {
        return MAPI_E_TOO_MANY_RECIPIENTS;
    }
    let initial_recips = match snapshot_initial_recips(in_count, pp_recips, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };

    // Retail msoe.dll MAPIAddress (0x47997..0x479e0) promotes edit_fields=0
    // when initial recipients are present (up to max ulRecipClass in 1..=3)
    // and applies custom lpszLabels only when promoted edit_fields == 1 (To,
    // 0x479fe); preserve existing edit_fields >= 1 label behavior.
    let effective_edit_fields = if edit_fields == 0 && !initial_recips.is_empty() {
        initial_recips
            .iter()
            .map(|&(_, class)| class)
            .max()
            .unwrap_or(MAPI_TO)
            .clamp(MAPI_TO, MAPI_BCC)
    } else {
        edit_fields
    };

    // Snapshot strictly live guest session identities without holding the lock
    // across DialogBoxIndirectParamW. Drafts and host contacts are never read.
    let rows: Vec<DirectoryRow> = {
        let st = simple_mapi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if session == 0 || session > u32::MAX as usize || !st.sessions.contains_key(&session) {
            return MAPI_E_INVALID_SESSION;
        }
        let mut initial_map: BTreeMap<LHANDLE, ULONG> = BTreeMap::new();
        for (sid, class) in initial_recips {
            if !st.sessions.contains_key(&sid) {
                return MAPI_E_UNKNOWN_RECIPIENT;
            }
            initial_map.entry(sid).or_insert(class);
        }
        if st.sessions.len() > MAX_RECIPIENTS {
            return MAPI_E_TOO_MANY_RECIPIENTS;
        }
        let mut live_sids: Vec<LHANDLE> = st
            .sessions
            .keys()
            .copied()
            .filter(|&sid| sid != 0 && sid <= u32::MAX as usize)
            .collect();
        live_sids.sort_unstable();

        let mut list = Vec::with_capacity(live_sids.len());
        for sid in live_sids {
            let (initially_selected, recip_class) = match initial_map.get(&sid) {
                Some(&class) => (true, class),
                None => (false, MAPI_TO),
            };
            list.push(DirectoryRow {
                sid,
                recip_class,
                name: session_identity_name(sid),
                address: session_identity_address(sid),
                entry_id: make_local_entry_id(4, sid),
                initially_selected,
            });
        }
        list
    };

    // Zero headless auto-acceptance: refuse modal UI without a live interactive
    // window station or an active guest Win32 hook driver.
    if !interactive() && !misc::has_modal_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return MAPI_E_NOT_SUPPORTED;
    }

    let caption =
        ansi_to_dialog_text(caption_raw.as_deref()).unwrap_or_else(|| DEFAULT_CAPTION.to_string());
    let label = if effective_edit_fields == 1 {
        ansi_to_dialog_text(label_raw.as_deref())
            .unwrap_or_else(|| default_label_for_edit_fields(effective_edit_fields).to_string())
    } else {
        default_label_for_edit_fields(effective_edit_fields).to_string()
    };

    let template = build_address_template(&caption, &label, effective_edit_fields);
    let token = NEXT_DIALOG_TOKEN.fetch_add(1, Ordering::Relaxed);
    let dlg_session = Rc::new(AddressDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        list_win: RefCell::new(None),
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        edit_fields: effective_edit_fields,
        rows,
        selected: RefCell::new(None),
        error: Cell::new(0),
    });

    ACTIVE_ADDRESS_DLGS.with(|stack| stack.borrow_mut().push(dlg_session.clone()));
    let _dlg_guard = DialogSessionGuard(token);

    set_last_error(0);
    let proc = user32::register_typed_host_wndproc(address_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        ptr::null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );

    let dlg_err = dlg_session.error.get();
    if dlg_err != 0 {
        set_last_error(dlg_err);
        return if dlg_err == err::ERROR_NOT_SUPPORTED
            || dlg_err == ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
        {
            MAPI_E_NOT_SUPPORTED
        } else {
            MAPI_E_FAILURE
        };
    }
    if res == -1 {
        return match last_error() {
            ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION | err::ERROR_NOT_SUPPORTED => {
                MAPI_E_NOT_SUPPORTED
            }
            _ => MAPI_E_FAILURE,
        };
    }
    if res == IDCANCEL as isize {
        return MAPI_USER_ABORT;
    }
    let (true, Some(chosen)) = (
        res == IDOK as isize,
        dlg_session.selected.borrow_mut().take(),
    ) else {
        return MAPI_E_FAILURE;
    };

    // Revalidate owner window/callback, caller output backing identities, caller
    // session, and every selected target session after modal callbacks complete.
    match (original_owner, validate_owner(owner)) {
        (None, Ok(None)) => {}
        (Some(before), Ok(Some(after))) if Arc::ptr_eq(&before, &after) => {}
        (_, result) => {
            set_last_error(result.err().unwrap_or(err::ERROR_INVALID_WINDOW_HANDLE));
            return MAPI_E_FAILURE;
        }
    }

    // Session IDs are monotonic. Keep the session table pinned through
    // publication so logoff cannot interleave with the final copyout.
    let st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&session) {
        return MAPI_E_INVALID_SESSION;
    }
    for row in &chosen {
        if row.sid == 0
            || row.sid > u32::MAX as usize
            || row.entry_id != make_local_entry_id(4, row.sid)
            || !st.sessions.contains_key(&row.sid)
        {
            return MAPI_E_UNKNOWN_RECIPIENT;
        }
    }
    if chosen.is_empty() {
        if !commit_outputs(&info_anchor, &count_anchor, 0, 0) {
            return MAPI_E_FAILURE;
        }
        return SUCCESS_SUCCESS;
    }

    if chosen.len() > MAX_RECIPIENTS {
        return MAPI_E_TOO_MANY_RECIPIENTS;
    }
    let count = chosen.len();
    let mut entries = Vec::new();
    if entries.try_reserve_exact(count).is_err() {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    for row in chosen {
        entries.push(row.into_address_entry());
    }
    let handle_token = match insert_address_handle(entries) {
        Ok(tok) => tok,
        Err(e) => return e,
    };
    if !commit_outputs(
        &info_anchor,
        &count_anchor,
        handle_token as ULONG_PTR,
        count as ULONG,
    ) {
        drop(take_address_handle(handle_token));
        return MAPI_E_FAILURE;
    }
    SUCCESS_SUCCESS
}

/// `BMAPIGetAddress` (ord 226 in `mapi32.dll` and `mapistub.dll`):
/// Consumes and frees the one-shot handle returned by `BMAPIAddress`. When
/// `c_recipients == 0`, releases the handle (no-op for `0`) and returns
/// `SUCCESS_SUCCESS` without dereferencing `pp_recips`. Otherwise validates the
/// exact recipient count and destination `SAFEARRAY**`, stages UTF-16 `VbRecip`
/// BSTRs via `mapi132` helpers, commits atomically, and releases overwritten
/// caller BSTRs without double-freeing aliases or untouched tail elements.
pub(crate) unsafe extern "win64" fn BMAPIGetAddress(
    ul_recipient_data: ULONG,
    c_recipients: ULONG,
    pp_recips: *mut *mut u8,
) -> ULONG {
    if c_recipients == 0 {
        // msoe 0x377cc..0x377da ignores MAPIFreeBuffer's return value.
        drop(take_address_handle(ul_recipient_data));
        return SUCCESS_SUCCESS;
    }

    // One-shot consumption: remove and drop the handle even if count validation,
    // SAFEARRAY validation, or staging fails (matches msoe.dll 0x377f5).
    let Some(entry) = take_address_handle(ul_recipient_data) else {
        return MAPI_E_INVALID_RECIPS;
    };

    let count = c_recipients as usize;
    if count != entry.recips.len() || count > MAX_RECIPIENTS {
        return MAPI_E_INVALID_RECIPS;
    }

    let sa = match SafeArrayAccess::open(
        pp_recips,
        count,
        size_of::<VbRecip>(),
        true,
        MAPI_E_INVALID_RECIPS,
    ) {
        Ok(Some(sa)) => sa,
        Ok(None) => return MAPI_E_FAILURE,
        Err(e) => return e,
    };

    // Every untouched element may alias a BSTR we are replacing. Refuse
    // an unbounded or unreadable tail rather than freeing a live string.
    if sa.c_elements > MAX_RECIPIENTS
        || !span_readable(sa.data as usize, sa.c_elements * size_of::<VbRecip>())
    {
        return MAPI_E_INVALID_RECIPS;
    }
    let mut budget = ByteBudget::new(MAX_UNPACK_BSTR_BYTES);
    let mut staged: Vec<StagedVbRecip> = Vec::new();
    if staged.try_reserve_exact(count).is_err() {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    for r in &entry.recips {
        let desc = MapiRecipDesc {
            ulReserved: 0,
            ulRecipClass: r.recip_class,
            lpszName: r.name.as_ptr() as LPSTR,
            lpszAddress: r.address.as_ptr() as LPSTR,
            ulEIDSize: r.entry_id.len() as ULONG,
            _pad: 0,
            lpEntryID: r.entry_id.as_ptr() as LPVOID,
        };
        match stage_mapi_recip_to_vb(&desc, true, false, &mut budget) {
            Ok(s) => staged.push(s),
            Err(e) => return e,
        }
    }

    let protected_spans = [
        sa.active_data_span(sa.c_elements),
        sa.descriptor_span(),
        (pp_recips as usize, size_of::<usize>()),
    ];
    let mut old_bstrs = OldBstrSet::new();
    for i in 0..count {
        let vr = ptr::read_unaligned(sa.data.add(i * size_of::<VbRecip>()).cast::<VbRecip>());
        old_bstrs.record(vr.name, &protected_spans);
        old_bstrs.record(vr.address, &protected_spans);
        old_bstrs.record(vr.eid, &protected_spans);
    }
    for i in count..sa.c_elements {
        let vr = ptr::read_unaligned(sa.data.cast::<VbRecip>().add(i));
        old_bstrs.exclude(vr.name);
        old_bstrs.exclude(vr.address);
        old_bstrs.exclude(vr.eid);
    }

    for (i, sr) in staged.into_iter().enumerate() {
        commit_vb_recip(sr, sa.data.add(i * size_of::<VbRecip>()).cast::<VbRecip>());
    }
    drop(sa);
    old_bstrs.free_all();
    SUCCESS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapCreate, HeapDestroy, HeapFree, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::oleaut32::{
        SafeArrayAllocData, SafeArrayAllocDescriptor, SafeArrayDestroy, SysStringLen,
    };
    use crate::types::HANDLE;
    use crate::user32::message;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const HEAP_ZERO_MEMORY: u32 = 0x08;
    const LB_SETCARETINDEX: u32 = 0x019E;

    unsafe fn bstr_a(s: &[u8]) -> BSTR {
        SysAllocStringByteLen(
            if s.is_empty() {
                ptr::null()
            } else {
                s.as_ptr()
            },
            s.len() as u32,
        )
    }

    unsafe fn bstr_w_ascii(s: &[u8]) -> BSTR {
        let wide: Vec<u16> = s.iter().map(|&b| b as u16).collect();
        SysAllocStringLen(
            if wide.is_empty() {
                ptr::null()
            } else {
                wide.as_ptr()
            },
            wide.len() as u32,
        )
    }

    unsafe fn read_bstr_w(b: BSTR) -> String {
        if b.is_null() {
            return String::new();
        }
        let n = SysStringLen(b) as usize;
        let mut units = Vec::with_capacity(n);
        for i in 0..n {
            units.push(ptr::read_unaligned(b.add(i)));
        }
        String::from_utf16_lossy(&units)
    }

    unsafe fn make_recip_sa(count: usize) -> *mut u8 {
        let mut psa: *mut u8 = ptr::null_mut();
        assert_eq!(SafeArrayAllocDescriptor(1, &mut psa), S_OK);
        assert!(!psa.is_null());
        ptr::write_unaligned(psa.add(4).cast::<u32>(), size_of::<VbRecip>() as u32);
        ptr::write_unaligned(psa.add(24).cast::<u32>(), count as u32);
        ptr::write_unaligned(psa.add(28).cast::<i32>(), 0);
        assert_eq!(SafeArrayAllocData(psa), S_OK);
        psa
    }

    unsafe fn free_recip_sa(psa: *mut u8, count: usize) {
        let mut raw: LPVOID = ptr::null_mut();
        if SafeArrayAccessData(psa, &mut raw) == S_OK && !raw.is_null() {
            for i in 0..count {
                let vr = ptr::read_unaligned(raw.cast::<VbRecip>().add(i));
                if !vr.name.is_null() {
                    SysFreeString(vr.name);
                }
                if !vr.address.is_null() {
                    SysFreeString(vr.address);
                }
                if !vr.eid.is_null() {
                    SysFreeString(vr.eid);
                }
            }
            let _ = SafeArrayUnaccessData(psa);
        }
        let _ = SafeArrayDestroy(psa);
    }

    unsafe fn encode_sid_eid_w(sid: LHANDLE) -> (ULONG, BSTR) {
        let eid = make_local_entry_id(4, sid);
        let budget = ByteBudget::new(MAX_BSTR_BYTES);
        let ascii = encode_eid_to_ascii(eid.as_ptr() as LPVOID, eid.len() as ULONG, &budget)
            .expect("encode sid eid");
        let text_len = ascii.iter().position(|&b| b == 0).unwrap_or(ascii.len());
        let b = bstr_w_ascii(&ascii[..text_len]);
        ((ascii.len() * 2) as ULONG, b)
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(got.max(0) as usize).min(buf.len())])
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HookAction {
        SelectAndOk,
        Cancel,
        Close,
        Reentrant,
        LogoffCaller,
        LogoffTarget,
        DestroyOwner,
        ProtectOutReadOnly,
        CancelThenOkOnHide,
        DirectEndDialogThenOkOnHide,
        DirectEndDialogThenOkBeforeVisible,
        HideViaSwpThenOkInCollect,
        CancelInCollectOnOk,
        CancelInCollectOnDblClk,
        DestroyInCollectOnOk,
        CancelDuringInit,
        ReplaceListDuringInit,
        ReplaceListBeforeOk,
        HeapFreeOut,
        HeapFreeAndReuseDifferentSize,
        HeapDestroyOut,
        VirtualFreeReuseOut,
    }

    #[derive(Default)]
    struct HookState {
        armed: bool,
        fired: bool,
        nested_armed: bool,
        nested_fired: bool,
        action: Option<HookAction>,
        select_sids: Vec<LHANDLE>,
        owner_check: usize,
        logoff_sid: LHANDLE,
        protect_addr: usize,
        heap_handle: usize,
        heap_block: usize,
        reuse_size: usize,
        cap_title: String,
        cap_label: String,
        cap_sids: Vec<LHANDLE>,
        cap_init_selected: Vec<LHANDLE>,
        cap_owner_disabled: bool,
        cap_reentrant_rc: ULONG,
    }

    thread_local! {
        static HOOK_STATE: RefCell<HookState> = RefCell::new(HookState::default());
    }

    struct TestHookGuard(usize);

    impl TestHookGuard {
        unsafe fn unhook(mut self) {
            let h = self.0;
            self.0 = 0;
            HOOK_STATE.with(|s| *s.borrow_mut() = HookState::default());
            if h != 0 {
                assert_ne!(UnhookWindowsHookEx(h), 0);
            }
        }
    }

    impl Drop for TestHookGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = UnhookWindowsHookEx(self.0);
                }
                self.0 = 0;
            }
            HOOK_STATE.with(|s| *s.borrow_mut() = HookState::default());
        }
    }

    struct TestSessionGuard(LHANDLE);

    impl Drop for TestSessionGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = MAPILogoff(self.0, 0, 0, 0);
                }
            }
        }
    }

    unsafe fn replace_listbox_control(hdlg: HWND, clone_rows: &[LHANDLE], multi: bool) {
        let old = dialog::GetDlgItem(hdlg, IDC_ADDRESS_LIST);
        if !old.is_null() {
            let _ = window::DestroyWindow(old);
        }
        let cls = to_wide_z("ListBox");
        let empty_w = [0u16];
        let mut style = ws::CHILD | ws::VISIBLE | LBS_NOTIFY;
        if multi {
            style |= LBS_MULTIPLESEL | LBS_EXTENDEDSEL;
        }
        let new_list = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            empty_w.as_ptr(),
            style,
            10,
            30,
            260,
            116,
            hdlg,
            IDC_ADDRESS_LIST as usize,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if !new_list.is_null() {
            for (idx, &sid) in clone_rows.iter().enumerate() {
                let row_w = to_wide_z(&format!("Fake {sid}"));
                let added =
                    message::SendMessageW(new_list, LB_ADDSTRING, 0, row_w.as_ptr() as LPARAM);
                if added == idx as isize {
                    message::SendMessageW(new_list, LB_SETITEMDATA, added as WPARAM, sid as LPARAM);
                }
            }
        }
    }

    unsafe extern "win64" fn test_address_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = ptr::read_unaligned(lp as *const CWPSTRUCT);
            let (armed, nested_armed, nested_fired, action) = HOOK_STATE.with(|s| {
                let st = s.borrow();
                (st.armed, st.nested_armed, st.nested_fired, st.action)
            });

            if armed && !nested_fired {
                match (action, cwp.message) {
                    (Some(HookAction::CancelThenOkOnHide), wm::SHOWWINDOW)
                        if nested_armed && cwp.wparam == 0 =>
                    {
                        let hdlg = cwp.hwnd as HWND;
                        let hok = dialog::GetDlgItem(hdlg, IDOK);
                        let hlist = dialog::GetDlgItem(hdlg, IDC_ADDRESS_LIST);
                        HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                        if !hok.is_null() {
                            message::SendMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, hok as LPARAM);
                        }
                        if !hlist.is_null() {
                            let dbl_wp =
                                ((LBN_DBLCLK as WPARAM) << 16) | (IDC_ADDRESS_LIST as WPARAM);
                            message::SendMessageW(hdlg, wm::COMMAND, dbl_wp, hlist as LPARAM);
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::DirectEndDialogThenOkOnHide), LB_GETCOUNT)
                        if nested_armed =>
                    {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                            let hok = dialog::GetDlgItem(hdlg, IDOK);
                            let _ = dialog::EndDialog(hdlg, IDCANCEL as isize);
                            if !hok.is_null() {
                                message::SendMessageW(
                                    hdlg,
                                    wm::COMMAND,
                                    IDOK as WPARAM,
                                    hok as LPARAM,
                                );
                            }
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::HideViaSwpThenOkInCollect), LB_GETCOUNT)
                        if nested_armed =>
                    {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                            let hok = dialog::GetDlgItem(hdlg, IDOK);
                            let _ = window::SetWindowPos(
                                hdlg,
                                ptr::null_mut(),
                                0,
                                0,
                                0,
                                0,
                                window::SWP_HIDEWINDOW
                                    | window::SWP_NOMOVE
                                    | window::SWP_NOSIZE
                                    | window::SWP_NOZORDER
                                    | window::SWP_NOACTIVATE,
                            );
                            let _ = dialog::EndDialog(hdlg, IDCANCEL as isize);
                            if !hok.is_null() {
                                message::SendMessageW(
                                    hdlg,
                                    wm::COMMAND,
                                    IDOK as WPARAM,
                                    hok as LPARAM,
                                );
                            }
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::CancelInCollectOnOk), LB_GETCOUNT) if nested_armed => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                            let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                            message::SendMessageW(
                                hdlg,
                                wm::COMMAND,
                                IDCANCEL as WPARAM,
                                hcancel as LPARAM,
                            );
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::CancelInCollectOnDblClk), LB_GETCARETINDEX)
                        if nested_armed =>
                    {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                            message::SendMessageW(hdlg, wm::CLOSE, 0, 0);
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::DestroyInCollectOnOk), LB_GETCOUNT) if nested_armed => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                            let _ = window::DestroyWindow(hdlg);
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::CancelDuringInit), LB_ADDSTRING) => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.fired = true;
                                st.nested_fired = true;
                            });
                            let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                            let hok = dialog::GetDlgItem(hdlg, IDOK);
                            message::SendMessageW(
                                hdlg,
                                wm::COMMAND,
                                IDCANCEL as WPARAM,
                                hcancel as LPARAM,
                            );
                            if !hok.is_null() {
                                message::SendMessageW(
                                    hdlg,
                                    wm::COMMAND,
                                    IDOK as WPARAM,
                                    hok as LPARAM,
                                );
                            }
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    (Some(HookAction::ReplaceListDuringInit), LB_ADDSTRING) => {
                        let hdlg = window::GetParent(cwp.hwnd as HWND);
                        if !hdlg.is_null() {
                            HOOK_STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.fired = true;
                                st.nested_fired = true;
                            });
                            replace_listbox_control(hdlg, &[], true);
                        }
                        return CallNextHookEx(0, code, wp, lp);
                    }
                    _ => {}
                }
            }

            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let hlist = dialog::GetDlgItem(hdlg, IDC_ADDRESS_LIST);
                if !hlist.is_null() {
                    let should_run = HOOK_STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        if st.armed && !st.fired {
                            st.fired = true;
                            true
                        } else {
                            false
                        }
                    });
                    if should_run {
                        let title = read_window_text(hdlg);
                        let hlbl = dialog::GetDlgItem(hdlg, IDC_ADDRESS_LABEL);
                        let label = if hlbl.is_null() {
                            String::new()
                        } else {
                            read_window_text(hlbl)
                        };
                        let count =
                            dialog::SendDlgItemMessageW(hdlg, IDC_ADDRESS_LIST, LB_GETCOUNT, 0, 0)
                                .max(0) as usize;
                        let mut sids = Vec::with_capacity(count);
                        let mut init_sel = Vec::new();
                        for i in 0..count {
                            let sid = dialog::SendDlgItemMessageW(
                                hdlg,
                                IDC_ADDRESS_LIST,
                                LB_GETITEMDATA,
                                i,
                                0,
                            ) as LHANDLE;
                            sids.push(sid);
                            if dialog::SendDlgItemMessageW(hdlg, IDC_ADDRESS_LIST, LB_GETSEL, i, 0)
                                > 0
                            {
                                init_sel.push(sid);
                            }
                        }

                        let (
                            action,
                            select_sids,
                            owner_check,
                            logoff_sid,
                            protect_addr,
                            heap_handle,
                            heap_block,
                            reuse_size,
                        ) = HOOK_STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            st.cap_title = title;
                            st.cap_label = label;
                            st.cap_sids = sids.clone();
                            st.cap_init_selected = init_sel;
                            st.nested_armed = true;
                            if st.owner_check != 0 {
                                st.cap_owner_disabled =
                                    window::IsWindowEnabled(st.owner_check as HWND) == FALSE;
                            }
                            (
                                st.action,
                                st.select_sids.clone(),
                                st.owner_check,
                                st.logoff_sid,
                                st.protect_addr,
                                st.heap_handle,
                                st.heap_block,
                                st.reuse_size,
                            )
                        });

                        let hok = dialog::GetDlgItem(hdlg, IDOK);
                        let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                        match action {
                            Some(HookAction::SelectAndOk) => {
                                // Clear current selections and apply exact requested sids.
                                dialog::SendDlgItemMessageW(
                                    hdlg,
                                    IDC_ADDRESS_LIST,
                                    LB_SETSEL,
                                    0,
                                    -1isize,
                                );
                                for (i, &sid) in sids.iter().enumerate() {
                                    if select_sids.contains(&sid) {
                                        dialog::SendDlgItemMessageW(
                                            hdlg,
                                            IDC_ADDRESS_LIST,
                                            LB_SETSEL,
                                            1,
                                            i as LPARAM,
                                        );
                                    }
                                }
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::Cancel) | Some(HookAction::CancelThenOkOnHide) => {
                                if !hcancel.is_null() {
                                    message::PostMessageW(hcancel, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::Close) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            Some(HookAction::CancelInCollectOnOk)
                            | Some(HookAction::DirectEndDialogThenOkOnHide)
                            | Some(HookAction::HideViaSwpThenOkInCollect)
                            | Some(HookAction::DestroyInCollectOnOk) => {
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::DirectEndDialogThenOkBeforeVisible) => {
                                HOOK_STATE.with(|s| s.borrow_mut().nested_fired = true);
                                let _ = dialog::EndDialog(hdlg, IDCANCEL as isize);
                                if !hok.is_null() {
                                    message::SendMessageW(
                                        hdlg,
                                        wm::COMMAND,
                                        IDOK as WPARAM,
                                        hok as LPARAM,
                                    );
                                }
                            }
                            Some(HookAction::CancelInCollectOnDblClk) => {
                                dialog::SendDlgItemMessageW(
                                    hdlg,
                                    IDC_ADDRESS_LIST,
                                    LB_SETCARETINDEX,
                                    0,
                                    0,
                                );
                                let dbl_wp =
                                    ((LBN_DBLCLK as WPARAM) << 16) | (IDC_ADDRESS_LIST as WPARAM);
                                message::PostMessageW(hdlg, wm::COMMAND, dbl_wp, hlist as LPARAM);
                            }
                            Some(HookAction::ReplaceListBeforeOk) => {
                                replace_listbox_control(hdlg, &sids, !select_sids.is_empty());
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::Reentrant) => {
                                let mut dummy_h: ULONG_PTR = 0;
                                let mut dummy_n: ULONG = 0;
                                let mut empty: BSTR = ptr::null_mut();
                                let rc = BMAPIAddress(
                                    &mut dummy_h,
                                    logoff_sid,
                                    0,
                                    &mut empty,
                                    1,
                                    &mut empty,
                                    &mut dummy_n,
                                    ptr::null_mut(),
                                    0,
                                    0,
                                );
                                HOOK_STATE.with(|s| s.borrow_mut().cap_reentrant_rc = rc);
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::LogoffCaller) | Some(HookAction::LogoffTarget) => {
                                let _ = MAPILogoff(logoff_sid, 0, 0, 0);
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::DestroyOwner) => {
                                if owner_check != 0 {
                                    let _ = window::DestroyWindow(owner_check as HWND);
                                }
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::ProtectOutReadOnly) => {
                                let mut old_prot = 0u32;
                                let _ = VirtualProtect(
                                    protect_addr as LPVOID,
                                    PAGE_STRIDE,
                                    PAGE_READONLY,
                                    &mut old_prot,
                                );
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::HeapFreeOut) => {
                                let _ = HeapFree(
                                    heap_handle as HANDLE,
                                    0,
                                    heap_block as LPVOID,
                                );
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::HeapFreeAndReuseDifferentSize) => {
                                let _ = HeapFree(
                                    heap_handle as HANDLE,
                                    0,
                                    heap_block as LPVOID,
                                );
                                let reused = HeapAlloc(
                                    heap_handle as HANDLE,
                                    HEAP_ZERO_MEMORY,
                                    reuse_size,
                                );
                                HOOK_STATE.with(|s| {
                                    s.borrow_mut().heap_block = reused as usize;
                                });
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::HeapDestroyOut) => {
                                let _ = HeapDestroy(heap_handle as HANDLE);
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::VirtualFreeReuseOut) => {
                                let _ = VirtualFree(protect_addr as LPVOID, 0, MEM_RELEASE);
                                let re = VirtualAlloc(
                                    protect_addr as LPVOID,
                                    PAGE_STRIDE,
                                    MEM_COMMIT_RESERVE,
                                    PAGE_READWRITE,
                                );
                                HOOK_STATE.with(|s| {
                                    s.borrow_mut().protect_addr = re as usize;
                                });
                                if !hok.is_null() {
                                    message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                                }
                            }
                            Some(HookAction::CancelDuringInit)
                            | Some(HookAction::ReplaceListDuringInit)
                            | None => {}
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    unsafe fn create_owner_window() -> HWND {
        let cls = to_wide_z("Static");
        let text = to_wide_z("Address351Owner");
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            text.as_ptr(),
            ws::POPUP,
            0,
            0,
            100,
            40,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    }

    #[test]
    fn headless_negative_selection_readback_revalidation_and_handle_cleanup() {
        assert!(!crate::macos::active(), "unit tests must stay headless");
        unsafe {
            let mut s1: LHANDLE = 0;
            let mut s2: LHANDLE = 0;
            let mut s3: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s1),
                SUCCESS_SUCCESS
            );
            let _s1_guard = TestSessionGuard(s1);
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s2),
                SUCCESS_SUCCESS
            );
            let _s2_guard = TestSessionGuard(s2);
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s3),
                SUCCESS_SUCCESS
            );
            let _s3_guard = TestSessionGuard(s3);

            // Seed a draft in s1 with fake name/address to verify drafts never leak into picker.
            let mut draft_recip = MapiRecipDesc {
                ulReserved: 0,
                ulRecipClass: 1,
                lpszName: b"Spoofed Draft User\0".as_ptr() as LPSTR,
                lpszAddress: b"SMTP:spoof@example.invalid\0".as_ptr() as LPSTR,
                ulEIDSize: 0,
                _pad: 0,
                lpEntryID: ptr::null_mut(),
            };
            let mut draft_msg = MapiMessage {
                ulReserved: 0,
                _pad0: 0,
                lpszSubject: b"Draft\0".as_ptr() as LPSTR,
                lpszNoteText: b"Body\0".as_ptr() as LPSTR,
                lpszMessageType: ptr::null_mut(),
                lpszDateReceived: ptr::null_mut(),
                lpszConversationID: ptr::null_mut(),
                flFlags: 0,
                _pad1: 0,
                lpOriginator: ptr::null_mut(),
                nRecipCount: 1,
                _pad2: 0,
                lpRecips: &mut draft_recip,
                nFileCount: 0,
                _pad3: 0,
                lpFiles: ptr::null_mut(),
            };
            let mut draft_id = [0u8; 64];
            assert_eq!(
                MAPISaveMail(s1, 0, &mut draft_msg, 0, 0, draft_id.as_mut_ptr()),
                SUCCESS_SUCCESS
            );

            // Headless without guest hook -> MAPI_E_NOT_SUPPORTED + LastError 1459.
            let mut info: ULONG_PTR = 0xDEAD_BEEF;
            let mut count: ULONG = 0;
            let mut cap_bstr = bstr_a(b"Pick Recipients");
            let mut lbl_bstr = bstr_a(b"Custom To:");
            set_last_error(0);
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0,
                    &mut cap_bstr,
                    1,
                    &mut lbl_bstr,
                    &mut count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_NOT_SUPPORTED
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(info, 0xDEAD_BEEF);

            // Scalar & validation checks.
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0,
                    ptr::null_mut(),
                    5,
                    ptr::null_mut(),
                    &mut count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_INVALID_EDITFIELDS
            );
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut count,
                    ptr::null_mut(),
                    0,
                    1
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut count,
                    ptr::null_mut(),
                    0x2,
                    0
                ),
                MAPI_E_NOT_SUPPORTED
            );
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    0,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_INVALID_SESSION
            );
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0x1234,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );

            // Reject self-asserted draft / SMTP input recipient without QueryIdentity EID.
            let mut bad_in_sa = make_recip_sa(1);
            let mut raw_in: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(bad_in_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: bstr_w_ascii(b"Spoofed Draft User"),
                    address: bstr_w_ascii(b"SMTP:spoof@example.invalid"),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(bad_in_sa), S_OK);
            let mut one: ULONG = 1;
            assert_eq!(
                BMAPIAddress(
                    &mut info,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut one,
                    &mut bad_in_sa,
                    0,
                    0
                ),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            free_recip_sa(bad_in_sa, 1);

            // Install real WH_CALLWNDPROC hook for modal UI testing.
            let hook_ptr = test_address_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let hook = SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                ptr::null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hook, 0);
            let hook_guard = TestHookGuard(hook);

            let owner = create_owner_window();
            assert!(!owner.is_null());

            // Pre-select s2 (MAPI_CC = 2) via input SAFEARRAY, pick s2 + s3 in modal dialog.
            let mut in_sa = make_recip_sa(1);
            let (s2_eid_sz, s2_eid_bstr) = encode_sid_eid_w(s2);
            assert_eq!(SafeArrayAccessData(in_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 2,
                    name: bstr_w_ascii(b"Ignored Alias"),
                    address: bstr_w_ascii(b"SMTP:ignored@example.invalid"),
                    ul_eid_size: s2_eid_sz,
                    _pad: 0,
                    eid: s2_eid_bstr,
                },
            );
            assert_eq!(SafeArrayUnaccessData(in_sa), S_OK);

            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::SelectAndOk),
                    select_sids: vec![s2, s3],
                    owner_check: owner as usize,
                    ..Default::default()
                };
            });
            let mut io_count: ULONG = 1;
            let mut out_handle: ULONG_PTR = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    owner as usize as ULONG,
                    &mut cap_bstr,
                    1,
                    &mut lbl_bstr,
                    &mut io_count,
                    &mut in_sa,
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(io_count, 2);
            assert_ne!(out_handle, 0);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                assert_eq!(st.cap_title, "Pick Recipients");
                assert_eq!(st.cap_label, "Custom To:");
                assert!(st.cap_owner_disabled);
                assert!(st.cap_sids.contains(&s1));
                assert!(st.cap_sids.contains(&s2));
                assert!(st.cap_sids.contains(&s3));
                assert_eq!(st.cap_init_selected, vec![s2]);
            });
            free_recip_sa(in_sa, 1);

            // Unpack via BMAPIGetAddress into a 3-element SAFEARRAY (preserving tail slot 2).
            let mut out_sa = make_recip_sa(3);
            let tail_sentinel = bstr_w_ascii(b"TailKeep");
            let old_slot0 = bstr_w_ascii(b"OldSlot0");
            assert_eq!(SafeArrayAccessData(out_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: old_slot0,
                    address: ptr::null_mut(),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>().add(2),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: tail_sentinel,
                    address: ptr::null_mut(),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(out_sa), S_OK);

            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, io_count, &mut out_sa),
                SUCCESS_SUCCESS
            );
            // Second read on consumed handle fails as stale.
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, io_count, &mut out_sa),
                MAPI_E_INVALID_RECIPS
            );

            assert_eq!(SafeArrayAccessData(out_sa, &mut raw_in), S_OK);
            let r0 = ptr::read_unaligned(raw_in.cast::<VbRecip>());
            let r1 = ptr::read_unaligned(raw_in.cast::<VbRecip>().add(1));
            let r2 = ptr::read_unaligned(raw_in.cast::<VbRecip>().add(2));
            assert_eq!(r0.ul_recip_class, 2);
            assert_eq!(read_bstr_w(r0.name), format!("Session {s2}"));
            assert_eq!(read_bstr_w(r0.address), format!("LOCAL:SESSION-{s2}"));
            assert_eq!(r1.ul_recip_class, 1);
            assert_eq!(read_bstr_w(r1.name), format!("Session {s3}"));
            assert_eq!(read_bstr_w(r1.address), format!("LOCAL:SESSION-{s3}"));
            assert_eq!(read_bstr_w(r2.name), "TailKeep");
            assert_eq!(SafeArrayUnaccessData(out_sa), S_OK);
            free_recip_sa(out_sa, 3);

            // Count mismatch consumes and frees the handle.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::SelectAndOk),
                    select_sids: vec![s2],
                    ..Default::default()
                };
            });
            io_count = 0;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(io_count, 1);
            let mut small_sa = make_recip_sa(2);
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 2, &mut small_sa),
                MAPI_E_INVALID_RECIPS
            );
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 1, &mut small_sa),
                MAPI_E_INVALID_RECIPS
            );
            free_recip_sa(small_sa, 2);

            // c_recipients == 0 frees a valid handle and rejects stale subsequent call.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::SelectAndOk),
                    select_sids: vec![s2],
                    ..Default::default()
                };
            });
            io_count = 0;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 0, ptr::null_mut()),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 0, ptr::null_mut()),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 1, ptr::null_mut()),
                MAPI_E_INVALID_RECIPS
            );
            assert_eq!(BMAPIGetAddress(0, 0, ptr::null_mut()), SUCCESS_SUCCESS);

            // Cancel and WM_CLOSE -> MAPI_USER_ABORT without mutating outputs.
            for act in [HookAction::Cancel, HookAction::Close] {
                HOOK_STATE.with(|s| {
                    *s.borrow_mut() = HookState {
                        armed: true,
                        action: Some(act),
                        ..Default::default()
                    };
                });
                let mut h_keep: ULONG_PTR = 0xCAFE;
                let mut n_keep: ULONG = 0;
                assert_eq!(
                    BMAPIAddress(
                        &mut h_keep,
                        s1,
                        0,
                        &mut ptr::null_mut(),
                        1,
                        &mut ptr::null_mut(),
                        &mut n_keep,
                        ptr::null_mut(),
                        0,
                        0
                    ),
                    MAPI_USER_ABORT
                );
                assert_eq!(h_keep, 0xCAFE);
            }

            // Reentrancy guard inside hook.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::Reentrant),
                    logoff_sid: s1,
                    ..Default::default()
                };
            });
            io_count = 0;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    0,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(io_count, 0);
            assert_eq!(out_handle, 0);
            HOOK_STATE.with(|s| assert_eq!(s.borrow().cap_reentrant_rc, MAPI_E_FAILURE));

            // Post-callback revalidation: caller output made PAGE_READONLY during modal dialog.
            let rw_page = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!rw_page.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    rw_page.add(PAGE_STRIDE) as LPVOID,
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let out_h_ptr = rw_page.cast::<ULONG_PTR>();
            let out_n_ptr = rw_page.add(16).cast::<ULONG>();
            ptr::write_unaligned(out_h_ptr, 0);
            ptr::write_unaligned(out_n_ptr, 0);
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::ProtectOutReadOnly),
                    protect_addr: rw_page as usize,
                    ..Default::default()
                };
            });
            assert_eq!(
                BMAPIAddress(
                    out_h_ptr,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    out_n_ptr,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );
            let _ = VirtualFree(rw_page as LPVOID, 0, MEM_RELEASE);

            // Post-callback revalidation: owner destroyed inside hook.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::DestroyOwner),
                    owner_check: owner as usize,
                    ..Default::default()
                };
            });
            io_count = 0;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    owner as usize as ULONG,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );

            // Post-callback revalidation: selected target session logged off inside hook.
            let mut s_drop: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s_drop),
                SUCCESS_SUCCESS
            );
            let _s_drop_guard = TestSessionGuard(s_drop);
            let mut drop_sa = make_recip_sa(1);
            let (sd_sz, sd_bstr) = encode_sid_eid_w(s_drop);
            assert_eq!(SafeArrayAccessData(drop_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: ptr::null_mut(),
                    address: ptr::null_mut(),
                    ul_eid_size: sd_sz,
                    _pad: 0,
                    eid: sd_bstr,
                },
            );
            assert_eq!(SafeArrayUnaccessData(drop_sa), S_OK);
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::LogoffTarget),
                    logoff_sid: s_drop,
                    ..Default::default()
                };
            });
            io_count = 1;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    &mut drop_sa,
                    0,
                    0
                ),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            free_recip_sa(drop_sa, 1);

            // Post-callback revalidation: caller session logged off inside hook.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::LogoffCaller),
                    logoff_sid: s1,
                    ..Default::default()
                };
            });
            io_count = 0;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut ptr::null_mut(),
                    1,
                    &mut ptr::null_mut(),
                    &mut io_count,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_INVALID_SESSION
            );

            hook_guard.unhook();
            SysFreeString(cap_bstr);
            SysFreeString(lbl_bstr);
        }
    }

    #[test]
    fn adversarial_dialog_phase_listbox_identity_and_heap_revalidation() {
        assert!(!crate::macos::active(), "unit tests must stay headless");
        unsafe {
            let mut s_only: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s_only),
                SUCCESS_SUCCESS
            );
            let _s_only_guard = TestSessionGuard(s_only);
            let hook_ptr = test_address_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let hook = SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                ptr::null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hook, 0);
            let hook_guard = TestHookGuard(hook);

            let mut empty: BSTR = ptr::null_mut();

            // 1. Live listbox replacement during population with a single row fails cleanly.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::ReplaceListDuringInit),
                    ..Default::default()
                };
            });
            let mut h_val: ULONG_PTR = 0x1111;
            let mut n_val: ULONG = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut h_val,
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    &mut n_val,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(h_val, 0x1111);
            HOOK_STATE.with(|s| assert!(s.borrow().nested_fired));

            // 2. Monotonic phase: cancel + nested IDOK/LBN_DBLCLK during SW_HIDE,
            //    pre-visible EndDialog, or SWP_HIDEWINDOW stays MAPI_USER_ABORT.
            for act in [
                HookAction::CancelThenOkOnHide,
                HookAction::DirectEndDialogThenOkOnHide,
                HookAction::DirectEndDialogThenOkBeforeVisible,
                HookAction::HideViaSwpThenOkInCollect,
                HookAction::CancelInCollectOnOk,
                HookAction::CancelInCollectOnDblClk,
                HookAction::CancelDuringInit,
            ] {
                HOOK_STATE.with(|s| {
                    *s.borrow_mut() = HookState {
                        armed: true,
                        action: Some(act),
                        ..Default::default()
                    };
                });
                let mut keep_h: ULONG_PTR = 0x4242;
                let mut keep_n: ULONG = 0;
                assert_eq!(
                    BMAPIAddress(
                        &mut keep_h,
                        s_only,
                        0,
                        &mut empty,
                        1,
                        &mut empty,
                        &mut keep_n,
                        ptr::null_mut(),
                        0,
                        0
                    ),
                    MAPI_USER_ABORT
                );
                assert_eq!(keep_h, 0x4242);
                HOOK_STATE.with(|s| assert!(s.borrow().nested_fired));
            }

            // 3. DestroyWindow nested inside collect_selected fails cleanly without turning into OK.
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::DestroyInCollectOnOk),
                    ..Default::default()
                };
            });
            h_val = 0x3333;
            n_val = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut h_val,
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    &mut n_val,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(h_val, 0x3333);
            HOOK_STATE.with(|s| assert!(s.borrow().nested_fired));

            // 4. Listbox replaced before OK even when edit_fields == 0 (browse-only) or edit_fields == 1.
            for ef in [0u32, 1u32] {
                HOOK_STATE.with(|s| {
                    *s.borrow_mut() = HookState {
                        armed: true,
                        action: Some(HookAction::ReplaceListBeforeOk),
                        select_sids: if ef > 0 { vec![s_only] } else { Vec::new() },
                        ..Default::default()
                    };
                });
                h_val = 0x5555;
                n_val = 0;
                assert_eq!(
                    BMAPIAddress(
                        &mut h_val,
                        s_only,
                        0,
                        &mut empty,
                        ef,
                        &mut empty,
                        &mut n_val,
                        ptr::null_mut(),
                        0,
                        0
                    ),
                    MAPI_E_FAILURE
                );
                assert_eq!(h_val, 0x5555);
            }

            // 5. Output heap identity revalidation: process-heap block (block start + interior +8) freed.
            let proc_heap = GetProcessHeap();
            let proc_block = HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, 32) as *mut u8;
            assert!(!proc_block.is_null());
            let proc_h = proc_block.cast::<ULONG_PTR>();
            let proc_n = proc_block.add(8).cast::<ULONG>();
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::HeapFreeOut),
                    heap_handle: proc_heap as usize,
                    heap_block: proc_block as usize,
                    ..Default::default()
                };
            });
            assert_eq!(
                BMAPIAddress(
                    proc_h,
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    proc_n,
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );

            // 6. Private-heap output freed + reallocated with different size, and private-heap HeapDestroy.
            let priv_heap = HeapCreate(0, 0, 0);
            assert!(!priv_heap.is_null());
            let priv_block = HeapAlloc(priv_heap, HEAP_ZERO_MEMORY, 32) as *mut u8;
            assert!(!priv_block.is_null());
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::HeapFreeAndReuseDifferentSize),
                    heap_handle: priv_heap as usize,
                    heap_block: priv_block as usize,
                    reuse_size: 64,
                    ..Default::default()
                };
            });
            assert_eq!(
                BMAPIAddress(
                    priv_block.cast::<ULONG_PTR>(),
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    priv_block.add(8).cast::<ULONG>(),
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );
            let reused_block = HOOK_STATE.with(|s| s.borrow().heap_block as LPVOID);
            if !reused_block.is_null() {
                let _ = HeapFree(priv_heap, 0, reused_block);
            }

            let priv_block2 = HeapAlloc(priv_heap, HEAP_ZERO_MEMORY, 32) as *mut u8;
            assert!(!priv_block2.is_null());
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::HeapDestroyOut),
                    heap_handle: priv_heap as usize,
                    ..Default::default()
                };
            });
            assert_eq!(
                BMAPIAddress(
                    priv_block2.cast::<ULONG_PTR>(),
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    priv_block2.add(8).cast::<ULONG>(),
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );

            // 7. VirtualAlloc output released and reallocated at the same VA fails via GuestReservation generation.
            let va_page = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!va_page.is_null());
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::VirtualFreeReuseOut),
                    protect_addr: va_page as usize,
                    ..Default::default()
                };
            });
            assert_eq!(
                BMAPIAddress(
                    va_page.cast::<ULONG_PTR>(),
                    s_only,
                    0,
                    &mut empty,
                    1,
                    &mut empty,
                    va_page.add(16).cast::<ULONG>(),
                    ptr::null_mut(),
                    0,
                    0
                ),
                MAPI_E_FAILURE
            );
            let re_va = HOOK_STATE.with(|s| s.borrow().protect_addr as LPVOID);
            if !re_va.is_null() {
                let _ = VirtualFree(re_va, 0, MEM_RELEASE);
            }

            hook_guard.unhook();
        }
    }

    #[test]
    fn edit_fields_zero_promotion_and_ffff_label_prefix_bound() {
        assert!(!crate::macos::active(), "unit tests must stay headless");
        unsafe {
            let mut s1: LHANDLE = 0;
            let mut s2: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s1),
                SUCCESS_SUCCESS
            );
            let _s1_guard = TestSessionGuard(s1);
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut s2),
                SUCCESS_SUCCESS
            );
            let _s2_guard = TestSessionGuard(s2);

            let hook_ptr = test_address_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let hook = SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                ptr::null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hook, 0);
            let hook_guard = TestHookGuard(hook);

            let mut empty: BSTR = ptr::null_mut();
            let mut custom_lbl = bstr_a(b"Promoted To:");

            // 1. edit_fields == 0 with MAPI_TO initial recipient promotes to selectable To picker
            //    with custom label (matching retail msoe.dll 0x47997..0x47a18).
            let mut to_sa = make_recip_sa(1);
            let (s2_sz, s2_eid) = encode_sid_eid_w(s2);
            let mut raw_in: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(to_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: MAPI_TO,
                    name: ptr::null_mut(),
                    address: ptr::null_mut(),
                    ul_eid_size: s2_sz,
                    _pad: 0,
                    eid: s2_eid,
                },
            );
            assert_eq!(SafeArrayUnaccessData(to_sa), S_OK);

            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::SelectAndOk),
                    select_sids: vec![s2],
                    ..Default::default()
                };
            });
            let mut io_count: ULONG = 1;
            let mut out_handle: ULONG_PTR = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut empty,
                    0,
                    &mut custom_lbl,
                    &mut io_count,
                    &mut to_sa,
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(io_count, 1);
            assert_ne!(out_handle, 0);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert_eq!(st.cap_label, "Promoted To:");
                assert_eq!(st.cap_init_selected, vec![s2]);
            });
            let mut out_sa = make_recip_sa(1);
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, io_count, &mut out_sa),
                SUCCESS_SUCCESS
            );
            assert_eq!(SafeArrayAccessData(out_sa, &mut raw_in), S_OK);
            let got = ptr::read_unaligned(raw_in.cast::<VbRecip>());
            assert_eq!(got.ul_recip_class, MAPI_TO);
            assert_eq!(read_bstr_w(got.name), format!("Session {s2}"));
            assert_eq!(SafeArrayUnaccessData(out_sa), S_OK);
            free_recip_sa(out_sa, 1);
            free_recip_sa(to_sa, 1);

            // 2. edit_fields == 0 with MAPI_CC initial recipient promotes to selectable (2),
            //    keeping MAPI_CC and using default "To / Cc:" label (custom label is To-only).
            let mut cc_sa = make_recip_sa(1);
            let (s2_sz2, s2_eid2) = encode_sid_eid_w(s2);
            assert_eq!(SafeArrayAccessData(cc_sa, &mut raw_in), S_OK);
            ptr::write_unaligned(
                raw_in.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 2,
                    name: ptr::null_mut(),
                    address: ptr::null_mut(),
                    ul_eid_size: s2_sz2,
                    _pad: 0,
                    eid: s2_eid2,
                },
            );
            assert_eq!(SafeArrayUnaccessData(cc_sa), S_OK);

            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::SelectAndOk),
                    select_sids: vec![s2],
                    ..Default::default()
                };
            });
            io_count = 1;
            out_handle = 0;
            assert_eq!(
                BMAPIAddress(
                    &mut out_handle,
                    s1,
                    0,
                    &mut empty,
                    0,
                    &mut custom_lbl,
                    &mut io_count,
                    &mut cc_sa,
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(io_count, 1);
            assert_ne!(out_handle, 0);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert_eq!(st.cap_label, "To / Cc:");
                assert_eq!(st.cap_init_selected, vec![s2]);
            });
            assert_eq!(
                BMAPIGetAddress(out_handle as ULONG, 0, ptr::null_mut()),
                SUCCESS_SUCCESS
            );
            free_recip_sa(cc_sa, 1);

            // 3. U+FFFF-prefixed 4095-unit label stays bounded to 4095 UTF-16 units incl. U+200B escape.
            let mut max_ffff_label = String::with_capacity(3 + MAX_DIALOG_STR_CCH);
            max_ffff_label.push('\u{ffff}');
            for _ in 0..MAX_DIALOG_STR_CCH {
                max_ffff_label.push('A');
            }
            let template = build_address_template("Cap", &max_ffff_label, 1);
            let token = NEXT_DIALOG_TOKEN.fetch_add(1, Ordering::Relaxed);
            let dlg_session = Rc::new(AddressDialogSession {
                token,
                hwnd: Cell::new(0),
                dlg_win: RefCell::new(None),
                list_win: RefCell::new(None),
                phase: Cell::new(DialogPhase::Init),
                ended_by_us: Cell::new(false),
                edit_fields: 1,
                rows: vec![DirectoryRow {
                    sid: s1,
                    recip_class: MAPI_TO,
                    name: session_identity_name(s1),
                    address: session_identity_address(s1),
                    entry_id: make_local_entry_id(4, s1),
                    initially_selected: false,
                }],
                selected: RefCell::new(None),
                error: Cell::new(0),
            });
            ACTIVE_ADDRESS_DLGS.with(|stack| stack.borrow_mut().push(dlg_session.clone()));
            let _dlg_guard = DialogSessionGuard(token);
            HOOK_STATE.with(|s| {
                *s.borrow_mut() = HookState {
                    armed: true,
                    action: Some(HookAction::Cancel),
                    ..Default::default()
                };
            });
            let proc = user32::register_typed_host_wndproc(address_dialog_proc);
            let res = dialog::DialogBoxIndirectParamW(
                ptr::null_mut(),
                template.as_ptr(),
                ptr::null_mut(),
                proc,
                token as LPARAM,
            );
            assert_eq!(res, IDCANCEL as isize);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                let units: Vec<u16> = st.cap_label.encode_utf16().collect();
                assert_eq!(units.len(), MAX_DIALOG_STR_CCH);
                assert_eq!(units[0], 0x200B);
                assert_eq!(units[1], 0xFFFF);
            });

            hook_guard.unhook();
            SysFreeString(custom_lbl);
        }
    }

    #[test]
    fn handle_table_enforces_count_and_byte_caps() {
        let mut table = AddressHandleTable::default();
        let huge = MAX_RETAINED_ADDRESS_BYTES + 1;
        assert_eq!(
            insert_address_handle_in(&mut table, Vec::new(), huge),
            Err(MAPI_E_INSUFFICIENT_MEMORY)
        );
        for _ in 0..MAX_ADDRESS_HANDLES {
            assert!(insert_address_handle_in(&mut table, Vec::new(), 64).is_ok());
        }
        assert_eq!(
            insert_address_handle_in(&mut table, Vec::new(), 64),
            Err(MAPI_E_INSUFFICIENT_MEMORY)
        );
    }
}
