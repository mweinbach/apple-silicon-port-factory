//! Modal Win64 `PropertySheetW`/`PropertySheetA` and `HPROPSHEETPAGE` lifecycle for `comctl32_v6` / `comctl32`.
//!
//! Scope:
//! - Modal `PropertySheetW` (single Win64 Unicode `HPROPSHEETPAGE`) and modal `PropertySheetA`
//!   (single Win64 ANSI `HPROPSHEETPAGE`) with `nPages == 1`, `nStartPage == 0`, `phpage` array.
//! - Header flags: `PSH_DEFAULT`, `PSH_PROPTITLE`, `PSH_NOAPPLYNOW`, `PSH_USECALLBACK`,
//!   `PSH_NOCONTEXTHELP`. Caption accepts NULL, checked UTF-16 (`W`) or ANSI (`A`) text, or
//!   `MAKEINTRESOURCE*` resolved via `LoadStringW(hInstance, id)` (falling back to `"Properties"`
//!   when the resource is absent, matching Windows/Wine so `shlwapi!#383 ZoneConfigureW` works
//!   with a guest `inetcpl.cpl`).
//! - Page flags: `PSP_DEFAULT`, `PSP_DLGINDIRECT`, `PSP_USETITLE`, `PSP_USECALLBACK`,
//!   `PSP_PREMATURE`, plus `RT_DIALOG` resource templates (`FindResourceW` / `FindResourceA`)
//!   when `PSP_DLGINDIRECT` is clear.
//! - Real modal execution on `user32::dialog::DialogBoxIndirectParamW/A` + child
//!   `CreateDialogIndirectParamW/A`, with `PSCB_PRECREATE`/`PSCB_INITIALIZED`,
//!   `PSPCB_CREATE`/`PSPCB_RELEASE`, `PSN_SETACTIVE`/`PSN_KILLACTIVE`/`PSN_APPLY`/
//!   `PSN_QUERYCANCEL`/`PSN_RESET`, `PSM_*` queries/actions (`PSM_SETTITLEA/W`),
//!   `TCM_GETITEMA/W`, consumed handle ownership, nested/reentrant safety, and honest failure
//!   when non-interactive without a guest driver or on unsupported modes (mixed A/W page-sheet
//!   combinations, modeless, wizards, inline `PSH_PROPSHEETPAGE`, multi-page sheets,
//!   unsupported flags).
//!
//! Compatibility note: `CreatePropertySheetPageA/W` and `DestroyPropertySheetPage` keep
//! handle-only creation/teardown without invoking `PSPCB_ADDREF`/`PSPCB_RELEASE` directly,
//! preserving existing `cryptui/retail.rs` and `zero_cryptui_retail` tests that create and
//! destroy an unshown handle before manually exercising `cert_props_page_callback`.
//! Consumed pages run `PSPCB_CREATE` and guaranteed `PSPCB_RELEASE` inside `PropertySheetW/A`.
//!
//! Ported from Wine 12.0-rc2 `dlls/comctl32/propsheet.c` (LGPL-2.1-or-later).

use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::{
    FindResourceA, FindResourceW, LoadResource, LockResource, SizeofResource,
};
use crate::kernel32::threadpool::valid_callback;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, BOOL, FALSE, HINSTANCE, HWND, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use crate::user32::{
    self, controls, defproc, dialog, guest, input, message, misc, window, wm, ws, LPARAM, LRESULT,
    RECT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures
// ---------------------------------------------------------------------------

const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const PROPSHEETPAGE_V1_SIZE: usize = 0x48; // 72
const MAX_PSP_SIZE: usize = 4096;

const PROPSHEETHEADER_V1_SIZE: usize = 0x48; // 72
const PROPSHEETHEADER_V2_SIZE: usize = 0x60; // 96

const MAX_TITLE_UNITS: usize = 2048;
const MAX_DIALOG_ITEMS: usize = 4096;
const MAX_TEMPLATE_STR_LEN: usize = 4096;

const RT_DIALOG: usize = 5;

const PSH_PROPTITLE: u32 = 0x0000_0001;
const PSH_NOAPPLYNOW: u32 = 0x0000_0080;
const PSH_USECALLBACK: u32 = 0x0000_0100;
const PSH_NOCONTEXTHELP: u32 = 0x0200_0000;
const SUPPORTED_PSH_FLAGS: u32 =
    PSH_PROPTITLE | PSH_NOAPPLYNOW | PSH_USECALLBACK | PSH_NOCONTEXTHELP;

const PSP_DLGINDIRECT: u32 = 0x0000_0001;
const PSP_USETITLE: u32 = 0x0000_0008;
const PSP_USECALLBACK: u32 = 0x0000_0080;
const PSP_PREMATURE: u32 = 0x0000_0400;
const SUPPORTED_PSP_FLAGS: u32 = PSP_DLGINDIRECT | PSP_USETITLE | PSP_USECALLBACK | PSP_PREMATURE;

const PSCB_INITIALIZED: u32 = 1;
const PSCB_PRECREATE: u32 = 2;

const PSPCB_RELEASE: u32 = 1;
const PSPCB_CREATE: u32 = 2;

const PSN_FIRST: u32 = 0u32.wrapping_sub(200);
const PSN_SETACTIVE: u32 = PSN_FIRST;
const PSN_KILLACTIVE: u32 = PSN_FIRST.wrapping_sub(1);
const PSN_APPLY: u32 = PSN_FIRST.wrapping_sub(2);
const PSN_RESET: u32 = PSN_FIRST.wrapping_sub(3);
const PSN_QUERYCANCEL: u32 = PSN_FIRST.wrapping_sub(9);

const PSNRET_INVALID: LRESULT = 1;
const PSNRET_INVALID_NOCHANGEPAGE: LRESULT = 2;

const PSM_CHANGED: u32 = wm::USER + 104;
const PSM_RESTARTWINDOWS: u32 = wm::USER + 105;
const PSM_REBOOTSYSTEM: u32 = wm::USER + 106;
const PSM_CANCELTOCLOSE: u32 = wm::USER + 107;
const PSM_UNCHANGED: u32 = wm::USER + 109;
const PSM_APPLY: u32 = wm::USER + 110;
const PSM_SETTITLEA: u32 = wm::USER + 111;
const PSM_PRESSBUTTON: u32 = wm::USER + 113;
const PSM_GETTABCONTROL: u32 = wm::USER + 116;
const PSM_GETCURRENTPAGEHWND: u32 = wm::USER + 118;
const PSM_SETTITLEW: u32 = wm::USER + 120;
const PSM_HWNDTOINDEX: u32 = wm::USER + 129;
const PSM_INDEXTOHWND: u32 = wm::USER + 130;
const PSM_GETRESULT: u32 = wm::USER + 135;

const PSBTN_OK: usize = 3;
const PSBTN_APPLYNOW: usize = 4;
const PSBTN_CANCEL: usize = 5;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_TABCONTROL: i32 = 12320;
const IDC_APPLY_BUTTON: i32 = 12321;

const ID_PSRESTARTWINDOWS: isize = 2;
const ID_PSREBOOTSYSTEM: isize = 3;

const WM_NOTIFY: u32 = 0x004E;
const WM_NCDESTROY: u32 = 0x0082;

const DS_SETFONT: u32 = 0x0040;
const DS_MODALFRAME: u32 = 0x0080;
const DS_CONTROL: u32 = 0x0400;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_EX_CONTROLPARENT: u32 = 0x0001_0000;

const TCM_FIRST: u32 = 0x1300;
const TCM_GETITEMCOUNT: u32 = TCM_FIRST + 4;
const TCM_GETITEMA: u32 = TCM_FIRST + 5;
const TCM_GETCURSEL: u32 = TCM_FIRST + 11;
const TCM_GETITEMW: u32 = TCM_FIRST + 60;
const TCIF_TEXT: u32 = 0x0001;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct PropSheetPageHead {
    dw_size: u32,
    dw_flags: u32,
    h_instance: HINSTANCE,
    psz_template: usize,
    psz_icon: usize,
    psz_title: usize,
    pfn_dlg_proc: usize,
    l_param: LPARAM,
    pfn_callback: usize,
    pc_ref_parent: usize,
}
const _: () = assert!(size_of::<PropSheetPageHead>() == PROPSHEETPAGE_V1_SIZE);
const _: () = assert!(offset_of!(PropSheetPageHead, dw_size) == 0x00);
const _: () = assert!(offset_of!(PropSheetPageHead, dw_flags) == 0x04);
const _: () = assert!(offset_of!(PropSheetPageHead, h_instance) == 0x08);
const _: () = assert!(offset_of!(PropSheetPageHead, psz_template) == 0x10);
const _: () = assert!(offset_of!(PropSheetPageHead, psz_icon) == 0x18);
const _: () = assert!(offset_of!(PropSheetPageHead, psz_title) == 0x20);
const _: () = assert!(offset_of!(PropSheetPageHead, pfn_dlg_proc) == 0x28);
const _: () = assert!(offset_of!(PropSheetPageHead, l_param) == 0x30);
const _: () = assert!(offset_of!(PropSheetPageHead, pfn_callback) == 0x38);
const _: () = assert!(offset_of!(PropSheetPageHead, pc_ref_parent) == 0x40);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct PropSheetHeaderV1 {
    dw_size: u32,
    dw_flags: u32,
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    h_icon: usize,
    psz_caption: usize,
    n_pages: u32,
    _pad_pages: u32,
    n_start_page: usize,
    phpage: usize,
    pfn_callback: usize,
}
const _: () = assert!(size_of::<PropSheetHeaderV1>() == PROPSHEETHEADER_V1_SIZE);
const _: () = assert!(offset_of!(PropSheetHeaderV1, dw_size) == 0x00);
const _: () = assert!(offset_of!(PropSheetHeaderV1, dw_flags) == 0x04);
const _: () = assert!(offset_of!(PropSheetHeaderV1, hwnd_parent) == 0x08);
const _: () = assert!(offset_of!(PropSheetHeaderV1, h_instance) == 0x10);
const _: () = assert!(offset_of!(PropSheetHeaderV1, h_icon) == 0x18);
const _: () = assert!(offset_of!(PropSheetHeaderV1, psz_caption) == 0x20);
const _: () = assert!(offset_of!(PropSheetHeaderV1, n_pages) == 0x28);
const _: () = assert!(offset_of!(PropSheetHeaderV1, n_start_page) == 0x30);
const _: () = assert!(offset_of!(PropSheetHeaderV1, phpage) == 0x38);
const _: () = assert!(offset_of!(PropSheetHeaderV1, pfn_callback) == 0x40);

#[repr(C)]
#[derive(Clone, Copy)]
struct NmHdr {
    hwnd_from: HWND,
    id_from: usize,
    code: u32,
    _pad0: u32,
}
const _: () = assert!(size_of::<NmHdr>() == 0x18);

#[repr(C)]
#[derive(Clone, Copy)]
struct PshNotify {
    hdr: NmHdr,
    l_param: LPARAM,
}
const _: () = assert!(size_of::<PshNotify>() == 0x20);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct TcItemW {
    mask: u32,
    dw_state: u32,
    dw_state_mask: u32,
    _pad0: u32,
    psz_text: LPWSTR,
    cch_text_max: i32,
    i_image: i32,
    l_param: LPARAM,
}
const _: () = assert!(size_of::<TcItemW>() == 0x28);
const _: () = assert!(offset_of!(TcItemW, psz_text) == 0x10);
const _: () = assert!(offset_of!(TcItemW, cch_text_max) == 0x18);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct TcItemA {
    mask: u32,
    dw_state: u32,
    dw_state_mask: u32,
    _pad0: u32,
    psz_text: LPSTR,
    cch_text_max: i32,
    i_image: i32,
    l_param: LPARAM,
}
const _: () = assert!(size_of::<TcItemA>() == 0x28);
const _: () = assert!(offset_of!(TcItemA, psz_text) == 0x10);
const _: () = assert!(offset_of!(TcItemA, cch_text_max) == 0x18);

// ---------------------------------------------------------------------------
// Checked guest memory & resource helpers
// ---------------------------------------------------------------------------

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn has_guest_driver(pfn_dlg_proc: usize, sheet_callback: usize) -> bool {
    sheet_callback != 0
        || pfn_dlg_proc != 0
        || misc::has_modal_driver()
}

unsafe fn read_wide_units_checked(ptr: usize, max_units: usize) -> Result<Vec<u16>, u32> {
    if ptr <= u16::MAX as usize {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let limit = crate::heap::size(ptr as *mut _).unwrap_or(usize::MAX);
    let mut checked = ptr;
    let mut out = Vec::new();
    for i in 0..max_units {
        let off = i.checked_mul(2).ok_or(err::ERROR_NOACCESS)?;
        if off.checked_add(2).ok_or(err::ERROR_NOACCESS)? > limit {
            return Err(err::ERROR_NOACCESS);
        }
        let addr = ptr.checked_add(off).ok_or(err::ERROR_NOACCESS)?;
        let end = addr.checked_add(2).ok_or(err::ERROR_NOACCESS)?;
        if end > checked {
            let span = (4096 - (addr & 4095)).max(2).min(limit - off);
            checked = addr.checked_add(span).ok_or(err::ERROR_NOACCESS)?;
            if inaccessible(addr, span, false).is_some() {
                return Err(err::ERROR_NOACCESS);
            }
        }
        let unit = (addr as *const u16).read_unaligned();
        if unit == 0 {
            return Ok(out);
        }
        out.push(unit);
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

unsafe fn read_ansi_bytes_checked(ptr: usize, max_bytes: usize) -> Result<Vec<u8>, u32> {
    if ptr <= u16::MAX as usize {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let limit = crate::heap::size(ptr as *mut _).unwrap_or(usize::MAX);
    let mut checked = ptr;
    let mut out = Vec::new();
    for off in 0..max_bytes {
        if off.checked_add(1).ok_or(err::ERROR_NOACCESS)? > limit {
            return Err(err::ERROR_NOACCESS);
        }
        let addr = ptr.checked_add(off).ok_or(err::ERROR_NOACCESS)?;
        let end = addr.checked_add(1).ok_or(err::ERROR_NOACCESS)?;
        if end > checked {
            let span = (4096 - (addr & 4095)).max(1).min(limit - off);
            checked = addr.checked_add(span).ok_or(err::ERROR_NOACCESS)?;
            if inaccessible(addr, span, false).is_some() {
                return Err(err::ERROR_NOACCESS);
            }
        }
        let byte = *(addr as *const u8);
        if byte == 0 {
            return Ok(out);
        }
        out.push(byte);
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

unsafe fn load_string_resource(h_instance: HINSTANCE, id: u32) -> Option<String> {
    if id == 0 || id > u16::MAX as u32 {
        return None;
    }
    if h_instance.is_null() && crate::try_loader().is_none() {
        return None;
    }
    let saved = last_error();
    let mut buf = [0u16; 512];
    let len = misc::LoadStringW(h_instance, id, buf.as_mut_ptr(), buf.len() as i32);
    set_last_error(saved);
    if len <= 0 {
        return None;
    }
    let used = (len as usize).min(buf.len() - 1);
    Some(String::from_utf16_lossy(&buf[..used]))
}

fn format_sheet_caption(base: Option<String>, dw_flags: u32) -> String {
    let prop_title = (dw_flags & PSH_PROPTITLE) != 0;
    match base {
        Some(text) if prop_title && !text.is_empty() => format!("Properties for {text}"),
        Some(_) if prop_title => "Properties".to_string(),
        Some(text) => text,
        None if prop_title => "Properties".to_string(),
        None => String::new(),
    }
}

unsafe fn resolve_sheet_caption(
    h_instance: HINSTANCE,
    psz_caption: usize,
    dw_flags: u32,
    unicode: bool,
) -> Result<String, u32> {
    if psz_caption == 0 {
        return Ok(format_sheet_caption(None, dw_flags));
    }
    if psz_caption <= u16::MAX as usize {
        let loaded = load_string_resource(h_instance, psz_caption as u32);
        return Ok(format_sheet_caption(loaded, dw_flags));
    }
    let text = if unicode {
        let units = read_wide_units_checked(psz_caption, MAX_TITLE_UNITS)?;
        String::from_utf16_lossy(&units)
    } else {
        let bytes = read_ansi_bytes_checked(psz_caption, MAX_TITLE_UNITS)?;
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(format_sheet_caption(Some(text), dw_flags))
}

// ---------------------------------------------------------------------------
// Bounded DLGTEMPLATE / DLGTEMPLATEEX probe & child-page normalization
// ---------------------------------------------------------------------------

struct ProbeCursor {
    base: *const u8,
    off: usize,
    limit: usize,
    checked: usize,
}

impl ProbeCursor {
    unsafe fn new(base: *const u8, limit: Option<usize>) -> Result<Self, u32> {
        if base.is_null() || (base as usize) <= u16::MAX as usize {
            return Err(err::ERROR_INVALID_DATA);
        }
        if inaccessible(base as usize, 1, false).is_some() {
            return Err(err::ERROR_NOACCESS);
        }
        let mut eff_limit = limit.unwrap_or(usize::MAX);
        if let Some(sz) = crate::heap::size(base.cast_mut().cast()) {
            eff_limit = eff_limit.min(sz);
        }
        if eff_limit == 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(Self {
            base,
            off: 0,
            limit: eff_limit,
            checked: 0,
        })
    }

    unsafe fn check(&mut self, need: usize) -> Result<(), u32> {
        let end = self.off.checked_add(need).ok_or(err::ERROR_INVALID_DATA)?;
        if end > self.limit {
            return Err(err::ERROR_INVALID_DATA);
        }
        if end > self.checked {
            let addr = (self.base as usize)
                .checked_add(self.checked)
                .ok_or(err::ERROR_NOACCESS)?;
            let page = 4096 - (addr & 4095);
            let span = (end - self.checked).max(page).min(self.limit - self.checked);
            if addr.checked_add(span).is_none() || inaccessible(addr, span, false).is_some() {
                return Err(err::ERROR_NOACCESS);
            }
            self.checked += span;
        }
        Ok(())
    }

    unsafe fn skip(&mut self, bytes: usize) -> Result<(), u32> {
        self.check(bytes)?;
        self.off += bytes;
        Ok(())
    }

    unsafe fn read_u16(&mut self) -> Result<u16, u32> {
        self.check(2)?;
        let v = (self.base.add(self.off) as *const u16).read_unaligned();
        self.off += 2;
        Ok(v)
    }

    unsafe fn read_u32(&mut self) -> Result<u32, u32> {
        self.check(4)?;
        let v = (self.base.add(self.off) as *const u32).read_unaligned();
        self.off += 4;
        Ok(v)
    }

    unsafe fn align_dword(&mut self) -> Result<(), u32> {
        let aligned = self.off.checked_add(3).ok_or(err::ERROR_INVALID_DATA)? & !3;
        self.skip(aligned - self.off)
    }

    unsafe fn read_wide_z(&mut self) -> Result<Vec<u16>, u32> {
        let mut out = Vec::new();
        for _ in 0..MAX_TEMPLATE_STR_LEN {
            let u = self.read_u16()?;
            if u == 0 {
                return Ok(out);
            }
            out.push(u);
        }
        Err(err::ERROR_INVALID_DATA)
    }

    unsafe fn skip_sz_or_ord(&mut self) -> Result<(), u32> {
        let first = self.read_u16()?;
        match first {
            0x0000 => Ok(()),
            0xFFFF => {
                let _ = self.read_u16()?;
                Ok(())
            }
            _ => {
                for _ in 1..MAX_TEMPLATE_STR_LEN {
                    if self.read_u16()? == 0 {
                        return Ok(());
                    }
                }
                Err(err::ERROR_INVALID_DATA)
            }
        }
    }
}

struct NormalizedPageTemplate {
    bytes: Vec<u8>,
    cx: i16,
    cy: i16,
    title: String,
}

unsafe fn parse_and_normalize_page_template(
    ptr: *const u8,
    limit: Option<usize>,
) -> Result<NormalizedPageTemplate, u32> {
    let mut cur = ProbeCursor::new(ptr, limit)?;
    let w0 = cur.read_u16()?;
    let w1 = cur.read_u16()?;
    let is_ex = if w1 == 0xFFFF {
        if w0 != 1 {
            return Err(err::ERROR_INVALID_DATA);
        }
        true
    } else {
        false
    };

    let (style, ex_style, cdit, cx, cy) = if is_ex {
        let _help_id = cur.read_u32()?;
        let ex_style = cur.read_u32()?;
        let style = cur.read_u32()?;
        let cdit = cur.read_u16()?;
        let _x = cur.read_u16()?;
        let _y = cur.read_u16()?;
        let cx = cur.read_u16()? as i16;
        let cy = cur.read_u16()? as i16;
        (style, ex_style, cdit, cx, cy)
    } else {
        // Re-read style & ex_style cleanly from offset 0.
        cur.off = 0;
        let style = cur.read_u32()?;
        let ex_style = cur.read_u32()?;
        let cdit = cur.read_u16()?;
        let _x = cur.read_u16()?;
        let _y = cur.read_u16()?;
        let cx = cur.read_u16()? as i16;
        let cy = cur.read_u16()? as i16;
        (style, ex_style, cdit, cx, cy)
    };

    if cdit as usize > MAX_DIALOG_ITEMS {
        return Err(err::ERROR_INVALID_DATA);
    }

    // Menu, class, title
    cur.skip_sz_or_ord()?;
    cur.skip_sz_or_ord()?;
    let title_units = cur.read_wide_z()?;

    // Optional font descriptor
    if (style & DS_SETFONT) != 0 {
        let pt = cur.read_u16()?;
        if pt != 0x7FFF {
            if is_ex {
                cur.skip(4)?; // weight (u16), italic (u8), charset (u8)
            }
            let _ = cur.read_wide_z()?;
        }
    }

    // Items
    for _ in 0..cdit {
        cur.align_dword()?;
        if is_ex {
            cur.skip(24)?;
        } else {
            cur.skip(18)?;
        }
        cur.skip_sz_or_ord()?; // class
        cur.skip_sz_or_ord()?; // title
        let extra = cur.read_u16()? as usize;
        if extra != 0 {
            let payload = if is_ex {
                extra
            } else {
                if extra < 2 {
                    return Err(err::ERROR_INVALID_DATA);
                }
                extra - 2
            };
            cur.skip(payload)?;
        }
    }

    let total_len = cur.off;
    let mut bytes = vec![0u8; total_len];
    std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), total_len);

    // Normalize child-page styles matching Wine propsheet.c PROPSHEET_CreatePage.
    let strip = DS_MODALFRAME
        | ws::CAPTION
        | ws::SYSMENU
        | ws::POPUP
        | ws::DISABLED
        | ws::VISIBLE
        | ws::THICKFRAME;
    let norm_style = (style & !strip) | ws::CHILD | ws::TABSTOP | DS_CONTROL;
    let norm_ex = ex_style | WS_EX_CONTROLPARENT;

    if is_ex {
        bytes[8..12].copy_from_slice(&norm_ex.to_le_bytes());
        bytes[12..16].copy_from_slice(&norm_style.to_le_bytes());
        bytes[18..20].copy_from_slice(&0i16.to_le_bytes());
        bytes[20..22].copy_from_slice(&0i16.to_le_bytes());
    } else {
        bytes[0..4].copy_from_slice(&norm_style.to_le_bytes());
        bytes[4..8].copy_from_slice(&norm_ex.to_le_bytes());
        bytes[10..12].copy_from_slice(&0i16.to_le_bytes());
        bytes[12..14].copy_from_slice(&0i16.to_le_bytes());
    }

    Ok(NormalizedPageTemplate {
        bytes,
        cx,
        cy,
        title: String::from_utf16_lossy(&title_units),
    })
}

// ---------------------------------------------------------------------------
// Property sheet page storage (`CreatePropertySheetPageA/W`, `DestroyPropertySheetPage`)
// ---------------------------------------------------------------------------

struct PropSheetPageRecord {
    unicode: bool,
    // Heap-pinned raw PROPSHEETPAGE bytes (full caller dwSize) passed to WM_INITDIALOG
    // and PSPCB_CREATE/PSPCB_RELEASE. Moving the Box does not move its buffer address.
    raw_psp: Box<[u8]>,
    // Heap-pinned string snapshots referenced by pointers patched into `raw_psp`.
    _title_w: Option<Box<[u16]>>,
    _title_a: Option<Box<[u8]>>,
    _tmpl_w: Option<Box<[u16]>>,
    _tmpl_a: Option<Box<[u8]>>,
}

impl PropSheetPageRecord {
    unsafe fn head(&self) -> PropSheetPageHead {
        read_unaligned(self.raw_psp.as_ptr().cast::<PropSheetPageHead>())
    }
}

fn prop_pages() -> &'static Mutex<HashMap<usize, PropSheetPageRecord>> {
    static P: OnceLock<Mutex<HashMap<usize, PropSheetPageRecord>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_PROP_PAGE: AtomicUsize = AtomicUsize::new(0x5000_0001);

fn alloc_prop_page_handle() -> usize {
    loop {
        let h = NEXT_PROP_PAGE.fetch_add(1, Ordering::Relaxed);
        if h > u16::MAX as usize {
            return h;
        }
    }
}

unsafe fn create_page_impl(psp: *const u8, unicode: bool) -> usize {
    if psp.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(psp as usize, size_of::<u32>(), false) {
        set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    let dw_size = read_unaligned(psp.cast::<u32>()) as usize;
    if !(PROPSHEETPAGE_V1_SIZE..=MAX_PSP_SIZE).contains(&dw_size) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !guest::valid(psp as usize, dw_size, false) {
        set_last_error(err::ERROR_NOACCESS);
        return 0;
    }

    let mut raw_vec = vec![0u8; dw_size];
    std::ptr::copy_nonoverlapping(psp, raw_vec.as_mut_ptr(), dw_size);
    let head = read_unaligned(raw_vec.as_ptr().cast::<PropSheetPageHead>());

    let mut title_w: Option<Box<[u16]>> = None;
    let mut title_a: Option<Box<[u8]>> = None;
    let mut tmpl_w: Option<Box<[u16]>> = None;
    let mut tmpl_a: Option<Box<[u8]>> = None;

    if (head.dw_flags & PSP_USETITLE) != 0 && head.psz_title > u16::MAX as usize {
        if unicode {
            match read_wide_units_checked(head.psz_title, MAX_TITLE_UNITS) {
                Ok(mut units) => {
                    units.push(0);
                    let boxed = units.into_boxed_slice();
                    let ptr = boxed.as_ptr() as usize;
                    raw_vec[0x20..0x28].copy_from_slice(&ptr.to_le_bytes());
                    title_w = Some(boxed);
                }
                Err(code) => {
                    set_last_error(code);
                    return 0;
                }
            }
        } else {
            match read_ansi_bytes_checked(head.psz_title, MAX_TITLE_UNITS) {
                Ok(mut bytes) => {
                    bytes.push(0);
                    let boxed = bytes.into_boxed_slice();
                    let ptr = boxed.as_ptr() as usize;
                    raw_vec[0x20..0x28].copy_from_slice(&ptr.to_le_bytes());
                    title_a = Some(boxed);
                }
                Err(code) => {
                    set_last_error(code);
                    return 0;
                }
            }
        }
    }

    if (head.dw_flags & PSP_DLGINDIRECT) == 0 && head.psz_template > u16::MAX as usize {
        if unicode {
            match read_wide_units_checked(head.psz_template, MAX_TITLE_UNITS) {
                Ok(mut units) => {
                    units.push(0);
                    let boxed = units.into_boxed_slice();
                    let ptr = boxed.as_ptr() as usize;
                    raw_vec[0x10..0x18].copy_from_slice(&ptr.to_le_bytes());
                    tmpl_w = Some(boxed);
                }
                Err(code) => {
                    set_last_error(code);
                    return 0;
                }
            }
        } else {
            match read_ansi_bytes_checked(head.psz_template, MAX_TITLE_UNITS) {
                Ok(mut bytes) => {
                    bytes.push(0);
                    let boxed = bytes.into_boxed_slice();
                    let ptr = boxed.as_ptr() as usize;
                    raw_vec[0x10..0x18].copy_from_slice(&ptr.to_le_bytes());
                    tmpl_a = Some(boxed);
                }
                Err(code) => {
                    set_last_error(code);
                    return 0;
                }
            }
        }
    }

    let record = PropSheetPageRecord {
        unicode,
        raw_psp: raw_vec.into_boxed_slice(),
        _title_w: title_w,
        _title_a: title_a,
        _tmpl_w: tmpl_w,
        _tmpl_a: tmpl_a,
    };

    let h = alloc_prop_page_handle();
    prop_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, record);
    h
}

pub(super) unsafe fn create_page_a(psp: *const u8) -> usize {
    create_page_impl(psp, false)
}

pub(super) unsafe fn create_page_w(psp: *const u8) -> usize {
    create_page_impl(psp, true)
}

pub(super) unsafe fn destroy_page(hpage: usize) -> BOOL {
    if hpage == 0 {
        return FALSE;
    }
    let removed = prop_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hpage)
        .is_some();
    if removed {
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// Sheet tab control subclass (single-page TCM_GETITEMCOUNT/CURSEL/GETITEMA/W)
// ---------------------------------------------------------------------------

fn tab_titles() -> &'static Mutex<HashMap<usize, Vec<u16>>> {
    static T: OnceLock<Mutex<HashMap<usize, Vec<u16>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "win64" fn tab_ctrl_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        TCM_GETITEMCOUNT => 1,
        TCM_GETCURSEL => 0,
        TCM_GETITEMA => {
            if wparam != 0 || lparam == 0 {
                return 0;
            }
            let item_ptr = lparam as *const TcItemA;
            if !guest::valid(item_ptr as usize, size_of::<TcItemA>(), false) {
                set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            let item = read_unaligned(item_ptr);
            if (item.mask & TCIF_TEXT) != 0 && !item.psz_text.is_null() && item.cch_text_max > 0 {
                let max_bytes = item.cch_text_max as usize;
                if !guest::valid(item.psz_text as usize, max_bytes, true) {
                    set_last_error(err::ERROR_NOACCESS);
                    return 0;
                }
                let units = tab_titles()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(hwnd as usize))
                    .cloned()
                    .unwrap_or_default();
                let text = String::from_utf16_lossy(&units);
                let mut copy_len = text.len().min(max_bytes - 1);
                while !text.is_char_boundary(copy_len) {
                    copy_len -= 1;
                }
                std::ptr::copy_nonoverlapping(text.as_ptr(), item.psz_text, copy_len);
                write_unaligned(item.psz_text.add(copy_len), 0);
            }
            1
        }
        TCM_GETITEMW => {
            if wparam != 0 || lparam == 0 {
                return 0;
            }
            let item_ptr = lparam as *const TcItemW;
            if !guest::valid(item_ptr as usize, size_of::<TcItemW>(), false) {
                set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            let item = read_unaligned(item_ptr);
            if (item.mask & TCIF_TEXT) != 0 && !item.psz_text.is_null() && item.cch_text_max > 0 {
                let max_units = item.cch_text_max as usize;
                let byte_len = match max_units.checked_mul(2) {
                    Some(n) => n,
                    None => return 0,
                };
                if !guest::valid(item.psz_text as usize, byte_len, true) {
                    set_last_error(err::ERROR_NOACCESS);
                    return 0;
                }
                let units = tab_titles()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(hwnd as usize))
                    .cloned()
                    .unwrap_or_default();
                let copy_len = units.len().min(max_units - 1);
                for (i, &u) in units[..copy_len].iter().enumerate() {
                    write_unaligned(item.psz_text.add(i), u);
                }
                write_unaligned(item.psz_text.add(copy_len), 0);
            }
            1
        }
        WM_NCDESTROY => {
            tab_titles()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(hwnd as usize));
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => defproc::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Sheet DLGTEMPLATE builder
// ---------------------------------------------------------------------------

fn push_dlg_item_atom(
    words: &mut Vec<u16>,
    style: u32,
    rect: [i16; 4],
    id: u16,
    class_ord: u16,
    text: &str,
) {
    if words.len() & 1 != 0 {
        words.push(0);
    }
    words[4] = words[4].wrapping_add(1);
    let full_style = ws::CHILD | ws::VISIBLE | style;
    words.extend_from_slice(&[
        full_style as u16,
        (full_style >> 16) as u16,
        0,
        0,
        rect[0] as u16,
        rect[1] as u16,
        rect[2] as u16,
        rect[3] as u16,
        id,
        0xFFFF,
        class_ord,
    ]);
    words.extend(to_wide_z(text));
    words.push(0);
}

fn push_dlg_item_class_name(
    words: &mut Vec<u16>,
    style: u32,
    rect: [i16; 4],
    id: u16,
    class_name: &str,
    text: &str,
) {
    if words.len() & 1 != 0 {
        words.push(0);
    }
    words[4] = words[4].wrapping_add(1);
    let full_style = ws::CHILD | ws::VISIBLE | style;
    words.extend_from_slice(&[
        full_style as u16,
        (full_style >> 16) as u16,
        0,
        0,
        rect[0] as u16,
        rect[1] as u16,
        rect[2] as u16,
        rect[3] as u16,
        id,
    ]);
    words.extend(to_wide_z(class_name));
    words.extend(to_wide_z(text));
    words.push(0);
}

fn build_sheet_template(
    caption: &str,
    page_cx: i16,
    page_cy: i16,
    no_apply: bool,
) -> (Vec<u16>, RECT) {
    let content_w = page_cx.clamp(180, 480);
    let content_h = page_cy.clamp(80, 360);
    let tab_x: i16 = 4;
    let tab_y: i16 = 4;
    let tab_w: i16 = content_w + 12;
    let tab_h: i16 = content_h + 22;
    let btn_y: i16 = tab_y + tab_h + 6;
    let sheet_w: i16 = tab_w + 8;
    let sheet_h: i16 = btn_y + 20;

    // Omit WS_VISIBLE so DialogBoxIndirectParamW finishes WM_INITDIALOG before ShowWindow.
    let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_SETFONT;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0, // cdit updated below
        24,
        24,
        sheet_w as u16,
        sheet_h as u16,
        0, // menu
        0, // default dialog class
    ];
    words.extend(to_wide_z(caption));
    words.push(8);
    words.extend(to_wide_z("MS Shell Dlg"));

    push_dlg_item_class_name(
        &mut words,
        WS_CLIPSIBLINGS | ws::GROUP | ws::TABSTOP,
        [tab_x, tab_y, tab_w, tab_h],
        IDC_TABCONTROL as u16,
        "SysTabControl32",
        "",
    );

    let ok_x = if no_apply { sheet_w - 110 } else { sheet_w - 164 };
    let cancel_x = ok_x + 54;
    let apply_x = cancel_x + 54;

    push_dlg_item_atom(
        &mut words,
        ws::TABSTOP | ws::GROUP | controls::BS_DEFPUSHBUTTON,
        [ok_x, btn_y, 50, 14],
        IDOK as u16,
        0x0080,
        "OK",
    );
    push_dlg_item_atom(
        &mut words,
        ws::TABSTOP | controls::BS_PUSHBUTTON,
        [cancel_x, btn_y, 50, 14],
        IDCANCEL as u16,
        0x0080,
        "Cancel",
    );
    if !no_apply {
        push_dlg_item_atom(
            &mut words,
            ws::TABSTOP | ws::DISABLED | controls::BS_PUSHBUTTON,
            [apply_x, btn_y, 50, 14],
            IDC_APPLY_BUTTON as u16,
            0x0080,
            "&Apply",
        );
    }

    // Reserve extra trailing zeroed capacity (2x size) so a guest PSCB_PRECREATE callback
    // inspecting/editing the template buffer sees safe headroom matching Windows/Wine.
    let target_len = words.len() * 2;
    words.resize(target_len, 0);

    let page_area = RECT::new(
        (tab_x + 6) as i32,
        (tab_y + 18) as i32,
        (tab_x + 6 + content_w) as i32,
        (tab_y + 18 + content_h) as i32,
    );
    (words, page_area)
}

// ---------------------------------------------------------------------------
// Modal PropertySheetW session, lifecycle guards, and dialog procedure
// ---------------------------------------------------------------------------

struct ConsumedPageGuard {
    _record: PropSheetPageRecord,
    psp_ptr: usize,
    pfn_callback: usize,
    has_callback: bool,
    released: bool,
}

impl ConsumedPageGuard {
    unsafe fn new(mut record: PropSheetPageRecord) -> Self {
        let head = record.head();
        let psp_ptr = record.raw_psp.as_mut_ptr() as usize;
        let has_callback = (head.dw_flags & PSP_USECALLBACK) != 0 && head.pfn_callback != 0;
        Self {
            _record: record,
            psp_ptr,
            pfn_callback: head.pfn_callback,
            has_callback,
            released: false,
        }
    }

    unsafe fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if self.has_callback
            && valid_callback(self.pfn_callback)
            && misc::can_invoke_guest_hooks_on_this_thread()
        {
            let _ = crate::call_guest8(
                self.pfn_callback,
                0,
                PSPCB_RELEASE as u64,
                self.psp_ptr as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
}

impl Drop for ConsumedPageGuard {
    fn drop(&mut self) {
        unsafe {
            self.release_now();
        }
    }
}

struct SheetSession {
    token: usize,
    hwnd: Cell<HWND>,
    page_hwnd: Cell<HWND>,
    h_instance: HINSTANCE,
    no_apply: bool,
    page_unicode: bool,
    sheet_callback: usize,
    page_h_instance: HINSTANCE,
    page_dlg_proc: usize,
    page_callback: usize,
    page_psp_ptr: usize,
    page_title_units: Vec<u16>,
    page_template: Vec<u8>,
    page_area: Cell<RECT>,
    busy: Cell<bool>,
    ended: Cell<bool>,
    failed: Cell<bool>,
    restart_result: Cell<isize>,
    result: Cell<isize>,
    error: Cell<u32>,
}

static NEXT_SHEET_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_SHEETS: RefCell<Vec<Rc<SheetSession>>> = const { RefCell::new(Vec::new()) };
}

struct SheetStackGuard(usize);

impl Drop for SheetStackGuard {
    fn drop(&mut self) {
        ACTIVE_SHEETS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

struct BusyGuard<'a>(&'a Cell<bool>);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl SheetSession {
    unsafe fn send_page_notify(&self, sheet_hwnd: HWND, code: u32, l_param: LPARAM) -> LRESULT {
        let page_hwnd = self.page_hwnd.get();
        if page_hwnd.is_null() || window::IsWindow(page_hwnd) == FALSE {
            return 0;
        }
        window::SetWindowLongPtrW(page_hwnd, dialog::DWLP_MSGRESULT, 0);
        let notify = PshNotify {
            hdr: NmHdr {
                hwnd_from: sheet_hwnd,
                id_from: 0,
                code,
                _pad0: 0,
            },
            l_param,
        };
        if self.page_unicode {
            message::SendMessageW(
                page_hwnd,
                WM_NOTIFY,
                0,
                &notify as *const PshNotify as LPARAM,
            )
        } else {
            message::SendMessageA(
                page_hwnd,
                WM_NOTIFY,
                0,
                &notify as *const PshNotify as LPARAM,
            )
        }
    }

    unsafe fn apply_page(&self, sheet_hwnd: HWND, is_ok: bool) -> bool {
        if self.ended.get() {
            return false;
        }
        if self.send_page_notify(sheet_hwnd, PSN_KILLACTIVE, 0) != 0 {
            return false;
        }
        if self.ended.get() || window::IsWindow(sheet_hwnd) == FALSE {
            return false;
        }
        let apply_ret = self.send_page_notify(sheet_hwnd, PSN_APPLY, isize::from(is_ok));
        if apply_ret == PSNRET_INVALID || apply_ret == PSNRET_INVALID_NOCHANGEPAGE {
            return false;
        }
        if self.ended.get() || window::IsWindow(sheet_hwnd) == FALSE {
            return false;
        }
        if is_ok {
            let final_ret = match self.restart_result.get() {
                0 => IDOK as isize,
                code => code,
            };
            self.result.set(final_ret);
            self.ended.set(true);
            dialog::EndDialog(sheet_hwnd, final_ret);
        } else {
            let apply_btn = dialog::GetDlgItem(sheet_hwnd, IDC_APPLY_BUTTON);
            if !apply_btn.is_null() {
                window::EnableWindow(apply_btn, FALSE);
            }
            let _ = self.send_page_notify(sheet_hwnd, PSN_SETACTIVE, 0);
        }
        true
    }

    unsafe fn cancel_sheet(&self, sheet_hwnd: HWND, from_close: bool) {
        if self.ended.get() {
            return;
        }
        if self.send_page_notify(sheet_hwnd, PSN_QUERYCANCEL, 0) != 0 {
            return;
        }
        if self.ended.get() || window::IsWindow(sheet_hwnd) == FALSE {
            return;
        }
        let _ = self.send_page_notify(sheet_hwnd, PSN_RESET, isize::from(from_close));
        if self.ended.get() || window::IsWindow(sheet_hwnd) == FALSE {
            return;
        }
        self.result.set(0);
        self.ended.set(true);
        dialog::EndDialog(sheet_hwnd, 0);
    }

    unsafe fn destroy_page_window(&self) {
        let page_hwnd = self.page_hwnd.replace(null_mut());
        if !page_hwnd.is_null() && window::IsWindow(page_hwnd) != FALSE {
            window::DestroyWindow(page_hwnd);
        }
    }
}

unsafe extern "win64" fn sheet_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let session = ACTIVE_SHEETS.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lparam as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get().is_null())
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    if msg == wm::DESTROY {
        session.hwnd.set(null_mut());
        session.destroy_page_window();
        return 0;
    }

    if msg == wm::INITDIALOG {
        session.hwnd.set(hwnd);

        let mut area = session.page_area.get();
        if dialog::MapDialogRect(hwnd, &mut area) != FALSE {
            session.page_area.set(area);
        }

        let tab = dialog::GetDlgItem(hwnd, IDC_TABCONTROL);
        if !tab.is_null() {
            tab_titles()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(tab as usize, session.page_title_units.clone());
            let tab_proc = user32::register_typed_host_wndproc(tab_ctrl_wndproc);
            window::SetWindowLongPtrW(tab, window::GWLP_WNDPROC, tab_proc as isize);
            let mut title_z = session.page_title_units.clone();
            title_z.push(0);
            window::SetWindowTextW(tab, title_z.as_ptr());
        }

        if session.no_apply {
            let apply_btn = dialog::GetDlgItem(hwnd, IDC_APPLY_BUTTON);
            if !apply_btn.is_null() {
                window::EnableWindow(apply_btn, FALSE);
                window::ShowWindow(apply_btn, window::SW_HIDE);
            }
        }

        // 1. Page PSPCB_CREATE callback (returning 0 cancels page creation).
        if session.page_callback != 0 {
            if !valid_callback(session.page_callback)
                || !misc::can_invoke_guest_hooks_on_this_thread()
            {
                session.failed.set(true);
                session.error.set(err::ERROR_INVALID_PARAMETER);
                session.ended.set(true);
                dialog::EndDialog(hwnd, -1);
                return 0;
            }
            let allow = crate::call_guest8(
                session.page_callback,
                0,
                PSPCB_CREATE as u64,
                session.page_psp_ptr as u64,
                0,
                0,
                0,
                0,
                0,
            ) as u32;
            if window::IsWindow(hwnd) == FALSE || session.ended.get() {
                return 0;
            }
            if allow == 0 {
                session.failed.set(true);
                session.ended.set(true);
                dialog::EndDialog(hwnd, -1);
                return 0;
            }
        }

        // 2. Sheet PSCB_INITIALIZED callback.
        if session.sheet_callback != 0 {
            if !valid_callback(session.sheet_callback)
                || !misc::can_invoke_guest_hooks_on_this_thread()
            {
                session.failed.set(true);
                session.error.set(err::ERROR_INVALID_PARAMETER);
                session.ended.set(true);
                dialog::EndDialog(hwnd, -1);
                return 0;
            }
            let _ = crate::call_guest8(
                session.sheet_callback,
                hwnd as u64,
                PSCB_INITIALIZED as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            if window::IsWindow(hwnd) == FALSE || session.ended.get() {
                return 0;
            }
        }

        // 3. Create the child page dialog via user32::dialog infrastructure.
        if session.page_dlg_proc != 0 && !dialog::valid_dialog_proc(session.page_dlg_proc) {
            session.failed.set(true);
            session.error.set(err::ERROR_INVALID_PARAMETER);
            session.ended.set(true);
            dialog::EndDialog(hwnd, -1);
            return 0;
        }
        let page_hwnd = if session.page_unicode {
            dialog::CreateDialogIndirectParamW(
                session.page_h_instance,
                session.page_template.as_ptr(),
                hwnd,
                session.page_dlg_proc,
                session.page_psp_ptr as LPARAM,
            )
        } else {
            dialog::CreateDialogIndirectParamA(
                session.page_h_instance,
                session.page_template.as_ptr(),
                hwnd,
                session.page_dlg_proc,
                session.page_psp_ptr as LPARAM,
            )
        };
        if window::IsWindow(hwnd) == FALSE || session.ended.get() {
            if !page_hwnd.is_null() && window::IsWindow(page_hwnd) != FALSE {
                window::DestroyWindow(page_hwnd);
            }
            return 0;
        }
        if page_hwnd.is_null() || window::IsWindow(page_hwnd) == FALSE {
            session.failed.set(true);
            session.ended.set(true);
            dialog::EndDialog(hwnd, -1);
            return 0;
        }

        let area = session.page_area.get();
        window::MoveWindow(
            page_hwnd,
            area.left,
            area.top,
            area.width().max(40),
            area.height().max(40),
            FALSE,
        );
        session.page_hwnd.set(page_hwnd);
        window::ShowWindow(page_hwnd, window::SW_SHOW);

        // 4. Deliver initial PSN_SETACTIVE to the page.
        let _ = session.send_page_notify(hwnd, PSN_SETACTIVE, 0);
        if window::IsWindow(hwnd) == FALSE || session.ended.get() {
            return 0;
        }

        let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
        if !ok_btn.is_null() {
            input::SetFocus(ok_btn);
            return 0;
        }
        return 1;
    }

    // Reentrancy-safe query / state messages (callable directly from page notifications).
    match msg {
        PSM_GETCURRENTPAGEHWND => {
            let cur = if session.ended.get() {
                null_mut()
            } else {
                session.page_hwnd.get()
            };
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, cur as isize);
            return 1;
        }
        PSM_GETTABCONTROL => {
            let tab = dialog::GetDlgItem(hwnd, IDC_TABCONTROL);
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, tab as isize);
            return 1;
        }
        PSM_HWNDTOINDEX => {
            let page = session.page_hwnd.get();
            let idx = if !page.is_null() && wparam == page as usize {
                0
            } else {
                -1
            };
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, idx);
            return 1;
        }
        PSM_INDEXTOHWND => {
            let page = if wparam == 0 {
                session.page_hwnd.get()
            } else {
                null_mut()
            };
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, page as isize);
            return 1;
        }
        PSM_GETRESULT => {
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, session.result.get());
            return 1;
        }
        PSM_CHANGED => {
            if !session.no_apply {
                let apply_btn = dialog::GetDlgItem(hwnd, IDC_APPLY_BUTTON);
                if !apply_btn.is_null() {
                    window::EnableWindow(apply_btn, TRUE);
                }
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            return 1;
        }
        PSM_UNCHANGED => {
            let apply_btn = dialog::GetDlgItem(hwnd, IDC_APPLY_BUTTON);
            if !apply_btn.is_null() {
                window::EnableWindow(apply_btn, FALSE);
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            return 1;
        }
        PSM_RESTARTWINDOWS => {
            if session.restart_result.get() != ID_PSREBOOTSYSTEM {
                session.restart_result.set(ID_PSRESTARTWINDOWS);
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            return 1;
        }
        PSM_REBOOTSYSTEM => {
            session.restart_result.set(ID_PSREBOOTSYSTEM);
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            return 1;
        }
        PSM_CANCELTOCLOSE => {
            let cancel_btn = dialog::GetDlgItem(hwnd, IDCANCEL);
            if !cancel_btn.is_null() {
                window::EnableWindow(cancel_btn, FALSE);
            }
            let ok_btn = dialog::GetDlgItem(hwnd, IDOK);
            if !ok_btn.is_null() {
                let close_w = to_wide_z("Close");
                window::SetWindowTextW(ok_btn, close_w.as_ptr());
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            return 1;
        }
        PSM_SETTITLEA => {
            match resolve_sheet_caption(session.h_instance, lparam as usize, wparam as u32, false)
            {
                Ok(title) => {
                    let title_w = to_wide_z(&title);
                    window::SetWindowTextW(hwnd, title_w.as_ptr());
                    window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                }
                Err(code) => {
                    set_last_error(code);
                    window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 0);
                }
            }
            return 1;
        }
        PSM_SETTITLEW => {
            match resolve_sheet_caption(session.h_instance, lparam as usize, wparam as u32, true) {
                Ok(title) => {
                    let title_w = to_wide_z(&title);
                    window::SetWindowTextW(hwnd, title_w.as_ptr());
                    window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                }
                Err(code) => {
                    set_last_error(code);
                    window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 0);
                }
            }
            return 1;
        }
        _ => {}
    }

    // Reentrancy guard for action messages that dispatch page notifications.
    if matches!(msg, wm::CLOSE | wm::COMMAND | PSM_APPLY | PSM_PRESSBUTTON) {
        if session.ended.get() {
            return 1;
        }
        if session.busy.replace(true) {
            if matches!(msg, wm::CLOSE | wm::COMMAND | PSM_PRESSBUTTON) {
                let _ = message::PostMessageW(hwnd, msg, wparam, lparam);
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 0);
            return 1;
        }
        let _busy = BusyGuard(&session.busy);

        return match msg {
            wm::CLOSE => {
                session.cancel_sheet(hwnd, true);
                1
            }
            PSM_APPLY => {
                let ok = session.apply_page(hwnd, false);
                window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, isize::from(ok));
                1
            }
            PSM_PRESSBUTTON => {
                match wparam {
                    PSBTN_OK => {
                        let _ = session.apply_page(hwnd, true);
                    }
                    PSBTN_APPLYNOW => {
                        if !session.no_apply {
                            let _ = session.apply_page(hwnd, false);
                        }
                    }
                    PSBTN_CANCEL => {
                        session.cancel_sheet(hwnd, false);
                    }
                    _ => {}
                }
                window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                1
            }
            wm::COMMAND => {
                let id = (wparam & 0xFFFF) as u16;
                let code = ((wparam >> 16) & 0xFFFF) as u16;
                if code == 0 && id == IDOK as u16 {
                    let _ = session.apply_page(hwnd, true);
                    1
                } else if code == 0 && id == IDC_APPLY_BUTTON as u16 {
                    if !session.no_apply {
                        let _ = session.apply_page(hwnd, false);
                    }
                    1
                } else if code == 0 && id == IDCANCEL as u16 {
                    session.cancel_sheet(hwnd, false);
                    1
                } else {
                    let page = session.page_hwnd.get();
                    if !page.is_null() && window::IsWindow(page) != FALSE {
                        if session.page_unicode {
                            let _ = message::SendMessageW(page, wm::COMMAND, wparam, lparam);
                        } else {
                            let _ = message::SendMessageA(page, wm::COMMAND, wparam, lparam);
                        }
                    }
                    1
                }
            }
            _ => 0,
        };
    }

    0
}

// ---------------------------------------------------------------------------
// Public entry points (`PropertySheetA`, `PropertySheetW`)
// ---------------------------------------------------------------------------

unsafe fn load_page_template(
    head: &PropSheetPageHead,
    unicode: bool,
) -> Result<NormalizedPageTemplate, u32> {
    if (head.dw_flags & PSP_DLGINDIRECT) != 0 {
        if head.psz_template == 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        return parse_and_normalize_page_template(head.psz_template as *const u8, None);
    }

    if head.psz_template == 0 {
        return Err(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    if head.h_instance.is_null() && crate::try_loader().is_none() {
        return Err(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    let hres = if unicode {
        FindResourceW(
            head.h_instance,
            head.psz_template as LPCWSTR,
            RT_DIALOG as LPCWSTR,
        )
    } else {
        FindResourceA(
            head.h_instance,
            head.psz_template as LPCSTR,
            RT_DIALOG as LPCSTR,
        )
    };
    if hres.is_null() {
        return Err(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    let sz = SizeofResource(head.h_instance, hres) as usize;
    let hglob = LoadResource(head.h_instance, hres);
    if hglob.is_null() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let ptr = LockResource(hglob) as *const u8;
    if ptr.is_null() || sz == 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    parse_and_normalize_page_template(ptr, Some(sz))
}

unsafe fn resolve_page_title(head: &PropSheetPageHead, unicode: bool, fallback: &str) -> String {
    if (head.dw_flags & PSP_USETITLE) != 0 && head.psz_title != 0 {
        if head.psz_title <= u16::MAX as usize {
            if let Some(loaded) = load_string_resource(head.h_instance, head.psz_title as u32) {
                return loaded;
            }
        } else if unicode {
            if let Ok(units) = read_wide_units_checked(head.psz_title, MAX_TITLE_UNITS) {
                return String::from_utf16_lossy(&units);
            }
        } else if let Ok(bytes) = read_ansi_bytes_checked(head.psz_title, MAX_TITLE_UNITS) {
            return String::from_utf8_lossy(&bytes).into_owned();
        }
    }
    fallback.to_string()
}

unsafe fn property_sheet_impl(lppsh: *const u8, sheet_unicode: bool) -> isize {
    if lppsh.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if !guest::valid(lppsh as usize, size_of::<u32>(), false) {
        set_last_error(err::ERROR_NOACCESS);
        return -1;
    }
    let dw_size = read_unaligned(lppsh.cast::<u32>()) as usize;
    if dw_size != PROPSHEETHEADER_V1_SIZE && dw_size != PROPSHEETHEADER_V2_SIZE {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if !guest::valid(lppsh as usize, dw_size, false) {
        set_last_error(err::ERROR_NOACCESS);
        return -1;
    }

    let hdr = read_unaligned(lppsh.cast::<PropSheetHeaderV1>());

    // Restrict unsupported header flags honestly (modeless, wizards, inline ppsp, etc.).
    if (hdr.dw_flags & !SUPPORTED_PSH_FLAGS) != 0 {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return -1;
    }

    // Validate owner window.
    if !hdr.hwnd_parent.is_null() && window::IsWindow(hdr.hwnd_parent) == FALSE {
        set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return -1;
    }

    // Validate page count, start page, and phpage pointer (strictly one HPROPSHEETPAGE).
    if hdr.n_pages == 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if hdr.n_pages != 1 {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return -1;
    }
    if (hdr.n_start_page as u32) != 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if hdr.phpage == 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if !guest::valid(hdr.phpage, size_of::<usize>(), false) {
        set_last_error(err::ERROR_NOACCESS);
        return -1;
    }
    let hpage = read_unaligned(hdr.phpage as *const usize);
    if hpage == 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }

    // Validate optional sheet callback.
    let sheet_callback = if (hdr.dw_flags & PSH_USECALLBACK) != 0 {
        hdr.pfn_callback
    } else {
        0
    };
    if sheet_callback != 0 && !valid_callback(sheet_callback) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }

    // Resolve sheet caption (textual or resource ID; bad pointer fails cleanly).
    let sheet_caption =
        match resolve_sheet_caption(hdr.h_instance, hdr.psz_caption, hdr.dw_flags, sheet_unicode) {
            Ok(c) => c,
            Err(code) => {
                set_last_error(code);
                return -1;
            }
        };

    // Inspect the HPROPSHEETPAGE under lock before consuming it.
    let (page_unicode, page_head) = {
        let map = prop_pages().lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = map.get(&hpage) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return -1;
        };
        (rec.unicode, rec.head())
    };

    if page_unicode != sheet_unicode {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return -1;
    }
    if (page_head.dw_flags & !SUPPORTED_PSP_FLAGS) != 0 {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return -1;
    }
    if page_head.pfn_dlg_proc != 0 && !dialog::valid_dialog_proc(page_head.pfn_dlg_proc) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    let page_callback = if (page_head.dw_flags & PSP_USECALLBACK) != 0 {
        page_head.pfn_callback
    } else {
        0
    };
    if page_callback != 0 && !valid_callback(page_callback) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }

    // Zero headless auto-acceptance or faux cancellation: refuse modal execution when
    // neither an interactive window station nor an active guest driver/hook is present.
    if !misc::can_invoke_guest_hooks_on_this_thread()
        || (!interactive() && !has_guest_driver(page_head.pfn_dlg_proc, sheet_callback))
    {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return -1;
    }

    // Validate & normalize page dialog template before consuming the handle.
    let normalized = match load_page_template(&page_head, page_unicode) {
        Ok(t) => t,
        Err(code) => {
            set_last_error(code);
            return -1;
        }
    };
    let page_title = resolve_page_title(&page_head, page_unicode, &normalized.title);
    let page_title_units: Vec<u16> = page_title.encode_utf16().collect();

    // Atomically consume the HPROPSHEETPAGE handle BEFORE invoking any guest callback
    // so reentrant DestroyPropertySheetPage or PropertySheetA/W calls cannot double-consume it.
    let consumed_record = {
        let mut map = prop_pages().lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = map.remove(&hpage) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return -1;
        };
        rec
    };
    let mut page_guard = ConsumedPageGuard::new(consumed_record);
    let page_psp_ptr = page_guard.psp_ptr;

    // Ensure SysTabControl32 class is registered before building the sheet dialog.
    super::InitCommonControls();

    let no_apply = (hdr.dw_flags & PSH_NOAPPLYNOW) != 0;
    let (mut sheet_template, page_area) = build_sheet_template(
        &sheet_caption,
        normalized.cx,
        normalized.cy,
        no_apply,
    );

    // Invoke optional PSCB_PRECREATE before dialog creation.
    if sheet_callback != 0 {
        if !valid_callback(sheet_callback) || !misc::can_invoke_guest_hooks_on_this_thread() {
            page_guard.release_now();
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return -1;
        }
        let _ = crate::call_guest8(
            sheet_callback,
            0,
            PSCB_PRECREATE as u64,
            sheet_template.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        );
        // Re-validate owner in case PSCB_PRECREATE destroyed it.
        if !hdr.hwnd_parent.is_null() && window::IsWindow(hdr.hwnd_parent) == FALSE {
            page_guard.release_now();
            set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
            return -1;
        }
    }

    let token = NEXT_SHEET_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(SheetSession {
        token,
        hwnd: Cell::new(null_mut()),
        page_hwnd: Cell::new(null_mut()),
        h_instance: hdr.h_instance,
        no_apply,
        page_unicode,
        sheet_callback,
        page_h_instance: page_head.h_instance,
        page_dlg_proc: page_head.pfn_dlg_proc,
        page_callback,
        page_psp_ptr,
        page_title_units,
        page_template: normalized.bytes,
        page_area: Cell::new(page_area),
        busy: Cell::new(false),
        ended: Cell::new(false),
        failed: Cell::new(false),
        restart_result: Cell::new(0),
        result: Cell::new(0),
        error: Cell::new(0),
    });

    ACTIVE_SHEETS.with(|stack| stack.borrow_mut().push(session.clone()));
    let stack_guard = SheetStackGuard(token);

    let proc_handle = user32::register_typed_host_wndproc(sheet_dialog_proc);
    let dlg_res = if sheet_unicode {
        dialog::DialogBoxIndirectParamW(
            null_mut(),
            sheet_template.as_ptr().cast(),
            hdr.hwnd_parent,
            proc_handle,
            token as LPARAM,
        )
    } else {
        dialog::DialogBoxIndirectParamA(
            null_mut(),
            sheet_template.as_ptr().cast(),
            hdr.hwnd_parent,
            proc_handle,
            token as LPARAM,
        )
    };

    drop(stack_guard);
    session.destroy_page_window();
    // Run PSPCB_RELEASE strictly after dialog & page windows are destroyed and locks released.
    page_guard.release_now();

    let session_err = session.error.get();
    if session_err != 0 {
        set_last_error(session_err);
        return -1;
    }
    if session.failed.get() || dlg_res == -1 {
        return -1;
    }
    session.result.get()
}

pub(super) unsafe fn property_sheet_a(lppsh: *const u8) -> isize {
    property_sheet_impl(lppsh, false)
}

pub(super) unsafe fn property_sheet_w(lppsh: *const u8) -> isize {
    property_sheet_impl(lppsh, true)
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_EXECUTE_READ, PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::comctl32_v6::{
        CreatePropertySheetPageA, CreatePropertySheetPageW, DestroyPropertySheetPage,
        PropertySheetA, PropertySheetW,
    };
    use std::ffi::c_void;
    use std::sync::atomic::AtomicU32;

    const GUARD_STRIDE: usize = 0x4000;

    fn build_minimal_page_template(title: &str) -> Vec<u16> {
        // Standard DLGTEMPLATE with WS_POPUP | WS_CAPTION (must be normalized to WS_CHILD).
        let style = ws::POPUP | ws::CAPTION | ws::VISIBLE;
        let mut words = vec![
            style as u16,
            (style >> 16) as u16,
            0,
            0,
            1, // 1 static control
            10,
            10,
            200,
            90,
            0, // menu
            0, // class
        ];
        words.extend(to_wide_z(title));
        if words.len() & 1 != 0 {
            words.push(0);
        }
        let item_style = ws::CHILD | ws::VISIBLE;
        words.extend_from_slice(&[
            item_style as u16,
            (item_style >> 16) as u16,
            0,
            0,
            8,
            8,
            120,
            12,
            1001,
            0xFFFF,
            0x0082, // Static
        ]);
        words.extend(to_wide_z("Zone Info"));
        words.push(0);
        words
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct TestPspExtended {
        head: PropSheetPageHead,
        psz_header_title: usize,
        psz_header_sub_title: usize,
        h_act_ctx: usize,
        hbm_header: usize,
        custom_tag: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct TestPshV2 {
        v1: PropSheetHeaderV1,
        hbm_watermark: usize,
        hpl_watermark: usize,
        hbm_header: usize,
    }
    const _: () = assert!(size_of::<TestPshV2>() == PROPSHEETHEADER_V2_SIZE);

    static EVENTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    fn events() -> &'static Mutex<Vec<String>> {
        EVENTS.get_or_init(|| Mutex::new(Vec::new()))
    }
    fn push_event(s: &str) {
        events()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(s.to_string());
    }

    static MODE: AtomicU32 = AtomicU32::new(0);
    static SETACTIVE_COUNT: AtomicU32 = AtomicU32::new(0);
    static KILL_COUNT: AtomicU32 = AtomicU32::new(0);
    static APPLY_COUNT: AtomicU32 = AtomicU32::new(0);
    static QUERYCANCEL_COUNT: AtomicU32 = AtomicU32::new(0);
    static TRACKED_HPAGE: AtomicUsize = AtomicUsize::new(0);
    static NESTED_INNER_RET: AtomicUsize = AtomicUsize::new(0);
    static REVOKE_CB_ADDR: AtomicUsize = AtomicUsize::new(0);

    fn reset_test_state(mode: u32) {
        events().lock().unwrap_or_else(|e| e.into_inner()).clear();
        MODE.store(mode, Ordering::SeqCst);
        SETACTIVE_COUNT.store(0, Ordering::SeqCst);
        KILL_COUNT.store(0, Ordering::SeqCst);
        APPLY_COUNT.store(0, Ordering::SeqCst);
        QUERYCANCEL_COUNT.store(0, Ordering::SeqCst);
        TRACKED_HPAGE.store(0, Ordering::SeqCst);
        NESTED_INNER_RET.store(0, Ordering::SeqCst);
        REVOKE_CB_ADDR.store(0, Ordering::SeqCst);
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(got.max(0) as usize).min(len as usize)])
    }

    unsafe fn read_window_text_a(hwnd: HWND) -> String {
        let mut buf = [0u8; 256];
        let got = window::GetWindowTextA(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let used = (got.max(0) as usize).min(buf.len() - 1);
        String::from_utf8_lossy(&buf[..used]).into_owned()
    }

    unsafe extern "win64" fn test_sheet_cb(hwnd: HWND, msg: u32, lparam: LPARAM) -> i32 {
        match msg {
            PSCB_PRECREATE => {
                assert_ne!(lparam, 0);
                push_event("PSCB_PRECREATE");
            }
            PSCB_INITIALIZED => {
                assert!(!hwnd.is_null());
                push_event(&format!("PSCB_INITIALIZED:{}", read_window_text(hwnd)));
            }
            _ => {}
        }
        0
    }

    unsafe extern "win64" fn test_page_cb(_hwnd: HWND, msg: u32, ppsp: *mut u8) -> u32 {
        assert!(!ppsp.is_null());
        let ext = read_unaligned(ppsp.cast::<TestPspExtended>());
        assert_eq!(ext.custom_tag, 0xCAFE_2880_1234_5678);
        match msg {
            PSPCB_CREATE => {
                // Handle is already consumed before PSPCB_CREATE runs.
                let h = TRACKED_HPAGE.load(Ordering::SeqCst);
                if h != 0 {
                    assert_eq!(DestroyPropertySheetPage(h), FALSE);
                }
                push_event("PSPCB_CREATE");
                if MODE.load(Ordering::SeqCst) == 5 {
                    return 0; // veto creation
                }
                1
            }
            PSPCB_RELEASE => {
                push_event("PSPCB_RELEASE");
                1
            }
            _ => 1,
        }
    }

    unsafe extern "win64" fn test_inner_dlg_proc(
        _hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::INITDIALOG => {
                let psp = read_unaligned(lparam as *const PropSheetPageHead);
                assert_eq!(psp.l_param, 0x2222);
                push_event("INNER_INIT");
                1
            }
            WM_NOTIFY => {
                let notify = read_unaligned(lparam as *const PshNotify);
                match notify.hdr.code {
                    PSN_SETACTIVE => {
                        push_event("INNER_SETACTIVE");
                        let _ = message::PostMessageW(
                            notify.hdr.hwnd_from,
                            PSM_PRESSBUTTON,
                            PSBTN_OK,
                            0,
                        );
                        1
                    }
                    PSN_KILLACTIVE => {
                        push_event("INNER_KILLACTIVE");
                        0
                    }
                    PSN_APPLY => {
                        push_event(&format!("INNER_APPLY:{}", notify.l_param));
                        1
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    unsafe extern "win64" fn test_page_dlg_proc(
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mode = MODE.load(Ordering::SeqCst);
        match msg {
            wm::INITDIALOG => {
                let ext = read_unaligned(lparam as *const TestPspExtended);
                assert_eq!(ext.head.l_param, 0x1111_2222);
                assert_eq!(ext.custom_tag, 0xCAFE_2880_1234_5678);
                let title = if ext.head.psz_title > u16::MAX as usize {
                    String::from_utf16_lossy(
                        &read_wide_units_checked(ext.head.psz_title, 256).unwrap(),
                    )
                } else {
                    String::new()
                };
                let sheet = window::GetParent(hwnd);
                let tab = message::SendMessageW(sheet, PSM_GETTABCONTROL, 0, 0) as HWND;
                let mut tab_buf = [0u16; 64];
                let mut tci = TcItemW {
                    mask: TCIF_TEXT,
                    dw_state: 0,
                    dw_state_mask: 0,
                    _pad0: 0,
                    psz_text: tab_buf.as_mut_ptr(),
                    cch_text_max: tab_buf.len() as i32,
                    i_image: 0,
                    l_param: 0,
                };
                assert_eq!(
                    message::SendMessageW(tab, TCM_GETITEMW, 0, &mut tci as *mut TcItemW as LPARAM),
                    1
                );
                assert_eq!(message::SendMessageW(tab, TCM_GETITEMCOUNT, 0, 0), 1);
                assert_eq!(message::SendMessageW(tab, TCM_GETCURSEL, 0, 0), 0);
                let tab_text = String::from_utf16_lossy(
                    &tab_buf[..tab_buf.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                push_event(&format!(
                    "INIT:{}:{}:{}",
                    read_window_text(sheet),
                    title,
                    tab_text
                ));
                1
            }
            wm::DESTROY => {
                push_event("PAGE_DESTROY");
                0
            }
            WM_NOTIFY => {
                let notify = read_unaligned(lparam as *const PshNotify);
                let sheet = notify.hdr.hwnd_from;
                match notify.hdr.code {
                    PSN_SETACTIVE => {
                        let sa = SETACTIVE_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_SETACTIVE:{sa}"));
                        assert_eq!(
                            message::SendMessageW(sheet, PSM_GETCURRENTPAGEHWND, 0, 0) as HWND,
                            hwnd
                        );
                        assert_eq!(
                            message::SendMessageW(sheet, PSM_HWNDTOINDEX, hwnd as WPARAM, 0),
                            0
                        );
                        assert_eq!(
                            message::SendMessageW(sheet, PSM_INDEXTOHWND, 0, 0) as HWND,
                            hwnd
                        );

                        match (mode, sa) {
                            (1, 0) => {
                                let _ = message::SendMessageW(sheet, PSM_CHANGED, hwnd as WPARAM, 0);
                                let _ = message::PostMessageW(
                                    sheet,
                                    PSM_PRESSBUTTON,
                                    PSBTN_APPLYNOW,
                                    0,
                                );
                            }
                            (1, 1) => {
                                let _ = message::PostMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (2, 0) => {
                                let _ =
                                    message::PostMessageW(sheet, wm::COMMAND, IDCANCEL as WPARAM, 0);
                            }
                            (3, 0) => {
                                let _ = message::PostMessageW(sheet, wm::CLOSE, 0, 0);
                            }
                            (4, 0) => {
                                let _ = message::SendMessageW(sheet, PSM_RESTARTWINDOWS, 0, 0);
                                let _ = message::PostMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (6, 0) => {
                                // Nested modal PropertySheetW reentrancy!
                                let inner_tmpl = build_minimal_page_template("Inner Page");
                                let inner_proc =
                                    user32::register_typed_host_wndproc(test_inner_dlg_proc);
                                let inner_psp = PropSheetPageHead {
                                    dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                                    dw_flags: PSP_DLGINDIRECT,
                                    h_instance: null_mut(),
                                    psz_template: inner_tmpl.as_ptr() as usize,
                                    psz_icon: 0,
                                    psz_title: 0,
                                    pfn_dlg_proc: inner_proc,
                                    l_param: 0x2222,
                                    pfn_callback: 0,
                                    pc_ref_parent: 0,
                                };
                                let h_inner = CreatePropertySheetPageW(
                                    &inner_psp as *const _ as *const u8,
                                );
                                assert_ne!(h_inner, 0);
                                let mut inner_pages = [h_inner];
                                let inner_cap = to_wide_z("Inner");
                                let inner_psh = PropSheetHeaderV1 {
                                    dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                                    dw_flags: PSH_PROPTITLE | PSH_NOAPPLYNOW,
                                    hwnd_parent: sheet,
                                    h_instance: null_mut(),
                                    h_icon: 0,
                                    psz_caption: inner_cap.as_ptr() as usize,
                                    n_pages: 1,
                                    _pad_pages: 0,
                                    n_start_page: 0,
                                    phpage: inner_pages.as_mut_ptr() as usize,
                                    pfn_callback: 0,
                                };
                                let inner_ret = PropertySheetW(
                                    &inner_psh as *const _ as *const u8,
                                );
                                NESTED_INNER_RET.store(inner_ret as usize, Ordering::SeqCst);
                                assert_eq!(DestroyPropertySheetPage(h_inner), FALSE);
                                let _ = message::PostMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (7, 0) => {
                                let _ = message::PostMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            _ => {}
                        }
                        1
                    }
                    PSN_KILLACTIVE => {
                        let k = KILL_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_KILLACTIVE:{k}"));
                        if mode == 1 && k == 1 {
                            // Veto OK #1 via PSN_KILLACTIVE, then retry OK #2.
                            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                            let _ = message::PostMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            return 1;
                        }
                        0
                    }
                    PSN_APPLY => {
                        let a = APPLY_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_APPLY:{}:{a}", notify.l_param));
                        if mode == 1 && notify.l_param == 1 && a == 1 {
                            // Reentrant WM_COMMAND(IDOK) during busy PSN_APPLY defers to OK #3.
                            let _ = message::SendMessageW(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            window::SetWindowLongPtrW(
                                hwnd,
                                dialog::DWLP_MSGRESULT,
                                PSNRET_INVALID,
                            );
                            return 1;
                        }
                        window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 0);
                        1
                    }
                    PSN_QUERYCANCEL => {
                        let q = QUERYCANCEL_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_QUERYCANCEL:{q}"));
                        if mode == 2 && q == 0 {
                            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                            let _ =
                                message::PostMessageW(sheet, PSM_PRESSBUTTON, PSBTN_CANCEL, 0);
                            return 1;
                        }
                        0
                    }
                    PSN_RESET => {
                        push_event(&format!("PSN_RESET:{}", notify.l_param));
                        1
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    unsafe fn make_test_page(tmpl: &[u16], title: &str, with_cb: bool) -> usize {
        let dlg_proc = user32::register_typed_host_wndproc(test_page_dlg_proc);
        let cb_va = if with_cb {
            let va = test_page_cb as *const () as usize;
            crate::register_native_va(va as u64, va);
            va
        } else {
            0
        };
        let mut title_buf = to_wide_z(title);
        let ext = TestPspExtended {
            head: PropSheetPageHead {
                dw_size: size_of::<TestPspExtended>() as u32,
                dw_flags: PSP_DLGINDIRECT
                    | PSP_USETITLE
                    | if with_cb { PSP_USECALLBACK } else { 0 },
                h_instance: null_mut(),
                psz_template: tmpl.as_ptr() as usize,
                psz_icon: 0,
                psz_title: title_buf.as_ptr() as usize,
                pfn_dlg_proc: dlg_proc,
                l_param: 0x1111_2222,
                pfn_callback: cb_va,
                pc_ref_parent: 0,
            },
            psz_header_title: 0,
            psz_header_sub_title: 0,
            h_act_ctx: 0,
            hbm_header: 0,
            custom_tag: 0xCAFE_2880_1234_5678,
        };
        let h = CreatePropertySheetPageW(&ext as *const _ as *const u8);
        // Overwrite caller's title buffer immediately to prove CreatePropertySheetPageW snapshotted it.
        for u in &mut title_buf {
            *u = b'X' as u16;
        }
        h
    }

    #[test]
    fn modal_propertysheetw_ok_apply_vetoes_callbacks_and_consumed_handle() {
        unsafe {
            reset_test_state(1);

            let tmpl = build_minimal_page_template("Template Fallback");
            let hpage = make_test_page(&tmpl, "Zones Tab", true);
            assert_ne!(hpage, 0);
            TRACKED_HPAGE.store(hpage, Ordering::SeqCst);

            let sheet_cb_va = test_sheet_cb as *const () as usize;
            crate::register_native_va(sheet_cb_va as u64, sheet_cb_va);

            // Place caption, phpage, and header at odd byte offsets to prove unaligned safety.
            let cap_w = to_wide_z("Security");
            let mut odd_cap = vec![0x5Au8; cap_w.len() * 2 + 3];
            for (i, &u) in cap_w.iter().enumerate() {
                odd_cap[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut odd_pages = [0xAAu8; size_of::<usize>() + 3];
            odd_pages[1..1 + size_of::<usize>()].copy_from_slice(&hpage.to_le_bytes());

            let psh = TestPshV2 {
                v1: PropSheetHeaderV1 {
                    dw_size: PROPSHEETHEADER_V2_SIZE as u32,
                    dw_flags: PSH_PROPTITLE | PSH_USECALLBACK,
                    hwnd_parent: null_mut(),
                    h_instance: null_mut(),
                    h_icon: 0,
                    psz_caption: odd_cap.as_ptr().add(1) as usize,
                    n_pages: 1,
                    _pad_pages: 0,
                    n_start_page: 0,
                    phpage: odd_pages.as_ptr().add(1) as usize,
                    pfn_callback: sheet_cb_va,
                },
                hbm_watermark: 0,
                hpl_watermark: 0,
                hbm_header: 0,
            };
            let mut odd_psh = vec![0x33u8; size_of::<TestPshV2>() + 3];
            std::ptr::copy_nonoverlapping(
                &psh as *const _ as *const u8,
                odd_psh.as_mut_ptr().add(1),
                size_of::<TestPshV2>(),
            );

            let ret = PropertySheetW(odd_psh.as_ptr().add(1));
            assert_eq!(ret, IDOK as isize);
            assert_eq!(DestroyPropertySheetPage(hpage), FALSE);
            TRACKED_HPAGE.store(0, Ordering::SeqCst);

            let log = events().lock().unwrap().clone();
            assert_eq!(
                log,
                vec![
                    "PSCB_PRECREATE",
                    "PSPCB_CREATE",
                    "PSCB_INITIALIZED:Properties for Security",
                    "INIT:Properties for Security:Zones Tab:Zones Tab",
                    "PSN_SETACTIVE:0",
                    "PSN_KILLACTIVE:0",
                    "PSN_APPLY:0:0",
                    "PSN_SETACTIVE:1",
                    "PSN_KILLACTIVE:1",
                    "PSN_KILLACTIVE:2",
                    "PSN_APPLY:1:1",
                    "PSN_KILLACTIVE:3",
                    "PSN_APPLY:1:2",
                    "PAGE_DESTROY",
                    "PSPCB_RELEASE",
                ]
            );
        }
    }

    #[test]
    fn modal_propertysheetw_cancel_close_restart_veto_nested_and_resource_fallback() {
        unsafe {
            let tmpl = build_minimal_page_template("Fallback Title");

            // 1. Cancel with PSN_QUERYCANCEL veto, then accept -> returns 0, PSN_RESET(0).
            reset_test_state(2);
            let h1 = make_test_page(&tmpl, "Cancel Page", true);
            TRACKED_HPAGE.store(h1, Ordering::SeqCst);
            let mut pages = [h1];
            let psh = PropSheetHeaderV1 {
                dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                dw_flags: 0,
                hwnd_parent: null_mut(),
                h_instance: null_mut(),
                h_icon: 0,
                psz_caption: 0,
                n_pages: 1,
                _pad_pages: 0,
                n_start_page: 0,
                phpage: pages.as_mut_ptr() as usize,
                pfn_callback: 0,
            };
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), 0);
            assert_eq!(DestroyPropertySheetPage(h1), FALSE);
            let log = events().lock().unwrap().clone();
            assert!(log.iter().any(|e| e == "PSN_QUERYCANCEL:0"));
            assert!(log.iter().any(|e| e == "PSN_QUERYCANCEL:1"));
            assert!(log.iter().any(|e| e == "PSN_RESET:0"));
            assert_eq!(log.last().map(String::as_str), Some("PSPCB_RELEASE"));

            // 2. WM_CLOSE -> PSN_RESET(1) and returns 0.
            reset_test_state(3);
            let h2 = make_test_page(&tmpl, "Close Page", false);
            pages[0] = h2;
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), 0);
            assert_eq!(DestroyPropertySheetPage(h2), FALSE);
            assert!(events().lock().unwrap().iter().any(|e| e == "PSN_RESET:1"));

            // 3. PSM_RESTARTWINDOWS -> OK returns ID_PSRESTARTWINDOWS (2).
            reset_test_state(4);
            let h3 = make_test_page(&tmpl, "Restart Page", false);
            pages[0] = h3;
            assert_eq!(
                PropertySheetW(&psh as *const _ as *const u8),
                ID_PSRESTARTWINDOWS
            );
            assert_eq!(DestroyPropertySheetPage(h3), FALSE);

            // 4. PSPCB_CREATE veto returns -1, consumes handle, still calls PSPCB_RELEASE.
            reset_test_state(5);
            let h4 = make_test_page(&tmpl, "Veto Page", true);
            TRACKED_HPAGE.store(h4, Ordering::SeqCst);
            pages[0] = h4;
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), -1);
            assert_eq!(DestroyPropertySheetPage(h4), FALSE);
            assert_eq!(
                *events().lock().unwrap(),
                vec!["PSPCB_CREATE", "PSPCB_RELEASE"]
            );

            // 5. Nested modal PropertySheetW reentrancy.
            reset_test_state(6);
            let h5 = make_test_page(&tmpl, "Outer Page", true);
            TRACKED_HPAGE.store(h5, Ordering::SeqCst);
            pages[0] = h5;
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), IDOK as isize);
            assert_eq!(NESTED_INNER_RET.load(Ordering::SeqCst), IDOK as usize);
            assert_eq!(DestroyPropertySheetPage(h5), FALSE);
            let log = events().lock().unwrap().clone();
            assert!(log.iter().any(|e| e == "INNER_INIT"));
            assert!(log.iter().any(|e| e == "INNER_APPLY:1"));
            assert_eq!(log.last().map(String::as_str), Some("PSPCB_RELEASE"));

            // 6. Missing MAKEINTRESOURCEW caption ID (ZoneConfigureW shape) falls back cleanly.
            reset_test_state(7);
            let h6 = make_test_page(&tmpl, "Zone Page", false);
            pages[0] = h6;
            let zone_psh = PropSheetHeaderV1 {
                dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                dw_flags: PSH_PROPTITLE,
                hwnd_parent: null_mut(),
                h_instance: null_mut(),
                h_icon: 0,
                psz_caption: 0x11a,
                n_pages: 1,
                _pad_pages: 0,
                n_start_page: 0,
                phpage: pages.as_mut_ptr() as usize,
                pfn_callback: 0,
            };
            assert_eq!(
                PropertySheetW(&zone_psh as *const _ as *const u8),
                IDOK as isize
            );
            assert!(events()
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "INIT:Properties:Zone Page:Zone Page"));
            assert_eq!(DestroyPropertySheetPage(h6), FALSE);
        }
    }

    #[test]
    fn propertysheetw_validation_guard_pages_headless_and_unsupported_cases() {
        unsafe {
            let tmpl = build_minimal_page_template("Check");
            let dlg_proc = user32::register_typed_host_wndproc(test_page_dlg_proc);

            // PropertySheetA validates NULL, bad dwSize, and zero nPages cleanly.
            assert_eq!(PropertySheetA(std::ptr::null()), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let bad_size = [40u8; 64];
            assert_eq!(PropertySheetA(bad_size.as_ptr()), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let mut dummy_psh = [0u8; PROPSHEETHEADER_V2_SIZE];
            dummy_psh[0..4].copy_from_slice(&(PROPSHEETHEADER_V2_SIZE as u32).to_le_bytes());
            set_last_error(0);
            assert_eq!(PropertySheetA(dummy_psh.as_ptr()), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // NULL and bad dwSize rejected for PropertySheetW.
            assert_eq!(PropertySheetW(std::ptr::null()), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(PropertySheetW(bad_size.as_ptr()), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Headless page with pfnDlgProc == 0 and no hooks/callback fails honestly.
            let headless_psp = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: PSP_DLGINDIRECT,
                h_instance: null_mut(),
                psz_template: tmpl.as_ptr() as usize,
                psz_icon: 0,
                psz_title: 0,
                pfn_dlg_proc: 0,
                l_param: 0,
                pfn_callback: 0,
                pc_ref_parent: 0,
            };
            let h_headless = CreatePropertySheetPageW(&headless_psp as *const _ as *const u8);
            assert_ne!(h_headless, 0);
            let mut pages = [h_headless];
            let psh = PropSheetHeaderV1 {
                dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                dw_flags: 0,
                hwnd_parent: null_mut(),
                h_instance: null_mut(),
                h_icon: 0,
                psz_caption: 0,
                n_pages: 1,
                _pad_pages: 0,
                n_start_page: 0,
                phpage: pages.as_mut_ptr() as usize,
                pfn_callback: 0,
            };
            set_last_error(0);
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), -1);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            // Pre-flight failure does not leak/consume handle.
            assert_eq!(DestroyPropertySheetPage(h_headless), TRUE);

            // Unsupported PSH flags, nPages != 1, ANSI page, invalid callback, invalid owner.
            let h_valid = make_test_page(&tmpl, "Valid", false);
            pages[0] = h_valid;

            let mut psh_bad = psh;
            psh_bad.dw_flags = 0x0400; // PSH_MODELESS
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.dw_flags = 0x0008; // PSH_PROPSHEETPAGE
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.n_pages = 2;
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.hwnd_parent = 0xDEAD_BEEFusize as HWND;
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            psh_bad = psh;
            psh_bad.dw_flags = PSH_USECALLBACK;
            psh_bad.pfn_callback = 0x1234_5678; // invalid callback address
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Bogus handle rejected with ERROR_INVALID_HANDLE.
            let mut bogus = [0x50FF_9999usize];
            psh_bad = psh;
            psh_bad.phpage = bogus.as_mut_ptr() as usize;
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DestroyPropertySheetPage(h_valid), TRUE);

            // ANSI page rejected honestly by PropertySheetW.
            let ansi_psp = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: PSP_DLGINDIRECT,
                h_instance: null_mut(),
                psz_template: tmpl.as_ptr() as usize,
                psz_icon: 0,
                psz_title: 0,
                pfn_dlg_proc: dlg_proc,
                l_param: 0,
                pfn_callback: 0,
                pc_ref_parent: 0,
            };
            let h_ansi = CreatePropertySheetPageA(&ansi_psp as *const _ as *const u8);
            assert_ne!(h_ansi, 0);
            pages[0] = h_ansi;
            assert_eq!(PropertySheetW(&psh as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(DestroyPropertySheetPage(h_ansi), TRUE);

            // Guard-page straddling tests (0x4000 stride on Apple Silicon).
            let mem = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!mem.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    mem.add(GUARD_STRIDE) as *mut c_void,
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );

            // Header straddling into guard page.
            let straddle_psh = mem.add(GUARD_STRIDE - 16);
            std::ptr::copy_nonoverlapping(
                &(PROPSHEETHEADER_V1_SIZE as u32).to_le_bytes()[0],
                straddle_psh,
                4,
            );
            assert_eq!(PropertySheetW(straddle_psh), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // Caption straddling into guard page.
            let h_guard = make_test_page(&tmpl, "Guard", false);
            pages[0] = h_guard;
            let straddle_cap = mem.add(GUARD_STRIDE - 2);
            write_unaligned(straddle_cap.cast::<u16>(), b'A' as u16);
            psh_bad = psh;
            psh_bad.psz_caption = straddle_cap as usize;
            assert_eq!(PropertySheetW(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(DestroyPropertySheetPage(h_guard), TRUE);

            // Indirect template straddling into guard page.
            let straddle_tmpl = mem.add(GUARD_STRIDE - 8);
            std::ptr::write_bytes(straddle_tmpl, 0, 8);
            let bad_tmpl_psp = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: PSP_DLGINDIRECT,
                h_instance: null_mut(),
                psz_template: straddle_tmpl as usize,
                psz_icon: 0,
                psz_title: 0,
                pfn_dlg_proc: dlg_proc,
                l_param: 0,
                pfn_callback: 0,
                pc_ref_parent: 0,
            };
            let h_bad_tmpl = CreatePropertySheetPageW(&bad_tmpl_psp as *const _ as *const u8);
            assert_ne!(h_bad_tmpl, 0);
            pages[0] = h_bad_tmpl;
            let bad_sheet = PropSheetHeaderV1 { phpage: pages.as_ptr() as usize, ..psh };
            assert_eq!(PropertySheetW(&bad_sheet as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(DestroyPropertySheetPage(h_bad_tmpl), TRUE);

            // Unterminated PSP_USETITLE straddling into guard page rejected at CreatePropertySheetPageW.
            // Re-write a non-NUL UTF-16 unit after straddle_tmpl zeroed the preceding 8 bytes.
            write_unaligned(straddle_cap.cast::<u16>(), b'A' as u16);
            let bad_title_psp = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: PSP_DLGINDIRECT | PSP_USETITLE,
                h_instance: null_mut(),
                psz_template: tmpl.as_ptr() as usize,
                psz_icon: 0,
                psz_title: straddle_cap as usize,
                pfn_dlg_proc: dlg_proc,
                l_param: 0,
                pfn_callback: 0,
                pc_ref_parent: 0,
            };
            assert_eq!(
                CreatePropertySheetPageW(&bad_title_psp as *const _ as *const u8),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // ANSI validation, mixed W-page rejection, headless rejection, and guard-page checks.
            let h_headless_a = CreatePropertySheetPageA(&headless_psp as *const _ as *const u8);
            assert_ne!(h_headless_a, 0);
            pages[0] = h_headless_a;
            set_last_error(0);
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), -1);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(DestroyPropertySheetPage(h_headless_a), TRUE);

            let h_wide_for_a = make_test_page(&tmpl, "WideForA", false);
            assert_ne!(h_wide_for_a, 0);
            pages[0] = h_wide_for_a;
            set_last_error(0);
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(DestroyPropertySheetPage(h_wide_for_a), TRUE);

            let h_ansi_chk = CreatePropertySheetPageA(&ansi_psp as *const _ as *const u8);
            assert_ne!(h_ansi_chk, 0);
            pages[0] = h_ansi_chk;

            psh_bad = psh;
            psh_bad.dw_flags = 0x0400; // PSH_MODELESS
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.dw_flags = 0x0008; // PSH_PROPSHEETPAGE
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.dw_flags = 0x0020; // PSH_WIZARD
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.n_pages = 2;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            psh_bad = psh;
            psh_bad.n_start_page = 1;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            psh_bad = psh;
            psh_bad.hwnd_parent = 0xDEAD_BEEFusize as HWND;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            psh_bad = psh;
            psh_bad.dw_flags = PSH_USECALLBACK;
            psh_bad.pfn_callback = 0x1234_5678;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            psh_bad = psh;
            psh_bad.phpage = bogus.as_mut_ptr() as usize;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(PropertySheetA(straddle_psh), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            let straddle_ansi = mem.add(GUARD_STRIDE - 1);
            *straddle_ansi = b'Q';
            psh_bad = psh;
            psh_bad.psz_caption = straddle_ansi as usize;
            assert_eq!(PropertySheetA(&psh_bad as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(DestroyPropertySheetPage(h_ansi_chk), TRUE);

            // Unterminated ANSI PSP_USETITLE & pszTemplate resource name straddling into guard page.
            let bad_title_psp_a = PropSheetPageHead {
                psz_title: straddle_ansi as usize,
                ..bad_title_psp
            };
            assert_eq!(
                CreatePropertySheetPageA(&bad_title_psp_a as *const _ as *const u8),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            let bad_tmpl_name_psp_a = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: 0,
                h_instance: null_mut(),
                psz_template: straddle_ansi as usize,
                psz_icon: 0,
                psz_title: 0,
                pfn_dlg_proc: dlg_proc,
                l_param: 0,
                pfn_callback: 0,
                pc_ref_parent: 0,
            };
            assert_eq!(
                CreatePropertySheetPageA(&bad_tmpl_name_psp_a as *const _ as *const u8),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // Indirect template straddling into guard page rejected by PropertySheetA.
            std::ptr::write_bytes(straddle_tmpl, 0, 8);
            let h_bad_tmpl_a = CreatePropertySheetPageA(&bad_tmpl_psp as *const _ as *const u8);
            assert_ne!(h_bad_tmpl_a, 0);
            pages[0] = h_bad_tmpl_a;
            let bad_sheet_a = PropSheetHeaderV1 { phpage: pages.as_ptr() as usize, ..psh };
            assert_eq!(PropertySheetA(&bad_sheet_a as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(DestroyPropertySheetPage(h_bad_tmpl_a), TRUE);

            assert_eq!(VirtualFree(mem as *mut c_void, 0, MEM_RELEASE), TRUE);
        }
    }

    unsafe extern "win64" fn test_ansi_sheet_cb(hwnd: HWND, msg: u32, lparam: LPARAM) -> i32 {
        match msg {
            PSCB_PRECREATE => {
                assert_ne!(lparam, 0);
                push_event("PSCB_PRECREATE");
                let revoke = REVOKE_CB_ADDR.swap(0, Ordering::SeqCst);
                if revoke != 0 {
                    let mut old = 0u32;
                    assert_eq!(
                        VirtualProtect(revoke as *mut c_void, GUARD_STRIDE, PAGE_NOACCESS, &mut old),
                        TRUE
                    );
                }
            }
            PSCB_INITIALIZED => {
                assert!(!hwnd.is_null());
                assert_eq!(window::IsWindowUnicode(hwnd), FALSE);
                push_event(&format!("PSCB_INITIALIZED:{}", read_window_text_a(hwnd)));
            }
            _ => {}
        }
        0
    }

    unsafe extern "win64" fn test_ansi_page_cb(_hwnd: HWND, msg: u32, ppsp: *mut u8) -> u32 {
        assert!(!ppsp.is_null());
        let ext = read_unaligned(ppsp.cast::<TestPspExtended>());
        assert_eq!(ext.custom_tag, 0xCAFE_2880_1234_5678);
        match msg {
            PSPCB_CREATE => {
                let h = TRACKED_HPAGE.load(Ordering::SeqCst);
                if h != 0 {
                    assert_eq!(DestroyPropertySheetPage(h), FALSE);
                }
                push_event("PSPCB_CREATE");
                if MODE.load(Ordering::SeqCst) == 5 {
                    return 0;
                }
                1
            }
            PSPCB_RELEASE => {
                push_event("PSPCB_RELEASE");
                1
            }
            _ => 1,
        }
    }

    unsafe extern "win64" fn test_ansi_inner_dlg_proc(
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::INITDIALOG => {
                assert_eq!(window::IsWindowUnicode(hwnd), FALSE);
                let psp = read_unaligned(lparam as *const PropSheetPageHead);
                assert_eq!(psp.l_param, 0x3333);
                push_event("INNER_A_INIT");
                1
            }
            WM_NOTIFY => {
                let notify = read_unaligned(lparam as *const PshNotify);
                match notify.hdr.code {
                    PSN_SETACTIVE => {
                        push_event("INNER_A_SETACTIVE");
                        let _ = message::PostMessageA(
                            notify.hdr.hwnd_from,
                            PSM_PRESSBUTTON,
                            PSBTN_OK,
                            0,
                        );
                        1
                    }
                    PSN_KILLACTIVE => {
                        push_event("INNER_A_KILLACTIVE");
                        0
                    }
                    PSN_APPLY => {
                        push_event(&format!("INNER_A_APPLY:{}", notify.l_param));
                        1
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    unsafe extern "win64" fn test_ansi_page_dlg_proc(
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mode = MODE.load(Ordering::SeqCst);
        match msg {
            wm::INITDIALOG => {
                assert_eq!(window::IsWindowUnicode(hwnd), FALSE);
                let ext = read_unaligned(lparam as *const TestPspExtended);
                assert_eq!(ext.head.l_param, 0x2222_3333);
                assert_eq!(ext.custom_tag, 0xCAFE_2880_1234_5678);
                let title = if ext.head.psz_title > u16::MAX as usize {
                    String::from_utf8_lossy(
                        &read_ansi_bytes_checked(ext.head.psz_title, 256).unwrap(),
                    )
                    .into_owned()
                } else {
                    String::new()
                };
                let sheet = window::GetParent(hwnd);
                assert_eq!(window::IsWindowUnicode(sheet), FALSE);
                let tab = message::SendMessageA(sheet, PSM_GETTABCONTROL, 0, 0) as HWND;
                let mut tab_buf_a = [0u8; 64];
                let mut tci_a = TcItemA {
                    mask: TCIF_TEXT,
                    dw_state: 0,
                    dw_state_mask: 0,
                    _pad0: 0,
                    psz_text: tab_buf_a.as_mut_ptr(),
                    cch_text_max: tab_buf_a.len() as i32,
                    i_image: 0,
                    l_param: 0,
                };
                assert_eq!(
                    message::SendMessageA(tab, TCM_GETITEMA, 0, &mut tci_a as *mut TcItemA as LPARAM),
                    1
                );
                assert_eq!(message::SendMessageA(tab, TCM_GETITEMCOUNT, 0, 0), 1);
                assert_eq!(message::SendMessageA(tab, TCM_GETCURSEL, 0, 0), 0);
                let tab_text_a = String::from_utf8_lossy(
                    &tab_buf_a[..tab_buf_a.iter().position(|&b| b == 0).unwrap_or(0)],
                )
                .into_owned();
                push_event(&format!(
                    "INIT_A:{}:{}:{}",
                    read_window_text_a(sheet),
                    title,
                    tab_text_a
                ));
                if mode == 1 {
                    let new_cap = b"UpdatedAnsi\0";
                    assert_eq!(
                        message::SendMessageA(
                            sheet,
                            PSM_SETTITLEA,
                            PSH_PROPTITLE as WPARAM,
                            new_cap.as_ptr() as LPARAM,
                        ),
                        1
                    );
                    assert_eq!(read_window_text_a(sheet), "Properties for UpdatedAnsi");
                }
                1
            }
            wm::DESTROY => {
                push_event("PAGE_DESTROY");
                0
            }
            WM_NOTIFY => {
                let notify = read_unaligned(lparam as *const PshNotify);
                let sheet = notify.hdr.hwnd_from;
                match notify.hdr.code {
                    PSN_SETACTIVE => {
                        let sa = SETACTIVE_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_SETACTIVE:{sa}"));
                        assert_eq!(
                            message::SendMessageA(sheet, PSM_GETCURRENTPAGEHWND, 0, 0) as HWND,
                            hwnd
                        );
                        assert_eq!(
                            message::SendMessageA(sheet, PSM_HWNDTOINDEX, hwnd as WPARAM, 0),
                            0
                        );
                        assert_eq!(
                            message::SendMessageA(sheet, PSM_INDEXTOHWND, 0, 0) as HWND,
                            hwnd
                        );

                        match (mode, sa) {
                            (1, 0) => {
                                let _ = message::SendMessageA(sheet, PSM_CHANGED, hwnd as WPARAM, 0);
                                let _ = message::PostMessageA(
                                    sheet,
                                    PSM_PRESSBUTTON,
                                    PSBTN_APPLYNOW,
                                    0,
                                );
                            }
                            (1, 1) => {
                                let _ = message::PostMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (2, 0) => {
                                let _ = message::PostMessageA(
                                    sheet,
                                    wm::COMMAND,
                                    IDCANCEL as WPARAM,
                                    0,
                                );
                            }
                            (3, 0) => {
                                let _ = message::PostMessageA(sheet, wm::CLOSE, 0, 0);
                            }
                            (4, 0) => {
                                let _ = message::SendMessageA(sheet, PSM_RESTARTWINDOWS, 0, 0);
                                let _ = message::PostMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (6, 0) => {
                                let inner_tmpl = build_minimal_page_template("Inner Ansi");
                                let inner_proc =
                                    user32::register_typed_host_wndproc(test_ansi_inner_dlg_proc);
                                let inner_psp = PropSheetPageHead {
                                    dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                                    dw_flags: PSP_DLGINDIRECT,
                                    h_instance: null_mut(),
                                    psz_template: inner_tmpl.as_ptr() as usize,
                                    psz_icon: 0,
                                    psz_title: 0,
                                    pfn_dlg_proc: inner_proc,
                                    l_param: 0x3333,
                                    pfn_callback: 0,
                                    pc_ref_parent: 0,
                                };
                                let h_inner = CreatePropertySheetPageA(
                                    &inner_psp as *const _ as *const u8,
                                );
                                assert_ne!(h_inner, 0);
                                let mut inner_pages = [h_inner];
                                let inner_cap = b"InnerA\0";
                                let inner_psh = PropSheetHeaderV1 {
                                    dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                                    dw_flags: PSH_PROPTITLE | PSH_NOAPPLYNOW,
                                    hwnd_parent: sheet,
                                    h_instance: null_mut(),
                                    h_icon: 0,
                                    psz_caption: inner_cap.as_ptr() as usize,
                                    n_pages: 1,
                                    _pad_pages: 0,
                                    n_start_page: 0,
                                    phpage: inner_pages.as_mut_ptr() as usize,
                                    pfn_callback: 0,
                                };
                                let inner_ret = PropertySheetA(
                                    &inner_psh as *const _ as *const u8,
                                );
                                NESTED_INNER_RET.store(inner_ret as usize, Ordering::SeqCst);
                                assert_eq!(DestroyPropertySheetPage(h_inner), FALSE);
                                let _ = message::PostMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            (7, 0) => {
                                let _ = message::PostMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            }
                            _ => {}
                        }
                        1
                    }
                    PSN_KILLACTIVE => {
                        let k = KILL_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_KILLACTIVE:{k}"));
                        if mode == 1 && k == 1 {
                            window::SetWindowLongPtrA(hwnd, dialog::DWLP_MSGRESULT, 1);
                            let _ = message::PostMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            return 1;
                        }
                        0
                    }
                    PSN_APPLY => {
                        let a = APPLY_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_APPLY:{}:{a}", notify.l_param));
                        if mode == 1 && notify.l_param == 1 && a == 1 {
                            let _ = message::SendMessageA(sheet, wm::COMMAND, IDOK as WPARAM, 0);
                            window::SetWindowLongPtrA(
                                hwnd,
                                dialog::DWLP_MSGRESULT,
                                PSNRET_INVALID,
                            );
                            return 1;
                        }
                        window::SetWindowLongPtrA(hwnd, dialog::DWLP_MSGRESULT, 0);
                        1
                    }
                    PSN_QUERYCANCEL => {
                        let q = QUERYCANCEL_COUNT.fetch_add(1, Ordering::SeqCst);
                        push_event(&format!("PSN_QUERYCANCEL:{q}"));
                        if mode == 2 && q == 0 {
                            window::SetWindowLongPtrA(hwnd, dialog::DWLP_MSGRESULT, 1);
                            let _ = message::PostMessageA(
                                sheet,
                                PSM_PRESSBUTTON,
                                PSBTN_CANCEL,
                                0,
                            );
                            return 1;
                        }
                        0
                    }
                    PSN_RESET => {
                        push_event(&format!("PSN_RESET:{}", notify.l_param));
                        1
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    unsafe fn make_test_ansi_page(tmpl_bytes: &[u8], title: &str, with_cb: bool) -> usize {
        let dlg_proc = user32::register_typed_host_wndproc(test_ansi_page_dlg_proc);
        let cb_va = if with_cb {
            let va = test_ansi_page_cb as *const () as usize;
            crate::register_native_va(va as u64, va);
            va
        } else {
            0
        };
        let mut title_buf = title.as_bytes().to_vec();
        title_buf.push(0);
        let ext = TestPspExtended {
            head: PropSheetPageHead {
                dw_size: size_of::<TestPspExtended>() as u32,
                dw_flags: PSP_DLGINDIRECT
                    | PSP_USETITLE
                    | if with_cb { PSP_USECALLBACK } else { 0 },
                h_instance: null_mut(),
                psz_template: tmpl_bytes.as_ptr() as usize,
                psz_icon: 0,
                psz_title: title_buf.as_ptr() as usize,
                pfn_dlg_proc: dlg_proc,
                l_param: 0x2222_3333,
                pfn_callback: cb_va,
                pc_ref_parent: 0,
            },
            psz_header_title: 0,
            psz_header_sub_title: 0,
            h_act_ctx: 0,
            hbm_header: 0,
            custom_tag: 0xCAFE_2880_1234_5678,
        };
        let mut odd_ext = vec![0x77u8; size_of::<TestPspExtended>() + 3];
        std::ptr::copy_nonoverlapping(
            &ext as *const _ as *const u8,
            odd_ext.as_mut_ptr().add(1),
            size_of::<TestPspExtended>(),
        );
        let h = CreatePropertySheetPageA(odd_ext.as_ptr().add(1));
        for b in &mut title_buf {
            *b = b'X';
        }
        h
    }

    #[test]
    fn modal_propertysheeta_ok_apply_vetoes_callbacks_settitlea_and_consumed_handle() {
        unsafe {
            reset_test_state(1);

            let tmpl = build_minimal_page_template("Ansi Fallback");
            let mut odd_tmpl = vec![0x22u8; tmpl.len() * 2 + 3];
            for (i, &w) in tmpl.iter().enumerate() {
                odd_tmpl[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&w.to_le_bytes());
            }
            let hpage = make_test_ansi_page(&odd_tmpl[1..1 + tmpl.len() * 2], "Ansi Tab", true);
            assert_ne!(hpage, 0);
            TRACKED_HPAGE.store(hpage, Ordering::SeqCst);

            let sheet_cb_va = test_ansi_sheet_cb as *const () as usize;
            crate::register_native_va(sheet_cb_va as u64, sheet_cb_va);

            let cap_a = b"AnsiNet\0";
            let mut odd_cap = vec![0x5Au8; cap_a.len() + 3];
            odd_cap[1..1 + cap_a.len()].copy_from_slice(cap_a);

            let mut odd_pages = [0xAAu8; size_of::<usize>() + 3];
            odd_pages[1..1 + size_of::<usize>()].copy_from_slice(&hpage.to_le_bytes());

            let psh = TestPshV2 {
                v1: PropSheetHeaderV1 {
                    dw_size: PROPSHEETHEADER_V2_SIZE as u32,
                    dw_flags: PSH_PROPTITLE | PSH_USECALLBACK,
                    hwnd_parent: null_mut(),
                    h_instance: null_mut(),
                    h_icon: 0,
                    psz_caption: odd_cap.as_ptr().add(1) as usize,
                    n_pages: 1,
                    _pad_pages: 0,
                    n_start_page: 0,
                    phpage: odd_pages.as_ptr().add(1) as usize,
                    pfn_callback: sheet_cb_va,
                },
                hbm_watermark: 0,
                hpl_watermark: 0,
                hbm_header: 0,
            };
            let mut odd_psh = vec![0x33u8; size_of::<TestPshV2>() + 3];
            std::ptr::copy_nonoverlapping(
                &psh as *const _ as *const u8,
                odd_psh.as_mut_ptr().add(1),
                size_of::<TestPshV2>(),
            );

            let ret = PropertySheetA(odd_psh.as_ptr().add(1));
            assert_eq!(ret, IDOK as isize);
            assert_eq!(DestroyPropertySheetPage(hpage), FALSE);
            TRACKED_HPAGE.store(0, Ordering::SeqCst);

            let log = events().lock().unwrap().clone();
            assert_eq!(
                log,
                vec![
                    "PSCB_PRECREATE",
                    "PSPCB_CREATE",
                    "PSCB_INITIALIZED:Properties for AnsiNet",
                    "INIT_A:Properties for AnsiNet:Ansi Tab:Ansi Tab",
                    "PSN_SETACTIVE:0",
                    "PSN_KILLACTIVE:0",
                    "PSN_APPLY:0:0",
                    "PSN_SETACTIVE:1",
                    "PSN_KILLACTIVE:1",
                    "PSN_KILLACTIVE:2",
                    "PSN_APPLY:1:1",
                    "PSN_KILLACTIVE:3",
                    "PSN_APPLY:1:2",
                    "PAGE_DESTROY",
                    "PSPCB_RELEASE",
                ]
            );
        }
    }

    #[test]
    fn modal_propertysheeta_cancel_close_restart_veto_nested_revoke_and_fallback() {
        unsafe {
            let tmpl = build_minimal_page_template("Ansi Fallback");
            let tmpl_bytes: Vec<u8> = tmpl.iter().flat_map(|w| w.to_le_bytes()).collect();

            // 1. Cancel with PSN_QUERYCANCEL veto -> returns 0, PSN_RESET(0).
            reset_test_state(2);
            let h1 = make_test_ansi_page(&tmpl_bytes, "Cancel Ansi", true);
            TRACKED_HPAGE.store(h1, Ordering::SeqCst);
            let mut pages = [h1];
            let psh = PropSheetHeaderV1 {
                dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                dw_flags: 0,
                hwnd_parent: null_mut(),
                h_instance: null_mut(),
                h_icon: 0,
                psz_caption: 0,
                n_pages: 1,
                _pad_pages: 0,
                n_start_page: 0,
                phpage: pages.as_mut_ptr() as usize,
                pfn_callback: 0,
            };
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), 0);
            assert_eq!(DestroyPropertySheetPage(h1), FALSE);
            let log = events().lock().unwrap().clone();
            assert!(log.iter().any(|e| e == "PSN_QUERYCANCEL:0"));
            assert!(log.iter().any(|e| e == "PSN_QUERYCANCEL:1"));
            assert!(log.iter().any(|e| e == "PSN_RESET:0"));
            assert_eq!(log.last().map(String::as_str), Some("PSPCB_RELEASE"));

            // 2. WM_CLOSE -> PSN_RESET(1), returns 0.
            reset_test_state(3);
            let h2 = make_test_ansi_page(&tmpl_bytes, "Close Ansi", false);
            pages[0] = h2;
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), 0);
            assert_eq!(DestroyPropertySheetPage(h2), FALSE);
            assert!(events().lock().unwrap().iter().any(|e| e == "PSN_RESET:1"));

            // 3. PSM_RESTARTWINDOWS -> OK returns ID_PSRESTARTWINDOWS (2).
            reset_test_state(4);
            let h3 = make_test_ansi_page(&tmpl_bytes, "Restart Ansi", false);
            pages[0] = h3;
            assert_eq!(
                PropertySheetA(&psh as *const _ as *const u8),
                ID_PSRESTARTWINDOWS
            );
            assert_eq!(DestroyPropertySheetPage(h3), FALSE);

            // 4. PSPCB_CREATE veto -> returns -1, consumes handle, still calls PSPCB_RELEASE.
            reset_test_state(5);
            let h4 = make_test_ansi_page(&tmpl_bytes, "Veto Ansi", true);
            TRACKED_HPAGE.store(h4, Ordering::SeqCst);
            pages[0] = h4;
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), -1);
            assert_eq!(DestroyPropertySheetPage(h4), FALSE);
            assert_eq!(
                *events().lock().unwrap(),
                vec!["PSPCB_CREATE", "PSPCB_RELEASE"]
            );

            // 5. Nested modal PropertySheetA reentrancy.
            reset_test_state(6);
            let h5 = make_test_ansi_page(&tmpl_bytes, "Outer Ansi", true);
            TRACKED_HPAGE.store(h5, Ordering::SeqCst);
            pages[0] = h5;
            assert_eq!(PropertySheetA(&psh as *const _ as *const u8), IDOK as isize);
            assert_eq!(NESTED_INNER_RET.load(Ordering::SeqCst), IDOK as usize);
            assert_eq!(DestroyPropertySheetPage(h5), FALSE);
            let log = events().lock().unwrap().clone();
            assert!(log.iter().any(|e| e == "INNER_A_INIT"));
            assert!(log.iter().any(|e| e == "INNER_A_APPLY:1"));
            assert_eq!(log.last().map(String::as_str), Some("PSPCB_RELEASE"));

            // 6. Missing MAKEINTRESOURCEA caption ID falls back cleanly to "Properties".
            reset_test_state(7);
            let h6 = make_test_ansi_page(&tmpl_bytes, "Zone Ansi", false);
            pages[0] = h6;
            let zone_psh = PropSheetHeaderV1 {
                dw_size: PROPSHEETHEADER_V1_SIZE as u32,
                dw_flags: PSH_PROPTITLE,
                hwnd_parent: null_mut(),
                h_instance: null_mut(),
                h_icon: 0,
                psz_caption: 0x11a,
                n_pages: 1,
                _pad_pages: 0,
                n_start_page: 0,
                phpage: pages.as_mut_ptr() as usize,
                pfn_callback: 0,
            };
            assert_eq!(
                PropertySheetA(&zone_psh as *const _ as *const u8),
                IDOK as isize
            );
            assert!(events()
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "INIT_A:Properties:Zone Ansi:Zone Ansi"));
            assert_eq!(DestroyPropertySheetPage(h6), FALSE);

            // 7. Callback revalidation: revoking page_callback inside PSCB_PRECREATE rejects cleanly.
            reset_test_state(7);
            let exec_page = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!exec_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(exec_page, GUARD_STRIDE, PAGE_EXECUTE_READ, &mut old_prot),
                TRUE
            );
            let dlg_proc = user32::register_typed_host_wndproc(test_ansi_page_dlg_proc);
            let sheet_cb_va = test_ansi_sheet_cb as *const () as usize;
            crate::register_native_va(sheet_cb_va as u64, sheet_cb_va);
            let rev_psp = PropSheetPageHead {
                dw_size: PROPSHEETPAGE_V1_SIZE as u32,
                dw_flags: PSP_DLGINDIRECT | PSP_USECALLBACK,
                h_instance: null_mut(),
                psz_template: tmpl_bytes.as_ptr() as usize,
                psz_icon: 0,
                psz_title: 0,
                pfn_dlg_proc: dlg_proc,
                l_param: 0x2222_3333,
                pfn_callback: exec_page as usize,
                pc_ref_parent: 0,
            };
            let h7 = CreatePropertySheetPageA(&rev_psp as *const _ as *const u8);
            assert_ne!(h7, 0);
            pages[0] = h7;
            REVOKE_CB_ADDR.store(exec_page as usize, Ordering::SeqCst);
            let rev_psh = PropSheetHeaderV1 {
                dw_flags: PSH_USECALLBACK,
                pfn_callback: sheet_cb_va,
                phpage: pages.as_ptr() as usize,
                ..psh
            };
            set_last_error(0);
            assert_eq!(PropertySheetA(&rev_psh as *const _ as *const u8), -1);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(DestroyPropertySheetPage(h7), FALSE);
            assert_eq!(*events().lock().unwrap(), vec!["PSCB_PRECREATE"]);
            assert_eq!(VirtualFree(exec_page, 0, MEM_RELEASE), TRUE);
        }
    }
}
