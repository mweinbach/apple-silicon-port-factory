//! Verified retail Windows x64 `cryptui.dll!CryptUIDlgSelectCA` guest-local
//! modal implementation replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `CryptUIDlgSelectCA` (Wine 12 `dlls/cryptui/cryptui.spec` line 4:
//!   `4 stub CryptUIDlgSelectCA`, ordinal `#4`; retail Windows x64 `cryptui.dll`
//!   ordinal `#20`).
//!
//! # Verified static ABI evidence
//! Read-only static inspection via `xcrun llvm-objdump -p -d --x86-asm-syntax=intel`
//! and CodeView `S_PUB32` inspection against:
//! - Microsoft Windows 10 x64 `cryptui.dll` `10.0.19041`
//!   (SHA-256 `6fb8004a88309283d4ce479c754f6bf53c3b58a88e3b170ed4cb3facd965b719`,
//!   retail `#20`, RVA `0x28330`, PDB `cryptui.pdb` SHA-256
//!   `8c4148ecd6de53297c7ee93d1d7b51c2d532fc646248af5faa62d192ea4d0482`), and
//! - Microsoft Windows 11 x64 `cryptui.dll` `10.0.26100.712`
//!   (SHA-256 `2504d12ef2a64881c4a4453cb64f6f6ea70fd74b0f41014fa7e6a53a599e4628`,
//!   retail `#20`, RVA `0x301f0`, dialog proc `SelectPolicyServerDialogProc`
//!   RVA `0x2fb50`, list builder `AddPolicyServerToList` RVA `0x2f544`,
//!   PDB `cryptui.pdb` SHA-256
//!   `ab18af6e091b1c9fd034a1ea9a8e3b7f7089a6b1f0714e50aca6c3baced82099`).
//!
//! ## Exact Win64 ABI & behavioral semantics
//! - Signature:
//!   `PCCRYPTUI_CA_CONTEXT WINAPI CryptUIDlgSelectCA(PCCRYPTUI_SELECT_CA_STRUCT pCryptUISelectCA)`
//! - Input `CRYPTUI_SELECT_CA_STRUCT` is 72 bytes (`0x48`):
//!   - `+0x00`: `dwSize` (must be `0x48`, else `SetLastError(E_INVALIDARG)` -> `NULL`)
//!   - `+0x08`: `hwndParent`
//!   - `+0x10`: `dwFlags` (bit 0 `CRYPTUI_DLG_SELECT_CA_FROM_NETWORK = 0x1` requests
//!     Active Directory / DS CA enumeration via `CAUtilRetrieveCAFromCertType`;
//!     when bit 0 is clear, `cCAContext` must be `> 0`, else `E_INVALIDARG`)
//!   - `+0x18`: `wszTitle` (optional UTF-16 dialog caption)
//!   - `+0x20`: `wszDisplayString` (optional UTF-16 prompt text for control `0x042c`)
//!   - `+0x28`: `cCAContext` (count of explicit local CA entries)
//!   - `+0x30`: `rgpCAContext` (`cCAContext` pointers to `CRYPTUI_CA_CONTEXT`,
//!     each 24 bytes `0x18` with `dwSize == 0x18`, else `E_INVALIDARG`)
//!   - `+0x38`: `pSelectCACallback` (optional `BOOL WINAPI(PCCRYPTUI_CA_CONTEXT, BOOL *pfInitialSelected, void *pvCallbackData)`)
//!   - `+0x40`: `pvCallbackData`
//! - Active Directory / DS boundary (no AD / no network):
//!   - When `(dwFlags & 0x1) != 0` and `cCAContext == 0`: AD enumeration is
//!     unavailable -> fails honestly with `ERROR_NOT_SUPPORTED` (`50`) and returns `NULL`.
//!   - When `(dwFlags & 0x1) != 0` and `cCAContext > 0`: AD lookup yields zero
//!     directory entries and execution proceeds with the validated explicit local
//!     `rgpCAContext[0..cCAContext]` entries, matching retail `0x180030370..0x180030373`.
//! - Filtering, deduplication, and initial selection (`0x1800306c1..0x1800307ab`, `0x18002f544..0x18002f6c9`):
//!   - Invokes `pSelectCACallback(&tempCA, &fInitialSelected, pvCallbackData)` with
//!     `tempCA.dwSize = 0x18` and `fInitialSelected = FALSE` for each explicit entry.
//!     Entries returning `FALSE` are excluded.
//!   - Deduplicates remaining entries case-insensitively on `(pwszCAName, pwszCAMachineName)`
//!     (`_wcsicmp`); duplicates are skipped without updating initial selection.
//!   - Entries with `pwszCAMachineName == NULL` are omitted from list display
//!     (`AddPolicyServerToList` `0x18002f5d7`).
//!   - Initially selects the last displayed entry whose callback set
//!     `*pfInitialSelected != 0`, or index `0` if none was flagged. If zero entries
//!     are displayed, disables `IDOK` (`0x18002fdb9..0x18002fdda`).
//! - Genuine Win32 modal dialog (`DialogBoxIndirectParamW`) with retail control IDs:
//!   - Prompt `Static` `0x042c`, selectable `ListBox` `0x042d`, `IDOK` (`1`), `IDCANCEL` (`2`).
//!   - Accepts via `IDOK` or `LBN_DBLCLK` (`NM_DBLCLK`) only when a valid entry is
//!     selected; cancels cleanly via `IDCANCEL` or `WM_CLOSE`.
//!   - Clears `LastError` to `0` when the modal dialog completes normally
//!     (`0x1800307fe..0x180030800`), returning `NULL` on cancel or a `LocalAlloc(LPTR, 0x18)`
//!     `CRYPTUI_CA_CONTEXT` with `dwSize = 0` (`0x180030977..0x1800309ad`) and
//!     `LocalAlloc`'d `pwszCAName` / `pwszCAMachineName` freeable by `CryptUIDlgFreeCAContext`.
//!
//! # Scope and invariants
//! - Strictly local explicit CA entries only: zero AD/LDAP/network queries, zero
//!   host mutations, zero credential prompts.
//! - Zero headless auto-acceptance: in non-interactive headless sessions without
//!   an active guest Win32 hook driver, fails honestly with `NULL` and
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Snapshots all guest structs, pointer arrays, and UTF-16 strings with checked
//!   unaligned reads before invoking any guest callback or modal loop; passes
//!   monotonic integer session tokens (never Rust pointers) in `lParam`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::kernel32::memory::{inaccessible, read_terminated_bytes, LocalAlloc, LocalFree};
use crate::kernel32::threadpool::valid_callback;
use crate::strings::to_wide_z;
use crate::teb::{set_last_error, thread_id};
use crate::types::{
    err, BOOL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, HANDLE, HWND, LPCWSTR,
};
use crate::user32::{
    self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

const LPTR: u32 = 0x0040;

const CRYPTUI_DLG_SELECT_CA_FROM_NETWORK: u32 = 0x0000_0001;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const MAX_CA_CONTEXTS: u32 = 0x1000;
const MAX_STRING_UNITS: usize = 4096;
// `user32::dialog::TemplateCursor` caps template strings at 4096 code units incl. NUL.
const MAX_DIALOG_STR_CCH: usize = 4095;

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
const LB_GETCURSEL: u32 = 0x0188;
const LB_SETITEMDATA: u32 = 0x019A;

const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
// Retail cryptui.dll dialog 0xdd control IDs (`SelectPolicyServerDialogProc` RVA 0x2fb50).
const IDC_SELECT_CA_PROMPT: i32 = 0x042C;
const IDC_SELECT_CA_LIST: i32 = 0x042D;

const DEFAULT_TITLE: &str = "Select Certification Authority";
const DEFAULT_PROMPT: &str = "Select a Certification Authority from the list:";

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiCaContext {
    dw_size: u32,
    _pad0: u32,
    pwsz_ca_name: *mut u16,
    pwsz_ca_machine_name: *mut u16,
}
const _: () = assert!(size_of::<CryptUiCaContext>() == 0x18);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiSelectCaStruct {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    wsz_title: LPCWSTR,
    wsz_display_string: LPCWSTR,
    c_ca_context: u32,
    _pad2: u32,
    rgp_ca_context: *const *const CryptUiCaContext,
    p_select_ca_callback: usize,
    pv_callback_data: usize,
}
const _: () = assert!(size_of::<CryptUiSelectCaStruct>() == 0x48);

#[derive(Clone)]
struct CaEntry {
    name: Option<Vec<u16>>,
    machine: Option<Vec<u16>>,
}

impl CaEntry {
    fn display_row(&self) -> String {
        let name = self
            .name
            .as_deref()
            .map(String::from_utf16_lossy)
            .unwrap_or_default();
        let machine = self
            .machine
            .as_deref()
            .map(String::from_utf16_lossy)
            .unwrap_or_default();
        format!("{name}\t{machine}")
    }
}

// ---------------------------------------------------------------------------
// Checked guest memory, case-insensitive deduplication, and LocalAlloc helpers
// ---------------------------------------------------------------------------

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

unsafe fn read_optional_wide(ptr: LPCWSTR) -> Result<Option<Vec<u16>>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_STRING_UNITS)
        .map_err(|_| E_INVALIDARG as u32)?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect(),
    ))
}

fn wide_eq_ignore_case(a: &[u16], b: &[u16]) -> bool {
    let mut ia = char::decode_utf16(a.iter().copied())
        .flat_map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER).to_lowercase());
    let mut ib = char::decode_utf16(b.iter().copied())
        .flat_map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER).to_lowercase());
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return true,
            (Some(ca), Some(cb)) if ca == cb => continue,
            _ => return false,
        }
    }
}

fn opt_wide_eq_ignore_case(a: Option<&[u16]>, b: Option<&[u16]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => wide_eq_ignore_case(x, y),
        _ => false,
    }
}

fn entry_matches_ignore_case(a: &CaEntry, b: &CaEntry) -> bool {
    opt_wide_eq_ignore_case(a.name.as_deref(), b.name.as_deref())
        && opt_wide_eq_ignore_case(a.machine.as_deref(), b.machine.as_deref())
}

unsafe fn alloc_wide_copy(units: &[u16]) -> Result<*mut u16, u32> {
    let bytes = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<u16>()))
        .ok_or(E_OUTOFMEMORY as u32)?;
    let ptr = LocalAlloc(LPTR, bytes) as *mut u16;
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY as u32);
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
    }
    write_unaligned(ptr.add(units.len()), 0);
    Ok(ptr)
}

unsafe fn alloc_output_ca_context(entry: &CaEntry) -> Result<*mut c_void, u32> {
    let ctx_ptr = LocalAlloc(LPTR, size_of::<CryptUiCaContext>()) as *mut CryptUiCaContext;
    if ctx_ptr.is_null() {
        return Err(E_OUTOFMEMORY as u32);
    }
    let name_ptr = match entry.name.as_deref() {
        Some(units) => match alloc_wide_copy(units) {
            Ok(p) => p,
            Err(code) => {
                LocalFree(ctx_ptr as HANDLE);
                return Err(code);
            }
        },
        None => null_mut(),
    };
    let machine_ptr = match entry.machine.as_deref() {
        Some(units) => match alloc_wide_copy(units) {
            Ok(p) => p,
            Err(code) => {
                if !name_ptr.is_null() {
                    LocalFree(name_ptr as HANDLE);
                }
                LocalFree(ctx_ptr as HANDLE);
                return Err(code);
            }
        },
        None => null_mut(),
    };

    // Retail `CryptUIDlgSelectCA` (RVA 0x30979) zero-initializes the returned
    // 24-byte `CRYPTUI_CA_CONTEXT` (`dwSize == 0`) and populates only `pwszCAName`
    // and `pwszCAMachineName`.
    write_unaligned(
        ctx_ptr,
        CryptUiCaContext {
            dw_size: 0,
            _pad0: 0,
            pwsz_ca_name: name_ptr,
            pwsz_ca_machine_name: machine_ptr,
        },
    );
    Ok(ctx_ptr as *mut c_void)
}

// ---------------------------------------------------------------------------
// Dialog template builder and genuine Win32 modal CA selection dialog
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

fn build_select_ca_template(title: &str, prompt: &str) -> Vec<u8> {
    let mut b = TemplateBuilder::new(title, 280, 176);
    b.control(
        CLASS_STATIC,
        IDC_SELECT_CA_PROMPT,
        SS_NOPREFIX,
        [10, 10, 260, 20],
        prompt,
    );
    b.control(
        CLASS_LISTBOX,
        IDC_SELECT_CA_LIST,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS,
        [10, 34, 260, 112],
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

struct SelectCaSession {
    token: usize,
    hwnd: Cell<usize>,
    entries: Vec<CaEntry>,
    initial_selected: Option<usize>,
    selected: RefCell<Option<CaEntry>>,
    error: Cell<u32>,
}

static NEXT_SESSION_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_SELECT_CA: RefCell<Vec<Rc<SelectCaSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_SELECT_CA.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl SelectCaSession {
    unsafe fn sync_ok_enabled(&self, hwnd: HWND) {
        let sel = dialog::SendDlgItemMessageW(hwnd, IDC_SELECT_CA_LIST, LB_GETCURSEL, 0, 0);
        let has_valid = usize::try_from(sel)
            .ok()
            .is_some_and(|idx| idx < self.entries.len());
        let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
        if !ok_btn.is_null() {
            window::EnableWindow(ok_btn, has_valid as BOOL);
        }
    }

    unsafe fn accept_current(&self, hwnd: HWND) {
        let sel = dialog::SendDlgItemMessageW(hwnd, IDC_SELECT_CA_LIST, LB_GETCURSEL, 0, 0);
        let Some(entry) = usize::try_from(sel)
            .ok()
            .and_then(|idx| self.entries.get(idx))
            .cloned()
        else {
            return;
        };
        *self.selected.borrow_mut() = Some(entry);
        dialog::EndDialog(hwnd, IDOK as isize);
    }
}

unsafe extern "win64" fn select_ca_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_SELECT_CA.with(|stack| {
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

            for (idx, entry) in session.entries.iter().enumerate() {
                let row = to_wide_z(&entry.display_row());
                let added = dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_SELECT_CA_LIST,
                    LB_ADDSTRING,
                    0,
                    row.as_ptr() as LPARAM,
                );
                if added >= 0 {
                    dialog::SendDlgItemMessageW(
                        hwnd,
                        IDC_SELECT_CA_LIST,
                        LB_SETITEMDATA,
                        added as WPARAM,
                        idx as LPARAM,
                    );
                }
            }

            if session.entries.is_empty() {
                // Retail `SelectPolicyServerDialogProc` (RVA 0x2fdb9..0x2fdda):
                // disable IDOK when no selectable CA entry is present.
                let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
                if !ok_btn.is_null() {
                    window::EnableWindow(ok_btn, FALSE);
                }
                let cancel_btn = dialog::GetDlgItem(hwnd, IDCANCEL);
                if !cancel_btn.is_null() {
                    input::SetFocus(cancel_btn);
                    return 0;
                }
                return 1;
            }

            let init_idx = session
                .initial_selected
                .unwrap_or(0)
                .min(session.entries.len() - 1);
            dialog::SendDlgItemMessageW(hwnd, IDC_SELECT_CA_LIST, LB_SETCURSEL, init_idx, 0);
            session.sync_ok_enabled(hwnd);

            let list = dialog::GetDlgItem(hwnd, IDC_SELECT_CA_LIST);
            if !list.is_null() {
                input::SetFocus(list);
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
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 1;
                    }
                    session.accept_current(hwnd);
                    1
                }
                (IDCANCEL, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDCANCEL);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    *session.selected.borrow_mut() = None;
                    dialog::EndDialog(hwnd, IDCANCEL as isize);
                    1
                }
                (IDC_SELECT_CA_LIST, LBN_SELCHANGE) => {
                    session.sync_ok_enabled(hwnd);
                    1
                }
                (IDC_SELECT_CA_LIST, LBN_DBLCLK) => {
                    session.accept_current(hwnd);
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            *session.selected.borrow_mut() = None;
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

// ---------------------------------------------------------------------------
// Exported Win64 API
// ---------------------------------------------------------------------------

/// Retail `cryptui.dll!CryptUIDlgSelectCA` (Wine `#4`, retail `#20`, RVA `0x301f0`).
///
/// Validates `CRYPTUI_SELECT_CA_STRUCT` (`0x48` bytes) and explicit local
/// `CRYPTUI_CA_CONTEXT` entries (`0x18` bytes each), invokes the optional filter
/// callback, deduplicates entries case-insensitively, and presents a genuine
/// local Win32 modal CA selection dialog without Active Directory queries or
/// headless auto-acceptance.
pub unsafe extern "win64" fn CryptUIDlgSelectCA(p_select_ca: *const c_void) -> *mut c_void {
    if p_select_ca.is_null() || inaccessible(p_select_ca as usize, size_of::<u32>(), false).is_some()
    {
        set_last_error(E_INVALIDARG as u32);
        return null_mut();
    }
    let dw_size = read_unaligned(p_select_ca as *const u32);
    if dw_size != size_of::<CryptUiSelectCaStruct>() as u32
        || inaccessible(
            p_select_ca as usize,
            size_of::<CryptUiSelectCaStruct>(),
            false,
        )
        .is_some()
    {
        set_last_error(E_INVALIDARG as u32);
        return null_mut();
    }

    let input = read_unaligned(p_select_ca as *const CryptUiSelectCaStruct);

    let from_network = (input.dw_flags & CRYPTUI_DLG_SELECT_CA_FROM_NETWORK) != 0;
    if !from_network && input.c_ca_context == 0 {
        set_last_error(E_INVALIDARG as u32);
        return null_mut();
    }
    if input.c_ca_context > MAX_CA_CONTEXTS {
        set_last_error(E_INVALIDARG as u32);
        return null_mut();
    }
    if input.p_select_ca_callback != 0 && !valid_callback(input.p_select_ca_callback) {
        set_last_error(E_INVALIDARG as u32);
        return null_mut();
    }

    if let Err(code) = validate_owner(input.hwnd_parent) {
        set_last_error(code);
        return null_mut();
    }

    let title = match read_optional_wide(input.wsz_title) {
        Ok(Some(units)) => String::from_utf16_lossy(&units),
        Ok(None) => DEFAULT_TITLE.to_string(),
        Err(code) => {
            set_last_error(code);
            return null_mut();
        }
    };
    let prompt = match read_optional_wide(input.wsz_display_string) {
        Ok(Some(units)) => String::from_utf16_lossy(&units),
        Ok(None) => DEFAULT_PROMPT.to_string(),
        Err(code) => {
            set_last_error(code);
            return null_mut();
        }
    };

    // Snapshot all explicit local CA contexts before invoking any guest callback.
    let mut raw_entries = Vec::with_capacity(input.c_ca_context as usize);
    if input.c_ca_context > 0 {
        let Some(ptr_array_bytes) =
            (input.c_ca_context as usize).checked_mul(size_of::<*const CryptUiCaContext>())
        else {
            set_last_error(E_INVALIDARG as u32);
            return null_mut();
        };
        if input.rgp_ca_context.is_null()
            || inaccessible(input.rgp_ca_context as usize, ptr_array_bytes, false).is_some()
        {
            set_last_error(E_INVALIDARG as u32);
            return null_mut();
        }
        for i in 0..input.c_ca_context as usize {
            let elem_ptr = read_unaligned(input.rgp_ca_context.add(i));
            if elem_ptr.is_null()
                || inaccessible(elem_ptr as usize, size_of::<u32>(), false).is_some()
            {
                set_last_error(E_INVALIDARG as u32);
                return null_mut();
            }
            let elem_size = read_unaligned(elem_ptr as *const u32);
            if elem_size != size_of::<CryptUiCaContext>() as u32
                || inaccessible(elem_ptr as usize, size_of::<CryptUiCaContext>(), false).is_some()
            {
                set_last_error(E_INVALIDARG as u32);
                return null_mut();
            }
            let raw_ca = read_unaligned(elem_ptr);
            let name = match read_optional_wide(raw_ca.pwsz_ca_name as LPCWSTR) {
                Ok(v) => v,
                Err(code) => {
                    set_last_error(code);
                    return null_mut();
                }
            };
            let machine = match read_optional_wide(raw_ca.pwsz_ca_machine_name as LPCWSTR) {
                Ok(v) => v,
                Err(code) => {
                    set_last_error(code);
                    return null_mut();
                }
            };
            raw_entries.push(CaEntry { name, machine });
        }
    }

    // Active Directory enumeration is unavailable in this local-only runtime.
    // Retail `0x180030370..0x180030373`: fail when AD fails and `cCAContext == 0`;
    // continue with explicit local CA entries when `cCAContext > 0`.
    if from_network && raw_entries.is_empty() {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }

    // Apply optional filter callback and case-insensitive deduplication
    // (`0x1800306c1..0x1800307ab`).
    let mut accepted_entries: Vec<CaEntry> = Vec::with_capacity(raw_entries.len());
    let mut displayed_entries: Vec<CaEntry> = Vec::with_capacity(raw_entries.len());
    let mut initial_selected: Option<usize> = None;

    for entry in &raw_entries {
        let mut f_initial_selected: BOOL = FALSE;
        if input.p_select_ca_callback != 0 {
            let mut name_z: Option<Vec<u16>> = entry.name.as_ref().map(|u| {
                let mut v = Vec::with_capacity(u.len() + 1);
                v.extend_from_slice(u);
                v.push(0);
                v
            });
            let mut machine_z: Option<Vec<u16>> = entry.machine.as_ref().map(|u| {
                let mut v = Vec::with_capacity(u.len() + 1);
                v.extend_from_slice(u);
                v.push(0);
                v
            });
            let cb_ca = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: name_z.as_mut().map_or(null_mut(), Vec::as_mut_ptr),
                pwsz_ca_machine_name: machine_z.as_mut().map_or(null_mut(), Vec::as_mut_ptr),
            };
            let include = crate::call_guest8(
                input.p_select_ca_callback,
                &cb_ca as *const CryptUiCaContext as u64,
                &mut f_initial_selected as *mut BOOL as u64,
                input.pv_callback_data as u64,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL;
            if include == FALSE {
                continue;
            }
        }

        if accepted_entries
            .iter()
            .any(|existing| entry_matches_ignore_case(existing, entry))
        {
            continue;
        }

        accepted_entries.push(entry.clone());
        // Retail `AddPolicyServerToList` (RVA 0x2f5d7) inserts an item only when
        // `pwszCAMachineName != NULL`.
        if entry.machine.is_some() {
            let display_idx = displayed_entries.len();
            displayed_entries.push(entry.clone());
            if f_initial_selected != FALSE {
                initial_selected = Some(display_idx);
            }
        }
    }

    // Re-validate owner window after guest callbacks (a callback may have destroyed it).
    if let Err(code) = validate_owner(input.hwnd_parent) {
        set_last_error(code);
        return null_mut();
    }

    // Zero headless auto-acceptance: refuse modal UI without a live interactive
    // window station or an active guest Win32 hook driver.
    if !interactive() && !misc::has_modal_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return null_mut();
    }

    let template = build_select_ca_template(&title, &prompt);
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(SelectCaSession {
        token,
        hwnd: Cell::new(0),
        entries: displayed_entries,
        initial_selected,
        selected: RefCell::new(None),
        error: Cell::new(0),
    });

    ACTIVE_SELECT_CA.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = SessionGuard(token);

    let proc = user32::register_typed_host_wndproc(select_ca_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        input.hwnd_parent,
        proc,
        token as LPARAM,
    );

    let session_err = session.error.get();
    if session_err != 0 {
        set_last_error(session_err);
        return null_mut();
    }
    if res == -1 {
        return null_mut();
    }

    // Retail `0x1800307fe..0x180030800`: clear LastError whenever DialogBoxParamW != -1.
    set_last_error(0);

    let chosen = session.selected.borrow_mut().take();
    let Some(entry) = chosen else {
        return null_mut();
    };

    match alloc_output_ca_context(&entry) {
        Ok(ptr) => ptr,
        Err(code) => {
            set_last_error(code);
            null_mut()
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::types::TRUE;
    use super::super::CryptUIDlgFreeCAContext;
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::AtomicU32;

    use crate::kernel32::memory::{
        LocalSize, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::teb::last_error;
    use crate::user32::message;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const PAGE_STRIDE: usize = 0x4000;
    const LB_GETCOUNT: u32 = 0x018B;
    const LB_GETTEXT: u32 = 0x0189;
    const LB_GETTEXTLEN: u32 = 0x018A;
    const LB_GETITEMDATA: u32 = 0x0199;

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn read_lb_item(hdlg: HWND, idx: usize) -> String {
        let len = dialog::SendDlgItemMessageW(hdlg, IDC_SELECT_CA_LIST, LB_GETTEXTLEN, idx, 0);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = dialog::SendDlgItemMessageW(
            hdlg,
            IDC_SELECT_CA_LIST,
            LB_GETTEXT,
            idx,
            buf.as_mut_ptr() as LPARAM,
        );
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    enum HookAction {
        SelectAndClickOk(usize),
        DoubleClickCurrent,
        ClickOkCurrent,
        ClickCancel,
        SendClose,
        TryOkWhenEmptyThenCancel,
        ClearSelTryOkThenCancel,
    }

    struct HookState {
        action: HookAction,
        owner: HWND,
        fired: bool,
        caption: String,
        prompt: String,
        items: Vec<String>,
        item_data: Vec<isize>,
        initial_sel: isize,
        ok_enabled_init: bool,
        owner_disabled: bool,
    }

    impl HookState {
        fn new(action: HookAction, owner: HWND) -> Self {
            Self {
                action,
                owner,
                fired: false,
                caption: String::new(),
                prompt: String::new(),
                items: Vec::new(),
                item_data: Vec::new(),
                initial_sel: -1,
                ok_enabled_init: false,
                owner_disabled: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_select_ca_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let list = dialog::GetDlgItem(hdlg, IDC_SELECT_CA_LIST);
                if !list.is_null() {
                    let should_run = TEST_HOOK.with(|slot| {
                        slot.borrow_mut().as_mut().is_some_and(|st| {
                            if st.fired {
                                false
                            } else {
                                st.fired = true;
                                true
                            }
                        })
                    });
                    if should_run {
                        let caption = read_window_text(hdlg);
                        let prompt_hwnd = dialog::GetDlgItem(hdlg, IDC_SELECT_CA_PROMPT);
                        let prompt = if prompt_hwnd.is_null() {
                            String::new()
                        } else {
                            read_window_text(prompt_hwnd)
                        };
                        let count =
                            dialog::SendDlgItemMessageW(hdlg, IDC_SELECT_CA_LIST, LB_GETCOUNT, 0, 0)
                                .max(0) as usize;
                        let mut items = Vec::with_capacity(count);
                        let mut item_data = Vec::with_capacity(count);
                        for i in 0..count {
                            items.push(read_lb_item(hdlg, i));
                            item_data.push(dialog::SendDlgItemMessageW(
                                hdlg,
                                IDC_SELECT_CA_LIST,
                                LB_GETITEMDATA,
                                i,
                                0,
                            ));
                        }
                        let initial_sel = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_SELECT_CA_LIST,
                            LB_GETCURSEL,
                            0,
                            0,
                        );
                        let ok_btn = dialog::GetDlgItem(hdlg, IDOK);
                        let ok_enabled_init =
                            !ok_btn.is_null() && window::IsWindowEnabled(ok_btn) != FALSE;
                        let owner = TEST_HOOK.with(|s| {
                            s.borrow().as_ref().map_or(null_mut(), |st| st.owner)
                        });
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;

                        let action_code = TEST_HOOK.with(|s| {
                            let mut borrow = s.borrow_mut();
                            let st = borrow.as_mut().unwrap();
                            st.caption = caption;
                            st.prompt = prompt;
                            st.items = items;
                            st.item_data = item_data;
                            st.initial_sel = initial_sel;
                            st.ok_enabled_init = ok_enabled_init;
                            st.owner_disabled = owner_disabled;
                            match st.action {
                                HookAction::SelectAndClickOk(idx) => (0, idx),
                                HookAction::DoubleClickCurrent => (1, 0),
                                HookAction::ClickOkCurrent => (2, 0),
                                HookAction::ClickCancel => (3, 0),
                                HookAction::SendClose => (4, 0),
                                HookAction::TryOkWhenEmptyThenCancel => (5, 0),
                                HookAction::ClearSelTryOkThenCancel => (6, 0),
                            }
                        });

                        match action_code {
                            (0, idx) => {
                                dialog::SendDlgItemMessageW(
                                    hdlg,
                                    IDC_SELECT_CA_LIST,
                                    LB_SETCURSEL,
                                    idx,
                                    0,
                                );
                                let ok = dialog::GetDlgItem(hdlg, IDOK);
                                message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                            }
                            (1, _) => {
                                let wp_dbl =
                                    ((LBN_DBLCLK as usize) << 16) | (IDC_SELECT_CA_LIST as usize);
                                message::PostMessageW(hdlg, wm::COMMAND, wp_dbl, list as LPARAM);
                            }
                            (2, _) => {
                                let ok = dialog::GetDlgItem(hdlg, IDOK);
                                message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                            }
                            (3, _) => {
                                let cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                                message::PostMessageW(cancel, wm::BM_CLICK, 0, 0);
                            }
                            (4, _) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            (5, _) => {
                                message::PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                                let cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                                message::PostMessageW(cancel, wm::BM_CLICK, 0, 0);
                            }
                            (6, _) => {
                                dialog::SendDlgItemMessageW(
                                    hdlg,
                                    IDC_SELECT_CA_LIST,
                                    LB_SETCURSEL,
                                    usize::MAX,
                                    0,
                                );
                                let wp_chg = ((LBN_SELCHANGE as usize) << 16)
                                    | (IDC_SELECT_CA_LIST as usize);
                                message::SendMessageW(hdlg, wm::COMMAND, wp_chg, list as LPARAM);
                                message::PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                                let cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                                message::PostMessageW(cancel, wm::BM_CLICK, 0, 0);
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn run_with_hook<R, F: FnOnce() -> R>(state: HookState, f: F) -> (R, HookState) {
        TEST_HOOK.with(|s| *s.borrow_mut() = Some(state));
        let hook_ptr = test_select_ca_hook as *const () as usize;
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

    static FILTER_CALLS: AtomicU32 = AtomicU32::new(0);
    static FILTER_BAD_SIZE: AtomicU32 = AtomicU32::new(0);
    static FILTER_LAST_COOKIE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_filter_skip_and_preselect(
        p_ca: *const CryptUiCaContext,
        pf_initial: *mut BOOL,
        pv_data: usize,
    ) -> BOOL {
        FILTER_CALLS.fetch_add(1, Ordering::SeqCst);
        FILTER_LAST_COOKIE.store(pv_data, Ordering::SeqCst);
        let ca = read_unaligned(p_ca);
        if ca.dw_size != size_of::<CryptUiCaContext>() as u32 {
            FILTER_BAD_SIZE.fetch_add(1, Ordering::SeqCst);
        }
        let name = read_optional_wide(ca.pwsz_ca_name as LPCWSTR)
            .ok()
            .flatten()
            .map(|u| String::from_utf16_lossy(&u))
            .unwrap_or_default();
        if name == "BlockedCA" {
            return FALSE;
        }
        if name == "PreferredCA" {
            write_unaligned(pf_initial, TRUE);
        }
        TRUE
    }

    unsafe extern "win64" fn test_filter_reject_all(
        _p_ca: *const CryptUiCaContext,
        _pf_initial: *mut BOOL,
        _pv_data: usize,
    ) -> BOOL {
        FALSE
    }

    unsafe extern "win64" fn test_filter_destroy_owner(
        _p_ca: *const CryptUiCaContext,
        _pf_initial: *mut BOOL,
        pv_data: usize,
    ) -> BOOL {
        let hwnd = pv_data as HWND;
        if !hwnd.is_null() {
            let _ = window::DestroyWindow(hwnd);
        }
        TRUE
    }

    fn make_select_ca_struct(entries: &[*const CryptUiCaContext]) -> CryptUiSelectCaStruct {
        CryptUiSelectCaStruct {
            dw_size: size_of::<CryptUiSelectCaStruct>() as u32,
            _pad0: 0,
            hwnd_parent: null_mut(),
            dw_flags: 0,
            _pad1: 0,
            wsz_title: null(),
            wsz_display_string: null(),
            c_ca_context: entries.len() as u32,
            _pad2: 0,
            rgp_ca_context: if entries.is_empty() {
                null()
            } else {
                entries.as_ptr()
            },
            p_select_ca_callback: 0,
            pv_callback_data: 0,
        }
    }

    #[test]
    fn select_ca_negative_validation_and_guard_pages() {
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
                VirtualProtect(guard as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // NULL struct.
            set_last_error(0);
            assert!(CryptUIDlgSelectCA(null()).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Short 4-byte buffer right before PAGE_NOACCESS guard with wrong dwSize (no over-read).
            let short_ptr = guard.sub(4) as *mut u32;
            write_unaligned(short_ptr, 0x10);
            assert!(CryptUIDlgSelectCA(short_ptr as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Valid dwSize=0x48 but truncated into guard page.
            let trunc_ptr = guard.sub(0x20) as *mut u32;
            write_unaligned(trunc_ptr, size_of::<CryptUiSelectCaStruct>() as u32);
            assert!(CryptUIDlgSelectCA(trunc_ptr as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // dwFlags == 0 and cCAContext == 0 -> E_INVALIDARG.
            let empty_local = make_select_ca_struct(&[]);
            assert!(CryptUIDlgSelectCA(&empty_local as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // AD-only request (dwFlags & 1, cCAContext == 0) -> ERROR_NOT_SUPPORTED.
            let mut ad_only = make_select_ca_struct(&[]);
            ad_only.dw_flags = CRYPTUI_DLG_SELECT_CA_FROM_NETWORK;
            assert!(CryptUIDlgSelectCA(&ad_only as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            let mut name_w = to_wide_z("LocalCA");
            let mut mach_w = to_wide_z("ca.local");
            let valid_ca = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: name_w.as_mut_ptr(),
                pwsz_ca_machine_name: mach_w.as_mut_ptr(),
            };
            let valid_arr = [&valid_ca as *const CryptUiCaContext];

            // Invalid hwndParent -> ERROR_INVALID_WINDOW_HANDLE.
            let mut bad_hwnd = make_select_ca_struct(&valid_arr);
            bad_hwnd.hwnd_parent = 0xDEAD_BEEFusize as HWND;
            assert!(CryptUIDlgSelectCA(&bad_hwnd as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // cCAContext > 0 with NULL or guard rgpCAContext -> E_INVALIDARG.
            let mut bad_arr = make_select_ca_struct(&valid_arr);
            bad_arr.rgp_ca_context = null();
            assert!(CryptUIDlgSelectCA(&bad_arr as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            bad_arr.rgp_ca_context = guard as *const *const CryptUiCaContext;
            assert!(CryptUIDlgSelectCA(&bad_arr as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            bad_arr.c_ca_context = MAX_CA_CONTEXTS + 1;
            bad_arr.rgp_ca_context = valid_arr.as_ptr();
            assert!(CryptUIDlgSelectCA(&bad_arr as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // NULL element pointer or wrong element dwSize (short 4-byte buffer at guard).
            let null_elem = [null::<CryptUiCaContext>()];
            let s_null_elem = make_select_ca_struct(&null_elem);
            assert!(CryptUIDlgSelectCA(&s_null_elem as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            let bad_elem_arr = [short_ptr as *const CryptUiCaContext];
            let s_bad_elem = make_select_ca_struct(&bad_elem_arr);
            assert!(CryptUIDlgSelectCA(&s_bad_elem as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Guard-page wszTitle, wszDisplayString, pwszCAName, pwszCAMachineName.
            let mut bad_str = make_select_ca_struct(&valid_arr);
            bad_str.wsz_title = guard as LPCWSTR;
            assert!(CryptUIDlgSelectCA(&bad_str as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            bad_str.wsz_title = null();
            bad_str.wsz_display_string = guard as LPCWSTR;
            assert!(CryptUIDlgSelectCA(&bad_str as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Unterminated UTF-16 string colliding with guard page.
            let unterm = guard.sub(6) as *mut u16;
            write_unaligned(unterm, b'A' as u16);
            write_unaligned(unterm.add(1), b'B' as u16);
            write_unaligned(unterm.add(2), b'C' as u16);
            let bad_name_ca = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: unterm,
                pwsz_ca_machine_name: mach_w.as_mut_ptr(),
            };
            let bad_name_arr = [&bad_name_ca as *const CryptUiCaContext];
            let s_bad_name = make_select_ca_struct(&bad_name_arr);
            assert!(CryptUIDlgSelectCA(&s_bad_name as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            let bad_mach_ca = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: name_w.as_mut_ptr(),
                pwsz_ca_machine_name: guard as *mut u16,
            };
            let bad_mach_arr = [&bad_mach_ca as *const CryptUiCaContext];
            let s_bad_mach = make_select_ca_struct(&bad_mach_arr);
            assert!(CryptUIDlgSelectCA(&s_bad_mach as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Non-executable callback pointer -> E_INVALIDARG.
            let stack_byte = 0u8;
            let mut bad_cb = make_select_ca_struct(&valid_arr);
            bad_cb.p_select_ca_callback = &stack_byte as *const u8 as usize;
            assert!(CryptUIDlgSelectCA(&bad_cb as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Headless without active guest hook MUST refuse with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION.
            let valid_req = make_select_ca_struct(&valid_arr);
            assert!(CryptUIDlgSelectCA(&valid_req as *const _ as *const c_void).is_null());
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(VirtualFree(pages as *mut c_void, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn select_ca_modal_selection_filter_dedup_unaligned_and_free() {
        unsafe {
            let static_cls = to_wide_z("Static");
            let owner_title = to_wide_z("CA Owner");
            let owner = window::CreateWindowExW(
                0,
                static_cls.as_ptr(),
                owner_title.as_ptr(),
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

            let mut n0 = to_wide_z("RootCA");
            let mut m0 = to_wide_z("root.local");
            let mut n1 = to_wide_z("IssuingCA");
            let mut m1 = to_wide_z("issuing.local");
            let ca0 = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: n0.as_mut_ptr(),
                pwsz_ca_machine_name: m0.as_mut_ptr(),
            };
            let ca1 = CryptUiCaContext {
                dw_size: size_of::<CryptUiCaContext>() as u32,
                _pad0: 0,
                pwsz_ca_name: n1.as_mut_ptr(),
                pwsz_ca_machine_name: m1.as_mut_ptr(),
            };
            let arr = [&ca0 as *const CryptUiCaContext, &ca1 as *const CryptUiCaContext];
            let custom_title = to_wide_z("Pick Local CA");
            let custom_prompt = to_wide_z("Choose a local CA:");
            let mut req = make_select_ca_struct(&arr);
            req.hwnd_parent = owner;
            req.wsz_title = custom_title.as_ptr();
            req.wsz_display_string = custom_prompt.as_ptr();

            // 1. Select second CA via LB_SETCURSEL(1) + BM_CLICK(IDOK), verify owner modality & free round-trip.
            let (out_ptr, st) = run_with_hook(
                HookState::new(HookAction::SelectAndClickOk(1), owner),
                || CryptUIDlgSelectCA(&req as *const _ as *const c_void),
            );
            assert!(st.fired && st.ok_enabled_init && st.owner_disabled);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(st.caption, "Pick Local CA");
            assert_eq!(st.prompt, "Choose a local CA:");
            assert_eq!(st.initial_sel, 0);
            assert_eq!(st.items, vec!["RootCA\troot.local", "IssuingCA\tissuing.local"]);
            assert_eq!(st.item_data, vec![0, 1]);
            assert!(!out_ptr.is_null());
            assert_eq!(last_error(), 0);

            let out = read_unaligned(out_ptr as *const CryptUiCaContext);
            assert_eq!(out.dw_size, 0);
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out.pwsz_ca_name as LPCWSTR).unwrap().unwrap()
                ),
                "IssuingCA"
            );
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out.pwsz_ca_machine_name as LPCWSTR)
                        .unwrap()
                        .unwrap()
                ),
                "issuing.local"
            );
            assert!(LocalSize(out_ptr as HANDLE) >= size_of::<CryptUiCaContext>());
            assert_eq!(CryptUIDlgFreeCAContext(out_ptr.cast_const()), TRUE);
            assert_eq!(LocalSize(out_ptr as HANDLE), 0);

            // 2. Filter callback + case-insensitive dedup + initial selection + LBN_DBLCLK + FROM_NETWORK fallback.
            let mut nb = to_wide_z("BlockedCA");
            let mut mb = to_wide_z("blocked.local");
            let mut np = to_wide_z("PreferredCA");
            let mut mp = to_wide_z("pref.local");
            let mut nd = to_wide_z("rootca");
            let mut md = to_wide_z("ROOT.LOCAL");
            let mut nn = to_wide_z("NoMachineCA");
            let ca_blk = CryptUiCaContext {
                dw_size: 0x18,
                _pad0: 0,
                pwsz_ca_name: nb.as_mut_ptr(),
                pwsz_ca_machine_name: mb.as_mut_ptr(),
            };
            let ca_pref = CryptUiCaContext {
                dw_size: 0x18,
                _pad0: 0,
                pwsz_ca_name: np.as_mut_ptr(),
                pwsz_ca_machine_name: mp.as_mut_ptr(),
            };
            let ca_dup = CryptUiCaContext {
                dw_size: 0x18,
                _pad0: 0,
                pwsz_ca_name: nd.as_mut_ptr(),
                pwsz_ca_machine_name: md.as_mut_ptr(),
            };
            let ca_nomach = CryptUiCaContext {
                dw_size: 0x18,
                _pad0: 0,
                pwsz_ca_name: nn.as_mut_ptr(),
                pwsz_ca_machine_name: null_mut(),
            };
            let filter_arr = [
                &ca_blk as *const CryptUiCaContext,
                &ca0 as *const CryptUiCaContext,
                &ca_dup as *const CryptUiCaContext,
                &ca_nomach as *const CryptUiCaContext,
                &ca_pref as *const CryptUiCaContext,
            ];
            let cb_ptr = test_filter_skip_and_preselect as *const () as usize;
            crate::register_native_va(cb_ptr as u64, cb_ptr);
            FILTER_CALLS.store(0, Ordering::SeqCst);
            FILTER_BAD_SIZE.store(0, Ordering::SeqCst);
            FILTER_LAST_COOKIE.store(0, Ordering::SeqCst);

            let mut req_f = make_select_ca_struct(&filter_arr);
            req_f.dw_flags = CRYPTUI_DLG_SELECT_CA_FROM_NETWORK;
            req_f.p_select_ca_callback = cb_ptr;
            req_f.pv_callback_data = 0x1357_2468;

            let (out_f, st_f) = run_with_hook(
                HookState::new(HookAction::DoubleClickCurrent, null_mut()),
                || CryptUIDlgSelectCA(&req_f as *const _ as *const c_void),
            );
            assert_eq!(FILTER_CALLS.load(Ordering::SeqCst), 5);
            assert_eq!(FILTER_BAD_SIZE.load(Ordering::SeqCst), 0);
            assert_eq!(FILTER_LAST_COOKIE.load(Ordering::SeqCst), 0x1357_2468);
            assert!(st_f.fired);
            assert_eq!(st_f.caption, DEFAULT_TITLE);
            assert_eq!(st_f.prompt, DEFAULT_PROMPT);
            assert_eq!(
                st_f.items,
                vec!["RootCA\troot.local", "PreferredCA\tpref.local"]
            );
            assert_eq!(st_f.initial_sel, 1);
            assert!(!out_f.is_null());
            let out_f_val = read_unaligned(out_f as *const CryptUiCaContext);
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out_f_val.pwsz_ca_name as LPCWSTR)
                        .unwrap()
                        .unwrap()
                ),
                "PreferredCA"
            );
            assert_eq!(CryptUIDlgFreeCAContext(out_f.cast_const()), TRUE);

            // 3. Cancel & WM_CLOSE return NULL with LastError == 0.
            set_last_error(err::ERROR_ACCESS_DENIED);
            let (out_c, st_c) = run_with_hook(
                HookState::new(HookAction::ClickCancel, null_mut()),
                || CryptUIDlgSelectCA(&req as *const _ as *const c_void),
            );
            assert!(st_c.fired && out_c.is_null());
            assert_eq!(last_error(), 0);

            set_last_error(err::ERROR_ACCESS_DENIED);
            let (out_w, st_w) = run_with_hook(
                HookState::new(HookAction::SendClose, null_mut()),
                || CryptUIDlgSelectCA(&req as *const _ as *const c_void),
            );
            assert!(st_w.fired && out_w.is_null());
            assert_eq!(last_error(), 0);

            // 4. All entries filtered out disables IDOK and refuses OK until cancelled.
            let rej_cb = test_filter_reject_all as *const () as usize;
            crate::register_native_va(rej_cb as u64, rej_cb);
            let mut req_empty = make_select_ca_struct(&arr);
            req_empty.p_select_ca_callback = rej_cb;
            let (out_e, st_e) = run_with_hook(
                HookState::new(HookAction::TryOkWhenEmptyThenCancel, null_mut()),
                || CryptUIDlgSelectCA(&req_empty as *const _ as *const c_void),
            );
            assert!(st_e.fired && st_e.items.is_empty() && !st_e.ok_enabled_init && out_e.is_null());
            assert_eq!(last_error(), 0);

            // 5. Clearing selection via LB_SETCURSEL(-1) + LBN_SELCHANGE disables OK.
            let (out_clr, st_clr) = run_with_hook(
                HookState::new(HookAction::ClearSelTryOkThenCancel, null_mut()),
                || CryptUIDlgSelectCA(&req as *const _ as *const c_void),
            );
            assert!(st_clr.fired && out_clr.is_null());
            assert_eq!(last_error(), 0);

            // 6. NULL pwszCAName with non-NULL pwszCAMachineName succeeds & frees cleanly.
            let mut m_only = to_wide_z("anon.local");
            let ca_anon = CryptUiCaContext {
                dw_size: 0x18,
                _pad0: 0,
                pwsz_ca_name: null_mut(),
                pwsz_ca_machine_name: m_only.as_mut_ptr(),
            };
            let anon_arr = [&ca_anon as *const CryptUiCaContext];
            let req_anon = make_select_ca_struct(&anon_arr);
            let (out_a, st_a) = run_with_hook(
                HookState::new(HookAction::ClickOkCurrent, null_mut()),
                || CryptUIDlgSelectCA(&req_anon as *const _ as *const c_void),
            );
            assert!(st_a.fired && st_a.items == vec!["\tanon.local"] && !out_a.is_null());
            let out_a_val = read_unaligned(out_a as *const CryptUiCaContext);
            assert!(out_a_val.pwsz_ca_name.is_null());
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out_a_val.pwsz_ca_machine_name as LPCWSTR)
                        .unwrap()
                        .unwrap()
                ),
                "anon.local"
            );
            assert_eq!(CryptUIDlgFreeCAContext(out_a.cast_const()), TRUE);

            // 7. Odd (+1) unaligned structs/arrays/strings + exact-fit guard boundary.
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
                VirtualProtect(guard as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            let exact_name = guard.sub(10) as *mut u16; // "OddN\0" = 5 u16s = 10 bytes
            for (i, &u) in to_wide_z("OddN").iter().enumerate() {
                write_unaligned(exact_name.add(i), u);
            }
            let exact_mach = guard.sub(20) as *mut u16; // "OddM\0"
            for (i, &u) in to_wide_z("OddM").iter().enumerate() {
                write_unaligned(exact_mach.add(i), u);
            }
            let mut raw_ca = [0xAAu8; 0x18 + 4];
            let odd_ca_ptr = raw_ca.as_mut_ptr().add(1) as *mut CryptUiCaContext;
            write_unaligned(
                odd_ca_ptr,
                CryptUiCaContext {
                    dw_size: 0x18,
                    _pad0: 0,
                    pwsz_ca_name: exact_name,
                    pwsz_ca_machine_name: exact_mach,
                },
            );
            let mut raw_arr = [0xBBu8; 16];
            let odd_arr_ptr = raw_arr.as_mut_ptr().add(1) as *mut *const CryptUiCaContext;
            write_unaligned(odd_arr_ptr, odd_ca_ptr as *const CryptUiCaContext);
            let mut raw_req = [0xCCu8; 0x48 + 4];
            let odd_req_ptr = raw_req.as_mut_ptr().add(1) as *mut CryptUiSelectCaStruct;
            write_unaligned(
                odd_req_ptr,
                CryptUiSelectCaStruct {
                    dw_size: 0x48,
                    _pad0: 0,
                    hwnd_parent: null_mut(),
                    dw_flags: 0,
                    _pad1: 0,
                    wsz_title: exact_name as LPCWSTR,
                    wsz_display_string: exact_mach as LPCWSTR,
                    c_ca_context: 1,
                    _pad2: 0,
                    rgp_ca_context: odd_arr_ptr as *const *const CryptUiCaContext,
                    p_select_ca_callback: 0,
                    pv_callback_data: 0,
                },
            );
            let (out_odd, st_odd) = run_with_hook(
                HookState::new(HookAction::ClickOkCurrent, null_mut()),
                || CryptUIDlgSelectCA(odd_req_ptr as *const c_void),
            );
            assert!(st_odd.fired && !out_odd.is_null());
            assert_eq!(st_odd.caption, "OddN");
            assert_eq!(st_odd.prompt, "OddM");
            assert_eq!(raw_ca[0], 0xAA);
            assert_eq!(raw_arr[0], 0xBB);
            assert_eq!(raw_req[0], 0xCC);
            let out_odd_val = read_unaligned(out_odd as *const CryptUiCaContext);
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out_odd_val.pwsz_ca_name as LPCWSTR)
                        .unwrap()
                        .unwrap()
                ),
                "OddN"
            );
            assert_eq!(
                String::from_utf16_lossy(
                    &read_optional_wide(out_odd_val.pwsz_ca_machine_name as LPCWSTR)
                        .unwrap()
                        .unwrap()
                ),
                "OddM"
            );
            assert_eq!(CryptUIDlgFreeCAContext(out_odd.cast_const()), TRUE);
            assert_eq!(VirtualFree(pages as *mut c_void, 0, MEM_RELEASE), TRUE);

            // 8. Filter callback destroying hwndParent is caught before modal UI opens.
            let doomed_owner = window::CreateWindowExW(
                0,
                static_cls.as_ptr(),
                owner_title.as_ptr(),
                ws::POPUP,
                0,
                0,
                80,
                30,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!doomed_owner.is_null());
            let kill_cb = test_filter_destroy_owner as *const () as usize;
            crate::register_native_va(kill_cb as u64, kill_cb);
            let mut req_kill = make_select_ca_struct(&arr);
            req_kill.hwnd_parent = doomed_owner;
            req_kill.p_select_ca_callback = kill_cb;
            req_kill.pv_callback_data = doomed_owner as usize;
            let (out_kill, st_kill) = run_with_hook(
                HookState::new(HookAction::ClickCancel, null_mut()),
                || CryptUIDlgSelectCA(&req_kill as *const _ as *const c_void),
            );
            assert!(!st_kill.fired && out_kill.is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }
}
