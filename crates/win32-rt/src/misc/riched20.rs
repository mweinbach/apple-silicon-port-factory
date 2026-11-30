//! riched20.dll: Rich Edit 2.0/3.0 text control, window procedures,
//! `REExtendedRegisterClass`, `CreateTextServices` (`ITextServices` COM),
//! and standard RichEdit IID data exports.
//!
//! Ported from Wine 11.23 dlls/riched20/ (LGPL-2.1-or-later).

use crate::com::{self, com_add_ref, com_release, guid, qi_helper, ComObj, Guid};
use crate::misc::{gdi32, oleaut32};
use crate::types::*;
use crate::user32::{self, class, defproc, LPARAM, LRESULT, RECT, WPARAM};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub(crate) const IID_IRICHEDITOLE: Guid = guid("00020d00-0000-0000-c000-000000000046");
pub(crate) const IID_IRICHEDITOLECALLBACK: Guid = guid("00020d03-0000-0000-c000-000000000046");
pub(crate) const IID_ITEXTSERVICES: Guid = guid("8d33f740-cf58-11ce-a89d-00aa006cadc5");
pub(crate) const IID_ITEXTHOST: Guid = guid("13e670f4-1a5a-11cf-abeb-00aa00b65ea1");
pub(crate) const IID_ITEXTHOST2: Guid = guid("13e670f5-1a5a-11cf-abeb-00aa00b65ea1");

pub(crate) static IID_IRICHEDITOLE_DATA: Guid = IID_IRICHEDITOLE;
pub(crate) static IID_IRICHEDITOLECALLBACK_DATA: Guid = IID_IRICHEDITOLECALLBACK;
pub(crate) static IID_ITEXTSERVICES_DATA: Guid = IID_ITEXTSERVICES;
pub(crate) static IID_ITEXTHOST_DATA: Guid = IID_ITEXTHOST;
pub(crate) static IID_ITEXTHOST2_DATA: Guid = IID_ITEXTHOST2;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "IID_IRichEditOle",
        ptr: crate::Ptr(&IID_IRICHEDITOLE_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_IRichEditOleCallback",
        ptr: crate::Ptr(&IID_IRICHEDITOLECALLBACK_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextServices",
        ptr: crate::Ptr(&IID_ITEXTSERVICES_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextHost",
        ptr: crate::Ptr(&IID_ITEXTHOST_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextHost2",
        ptr: crate::Ptr(&IID_ITEXTHOST2_DATA as *const Guid as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (2, "IID_IRichEditOle"),
    (3, "IID_IRichEditOleCallback"),
    (4, "CreateTextServices"),
    (5, "IID_ITextServices"),
    (6, "IID_ITextHost"),
    (7, "IID_ITextHost2"),
    (8, "REExtendedRegisterClass"),
    (9, "RichEdit10ANSIWndProc"),
    (10, "RichEditANSIWndProc"),
];

// Window & RichEdit message constants
const WM_NCDESTROY: u32 = 0x0082;
const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_GETMODIFY: u32 = 0x00B8;
const EM_SETMODIFY: u32 = 0x00B9;
const EM_GETLINECOUNT: u32 = 0x00BA;
const EM_LINEINDEX: u32 = 0x00BB;
const EM_LINELENGTH: u32 = 0x00C1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_LIMITTEXT: u32 = 0x00C5;
const EM_CANUNDO: u32 = 0x00C6;
const EM_LINEFROMCHAR: u32 = 0x00C9;
const EM_EMPTYUNDOBUFFER: u32 = 0x00CD;
const EM_SETREADONLY: u32 = 0x00CF;
const EM_GETLIMITTEXT: u32 = 0x00D5;

const WM_USER: u32 = 0x0400;
const EM_EXGETSEL: u32 = WM_USER + 52;
const EM_EXLIMITTEXT: u32 = WM_USER + 53;
const EM_EXSETSEL: u32 = WM_USER + 55;
const EM_GETEVENTMASK: u32 = WM_USER + 59;
const EM_GETSELTEXT: u32 = WM_USER + 62;
const EM_SETBKGNDCOLOR: u32 = WM_USER + 67;
const EM_SETEVENTMASK: u32 = WM_USER + 69;
const EM_SETOPTIONS: u32 = WM_USER + 77;
const EM_GETOPTIONS: u32 = WM_USER + 78;
const EM_CANREDO: u32 = WM_USER + 85;
const EM_GETTEXTEX: u32 = WM_USER + 94;
const EM_GETTEXTLENGTHEX: u32 = WM_USER + 95;
const EM_SETTEXTEX: u32 = WM_USER + 97;

const TXTHITRESULT_NOHIT: u32 = 0;
const TXTHITRESULT_HIT: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CharRange {
    cp_min: i32,
    cp_max: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GetTextLengthEx {
    flags: u32,
    codepage: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GetTextEx {
    cb: u32,
    flags: u32,
    codepage: u32,
    lp_default_char: LPCSTR,
    lp_used_def_char: *mut BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SetTextEx {
    flags: u32,
    codepage: u32,
}

// ---------------------------------------------------------------------------
// Core UTF-16 RichEdit text state shared by ITextServices & RichEdit WndProcs
// ---------------------------------------------------------------------------

pub(crate) struct RichEditDoc {
    text: Vec<u16>,
    sel_start: usize,
    sel_end: usize,
    modified: bool,
    read_only: bool,
    limit: usize,
    bk_color: u32,
    event_mask: u32,
    options: u32,
    prop_bits: u32,
    client_rect: RECT,
    active: bool,
}

impl Default for RichEditDoc {
    fn default() -> Self {
        Self {
            text: Vec::new(),
            sel_start: 0,
            sel_end: 0,
            modified: false,
            read_only: false,
            limit: 32767,
            bk_color: 0x00FF_FFFF,
            event_mask: 0,
            options: 0,
            prop_bits: 0,
            client_rect: RECT::default(),
            active: false,
        }
    }
}

impl RichEditDoc {
    fn clamp_sel(&mut self) {
        let len = self.text.len();
        self.sel_start = self.sel_start.min(len);
        self.sel_end = self.sel_end.min(len);
        if self.sel_start > self.sel_end {
            std::mem::swap(&mut self.sel_start, &mut self.sel_end);
        }
    }

    fn set_text_units(&mut self, mut units: Vec<u16>) {
        if self.limit > 0 && units.len() > self.limit {
            units.truncate(self.limit);
        }
        self.text = units;
        self.sel_start = 0;
        self.sel_end = 0;
        self.modified = false;
    }

    fn replace_selection(&mut self, units: &[u16]) {
        if self.read_only {
            return;
        }
        self.clamp_sel();
        let mut next = Vec::with_capacity(self.text.len() + units.len());
        next.extend_from_slice(&self.text[..self.sel_start]);
        next.extend_from_slice(units);
        let new_caret = next.len();
        next.extend_from_slice(&self.text[self.sel_end..]);
        if self.limit > 0 && next.len() > self.limit {
            next.truncate(self.limit);
        }
        self.text = next;
        let caret = new_caret.min(self.text.len());
        self.sel_start = caret;
        self.sel_end = caret;
        self.modified = true;
    }

    fn line_starts(&self) -> Vec<usize> {
        let mut starts = vec![0usize];
        let mut i = 0usize;
        while i < self.text.len() {
            let ch = self.text[i];
            if ch == b'\r' as u16 {
                if i + 1 < self.text.len() && self.text[i + 1] == b'\n' as u16 {
                    i += 2;
                } else {
                    i += 1;
                }
                starts.push(i);
            } else if ch == b'\n' as u16 {
                i += 1;
                starts.push(i);
            } else {
                i += 1;
            }
        }
        starts
    }

    pub(crate) unsafe fn handle_message(
        &mut self,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        unicode: bool,
    ) -> Option<LRESULT> {
        match msg {
            WM_SETTEXT => {
                if lparam == 0 {
                    self.set_text_units(Vec::new());
                } else if unicode {
                    let units = crate::strings::read_wide_units_z(
                        lparam as LPCWSTR,
                        crate::strings::DEFAULT_MAX_STR_LEN,
                    );
                    self.set_text_units(units);
                } else {
                    let s = crate::strings::read_ansi_z(
                        lparam as LPCSTR,
                        crate::strings::DEFAULT_MAX_STR_LEN,
                    );
                    self.set_text_units(s.encode_utf16().collect());
                }
                Some(TRUE as LRESULT)
            }
            WM_GETTEXTLENGTH => {
                if unicode {
                    Some(self.text.len() as LRESULT)
                } else {
                    let s = String::from_utf16_lossy(&self.text);
                    Some(s.len() as LRESULT)
                }
            }
            WM_GETTEXT => {
                let cap = wparam;
                if cap == 0 || lparam == 0 {
                    return Some(0);
                }
                if unicode {
                    let dst = lparam as LPWSTR;
                    let n = self.text.len().min(cap - 1);
                    for (i, &u) in self.text[..n].iter().enumerate() {
                        std::ptr::write_unaligned(dst.add(i), u);
                    }
                    std::ptr::write_unaligned(dst.add(n), 0u16);
                    Some(n as LRESULT)
                } else {
                    let s = String::from_utf16_lossy(&self.text);
                    let written = crate::strings::write_ansi_z(lparam as LPSTR, cap, &s);
                    Some(written as LRESULT)
                }
            }
            EM_GETSEL => {
                self.clamp_sel();
                if wparam != 0 {
                    std::ptr::write_unaligned(wparam as *mut u32, self.sel_start as u32);
                }
                if lparam != 0 {
                    std::ptr::write_unaligned(lparam as *mut u32, self.sel_end as u32);
                }
                let lo = (self.sel_start.min(0xFFFF)) as usize;
                let hi = (self.sel_end.min(0xFFFF)) as usize;
                Some(((hi << 16) | lo) as LRESULT)
            }
            EM_SETSEL => {
                let start = wparam as i32;
                let end = lparam as i32;
                let len = self.text.len();
                if start == -1 {
                    self.sel_start = self.sel_end;
                } else {
                    let s = (start.max(0) as usize).min(len);
                    let e = if end < 0 { len } else { (end as usize).min(len) };
                    self.sel_start = s.min(e);
                    self.sel_end = s.max(e);
                }
                Some(0)
            }
            EM_EXGETSEL => {
                self.clamp_sel();
                if lparam != 0 {
                    std::ptr::write_unaligned(
                        lparam as *mut CharRange,
                        CharRange {
                            cp_min: self.sel_start as i32,
                            cp_max: self.sel_end as i32,
                        },
                    );
                }
                Some(0)
            }
            EM_EXSETSEL => {
                if lparam != 0 {
                    let cr = std::ptr::read_unaligned(lparam as *const CharRange);
                    let len = self.text.len();
                    let s = if cr.cp_min < 0 { len } else { (cr.cp_min as usize).min(len) };
                    let e = if cr.cp_max < 0 { len } else { (cr.cp_max as usize).min(len) };
                    self.sel_start = s.min(e);
                    self.sel_end = s.max(e);
                }
                Some(self.sel_end as LRESULT)
            }
            EM_REPLACESEL => {
                if lparam != 0 {
                    let units: Vec<u16> = if unicode {
                        crate::strings::read_wide_units_z(
                            lparam as LPCWSTR,
                            crate::strings::DEFAULT_MAX_STR_LEN,
                        )
                    } else {
                        crate::strings::read_ansi_z(
                            lparam as LPCSTR,
                            crate::strings::DEFAULT_MAX_STR_LEN,
                        )
                        .encode_utf16()
                        .collect()
                    };
                    self.replace_selection(&units);
                } else {
                    self.replace_selection(&[]);
                }
                Some(0)
            }
            EM_GETSELTEXT => {
                self.clamp_sel();
                let slice = &self.text[self.sel_start..self.sel_end];
                if lparam == 0 {
                    return Some(slice.len() as LRESULT);
                }
                if unicode {
                    let dst = lparam as LPWSTR;
                    for (i, &u) in slice.iter().enumerate() {
                        std::ptr::write_unaligned(dst.add(i), u);
                    }
                    std::ptr::write_unaligned(dst.add(slice.len()), 0u16);
                    Some(slice.len() as LRESULT)
                } else {
                    let s = String::from_utf16_lossy(slice);
                    let dst = lparam as LPSTR;
                    if !s.is_empty() {
                        std::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
                    }
                    std::ptr::write_unaligned(dst.add(s.len()), 0u8);
                    Some(s.len() as LRESULT)
                }
            }
            EM_GETTEXTLENGTHEX => {
                if wparam == 0 {
                    return Some(self.text.len() as LRESULT);
                }
                let gtl = std::ptr::read_unaligned(wparam as *const GetTextLengthEx);
                const GTL_NUMBYTES: u32 = 0x0010;
                const CP_UNICODE: u32 = 1200;
                if gtl.codepage == CP_UNICODE {
                    let count = self.text.len();
                    Some(if (gtl.flags & GTL_NUMBYTES) != 0 {
                        (count * 2) as LRESULT
                    } else {
                        count as LRESULT
                    })
                } else {
                    let s = String::from_utf16_lossy(&self.text);
                    Some(s.len() as LRESULT)
                }
            }
            EM_GETTEXTEX => {
                if wparam == 0 || lparam == 0 {
                    return Some(0);
                }
                let gt = std::ptr::read_unaligned(wparam as *const GetTextEx);
                const CP_UNICODE: u32 = 1200;
                if gt.codepage == CP_UNICODE {
                    let cap_chars = (gt.cb as usize) / 2;
                    if cap_chars == 0 {
                        return Some(0);
                    }
                    let n = self.text.len().min(cap_chars - 1);
                    let dst = lparam as LPWSTR;
                    for (i, &u) in self.text[..n].iter().enumerate() {
                        std::ptr::write_unaligned(dst.add(i), u);
                    }
                    std::ptr::write_unaligned(dst.add(n), 0u16);
                    Some(n as LRESULT)
                } else {
                    let s = String::from_utf16_lossy(&self.text);
                    let written =
                        crate::strings::write_ansi_z(lparam as LPSTR, gt.cb as usize, &s);
                    Some(written as LRESULT)
                }
            }
            EM_SETTEXTEX => {
                const ST_SELECTION: u32 = 2;
                const CP_UNICODE: u32 = 1200;
                let (flags, cp) = if wparam != 0 {
                    let st = std::ptr::read_unaligned(wparam as *const SetTextEx);
                    (st.flags, st.codepage)
                } else {
                    (0, CP_UNICODE)
                };
                let units: Vec<u16> = if lparam == 0 {
                    Vec::new()
                } else if cp == CP_UNICODE {
                    crate::strings::read_wide_units_z(
                        lparam as LPCWSTR,
                        crate::strings::DEFAULT_MAX_STR_LEN,
                    )
                } else {
                    crate::strings::read_ansi_z(
                        lparam as LPCSTR,
                        crate::strings::DEFAULT_MAX_STR_LEN,
                    )
                    .encode_utf16()
                    .collect()
                };
                if (flags & ST_SELECTION) != 0 {
                    self.replace_selection(&units);
                } else {
                    self.set_text_units(units);
                }
                Some(TRUE as LRESULT)
            }
            EM_GETMODIFY => Some(if self.modified { TRUE } else { FALSE } as LRESULT),
            EM_SETMODIFY => {
                self.modified = wparam != 0;
                Some(0)
            }
            EM_GETLINECOUNT => Some(self.line_starts().len() as LRESULT),
            EM_LINEINDEX => {
                let starts = self.line_starts();
                let line = wparam as isize;
                let idx = if line < 0 {
                    starts
                        .iter()
                        .rposition(|&s| s <= self.sel_start)
                        .unwrap_or(0)
                } else {
                    line as usize
                };
                Some(starts.get(idx).map_or(-1, |&pos| pos as LRESULT))
            }
            EM_LINELENGTH => {
                let starts = self.line_starts();
                let ch_idx = if (wparam as isize) < 0 {
                    self.sel_start
                } else {
                    wparam
                };
                let line_idx = starts.iter().rposition(|&s| s <= ch_idx).unwrap_or(0);
                let start = starts[line_idx];
                let mut end = starts.get(line_idx + 1).copied().unwrap_or(self.text.len());
                while end > start
                    && (self.text[end - 1] == b'\n' as u16 || self.text[end - 1] == b'\r' as u16)
                {
                    end -= 1;
                }
                Some((end - start) as LRESULT)
            }
            EM_LINEFROMCHAR => {
                let starts = self.line_starts();
                let ch_idx = if (wparam as isize) < 0 {
                    self.sel_start
                } else {
                    wparam
                };
                let line_idx = starts.iter().rposition(|&s| s <= ch_idx).unwrap_or(0);
                Some(line_idx as LRESULT)
            }
            EM_LIMITTEXT | EM_EXLIMITTEXT => {
                let lim = if msg == EM_EXLIMITTEXT {
                    lparam.max(0) as usize
                } else {
                    wparam
                };
                self.limit = if lim == 0 { 65536 } else { lim };
                Some(0)
            }
            EM_GETLIMITTEXT => Some(self.limit as LRESULT),
            EM_SETREADONLY => {
                self.read_only = wparam != 0;
                Some(TRUE as LRESULT)
            }
            EM_SETBKGNDCOLOR => {
                let prev = self.bk_color;
                self.bk_color = if wparam != 0 {
                    0x00FF_FFFF
                } else {
                    lparam as u32
                };
                Some(prev as LRESULT)
            }
            EM_GETEVENTMASK => Some(self.event_mask as LRESULT),
            EM_SETEVENTMASK => {
                let prev = self.event_mask;
                self.event_mask = lparam as u32;
                Some(prev as LRESULT)
            }
            EM_GETOPTIONS => Some(self.options as LRESULT),
            EM_SETOPTIONS => {
                let op = wparam as u32;
                let val = lparam as u32;
                match op {
                    1 => self.options = val,          // ECOOP_SET
                    2 => self.options |= val,         // ECOOP_OR
                    3 => self.options &= !val,        // ECOOP_AND
                    4 => self.options ^= val,         // ECOOP_XOR
                    _ => {}
                }
                Some(self.options as LRESULT)
            }
            EM_CANUNDO | EM_CANREDO => Some(FALSE as LRESULT),
            EM_EMPTYUNDOBUFFER => Some(0),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// ITextServices COM Implementation (21 vtable slots — include/textserv.h)
// ---------------------------------------------------------------------------

struct TextServicesObj {
    _host: usize,
    doc: Mutex<RichEditDoc>,
}

fn text_services_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            ts_qi as *const () as usize,
            com_add_ref::<TextServicesObj> as *const () as usize,
            com_release::<TextServicesObj> as *const () as usize,
            ts_tx_send_message as *const () as usize,
            ts_tx_draw as *const () as usize,
            ts_tx_get_hscroll as *const () as usize,
            ts_tx_get_vscroll as *const () as usize,
            ts_on_tx_set_cursor as *const () as usize,
            ts_tx_query_hit_point as *const () as usize,
            ts_on_tx_in_place_activate as *const () as usize,
            ts_on_tx_in_place_deactivate as *const () as usize,
            ts_on_tx_ui_activate as *const () as usize,
            ts_on_tx_ui_deactivate as *const () as usize,
            ts_tx_get_text as *const () as usize,
            ts_tx_set_text as *const () as usize,
            ts_tx_get_cur_target_x as *const () as usize,
            ts_tx_get_base_line_pos as *const () as usize,
            ts_tx_get_natural_size as *const () as usize,
            ts_tx_get_drop_target as *const () as usize,
            ts_on_tx_property_bits_change as *const () as usize,
            ts_tx_get_cached_size as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn ts_qi(
    this: *mut ComObj<TextServicesObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITEXTSERVICES])
}

unsafe extern "win64" fn ts_tx_send_message(
    this: *mut ComObj<TextServicesObj>,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    plresult: *mut LRESULT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let res = {
        let mut doc = (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        doc.handle_message(msg, wparam, lparam, true)
    };
    if let Some(v) = res {
        if !plresult.is_null() {
            std::ptr::write_unaligned(plresult, v);
        }
        S_OK
    } else {
        if !plresult.is_null() {
            std::ptr::write_unaligned(plresult, 0);
        }
        S_FALSE
    }
}

unsafe extern "win64" fn ts_tx_draw(
    this: *mut ComObj<TextServicesObj>,
    _dw_draw_aspect: u32,
    _lindex: i32,
    _pv_aspect: *mut c_void,
    _ptd: *mut c_void,
    hdc_draw: usize,
    _hic_target_dev: usize,
    lprc_bounds: *const RECT,
    _lprc_wbounds: *const RECT,
    _lprc_update: *mut RECT,
    _pfn_continue: usize,
    _dw_continue: u32,
    _l_view_id: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if hdc_draw != 0 {
        let (text, x, y) = {
            let doc = (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner());
            let r = if !lprc_bounds.is_null() {
                std::ptr::read_unaligned(lprc_bounds)
            } else {
                doc.client_rect
            };
            (doc.text.clone(), r.left, r.top)
        };
        if !text.is_empty() {
            let _ = gdi32::TextOutW(hdc_draw, x, y, text.as_ptr(), text.len() as i32);
        }
    }
    S_OK
}

unsafe extern "win64" fn ts_tx_get_hscroll(
    this: *mut ComObj<TextServicesObj>,
    pl_min: *mut i32,
    pl_max: *mut i32,
    pl_pos: *mut i32,
    pl_page: *mut i32,
    pf_enabled: *mut BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !pl_min.is_null() {
        std::ptr::write_unaligned(pl_min, 0);
    }
    if !pl_max.is_null() {
        std::ptr::write_unaligned(pl_max, 0);
    }
    if !pl_pos.is_null() {
        std::ptr::write_unaligned(pl_pos, 0);
    }
    if !pl_page.is_null() {
        std::ptr::write_unaligned(pl_page, 0);
    }
    if !pf_enabled.is_null() {
        std::ptr::write_unaligned(pf_enabled, FALSE);
    }
    S_OK
}

unsafe extern "win64" fn ts_tx_get_vscroll(
    this: *mut ComObj<TextServicesObj>,
    pl_min: *mut i32,
    pl_max: *mut i32,
    pl_pos: *mut i32,
    pl_page: *mut i32,
    pf_enabled: *mut BOOL,
) -> HRESULT {
    ts_tx_get_hscroll(this, pl_min, pl_max, pl_pos, pl_page, pf_enabled)
}

unsafe extern "win64" fn ts_on_tx_set_cursor(
    _this: *mut ComObj<TextServicesObj>,
    _dw_draw_aspect: u32,
    _lindex: i32,
    _pv_aspect: *mut c_void,
    _ptd: *mut c_void,
    _hdc_draw: usize,
    _hic_target_dev: usize,
    _lprc_client: *const RECT,
    _x: i32,
    _y: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ts_tx_query_hit_point(
    this: *mut ComObj<TextServicesObj>,
    _dw_draw_aspect: u32,
    _lindex: i32,
    _pv_aspect: *mut c_void,
    _ptd: *mut c_void,
    _hdc_draw: usize,
    _hic_target_dev: usize,
    lprc_client: *const RECT,
    x: i32,
    y: i32,
    p_hit_result: *mut u32,
) -> HRESULT {
    if this.is_null() || p_hit_result.is_null() {
        return E_POINTER;
    }
    let rect = if !lprc_client.is_null() {
        std::ptr::read_unaligned(lprc_client)
    } else {
        (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner()).client_rect
    };
    let hit = if rect.contains(x, y) {
        TXTHITRESULT_HIT
    } else {
        TXTHITRESULT_NOHIT
    };
    std::ptr::write_unaligned(p_hit_result, hit);
    S_OK
}

unsafe extern "win64" fn ts_on_tx_in_place_activate(
    this: *mut ComObj<TextServicesObj>,
    prc_client: *const RECT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut doc = (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    doc.active = true;
    if !prc_client.is_null() {
        doc.client_rect = std::ptr::read_unaligned(prc_client);
    }
    S_OK
}

unsafe extern "win64" fn ts_on_tx_in_place_deactivate(
    this: *mut ComObj<TextServicesObj>,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner()).active = false;
    S_OK
}

unsafe extern "win64" fn ts_on_tx_ui_activate(_this: *mut ComObj<TextServicesObj>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ts_on_tx_ui_deactivate(_this: *mut ComObj<TextServicesObj>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ts_tx_get_text(
    this: *mut ComObj<TextServicesObj>,
    pbstr_text: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || pbstr_text.is_null() {
        return E_POINTER;
    }
    let mut units = (*this)
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .text
        .clone();
    units.push(0);
    let bstr = oleaut32::SysAllocString(units.as_ptr());
    std::ptr::write_unaligned(pbstr_text, bstr);
    if bstr.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn ts_tx_set_text(
    this: *mut ComObj<TextServicesObj>,
    psz_text: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let units = if psz_text.is_null() {
        Vec::new()
    } else {
        crate::strings::read_wide_units_z(psz_text, crate::strings::DEFAULT_MAX_STR_LEN)
    };
    (*this)
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_text_units(units);
    S_OK
}

unsafe extern "win64" fn ts_tx_get_cur_target_x(
    _this: *mut ComObj<TextServicesObj>,
    px: *mut i32,
) -> HRESULT {
    if px.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(px, 0);
    S_OK
}

unsafe extern "win64" fn ts_tx_get_base_line_pos(
    _this: *mut ComObj<TextServicesObj>,
    px: *mut i32,
) -> HRESULT {
    if px.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(px, 12);
    S_OK
}

unsafe extern "win64" fn ts_tx_get_natural_size(
    this: *mut ComObj<TextServicesObj>,
    _dw_aspect: u32,
    hdc_draw: usize,
    _hic_target_dev: usize,
    _ptd: *mut c_void,
    _dw_mode: u32,
    _psizel_extent: *const c_void,
    pwidth: *mut i32,
    pheight: *mut i32,
) -> HRESULT {
    if this.is_null() || pwidth.is_null() || pheight.is_null() {
        return E_POINTER;
    }
    let (text, lines) = {
        let doc = (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        (doc.text.clone(), doc.line_starts().len().max(1) as i32)
    };
    let mut sz = gdi32::SIZE { cx: 0, cy: 16 };
    if hdc_draw != 0 && !text.is_empty() {
        let _ = gdi32::GetTextExtentPoint32W(hdc_draw, text.as_ptr(), text.len() as i32, &mut sz);
    } else {
        sz.cx = (text.len() as i32).saturating_mul(8);
    }
    std::ptr::write_unaligned(pwidth, sz.cx.max(1));
    std::ptr::write_unaligned(pheight, sz.cy.max(16).saturating_mul(lines));
    S_OK
}

unsafe extern "win64" fn ts_tx_get_drop_target(
    _this: *mut ComObj<TextServicesObj>,
    pp_drop_target: *mut *mut c_void,
) -> HRESULT {
    if !pp_drop_target.is_null() {
        std::ptr::write_unaligned(pp_drop_target, std::ptr::null_mut());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ts_on_tx_property_bits_change(
    this: *mut ComObj<TextServicesObj>,
    dw_mask: u32,
    dw_bits: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut doc = (*this).inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    doc.prop_bits = (doc.prop_bits & !dw_mask) | (dw_bits & dw_mask);
    S_OK
}

unsafe extern "win64" fn ts_tx_get_cached_size(
    this: *mut ComObj<TextServicesObj>,
    pdw_width: *mut u32,
    pdw_height: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let r = (*this)
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_rect;
    if !pdw_width.is_null() {
        std::ptr::write_unaligned(pdw_width, r.width().max(0) as u32);
    }
    if !pdw_height.is_null() {
        std::ptr::write_unaligned(pdw_height, r.height().max(0) as u32);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported RichEdit 2.0 Entry Points & Window Procedures
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateTextServices(
    _punk_outer: *mut c_void,
    p_itexthost: *mut c_void,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_unk, std::ptr::null_mut());
    if p_itexthost.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        text_services_vtbl(),
        TextServicesObj {
            _host: p_itexthost as usize,
            doc: Mutex::new(RichEditDoc::default()),
        },
    );
    std::ptr::write_unaligned(pp_unk, obj as *mut c_void);
    S_OK
}

fn hwnd_docs() -> &'static Mutex<HashMap<usize, RichEditDoc>> {
    static D: OnceLock<Mutex<HashMap<usize, RichEditDoc>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) unsafe fn richedit_wndproc_impl(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    unicode: bool,
) -> LRESULT {
    let key = hwnd as usize;
    if msg == WM_NCDESTROY {
        hwnd_docs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        return if unicode {
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        } else {
            defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
        };
    }
    let handled = {
        let mut map = hwnd_docs().lock().unwrap_or_else(|e| e.into_inner());
        let doc = map.entry(key).or_default();
        doc.handle_message(msg, wparam, lparam, unicode)
    };
    if let Some(res) = handled {
        res
    } else if unicode {
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    } else {
        defproc::DefWindowProcA(hwnd, msg, wparam, lparam)
    }
}

pub(crate) unsafe extern "win64" fn richedit_wndproc_w(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    richedit_wndproc_impl(hwnd, msg, wparam, lparam, true)
}

pub unsafe extern "win64" fn RichEditANSIWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    richedit_wndproc_impl(hwnd, msg, wparam, lparam, false)
}

pub unsafe extern "win64" fn RichEdit10ANSIWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    richedit_wndproc_impl(hwnd, msg, wparam, lparam, false)
}

pub(crate) unsafe fn register_richedit_class(name: &str, unicode: bool) -> u16 {
    let proc_handle = if unicode {
        user32::register_typed_host_wndproc(richedit_wndproc_w)
    } else {
        user32::register_typed_host_wndproc(RichEditANSIWndProc)
    };
    let w = crate::strings::to_wide_z(name);
    let wc = class::WNDCLASS {
        style: 0x400B, // CS_GLOBALCLASS | CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW
        wndproc: proc_handle,
        cls_extra: 0,
        wnd_extra: 8,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 6, // COLOR_WINDOW + 1
        menu_name: 0,
        class_name: w.as_ptr() as usize,
    };
    class::RegisterClassW(&wc)
}

pub unsafe extern "win64" fn REExtendedRegisterClass() -> LRESULT {
    let _ = register_richedit_class("RichEdit20A", false);
    let _ = register_richedit_class("RichEdit20W", true);
    let _ = register_richedit_class("RICHEDIT50W", true);
    let _ = register_richedit_class("RichEdit", false);
    let atom = register_richedit_class("RICHEDIT20W", true);
    if atom != 0 { atom as LRESULT } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riched20_create_text_services_and_text_editing() {
        unsafe {
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateTextServices(std::ptr::null_mut(), std::ptr::null_mut(), &mut unk), E_INVALIDARG);
            assert_eq!(CreateTextServices(std::ptr::null_mut(), 0x1000usize as *mut c_void, std::ptr::null_mut()), E_POINTER);

            let dummy_host = 0x1000usize as *mut c_void;
            assert_eq!(CreateTextServices(std::ptr::null_mut(), dummy_host, &mut unk), S_OK);
            assert!(!unk.is_null());

            let mut ts: *mut c_void = std::ptr::null_mut();
            assert_eq!(com::com_call_qi(unk, &IID_ITEXTSERVICES, &mut ts), S_OK);
            assert!(!ts.is_null());

            let text = crate::strings::to_wide_z("Hello RichEdit");
            let vtbl = *(ts as *const *const usize);
            let set_text: unsafe extern "win64" fn(*mut c_void, LPCWSTR) -> HRESULT =
                std::mem::transmute(*vtbl.add(14));
            let get_text: unsafe extern "win64" fn(*mut c_void, *mut *mut u16) -> HRESULT =
                std::mem::transmute(*vtbl.add(13));
            let send_msg: unsafe extern "win64" fn(*mut c_void, u32, WPARAM, LPARAM, *mut LRESULT) -> HRESULT =
                std::mem::transmute(*vtbl.add(3));

            assert_eq!(set_text(ts, text.as_ptr()), S_OK);
            let mut bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(get_text(ts, &mut bstr), S_OK);
            assert_eq!(crate::strings::from_wide(bstr), "Hello RichEdit");
            oleaut32::SysFreeString(bstr);

            // Replace "RichEdit" with "World" via EM_SETSEL + EM_REPLACESEL
            let mut lr: LRESULT = 0;
            assert_eq!(send_msg(ts, EM_SETSEL, 6, 14, &mut lr), S_OK);
            let repl = crate::strings::to_wide_z("World");
            assert_eq!(send_msg(ts, EM_REPLACESEL, 0, repl.as_ptr() as isize, &mut lr), S_OK);
            assert_eq!(send_msg(ts, WM_GETTEXTLENGTH, 0, 0, &mut lr), S_OK);
            assert_eq!(lr, 11);

            let mut out = [0u16; 32];
            assert_eq!(send_msg(ts, WM_GETTEXT, 32, out.as_mut_ptr() as isize, &mut lr), S_OK);
            assert_eq!(lr, 11);
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "Hello World");

            assert_eq!(com::com_call_release(ts), 1);
            assert_eq!(com::com_call_release(unk), 0);
        }
    }

    #[test]
    fn riched20_wndproc_and_data_exports() {
        unsafe {
            assert_ne!(REExtendedRegisterClass(), 0);
            let fake_hwnd = 0x7700usize as HWND;
            let msg_a = b"Line1\r\nLine2\0";
            assert_eq!(
                RichEditANSIWndProc(fake_hwnd, WM_SETTEXT, 0, msg_a.as_ptr() as isize),
                TRUE as LRESULT
            );
            assert_eq!(RichEditANSIWndProc(fake_hwnd, EM_GETLINECOUNT, 0, 0), 2);
            let mut buf = [0u8; 32];
            assert_eq!(
                RichEdit10ANSIWndProc(fake_hwnd, WM_GETTEXT, 32, buf.as_mut_ptr() as isize),
                12
            );
            assert_eq!(&buf[..12], b"Line1\r\nLine2");
            let _ = RichEditANSIWndProc(fake_hwnd, WM_NCDESTROY, 0, 0);

            assert!(EXTRA_EXPORTS.iter().any(|e| e.name == "IID_ITextServices"));
            assert!(EXTRA_EXPORTS.iter().any(|e| e.name == "IID_ITextHost"));
        }
    }
}
