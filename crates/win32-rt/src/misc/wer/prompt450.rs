//! Guest-local `wer.dll!WerpPromtUser` interactive modal user prompt.
//!
//! # Verified static AMD64 retail PE/PDB evidence
//! Verified via read-only PE/CodeView/PDB inspection and `llvm-objdump -d -M intel`
//! against official Microsoft x64 retail binaries and public PDBs:
//!
//! 1. **Windows 7 RTM x64 `wer.dll`** (MSDL key `4A5BE0817c000`, `TimeDateStamp
//!    0x4A5BE081`, `SizeOfImage 0x7c000`, SHA-256
//!    `914ad22d98975578bc14d821f72e8dfce24f2092f9c299d24ebbaf5408fe8b8b`;
//!    RSDS `wer.pdb` `73B967D92AC143868AFF9F21BDFA12A22`):
//!    - Export `#60`: `WerpPromtUser` at RVA `0x33a98` (`0x7ff73fb3a98`) ->
//!      `jmp 0x7ff73fdaa04` (delay-load thunk `jmp qword ptr [0x7ff73ff12b8]`
//!      to `werui.dll!WerUIPromptUser`).
//!
//! 2. **Windows 10 x64 `werui.dll`** (MSDL key `5CCBDF7474000`, `TimeDateStamp
//!    0x5CCBDF74`, `SizeOfImage 0x74000`, SHA-256
//!    `0ae96a04214950249ca77f620c2a453731fa340f1e16fedff874cb2e02fbe8b5`;
//!    RSDS `WerUi.pdb` `05E0BD73F02F434CB1E5946AF2E4B5EB1`):
//!    - Export `#7`: `WerUIPromptUser` at RVA `0x16650` (`0x180016650`).
//!    - Signature (confirmed by `WerUi.pdb`
//!      `__imp_?WerpPromptUser@@YAJPEAXPEAUHWND__@@PEAU_WER_USER_PROMPT_INPUT@@PEAH@Z`):
//!      `HRESULT WINAPI WerpPromtUser(HREPORT hReport, HWND hwndParent,
//!        WER_USER_PROMPT_INPUT *pInput, BOOL *pbUserResponse)`.
//!    - `WER_USER_PROMPT_INPUT` (`0x28` bytes on Win64, verified at `0x18001b5e6`
//!      and `0x18001b98d..0x18001ba01`):
//!      - `+0x00`: `LPCWSTR pwzMainInstruction` (nullable -> dialog header)
//!      - `+0x08`: `LPCWSTR pwzContent` (nullable -> dialog body)
//!      - `+0x10`: `LPCWSTR pwzAcceptButton` (nullable -> button ID `1` / `IDOK`)
//!      - `+0x18`: `LPCWSTR pwzCancelButton` (nullable -> button ID `2` / `IDCANCEL`,
//!        default button `nDefaultButton = 2` at `0x18001b757`)
//!      - `+0x20`: `BOOL bRequireElevation` (nonzero sets UAC elevation shield via
//!        `TDM_SET_BUTTON_ELEVATION_REQUIRED_STATE (0x473)` at `0x18001bfd5`)
//!    - Rejects `hReport == NULL || pInput == NULL || pbUserResponse == NULL`
//!      with `E_INVALIDARG (0x80070057)` (`0x1800166a6..0x1800167d0`), clears
//!      `*pbUserResponse = FALSE` (`0x1800166c1`), calls `WerpGetReportFlags`
//!      (`0x1800166cd`), and rejects any flag in `0x0018_0000` with
//!      `HRESULT_FROM_WIN32(ERROR_CAN_NOT_COMPLETE)` (`0x800703EF`, `0x1800166dd..0x1800166ec`).
//!    - When `hwndParent` is a valid window (`0x1800166f1..0x18001672d`), restores it
//!      with `ShowWindow(hwndParent, SW_RESTORE)` and offsets the prompt origin by
//!      `(+50, +50)` from `GetWindowRect(hwndParent)`.
//!    - Uses `WER_REPORT_INFORMATION::wzApplicationName` (`+0x190`, `0x18001b713`) as
//!      dialog caption and writes `TRUE` (`1`) to `*pbUserResponse` iff the user
//!      selects button `1` (`IDOK`), otherwise `FALSE` (`0`) (`0x18001ba29..0x18001ba30`).
//!
//! # Scope and invariants
//! - Strictly guest-local: validates real live `HREPORT` ownership in
//!   `wer_state().reports` (`local_application == true`), report flags, and
//!   guest memory/windows. Zero host WER reporting, network I/O, or UAC elevation.
//! - Rejects `bRequireElevation != FALSE` honestly with
//!   `HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)` (`0x80070032`).
//! - Presents a genuine modal Win32 dialog via `DialogBoxIndirectParamW` with real
//!   controls (`IDC_PROMPT_HEADER` `0x0401`, `IDC_PROMPT_CONTENT` `0x0402`,
//!   `IDOK` `1`, `IDCANCEL` `2`).
//! - Zero headless auto-acceptance and zero synthetic cancellation: refuses headless
//!   execution without an interactive macOS GUI window station or an active guest
//!   Win32 hook driver with `HRESULT_FROM_WIN32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)`
//!   (`0x800705B3`).
//! - Watches `pbUserResponse` with `OutputSpan` and revalidates owner identity
//!   (`Arc::ptr_eq`), live report ownership/flags, and dialog/control identities
//!   across `ShowWindow` and modal callbacks.
//! - Parent integration requires only `mod prompt450; pub use prompt450::WerpPromtUser;`
//!   (and `// @exports WerpPromtUser`) in `wer.rs`; no additional parent helpers needed.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::heap::OutputSpan;
use crate::kernel32::guest;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threadpool::valid_callback;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::err;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, FALSE, HANDLE, HRESULT, HWND, LPCWSTR, S_OK, TRUE,
};
use crate::user32::{
    self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, RECT, WPARAM,
};

use super::{hresult_from_win32, wer_state, WerpGetReportFlags};

// ---------------------------------------------------------------------------
// ABI layout & constants
// ---------------------------------------------------------------------------

/// `WER_USER_PROMPT_INPUT` (Win64 `0x28` bytes, verified in `werui.dll` `5CCBDF7474000`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WER_USER_PROMPT_INPUT {
    pub pwzMainInstruction: LPCWSTR,
    pub pwzContent: LPCWSTR,
    pub pwzAcceptButton: LPCWSTR,
    pub pwzCancelButton: LPCWSTR,
    pub bRequireElevation: BOOL,
}

const _: () = {
    assert!(size_of::<WER_USER_PROMPT_INPUT>() == 0x28);
    assert!(offset_of!(WER_USER_PROMPT_INPUT, pwzMainInstruction) == 0x00);
    assert!(offset_of!(WER_USER_PROMPT_INPUT, pwzContent) == 0x08);
    assert!(offset_of!(WER_USER_PROMPT_INPUT, pwzAcceptButton) == 0x10);
    assert!(offset_of!(WER_USER_PROMPT_INPUT, pwzCancelButton) == 0x18);
    assert!(offset_of!(WER_USER_PROMPT_INPUT, bRequireElevation) == 0x20);
};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

const ERROR_BUSY: u32 = 170;
const ERROR_CAN_NOT_COMPLETE: u32 = 1007; // 0x03EF
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const HRESULT_ERROR_INVALID_DATA: HRESULT = hresult_from_win32(err::ERROR_INVALID_DATA);
const HRESULT_ERROR_NOT_SUPPORTED: HRESULT = hresult_from_win32(err::ERROR_NOT_SUPPORTED);
const HRESULT_ERROR_BUSY: HRESULT = hresult_from_win32(ERROR_BUSY);
const HRESULT_ERROR_NOACCESS: HRESULT = hresult_from_win32(err::ERROR_NOACCESS);
const HRESULT_ERROR_CAN_NOT_COMPLETE: HRESULT = hresult_from_win32(ERROR_CAN_NOT_COMPLETE);
const HRESULT_ERROR_INVALID_WINDOW_HANDLE: HRESULT =
    hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE);
const HRESULT_ERROR_WINDOW_OF_OTHER_THREAD: HRESULT =
    hresult_from_win32(ERROR_WINDOW_OF_OTHER_THREAD);
const HRESULT_ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: HRESULT =
    hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

/// Report-flag mask checked by `werui.dll!WerUIPromptUser` (`0x1800166dd`).
const WER_REPORT_FLAG_NO_PROMPT_MASK: u32 = 0x0018_0000;

/// Dialog template strings in `user32::dialog::TemplateCursor` cap at 4096 UTF-16 units incl. NUL.
const MAX_DIALOG_STR_CCH: usize = 4095;
const MAX_PROMPT_STR_CCH: usize = 32768;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_PROMPT_HEADER: i32 = 0x0401;
const IDC_PROMPT_CONTENT: i32 = 0x0402;

const DEFAULT_CAPTION: &str = "Windows Error Reporting";
const DEFAULT_HEADER: &str = "Windows Error Reporting";
const DEFAULT_CONTENT: &str = "Windows can collect more information about this problem.";
const DEFAULT_ACCEPT: &str = "Send information";
const DEFAULT_CANCEL: &str = "Cancel";

const OWNER_POS_OFFSET: i32 = 50; // 0x32 at werui.dll 0x18001671c / 0x180016726

// ---------------------------------------------------------------------------
// Reentrancy, interactive station / guest hook driver, memory, owner & report
// ---------------------------------------------------------------------------

thread_local! {
    static IN_WER_PROMPT_DIALOG: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_WER_PROMPT_DIALOG.set(false);
    }
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn span_readable(addr: usize, len: usize) -> bool {
    len == 0 || (addr != 0 && inaccessible(addr, len, false).is_none())
}

fn writable_span(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, true).is_none())
}

fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

fn read_i32_le(bytes: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

unsafe fn validate_owner(owner: HWND) -> Result<Option<Arc<window::Window>>, HRESULT> {
    if owner.is_null() {
        return Ok(None);
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(HRESULT_ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(HRESULT_ERROR_WINDOW_OF_OTHER_THREAD);
    }
    let d = w.data();
    if d.destroying {
        return Err(HRESULT_ERROR_INVALID_WINDOW_HANDLE);
    }
    let wndproc = d.wndproc;
    if wndproc != 0 && user32::resolve_typed_wndproc(wndproc).is_none() && !valid_callback(wndproc)
    {
        return Err(HRESULT_ERROR_INVALID_WINDOW_HANDLE);
    }
    drop(d);
    Ok(Some(w))
}

unsafe fn revalidate_owner(
    owner: HWND,
    original: Option<&Arc<window::Window>>,
) -> Result<(), HRESULT> {
    match (original, validate_owner(owner)) {
        (None, Ok(None)) => Ok(()),
        (Some(before), Ok(Some(after))) if Arc::ptr_eq(before, &after) => Ok(()),
        (_, Err(hr)) => Err(hr),
        _ => Err(HRESULT_ERROR_INVALID_WINDOW_HANDLE),
    }
}

struct LiveReportInfo {
    ext_identity: usize,
    caption: String,
}

/// Verifies that `h_report` is a real, live, guest-local `HREPORT` owned by
/// `wer_state().reports`, matches any previously captured `ext` identity, and
/// has no prompt-blocking flags (`0x0018_0000`, `werui.dll` `0x1800166dd`).
unsafe fn inspect_live_report(
    h_report: HANDLE,
    expected_ext: Option<usize>,
) -> Result<LiveReportInfo, HRESULT> {
    if h_report.is_null() {
        return Err(E_INVALIDARG);
    }
    let info = {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(report) = st.reports.get(&(h_report as usize)) else {
            return Err(E_INVALIDARG);
        };
        let ext_identity = (&*report.ext) as *const _ as usize;
        if let Some(expected) = expected_ext {
            if ext_identity != expected {
                return Err(E_INVALIDARG);
            }
        }
        if !report.local_application {
            return Err(E_ACCESSDENIED);
        }
        let caption = if !report.app_name.is_empty() {
            report.app_name.clone()
        } else if !report.friendly_name.is_empty() {
            report.friendly_name.clone()
        } else if !report.event_type.is_empty() {
            report.event_type.clone()
        } else {
            DEFAULT_CAPTION.to_string()
        };
        LiveReportInfo {
            ext_identity,
            caption,
        }
    };

    let mut flags = 0u32;
    let hr = WerpGetReportFlags(h_report, &mut flags);
    if hr < 0 {
        return Err(hr);
    }
    if (flags & WER_REPORT_FLAG_NO_PROMPT_MASK) != 0 {
        return Err(HRESULT_ERROR_CAN_NOT_COMPLETE);
    }

    // Re-check report identity and ownership after flag query.
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(h_report as usize)) else {
        return Err(E_INVALIDARG);
    };
    if (&*report.ext) as *const _ as usize != info.ext_identity {
        return Err(E_INVALIDARG);
    }
    if !report.local_application {
        return Err(E_ACCESSDENIED);
    }
    Ok(info)
}

fn sanitize_dialog_text(raw: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_units));
    let mut units = 0usize;
    for ch in raw.chars() {
        let out_ch = if matches!(ch, '\t' | '\n' | '\r') {
            ch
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

unsafe fn read_optional_wide_field(ptr_val: usize) -> Result<Option<String>, HRESULT> {
    if ptr_val == 0 {
        return Ok(None);
    }
    let units = guest::wide(ptr_val as LPCWSTR, MAX_PROMPT_STR_CCH)
        .map_err(hresult_from_win32)?;
    let raw = String::from_utf16_lossy(&units);
    Ok(Some(sanitize_dialog_text(&raw, MAX_DIALOG_STR_CCH)))
}

struct StagedPromptInput {
    header: String,
    content: String,
    accept_label: String,
    cancel_label: String,
    require_elevation: bool,
}

unsafe fn stage_prompt_input(
    p_input: *const WER_USER_PROMPT_INPUT,
) -> Result<StagedPromptInput, HRESULT> {
    let raw = guest::read::<0x28>(p_input.cast::<u8>()).map_err(hresult_from_win32)?;
    let main_ptr = read_u64_le(&raw, 0x00) as usize;
    let content_ptr = read_u64_le(&raw, 0x08) as usize;
    let accept_ptr = read_u64_le(&raw, 0x10) as usize;
    let cancel_ptr = read_u64_le(&raw, 0x18) as usize;
    let elevation = read_i32_le(&raw, 0x20) != FALSE;

    let header = read_optional_wide_field(main_ptr)?
        .unwrap_or_else(|| DEFAULT_HEADER.to_string());
    let content = read_optional_wide_field(content_ptr)?
        .unwrap_or_else(|| DEFAULT_CONTENT.to_string());
    let accept_label = read_optional_wide_field(accept_ptr)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_ACCEPT.to_string());
    let cancel_label = read_optional_wide_field(cancel_ptr)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_CANCEL.to_string());

    Ok(StagedPromptInput {
        header,
        content,
        accept_label,
        cancel_label,
        require_elevation: elevation,
    })
}

// ---------------------------------------------------------------------------
// Dialog template builder & genuine modal WER prompt dialog
// ---------------------------------------------------------------------------

struct TemplateBuilder {
    bytes: Vec<u8>,
    count: u16,
}

impl TemplateBuilder {
    /// Omits `WS_VISIBLE` so `DialogBoxIndirectParamW` completes `WM_INITDIALOG`
    /// before `ShowWindow` emits `WM_SHOWWINDOW` / `WM_WINDOWPOSCHANGED`.
    fn new(title: &str, width: u16, height: u16, center: bool) -> Self {
        let mut builder = Self {
            bytes: Vec::with_capacity(512),
            count: 0,
        };
        let mut style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME;
        if center {
            style |= DS_CENTER;
        }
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

fn build_prompt_template(caption: &str, staged: &StagedPromptInput, center: bool) -> Vec<u8> {
    let safe_caption = sanitize_dialog_text(caption, MAX_DIALOG_STR_CCH);
    let mut b = TemplateBuilder::new(&safe_caption, 280, 126, center);
    b.control(
        CLASS_STATIC,
        IDC_PROMPT_HEADER,
        SS_NOPREFIX,
        [12, 10, 256, 18],
        &staged.header,
    );
    b.control(
        CLASS_STATIC,
        IDC_PROMPT_CONTENT,
        SS_NOPREFIX,
        [12, 32, 256, 56],
        &staged.content,
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_PUSHBUTTON,
        [110, 98, 86, 16],
        &staged.accept_label,
    );
    // Retail `werui.dll` (`0x18001b757`) defaults focus to button `2` (`IDCANCEL`).
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [202, 98, 66, 16],
        &staged.cancel_label,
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

struct PromptDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    header_win: RefCell<Option<Arc<window::Window>>>,
    content_win: RefCell<Option<Arc<window::Window>>>,
    ok_win: RefCell<Option<Arc<window::Window>>>,
    cancel_win: RefCell<Option<Arc<window::Window>>>,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    accepted: Cell<bool>,
    error: Cell<HRESULT>,
    owner_hwnd: HWND,
    original_owner: Option<Arc<window::Window>>,
    initial_pos: Option<(i32, i32)>,
    report_handle: HANDLE,
    report_ext_id: usize,
    out_span: OutputSpan,
}

static NEXT_PROMPT_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_PROMPT_DLGS: RefCell<Vec<Rc<PromptDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct DialogSessionGuard(usize);

impl Drop for DialogSessionGuard {
    fn drop(&mut self) {
        ACTIVE_PROMPT_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

impl PromptDialogSession {
    fn disarm(&self) {
        if self.phase.replace(DialogPhase::Closed) != DialogPhase::Closed {
            self.accepted.set(false);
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

    unsafe fn fail(&self, hwnd: HWND, hr: HRESULT) {
        if self.phase.get() != DialogPhase::Closed {
            self.disarm();
            self.error.set(hr);
            self.ended_by_us.set(true);
            dialog::EndDialog(hwnd, -1);
        } else if !self.ended_by_us.get() {
            self.error.set(hr);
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

    unsafe fn verify_control(
        &self,
        hwnd: HWND,
        id: i32,
        expected_ref: &RefCell<Option<Arc<window::Window>>>,
        expected_class: &str,
        expected_wndproc: usize,
    ) -> Option<HWND> {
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
        let expected_ctrl = expected_ref.borrow().clone()?;
        let ctrl_hwnd = dialog::GetDlgItem(hwnd, id);
        if ctrl_hwnd.is_null() || ctrl_hwnd as usize != expected_ctrl.hwnd {
            return None;
        }
        let live_ctrl = window::get(ctrl_hwnd as usize)?;
        if !Arc::ptr_eq(&live_ctrl, &expected_ctrl)
            || live_ctrl.tid != thread_id()
            || !live_ctrl.class.system
            || !live_ctrl.class.name.eq_ignore_ascii_case(expected_class)
        {
            return None;
        }
        let d = live_ctrl.data();
        if d.parent != hwnd as usize
            || d.id != id as usize
            || d.destroying
            || d.wndproc != expected_wndproc
        {
            return None;
        }
        Some(ctrl_hwnd)
    }

    unsafe fn verify_all_controls(&self, hwnd: HWND) -> bool {
        self.verify_control(
            hwnd,
            IDC_PROMPT_HEADER,
            &self.header_win,
            "Static",
            user32::WNDPROC_HANDLE_STATIC,
        )
        .is_some()
            && self
                .verify_control(
                    hwnd,
                    IDC_PROMPT_CONTENT,
                    &self.content_win,
                    "Static",
                    user32::WNDPROC_HANDLE_STATIC,
                )
                .is_some()
            && self
                .verify_control(
                    hwnd,
                    IDOK,
                    &self.ok_win,
                    "Button",
                    user32::WNDPROC_HANDLE_BUTTON,
                )
                .is_some()
            && self
                .verify_control(
                    hwnd,
                    IDCANCEL,
                    &self.cancel_win,
                    "Button",
                    user32::WNDPROC_HANDLE_BUTTON,
                )
                .is_some()
    }

    unsafe fn confirm_accept(&self, hwnd: HWND) {
        if self.phase.get() != DialogPhase::Confirming
            || !self.dialog_is_visible(hwnd)
            || !self.verify_all_controls(hwnd)
        {
            self.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
            return;
        }
        if let Err(hr) = revalidate_owner(self.owner_hwnd, self.original_owner.as_ref()) {
            self.fail(hwnd, hr);
            return;
        }
        if let Err(hr) = inspect_live_report(self.report_handle, Some(self.report_ext_id)) {
            self.fail(hwnd, hr);
            return;
        }
        if !self.out_span.publish(None, || {}) {
            self.fail(hwnd, HRESULT_ERROR_NOACCESS);
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.accepted.set(true);
        self.ended_by_us.set(true);
        dialog::EndDialog(hwnd, IDOK as isize);
    }
}

unsafe fn capture_expected_control(
    hdlg: HWND,
    id: i32,
    expected_class: &str,
    expected_wndproc: usize,
) -> Option<Arc<window::Window>> {
    let ctrl_hwnd = dialog::GetDlgItem(hdlg, id);
    window::get(ctrl_hwnd as usize).filter(|w| {
        let d = w.data();
        w.tid == thread_id()
            && w.class.system
            && w.class.name.eq_ignore_ascii_case(expected_class)
            && d.parent == hdlg as usize
            && d.id == id as usize
            && !d.destroying
            && d.wndproc == expected_wndproc
    })
}

unsafe extern "win64" fn wer_prompt_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_PROMPT_DLGS.with(|stack| {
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

            let Some(header_win) = capture_expected_control(
                hwnd,
                IDC_PROMPT_HEADER,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
            ) else {
                session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
                return 1;
            };
            let Some(content_win) = capture_expected_control(
                hwnd,
                IDC_PROMPT_CONTENT,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
            ) else {
                session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
                return 1;
            };
            let Some(ok_win) = capture_expected_control(
                hwnd,
                IDOK,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
            ) else {
                session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
                return 1;
            };
            let Some(cancel_win) = capture_expected_control(
                hwnd,
                IDCANCEL,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
            ) else {
                session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
                return 1;
            };

            if interactive() && (!ok_win.data().native_control || !cancel_win.data().native_control)
            {
                session.fail(hwnd, HRESULT_ERROR_NOT_SUPPORTED);
                return 1;
            }

            let cancel_hwnd = cancel_win.hwnd as HWND;
            *session.header_win.borrow_mut() = Some(header_win);
            *session.content_win.borrow_mut() = Some(content_win);
            *session.ok_win.borrow_mut() = Some(ok_win);
            *session.cancel_win.borrow_mut() = Some(cancel_win);

            if let Some((x, y)) = session.initial_pos {
                window::SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    x,
                    y,
                    0,
                    0,
                    window::SWP_NOSIZE | window::SWP_NOZORDER | window::SWP_NOACTIVATE,
                );
                if session.phase.get() != DialogPhase::Init {
                    return 1;
                }
            }

            input::SetFocus(cancel_hwnd);
            if session.phase.get() != DialogPhase::Init {
                return 1;
            }

            if !session.verify_all_controls(hwnd) {
                session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
                return 1;
            }
            if let Err(hr) = revalidate_owner(session.owner_hwnd, session.original_owner.as_ref()) {
                session.fail(hwnd, hr);
                return 1;
            }
            if let Err(hr) =
                inspect_live_report(session.report_handle, Some(session.report_ext_id))
            {
                session.fail(hwnd, hr);
                return 1;
            }
            if !session.out_span.publish(None, || {}) {
                session.fail(hwnd, HRESULT_ERROR_NOACCESS);
                return 1;
            }

            session.phase.set(DialogPhase::Open);
            // Return FALSE so Dialog Manager preserves focus on `IDCANCEL`.
            0
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            match (id, notify) {
                (IDOK, 0) => {
                    let Some(target) = session.verify_control(
                        hwnd,
                        IDOK,
                        &session.ok_win,
                        "Button",
                        user32::WNDPROC_HANDLE_BUTTON,
                    ) else {
                        if session.phase.get() == DialogPhase::Open {
                            session.fail(hwnd, HRESULT_ERROR_INVALID_DATA);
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
                    session.confirm_accept(hwnd);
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
// Exported Win64 entry point: wer.dll!WerpPromtUser (Win7 #60, RVA 0x33a98)
// ---------------------------------------------------------------------------

/// `wer.dll!WerpPromtUser` (Win7 RTM x64 `4A5BE0817c000` `#60` RVA `0x33a98`,
/// forwarding to `werui.dll!WerUIPromptUser` `5CCBDF7474000` RVA `0x16650`).
///
/// `HRESULT WINAPI WerpPromtUser(HREPORT hReport, HWND hwndParent,
///   WER_USER_PROMPT_INPUT *pInput, BOOL *pbUserResponse)`
pub unsafe extern "win64" fn WerpPromtUser(
    hReport: HANDLE,
    hwndParent: HWND,
    pInput: *const WER_USER_PROMPT_INPUT,
    pbUserResponse: *mut BOOL,
) -> HRESULT {
    // Retail `werui.dll!WerUIPromptUser` (`0x1800166a6..0x1800166bb`):
    // validate required non-NULL arguments before touching `*pbUserResponse`.
    if hReport.is_null() || pInput.is_null() || pbUserResponse.is_null() {
        return E_INVALIDARG;
    }

    let Some(out_span) =
        OutputSpan::capture(pbUserResponse as usize, size_of::<BOOL>(), writable_span)
    else {
        return HRESULT_ERROR_NOACCESS;
    };

    // Retail `0x1800166c1`: initialize `*pbUserResponse = FALSE` up front.
    if !out_span.publish(None, || ptr::write_unaligned(pbUserResponse, FALSE)) {
        return HRESULT_ERROR_NOACCESS;
    }

    let report_info = match inspect_live_report(hReport, None) {
        Ok(info) => info,
        Err(hr) => return hr,
    };

    let staged = match stage_prompt_input(pInput) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    if staged.require_elevation {
        return HRESULT_ERROR_NOT_SUPPORTED;
    }

    let original_owner = match validate_owner(hwndParent) {
        Ok(owner) => owner,
        Err(hr) => return hr,
    };

    if IN_WER_PROMPT_DIALOG.replace(true) {
        return HRESULT_ERROR_BUSY;
    }
    let _reentry = ReentrancyGuard;

    // Zero headless auto-acceptance and zero synthetic cancellation.
    if !interactive() && !misc::has_modal_driver() {
        return HRESULT_ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION;
    }

    let mut initial_pos = None;
    if !hwndParent.is_null() {
        // Retail `0x1800166f1..0x180016729`: restore owner and offset prompt by (+50, +50).
        window::ShowWindow(hwndParent, window::SW_RESTORE);
        if let Err(hr) = revalidate_owner(hwndParent, original_owner.as_ref()) {
            return hr;
        }
        if let Err(hr) = inspect_live_report(hReport, Some(report_info.ext_identity)) {
            return hr;
        }
        if !out_span.publish(None, || {}) {
            return HRESULT_ERROR_NOACCESS;
        }
        let mut rc = RECT::default();
        if window::GetWindowRect(hwndParent, &mut rc) != FALSE {
            initial_pos = Some((
                rc.left.saturating_add(OWNER_POS_OFFSET),
                rc.top.saturating_add(OWNER_POS_OFFSET),
            ));
        }
    }

    let template = build_prompt_template(&report_info.caption, &staged, initial_pos.is_none());
    let token = NEXT_PROMPT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let dlg_session = Rc::new(PromptDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        header_win: RefCell::new(None),
        content_win: RefCell::new(None),
        ok_win: RefCell::new(None),
        cancel_win: RefCell::new(None),
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        accepted: Cell::new(false),
        error: Cell::new(S_OK),
        owner_hwnd: hwndParent,
        original_owner,
        initial_pos,
        report_handle: hReport,
        report_ext_id: report_info.ext_identity,
        out_span,
    });

    ACTIVE_PROMPT_DLGS.with(|stack| stack.borrow_mut().push(dlg_session.clone()));
    let _dlg_guard = DialogSessionGuard(token);

    let saved_last_error = last_error();
    set_last_error(0);
    let proc = user32::register_typed_host_wndproc(wer_prompt_dlg_proc);
    let res = dialog::DialogBoxIndirectParamW(
        ptr::null_mut(),
        template.as_ptr(),
        hwndParent,
        proc,
        token as LPARAM,
    );

    // Revalidate owner identity even if destroying the owner tore down the dialog.
    if let Err(hr) = revalidate_owner(hwndParent, dlg_session.original_owner.as_ref()) {
        return hr;
    }
    let dlg_err = dlg_session.error.get();
    if dlg_err < 0 {
        return dlg_err;
    }
    if let Err(hr) = inspect_live_report(hReport, Some(report_info.ext_identity)) {
        return hr;
    }
    if res == -1 {
        let le = last_error();
        return if le != 0 {
            hresult_from_win32(le)
        } else {
            E_FAIL
        };
    }

    let response = if res == IDOK as isize
        && dlg_session.accepted.get()
        && dlg_session.ended_by_us.get()
    {
        TRUE
    } else if res == IDCANCEL as isize
        && !dlg_session.accepted.get()
        && dlg_session.ended_by_us.get()
    {
        FALSE
    } else {
        return HRESULT_ERROR_INVALID_DATA;
    };

    if !dlg_session
        .out_span
        .publish(None, || ptr::write_unaligned(pbUserResponse, response))
    {
        return HRESULT_ERROR_NOACCESS;
    }

    set_last_error(saved_last_error);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::strings::to_wide_z;
    use crate::user32::message;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use std::ffi::c_void;
    use std::sync::{mpsc, Mutex};

    use super::super::{
        WerReportCloseHandle, WerReportCreate, WerpSetReportFlags, WER_REPORT_APPLICATION_CRASH,
        WER_REPORT_INFORMATION,
    };

    const PAGE_STRIDE: usize = 0x4000;

    static PROMPT_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct ReportGuard(HANDLE);

    impl Drop for ReportGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WerReportCloseHandle(self.0);
                }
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

    unsafe fn create_test_report(app_name: Option<&str>, foreign_proc: bool) -> HANDLE {
        let ev = to_wide_z("APPCRASH");
        let mut h: HANDLE = ptr::null_mut();
        let hr = if app_name.is_some() || foreign_proc {
            let mut info: WER_REPORT_INFORMATION = std::mem::zeroed();
            info.dwSize = size_of::<WER_REPORT_INFORMATION>() as u32;
            if foreign_proc {
                info.hProcess = 0x5678usize as HANDLE;
            }
            if let Some(name) = app_name {
                let w = to_wide_z(name);
                info.wzApplicationName[..w.len()].copy_from_slice(&w);
            }
            WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, &info, &mut h)
        } else {
            WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h)
        };
        assert_eq!(hr, S_OK);
        assert!(!h.is_null());
        h
    }

    unsafe fn create_test_owner(x: i32, y: i32) -> HWND {
        let cls = to_wide_z("Static");
        let title = to_wide_z("Prompt450 Owner");
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            ws::POPUP,
            x,
            y,
            160,
            80,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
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

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HookAction {
        ClickOk,
        ClickCancel,
        SendClose,
        Reentrant,
        DestroyOwnerThenOk,
        CloseReportThenOk,
        SetBlockingFlagThenOk,
        FreeHeapOutputThenOk,
        ProtectOutputReadOnlyThenOk,
        HideThenSpoofOkThenClose,
        ForgeEndDialogOk,
    }

    struct HookState {
        armed: bool,
        fired: bool,
        action: Option<HookAction>,
        owner_check: HWND,
        report_target: HANDLE,
        heap_out_ptr: *mut c_void,
        vm_out_page: *mut c_void,
        title: String,
        header: String,
        content: String,
        ok_text: String,
        cancel_text: String,
        focus_id: i32,
        owner_disabled: bool,
        dlg_rect: RECT,
        reentrant_hr: HRESULT,
    }

    impl Default for HookState {
        fn default() -> Self {
            Self {
                armed: false,
                fired: false,
                action: None,
                owner_check: ptr::null_mut(),
                report_target: ptr::null_mut(),
                heap_out_ptr: ptr::null_mut(),
                vm_out_page: ptr::null_mut(),
                title: String::new(),
                header: String::new(),
                content: String::new(),
                ok_text: String::new(),
                cancel_text: String::new(),
                focus_id: 0,
                owner_disabled: false,
                dlg_rect: RECT::default(),
                reentrant_hr: S_OK,
            }
        }
    }

    thread_local! {
        static HOOK_STATE: RefCell<HookState> = RefCell::new(HookState::default());
    }

    fn arm_hook(
        action: HookAction,
        owner_check: HWND,
        report_target: HANDLE,
        heap_out_ptr: *mut c_void,
        vm_out_page: *mut c_void,
    ) {
        HOOK_STATE.with(|s| {
            *s.borrow_mut() = HookState {
                armed: true,
                action: Some(action),
                owner_check,
                report_target,
                heap_out_ptr,
                vm_out_page,
                ..HookState::default()
            };
        });
    }

    unsafe extern "win64" fn test_prompt_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = ptr::read_unaligned(lp as *const CWPSTRUCT);
            let (armed, fired, action, owner_check, report_target, heap_out_ptr, vm_out_page) =
                HOOK_STATE.with(|s| {
                    let st = s.borrow();
                    (
                        st.armed,
                        st.fired,
                        st.action,
                        st.owner_check,
                        st.report_target,
                        st.heap_out_ptr,
                        st.vm_out_page,
                    )
                });

            if armed
                && !fired
                && cwp.message == wm::WINDOWPOSCHANGED
                && window::IsWindowVisible(cwp.hwnd as HWND) != FALSE
            {
                let hdlg = cwp.hwnd as HWND;
                let hhdr = dialog::GetDlgItem(hdlg, IDC_PROMPT_HEADER);
                let hcnt = dialog::GetDlgItem(hdlg, IDC_PROMPT_CONTENT);
                let hok = dialog::GetDlgItem(hdlg, IDOK);
                let hcancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                if !hhdr.is_null() && !hcnt.is_null() && !hok.is_null() && !hcancel.is_null() {
                    let title = read_window_text(hdlg);
                    let header = read_window_text(hhdr);
                    let content = read_window_text(hcnt);
                    let ok_text = read_window_text(hok);
                    let cancel_text = read_window_text(hcancel);
                    let focus = input::GetFocus();
                    let focus_id = if focus.is_null() {
                        0
                    } else {
                        dialog::GetDlgCtrlID(focus)
                    };
                    let owner_disabled = !owner_check.is_null()
                        && window::IsWindowEnabled(owner_check) == FALSE;
                    let mut dlg_rect = RECT::default();
                    let _ = window::GetWindowRect(hdlg, &mut dlg_rect);

                    HOOK_STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.fired = true;
                        st.title = title;
                        st.header = header;
                        st.content = content;
                        st.ok_text = ok_text;
                        st.cancel_text = cancel_text;
                        st.focus_id = focus_id;
                        st.owner_disabled = owner_disabled;
                        st.dlg_rect = dlg_rect;
                    });

                    match action {
                        Some(HookAction::ClickOk) => {
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::ClickCancel) => {
                            let _ = message::PostMessageW(hcancel, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::SendClose) => {
                            let _ = message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                        }
                        Some(HookAction::Reentrant) => {
                            let inp = WER_USER_PROMPT_INPUT {
                                pwzMainInstruction: ptr::null(),
                                pwzContent: ptr::null(),
                                pwzAcceptButton: ptr::null(),
                                pwzCancelButton: ptr::null(),
                                bRequireElevation: FALSE,
                            };
                            let mut inner_resp = TRUE;
                            let hr =
                                WerpPromtUser(report_target, ptr::null_mut(), &inp, &mut inner_resp);
                            HOOK_STATE.with(|s| s.borrow_mut().reentrant_hr = hr);
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::DestroyOwnerThenOk) => {
                            if !owner_check.is_null() {
                                let _ = window::DestroyWindow(owner_check);
                            }
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::CloseReportThenOk) => {
                            if !report_target.is_null() {
                                let _ = WerReportCloseHandle(report_target);
                            }
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::SetBlockingFlagThenOk) => {
                            if !report_target.is_null() {
                                let _ = WerpSetReportFlags(report_target, 0x0008_0000);
                            }
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::FreeHeapOutputThenOk) => {
                            if !heap_out_ptr.is_null() {
                                let _ = HeapFree(GetProcessHeap(), 0, heap_out_ptr);
                            }
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::ProtectOutputReadOnlyThenOk) => {
                            if !vm_out_page.is_null() {
                                let mut old_prot = 0u32;
                                let _ = VirtualProtect(
                                    vm_out_page,
                                    PAGE_STRIDE,
                                    PAGE_READONLY,
                                    &mut old_prot,
                                );
                            }
                            let _ = message::PostMessageW(hok, wm::BM_CLICK, 0, 0);
                        }
                        Some(HookAction::HideThenSpoofOkThenClose) => {
                            let _ = window::ShowWindow(hdlg, window::SW_HIDE);
                            let _ = message::SendMessageW(
                                hdlg,
                                wm::COMMAND,
                                IDOK as WPARAM,
                                hok as LPARAM,
                            );
                            let _ = message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                        }
                        Some(HookAction::ForgeEndDialogOk) => {
                            let _ = dialog::EndDialog(hdlg, IDOK as isize);
                        }
                        None => {}
                    }
                }
            }
        }
        CallNextHookEx(0, code, wp, lp)
    }

    #[test]
    fn werp_promt_user_validation_and_modal_interactions() {
        let _lock = PROMPT_TEST_LOCK.lock().unwrap();

        unsafe {
            // 1. Export table check (once wired by wer.rs).
            let target =
                crate::lookup("wer.dll", "WerpPromtUser").expect("wer.dll!WerpPromtUser export");
            assert!(!crate::is_wine_stub(target));

            let h_rep = ReportGuard(create_test_report(Some("Prompt450App"), false));
            let h_foreign = ReportGuard(create_test_report(Some("ForeignApp"), true));
            let owner = WindowGuard(create_test_owner(100, 120));

            let hdr_w = to_wide_z("Send diagnostic information?");
            let cnt_w = to_wide_z("Problem details were collected locally.");
            let ok_w = to_wide_z("Allow");
            let cancel_w = to_wide_z("Decline");
            let base_input = WER_USER_PROMPT_INPUT {
                pwzMainInstruction: hdr_w.as_ptr(),
                pwzContent: cnt_w.as_ptr(),
                pwzAcceptButton: ok_w.as_ptr(),
                pwzCancelButton: cancel_w.as_ptr(),
                bRequireElevation: FALSE,
            };

            // 2. Negative validation before any hook is installed.
            let mut resp: BOOL = 77;
            assert_eq!(
                WerpPromtUser(ptr::null_mut(), owner.0, &base_input, &mut resp),
                E_INVALIDARG
            );
            assert_eq!(resp, 77); // NULL hReport returns before touching output
            assert_eq!(
                WerpPromtUser(h_rep.0, owner.0, ptr::null(), &mut resp),
                E_INVALIDARG
            );
            assert_eq!(resp, 77); // NULL pInput returns before touching output
            assert_eq!(
                WerpPromtUser(h_rep.0, owner.0, &base_input, ptr::null_mut()),
                E_INVALIDARG
            );

            // Forged and closed report handles -> E_INVALIDARG with *pbUserResponse cleared.
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(0x1234usize as HANDLE, ptr::null_mut(), &base_input, &mut resp),
                E_INVALIDARG
            );
            assert_eq!(resp, FALSE);

            let closed_h = create_test_report(None, false);
            assert_eq!(WerReportCloseHandle(closed_h), S_OK);
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(closed_h, ptr::null_mut(), &base_input, &mut resp),
                E_INVALIDARG
            );
            assert_eq!(resp, FALSE);

            // Foreign-process report -> E_ACCESSDENIED.
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_foreign.0, ptr::null_mut(), &base_input, &mut resp),
                E_ACCESSDENIED
            );
            assert_eq!(resp, FALSE);

            // Report flag mask 0x0018_0000 blocks UI with ERROR_CAN_NOT_COMPLETE (0x800703EF).
            for bad_flag in [0x0008_0000u32, 0x0010_0000u32, 0x0018_0000u32] {
                assert_eq!(WerpSetReportFlags(h_rep.0, bad_flag), S_OK);
                resp = TRUE;
                assert_eq!(
                    WerpPromtUser(h_rep.0, owner.0, &base_input, &mut resp),
                    HRESULT_ERROR_CAN_NOT_COMPLETE
                );
                assert_eq!(resp, FALSE);
            }
            assert_eq!(WerpSetReportFlags(h_rep.0, 0x0000_0001), S_OK);

            // Unsupported elevation -> ERROR_NOT_SUPPORTED (0x80070032).
            let mut elev_input = base_input;
            elev_input.bRequireElevation = TRUE;
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, owner.0, &elev_input, &mut resp),
                HRESULT_ERROR_NOT_SUPPORTED
            );
            assert_eq!(resp, FALSE);

            // Invalid owner & cross-thread owner.
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, 0x1234usize as HWND, &base_input, &mut resp),
                HRESULT_ERROR_INVALID_WINDOW_HANDLE
            );
            assert_eq!(resp, FALSE);

            let (tx_hwnd, rx_hwnd) = mpsc::channel::<usize>();
            let (tx_done, rx_done) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let w = WindowGuard(create_test_owner(10, 10));
                tx_hwnd.send(w.0 as usize).unwrap();
                let _ = rx_done.recv();
            });
            let other_hwnd = rx_hwnd.recv().unwrap() as HWND;
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, other_hwnd, &base_input, &mut resp),
                HRESULT_ERROR_WINDOW_OF_OTHER_THREAD
            );
            assert_eq!(resp, FALSE);
            let _ = tx_done.send(());
            worker.join().unwrap();

            // Guard-page straddling string pointer & read-only output buffer -> ERROR_NOACCESS.
            let pages = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pages.cast::<u8>().add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                0
            );
            let straddle_w = pages.cast::<u8>().add(PAGE_STRIDE - 4).cast::<u16>();
            ptr::write_unaligned(straddle_w, b'A' as u16);
            ptr::write_unaligned(straddle_w.add(1), b'B' as u16);
            let mut bad_str_input = base_input;
            bad_str_input.pwzMainInstruction = straddle_w;
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &bad_str_input, &mut resp),
                HRESULT_ERROR_NOACCESS
            );
            assert_eq!(resp, FALSE);

            assert_ne!(
                VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, pages.cast::<BOOL>()),
                HRESULT_ERROR_NOACCESS
            );
            assert_ne!(
                VirtualProtect(pages, PAGE_STRIDE, PAGE_READWRITE, &mut old_prot),
                0
            );

            // Headless without hook driver -> ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION.
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, owner.0, &base_input, &mut resp),
                HRESULT_ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            );
            assert_eq!(resp, FALSE);

            // 3. Install genuine WH_CALLWNDPROC guest driver for modal tests.
            let hook_ptr = test_prompt_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let _hook = HookGuard(SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                ptr::null_mut(),
                GetCurrentThreadId(),
            ));
            assert_ne!(_hook.0, 0);

            // 3a. Positive accept with owner window + custom texts.
            arm_hook(
                HookAction::ClickOk,
                owner.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = FALSE;
            assert_eq!(WerpPromtUser(h_rep.0, owner.0, &base_input, &mut resp), S_OK);
            assert_eq!(resp, TRUE);
            assert_ne!(window::IsWindowEnabled(owner.0), FALSE);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert!(st.fired);
                assert!(st.owner_disabled);
                assert_eq!(st.focus_id, IDCANCEL);
                assert_eq!(st.title, "Prompt450App");
                assert_eq!(st.header, "Send diagnostic information?");
                assert_eq!(st.content, "Problem details were collected locally.");
                assert_eq!(st.ok_text, "Allow");
                assert_eq!(st.cancel_text, "Decline");
                assert_eq!(st.dlg_rect.left, 100 + OWNER_POS_OFFSET);
                assert_eq!(st.dlg_rect.top, 120 + OWNER_POS_OFFSET);
            });

            // 3b. Cancel button -> S_OK, FALSE.
            arm_hook(
                HookAction::ClickCancel,
                owner.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(WerpPromtUser(h_rep.0, owner.0, &base_input, &mut resp), S_OK);
            assert_eq!(resp, FALSE);

            // 3c. WM_CLOSE -> S_OK, FALSE.
            arm_hook(
                HookAction::SendClose,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, &mut resp),
                S_OK
            );
            assert_eq!(resp, FALSE);

            // 3d. All-NULL input string pointers + unaligned output buffer.
            let default_input = WER_USER_PROMPT_INPUT {
                pwzMainInstruction: ptr::null(),
                pwzContent: ptr::null(),
                pwzAcceptButton: ptr::null(),
                pwzCancelButton: ptr::null(),
                bRequireElevation: FALSE,
            };
            let mut raw_out = [0xA5u8; size_of::<BOOL>() + 2];
            arm_hook(
                HookAction::ClickOk,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert_eq!(
                WerpPromtUser(
                    h_rep.0,
                    ptr::null_mut(),
                    &default_input,
                    raw_out.as_mut_ptr().add(1).cast::<BOOL>(),
                ),
                S_OK
            );
            assert_eq!(raw_out[0], 0xA5);
            assert_eq!(raw_out[1 + size_of::<BOOL>()], 0xA5);
            let unaligned_val = i32::from_le_bytes([raw_out[1], raw_out[2], raw_out[3], raw_out[4]]);
            assert_eq!(unaligned_val, TRUE);
            HOOK_STATE.with(|s| {
                let st = s.borrow();
                assert_eq!(st.header, DEFAULT_HEADER);
                assert_eq!(st.content, DEFAULT_CONTENT);
                assert_eq!(st.ok_text, DEFAULT_ACCEPT);
                assert_eq!(st.cancel_text, DEFAULT_CANCEL);
            });

            // 3e. Same-thread reentry inside modal -> inner fails ERROR_BUSY, outer succeeds.
            arm_hook(
                HookAction::Reentrant,
                ptr::null_mut(),
                h_rep.0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = FALSE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, &mut resp),
                S_OK
            );
            assert_eq!(resp, TRUE);
            HOOK_STATE.with(|s| assert_eq!(s.borrow().reentrant_hr, HRESULT_ERROR_BUSY));

            // 3f. Destroy owner during modal -> ERROR_INVALID_WINDOW_HANDLE, FALSE.
            let doomed_owner = create_test_owner(50, 50);
            arm_hook(
                HookAction::DestroyOwnerThenOk,
                doomed_owner,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, doomed_owner, &base_input, &mut resp),
                HRESULT_ERROR_INVALID_WINDOW_HANDLE
            );
            assert_eq!(resp, FALSE);

            // 3g. Close report during modal -> E_INVALIDARG, FALSE.
            let doomed_rep = create_test_report(Some("DoomedRep"), false);
            arm_hook(
                HookAction::CloseReportThenOk,
                ptr::null_mut(),
                doomed_rep,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(doomed_rep, ptr::null_mut(), &base_input, &mut resp),
                E_INVALIDARG
            );
            assert_eq!(resp, FALSE);

            // 3h. Mutate report flags to blocking 0x0008_0000 during modal -> ERROR_CAN_NOT_COMPLETE.
            arm_hook(
                HookAction::SetBlockingFlagThenOk,
                ptr::null_mut(),
                h_rep.0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, &mut resp),
                HRESULT_ERROR_CAN_NOT_COMPLETE
            );
            assert_eq!(resp, FALSE);
            assert_eq!(WerpSetReportFlags(h_rep.0, 0), S_OK);

            // 3i. HeapFree output during modal -> OutputSpan watch rejects publish with ERROR_NOACCESS.
            let heap_out = HeapAlloc(GetProcessHeap(), 0, 16);
            assert!(!heap_out.is_null());
            arm_hook(
                HookAction::FreeHeapOutputThenOk,
                ptr::null_mut(),
                ptr::null_mut(),
                heap_out,
                ptr::null_mut(),
            );
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, heap_out.cast::<BOOL>()),
                HRESULT_ERROR_NOACCESS
            );

            // 3j. VirtualProtect output to PAGE_READONLY during modal -> ERROR_NOACCESS.
            arm_hook(
                HookAction::ProtectOutputReadOnlyThenOk,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                pages,
            );
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, pages.cast::<BOOL>()),
                HRESULT_ERROR_NOACCESS
            );
            assert_ne!(VirtualFree(pages, 0, MEM_RELEASE), 0);

            // 3k. Hide dialog then spoof WM_COMMAND(IDOK) -> disarmed, cannot accept.
            arm_hook(
                HookAction::HideThenSpoofOkThenClose,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, &mut resp),
                S_OK
            );
            assert_eq!(resp, FALSE);

            // 3l. Forged EndDialog(IDOK) bypassing WM_COMMAND -> ERROR_INVALID_DATA, FALSE.
            arm_hook(
                HookAction::ForgeEndDialogOk,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            resp = TRUE;
            assert_eq!(
                WerpPromtUser(h_rep.0, ptr::null_mut(), &base_input, &mut resp),
                HRESULT_ERROR_INVALID_DATA
            );
            assert_eq!(resp, FALSE);
        }
    }
}
