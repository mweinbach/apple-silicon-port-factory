//! Guest-local `wer.dll!WerpShowUpsellUI` modal Windows Error Reporting upsell
//! prompt.
//!
//! # Verified static Win64 AMD64 PE/PDB evidence
//! Verified independently via read-only PE export/import/RSDS inspection,
//! PDB public symbol decoding (`llvm-pdbutil dump -publics`), and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft retail x64 binaries and RSDS-matched PDBs:
//!
//! 1. **Windows 7 RTM (`6.1.7600.16385`) x64 `wer.dll`** (MSDL key
//!    `4A5BE0817c000`, SHA-256
//!    `914ad22d98975578bc14d821f72e8dfce24f2092f9c299d24ebbaf5408fe8b8b`;
//!    RSDS `wer.pdb` `73B967D92AC143868AFF9F21BDFA12A22`, SHA-256
//!    `2479a399bb7efc4fb52f04afcd019be105f7a596b49d9365ad558a26639748ef`):
//!    - Export `#70` `WerpShowUpsellUI` (RVA `0x354cc`,
//!      `?WerpShowUpsellUI@@YAJPEAUHWND__@@PEAH@Z` ->
//!      `HRESULT WerpShowUpsellUI(HWND hwndParent, BOOL *pbAccepted)`):
//!      unconditional `jmp` to delay-load stub `0x5aa20` (`jmpq *__imp_WerUIShowUpsell`,
//!      IAT RVA `0x712c8` -> `werui.dll!WerUIShowUpsell`).
//!
//! 2. **Windows 8 RTM (`6.2.9200.16384`) x64 `wer.dll`** (MSDL key
//!    `501081CC6e000`, SHA-256
//!    `88956fda549da91bfe914955450aae973460bc72870ea3c76b0a0c370b2d3d83`;
//!    RSDS `wer.pdb` `78387D764F934E009F06708FEB413F182`):
//!    - Export `#72` `WerpShowUpsellUI` (RVA `0xda44`,
//!      `?WerpShowUpsellUI@@YAJPEAUHWND__@@PEAH@Z`):
//!      `jmpq *__imp_WerUIShowUpsell` (IAT RVA `0x641b8` -> `werui.dll!WerUIShowUpsell`).
//!
//! 3. **Windows 8.1 (`6.3.9600.17415`) x64 `wer.dll`** (MSDL key
//!    `54503B1284000`, SHA-256
//!    `085ec92f705b09b6a464ffa27dce9bd76b67ba050909856dc5488af1f9e8faeb`;
//!    RSDS `wer.pdb` `7EF9FEE536B241539C3DB3634F07E4A92`):
//!    - Export `#75` `WerpShowUpsellUI` (RVA `0x29b20`,
//!      `?WerpShowUpsellUI@@YAJPEAUHWND__@@PEAH@Z`):
//!      `jmpq *__imp_WerUIShowUpsell` (IAT RVA `0x811d0` -> `werui.dll!WerUIShowUpsell`).
//!
//! 4. **Windows 10 TH1 (`10.0.10240.18215`) x64 `werui.dll`** (MSDL key
//!    `5CCBDF7474000`, SHA-256
//!    `0ae96a04214950249ca77f620c2a453731fa340f1e16fedff874cb2e02fbe8b5`;
//!    RSDS `WerUi.pdb` `05E0BD73F02F434CB1E5946AF2E4B5EB1`, SHA-256
//!    `a2622bf5854e59339dc18b6a9e372612d0b487c60c7b38913fe3698e2f6c942d`):
//!    - Export `#8` `WerUIShowUpsell` (RVA `0x165f0`):
//!      rejects `hwndParent == NULL` or `pbAccepted == NULL` with `E_INVALIDARG`
//!      (`0x80070057`) without writing `*pbAccepted`, then forwards to
//!      `CConsentUI::Static_ShowUpSellUI` (`0x1c174`).
//!    - `CConsentUI::Static_ShowUpSellUI` (`0x1c174`): creates a temporary
//!      non-critical `"Temp"` report, initializes `CConsentUI` (`0x1b50c`),
//!      calls `CConsentUI::UpSellShowUI(pbAccepted, FALSE)` (`0x1bac0`), closes
//!      the temporary report handle, and returns the `HRESULT`.
//!    - `CConsentUI::UpSellShowUI` (`0x1bac0`): configures a modal two-choice
//!      prompt (`cxWidth = 0xd3`, instruction `0x108`, content `0x109`,
//!      `buttons[0] = { IDOK (1), 0x10a }`, `buttons[1] = { IDCANCEL (2), 0x10b }`,
//!      `dwFlags = 0x13` = `TDF_ENABLE_HYPERLINKS | TDF_USE_HICON_MAIN |
//!      TDF_USE_COMMAND_LINKS`), and on `S_OK` outputs
//!      `*pbAccepted = (chosen == 1) ? TRUE : FALSE`.
//!    - Performs zero enrollment, zero registry writes, zero telemetry upload,
//!      and zero system changes (consent/UpSell registry persistence lives
//!      separately in `CConsentUI::UpSellCheckAndPrompt` at `0x1bcd8`, which
//!      `WerUIShowUpsell` does not invoke).
//!
//! # Guest isolation & modal invariants
//! - Strictly guest-local: displays a genuine Win32 modal choice dialog via
//!   `DialogBoxIndirectParamW` with real `Static` and `Button` controls
//!   (`IDC_UPSELL_INSTRUCTION = 0x108`, `IDC_UPSELL_CONTENT = 0x109`,
//!   `IDOK = 1`, `IDCANCEL = 2`) and returns the user's choice in `*pbAccepted`
//!   with zero enrollment, upload, registry, or host side effects.
//! - Zero headless auto-acceptance and zero synthetic cancellation: fails with
//!   `HRESULT_FROM_WIN32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)` when
//!   neither an interactive GUI desktop nor an active guest Win32 hook driver
//!   (e.g. `WH_CALLWNDPROC`) is present.
//! - Pins `pbAccepted` via `crate::heap::OutputSpan` before opening the modal
//!   dialog and publishes only under the live output watch/VM pin after the
//!   modal completes cleanly.
//! - Revalidates owner `Arc<window::Window>` identity (`Arc::ptr_eq`), thread
//!   ownership, liveness, and callback validity across modal callbacks and
//!   after `DialogBoxIndirectParamW` returns, and rejects same-thread reentry.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::hresult_from_win32;
use crate::heap::OutputSpan;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threadpool::valid_callback;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, BOOL, E_FAIL, E_INVALIDARG, E_POINTER, FALSE, HRESULT, HWND, S_OK, TRUE};
use crate::user32::{self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM};

const ERROR_BUSY: u32 = 170;
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const MAX_DIALOG_STR_CCH: usize = 4095;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

// Retail `werui.dll` `CConsentUI::UpSellShowUI` (`0x1bac0`) button & string IDs.
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_UPSELL_INSTRUCTION: i32 = 0x0108;
const IDC_UPSELL_CONTENT: i32 = 0x0109;

// Retail `tdc.cxWidth = 0xd3` (211 DLUs).
const UPSELL_DLG_WIDTH: u16 = 0x00D3;
const UPSELL_DLG_HEIGHT: u16 = 112;

const UPSELL_TITLE: &str = "Windows Error Reporting";
const UPSELL_INSTRUCTION_TEXT: &str = "Check for solutions to problems automatically?";
const UPSELL_CONTENT_TEXT: &str =
    "Choose whether to turn on automatic solution checking. This prompt only returns your \
     choice to the calling application and does not change system settings or upload data.";
const UPSELL_ACCEPT_LABEL: &str = "&Turn on automatic checking";
const UPSELL_DECLINE_LABEL: &str = "&Do not turn on";

thread_local! {
    static IN_UPSELL_DIALOG: Cell<bool> = const { Cell::new(false) };
    static ACTIVE_UPSELL_DLGS: RefCell<Vec<Rc<UpsellDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

static NEXT_UPSELL_TOKEN: AtomicUsize = AtomicUsize::new(1);

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_UPSELL_DIALOG.set(false);
    }
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_UPSELL_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

fn is_interactive_gui() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn writable_span(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, true).is_none())
}

fn readable_span(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, false).is_none())
}

unsafe fn validate_owner(owner: HWND) -> Result<Arc<window::Window>, HRESULT> {
    if owner.is_null() {
        return Err(E_INVALIDARG);
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE));
    };
    if w.tid != thread_id() {
        return Err(hresult_from_win32(ERROR_WINDOW_OF_OTHER_THREAD));
    }
    let d = w.data();
    if d.destroying {
        return Err(hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE));
    }
    let wndproc = d.wndproc;
    if wndproc != 0 && user32::resolve_typed_wndproc(wndproc).is_none() && !valid_callback(wndproc)
    {
        return Err(hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE));
    }
    drop(d);
    Ok(w)
}

unsafe fn revalidate_owner(owner: HWND, original: &Arc<window::Window>) -> Result<(), HRESULT> {
    let live = validate_owner(owner)?;
    if !Arc::ptr_eq(original, &live) {
        return Err(hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Dialog template builder
// ---------------------------------------------------------------------------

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
        self.push_wide_z_bounded(title, MAX_DIALOG_STR_CCH);
        self.push_words(&[0]);
        self.count += 1;
        self.bytes[8..10].copy_from_slice(&self.count.to_le_bytes());
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

fn build_upsell_template() -> Vec<u8> {
    let mut b = TemplateBuilder::new(UPSELL_TITLE, UPSELL_DLG_WIDTH, UPSELL_DLG_HEIGHT);
    b.control(
        CLASS_STATIC,
        IDC_UPSELL_INSTRUCTION,
        SS_NOPREFIX,
        [10, 10, 191, 20],
        UPSELL_INSTRUCTION_TEXT,
    );
    b.control(
        CLASS_STATIC,
        IDC_UPSELL_CONTENT,
        SS_NOPREFIX,
        [10, 34, 191, 44],
        UPSELL_CONTENT_TEXT,
    );
    b.control(
        CLASS_BUTTON,
        IDOK,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [10, 84, 92, 18],
        UPSELL_ACCEPT_LABEL,
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP | controls::BS_PUSHBUTTON,
        [109, 84, 92, 18],
        UPSELL_DECLINE_LABEL,
    );
    b.finish()
}

// ---------------------------------------------------------------------------
// Modal upsell dialog session & window procedure
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPhase {
    Init,
    Open,
    Closed,
}

struct UpsellDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    instr_win: RefCell<Option<Arc<window::Window>>>,
    content_win: RefCell<Option<Arc<window::Window>>>,
    ok_win: RefCell<Option<Arc<window::Window>>>,
    cancel_win: RefCell<Option<Arc<window::Window>>>,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    choice: Cell<Option<bool>>,
    error: Cell<HRESULT>,
    owner_hwnd: HWND,
    original_owner: Arc<window::Window>,
}

impl UpsellDialogSession {
    fn disarm(&self) {
        self.phase.set(DialogPhase::Closed);
    }

    unsafe fn fail(&self, hwnd: HWND, hr: HRESULT) {
        if self.phase.get() == DialogPhase::Closed {
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.choice.set(None);
        self.error.set(hr);
        self.ended_by_us.set(true);
        if !hwnd.is_null() {
            dialog::EndDialog(hwnd, -1);
        }
    }

    unsafe fn complete_choice(&self, hwnd: HWND, accepted: bool) {
        if self.phase.get() != DialogPhase::Open {
            return;
        }
        if let Err(hr) = revalidate_owner(self.owner_hwnd, &self.original_owner) {
            self.fail(hwnd, hr);
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.choice.set(Some(accepted));
        self.ended_by_us.set(true);
        dialog::EndDialog(hwnd, if accepted { IDOK } else { IDCANCEL } as isize);
    }

    fn verify_dialog_live(&self, hwnd: HWND) -> Option<Arc<window::Window>> {
        if hwnd.is_null() || self.hwnd.get() != hwnd as usize {
            return None;
        }
        let expected = self.dlg_win.borrow().clone()?;
        let live = window::get(hwnd as usize)?;
        if !Arc::ptr_eq(&live, &expected) || live.tid != thread_id() {
            return None;
        }
        let d = live.data();
        if d.destroying || d.wndproc != user32::WNDPROC_HANDLE_DEF_DLG_W {
            return None;
        }
        drop(d);
        Some(live)
    }

    fn dialog_is_visible(&self, hwnd: HWND) -> bool {
        self.verify_dialog_live(hwnd)
            .is_some_and(|w| w.data().visible)
    }

    unsafe fn verify_control(
        &self,
        hwnd: HWND,
        id: i32,
        class_name: &str,
        expected_wndproc: usize,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_dialog_live(hwnd)?;
        let expected = slot.borrow().clone()?;
        let ctrl_hwnd = dialog::GetDlgItem(hwnd, id);
        if ctrl_hwnd.is_null() || ctrl_hwnd as usize != expected.hwnd {
            return None;
        }
        let live = window::get(ctrl_hwnd as usize)?;
        if !Arc::ptr_eq(&live, &expected)
            || live.tid != thread_id()
            || !live.class.system
            || !live.class.name.eq_ignore_ascii_case(class_name)
        {
            return None;
        }
        let d = live.data();
        if d.parent != hwnd as usize
            || d.id != id as usize
            || d.destroying
            || d.wndproc != expected_wndproc
        {
            return None;
        }
        Some(ctrl_hwnd)
    }

    unsafe fn verify_button(
        &self,
        hwnd: HWND,
        id: i32,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_control(hwnd, id, "Button", user32::WNDPROC_HANDLE_BUTTON, slot)
    }

    unsafe fn verify_all_controls(&self, hwnd: HWND) -> Option<()> {
        self.verify_control(
            hwnd,
            IDC_UPSELL_INSTRUCTION,
            "Static",
            user32::WNDPROC_HANDLE_STATIC,
            &self.instr_win,
        )?;
        self.verify_control(
            hwnd,
            IDC_UPSELL_CONTENT,
            "Static",
            user32::WNDPROC_HANDLE_STATIC,
            &self.content_win,
        )?;
        self.verify_button(hwnd, IDOK, &self.ok_win)?;
        self.verify_button(hwnd, IDCANCEL, &self.cancel_win)?;
        Some(())
    }
}

unsafe fn capture_control(
    hwnd: HWND,
    id: i32,
    class_name: &str,
    expected_wndproc: usize,
    require_native: bool,
) -> Result<Arc<window::Window>, HRESULT> {
    let ctrl_hwnd = dialog::GetDlgItem(hwnd, id);
    let Some(w) = window::get(ctrl_hwnd as usize).filter(|w| {
        let d = w.data();
        w.tid == thread_id()
            && w.class.system
            && w.class.name.eq_ignore_ascii_case(class_name)
            && d.parent == hwnd as usize
            && d.id == id as usize
            && !d.destroying
            && d.wndproc == expected_wndproc
    }) else {
        return Err(hresult_from_win32(err::ERROR_INVALID_DATA));
    };
    if require_native && !w.data().native_control {
        return Err(hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION));
    }
    Ok(w)
}

unsafe extern "win64" fn upsell_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_UPSELL_DLGS.with(|stack| {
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

            let interactive = is_interactive_gui();
            let instr_win = match capture_control(
                hwnd,
                IDC_UPSELL_INSTRUCTION,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
                false,
            ) {
                Ok(w) => w,
                Err(hr) => {
                    session.fail(hwnd, hr);
                    return 1;
                }
            };
            let content_win = match capture_control(
                hwnd,
                IDC_UPSELL_CONTENT,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
                false,
            ) {
                Ok(w) => w,
                Err(hr) => {
                    session.fail(hwnd, hr);
                    return 1;
                }
            };
            let ok_win = match capture_control(
                hwnd,
                IDOK,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                interactive,
            ) {
                Ok(w) => w,
                Err(hr) => {
                    session.fail(hwnd, hr);
                    return 1;
                }
            };
            let cancel_win = match capture_control(
                hwnd,
                IDCANCEL,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                interactive,
            ) {
                Ok(w) => w,
                Err(hr) => {
                    session.fail(hwnd, hr);
                    return 1;
                }
            };

            let ok_hwnd = ok_win.hwnd as HWND;
            *session.instr_win.borrow_mut() = Some(instr_win);
            *session.content_win.borrow_mut() = Some(content_win);
            *session.ok_win.borrow_mut() = Some(ok_win);
            *session.cancel_win.borrow_mut() = Some(cancel_win);

            // Retail `UpSellShowUI` leaves `nDefaultButton = 0`, selecting button 0 (`IDOK`).
            input::SetFocus(ok_hwnd);
            if session.phase.get() != DialogPhase::Init {
                return 1;
            }
            if session.verify_all_controls(hwnd).is_none() {
                session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
                return 1;
            }
            if let Err(hr) = revalidate_owner(session.owner_hwnd, &session.original_owner) {
                session.fail(hwnd, hr);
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
                    let Some(target) = session.verify_button(hwnd, IDOK, &session.ok_win) else {
                        if session.phase.get() == DialogPhase::Open {
                            session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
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
                    if session.verify_all_controls(hwnd).is_none() {
                        session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
                        return 1;
                    }
                    session.complete_choice(hwnd, true);
                    1
                }
                (IDCANCEL, 0) => {
                    let Some(target) = session.verify_button(hwnd, IDCANCEL, &session.cancel_win)
                    else {
                        if session.phase.get() == DialogPhase::Open {
                            session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
                        }
                        return 1;
                    };
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if session.phase.get() != DialogPhase::Open || !session.dialog_is_visible(hwnd)
                    {
                        return 1;
                    }
                    if lp != 0 && window::IsWindowEnabled(target) == FALSE {
                        return 1;
                    }
                    session.complete_choice(hwnd, false);
                    1
                }
                _ => 0,
            }
        }
        wm::SHOWWINDOW => {
            if wp == 0 && session.phase.get() != DialogPhase::Closed {
                session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
            }
            0
        }
        wm::WINDOWPOSCHANGING | wm::WINDOWPOSCHANGED => {
            if lp != 0
                && session.phase.get() != DialogPhase::Closed
                && readable_span(lp as usize, size_of::<window::WINDOWPOS>())
            {
                let wpos = ptr::read_unaligned(lp as *const window::WINDOWPOS);
                if (wpos.flags & window::SWP_HIDEWINDOW) != 0 {
                    session.fail(hwnd, hresult_from_win32(err::ERROR_INVALID_DATA));
                }
            }
            0
        }
        wm::CLOSE => {
            if session.phase.get() == DialogPhase::Open && session.dialog_is_visible(hwnd) {
                session.complete_choice(hwnd, false);
            }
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

/// `wer.dll!WerpShowUpsellUI` (`wer.dll` Win7 `4A5BE0817c000` `#70` RVA `0x354cc`,
/// Win8 `501081CC6e000` `#72` RVA `0xda44`, Win8.1 `54503B1284000` `#75` RVA `0x29b20`
/// -> `werui.dll!WerUIShowUpsell` `5CCBDF7474000` `#8` RVA `0x165f0`).
///
/// Displays a genuine guest-local modal upsell choice dialog owned by
/// `hwnd_parent` and returns the user's choice (`TRUE` for `IDOK`, `FALSE` for
/// `IDCANCEL` / `WM_CLOSE`) in `*pb_accepted` with zero system/registry changes
/// and zero telemetry upload.
#[allow(non_snake_case)]
pub unsafe extern "win64" fn WerpShowUpsellUI(
    hwnd_parent: HWND,
    pb_accepted: *mut BOOL,
) -> HRESULT {
    if IN_UPSELL_DIALOG.replace(true) {
        return hresult_from_win32(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    if hwnd_parent.is_null() || pb_accepted.is_null() {
        return E_INVALIDARG;
    }

    let Some(out_span) = OutputSpan::capture(pb_accepted as usize, size_of::<BOOL>(), writable_span)
    else {
        return E_POINTER;
    };

    let original_owner = match validate_owner(hwnd_parent) {
        Ok(w) => w,
        Err(hr) => return hr,
    };

    if !is_interactive_gui() && !misc::has_modal_driver() {
        log::warn!(
            "WerpShowUpsellUI: non-interactive headless session -> HRESULT_FROM_WIN32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)"
        );
        return hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let template = build_upsell_template();
    let token = NEXT_UPSELL_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(UpsellDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        instr_win: RefCell::new(None),
        content_win: RefCell::new(None),
        ok_win: RefCell::new(None),
        cancel_win: RefCell::new(None),
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        choice: Cell::new(None),
        error: Cell::new(S_OK),
        owner_hwnd: hwnd_parent,
        original_owner,
    });

    ACTIVE_UPSELL_DLGS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _session_guard = SessionGuard(token);

    let saved_last_error = last_error();
    set_last_error(0);
    let proc = user32::register_typed_host_wndproc(upsell_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        ptr::null_mut(),
        template.as_ptr(),
        hwnd_parent,
        proc,
        token as LPARAM,
    );

    if let Err(hr) = revalidate_owner(hwnd_parent, &session.original_owner) {
        return hr;
    }

    let dlg_err = session.error.get();
    if dlg_err != S_OK {
        return dlg_err;
    }

    if res == -1 {
        let le = last_error();
        return if le != 0 {
            hresult_from_win32(le)
        } else {
            E_FAIL
        };
    }

    if !session.ended_by_us.get() {
        return hresult_from_win32(err::ERROR_INVALID_DATA);
    }

    let accepted = match (res, session.choice.get()) {
        (v, Some(true)) if v == IDOK as isize => TRUE,
        (v, Some(false)) if v == IDCANCEL as isize => FALSE,
        _ => return hresult_from_win32(err::ERROR_INVALID_DATA),
    };

    if !out_span.publish(None, || ptr::write_unaligned(pb_accepted, accepted)) {
        return E_POINTER;
    }

    set_last_error(saved_last_error);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::strings::to_wide_z;
    use crate::user32::{class, message, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null_mut;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    const BM_CLICK: u32 = 0x00F5;
    const PAGE_STRIDE: usize = 0x4000;
    const SENTINEL_BOOL: BOOL = 0x5A5A_1234u32 as i32;

    thread_local! {
        static DRIVER_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const {
            RefCell::new(Vec::new())
        };
    }

    unsafe extern "win64" fn test_driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const misc::CWPSTRUCT).read_unaligned();
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDC_UPSELL_INSTRUCTION).is_null() {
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
        misc::CallNextHookEx(0, code, wp, lp)
    }

    struct HookGuard(usize);

    impl Drop for HookGuard {
        fn drop(&mut self) {
            DRIVER_STEPS.with(|q| q.borrow_mut().clear());
            if self.0 != 0 {
                unsafe {
                    misc::UnhookWindowsHookEx(self.0);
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
                cb_size: size_of::<class::WNDCLASSEX>() as u32,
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
            let title = to_wide_z("Upsell450Owner");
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

    unsafe fn install_driver_hook() -> HookGuard {
        let hook_proc = test_driver_hook as *const () as usize;
        crate::register_native_va(hook_proc as u64, hook_proc);
        let hhk = misc::SetWindowsHookExW(
            misc::WH_CALLWNDPROC,
            hook_proc,
            null_mut(),
            GetCurrentThreadId(),
        );
        assert_ne!(hhk, 0);
        HookGuard(hhk)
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
    fn negative_validation_headless_and_cross_thread_owner() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = OwnerWindow::create("Upsell450NegCls");
            let mut accepted: BOOL = SENTINEL_BOOL;

            // 1. NULL owner or NULL output pointer -> E_INVALIDARG without touching output.
            assert_eq!(WerpShowUpsellUI(null_mut(), &mut accepted), E_INVALIDARG);
            assert_eq!(accepted, SENTINEL_BOOL);
            assert_eq!(WerpShowUpsellUI(owner.hwnd, null_mut()), E_INVALIDARG);
            assert_eq!(WerpShowUpsellUI(null_mut(), null_mut()), E_INVALIDARG);

            // 2. Dead / bogus owner HWND -> ERROR_INVALID_WINDOW_HANDLE without touching output.
            assert_eq!(
                WerpShowUpsellUI(0x1234_5678usize as HWND, &mut accepted),
                hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE)
            );
            assert_eq!(accepted, SENTINEL_BOOL);

            // 3. Unwritable output pages (PAGE_READONLY, PAGE_GUARD, PAGE_NOACCESS) -> E_POINTER.
            let base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 3,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(base.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                FALSE
            );
            assert_ne!(
                VirtualProtect(
                    base.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot
                ),
                FALSE
            );
            assert_ne!(
                VirtualProtect(
                    base.add(PAGE_STRIDE * 2).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                FALSE
            );
            assert_eq!(WerpShowUpsellUI(owner.hwnd, base.cast()), E_POINTER);
            assert_eq!(
                WerpShowUpsellUI(owner.hwnd, base.add(PAGE_STRIDE).cast()),
                E_POINTER
            );
            assert_eq!(
                WerpShowUpsellUI(owner.hwnd, base.add(PAGE_STRIDE * 2).cast()),
                E_POINTER
            );
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), FALSE);

            // 4. Headless without interactive GUI or guest hook -> refuse honestly, leave output intact.
            assert_eq!(
                WerpShowUpsellUI(owner.hwnd, &mut accepted),
                hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)
            );
            assert_eq!(accepted, SENTINEL_BOOL);
            assert_ne!(window::IsWindowEnabled(owner.hwnd), FALSE);

            // 5. Cross-thread owner HWND -> ERROR_WINDOW_OF_OTHER_THREAD.
            let (tx, rx) = std::sync::mpsc::channel::<usize>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let t = std::thread::spawn(move || {
                let foreign = OwnerWindow::create("Upsell450ForeignCls");
                tx.send(foreign.hwnd as usize).unwrap();
                let _ = done_rx.recv();
            });
            let foreign_hwnd = rx.recv().unwrap() as HWND;
            assert_eq!(
                WerpShowUpsellUI(foreign_hwnd, &mut accepted),
                hresult_from_win32(ERROR_WINDOW_OF_OTHER_THREAD)
            );
            assert_eq!(accepted, SENTINEL_BOOL);
            let _ = done_tx.send(());
            t.join().unwrap();
        }
    }

    #[test]
    fn modal_accept_decline_close_reentry_and_unaligned_output() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = OwnerWindow::create("Upsell450ModalCls");
            let _hook = install_driver_hook();

            // 1. Accept via genuine IDOK control click + verify controls, focus, owner disable, and reentry.
            let owner_hwnd = owner.hwnd;
            let captured = Rc::new(RefCell::new((
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0i32,
                false,
                0i32,
                0i32,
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
                    let mut re_out: BOOL = SENTINEL_BOOL;
                    let re_hr = WerpShowUpsellUI(owner_hwnd, &mut re_out);
                    *cap1.borrow_mut() = (
                        window_text(hdlg),
                        dlg_item_text(hdlg, IDC_UPSELL_INSTRUCTION),
                        dlg_item_text(hdlg, IDC_UPSELL_CONTENT),
                        dlg_item_text(hdlg, IDOK),
                        dlg_item_text(hdlg, IDCANCEL),
                        focus_id,
                        window::IsWindowEnabled(owner_hwnd) == FALSE,
                        re_hr,
                        re_out,
                    );
                    let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                    let h_cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                    assert!(!h_ok.is_null() && !h_cancel.is_null());
                    // Spoofed lParam on IDOK must be ignored.
                    message::PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, h_cancel as LPARAM);
                    // Genuine button click accepts.
                    message::PostMessageW(h_ok, BM_CLICK, 0, 0);
                }));
            });

            // Use an unaligned odd-offset output slot flanked by canary bytes.
            let mut raw_buf = [0xA5u8; 16];
            let unaligned_ptr = raw_buf.as_mut_ptr().add(3) as *mut BOOL;
            ptr::write_unaligned(unaligned_ptr, FALSE);
            assert_eq!(WerpShowUpsellUI(owner.hwnd, unaligned_ptr), S_OK);
            assert_eq!(ptr::read_unaligned(unaligned_ptr), TRUE);
            assert_eq!(raw_buf[0..3], [0xA5, 0xA5, 0xA5]);
            assert_eq!(raw_buf[7..16], [0xA5; 9]);
            assert_ne!(window::IsWindowEnabled(owner.hwnd), FALSE);

            let (title, instr, content, ok_txt, cancel_txt, focus_id, owner_disabled, re_hr, re_out) =
                captured.borrow().clone();
            assert_eq!(title, UPSELL_TITLE);
            assert_eq!(instr, UPSELL_INSTRUCTION_TEXT);
            assert_eq!(content, UPSELL_CONTENT_TEXT);
            assert_eq!(ok_txt, UPSELL_ACCEPT_LABEL);
            assert_eq!(cancel_txt, UPSELL_DECLINE_LABEL);
            assert_eq!(focus_id, IDOK);
            assert!(owner_disabled);
            assert_eq!(re_hr, hresult_from_win32(ERROR_BUSY));
            assert_eq!(re_out, SENTINEL_BOOL);

            // 2. Decline via genuine IDCANCEL button click -> S_OK, *pbAccepted = FALSE.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    let h_cancel = dialog::GetDlgItem(hdlg, IDCANCEL);
                    assert!(!h_cancel.is_null());
                    message::PostMessageW(h_cancel, BM_CLICK, 0, 0);
                }));
            });
            let mut accepted: BOOL = TRUE;
            assert_eq!(WerpShowUpsellUI(owner.hwnd, &mut accepted), S_OK);
            assert_eq!(accepted, FALSE);

            // 3. Dismiss via WM_CLOSE -> S_OK, *pbAccepted = FALSE.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                }));
            });
            accepted = TRUE;
            assert_eq!(WerpShowUpsellUI(owner.hwnd, &mut accepted), S_OK);
            assert_eq!(accepted, FALSE);
        }
    }

    #[test]
    fn revalidates_owner_identity_controls_and_output_watch_across_callbacks() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _hook = install_driver_hook();

            // 1. Owner destroyed inside callback -> ERROR_INVALID_WINDOW_HANDLE, output untouched.
            let doomed_owner = OwnerWindow::create("Upsell450DoomedOwnerCls");
            let doomed_hwnd = doomed_owner.hwnd;
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    window::DestroyWindow(doomed_hwnd);
                    let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(h_ok, BM_CLICK, 0, 0);
                }));
            });
            let mut accepted: BOOL = SENTINEL_BOOL;
            assert_eq!(
                WerpShowUpsellUI(doomed_hwnd, &mut accepted),
                hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE)
            );
            assert_eq!(accepted, SENTINEL_BOOL);

            let owner = OwnerWindow::create("Upsell450WatchCls");

            // 2. Output heap block freed across modal callback -> OutputSpan detects retirement -> E_POINTER.
            let heap = GetProcessHeap();
            assert!(!heap.is_null());
            let heap_out = HeapAlloc(heap, 0, size_of::<BOOL>()) as *mut BOOL;
            assert!(!heap_out.is_null());
            ptr::write_unaligned(heap_out, SENTINEL_BOOL);
            let heap_addr = heap_out as usize;
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    assert_ne!(HeapFree(heap, 0, heap_addr as *mut _), FALSE);
                    let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(h_ok, BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(WerpShowUpsellUI(owner.hwnd, heap_out), E_POINTER);

            // 3. Output VirtualAlloc page turned PAGE_READONLY across callback -> E_POINTER.
            let va_page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut BOOL;
            assert!(!va_page.is_null());
            ptr::write_unaligned(va_page, SENTINEL_BOOL);
            let va_addr = va_page as usize;
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let mut old_prot = 0u32;
                    assert_ne!(
                        VirtualProtect(va_addr as *mut _, PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                        FALSE
                    );
                    let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(h_ok, BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(WerpShowUpsellUI(owner.hwnd, va_page), E_POINTER);
            assert_eq!(ptr::read_unaligned(va_page), SENTINEL_BOOL);
            assert_ne!(VirtualFree(va_page.cast(), 0, MEM_RELEASE), FALSE);

            // 3b. Output VirtualAlloc page released (VirtualFree) across callback -> E_POINTER.
            let va_free = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut BOOL;
            assert!(!va_free.is_null());
            ptr::write_unaligned(va_free, SENTINEL_BOOL);
            let va_free_addr = va_free as usize;
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    assert_ne!(VirtualFree(va_free_addr as *mut _, 0, MEM_RELEASE), FALSE);
                    let h_ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(h_ok, BM_CLICK, 0, 0);
                }));
            });
            assert_eq!(WerpShowUpsellUI(owner.hwnd, va_free), E_POINTER);

            // 4. External ShowWindow(SW_HIDE) fails cleanly instead of hanging or synthetically cancelling.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    message::PostMessageW(hdlg, wm::SHOWWINDOW, 0, 0);
                }));
            });
            accepted = SENTINEL_BOOL;
            assert_eq!(
                WerpShowUpsellUI(owner.hwnd, &mut accepted),
                hresult_from_win32(err::ERROR_INVALID_DATA)
            );
            assert_eq!(accepted, SENTINEL_BOOL);

            // 5. External spoofed EndDialog(hdlg, IDOK) bypassing button click is rejected.
            DRIVER_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(|hdlg| {
                    dialog::EndDialog(hdlg, IDOK as isize);
                }));
            });
            accepted = SENTINEL_BOOL;
            assert_eq!(
                WerpShowUpsellUI(owner.hwnd, &mut accepted),
                hresult_from_win32(err::ERROR_INVALID_DATA)
            );
            assert_eq!(accepted, SENTINEL_BOOL);
        }
    }
}
