//! Win32 dialog boxes: `DLGTEMPLATE`/`DLGTEMPLATEEX` parsing, modeless and
//! modal dialog creation (`CreateDialog*`, `DialogBox*`, `EndDialog`),
//! `DefDlgProcW/A`, standard built-in dialog/control classes, and dialog item
//! helpers (`GetDlgItem`, `SetDlgItemText*`, `GetDlgItemText*`, `SetDlgItemInt`,
//! `GetDlgItemInt`, `SendDlgItemMessage*`, `IsDialogMessage*`,
//! `CheckDlgButton`, `IsDlgButtonChecked`, `GetNextDlgTabItem`).

// Dialog units, font handling and group navigation follow Wine 12.0-rc2
// dlls/user32/dialog.c (Copyright 1993, 1994, 1996 Alexandre Julliard,
// LGPL-2.1-or-later) and dlls/win32u/sysparams.c.
use super::defproc::DefWindowProcW;
use crate::kernel32::process::MulDiv;
use crate::misc::gdi32;
use super::input;
use super::message::{self, send_message, DispatchMessageA, DispatchMessageW, GetMessageW, PostQuitMessage, SendMessageA, SendMessageW, TranslateMessage};
use super::window::{self, CreateWindowExW, DestroyWindow, EnableWindow, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowTextA, SetWindowTextW, ShowWindow, SW_HIDE, SW_SHOWNORMAL};
use super::*;
use crate::types::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

mod aliases;
pub(super) use aliases::{call_proc_alias, is_proc_alias, proc_slot, unwrap_proc_alias};
pub(crate) use aliases::proc_alias;
mod directory;
pub(super) use directory::{removed_directory_input, retain_directory_input, take_directory_input};
mod encoding;
mod navigation;
pub(super) mod wow;

pub(super) use encoding::{dispatch_ansi, dispatch_wide_to_ansi};

pub const DWLP_MSGRESULT: i32 = 0;
pub const DWLP_DLGPROC: i32 = 8;
pub const DWLP_USER: i32 = 16;

const DLGWINDOWEXTRA: i32 = 30;

const RT_DIALOG: usize = 5;

#[allow(dead_code)]
const DS_FIXEDSYS: u32 = 0x0000_0008;
const DS_NOFAILCREATE: u32 = 0x0000_0010;
const DS_SETFONT: u32 = 0x0000_0040;
#[allow(dead_code)]
const DS_SHELLFONT: u32 = DS_SETFONT | DS_FIXEDSYS;

const BS_TYPEMASK: u32 = 0x0000_000F;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;

const BN_CLICKED: usize = 0;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;

const DM_GETDEFID: u32 = wm::USER;
const DM_SETDEFID: u32 = wm::USER + 1;
const DC_HASDEFID: usize = 0x534B;

const DLGC_WANTTAB: isize = 0x0002;
const DLGC_WANTALLKEYS: isize = 0x0004;
const DLGC_WANTMESSAGE: isize = 0x0004;
const DLGC_DEFPUSHBUTTON: isize = 0x0010;
const DLGC_UNDEFPUSHBUTTON: isize = 0x0020;

const VK_TAB: usize = 0x09;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;

const MAX_DIALOG_ITEMS: usize = 4096;
const MAX_TEMPLATE_STR_LEN: usize = 4096;

type PostHandler = fn(&message::Queue, MSG) -> BOOL;

#[derive(Debug)]
struct DialogState {
    wow: Option<wow::Mirror>,
    proc_ansi: bool,
    cleanup: Option<fn(usize)>,
    private_post: Option<(u32, PostHandler)>,
    unicode: Option<bool>,
    ended: bool,
    result: isize,
    def_id: u16,
    base_units: (i32, i32),
    font: usize,
}

fn dialogs() -> &'static Mutex<HashMap<usize, DialogState>> {
    static D: OnceLock<Mutex<HashMap<usize, DialogState>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The predefined dialog class has a per-window A/W procedure. Custom
/// classes keep the encoding chosen at class registration.
pub(super) fn unicode(hwnd: usize) -> Option<bool> {
    dialogs().lock().unwrap_or_else(|e| e.into_inner()).get(&hwnd).and_then(|d| d.unicode)
}

/// A modeless common dialog may be subclassed by its caller. Keep one
/// native teardown hook independent of the guest-mutable DWLP_DLGPROC.
pub(crate) fn set_dialog_cleanup(hwnd: usize, cleanup: fn(usize)) -> bool {
    let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dialog) = map.get_mut(&hwnd) else { return false };
    if dialog.cleanup.is_some() { return false; }
    dialog.cleanup = Some(cleanup);
    true
}

/// Native dialogs with a borrowed pointer in a private message must watch
/// the allocation at PostMessage time, including posts from guest code.
pub(crate) fn set_private_post(hwnd: usize, msg: u32, handler: PostHandler) -> bool {
    let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(d) = map.get_mut(&hwnd) else { return false };
    if msg < wm::USER || d.private_post.is_some() || d.ended { return false; }
    d.private_post = Some((msg, handler));
    true
}

pub(super) fn private_post(hwnd: usize, msg: u32) -> Option<PostHandler> {
    let map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
    let (id, handler) = map.get(&hwnd)?.private_post?;
    (id == msg).then_some(handler)
}

/// Clean up dialog metadata when an HWND is freed. Removing the record
/// first makes WM_NCDESTROY and the final window teardown idempotent.
pub(crate) fn forget_dialog(hwnd: usize) {
    aliases::forget(hwnd);
    directory::forget(hwnd);
    let dialog = dialogs().lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
    let Some(dialog) = dialog else { return };
    if let Some(cleanup) = dialog.cleanup {
        cleanup(hwnd);
    }
    if dialog.font != 0 {
        unsafe { gdi32::DeleteObject(dialog.font); }
    }
}

// ---------------------------------------------------------------------------
// DLGTEMPLATE / DLGTEMPLATEEX binary parser (unaligned-safe)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum TemplateClass {
    DefaultDialog,
    Atom(u16),
    Name(Vec<u16>),
}

#[derive(Debug)]
struct ParsedItem {
    help_id: u32,
    style: u32,
    ex_style: u32,
    x: i16,
    y: i16,
    cx: i16,
    cy: i16,
    id: u32,
    class: TemplateClass,
    title: Vec<u16>,
    extra_ptr: usize,
}

#[derive(Debug)]
struct ParsedTemplate {
    help_id: u32,
    menu: (Option<u16>, Vec<u16>),
    font: Option<[u8; 92]>,
    style: u32,
    ex_style: u32,
    x: i16,
    y: i16,
    cx: i16,
    cy: i16,
    class: TemplateClass,
    title: Vec<u16>,
    items: Vec<ParsedItem>,
}

pub(super) struct TemplateCursor {
    base: *const u8,
    off: usize,
    limit: usize,
    checked: usize,
}

impl TemplateCursor {
    pub(super) fn new(base: *const u8, limit: Option<usize>) -> Self {
        let mut limit = limit.unwrap_or(usize::MAX);
        if limit != 0 && unsafe { guest::valid(base as usize, 1, false) } {
            if let Some(size) = unsafe { crate::heap::size(base.cast_mut().cast()) } {
                limit = limit.min(size);
            }
        } else {
            limit = 0;
        }
        Self { base, off: 0, limit, checked: 0 }
    }

    fn check(&mut self, need: usize) -> Result<(), ()> {
        let end = self.off.checked_add(need).ok_or(())?;
        if end > self.limit {
            return Err(());
        }
        if end > self.checked {
            // Indirect templates have no caller-supplied length. Validate the
            // actual pages before reading, including odd WORD/DWORD crossings.
            let addr = (self.base as usize).checked_add(self.checked).ok_or(())?;
            let page = 4096 - (addr & 4095);
            let length = (end - self.checked).max(page).min(self.limit - self.checked);
            if addr.checked_add(length).is_none() || !unsafe { guest::valid(addr, length, false) } {
                return Err(());
            }
            self.checked += length;
        }
        Ok(())
    }

    pub(super) fn skip(&mut self, bytes: usize) -> Result<(), ()> {
        self.check(bytes)?;
        self.off += bytes;
        Ok(())
    }

    unsafe fn read_u8(&mut self) -> Result<u8, ()> {
        self.check(1)?;
        let v = self.base.add(self.off).read_unaligned();
        self.off += 1;
        Ok(v)
    }

    pub(super) unsafe fn read_u16(&mut self) -> Result<u16, ()> {
        self.check(2)?;
        let v = (self.base.add(self.off) as *const u16).read_unaligned();
        self.off += 2;
        Ok(v)
    }

    unsafe fn read_i16(&mut self) -> Result<i16, ()> {
        Ok(self.read_u16()? as i16)
    }

    pub(super) unsafe fn read_u32(&mut self) -> Result<u32, ()> {
        self.check(4)?;
        let v = (self.base.add(self.off) as *const u32).read_unaligned();
        self.off += 4;
        Ok(v)
    }

    pub(super) fn align_dword(&mut self) -> Result<(), ()> {
        let aligned = self.off.checked_add(3).ok_or(())? & !3;
        self.skip(aligned - self.off)
    }

    pub(super) unsafe fn read_wide_z(&mut self) -> Result<Vec<u16>, ()> {
        let mut out = Vec::new();
        for _ in 0..MAX_TEMPLATE_STR_LEN {
            let u = self.read_u16()?;
            if u == 0 {
                return Ok(out);
            }
            out.push(u);
        }
        Err(())
    }

    unsafe fn read_sz_or_ord(&mut self) -> Result<(Option<u16>, Vec<u16>), ()> {
        let first = self.read_u16()?;
        match first {
            0x0000 => Ok((None, Vec::new())),
            0xFFFF => {
                let ord = self.read_u16()?;
                Ok((Some(ord), Vec::new()))
            }
            c => {
                let mut out = vec![c];
                for _ in 1..MAX_TEMPLATE_STR_LEN {
                    let u = self.read_u16()?;
                    if u == 0 {
                        return Ok((None, out));
                    }
                    out.push(u);
                }
                Err(())
            }
        }
    }
}

fn predefined_control_class_name(ord: u16) -> Option<&'static str> {
    match ord {
        0x0080 => Some("Button"),
        0x0081 => Some("Edit"),
        0x0082 => Some("Static"),
        0x0083 => Some("ListBox"),
        0x0084 => Some("ScrollBar"),
        0x0085 => Some("ComboBox"),
        _ => None,
    }
}

unsafe fn parse_dialog_template(ptr: *const u8, limit: Option<usize>) -> Result<ParsedTemplate, ()> {
    if ptr.is_null() {
        return Err(());
    }
    let mut cur = TemplateCursor::new(ptr, limit);
    cur.check(4)?;
    let w0 = (ptr as *const u16).read_unaligned();
    let w1 = (ptr.add(2) as *const u16).read_unaligned();

    let is_ex = if w1 == 0xFFFF {
        if w0 != 1 {
            return Err(());
        }
        true
    } else {
        false
    };

    let (style, ex_style, cdit, x, y, cx, cy, help_id) = if is_ex {
        let _dlg_ver = cur.read_u16()?;
        let _sig = cur.read_u16()?;
        let help_id = cur.read_u32()?;
        let ex_style = cur.read_u32()?;
        let style = cur.read_u32()?;
        let cdit = cur.read_u16()?;
        let x = cur.read_i16()?;
        let y = cur.read_i16()?;
        let cx = cur.read_i16()?;
        let cy = cur.read_i16()?;
        (style, ex_style, cdit, x, y, cx, cy, help_id)
    } else {
        let style = cur.read_u32()?;
        let ex_style = cur.read_u32()?;
        let cdit = cur.read_u16()?;
        let x = cur.read_i16()?;
        let y = cur.read_i16()?;
        let cx = cur.read_i16()?;
        let cy = cur.read_i16()?;
        (style, ex_style, cdit, x, y, cx, cy, 0)
    };

    if cdit as usize > MAX_DIALOG_ITEMS {
        return Err(());
    }

    // Menu (sz_Or_Ord)
    let menu = cur.read_sz_or_ord()?;

    // Dialog class (sz_Or_Ord)
    let (cls_ord, cls_name) = cur.read_sz_or_ord()?;
    let class = match (cls_ord, cls_name.is_empty()) {
        (Some(ord), _) => TemplateClass::Atom(ord),
        (None, true) => TemplateClass::DefaultDialog,
        (None, false) => TemplateClass::Name(cls_name),
    };

    // Title
    let title = cur.read_wide_z()?;

    // Optional font info is present iff DS_SETFONT is set (DS_SHELLFONT = DS_SETFONT | DS_FIXEDSYS;
    // DS_FIXEDSYS alone selects the fixed system font with no font block in the template).
    let font = if style & DS_SETFONT == 0 {
        None
    } else {
        let point_size = cur.read_u16()?;
        let mut font = [0u8; 92]; // LOGFONTW
        if point_size == 0x7fff {
            // The message-font sentinel omits the rest of the font descriptor.
            let mut metrics = [0u8; 504];
            metrics[..4].copy_from_slice(&504u32.to_le_bytes());
            if super::misc::SystemParametersInfoW(0x29, 504, metrics.as_mut_ptr(), 0) != FALSE {
                font.copy_from_slice(&metrics[408..500]);
                Some(font)
            } else {
                None
            }
        } else {
            let pixels = MulDiv(point_size as i16 as i32, window::GetDpiForSystem() as i32, 72);
            font[..4].copy_from_slice(&pixels.wrapping_neg().to_le_bytes());
            font[23] = 1; // DEFAULT_CHARSET
            font[26] = 2; // PROOF_QUALITY
            if is_ex {
                font[16..20].copy_from_slice(&u32::from(cur.read_u16()?).to_le_bytes());
                font[20] = cur.read_u8()?;
                font[23] = cur.read_u8()?;
            }
            for (dst, unit) in font[28..90].chunks_exact_mut(2).zip(cur.read_wide_z()?) {
                dst.copy_from_slice(&unit.to_le_bytes());
            }
            Some(font)
        }
    };

    let mut items = Vec::with_capacity(cdit as usize);
    for _ in 0..cdit {
        cur.align_dword()?;
        let (istyle, iex_style, ix, iy, icx, icy, iid, item_help_id) = if is_ex {
            let help_id = cur.read_u32()?;
            let iex_style = cur.read_u32()?;
            let istyle = cur.read_u32()?;
            let ix = cur.read_i16()?;
            let iy = cur.read_i16()?;
            let icx = cur.read_i16()?;
            let icy = cur.read_i16()?;
            let iid = cur.read_u32()?;
            (istyle, iex_style, ix, iy, icx, icy, iid, help_id)
        } else {
            let istyle = cur.read_u32()?;
            let iex_style = cur.read_u32()?;
            let ix = cur.read_i16()?;
            let iy = cur.read_i16()?;
            let icx = cur.read_i16()?;
            let icy = cur.read_i16()?;
            let iid = cur.read_u16()? as u32;
            (istyle, iex_style, ix, iy, icx, icy, iid, 0)
        };

        let (icls_ord, icls_name) = cur.read_sz_or_ord()?;
        let item_class = match (icls_ord, icls_name.is_empty()) {
            (Some(ord), _) => TemplateClass::Atom(ord),
            (None, false) => TemplateClass::Name(icls_name),
            (None, true) => return Err(()),
        };

        let (ititle_ord, mut ititle) = cur.read_sz_or_ord()?;
        // A resource caption reaches a Unicode control as the two-word
        // ordinal marker followed by NUL (Wine dialog.c, DIALOG_CreateControls).
        if let Some(id) = ititle_ord.filter(|id| *id != 0) {
            ititle.extend([0xffff, id]);
        }

        let extra_count = cur.read_u16()? as usize;
        let payload_len = if extra_count == 0 {
            0
        } else if is_ex {
            // DLGITEMTEMPLATEEX.extraCount counts only the creation-data bytes following this WORD.
            extra_count
        } else {
            // Standard DLGITEMTEMPLATE nonzero creation-data size includes the 2-byte size WORD.
            if extra_count < 2 {
                return Err(());
            }
            extra_count - 2
        };
        let extra_ptr = if payload_len > 0 {
            cur.check(payload_len)?;
            let p = cur.base.add(cur.off) as usize;
            cur.off += payload_len;
            p
        } else {
            0
        };

        items.push(ParsedItem {
            help_id: item_help_id,
            style: istyle,
            ex_style: iex_style,
            x: ix,
            y: iy,
            cx: icx,
            cy: icy,
            id: iid,
            class: item_class,
            title: ititle,
            extra_ptr,
        });
    }

    Ok(ParsedTemplate {
        help_id,
        menu,
        font,
        style,
        ex_style,
        x,
        y,
        cx,
        cy,
        class,
        title,
        items,
    })
}

pub(super) unsafe fn dialog_font_units(font: usize) -> Option<(i32, i32)> {
    let dc = gdi32::CreateCompatibleDC(0);
    if dc == 0 { return None; }
    let old = if font != 0 { gdi32::SelectObject(dc, font) } else { 0 };
    let mut height = 0;
    let width = gdi32::GdiGetCharDimensions(dc, std::ptr::null_mut(), &mut height);
    if old != 0 { gdi32::SelectObject(dc, old); }
    gdi32::DeleteDC(dc);
    (width > 0 && height > 0).then_some((width, height))
}

pub unsafe extern "win64" fn GetDialogBaseUnits() -> u32 {
    static SYSTEM: OnceLock<(i32, i32)> = OnceLock::new();
    let (cx, cy) = *SYSTEM.get_or_init(|| dialog_font_units(0).unwrap_or((8, 16)));
    let dpi = window::GetDpiForSystem() as i32;
    u32::from(MulDiv(cx, dpi, 96) as u16) | (u32::from(MulDiv(cy, dpi, 96) as u16) << 16)
}

pub unsafe extern "win64" fn MapDialogRect(hwnd: HWND, rect: *mut RECT) -> BOOL {
    if rect.is_null() { return FALSE; }
    let Some((x, y)) = dialogs().lock().unwrap_or_else(|e| e.into_inner())
        .get(&(hwnd as usize)).map(|d| d.base_units) else { return FALSE };
    let r = rect.read_unaligned();
    rect.write_unaligned(RECT::new(
        MulDiv(r.left, x, 4), MulDiv(r.top, y, 8),
        MulDiv(r.right, x, 4), MulDiv(r.bottom, y, 8),
    ));
    TRUE
}

// ---------------------------------------------------------------------------
// Dialog creation, DefDlgProc, modal loop, and EndDialog
// ---------------------------------------------------------------------------

fn returns_direct_result(msg: u32) -> bool {
    matches!(
        msg,
        wm::INITDIALOG
            | wm::CTLCOLORMSGBOX..=wm::CTLCOLORSTATIC
            | wm::COMPAREITEM
            | wm::VKEYTOITEM
            | wm::CHARTOITEM
            | wm::QUERYDRAGICON
    )
}

/// Returns `(visible, enabled, tabstop)` for a child control's own live state.
/// Uses the control's own `WindowData.visible` (maintained by `ShowWindow` /
/// `SetWindowLong`), not ancestor-inclusive `IsWindowVisible`, because controls
/// are queried during `WM_INITDIALOG` before the dialog itself is shown.
fn control_focus_flags(hwnd: usize) -> Option<(bool, bool, bool)> {
    let w = window::get(hwnd)?;
    let d = w.data();
    Some((d.visible, d.enabled, (d.style & ws::TABSTOP) != 0))
}

#[inline]
fn is_control_visible_enabled(hwnd: usize) -> bool {
    control_focus_flags(hwnd).is_some_and(|(visible, enabled, _)| visible && enabled)
}

#[inline]
fn is_control_tab_stop(hwnd: usize) -> bool {
    control_focus_flags(hwnd).is_some_and(|(visible, enabled, tabstop)| visible && enabled && tabstop)
}

unsafe fn first_focusable_control(hdlg: usize) -> usize {
    let children = navigation_order(hdlg);
    for &c in &children {
        if is_control_tab_stop(c) {
            return c;
        }
    }
    children
        .into_iter()
        .find(|&c| is_control_visible_enabled(c))
        .unwrap_or(0)
}

/// Validate a four-argument DLGPROC before dispatch. Callers still need to
/// ensure execution on the dialog owner thread, away from AppKit callbacks.
pub(crate) fn valid_dialog_proc(proc: usize) -> bool {
    if let Some(target) = resolve_typed_wndproc(proc) {
        // A default dialog procedure stored as its own DLGPROC would
        // immediately recurse through this very slot.
        let ptr = target as *const ();
        return ptr != DefDlgProcW as *const () && ptr != DefDlgProcA as *const ();
    }
    crate::has_guest_dispatcher() && is_validated_guest_wndproc_target(proc)
}

pub(super) unsafe fn def_dlg_proc_impl(hdlg: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, ansi: bool) -> LRESULT {
    let h = hdlg as usize;
    if !window::exists(h) {
        return 0;
    }

    let dlgproc = aliases::raw_proc(h);
    // Clear DWLP_MSGRESULT before invoking the dialog procedure (Win32 contract).
    let _ = SetWindowLongPtrW(hdlg, DWLP_MSGRESULT, 0);

    if dlgproc != 0 {
        // DWLP_DLGPROC is guest-writable and can change after creation.
        // Use the same typed-host or validated guest bridge as WNDPROC.
        if !valid_dialog_proc(dlgproc) || !misc::can_invoke_guest_hooks_on_this_thread() {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        let handled = dispatch_wndproc(dlgproc, hdlg, msg, wparam, lparam);
        if handled != 0 {
            if returns_direct_result(msg) {
                return handled;
            }
            return GetWindowLongPtrW(hdlg, DWLP_MSGRESULT);
        }
    }

    match msg {
        wm::GETFONT => dialogs().lock().unwrap_or_else(|e| e.into_inner())
            .get(&h).map_or(0, |d| d.font as LRESULT),
        wm::CLOSE => {
            // Win32 DefDlgProc translates an unhandled WM_CLOSE into a posted
            // WM_COMMAND(IDCANCEL, BN_CLICKED, hwndCancel) so the dialog procedure
            // can dismiss or veto; suppress it if an IDCANCEL control exists and is disabled.
            let cancel = GetDlgItem(hdlg, IDCANCEL);
            let cancel_disabled = !cancel.is_null()
                && window::get(cancel as usize).is_some_and(|w| !w.data().enabled);
            if !cancel_disabled {
                let _ = message::PostMessageW(
                    hdlg,
                    wm::COMMAND,
                    ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as u16 as usize),
                    cancel as LPARAM,
                );
            }
            0
        }
        wm::NCDESTROY => {
            forget_dialog(h);
            DefWindowProcW(hdlg, msg, wparam, lparam)
        }
        DM_GETDEFID => navigation::default_id(h),
        DM_SETDEFID => {
            navigation::set_default_id(h, wparam as u16);
            1
        }
        wm::NEXTDLGCTL => {
            navigation::next_control(h, wparam, lparam);
            0
        }
        wm::SETFOCUS => {
            let ctrl = first_focusable_control(h);
            if ctrl != 0 && ctrl != h {
                input::set_focus(ctrl);
            }
            0
        }
        _ if ansi => encoding::default_ansi(hdlg, msg, wparam, lparam),
        _ => DefWindowProcW(hdlg, msg, wparam, lparam),
    }
}

pub unsafe extern "win64" fn DefDlgProcW(hdlg: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = super::misc::user_api_proc(true, hdlg, msg, wparam, lparam, TRUE) {
        return result;
    }
    def_dlg_proc_impl(hdlg, msg, wparam, lparam, false)
}

pub unsafe extern "win64" fn DefDlgProcA(hdlg: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A direct DefDlgProcA passes the caller's original pointer to the
    // DLGPROC. Conversion for a wide sender belongs at the dispatch boundary.
    if let Some(result) = super::misc::user_api_proc(true, hdlg, msg, wparam, lparam, FALSE) {
        return result;
    }
    def_dlg_proc_impl(hdlg, msg, wparam, lparam, true)
}

/// Create a modeless dialog from an already loaded RT_DIALOG resource.
/// The template parser is bounded by the resource size even when the next
/// resource is mapped into the same page.
pub(crate) unsafe fn create_modeless_dialog(
    hinstance: HINSTANCE,
    tmpl_ptr: *const u8,
    tmpl_limit: usize,
    hwnd_parent: HWND,
    dlg_proc: usize,
    init_param: LPARAM,
) -> HWND {
    create_dialog_indirect_internal(hinstance, tmpl_ptr, Some(tmpl_limit), hwnd_parent, dlg_proc, init_param, false, false)
}

unsafe fn create_dialog_indirect_internal(
    hinstance: HINSTANCE,
    tmpl_ptr: *const u8,
    tmpl_limit: Option<usize>,
    hwnd_parent: HWND,
    dlg_proc: usize,
    init_param: LPARAM,
    modal: bool,
    ansi: bool,
) -> HWND {
    let Ok(tmpl) = parse_dialog_template(tmpl_ptr, tmpl_limit) else {
        set_error(e::INVALID_DATA);
        return std::ptr::null_mut();
    };

    if dlg_proc != 0 && !valid_dialog_proc(dlg_proc) {
        set_error(e::INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let want_visible = (tmpl.style & ws::VISIBLE) != 0;
    let create_style = tmpl.style & !ws::VISIBLE;

    let font = tmpl.font.as_ref().map_or(0, |lf| gdi32::CreateFontIndirectW(lf.as_ptr()));
    let (x_unit, y_unit) = (font != 0).then(|| dialog_font_units(font)).flatten().unwrap_or_else(|| {
        let units = GetDialogBaseUnits();
        ((units & 0xffff) as i32, (units >> 16) as i32)
    });
    let dlu_x = |v: i16| MulDiv(i32::from(v), x_unit, 4);
    let dlu_y = |v: i16| MulDiv(i32::from(v), y_unit, 8);
    let menu = if create_style & ws::CHILD != 0 {
        0
    } else if let Some(id) = tmpl.menu.0 {
        super::misc::LoadMenuW(hinstance, id as usize as LPCWSTR)
    } else if !tmpl.menu.1.is_empty() {
        let name: Vec<u16> = tmpl.menu.1.iter().copied().chain([0]).collect();
        super::misc::LoadMenuW(hinstance, name.as_ptr())
    } else {
        0
    };
    let cw = dlu_x(tmpl.cx).max(0);
    let ch = dlu_y(tmpl.cy).max(0);
    let mut rc = RECT::new(dlu_x(tmpl.x), dlu_y(tmpl.y), dlu_x(tmpl.x) + cw, dlu_y(tmpl.y) + ch);
    window::AdjustWindowRectEx(&mut rc, create_style, (menu != 0) as BOOL, tmpl.ex_style);

    let default_cls_w = crate::strings::to_wide_z("#32770");
    let custom_cls_w: Vec<u16>;
    let cls_ptr: LPCWSTR = match &tmpl.class {
        TemplateClass::DefaultDialog => default_cls_w.as_ptr(),
        TemplateClass::Atom(ord) => {
            if *ord == 32770 {
                default_cls_w.as_ptr()
            } else {
                *ord as usize as LPCWSTR
            }
        }
        TemplateClass::Name(units) => {
            custom_cls_w = units.iter().copied().chain(std::iter::once(0)).collect();
            custom_cls_w.as_ptr()
        }
    };

    let title_w: Vec<u16> = tmpl.title.iter().copied().chain(std::iter::once(0)).collect();

    let hdlg = CreateWindowExW(
        tmpl.ex_style,
        cls_ptr,
        title_w.as_ptr(),
        create_style,
        rc.left,
        rc.top,
        rc.width(),
        rc.height(),
        hwnd_parent,
        menu,
        hinstance,
        std::ptr::null_mut(),
    );
    if hdlg.is_null() {
        if font != 0 { gdi32::DeleteObject(font); }
        if menu != 0 && super::misc::IsMenu(menu) != FALSE { super::misc::DestroyMenu(menu); }
        return std::ptr::null_mut();
    }
    if tmpl.help_id != 0 { window::SetWindowContextHelpId(hdlg, tmpl.help_id); }

    let h = hdlg as usize;
    let mut unicode = None;
    // Ensure at least DLGWINDOWEXTRA bytes even for custom dialog classes.
    if let Some(w) = window::get(h) {
        let mut d = w.data();
        if d.extra.len() < DLGWINDOWEXTRA as usize {
            d.extra.resize(DLGWINDOWEXTRA as usize, 0);
        }
        if w.class.atom == class::ATOM_DIALOG && d.wndproc == WNDPROC_HANDLE_DEF_DLG_W {
            unicode = Some(!ansi);
            if ansi { d.wndproc = WNDPROC_HANDLE_DEF_DLG_A; }
        }
    }

    dialogs().lock().unwrap_or_else(|e| e.into_inner()).insert(
        h,
        DialogState {
            wow: None,
            proc_ansi: ansi,
            cleanup: None,
            private_post: None,
            unicode,
            ended: false,
            result: 0,
            def_id: 0,
            base_units: (x_unit, y_unit),
            font,
        },
    );

    if dlg_proc != 0 {
        if ansi {
            window::SetWindowLongPtrA(hdlg, DWLP_DLGPROC, dlg_proc as isize);
        } else {
            SetWindowLongPtrW(hdlg, DWLP_DLGPROC, dlg_proc as isize);
        }
    }

    if font != 0 { send_message(h, wm::SETFONT, font, 0); }

    // Create child controls from template items.
    let mut def_id: u16 = 0;
    for item in &tmpl.items {
        let item_cls_w: Vec<u16>;
        let item_cls_ptr: LPCWSTR = match &item.class {
            TemplateClass::Atom(ord) => {
                if let Some(name) = predefined_control_class_name(*ord) {
                    if *ord == 0x0080 && (item.style & BS_TYPEMASK) == BS_DEFPUSHBUTTON && def_id == 0 {
                        def_id = item.id as u16;
                    }
                    item_cls_w = crate::strings::to_wide_z(name);
                    item_cls_w.as_ptr()
                } else {
                    *ord as usize as LPCWSTR
                }
            }
            TemplateClass::Name(units) => {
                let s = String::from_utf16_lossy(units);
                if s.eq_ignore_ascii_case("Button") && (item.style & BS_TYPEMASK) == BS_DEFPUSHBUTTON && def_id == 0 {
                    def_id = item.id as u16;
                }
                item_cls_w = units.iter().copied().chain(std::iter::once(0)).collect();
                item_cls_w.as_ptr()
            }
            TemplateClass::DefaultDialog => default_cls_w.as_ptr(),
        };

        let item_title_w: Vec<u16> = item.title.iter().copied().chain(std::iter::once(0)).collect();
        let child = CreateWindowExW(
            item.ex_style,
            item_cls_ptr,
            item_title_w.as_ptr(),
            item.style | ws::CHILD,
            dlu_x(item.x),
            dlu_y(item.y),
            dlu_x(item.cx),
            dlu_y(item.cy),
            hdlg,
            item.id as usize,
            hinstance,
            item.extra_ptr as LPVOID,
        );
        if !window::exists(h) {
            // A child creation callback can destroy its parent.
            return std::ptr::null_mut();
        }
        if child.is_null() {
            log::warn!("dialog {h:#x}: failed to create child control id={}", item.id);
            if tmpl.style & DS_NOFAILCREATE == 0 {
                // Wine dialog.c DIALOG_CreateControls32 rolls back before
                // WM_INITDIALOG. Normal destruction releases previous children,
                // the dialog font, and any attached menu or procedure aliases.
                DestroyWindow(hdlg);
                set_error(0);
                return std::ptr::null_mut();
            }
        } else {
            if item.help_id != 0 { window::SetWindowContextHelpId(child, item.help_id); }
            if font != 0 { send_message(child as usize, wm::SETFONT, font, 0); }
        }
    }

    if def_id != 0 {
        if let Some(st) = dialogs().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
            st.def_id = def_id;
            wow::update(st);
        }
    }

    let first_ctrl = first_focusable_control(h);
    let init_ret = send_message(h, wm::INITDIALOG, first_ctrl, init_param);

    if !window::exists(h) {
        return std::ptr::null_mut();
    }

    let ended = dialogs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .is_some_and(|s| s.ended);

    if !ended {
        if init_ret != 0 {
            // Re-validate after WM_INITDIALOG in case the handler hid, disabled,
            // destroyed, or revealed controls before returning TRUE.
            let target = if first_ctrl != 0 && is_control_tab_stop(first_ctrl) {
                first_ctrl
            } else {
                first_focusable_control(h)
            };
            if target != 0 && window::exists(target) {
                input::set_focus(target);
            }
        }
        if want_visible || modal {
            ShowWindow(hdlg, SW_SHOWNORMAL);
        }
    }

    hdlg
}

unsafe fn find_dialog_resource_w(hinstance: HINSTANCE, tmpl_name: LPCWSTR) -> Option<(*const u8, usize)> {
    if hinstance.is_null() && crate::try_loader().is_none() {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return None;
    }
    let hres = crate::kernel32::module::FindResourceW(hinstance, tmpl_name, RT_DIALOG as LPCWSTR);
    if hres.is_null() {
        return None;
    }
    let sz = crate::kernel32::module::SizeofResource(hinstance, hres) as usize;
    let hglob = crate::kernel32::module::LoadResource(hinstance, hres);
    if hglob.is_null() {
        return None;
    }
    let ptr = crate::kernel32::module::LockResource(hglob) as *const u8;
    if ptr.is_null() {
        set_error(e::INVALID_DATA);
        return None;
    }
    Some((ptr, sz))
}

unsafe fn find_dialog_resource_a(hinstance: HINSTANCE, tmpl_name: LPCSTR) -> Option<(*const u8, usize)> {
    if hinstance.is_null() && crate::try_loader().is_none() {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return None;
    }
    let hres = crate::kernel32::module::FindResourceA(hinstance, tmpl_name, RT_DIALOG as LPCSTR);
    if hres.is_null() {
        return None;
    }
    let sz = crate::kernel32::module::SizeofResource(hinstance, hres) as usize;
    let hglob = crate::kernel32::module::LoadResource(hinstance, hres);
    if hglob.is_null() {
        return None;
    }
    let ptr = crate::kernel32::module::LockResource(hglob) as *const u8;
    if ptr.is_null() {
        set_error(e::INVALID_DATA);
        return None;
    }
    Some((ptr, sz))
}

pub(super) unsafe fn run_modal_dialog(
    hinstance: HINSTANCE,
    tmpl_ptr: *const u8,
    tmpl_limit: Option<usize>,
    hwnd_parent: HWND,
    dlg_proc: usize,
    init_param: LPARAM,
    ansi: bool,
) -> isize {
    let owner_h = hwnd_parent as usize;
    let disabled_owner = if owner_h != 0 && window::exists(owner_h) {
        // EnableWindow returns nonzero if the window was ALREADY disabled.
        EnableWindow(hwnd_parent, FALSE) == FALSE
    } else {
        false
    };

    let hdlg = create_dialog_indirect_internal(
        hinstance,
        tmpl_ptr,
        tmpl_limit,
        hwnd_parent,
        dlg_proc,
        init_param,
        true,
        ansi,
    );
    if hdlg.is_null() {
        if disabled_owner && window::exists(owner_h) {
            EnableWindow(hwnd_parent, TRUE);
        }
        return -1;
    }

    modal_loop(hdlg, hwnd_parent, disabled_owner)
}

unsafe fn modal_loop(hdlg: HWND, hwnd_parent: HWND, disabled_owner: bool) -> isize {
    let owner_h = hwnd_parent as usize;
    let h = hdlg as usize;
    let mut msg = MSG::default();
    loop {
        let ended = dialogs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&h)
            .map(|s| s.ended)
            .unwrap_or(true);
        if ended || !window::exists(h) {
            break;
        }
        let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
        if r <= 0 {
            if r == 0 {
                // Re-post WM_QUIT so the outer application loop sees it.
                PostQuitMessage(msg.wparam as i32);
            }
            break;
        }
        let still_ended = dialogs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&h)
            .map(|s| s.ended)
            .unwrap_or(true);
        if still_ended || !window::exists(h) {
            break;
        }
        if IsDialogMessageW(hdlg, &mut msg) == FALSE {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let result = dialogs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .map(|s| s.result)
        .unwrap_or(0);

    // Re-enable owner before destroying the modal dialog (Win32 order).
    if disabled_owner && window::exists(owner_h) {
        EnableWindow(hwnd_parent, TRUE);
    }

    if window::exists(h) {
        DestroyWindow(hdlg);
    }
    forget_dialog(h);
    result
}

pub unsafe extern "win64" fn CreateDialogIndirectParamW(
    hinstance: HINSTANCE,
    lp_template: *const u8,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    lparam_init: LPARAM,
) -> HWND {
    create_dialog_indirect_internal(hinstance, lp_template, None, hwnd_parent, lp_dialog_func, lparam_init, false, false)
}

pub unsafe extern "win64" fn CreateDialogIndirectParamA(
    hinstance: HINSTANCE,
    lp_template: *const u8,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    lparam_init: LPARAM,
) -> HWND {
    create_dialog_indirect_internal(hinstance, lp_template, None, hwnd_parent, lp_dialog_func, lparam_init, false, true)
}

// Wine 12.0-rc2 dlls/user32/dialog.c (Alexandre Julliard, 1993, 1994,
// 1996, LGPL-2.1-or-later). A zero flag selects W, all other values select
// A. In both cases the in-memory dialog template uses UTF-16 strings.
pub unsafe extern "win64" fn CreateDialogIndirectParamAorW(
    instance: HINSTANCE,
    template: *const u8,
    owner: HWND,
    proc: usize,
    param: LPARAM,
    flags: u32,
) -> HWND {
    if flags == 0 {
        CreateDialogIndirectParamW(instance, template, owner, proc, param)
    } else {
        CreateDialogIndirectParamA(instance, template, owner, proc, param)
    }
}

pub unsafe extern "win64" fn CreateDialogParamW(
    hinstance: HINSTANCE,
    lp_template_name: LPCWSTR,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> HWND {
    let Some((ptr, sz)) = find_dialog_resource_w(hinstance, lp_template_name) else {
        return std::ptr::null_mut();
    };
    create_modeless_dialog(hinstance, ptr, sz, hwnd_parent, lp_dialog_func, dw_init_param)
}

pub unsafe extern "win64" fn CreateDialogParamA(
    hinstance: HINSTANCE,
    lp_template_name: LPCSTR,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> HWND {
    let Some((ptr, sz)) = find_dialog_resource_a(hinstance, lp_template_name) else {
        return std::ptr::null_mut();
    };
    create_dialog_indirect_internal(hinstance, ptr, Some(sz), hwnd_parent, lp_dialog_func, dw_init_param, false, true)
}

pub unsafe extern "win64" fn DialogBoxIndirectParamW(
    hinstance: HINSTANCE,
    h_dialog_template: *const u8,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> isize {
    run_modal_dialog(hinstance, h_dialog_template, None, hwnd_parent, lp_dialog_func, dw_init_param, false)
}

pub unsafe extern "win64" fn DialogBoxIndirectParamA(
    hinstance: HINSTANCE,
    h_dialog_template: *const u8,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> isize {
    run_modal_dialog(hinstance, h_dialog_template, None, hwnd_parent, lp_dialog_func, dw_init_param, true)
}

pub unsafe extern "win64" fn DialogBoxIndirectParamAorW(
    instance: HINSTANCE,
    template: *const u8,
    owner: HWND,
    proc: usize,
    param: LPARAM,
    flags: u32,
) -> isize {
    if flags == 0 {
        DialogBoxIndirectParamW(instance, template, owner, proc, param)
    } else {
        DialogBoxIndirectParamA(instance, template, owner, proc, param)
    }
}

pub unsafe extern "win64" fn DialogBoxParamW(
    hinstance: HINSTANCE,
    lp_template_name: LPCWSTR,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> isize {
    let Some((ptr, sz)) = find_dialog_resource_w(hinstance, lp_template_name) else {
        return -1;
    };
    run_modal_dialog(hinstance, ptr, Some(sz), hwnd_parent, lp_dialog_func, dw_init_param, false)
}

pub unsafe extern "win64" fn DialogBoxParamA(
    hinstance: HINSTANCE,
    lp_template_name: LPCSTR,
    hwnd_parent: HWND,
    lp_dialog_func: usize,
    dw_init_param: LPARAM,
) -> isize {
    let Some((ptr, sz)) = find_dialog_resource_a(hinstance, lp_template_name) else {
        return -1;
    };
    run_modal_dialog(hinstance, ptr, Some(sz), hwnd_parent, lp_dialog_func, dw_init_param, true)
}

pub unsafe extern "win64" fn EndDialog(hdlg: HWND, n_result: isize) -> BOOL {
    let h = hdlg as usize;
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let tid = w.tid;
    {
        let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = map.get_mut(&h) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        st.ended = true;
        st.result = n_result;
        wow::update(st);
    }
    if window::get(h).is_some_and(|w| w.data().visible) {
        ShowWindow(hdlg, SW_HIDE);
    }
    // Wake the modal loop if it is blocked in GetMessageW.
    if let Some(q) = message::queue_of(tid) {
        q.post(MSG { hwnd: h, message: wm::NULL, ..Default::default() });
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Dialog item helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetDlgItem(hdlg: HWND, id: i32) -> HWND {
    let h = hdlg as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    for c in window::children_of(h) {
        if let Some(w) = window::get(c) {
            if w.data().id as i32 == id {
                return c as HWND;
            }
        }
    }
    set_error(e::CONTROL_ID_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetDlgCtrlID(hwnd: HWND) -> i32 {
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let id = w.data().id as i32;
    id
}

pub unsafe extern "win64" fn SetDlgItemTextW(hdlg: HWND, id: i32, text: LPCWSTR) -> BOOL {
    let item = GetDlgItem(hdlg, id);
    if item.is_null() {
        return FALSE;
    }
    SetWindowTextW(item, text)
}

pub unsafe extern "win64" fn SetDlgItemTextA(hdlg: HWND, id: i32, text: LPCSTR) -> BOOL {
    let item = GetDlgItem(hdlg, id);
    if item.is_null() {
        return FALSE;
    }
    SetWindowTextA(item, text)
}

pub unsafe extern "win64" fn GetDlgItemTextW(hdlg: HWND, id: i32, buf: LPWSTR, cch_max: i32) -> u32 {
    if buf.is_null() || cch_max <= 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(buf as usize, cch_max as usize * 2, true) {
        set_error(e::NOACCESS);
        return 0;
    }
    buf.write_unaligned(0);
    SendDlgItemMessageW(hdlg, id, wm::GETTEXT, cch_max as WPARAM, buf as LPARAM) as u32
}

pub unsafe extern "win64" fn GetDlgItemTextA(hdlg: HWND, id: i32, buf: LPSTR, cch_max: i32) -> u32 {
    if buf.is_null() || cch_max <= 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(buf as usize, cch_max as usize, true) {
        set_error(e::NOACCESS);
        return 0;
    }
    buf.write_unaligned(0);
    SendDlgItemMessageA(hdlg, id, wm::GETTEXT, cch_max as WPARAM, buf as LPARAM) as u32
}

pub unsafe extern "win64" fn SetDlgItemInt(hdlg: HWND, id: i32, value: u32, signed: BOOL) -> BOOL {
    let s = if signed != 0 {
        format!("{}", value as i32)
    } else {
        format!("{value}")
    };
    let w = crate::strings::to_wide_z(&s);
    SetDlgItemTextW(hdlg, id, w.as_ptr())
}

// Wine dlls/user32/dialog.c uses strtol/strtoul on a 30-byte buffer.
// Parse the decimal prefix with the guest's 32-bit LONG limits, including
// unsigned negation and a successful zero distinct from conversion failure.
fn item_integer(bytes: &[u8], signed: bool) -> Option<u32> {
    let mut start = bytes.iter().position(|b| !b.is_ascii_whitespace())?;
    let negative = bytes[start] == b'-';
    if negative || bytes[start] == b'+' { start += 1; }
    let digits = bytes[start..].iter().take_while(|b| b.is_ascii_digit());
    let mut value = 0u32;
    let mut any = false;
    for &digit in digits {
        any = true;
        value = value.checked_mul(10)?.checked_add(u32::from(digit - b'0'))?;
    }
    if !any || (signed && value > i32::MAX as u32 + u32::from(negative)) {
        return None;
    }
    Some(if negative { value.wrapping_neg() } else { value })
}

pub unsafe extern "win64" fn GetDlgItemInt(
    hdlg: HWND,
    id: i32,
    translated: *mut BOOL,
    signed: BOOL,
) -> u32 {
    let writable = || guest::valid(translated as usize, std::mem::size_of::<BOOL>(), true);
    if !translated.is_null() {
        if !writable() {
            set_error(e::NOACCESS);
            return 0;
        }
        translated.write_unaligned(FALSE);
    }
    let mut buf = [0u8; 30];
    let count = GetDlgItemTextA(hdlg, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
    let Some(value) = item_integer(&buf[..count.min(buf.len() - 1)], signed != 0) else { return 0 };
    // WM_GETTEXT can reenter the caller and invalidate its output buffer.
    if !translated.is_null() {
        if !writable() {
            set_error(e::NOACCESS);
            return 0;
        }
        translated.write_unaligned(TRUE);
    }
    value
}

pub unsafe extern "win64" fn SendDlgItemMessageW(
    hdlg: HWND,
    id: i32,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let item = GetDlgItem(hdlg, id);
    if item.is_null() {
        return 0;
    }
    SendMessageW(item, msg, wparam, lparam)
}

pub unsafe extern "win64" fn SendDlgItemMessageA(
    hdlg: HWND,
    id: i32,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let item = GetDlgItem(hdlg, id);
    if item.is_null() {
        return 0;
    }
    SendMessageA(item, msg, wparam, lparam)
}

pub unsafe extern "win64" fn DlgDirListW(
    hdlg: HWND, spec: LPWSTR, list: i32, label: i32, flags: u32,
) -> BOOL {
    directory::list(hdlg, spec.cast(), list, label, flags, false, true)
}

pub unsafe extern "win64" fn DlgDirListA(
    hdlg: HWND, spec: LPSTR, list: i32, label: i32, flags: u32,
) -> BOOL {
    directory::list(hdlg, spec, list, label, flags, false, false)
}

pub unsafe extern "win64" fn DlgDirListComboBoxW(
    hdlg: HWND, spec: LPWSTR, combo: i32, label: i32, flags: u32,
) -> BOOL {
    directory::list(hdlg, spec.cast(), combo, label, flags, true, true)
}

pub unsafe extern "win64" fn DlgDirListComboBoxA(
    hdlg: HWND, spec: LPSTR, combo: i32, label: i32, flags: u32,
) -> BOOL {
    directory::list(hdlg, spec, combo, label, flags, true, false)
}

pub unsafe extern "win64" fn DlgDirSelectExW(hdlg: HWND, out: LPWSTR, cap: i32, list: i32) -> BOOL {
    directory::select(hdlg, out.cast(), cap, list, false, true)
}

pub unsafe extern "win64" fn DlgDirSelectExA(hdlg: HWND, out: LPSTR, cap: i32, list: i32) -> BOOL {
    directory::select(hdlg, out, cap, list, false, false)
}

pub unsafe extern "win64" fn DlgDirSelectComboBoxExW(
    hdlg: HWND, out: LPWSTR, cap: i32, combo: i32,
) -> BOOL {
    directory::select(hdlg, out.cast(), cap, combo, true, true)
}

pub unsafe extern "win64" fn DlgDirSelectComboBoxExA(
    hdlg: HWND, out: LPSTR, cap: i32, combo: i32,
) -> BOOL {
    directory::select(hdlg, out, cap, combo, true, false)
}

pub unsafe extern "win64" fn CheckDlgButton(hdlg: HWND, id_button: i32, u_check: u32) -> BOOL {
    let item = GetDlgItem(hdlg, id_button);
    if item.is_null() {
        return FALSE;
    }
    SendMessageW(item, wm::BM_SETCHECK, u_check as WPARAM, 0);
    TRUE
}

pub unsafe extern "win64" fn IsDlgButtonChecked(hdlg: HWND, id_button: i32) -> u32 {
    let item = GetDlgItem(hdlg, id_button);
    if item.is_null() {
        return 0;
    }
    SendMessageW(item, wm::BM_GETCHECK, 0, 0) as u32
}

pub unsafe extern "win64" fn CheckRadioButton(dialog: HWND, first: i32, last: i32, check: i32) -> BOOL {
    if !window::exists(dialog as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    for child in super::misc::descendant_windows(dialog as usize) {
        let Some(id) = window::get(child).map(|w| w.data().id as i32) else { continue };
        if (first..=last).contains(&id) {
            send_message(child, wm::BM_SETCHECK, (id == check) as usize, 0);
        }
    }
    TRUE
}

// Navigate the children of WS_EX_CONTROLPARENT containers in place, without
// calling guest window procedures or holding the HWND table between lookups.
fn navigation_order(dialog: usize) -> Vec<usize> {
    const WS_EX_CONTROLPARENT: u32 = 0x0001_0000;
    let mut order = Vec::new();
    let mut pending = window::children_of(dialog);
    pending.reverse();
    let mut seen = std::collections::HashSet::from([dialog]);
    while let Some(child) = pending.pop() {
        if !seen.insert(child) { continue; }
        let Some(w) = window::get(child) else { continue };
        let container = {
            let d = w.data();
            d.visible && d.enabled && d.exstyle & WS_EX_CONTROLPARENT != 0
        };
        if container {
            let nested = window::children_of(child);
            if !nested.is_empty() {
                pending.extend(nested.into_iter().rev());
                continue;
            }
        }
        order.push(child);
    }
    order
}

pub unsafe extern "win64" fn GetNextDlgGroupItem(dialog: HWND, control: HWND, previous: BOOL) -> HWND {
    let mut current = if dialog == control { 0 } else { control as usize };
    if current == 0 && previous != FALSE { return std::ptr::null_mut(); }
    let order = navigation_order(dialog as usize);
    if current == 0 {
        let Some(&first) = order.first() else { return std::ptr::null_mut() };
        if is_control_visible_enabled(first) { return first as HWND; }
        current = first;
    }
    let Some(pos) = order.iter().position(|&h| h == current) else { return std::ptr::null_mut() };
    let boundary = |i: usize| window::get(order[i]).is_some_and(|w| w.data().style & ws::GROUP != 0);
    let n = order.len();
    // Controls preceding the first group marker belong to the last group.
    let start = (0..n).map(|k| (pos + n - k) % n).find(|&i| boundary(i)).unwrap_or(0);
    let size = (1..n).find(|&k| boundary((start + k) % n)).unwrap_or(n);
    let offset = (pos + n - start) % n;
    for step in 1..size {
        let delta = if previous != FALSE { size - step } else { step };
        let next = order[(start + (offset + delta) % size) % n];
        if is_control_visible_enabled(next) { return next as HWND; }
    }
    current as HWND
}

pub unsafe extern "win64" fn GetNextDlgTabItem(hdlg: HWND, hctl: HWND, b_previous: BOOL) -> HWND {
    let h = hdlg as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    let children = navigation_order(h);
    let tab_stops: Vec<usize> = children
        .iter()
        .copied()
        .filter(|&c| is_control_tab_stop(c))
        .collect();
    if tab_stops.is_empty() {
        return std::ptr::null_mut();
    }
    let cur = hctl as usize;
    if cur == 0 {
        return if b_previous != 0 {
            *tab_stops.last().unwrap() as HWND
        } else {
            tab_stops[0] as HWND
        };
    }
    match tab_stops.iter().position(|&c| c == cur) {
        Some(idx) => {
            let next_idx = if b_previous != 0 {
                if idx == 0 { tab_stops.len() - 1 } else { idx - 1 }
            } else {
                (idx + 1) % tab_stops.len()
            };
            tab_stops[next_idx] as HWND
        }
        None => {
            if let Some(pos) = children.iter().position(|&c| c == cur) {
                if b_previous != 0 {
                    for &c in children[..pos].iter().rev() {
                        if is_control_tab_stop(c) {
                            return c as HWND;
                        }
                    }
                    return *tab_stops.last().unwrap() as HWND;
                } else {
                    for &c in &children[pos + 1..] {
                        if is_control_tab_stop(c) {
                            return c as HWND;
                        }
                    }
                    return tab_stops[0] as HWND;
                }
            }
            if b_previous != 0 {
                *tab_stops.last().unwrap() as HWND
            } else {
                tab_stops[0] as HWND
            }
        }
    }
}

unsafe fn is_dialog_message_impl(hdlg: HWND, lp_msg: *mut MSG, unicode: bool) -> BOOL {
    let h = hdlg as usize;
    if !window::exists(h) || lp_msg.is_null() {
        return FALSE;
    }
    if !guest::valid(lp_msg as usize, std::mem::size_of::<MSG>(), false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let msg = lp_msg.read_unaligned();
    if msg.hwnd != h && !window::is_child_of(msg.hwnd, h) {
        return FALSE;
    }

    if msg.message == wm::KEYDOWN && matches!(msg.wparam, VK_TAB | VK_RETURN | VK_ESCAPE | 0x25..=0x28) {
        // Query the target control via WM_GETDLGCODE outside any locks before
        // consuming dialog navigation, default, or cancel keys.
        let target = if msg.hwnd != 0 && msg.hwnd != h && window::exists(msg.hwnd) {
            msg.hwnd
        } else {
            let focus = input::GetFocus() as usize;
            if focus != 0 && (focus == h || window::is_child_of(focus, h)) {
                focus
            } else {
                msg.hwnd
            }
        };
        let dlg_code = if target != 0 {
            send_message(target, wm::GETDLGCODE, msg.wparam, lp_msg as LPARAM)
        } else {
            0
        };
        let wants_all = (dlg_code & (DLGC_WANTMESSAGE | DLGC_WANTALLKEYS)) != 0;

        if !wants_all {
            match msg.wparam {
                VK_TAB if (dlg_code & DLGC_WANTTAB) == 0 => {
                    let prev = input::shift_down() as BOOL;
                    let next = GetNextDlgTabItem(hdlg, input::GetFocus(), prev);
                    if !next.is_null() {
                        send_message(h, wm::NEXTDLGCTL, next as usize, 1);
                    }
                    return TRUE;
                }
                0x25..=0x28 if dlg_code & controls::DLGC_WANTARROWS == 0 => {
                    let previous = matches!(msg.wparam, 0x25 | 0x26) as BOOL;
                    let next = GetNextDlgGroupItem(hdlg, target as HWND, previous) as usize;
                    if next != 0 && send_message(next, wm::GETDLGCODE, msg.wparam, lp_msg as LPARAM)
                        == (controls::DLGC_BUTTON | controls::DLGC_RADIOBUTTON)
                    {
                        input::set_focus(next);
                        if window::get(next).is_some_and(|w| w.data().style & BS_TYPEMASK == controls::BS_AUTORADIOBUTTON)
                            && send_message(next, wm::BM_GETCHECK, 0, 0) != 1
                        {
                            send_message(next, wm::BM_CLICK, 1, 0);
                        }
                    } else if next != 0 {
                        send_message(h, wm::NEXTDLGCTL, next, 1);
                    }
                    return TRUE;
                }
                VK_RETURN => {
                    // Activate the focused dialog child when its WM_GETDLGCODE indicates a
                    // push button; otherwise fall back to DM_GETDEFID / IDOK. Keep disabled
                    // buttons from activating without mutating the stored default ID.
                    let focused_push = if target != 0
                        && target != h
                        && window::is_child_of(target, h)
                        && (dlg_code & (DLGC_DEFPUSHBUTTON | DLGC_UNDEFPUSHBUTTON)) != 0
                    {
                        window::get(target).map(|w| {
                            let d = w.data();
                            (d.id as i32, target as HWND, d.enabled && d.visible)
                        })
                    } else {
                        None
                    };
                    if let Some((cmd_id, ctrl, eligible)) = focused_push {
                        if eligible {
                            send_message(
                                h,
                                wm::COMMAND,
                                ((BN_CLICKED & 0xFFFF) << 16) | (cmd_id as u16 as usize),
                                ctrl as LPARAM,
                            );
                        }
                    } else {
                        let def = send_message(h, DM_GETDEFID, 0, 0) as usize;
                        let def_id = if (def >> 16) == DC_HASDEFID {
                            (def & 0xFFFF) as i32
                        } else {
                            IDOK
                        };
                        let ctrl = GetDlgItem(hdlg, def_id);
                        let disabled = !ctrl.is_null()
                            && window::get(ctrl as usize).is_some_and(|w| !w.data().enabled);
                        if !disabled {
                            send_message(
                                h,
                                wm::COMMAND,
                                ((BN_CLICKED & 0xFFFF) << 16) | (def_id as u16 as usize),
                                ctrl as LPARAM,
                            );
                        }
                    }
                    return TRUE;
                }
                VK_ESCAPE => {
                    let ctrl = GetDlgItem(hdlg, IDCANCEL);
                    let disabled = !ctrl.is_null()
                        && window::get(ctrl as usize).is_some_and(|w| !w.data().enabled);
                    if !disabled {
                        send_message(
                            h,
                            wm::COMMAND,
                            ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as u16 as usize),
                            ctrl as LPARAM,
                        );
                    }
                    return TRUE;
                }
                _ => {}
            }
        }
    }

    if matches!(msg.message, wm::CHAR | wm::SYSCHAR) && navigation::accelerator(h, &msg, lp_msg) {
        return TRUE;
    }
    // A control may have re-entered or freed the original MSG while
    // answering WM_GETDLGCODE. Dispatch from our validated snapshot.
    let lp_msg = &msg as *const MSG;
    TranslateMessage(lp_msg);
    if unicode {
        DispatchMessageW(lp_msg);
    } else {
        DispatchMessageA(lp_msg);
    }
    TRUE
}

pub unsafe extern "win64" fn IsDialogMessageW(hdlg: HWND, lp_msg: *mut MSG) -> BOOL {
    is_dialog_message_impl(hdlg, lp_msg, true)
}

pub unsafe extern "win64" fn IsDialogMessageA(hdlg: HWND, lp_msg: *mut MSG) -> BOOL {
    is_dialog_message_impl(hdlg, lp_msg, false)
}

pub unsafe extern "win64" fn IsDialogMessage(hdlg: HWND, lp_msg: *mut MSG) -> BOOL {
    IsDialogMessageA(hdlg, lp_msg)
}

#[cfg(test)]
mod tests {
    use super::super::controls::{
        BS_AUTORADIOBUTTON, BS_GROUPBOX, BS_PUSHBUTTON, DLGC_BUTTON, DLGC_RADIOBUTTON,
        DLGC_STATIC, DLGC_WANTARROWS, DLGC_WANTCHARS,
    };
    use super::*;
    use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    fn push_wide_z(buf: &mut Vec<u8>, s: &str) {
        for u in s.encode_utf16() {
            push_u16(buf, u);
        }
        push_u16(buf, 0);
    }
    fn align4(buf: &mut Vec<u8>) {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }

    /// Build a real binary `DLGTEMPLATE` with Static, Edit, and Button items.
    fn build_std_template() -> Vec<u8> {
        let mut b = Vec::new();
        // Header: style, exStyle, cdit=3, x=10, y=10, cx=200, cy=120
        push_u32(&mut b, ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_SETFONT);
        push_u32(&mut b, 0);
        push_u16(&mut b, 3);
        push_u16(&mut b, 10);
        push_u16(&mut b, 10);
        push_u16(&mut b, 200);
        push_u16(&mut b, 120);
        // menu = none, class = default, title = "Modeless Test"
        push_u16(&mut b, 0);
        push_u16(&mut b, 0);
        push_wide_z(&mut b, "Modeless Test");
        // DS_SETFONT: pointsize + typeface
        push_u16(&mut b, 9);
        push_wide_z(&mut b, "Segoe UI");

        // Item 1: Static label (id 100)
        align4(&mut b);
        push_u32(&mut b, ws::CHILD | ws::VISIBLE);
        push_u32(&mut b, 0);
        push_u16(&mut b, 8);
        push_u16(&mut b, 8);
        push_u16(&mut b, 80);
        push_u16(&mut b, 14);
        push_u16(&mut b, 100);
        push_u16(&mut b, 0xFFFF);
        push_u16(&mut b, 0x0082); // Static
        push_wide_z(&mut b, "Label:");
        push_u16(&mut b, 0); // extraCount

        // Item 2: Edit box (id 101, WS_TABSTOP)
        align4(&mut b);
        push_u32(&mut b, ws::CHILD | ws::VISIBLE | ws::TABSTOP);
        push_u32(&mut b, 0);
        push_u16(&mut b, 92);
        push_u16(&mut b, 8);
        push_u16(&mut b, 90);
        push_u16(&mut b, 14);
        push_u16(&mut b, 101);
        push_u16(&mut b, 0xFFFF);
        push_u16(&mut b, 0x0081); // Edit
        push_wide_z(&mut b, "initial");
        push_u16(&mut b, 0);

        // Item 3: Default OK Button (id IDOK=1, WS_TABSTOP | BS_DEFPUSHBUTTON)
        align4(&mut b);
        push_u32(&mut b, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON);
        push_u32(&mut b, 0);
        push_u16(&mut b, 60);
        push_u16(&mut b, 80);
        push_u16(&mut b, 50);
        push_u16(&mut b, 14);
        push_u16(&mut b, IDOK as u16);
        push_u16(&mut b, 0xFFFF);
        push_u16(&mut b, 0x0080); // Button
        push_wide_z(&mut b, "OK");
        push_u16(&mut b, 0);

        b
    }

    /// Build a real binary `DLGTEMPLATEEX` with Edit, CheckBox Button, and Cancel Button.
    fn build_ex_template() -> Vec<u8> {
        let mut b = Vec::new();
        push_u16(&mut b, 1); // dlgVer
        push_u16(&mut b, 0xFFFF); // signature
        push_u32(&mut b, 0); // helpID
        push_u32(&mut b, 0); // exStyle
        push_u32(&mut b, ws::POPUP | ws::CAPTION | DS_SHELLFONT); // style
        push_u16(&mut b, 3); // cDlgItems
        push_u16(&mut b, 20);
        push_u16(&mut b, 20);
        push_u16(&mut b, 220);
        push_u16(&mut b, 140);
        push_u16(&mut b, 0); // menu
        push_u16(&mut b, 0); // class
        push_wide_z(&mut b, "Modal Ex Dialog");
        // DS_SHELLFONT font block: pointsize, weight, italic, charset, typeface
        push_u16(&mut b, 8);
        push_u16(&mut b, 400);
        b.push(0); // italic
        b.push(1); // DEFAULT_CHARSET
        push_wide_z(&mut b, "MS Shell Dlg 2");

        // Item 1: Edit (id 201)
        align4(&mut b);
        push_u32(&mut b, 0); // helpID
        push_u32(&mut b, 0); // exStyle
        push_u32(&mut b, ws::CHILD | ws::VISIBLE | ws::TABSTOP);
        push_u16(&mut b, 10);
        push_u16(&mut b, 10);
        push_u16(&mut b, 100);
        push_u16(&mut b, 14);
        push_u32(&mut b, 201); // 32-bit id
        push_u16(&mut b, 0xFFFF);
        push_u16(&mut b, 0x0081); // Edit
        push_wide_z(&mut b, "42");
        push_u16(&mut b, 0);

        // Item 2: Button (id 202, named class "Button")
        align4(&mut b);
        push_u32(&mut b, 0);
        push_u32(&mut b, 0);
        push_u32(&mut b, ws::CHILD | ws::VISIBLE | ws::TABSTOP);
        push_u16(&mut b, 10);
        push_u16(&mut b, 30);
        push_u16(&mut b, 80);
        push_u16(&mut b, 14);
        push_u32(&mut b, 202);
        push_wide_z(&mut b, "Button");
        push_wide_z(&mut b, "Enable");
        push_u16(&mut b, 0);

        // Item 3: Default OK Button (id IDOK=1)
        align4(&mut b);
        push_u32(&mut b, 0);
        push_u32(&mut b, 0);
        push_u32(&mut b, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON);
        push_u16(&mut b, 10);
        push_u16(&mut b, 60);
        push_u16(&mut b, 50);
        push_u16(&mut b, 14);
        push_u32(&mut b, IDOK as u32);
        push_u16(&mut b, 0xFFFF);
        push_u16(&mut b, 0x0080); // Button
        push_wide_z(&mut b, "Confirm");
        push_u16(&mut b, 0);

        b
    }

    static INIT_PARAM_SEEN: AtomicIsize = AtomicIsize::new(0);
    static INIT_WPARAM_SEEN: AtomicUsize = AtomicUsize::new(0);
    static CUSTOM_MSG_SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn modeless_dlg_proc(
        hdlg: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> isize {
        match msg {
            wm::INITDIALOG => {
                INIT_PARAM_SEEN.store(lparam, Ordering::SeqCst);
                INIT_WPARAM_SEEN.store(wparam, Ordering::SeqCst);
                SetWindowLongPtrW(hdlg, DWLP_USER, 0x1337_CAFE);
                1 // TRUE: let dialog focus wparam
            }
            m if m == wm::USER + 5 => {
                CUSTOM_MSG_SEEN.store(wparam, Ordering::SeqCst);
                SetWindowLongPtrW(hdlg, DWLP_MSGRESULT, 0x55AA);
                1 // handled -> DefDlgProc returns DWLP_MSGRESULT
            }
            _ => 0,
        }
    }

    static OWNER_WAS_DISABLED_IN_MODAL: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static MODAL_OWNER_HWND: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn modal_dlg_proc(
        hdlg: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> isize {
        match msg {
            wm::INITDIALOG => {
                INIT_PARAM_SEEN.store(lparam, Ordering::SeqCst);
                let owner = MODAL_OWNER_HWND.load(Ordering::SeqCst) as HWND;
                if !owner.is_null() {
                    OWNER_WAS_DISABLED_IN_MODAL
                        .store(window::IsWindowEnabled(owner) == FALSE, Ordering::SeqCst);
                }
                // Post VK_RETURN to trigger IsDialogMessageW -> WM_COMMAND(IDOK).
                message::PostMessageW(hdlg, wm::KEYDOWN, VK_RETURN, 0);
                1
            }
            wm::COMMAND => {
                let id = (wparam & 0xFFFF) as i32;
                if id == IDOK {
                    EndDialog(hdlg, 777);
                    return 1;
                }
                0
            }
            _ => 0,
        }
    }

    #[test]
    fn dialog_proc_opposite_encoding_tokens_convert_restore_and_expire() {
        use message::{CallWindowProcA, CallWindowProcW};
        use window::{GetWindowLongPtrA, IsWindowUnicode, SetWindowLongPtrA};
        unsafe extern "win64" fn wide(_: HWND, msg: u32, _: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == wm::SETTEXT && lp != 0 {
                return (lp as *const u16).read_unaligned() as LRESULT;
            }
            0
        }
        unsafe extern "win64" fn narrow(_: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == wm::SETTEXT && lp != 0 {
                return (lp as *const u16).read_unaligned() as LRESULT;
            }
            if msg == wm::GETTEXT && wp >= 5 && lp != 0 {
                crate::strings::write_ansi_buf("💾", lp as LPSTR, wp);
                return 4;
            }
            0
        }
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let tmpl = build_std_template();
            let null = std::ptr::null_mut();
            let w = register_typed_host_wndproc(wide);
            let a = register_typed_host_wndproc(narrow);
            let h = CreateDialogIndirectParamW(null, tmpl.as_ptr(), null, w, 0);
            assert!(!h.is_null());
            assert_eq!(GetWindowLongPtrW(h, DWLP_DLGPROC), w as isize);
            let wa = GetWindowLongPtrA(h, DWLP_DLGPROC) as usize;
            assert!(is_proc_alias(wa));
            assert_eq!(GetWindowLongPtrA(h, DWLP_DLGPROC) as usize, wa);
            assert_eq!(CallWindowProcA(wa, h, wm::SETTEXT, 0, c"AB".as_ptr() as LPARAM), 0x41);
            assert_eq!(SetWindowLongPtrA(h, DWLP_DLGPROC, a as isize) as usize, wa);
            assert_eq!(IsWindowUnicode(h), TRUE);
            assert_eq!(GetWindowLongPtrA(h, DWLP_DLGPROC), a as isize);
            let aw = GetWindowLongPtrW(h, DWLP_DLGPROC) as usize;
            assert!(is_proc_alias(aw));
            assert_ne!(aw, wa);
            let input = crate::strings::to_wide_z("AB");
            assert_eq!(CallWindowProcW(aw, h, wm::SETTEXT, 0, input.as_ptr() as LPARAM), 0x4241);
            let mut out = [0xccu8; 8];
            let ptr = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(CallWindowProcW(aw, h, wm::GETTEXT, 3, ptr as LPARAM), 2);
            assert_eq!(crate::strings::from_wide(ptr), "💾");
            assert_eq!((out[0], out[7]), (0xcc, 0xcc));
            // A token is scoped to the originating HWND, and cannot be
            // installed as an ordinary WNDPROC or reused after teardown.
            let item = GetDlgItem(h, 101);
            assert_eq!(CallWindowProcW(aw, item, wm::SETTEXT, 0, input.as_ptr() as LPARAM), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(SetWindowLongPtrW(h, window::GWLP_WNDPROC, aw as isize), 0);
            assert_eq!(SetWindowLongPtrW(h, DWLP_DLGPROC, -2), 0);
            assert_eq!(GetWindowLongPtrA(h, DWLP_DLGPROC), a as isize);
            assert_eq!(SetWindowLongPtrA(h, DWLP_DLGPROC, wa as isize), a as isize);
            assert_eq!(GetWindowLongPtrW(h, DWLP_DLGPROC), w as isize);
            assert_eq!(DestroyWindow(h), TRUE);
            assert_eq!(CallWindowProcA(wa, h, wm::SETTEXT, 0, c"AB".as_ptr() as LPARAM), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(CallWindowProcA(usize::MAX - 1, h, wm::SETTEXT, 0, 1), 0);
        }).join().unwrap();
    }

    #[test]
    fn modeless_cleanup_runs_once_after_dlgproc_replacement() {
        static CLEANED: AtomicUsize = AtomicUsize::new(0);
        fn cleanup(hwnd: usize) {
            // The callback must be outside the dialog map lock.
            assert!(unicode(hwnd).is_none());
            assert_eq!(CLEANED.swap(hwnd, Ordering::SeqCst), 0);
        }
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            CLEANED.store(0, Ordering::SeqCst);
            let tmpl = build_std_template();
            let hdlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(), tmpl.as_ptr(), std::ptr::null_mut(),
                register_typed_host_wndproc(modeless_dlg_proc), 0x4242,
            );
            assert!(!hdlg.is_null());
            let hwnd = hdlg as usize;
            assert!(set_dialog_cleanup(hwnd, cleanup));
            assert!(!set_dialog_cleanup(hwnd, cleanup));
            SetWindowLongPtrW(hdlg, DWLP_DLGPROC, 0);
            assert_eq!(DestroyWindow(hdlg), TRUE);
            forget_dialog(hwnd);
            assert_eq!(CLEANED.load(Ordering::SeqCst), hwnd);
            assert!(!set_dialog_cleanup(hwnd, cleanup));
        }).join().unwrap();
    }

    #[test]
    fn dialog_item_decimal_prefix_limits_and_unaligned_status() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let tmpl = build_std_template();
            let h = CreateDialogIndirectParamW(
                std::ptr::null_mut(), tmpl.as_ptr(), std::ptr::null_mut(), 0, 0,
            );
            assert!(!h.is_null());
            let mut status = [0xa5u8; 6];
            let ok = status.as_mut_ptr().add(1).cast::<BOOL>();
            for (text, signed, expected, success) in [
                ("  -2147483648rest", TRUE, 0x8000_0000u32, TRUE),
                ("2147483648", TRUE, 0, FALSE),
                ("-2147483649", TRUE, 0, FALSE),
                ("+42 px", TRUE, 42, TRUE),
                ("+0", TRUE, 0, TRUE),
                ("-1", FALSE, u32::MAX, TRUE),
                ("4294967296", FALSE, 0, FALSE),
                ("--2", FALSE, 0, FALSE),
            ] {
                assert_ne!(SetDlgItemTextW(h, 101, crate::strings::to_wide_z(text).as_ptr()), FALSE);
                assert_eq!(GetDlgItemInt(h, 101, ok, signed), expected, "{text}");
                assert_eq!(ok.read_unaligned(), success, "{text}");
                assert_eq!((status[0], status[5]), (0xa5, 0xa5));
            }
            assert_eq!(GetDlgItemInt(h, 101, 1 as *mut BOOL, TRUE), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(GetDlgItemTextW(h, -1, 1 as LPWSTR, 3), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(GetDlgItemTextA(h, -1, 1 as LPSTR, 3), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(DestroyWindow(h), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn modeless_std_template_controls_items_and_dwlp_msgresult() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            INIT_PARAM_SEEN.store(0, Ordering::SeqCst);
            INIT_WPARAM_SEEN.store(0, Ordering::SeqCst);
            CUSTOM_MSG_SEEN.store(0, Ordering::SeqCst);

            let tmpl = build_std_template();
            let hdlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl.as_ptr(),
                std::ptr::null_mut(),
                register_typed_host_wndproc(modeless_dlg_proc),
                0x4242,
            );
            assert!(!hdlg.is_null());
            assert_eq!(INIT_PARAM_SEEN.load(Ordering::SeqCst), 0x4242);
            assert_eq!(GetWindowLongPtrW(hdlg, DWLP_USER), 0x1337_CAFE);

            // Dialog title parsed from template.
            let mut title_buf = [0u16; 32];
            let tlen = window::GetWindowTextW(hdlg, title_buf.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&title_buf[..tlen as usize]), "Modeless Test");

            // Child controls exist with expected IDs and initial text.
            let h_static = GetDlgItem(hdlg, 100);
            let h_edit = GetDlgItem(hdlg, 101);
            let h_ok = GetDlgItem(hdlg, IDOK);
            assert!(!h_static.is_null());
            assert!(!h_edit.is_null());
            assert!(!h_ok.is_null());
            assert_eq!(GetDlgCtrlID(h_edit), 101);
            assert_eq!(INIT_WPARAM_SEEN.load(Ordering::SeqCst), h_edit as usize);
            assert_eq!(input::GetFocus(), h_edit);

            // GetDlgItemTextW / SetDlgItemTextW / SetDlgItemTextA / GetDlgItemTextA.
            let mut wbuf = [0u16; 32];
            let n = GetDlgItemTextW(hdlg, 101, wbuf.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&wbuf[..n as usize]), "initial");

            let updated = crate::strings::to_wide_z("updated text");
            assert_eq!(SetDlgItemTextW(hdlg, 101, updated.as_ptr()), TRUE);
            let n2 = GetDlgItemTextW(hdlg, 101, wbuf.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&wbuf[..n2 as usize]), "updated text");

            let ansi_text = b"ansi value\0";
            assert_eq!(SetDlgItemTextA(hdlg, 101, ansi_text.as_ptr()), TRUE);
            let mut abuf = [0u8; 32];
            let na = GetDlgItemTextA(hdlg, 101, abuf.as_mut_ptr(), 32);
            assert_eq!(&abuf[..na as usize], b"ansi value");

            // SetDlgItemInt / GetDlgItemInt (signed & unsigned).
            assert_eq!(SetDlgItemInt(hdlg, 101, (-123i32) as u32, TRUE), TRUE);
            let mut ok = FALSE;
            assert_eq!(GetDlgItemInt(hdlg, 101, &mut ok, TRUE) as i32, -123);
            assert_eq!(ok, TRUE);

            assert_eq!(SetDlgItemInt(hdlg, 101, 4000000000u32, FALSE), TRUE);
            assert_eq!(GetDlgItemInt(hdlg, 101, &mut ok, FALSE), 4000000000u32);
            assert_eq!(ok, TRUE);

            // CheckDlgButton / IsDlgButtonChecked / SendDlgItemMessageW.
            assert_eq!(IsDlgButtonChecked(hdlg, IDOK), 0);
            assert_eq!(CheckDlgButton(hdlg, IDOK, 1), TRUE);
            assert_eq!(IsDlgButtonChecked(hdlg, IDOK), 1);
            assert_eq!(SendDlgItemMessageW(hdlg, IDOK, wm::BM_GETCHECK, 0, 0), 1);

            // GetNextDlgTabItem cycles Edit <-> OK button (Static has no WS_TABSTOP).
            assert_eq!(GetNextDlgTabItem(hdlg, h_edit, FALSE), h_ok);
            assert_eq!(GetNextDlgTabItem(hdlg, h_ok, FALSE), h_edit);
            assert_eq!(GetNextDlgTabItem(hdlg, h_edit, TRUE), h_ok);

            // DWLP_MSGRESULT returned when DLGPROC returns nonzero.
            let res = SendMessageW(hdlg, wm::USER + 5, 0x99, 0);
            assert_eq!(CUSTOM_MSG_SEEN.load(Ordering::SeqCst), 0x99);
            assert_eq!(res, 0x55AA);

            assert_eq!(DestroyWindow(hdlg), TRUE);
            assert_eq!(window::IsWindow(hdlg), FALSE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn modal_ex_template_disables_owner_and_returns_end_dialog_result() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            INIT_PARAM_SEEN.store(0, Ordering::SeqCst);
            OWNER_WAS_DISABLED_IN_MODAL.store(false, Ordering::SeqCst);

            // Create a headless owner window.
            let owner_cls = crate::strings::to_wide_z("Aw2ModalOwnerCls");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: owner_cls.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let owner = CreateWindowExW(
                0,
                owner_cls.as_ptr(),
                std::ptr::null(),
                ws::POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!owner.is_null());
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            MODAL_OWNER_HWND.store(owner as usize, Ordering::SeqCst);

            let tmpl = build_ex_template();
            let res = DialogBoxIndirectParamW(
                std::ptr::null_mut(),
                tmpl.as_ptr(),
                owner,
                register_typed_host_wndproc(modal_dlg_proc),
                0x9876,
            );
            assert_eq!(res, 777);
            assert_eq!(INIT_PARAM_SEEN.load(Ordering::SeqCst), 0x9876);
            assert!(OWNER_WAS_DISABLED_IN_MODAL.load(Ordering::SeqCst));
            // Owner must be re-enabled after modal dialog exits.
            assert_eq!(window::IsWindowEnabled(owner), TRUE);

            MODAL_OWNER_HWND.store(0, Ordering::SeqCst);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dialog_encoding_is_per_window_and_direct_procedures_preserve_arguments() {
        static TEXT_POINTER: AtomicUsize = AtomicUsize::new(0);
        static FIRST_WORD: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn observe(_: HWND, msg: u32, _: WPARAM, lp: LPARAM) -> isize {
            if msg == wm::SETTEXT && lp != 0 {
                TEXT_POINTER.store(lp as usize, Ordering::SeqCst);
                FIRST_WORD.store((lp as *const u16).read_unaligned() as usize, Ordering::SeqCst);
            }
            0
        }
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let data = build_std_template();
            let null = std::ptr::null_mut();
            let proc = register_typed_host_wndproc(observe);
            let a = CreateDialogIndirectParamAorW(null, data.as_ptr(), null, proc, 0, 2);
            let w = CreateDialogIndirectParamAorW(null, data.as_ptr(), null, proc, 0, 0);
            assert!(!a.is_null() && !w.is_null());
            assert_eq!(window::IsWindowUnicode(a), FALSE);
            assert_eq!(window::IsWindowUnicode(w), TRUE);
            assert_eq!(GetWindowLongPtrW(a, window::GWLP_WNDPROC) as usize, WNDPROC_HANDLE_DEF_DLG_A);
            assert_eq!(GetWindowLongPtrW(w, window::GWLP_WNDPROC) as usize, WNDPROC_HANDLE_DEF_DLG_W);
            let text = crate::strings::to_wide_z("ABé");
            let ansi = "ABé\0".as_ptr() as LPARAM;
            let wide = text.as_ptr() as LPARAM;
            for (dlg, first) in [(a, 0x4241), (w, 0x0041)] {
                assert_eq!(SendMessageW(dlg, wm::SETTEXT, 0, wide), 1);
                assert_eq!(FIRST_WORD.load(Ordering::SeqCst), first);
                assert_eq!(SendMessageA(dlg, wm::SETTEXT, 0, ansi), 1);
                assert_eq!(FIRST_WORD.load(Ordering::SeqCst), first);
                assert_eq!(DefDlgProcW(dlg, wm::SETTEXT, 0, wide), 1);
                assert_eq!(TEXT_POINTER.load(Ordering::SeqCst), wide as usize);
                assert_eq!(DefDlgProcA(dlg, wm::SETTEXT, 0, ansi), 1);
                assert_eq!(TEXT_POINTER.load(Ordering::SeqCst), ansi as usize);
                let mut out = [0xccu8; 17];
                let p = out.as_mut_ptr().add(1);
                assert_eq!(SendMessageW(dlg, wm::GETTEXT, 7, p as LPARAM), 3);
                assert_eq!(&out[..10], b"\xccA\0B\0\xe9\0\0\0\xcc");
                out.fill(0xcc);
                assert_eq!(DefDlgProcA(dlg, wm::GETTEXT, 7, p as LPARAM), 4);
                assert_eq!(&out[1..6], "ABé\0".as_bytes());
                assert_eq!(out[6], 0xcc);
                assert_eq!(DestroyWindow(dlg), TRUE);
            }
        }).join().unwrap();
    }

    #[test]
    fn indirect_a_or_w_preserves_pointer_sized_init_and_modal_results() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            unsafe extern "win64" fn end_on_init(h: HWND, msg: u32, _: WPARAM, p: LPARAM) -> isize {
                if msg == wm::INITDIALOG {
                    EndDialog(h, p);
                    return 1;
                }
                0
            }

            let mut data = vec![0xff];
            data.extend(build_std_template());
            let template = data.as_ptr().add(1);
            let null = std::ptr::null_mut();
            let init: LPARAM = 0x1122_3344_8765_4321;
            for flags in [0, 2] {
                let h = CreateDialogIndirectParamAorW(
                    null, template, null, register_typed_host_wndproc(modeless_dlg_proc), init, flags,
                );
                assert!(!h.is_null());
                assert!(!GetDlgItem(h, 101).is_null());
                assert_eq!(INIT_PARAM_SEEN.load(Ordering::SeqCst), init);
                assert_eq!(DestroyWindow(h), TRUE);

                assert_eq!(DialogBoxIndirectParamAorW(
                    null, template, null, register_typed_host_wndproc(end_on_init), init, flags,
                ), init);
                assert!(CreateDialogIndirectParamAorW(
                    null, std::ptr::null(), null, 0, 0, flags,
                ).is_null());
                assert_eq!(DialogBoxIndirectParamAorW(
                    null, std::ptr::null(), null, 0, 0, flags,
                ), -1);
                assert_eq!(crate::teb::last_error(), e::INVALID_DATA);
            }
            for (name, function) in [
                ("CreateDialogIndirectParamAorW", CreateDialogIndirectParamAorW as *const ()),
                ("DialogBoxIndirectParamAorW", DialogBoxIndirectParamAorW as *const ()),
            ] {
                assert!(super::super::EXPORTS.iter().any(|e| e.name == name && e.ptr.0 == function));
            }
        }).join().unwrap();
    }

    #[test]
    fn malformed_templates_and_missing_resources_return_honest_errors() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            // Null template -> NULL / -1 with ERROR_INVALID_DATA.
            let h_null = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
                0,
            );
            assert!(h_null.is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_DATA);

            for ptr in [1usize, usize::MAX - 1] {
                assert!(CreateDialogIndirectParamAorW(
                    std::ptr::null_mut(), ptr as *const u8, std::ptr::null_mut(), 0, 0, 0,
                ).is_null());
                assert_eq!(crate::teb::last_error(), e::INVALID_DATA);
            }
            let short = crate::heap::alloc(7, true).cast::<u8>();
            assert!(!short.is_null());
            assert!(CreateDialogIndirectParamW(
                std::ptr::null_mut(), short, std::ptr::null_mut(), 0, 0,
            ).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_DATA);
            assert!(crate::heap::free(short.cast()));

            let template = build_std_template();
            let raw = modeless_dlg_proc as *const () as usize;
            assert!(CreateDialogIndirectParamAorW(
                std::ptr::null_mut(), template.as_ptr(), std::ptr::null_mut(), raw, 0, 1,
            ).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let h = CreateDialogIndirectParamW(
                std::ptr::null_mut(), template.as_ptr(), std::ptr::null_mut(), 0, 0,
            );
            assert!(!h.is_null());
            SetWindowLongPtrW(h, DWLP_DLGPROC, raw as isize);
            assert_eq!(DefDlgProcW(h, wm::USER, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            SetWindowLongPtrW(h, DWLP_DLGPROC, 0);
            assert_eq!(DestroyWindow(h), TRUE);

            // Corrupt DLGTEMPLATEEX (signature=0xFFFF with bad dlgVer=2).
            let bad_ex = [2u8, 0, 0xFF, 0xFF, 0, 0, 0, 0];
            let r_bad = DialogBoxIndirectParamW(
                std::ptr::null_mut(),
                bad_ex.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
            );
            assert_eq!(r_bad, -1);
            assert_eq!(crate::teb::last_error(), e::INVALID_DATA);

            // Missing resource -> NULL / -1 with a Win32 resource-not-found error.
            let r_res = DialogBoxParamW(
                std::ptr::null_mut(),
                101usize as LPCWSTR,
                std::ptr::null_mut(),
                0,
                0,
            );
            assert_eq!(r_res, -1);
            let res_err = crate::teb::last_error();
            assert!(
                res_err == e::RESOURCE_TYPE_NOT_FOUND
                    || res_err == crate::types::err::ERROR_RESOURCE_DATA_NOT_FOUND,
                "unexpected missing-resource error: {res_err}"
            );

            // EndDialog on invalid HWND -> FALSE + ERROR_INVALID_WINDOW_HANDLE.
            assert_eq!(EndDialog(0xDEAD_BEEFusize as HWND, 1), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        })
        .join()
        .unwrap();
    }

    static DLGCODE_REPLY: AtomicIsize = AtomicIsize::new(0);
    static DLGCODE_LAST_WPARAM: AtomicUsize = AtomicUsize::new(0);
    static DLGCODE_LAST_LPARAM: AtomicIsize = AtomicIsize::new(0);
    static CTRL_LAST_KEYDOWN: AtomicUsize = AtomicUsize::new(0);
    static CTRL_KEYDOWN_COUNT: AtomicUsize = AtomicUsize::new(0);
    static DLG_LAST_CMD_ID: AtomicUsize = AtomicUsize::new(0);
    static DLG_CMD_COUNT: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn dlgcode_test_ctrl_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::GETDLGCODE => {
                DLGCODE_LAST_WPARAM.store(wparam, Ordering::SeqCst);
                DLGCODE_LAST_LPARAM.store(lparam, Ordering::SeqCst);
                DLGCODE_REPLY.load(Ordering::SeqCst)
            }
            wm::KEYDOWN => {
                CTRL_LAST_KEYDOWN.store(wparam, Ordering::SeqCst);
                CTRL_KEYDOWN_COUNT.fetch_add(1, Ordering::SeqCst);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe extern "win64" fn dlgcode_test_dlg_proc(
        _hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> isize {
        match msg {
            wm::INITDIALOG => 1,
            wm::COMMAND => {
                DLG_LAST_CMD_ID.store(wparam & 0xFFFF, Ordering::SeqCst);
                DLG_CMD_COUNT.fetch_add(1, Ordering::SeqCst);
                1
            }
            _ => 0,
        }
    }

    #[test]
    fn is_dialog_message_honors_wm_getdlgcode_and_preserves_default_navigation() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let ctrl_proc_handle = super::super::register_typed_host_wndproc(dlgcode_test_ctrl_proc);
            let dlg_proc_va = register_typed_host_wndproc(dlgcode_test_dlg_proc);

            let tmpl = build_std_template();
            let hdlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg.is_null());
            let h_edit = GetDlgItem(hdlg, 101);
            let h_ok = GetDlgItem(hdlg, IDOK);
            assert!(!h_edit.is_null());
            assert!(!h_ok.is_null());

            // Subclass the Edit control with our headless WM_GETDLGCODE test wndproc (GWLP_WNDPROC = -4).
            let orig_edit_proc = SetWindowLongPtrW(h_edit, -4, ctrl_proc_handle as isize) as usize;
            assert_eq!(orig_edit_proc, super::super::WNDPROC_HANDLE_EDIT);

            let make_key_msg = |hwnd: HWND, vk: usize| MSG {
                hwnd: hwnd as usize,
                message: wm::KEYDOWN,
                wparam: vk,
                lparam: 0,
                time: 0,
                pt: POINT { x: 0, y: 0 },
                l_private: 0,
            };

            let reset_counters = || {
                DLGCODE_LAST_WPARAM.store(0, Ordering::SeqCst);
                DLGCODE_LAST_LPARAM.store(0, Ordering::SeqCst);
                CTRL_LAST_KEYDOWN.store(0, Ordering::SeqCst);
                CTRL_KEYDOWN_COUNT.store(0, Ordering::SeqCst);
                DLG_LAST_CMD_ID.store(0, Ordering::SeqCst);
                DLG_CMD_COUNT.store(0, Ordering::SeqCst);
            };

            // 1. DLGC_WANTTAB: Tab goes directly to the control without moving focus,
            //    while Return and Escape still trigger dialog IDOK / IDCANCEL commands.
            input::SetFocus(h_edit);
            DLGCODE_REPLY.store(DLGC_WANTTAB, Ordering::SeqCst);
            reset_counters();

            let mut msg_tab = make_key_msg(h_edit, VK_TAB);
            let msg_tab_ptr = &mut msg_tab as *mut MSG;
            assert_eq!(IsDialogMessageW(hdlg, msg_tab_ptr), TRUE);
            assert_eq!(DLGCODE_LAST_WPARAM.load(Ordering::SeqCst), VK_TAB);
            assert_eq!(DLGCODE_LAST_LPARAM.load(Ordering::SeqCst), msg_tab_ptr as LPARAM);
            assert_eq!(input::GetFocus(), h_edit, "DLGC_WANTTAB must not move focus");
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(CTRL_LAST_KEYDOWN.load(Ordering::SeqCst), VK_TAB);
            assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 0);

            reset_counters();
            let mut msg_ret = make_key_msg(h_edit, VK_RETURN);
            let msg_ret_ptr = &mut msg_ret as *mut MSG;
            assert_eq!(IsDialogMessageW(hdlg, msg_ret_ptr), TRUE);
            assert_eq!(DLGCODE_LAST_WPARAM.load(Ordering::SeqCst), VK_RETURN);
            assert_eq!(DLGCODE_LAST_LPARAM.load(Ordering::SeqCst), msg_ret_ptr as LPARAM);
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DLG_LAST_CMD_ID.load(Ordering::SeqCst), IDOK as usize);

            reset_counters();
            let mut msg_esc = make_key_msg(h_edit, VK_ESCAPE);
            let msg_esc_ptr = &mut msg_esc as *mut MSG;
            assert_eq!(IsDialogMessageW(hdlg, msg_esc_ptr), TRUE);
            assert_eq!(DLGCODE_LAST_WPARAM.load(Ordering::SeqCst), VK_ESCAPE);
            assert_eq!(DLGCODE_LAST_LPARAM.load(Ordering::SeqCst), msg_esc_ptr as LPARAM);
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DLG_LAST_CMD_ID.load(Ordering::SeqCst), IDCANCEL as usize);

            // 2. DLGC_WANTMESSAGE / DLGC_WANTALLKEYS: Tab, Return, and Escape all go
            //    straight to the control without changing focus or firing WM_COMMAND.
            input::SetFocus(h_edit);
            DLGCODE_REPLY.store(DLGC_WANTMESSAGE, Ordering::SeqCst);
            for vk in [VK_TAB, VK_RETURN, VK_ESCAPE] {
                reset_counters();
                let mut msg = make_key_msg(h_edit, vk);
                let msg_ptr = &mut msg as *mut MSG;
                assert_eq!(IsDialogMessageW(hdlg, msg_ptr), TRUE);
                assert_eq!(DLGCODE_LAST_WPARAM.load(Ordering::SeqCst), vk);
                assert_eq!(DLGCODE_LAST_LPARAM.load(Ordering::SeqCst), msg_ptr as LPARAM);
                assert_eq!(input::GetFocus(), h_edit, "DLGC_WANTMESSAGE must preserve focus for vk={vk:#x}");
                assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 1);
                assert_eq!(CTRL_LAST_KEYDOWN.load(Ordering::SeqCst), vk);
                assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 0);
            }

            // 3. Ordinary control (DLGC_WANTARROWS | DLGC_WANTCHARS): default dialog
            //    navigation (Tab focus change, Return -> IDOK, Escape -> IDCANCEL) works.
            input::SetFocus(h_edit);
            DLGCODE_REPLY.store(DLGC_WANTARROWS | DLGC_WANTCHARS, Ordering::SeqCst);

            reset_counters();
            let mut msg_tab_def = make_key_msg(h_edit, VK_TAB);
            assert_eq!(IsDialogMessageW(hdlg, &mut msg_tab_def), TRUE);
            assert_eq!(input::GetFocus(), h_ok, "ordinary control Tab must advance focus to OK button");
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 0);

            input::SetFocus(h_edit);
            reset_counters();
            let mut msg_ret_def = make_key_msg(h_edit, VK_RETURN);
            assert_eq!(IsDialogMessageW(hdlg, &mut msg_ret_def), TRUE);
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DLG_LAST_CMD_ID.load(Ordering::SeqCst), IDOK as usize);

            reset_counters();
            let mut msg_esc_def = make_key_msg(h_edit, VK_ESCAPE);
            assert_eq!(IsDialogMessageW(hdlg, &mut msg_esc_def), TRUE);
            assert_eq!(CTRL_KEYDOWN_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(DLG_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DLG_LAST_CMD_ID.load(Ordering::SeqCst), IDCANCEL as usize);

            assert_eq!(DestroyWindow(hdlg), TRUE);
        })
        .join()
        .unwrap();
    }

    fn build_std_header(style: u32, cdit: u16, title: &str) -> Vec<u8> {
        let mut b = Vec::new();
        push_u32(&mut b, style);
        push_u32(&mut b, 0);
        push_u16(&mut b, cdit);
        push_u16(&mut b, 0);
        push_u16(&mut b, 0);
        push_u16(&mut b, 120);
        push_u16(&mut b, 80);
        push_u16(&mut b, 0); // menu
        push_u16(&mut b, 0); // class
        push_wide_z(&mut b, title);
        b
    }

    fn build_ex_header(style: u32, cdit: u16, title: &str) -> Vec<u8> {
        let mut b = Vec::new();
        push_u16(&mut b, 1); // dlgVer
        push_u16(&mut b, 0xFFFF); // signature
        push_u32(&mut b, 0); // helpID
        push_u32(&mut b, 0); // exStyle
        push_u32(&mut b, style);
        push_u16(&mut b, cdit);
        push_u16(&mut b, 0);
        push_u16(&mut b, 0);
        push_u16(&mut b, 120);
        push_u16(&mut b, 80);
        push_u16(&mut b, 0); // menu
        push_u16(&mut b, 0); // class
        push_wide_z(&mut b, title);
        b
    }

    fn push_std_item(buf: &mut Vec<u8>, id: u16, cls: Option<&str>, title: &str, raw_extra_word: u16, payload: &[u8]) {
        align4(buf);
        push_u32(buf, ws::CHILD | ws::VISIBLE);
        push_u32(buf, 0);
        push_u16(buf, 4);
        push_u16(buf, 4);
        push_u16(buf, 40);
        push_u16(buf, 12);
        push_u16(buf, id);
        match cls {
            Some(name) => push_wide_z(buf, name),
            None => {
                push_u16(buf, 0xFFFF);
                push_u16(buf, 0x0082); // Static
            }
        }
        push_wide_z(buf, title);
        push_u16(buf, raw_extra_word);
        buf.extend_from_slice(payload);
    }

    fn push_ex_item(buf: &mut Vec<u8>, id: u32, cls: Option<&str>, title: &str, extra_count: u16, payload: &[u8]) {
        align4(buf);
        push_u32(buf, 0); // helpID
        push_u32(buf, 0); // exStyle
        push_u32(buf, ws::CHILD | ws::VISIBLE);
        push_u16(buf, 4);
        push_u16(buf, 4);
        push_u16(buf, 40);
        push_u16(buf, 12);
        push_u32(buf, id);
        match cls {
            Some(name) => push_wide_z(buf, name),
            None => {
                push_u16(buf, 0xFFFF);
                push_u16(buf, 0x0082); // Static
            }
        }
        push_wide_z(buf, title);
        push_u16(buf, extra_count);
        buf.extend_from_slice(payload);
    }

    #[test]
    fn missing_child_rolls_back_unless_dialog_allows_partial_creation() {
        static INITIALIZED: AtomicUsize = AtomicUsize::new(0);
        static DESTROYED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn observe(hwnd: HWND, msg: u32, _: WPARAM, _: LPARAM) -> LRESULT {
            match msg {
                wm::INITDIALOG => INITIALIZED.store(hwnd as usize, Ordering::SeqCst),
                wm::DESTROY => DESTROYED.store(hwnd as usize, Ordering::SeqCst),
                _ => {}
            }
            0
        }
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let mut b = build_std_header(ws::POPUP, 3, "Creation");
            push_std_item(&mut b, 91, None, "First", 0, &[]);
            push_std_item(&mut b, 92, Some("UnregisteredDialogChildProbe"), "Absent", 0, &[]);
            push_std_item(&mut b, 93, None, "Last", 0, &[]);
            let proc = super::super::register_typed_host_wndproc(observe);
            let create = |bytes: &[u8]| create_modeless_dialog(
                std::ptr::null_mut(), bytes.as_ptr(), bytes.len(), std::ptr::null_mut(), proc, 0,
            );
            INITIALIZED.store(0, Ordering::SeqCst);
            DESTROYED.store(0, Ordering::SeqCst);
            assert!(create(&b).is_null());
            assert_eq!(INITIALIZED.load(Ordering::SeqCst), 0);
            let old = DESTROYED.load(Ordering::SeqCst);
            assert_ne!(old, 0);
            assert!(!window::exists(old));
            assert!(!dialogs().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&old));
            b[..4].copy_from_slice(&(ws::POPUP | DS_NOFAILCREATE).to_le_bytes());
            let dlg = create(&b);
            assert!(!dlg.is_null());
            assert_eq!(INITIALIZED.load(Ordering::SeqCst), dlg as usize);
            assert!(!GetDlgItem(dlg, 91).is_null());
            assert!(GetDlgItem(dlg, 92).is_null());
            assert!(!GetDlgItem(dlg, 93).is_null());
            assert_eq!(DestroyWindow(dlg), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn dialog_ordinal_icon_caption_loads_a_real_shared_static_resource() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let mut b = build_std_header(ws::POPUP, 1, "Icon");
            align4(&mut b);
            push_u32(&mut b, ws::CHILD | controls::SS_ICON);
            push_u32(&mut b, 0);
            for word in [4, 4, 16, 16, 77, 0xffff, 0x82, 0xffff, 32513, 0] {
                push_u16(&mut b, word);
            }
            let dlg = create_modeless_dialog(std::ptr::null_mut(), b.as_ptr(), b.len(), std::ptr::null_mut(), 0, 0);
            assert!(!dlg.is_null());
            let control = GetDlgItem(dlg, 77);
            assert!(!control.is_null());
            let icon = send_message(control as usize, wm::STM_GETICON, 0, 0) as usize;
            assert_ne!(icon, 0);
            let (width, height) = cursor::icon_dimensions(icon).unwrap();
            assert_eq!(window::client_size(control as usize), Some((width as i32, height as i32)));
            assert_eq!(send_message(control as usize, wm::STM_GETIMAGE, 2, 0) as usize, icon);
            assert_eq!(DestroyWindow(dlg), TRUE);
            assert_eq!(cursor::icon_dimensions(icon), Some((width, height)));
        }).join().unwrap();
    }

    #[test]
    fn dialog_template_ds_fixedsys_without_ds_setfont_has_no_font_block() {
        unsafe {
            // 1. Standard zero-control template with DS_FIXEDSYS alone (no DS_SETFONT).
            let std_zero = build_std_header(ws::POPUP | DS_FIXEDSYS, 0, "StdFixedZero");
            let parsed = parse_dialog_template(std_zero.as_ptr(), Some(std_zero.len()))
                .expect("zero-control DS_FIXEDSYS standard template must parse without font block");
            assert_eq!(String::from_utf16_lossy(&parsed.title), "StdFixedZero");
            assert!(parsed.items.is_empty());

            // 2. Standard 1-control template with DS_FIXEDSYS alone.
            let mut std_one = build_std_header(ws::POPUP | DS_FIXEDSYS, 1, "StdFixedOne");
            push_std_item(&mut std_one, 501, None, "ItemStd", 0, &[]);
            let parsed = parse_dialog_template(std_one.as_ptr(), Some(std_one.len()))
                .expect("1-control DS_FIXEDSYS standard template must parse control cleanly");
            assert_eq!(parsed.items.len(), 1);
            assert_eq!(parsed.items[0].id, 501);
            assert_eq!(String::from_utf16_lossy(&parsed.items[0].title), "ItemStd");

            // 3. Extended zero-control template with DS_FIXEDSYS alone.
            let ex_zero = build_ex_header(ws::POPUP | DS_FIXEDSYS, 0, "ExFixedZero");
            let parsed = parse_dialog_template(ex_zero.as_ptr(), Some(ex_zero.len()))
                .expect("zero-control DS_FIXEDSYS extended template must parse without font block");
            assert_eq!(String::from_utf16_lossy(&parsed.title), "ExFixedZero");
            assert!(parsed.items.is_empty());

            // 4. Extended 1-control template with DS_FIXEDSYS alone.
            let mut ex_one = build_ex_header(ws::POPUP | DS_FIXEDSYS, 1, "ExFixedOne");
            push_ex_item(&mut ex_one, 601, None, "ItemEx", 0, &[]);
            let parsed = parse_dialog_template(ex_one.as_ptr(), Some(ex_one.len()))
                .expect("1-control DS_FIXEDSYS extended template must parse control cleanly");
            assert_eq!(parsed.items.len(), 1);
            assert_eq!(parsed.items[0].id, 601);
            assert_eq!(String::from_utf16_lossy(&parsed.items[0].title), "ItemEx");

            // 5. Existing font-block cases: DS_SETFONT alone and DS_SHELLFONT (DS_SETFONT | DS_FIXEDSYS)
            //    both consume their respective font blocks in standard and extended templates.
            for style in [ws::POPUP | DS_SETFONT, ws::POPUP | DS_SHELLFONT] {
                let mut std_font = build_std_header(style, 1, "StdFont");
                push_u16(&mut std_font, 9);
                push_wide_z(&mut std_font, "Tahoma");
                push_std_item(&mut std_font, 502, None, "AfterStdFont", 0, &[]);
                let p_std = parse_dialog_template(std_font.as_ptr(), Some(std_font.len()))
                    .expect("standard template with DS_SETFONT/DS_SHELLFONT must parse font block");
                assert_eq!(p_std.items.len(), 1);
                assert_eq!(p_std.items[0].id, 502);
                assert_eq!(String::from_utf16_lossy(&p_std.items[0].title), "AfterStdFont");

                let mut ex_font = build_ex_header(style, 1, "ExFont");
                push_u16(&mut ex_font, 8);
                push_u16(&mut ex_font, 400);
                ex_font.push(0);
                ex_font.push(1);
                push_wide_z(&mut ex_font, "MS Shell Dlg 2");
                push_ex_item(&mut ex_font, 602, None, "AfterExFont", 0, &[]);
                let p_ex = parse_dialog_template(ex_font.as_ptr(), Some(ex_font.len()))
                    .expect("extended template with DS_SETFONT/DS_SHELLFONT must parse font block");
                assert_eq!(p_ex.items.len(), 1);
                assert_eq!(p_ex.items[0].id, 602);
                assert_eq!(String::from_utf16_lossy(&p_ex.items[0].title), "AfterExFont");
            }
        }
    }

    static CREATE_PARAM_PTR: AtomicUsize = AtomicUsize::new(0);
    static CREATE_PARAM_FIRST4: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn create_param_capture_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == wm::CREATE && lparam != 0 {
            let cs = (lparam as *const window::CREATESTRUCT).read_unaligned();
            CREATE_PARAM_PTR.store(cs.create_params, Ordering::SeqCst);
            if cs.create_params != 0 {
                let v = (cs.create_params as *const u32).read_unaligned();
                CREATE_PARAM_FIRST4.store(v as usize, Ordering::SeqCst);
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn dialog_template_creation_data_standard_vs_extended_and_wm_create_param() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let proc_handle = super::super::register_typed_host_wndproc(create_param_capture_proc);
            let cls_name = "Aw2DlgCreateParamCtrl";
            let cls_w = crate::strings::to_wide_z(cls_name);
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: proc_handle,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_w.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);

            // 1. Standard DLGITEMTEMPLATE: size WORD includes itself (size=6 => 2-byte size + 4 payload bytes).
            let std_payload: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
            let mut std_two = build_std_header(ws::POPUP, 2, "StdExtra");
            push_std_item(&mut std_two, 301, Some(cls_name), "First", 6, &std_payload);
            push_std_item(&mut std_two, 302, None, "AfterStd4", 0, &[]);
            let p_std = parse_dialog_template(std_two.as_ptr(), Some(std_two.len()))
                .expect("standard item with size=6 (4 payload bytes) + following control must parse");
            assert_eq!(p_std.items.len(), 2);
            assert_eq!(p_std.items[0].id, 301);
            assert_ne!(p_std.items[0].extra_ptr, 0);
            assert_eq!(
                std::slice::from_raw_parts(p_std.items[0].extra_ptr as *const u8, 4),
                &std_payload
            );
            assert_eq!(p_std.items[1].id, 302);
            assert_eq!(String::from_utf16_lossy(&p_std.items[1].title), "AfterStd4");

            // End-to-end headless creation verifies WM_CREATE lpCreateParams pointer and second control.
            CREATE_PARAM_PTR.store(0, Ordering::SeqCst);
            CREATE_PARAM_FIRST4.store(0, Ordering::SeqCst);
            let hdlg_std = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                std_two.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
            );
            assert!(!hdlg_std.is_null());
            assert_eq!(CREATE_PARAM_PTR.load(Ordering::SeqCst), p_std.items[0].extra_ptr);
            assert_eq!(
                CREATE_PARAM_FIRST4.load(Ordering::SeqCst),
                u32::from_le_bytes(std_payload) as usize
            );
            let mut txt = [0u16; 32];
            let n = GetDlgItemTextW(hdlg_std, 302, txt.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&txt[..n as usize]), "AfterStd4");
            assert_eq!(DestroyWindow(hdlg_std), TRUE);

            // 2. Standard DLGITEMTEMPLATE odd size=5 (3 payload bytes) + DWORD-aligned following control.
            let std_odd_payload: [u8; 3] = [0xAA, 0xBB, 0xCC];
            let mut std_odd = build_std_header(ws::POPUP, 2, "StdOdd");
            push_std_item(&mut std_odd, 303, None, "Odd", 5, &std_odd_payload);
            push_std_item(&mut std_odd, 304, None, "AfterStdOdd", 0, &[]);
            let p_odd = parse_dialog_template(std_odd.as_ptr(), Some(std_odd.len()))
                .expect("standard odd creation-data size=5 + DWORD-aligned successor must parse");
            assert_eq!(
                std::slice::from_raw_parts(p_odd.items[0].extra_ptr as *const u8, 3),
                &std_odd_payload
            );
            assert_eq!(p_odd.items[1].id, 304);
            assert_eq!(String::from_utf16_lossy(&p_odd.items[1].title), "AfterStdOdd");

            // 3. Standard DLGITEMTEMPLATE size=2 (size WORD only, 0 trailing payload bytes) + following control.
            let mut std_two_only = build_std_header(ws::POPUP, 2, "StdTwo");
            push_std_item(&mut std_two_only, 305, None, "TwoOnly", 2, &[]);
            push_std_item(&mut std_two_only, 306, None, "AfterStd2", 0, &[]);
            let p_two = parse_dialog_template(std_two_only.as_ptr(), Some(std_two_only.len()))
                .expect("standard creation-data size=2 must consume only the size WORD");
            assert_eq!(p_two.items[0].extra_ptr, 0);
            assert_eq!(p_two.items[1].id, 306);
            assert_eq!(String::from_utf16_lossy(&p_two.items[1].title), "AfterStd2");

            // 4. Malformed standard size=1 must be rejected.
            let mut std_bad_one = build_std_header(ws::POPUP, 1, "StdBad1");
            push_std_item(&mut std_bad_one, 307, None, "Bad1", 1, &[]);
            assert!(
                parse_dialog_template(std_bad_one.as_ptr(), Some(std_bad_one.len())).is_err(),
                "standard DLGITEMTEMPLATE creation-data size=1 is malformed and must fail"
            );

            // 5. Truncated standard payload (size=6 claims 4 payload bytes, only 3 present) must be rejected.
            let mut std_trunc = build_std_header(ws::POPUP, 1, "StdTrunc");
            push_std_item(&mut std_trunc, 308, None, "Trunc", 6, &[0x01, 0x02, 0x03]);
            assert!(
                parse_dialog_template(std_trunc.as_ptr(), Some(std_trunc.len())).is_err(),
                "truncated standard creation-data payload must fail"
            );

            // 6. Extended DLGITEMTEMPLATEEX: extraCount excludes the size WORD (extraCount=4 => 4 bytes follow).
            let ex_payload: [u8; 4] = [0x55, 0x66, 0x77, 0x88];
            let mut ex_two = build_ex_header(ws::POPUP, 2, "ExExtra");
            push_ex_item(&mut ex_two, 401, Some(cls_name), "FirstEx", 4, &ex_payload);
            push_ex_item(&mut ex_two, 402, None, "AfterEx4", 0, &[]);
            let p_ex = parse_dialog_template(ex_two.as_ptr(), Some(ex_two.len()))
                .expect("extended item with extraCount=4 + following control must parse");
            assert_eq!(p_ex.items.len(), 2);
            assert_eq!(p_ex.items[0].id, 401);
            assert_eq!(
                std::slice::from_raw_parts(p_ex.items[0].extra_ptr as *const u8, 4),
                &ex_payload
            );
            assert_eq!(p_ex.items[1].id, 402);
            assert_eq!(String::from_utf16_lossy(&p_ex.items[1].title), "AfterEx4");

            CREATE_PARAM_PTR.store(0, Ordering::SeqCst);
            CREATE_PARAM_FIRST4.store(0, Ordering::SeqCst);
            let hdlg_ex = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                ex_two.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
            );
            assert!(!hdlg_ex.is_null());
            assert_eq!(CREATE_PARAM_PTR.load(Ordering::SeqCst), p_ex.items[0].extra_ptr);
            assert_eq!(
                CREATE_PARAM_FIRST4.load(Ordering::SeqCst),
                u32::from_le_bytes(ex_payload) as usize
            );
            let n_ex = GetDlgItemTextW(hdlg_ex, 402, txt.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&txt[..n_ex as usize]), "AfterEx4");
            assert_eq!(DestroyWindow(hdlg_ex), TRUE);

            // 7. Extended DLGITEMTEMPLATEEX extraCount=1 and extraCount=2 (valid!) + following controls.
            let mut ex_one = build_ex_header(ws::POPUP, 2, "ExOne");
            push_ex_item(&mut ex_one, 403, None, "OneByte", 1, &[0x99]);
            push_ex_item(&mut ex_one, 404, None, "AfterEx1", 0, &[]);
            let p_ex1 = parse_dialog_template(ex_one.as_ptr(), Some(ex_one.len()))
                .expect("extended extraCount=1 + DWORD-aligned successor must parse");
            assert_eq!(
                std::slice::from_raw_parts(p_ex1.items[0].extra_ptr as *const u8, 1),
                &[0x99]
            );
            assert_eq!(p_ex1.items[1].id, 404);
            assert_eq!(String::from_utf16_lossy(&p_ex1.items[1].title), "AfterEx1");

            let mut ex_two_b = build_ex_header(ws::POPUP, 2, "ExTwoBytes");
            push_ex_item(&mut ex_two_b, 405, None, "TwoBytes", 2, &[0xDE, 0xAD]);
            push_ex_item(&mut ex_two_b, 406, None, "AfterEx2", 0, &[]);
            let p_ex2 = parse_dialog_template(ex_two_b.as_ptr(), Some(ex_two_b.len()))
                .expect("extended extraCount=2 + following control must parse");
            assert_eq!(
                std::slice::from_raw_parts(p_ex2.items[0].extra_ptr as *const u8, 2),
                &[0xDE, 0xAD]
            );
            assert_eq!(p_ex2.items[1].id, 406);
            assert_eq!(String::from_utf16_lossy(&p_ex2.items[1].title), "AfterEx2");

            // 8. Truncated extended payload (extraCount=4, only 3 bytes present) must be rejected.
            let mut ex_trunc = build_ex_header(ws::POPUP, 1, "ExTrunc");
            push_ex_item(&mut ex_trunc, 407, None, "TruncEx", 4, &[0x01, 0x02, 0x03]);
            assert!(
                parse_dialog_template(ex_trunc.as_ptr(), Some(ex_trunc.len())).is_err(),
                "truncated extended creation-data payload must fail"
            );
        })
        .join()
        .unwrap();
    }

    fn push_std_ctrl(buf: &mut Vec<u8>, id: u16, cls_ord: u16, style: u32, title: &str) {
        align4(buf);
        push_u32(buf, style);
        push_u32(buf, 0);
        push_u16(buf, 4);
        push_u16(buf, 4);
        push_u16(buf, 40);
        push_u16(buf, 12);
        push_u16(buf, id);
        push_u16(buf, 0xFFFF);
        push_u16(buf, cls_ord);
        push_wide_z(buf, title);
        push_u16(buf, 0);
    }

    static VIS_INIT_WPARAM: AtomicUsize = AtomicUsize::new(0);
    static VIS_INIT_MODE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn vis_focus_dlg_proc(
        hdlg: HWND,
        msg: u32,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> isize {
        if msg == wm::INITDIALOG {
            VIS_INIT_WPARAM.store(wparam, Ordering::SeqCst);
            match VIS_INIT_MODE.load(Ordering::SeqCst) {
                // Mode 1: hide the proposed control and return TRUE -> dialog must recompute focus.
                1 => {
                    ShowWindow(wparam as HWND, SW_HIDE);
                    1
                }
                // Mode 2: set explicit custom focus on id 203 and return FALSE -> preserve it.
                2 => {
                    let h203 = GetDlgItem(hdlg, 203);
                    input::SetFocus(h203);
                    0
                }
                // Default: return TRUE and let dialog focus proposed control.
                _ => 1,
            }
        } else {
            0
        }
    }

    struct ShiftKeyGuard;
    impl ShiftKeyGuard {
        fn press() -> Self {
            input::native_key(input::NativeKey {
                mac: 0x38, // Left Shift
                down: true,
                repeat: false,
                chars: Vec::new(),
            });
            Self
        }
    }
    impl Drop for ShiftKeyGuard {
        fn drop(&mut self) {
            input::native_key(input::NativeKey {
                mac: 0x38,
                down: false,
                repeat: false,
                chars: Vec::new(),
            });
        }
    }

    #[test]
    fn group_navigation_and_radio_checks_respect_boundaries_and_disabled_items() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let mut template = build_std_header(ws::POPUP, 5, "Group");
            let style = ws::CHILD | ws::VISIBLE | BS_AUTORADIOBUTTON;
            push_std_ctrl(&mut template, 11, 0x80, style | ws::GROUP, "First");
            push_std_ctrl(&mut template, 12, 0x80, style | ws::DISABLED, "Disabled");
            push_std_ctrl(&mut template, 13, 0x80, style, "Last");
            push_std_ctrl(&mut template, 14, 0x80, style | ws::GROUP, "Other");
            push_std_ctrl(&mut template, 15, 0x80, style & !ws::VISIBLE, "Invisible");
            let null = std::ptr::null_mut();
            let dlg = CreateDialogIndirectParamW(null, template.as_ptr(), null, 0, 0);
            assert!(!dlg.is_null());
            let first = GetDlgItem(dlg, 11);
            let last = GetDlgItem(dlg, 13);
            let other = GetDlgItem(dlg, 14);
            assert_eq!(GetNextDlgGroupItem(dlg, null, FALSE), first);
            assert!(GetNextDlgGroupItem(dlg, dlg, TRUE).is_null());
            assert_eq!(GetNextDlgGroupItem(dlg, first, FALSE), last);
            assert_eq!(GetNextDlgGroupItem(dlg, first, TRUE), last);
            assert_eq!(GetNextDlgGroupItem(dlg, last, FALSE), first);
            assert_eq!(GetNextDlgGroupItem(dlg, other, TRUE), other);
            assert_eq!(CheckDlgButton(dlg, 14, 1), TRUE);
            assert_eq!(CheckRadioButton(dlg, 11, 13, 11), TRUE);
            assert_eq!(IsDlgButtonChecked(dlg, 11), 1);
            assert_eq!(IsDlgButtonChecked(dlg, 14), 1);
            input::set_focus(first as usize);
            let mut key = MSG { hwnd: first as usize, message: wm::KEYDOWN, wparam: 0x27, ..MSG::default() };
            assert_eq!(IsDialogMessage(dlg, &mut key), TRUE);
            assert_eq!(input::GetFocus(), last);
            assert_eq!(IsDlgButtonChecked(dlg, 11), 0);
            assert_eq!(IsDlgButtonChecked(dlg, 13), 1);
            assert_eq!(IsDlgButtonChecked(dlg, 14), 1);
            assert_eq!(CheckRadioButton(dlg, 11, 13, 20), TRUE);
            assert_eq!(IsDlgButtonChecked(dlg, 13), 0);
            let mut rect = RECT::new(-4, -8, 4, 8);
            assert_eq!(MapDialogRect(dlg, &mut rect), TRUE);
            let units = GetDialogBaseUnits();
            let (x, y) = ((units & 0xffff) as i32, (units >> 16) as i32);
            assert_eq!(rect, RECT::new(-x, -y, x, y));
            assert_eq!(DestroyWindow(dlg), TRUE);
            assert_eq!(CheckRadioButton(dlg, 11, 13, 11), FALSE);
            assert_eq!(MapDialogRect(dlg, &mut rect), FALSE);
        }).join().unwrap();
    }

    #[test]
    fn extended_template_owns_font_maps_unaligned_units_and_propagates_help_ids() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let mut template = build_ex_header(ws::POPUP | DS_SETFONT, 1, "Help");
            template[4..8].copy_from_slice(&0xdead_beefu32.to_le_bytes());
            push_u16(&mut template, 0x7fff); // lfMessageFont, no further descriptor
            align4(&mut template);
            let item_start = template.len();
            push_ex_item(&mut template, 71, None, "Label", 0, &[]);
            template[item_start..item_start + 4].copy_from_slice(&1234u32.to_le_bytes());
            let null = std::ptr::null_mut();
            let dlg = CreateDialogIndirectParamW(null, template.as_ptr(), null, 0, 0);
            assert!(!dlg.is_null());
            let label = GetDlgItem(dlg, 71);
            assert_eq!(window::GetWindowContextHelpId(dlg), 0xdead_beef);
            assert_eq!(window::GetWindowContextHelpId(label), 1234);
            assert_eq!(window::SetWindowContextHelpId(label, 0), TRUE);
            assert_eq!(window::GetWindowContextHelpId(label), 0);
            let font = SendMessageW(dlg, wm::GETFONT, 0, 0) as usize;
            assert_ne!(font, 0);
            assert_eq!(SendMessageW(label, wm::GETFONT, 0, 0) as usize, font);
            let (x, y) = dialog_font_units(font).unwrap();
            let mut bytes = [0x5au8; 18];
            let rect = bytes.as_mut_ptr().add(1).cast::<RECT>();
            rect.write_unaligned(RECT::new(-4, -16, 12, 8));
            assert_eq!(MapDialogRect(label, rect), FALSE);
            assert_eq!(MapDialogRect(dlg, rect), TRUE);
            assert_eq!(rect.read_unaligned(), RECT::new(-x, -2 * y, 3 * x, y));
            assert_eq!((bytes[0], bytes[17]), (0x5a, 0x5a));
            assert_eq!(DestroyWindow(dlg), TRUE);
            assert_eq!(gdi32::GetObjectType(font), 0);
            assert_eq!(window::SetWindowContextHelpId(label, 55), FALSE);
        }).join().unwrap();
    }

    #[test]
    fn dialog_focus_and_tab_navigation_skip_hidden_controls() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let dlg_proc_va = register_typed_host_wndproc(vis_focus_dlg_proc);

            let make_tab_msg = |hwnd: HWND| MSG {
                hwnd: hwnd as usize,
                message: wm::KEYDOWN,
                wparam: VK_TAB,
                lparam: 0,
                time: 0,
                pt: POINT { x: 0, y: 0 },
                l_private: 0,
            };

            // 1. Initially hidden first tab-stop + ShowWindow(SW_HIDE / SW_SHOWNORMAL),
            //    forward/reverse/wrap traversal via GetNextDlgTabItem and IsDialogMessageW (Tab / Shift+Tab).
            let mut tmpl1 = build_std_header(ws::POPUP | ws::CAPTION, 4, "HiddenTabTest");
            push_std_ctrl(&mut tmpl1, 101, 0x0081, ws::CHILD | ws::TABSTOP, "HiddenFirst"); // no WS_VISIBLE
            push_std_ctrl(&mut tmpl1, 102, 0x0081, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "VisSecond");
            push_std_ctrl(&mut tmpl1, 103, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "VisThird");
            push_std_ctrl(&mut tmpl1, 104, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "VisFourth");

            VIS_INIT_WPARAM.store(0, Ordering::SeqCst);
            VIS_INIT_MODE.store(0, Ordering::SeqCst);
            let hdlg1 = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl1.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg1.is_null());
            let h101 = GetDlgItem(hdlg1, 101);
            let h102 = GetDlgItem(hdlg1, 102);
            let h103 = GetDlgItem(hdlg1, 103);
            let h104 = GetDlgItem(hdlg1, 104);

            // Dialog itself is not WS_VISIBLE yet, yet visible child h102 is selected while hidden h101 is skipped.
            assert_eq!(VIS_INIT_WPARAM.load(Ordering::SeqCst), h102 as usize);
            assert_eq!(input::GetFocus(), h102);

            // GetNextDlgTabItem skips initially hidden h101 in both directions and wraps cleanly.
            assert_eq!(GetNextDlgTabItem(hdlg1, std::ptr::null_mut(), FALSE), h102);
            assert_eq!(GetNextDlgTabItem(hdlg1, std::ptr::null_mut(), TRUE), h104);
            assert_eq!(GetNextDlgTabItem(hdlg1, h102, FALSE), h103);
            assert_eq!(GetNextDlgTabItem(hdlg1, h103, FALSE), h104);
            assert_eq!(GetNextDlgTabItem(hdlg1, h104, FALSE), h102);
            assert_eq!(GetNextDlgTabItem(hdlg1, h102, TRUE), h104);
            assert_eq!(GetNextDlgTabItem(hdlg1, h104, TRUE), h103);
            assert_eq!(GetNextDlgTabItem(hdlg1, h103, TRUE), h102);

            // Hide h103 dynamically via ShowWindow(SW_HIDE): Tab and Shift+Tab skip both h101 and h103.
            ShowWindow(h103, SW_HIDE);
            assert_eq!(GetNextDlgTabItem(hdlg1, h102, FALSE), h104);
            assert_eq!(GetNextDlgTabItem(hdlg1, h104, TRUE), h102);
            assert_eq!(GetNextDlgTabItem(hdlg1, h103, FALSE), h104);
            assert_eq!(GetNextDlgTabItem(hdlg1, h103, TRUE), h102);

            let mut msg_tab = make_tab_msg(h102);
            assert_eq!(IsDialogMessageW(hdlg1, &mut msg_tab), TRUE);
            assert_eq!(input::GetFocus(), h104, "Tab must skip hidden h103");
            let mut msg_tab2 = make_tab_msg(h104);
            assert_eq!(IsDialogMessageW(hdlg1, &mut msg_tab2), TRUE);
            assert_eq!(input::GetFocus(), h102, "Tab must wrap past hidden h101");

            {
                let _shift = ShiftKeyGuard::press();
                assert!(input::shift_down());
                let mut msg_stab = make_tab_msg(h102);
                assert_eq!(IsDialogMessageW(hdlg1, &mut msg_stab), TRUE);
                assert_eq!(input::GetFocus(), h104, "Shift+Tab must wrap past hidden h101");
                let mut msg_stab2 = make_tab_msg(h104);
                assert_eq!(IsDialogMessageW(hdlg1, &mut msg_stab2), TRUE);
                assert_eq!(input::GetFocus(), h102, "Shift+Tab must skip hidden h103");
            }
            assert!(!input::shift_down());

            // Showing h101 and h103 restores eligibility in tab order.
            ShowWindow(h101, SW_SHOWNORMAL);
            ShowWindow(h103, SW_SHOWNORMAL);
            assert_eq!(GetNextDlgTabItem(hdlg1, std::ptr::null_mut(), FALSE), h101);
            assert_eq!(GetNextDlgTabItem(hdlg1, h102, FALSE), h103);
            assert_eq!(GetNextDlgTabItem(hdlg1, h104, FALSE), h101);
            assert_eq!(GetNextDlgTabItem(hdlg1, h102, TRUE), h101);

            // Hiding every control leaves zero eligible tab-stops or focusable controls.
            for h in [h101, h102, h103, h104] {
                ShowWindow(h, SW_HIDE);
            }
            assert!(GetNextDlgTabItem(hdlg1, h102, FALSE).is_null());
            assert!(GetNextDlgTabItem(hdlg1, std::ptr::null_mut(), TRUE).is_null());
            assert_eq!(first_focusable_control(hdlg1 as usize), 0);
            assert_eq!(DestroyWindow(hdlg1), TRUE);

            // 2. WM_INITDIALOG hiding proposed wparam while returning TRUE recomputes focus;
            //    returning FALSE preserves custom focus.
            let mut tmpl2 = build_std_header(ws::POPUP | ws::CAPTION, 3, "InitDlgFocusTest");
            push_std_ctrl(&mut tmpl2, 201, 0x0081, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "First");
            push_std_ctrl(&mut tmpl2, 202, 0x0081, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "Second");
            push_std_ctrl(&mut tmpl2, 203, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "Third");

            VIS_INIT_WPARAM.store(0, Ordering::SeqCst);
            VIS_INIT_MODE.store(1, Ordering::SeqCst);
            let hdlg2 = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl2.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg2.is_null());
            let h201 = GetDlgItem(hdlg2, 201);
            let h202 = GetDlgItem(hdlg2, 202);
            assert_eq!(VIS_INIT_WPARAM.load(Ordering::SeqCst), h201 as usize);
            assert_eq!(
                input::GetFocus(),
                h202,
                "WM_INITDIALOG returning TRUE after hiding wparam must focus next eligible control"
            );
            assert_eq!(DestroyWindow(hdlg2), TRUE);

            VIS_INIT_WPARAM.store(0, Ordering::SeqCst);
            VIS_INIT_MODE.store(2, Ordering::SeqCst);
            let hdlg3 = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl2.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg3.is_null());
            let h203 = GetDlgItem(hdlg3, 203);
            assert_eq!(
                input::GetFocus(),
                h203,
                "WM_INITDIALOG returning FALSE must preserve custom focus"
            );
            assert_eq!(DestroyWindow(hdlg3), TRUE);

            // 3. No WS_TABSTOP controls: fallback only among visible+enabled children, else 0.
            let mut tmpl3 = build_std_header(ws::POPUP | ws::CAPTION, 2, "FallbackVisTest");
            push_std_ctrl(&mut tmpl3, 301, 0x0082, ws::CHILD, "HiddenStatic"); // no WS_VISIBLE
            push_std_ctrl(&mut tmpl3, 302, 0x0082, ws::CHILD | ws::VISIBLE, "VisStatic");

            VIS_INIT_WPARAM.store(0, Ordering::SeqCst);
            VIS_INIT_MODE.store(0, Ordering::SeqCst);
            let hdlg4 = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl3.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg4.is_null());
            let h302 = GetDlgItem(hdlg4, 302);
            assert_eq!(VIS_INIT_WPARAM.load(Ordering::SeqCst), h302 as usize);
            assert_eq!(first_focusable_control(hdlg4 as usize), h302 as usize);
            assert!(GetNextDlgTabItem(hdlg4, std::ptr::null_mut(), FALSE).is_null());

            ShowWindow(h302, SW_HIDE);
            assert_eq!(first_focusable_control(hdlg4 as usize), 0);
            ShowWindow(h302, SW_SHOWNORMAL);
            EnableWindow(h302, FALSE);
            assert_eq!(first_focusable_control(hdlg4 as usize), 0);
            assert_eq!(DestroyWindow(hdlg4), TRUE);
        })
        .join()
        .unwrap();
    }

    static CLOSE_TEST_HANDLE_CLOSE: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_TEST_CLOSE_SEEN: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_TEST_CMD_COUNT: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_TEST_CMD_WPARAM: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_TEST_CMD_LPARAM: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "win64" fn close_and_enter_dlg_proc(
        hdlg: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> isize {
        match msg {
            wm::INITDIALOG => 1,
            wm::CLOSE => {
                CLOSE_TEST_CLOSE_SEEN.fetch_add(1, Ordering::SeqCst);
                if CLOSE_TEST_HANDLE_CLOSE.load(Ordering::SeqCst) != 0 {
                    SetWindowLongPtrW(hdlg, DWLP_MSGRESULT, 0x1234);
                    1 // explicitly handled -> DefDlgProc must not post IDCANCEL
                } else {
                    0 // declined -> DefDlgProc posts WM_COMMAND(IDCANCEL)
                }
            }
            wm::COMMAND => {
                CLOSE_TEST_CMD_COUNT.fetch_add(1, Ordering::SeqCst);
                CLOSE_TEST_CMD_WPARAM.store(wparam, Ordering::SeqCst);
                CLOSE_TEST_CMD_LPARAM.store(lparam, Ordering::SeqCst);
                1 // handled (vetoes dismissal by not calling DestroyWindow/EndDialog)
            }
            _ => 0,
        }
    }

    #[test]
    fn dialog_mnemonics_select_edit_text_click_buttons_and_preserve_logical_default() {
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let mut template = build_std_header(ws::POPUP | ws::CAPTION, 5, "Navigation");
            let child = ws::CHILD | ws::VISIBLE;
            let tab = child | ws::TABSTOP;
            let notify = 0x4000; // BS_NOTIFY must survive BM_SETSTYLE.
            push_std_ctrl(&mut template, 700, 0x0082, child, "&&Prefix &Name");
            push_std_ctrl(&mut template, 701, 0x0081, tab, "Value");
            push_std_ctrl(&mut template, 1, 0x0080, tab | notify | BS_DEFPUSHBUTTON, "&Save");
            push_std_ctrl(&mut template, 2, 0x0080, tab, "E&xit");
            push_std_ctrl(&mut template, 3, 0x0080, tab | ws::DISABLED, "&Disabled");
            let dlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(), template.as_ptr(), std::ptr::null_mut(),
                register_typed_host_wndproc(close_and_enter_dlg_proc), 0,
            );
            assert!(!dlg.is_null());
            let edit = GetDlgItem(dlg, 701);
            let save = GetDlgItem(dlg, 1);
            let exit = GetDlgItem(dlg, 2);
            let code = |h| SendMessageW(h, wm::GETDLGCODE, 0, 0);
            let key = |h: HWND, message, ch: u8| {
                let mut msg = MSG { hwnd: h as usize, message, wparam: ch as usize, ..MSG::default() };
                IsDialogMessageW(dlg, &mut msg)
            };
            assert_eq!(SendMessageW(dlg, wm::NEXTDLGCTL, exit as usize, 1), 0);
            assert_eq!(input::GetFocus(), exit);
            assert_ne!(code(exit) & DLGC_DEFPUSHBUTTON, 0);
            assert_ne!(code(save) & DLGC_UNDEFPUSHBUTTON, 0);
            assert_ne!(window::GetWindowLongW(save, -16) as u32 & notify, 0);
            assert_eq!(SendMessageW(dlg, DM_GETDEFID, 0, 0), make_long(1, DC_HASDEFID as i32));
            assert_eq!(key(exit, wm::SYSCHAR, b'p'), TRUE);
            assert_eq!(input::GetFocus(), exit);
            assert_eq!(key(exit, wm::SYSCHAR, b'n'), TRUE);
            assert_eq!(input::GetFocus(), edit);
            assert_eq!(SendMessageW(edit, wm::EM_GETSEL, 0, 0), make_long(0, 5));
            assert_ne!(code(save) & DLGC_DEFPUSHBUTTON, 0);
            assert_eq!(key(edit, wm::CHAR, b's'), TRUE);
            assert_eq!(window::internal_text(edit as usize).unwrap(), [b's' as u16]);
            CLOSE_TEST_CMD_COUNT.store(0, Ordering::SeqCst);
            assert_eq!(key(edit, wm::SYSCHAR, b'd'), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(key(edit, wm::SYSCHAR, b'S'), TRUE);
            assert_eq!(CLOSE_TEST_CMD_WPARAM.load(Ordering::SeqCst), 1);
            assert_eq!(CLOSE_TEST_CMD_LPARAM.load(Ordering::SeqCst), save as LPARAM);
            assert_eq!(SendMessageW(dlg, DM_SETDEFID, 2, 0), 1);
            assert_ne!(code(exit) & DLGC_DEFPUSHBUTTON, 0);
            assert_ne!(code(save) & DLGC_UNDEFPUSHBUTTON, 0);
            assert_eq!(SendMessageW(dlg, DM_GETDEFID, 0, 0), make_long(2, DC_HASDEFID as i32));
            assert_eq!(IsDialogMessageW(dlg, 1usize as *mut MSG), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(DestroyWindow(dlg), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn dialog_wm_close_posts_cancellable_idcancel_and_respects_disabled_or_handled_close() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let dlg_proc_va = register_typed_host_wndproc(close_and_enter_dlg_proc);

            let mut tmpl = build_std_header(ws::POPUP | ws::CAPTION | ws::SYSMENU, 2, "CloseTest");
            push_std_ctrl(&mut tmpl, IDOK as u16, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON, "OK");
            push_std_ctrl(&mut tmpl, IDCANCEL as u16, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_PUSHBUTTON, "Cancel");

            CLOSE_TEST_HANDLE_CLOSE.store(0, Ordering::SeqCst);
            CLOSE_TEST_CLOSE_SEEN.store(0, Ordering::SeqCst);
            CLOSE_TEST_CMD_COUNT.store(0, Ordering::SeqCst);
            CLOSE_TEST_CMD_WPARAM.store(0, Ordering::SeqCst);
            CLOSE_TEST_CMD_LPARAM.store(0, Ordering::SeqCst);

            let hdlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg.is_null());
            let h_cancel = GetDlgItem(hdlg, IDCANCEL);
            assert!(!h_cancel.is_null());

            // 1. Declined WM_CLOSE posts (not sends) one WM_COMMAND(IDCANCEL, BN_CLICKED, h_cancel);
            //    dialog remains alive and dlgproc can veto on dispatch.
            assert_eq!(SendMessageW(hdlg, wm::CLOSE, 0, 0), 0);
            assert_eq!(CLOSE_TEST_CLOSE_SEEN.load(Ordering::SeqCst), 1);
            assert_eq!(window::IsWindow(hdlg), TRUE, "unhandled WM_CLOSE must not destroy dialog");
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 0, "WM_COMMAND must be posted, not sent synchronously");

            let mut qmsg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut qmsg, hdlg, wm::COMMAND, wm::COMMAND, 1), TRUE);
            assert_eq!(qmsg.hwnd, hdlg as usize);
            assert_eq!(qmsg.message, wm::COMMAND);
            assert_eq!(qmsg.wparam, ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as usize));
            assert_eq!(qmsg.lparam, h_cancel as LPARAM);
            assert_eq!(message::PeekMessageW(&mut qmsg, hdlg, wm::COMMAND, wm::COMMAND, 0), FALSE);

            DispatchMessageW(&qmsg);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(CLOSE_TEST_CMD_WPARAM.load(Ordering::SeqCst), ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as usize));
            assert_eq!(CLOSE_TEST_CMD_LPARAM.load(Ordering::SeqCst), h_cancel as LPARAM);
            assert_eq!(window::IsWindow(hdlg), TRUE, "vetoed IDCANCEL must keep dialog alive");

            // 2. Disabled IDCANCEL button suppresses posted WM_COMMAND.
            EnableWindow(h_cancel, FALSE);
            assert_eq!(SendMessageW(hdlg, wm::CLOSE, 0, 0), 0);
            assert_eq!(CLOSE_TEST_CLOSE_SEEN.load(Ordering::SeqCst), 2);
            assert_eq!(message::PeekMessageW(&mut qmsg, hdlg, wm::COMMAND, wm::COMMAND, 1), FALSE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(window::IsWindow(hdlg), TRUE);
            EnableWindow(h_cancel, TRUE);

            // 3. Explicitly handled WM_CLOSE preserves DWLP_MSGRESULT and posts nothing.
            CLOSE_TEST_HANDLE_CLOSE.store(1, Ordering::SeqCst);
            assert_eq!(SendMessageW(hdlg, wm::CLOSE, 0, 0), 0x1234);
            assert_eq!(message::PeekMessageW(&mut qmsg, hdlg, wm::COMMAND, wm::COMMAND, 1), FALSE);
            assert_eq!(window::IsWindow(hdlg), TRUE);
            assert_eq!(DestroyWindow(hdlg), TRUE);

            // 4. Dialog with no IDCANCEL control still posts WM_COMMAND(IDCANCEL, BN_CLICKED, NULL).
            CLOSE_TEST_HANDLE_CLOSE.store(0, Ordering::SeqCst);
            let mut tmpl_no_cancel = build_std_header(ws::POPUP | ws::CAPTION | ws::SYSMENU, 1, "NoCancelClose");
            push_std_ctrl(&mut tmpl_no_cancel, IDOK as u16, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON, "OK");
            let hdlg2 = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl_no_cancel.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg2.is_null());
            assert_eq!(SendMessageW(hdlg2, wm::CLOSE, 0, 0), 0);
            assert_eq!(window::IsWindow(hdlg2), TRUE);
            let mut qmsg2 = MSG::default();
            assert_eq!(message::PeekMessageW(&mut qmsg2, hdlg2, wm::COMMAND, wm::COMMAND, 1), TRUE);
            assert_eq!(qmsg2.wparam, ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as usize));
            assert_eq!(qmsg2.lparam, 0);
            assert_eq!(DestroyWindow(hdlg2), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dialog_enter_activates_focused_push_button_and_respects_non_push_and_disabled_controls() {
        const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let dlg_proc_va = register_typed_host_wndproc(close_and_enter_dlg_proc);

            let mut tmpl = build_std_header(ws::POPUP | ws::CAPTION, 6, "EnterFocusTest");
            push_std_ctrl(&mut tmpl, 601, 0x0081, ws::CHILD | ws::VISIBLE | ws::TABSTOP, "Edit");
            push_std_ctrl(&mut tmpl, 602, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_AUTOCHECKBOX, "Check");
            push_std_ctrl(&mut tmpl, 603, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_AUTORADIOBUTTON, "Radio");
            push_std_ctrl(&mut tmpl, 604, 0x0080, ws::CHILD | ws::VISIBLE | BS_GROUPBOX, "Group");
            push_std_ctrl(&mut tmpl, IDOK as u16, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON, "OK");
            push_std_ctrl(&mut tmpl, IDCANCEL as u16, 0x0080, ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_PUSHBUTTON, "Cancel");

            let hdlg = CreateDialogIndirectParamW(
                std::ptr::null_mut(),
                tmpl.as_ptr(),
                std::ptr::null_mut(),
                dlg_proc_va,
                0,
            );
            assert!(!hdlg.is_null());
            let h_edit = GetDlgItem(hdlg, 601);
            let h_check = GetDlgItem(hdlg, 602);
            let h_radio = GetDlgItem(hdlg, 603);
            let h_group = GetDlgItem(hdlg, 604);
            let h_ok = GetDlgItem(hdlg, IDOK);
            let h_cancel = GetDlgItem(hdlg, IDCANCEL);

            // Built-in button_wndproc distinguishes push buttons from checkbox/radio/groupbox.
            assert_eq!(SendMessageW(h_ok, wm::GETDLGCODE, 0, 0), DLGC_BUTTON | DLGC_DEFPUSHBUTTON);
            assert_eq!(SendMessageW(h_cancel, wm::GETDLGCODE, 0, 0), DLGC_BUTTON | DLGC_UNDEFPUSHBUTTON);
            assert_eq!(SendMessageW(h_check, wm::GETDLGCODE, 0, 0), DLGC_BUTTON);
            assert_eq!(SendMessageW(h_radio, wm::GETDLGCODE, 0, 0), DLGC_BUTTON | DLGC_RADIOBUTTON);
            assert_eq!(SendMessageW(h_group, wm::GETDLGCODE, 0, 0), DLGC_STATIC);

            let make_key = |hwnd: HWND, vk: usize| MSG {
                hwnd: hwnd as usize,
                message: wm::KEYDOWN,
                wparam: vk,
                lparam: 0,
                time: 0,
                pt: POINT { x: 0, y: 0 },
                l_private: 0,
            };
            let reset_cmd = || {
                CLOSE_TEST_CMD_COUNT.store(0, Ordering::SeqCst);
                CLOSE_TEST_CMD_WPARAM.store(0, Ordering::SeqCst);
                CLOSE_TEST_CMD_LPARAM.store(0, Ordering::SeqCst);
            };

            // 1. Tab from initial Edit -> Check -> Radio -> OK -> Cancel, then press Enter:
            //    must deliver ONLY IDCANCEL with Cancel's HWND and leave DM_GETDEFID == IDOK.
            assert_eq!(input::GetFocus(), h_edit);
            for expected_focus in [h_check, h_radio, h_ok, h_cancel] {
                let mut m = make_key(input::GetFocus(), VK_TAB);
                assert_eq!(IsDialogMessageW(hdlg, &mut m), TRUE);
                assert_eq!(input::GetFocus(), expected_focus);
            }
            reset_cmd();
            let mut m_ret = make_key(h_cancel, VK_RETURN);
            assert_eq!(IsDialogMessageW(hdlg, &mut m_ret), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(CLOSE_TEST_CMD_WPARAM.load(Ordering::SeqCst), ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as usize));
            assert_eq!(CLOSE_TEST_CMD_LPARAM.load(Ordering::SeqCst), h_cancel as LPARAM);
            assert_eq!(
                SendMessageW(hdlg, DM_GETDEFID, 0, 0) as usize,
                (DC_HASDEFID << 16) | (IDOK as usize),
                "focused push button activation must not overwrite stored default ID"
            );

            // 2. Edit and non-push button controls (checkbox, radio, groupbox) do not steal Enter;
            //    Enter falls back to DM_GETDEFID (IDOK, h_ok).
            for non_push in [h_edit, h_check, h_radio, h_group] {
                input::SetFocus(non_push);
                reset_cmd();
                let mut m = make_key(non_push, VK_RETURN);
                assert_eq!(IsDialogMessageW(hdlg, &mut m), TRUE);
                assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 1);
                assert_eq!(CLOSE_TEST_CMD_WPARAM.load(Ordering::SeqCst), ((BN_CLICKED & 0xFFFF) << 16) | (IDOK as usize));
                assert_eq!(CLOSE_TEST_CMD_LPARAM.load(Ordering::SeqCst), h_ok as LPARAM);
            }

            // 3. Disabled focused push button and disabled default button must not activate on Enter,
            //    and disabled Cancel must not activate on Escape.
            input::SetFocus(h_cancel);
            EnableWindow(h_cancel, FALSE);
            reset_cmd();
            let mut m_dis_cancel = make_key(h_cancel, VK_RETURN);
            assert_eq!(IsDialogMessageW(hdlg, &mut m_dis_cancel), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 0);

            let mut m_esc_dis = make_key(h_edit, VK_ESCAPE);
            assert_eq!(IsDialogMessageW(hdlg, &mut m_esc_dis), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 0);

            input::SetFocus(h_edit);
            EnableWindow(h_ok, FALSE);
            reset_cmd();
            let mut m_dis_def = make_key(h_edit, VK_RETURN);
            assert_eq!(IsDialogMessageW(hdlg, &mut m_dis_def), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 0);

            // Re-enabling Cancel restores Escape -> IDCANCEL with h_cancel.
            EnableWindow(h_cancel, TRUE);
            reset_cmd();
            let mut m_esc_ok = make_key(h_edit, VK_ESCAPE);
            assert_eq!(IsDialogMessageW(hdlg, &mut m_esc_ok), TRUE);
            assert_eq!(CLOSE_TEST_CMD_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(CLOSE_TEST_CMD_WPARAM.load(Ordering::SeqCst), ((BN_CLICKED & 0xFFFF) << 16) | (IDCANCEL as usize));
            assert_eq!(CLOSE_TEST_CMD_LPARAM.load(Ordering::SeqCst), h_cancel as LPARAM);

            assert_eq!(DestroyWindow(hdlg), TRUE);
        })
        .join()
        .unwrap();
    }
}
