//! Built-in USER32 control classes and scrollbar state.
//!
//! Provides default Win32 window procedures (`button_wndproc`, `edit_wndproc`,
//! `static_wndproc`, `default_control_wndproc`) and main-thread-safe native
//! event bridges (`native_button_clicked`, `native_edit_text_changed`,
//! `native_static_clicked`) that queue Win32 `WM_COMMAND` notifications onto
//! the control's owning thread without ever invoking guest code on the AppKit
//! main thread.

use super::cursor;
use super::defproc::DefWindowProcW;
use super::input;
use super::message::{self, send_message};
use super::window;
use super::*;
use crate::macos::NativeControlKind;
use crate::types::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

mod caret;
mod combo;
mod edit;
mod editing;
mod labels;
mod list;
pub(crate) use list::list_rows_match;
mod mdi;
mod owner;
mod paint;
pub(super) mod wow;
// @exports UserRegisterWowHandlers
pub use wow::UserRegisterWowHandlers;

mod scroll;
pub(super) use scroll::{original_draw_entry as original_scroll_draw, wndproc as scroll_wndproc};

// ---------------------------------------------------------------------------
// Button styles, states, and notifications
// ---------------------------------------------------------------------------

pub const BS_TYPEMASK: u32 = 0x0000_000F;
pub const BS_PUSHBUTTON: u32 = 0x0000_0000;
pub const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
pub const BS_CHECKBOX: u32 = 0x0000_0002;
pub const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
pub const BS_RADIOBUTTON: u32 = 0x0000_0004;
pub const BS_3STATE: u32 = 0x0000_0005;
pub const BS_AUTO3STATE: u32 = 0x0000_0006;
pub const BS_GROUPBOX: u32 = 0x0000_0007;
pub const BS_USERBUTTON: u32 = 0x0000_0008;
pub const BS_AUTORADIOBUTTON: u32 = 0x0000_0009;
pub const BS_SPLITBUTTON: u32 = 0x0000_000C;
pub const BS_DEFSPLITBUTTON: u32 = 0x0000_000D;
pub const BS_COMMANDLINK: u32 = 0x0000_000E;
pub const BS_DEFCOMMANDLINK: u32 = 0x0000_000F;

pub const BST_UNCHECKED: u32 = 0x0000;
pub const BST_CHECKED: u32 = 0x0001;
pub const BST_INDETERMINATE: u32 = 0x0002;
pub const BST_PUSHED: u32 = 0x0004;
pub const BST_FOCUS: u32 = 0x0008;

pub const BN_CLICKED: usize = 0;

// ---------------------------------------------------------------------------
// Edit styles and notifications
// ---------------------------------------------------------------------------

pub const ES_LEFT: u32 = 0x0000;
pub const ES_CENTER: u32 = 0x0001;
pub const ES_RIGHT: u32 = 0x0002;
pub const ES_MULTILINE: u32 = 0x0004;
pub const ES_UPPERCASE: u32 = 0x0008;
pub const ES_LOWERCASE: u32 = 0x0010;
pub const ES_PASSWORD: u32 = 0x0020;
pub const ES_AUTOVSCROLL: u32 = 0x0040;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_NOHIDESEL: u32 = 0x0100;
pub const ES_READONLY: u32 = 0x0800;
pub const ES_WANTRETURN: u32 = 0x1000;
pub const ES_NUMBER: u32 = 0x2000;

pub const EN_SETFOCUS: usize = 0x0100;
pub const EN_KILLFOCUS: usize = 0x0200;
pub const EN_CHANGE: usize = 0x0300;
pub const EN_UPDATE: usize = 0x0400;

pub const DEFAULT_EDIT_LIMIT: usize = 30_000;

/// Truncate UTF-16 code units to `limit` without splitting a UTF-16 surrogate pair.
/// Returns `true` if truncation occurred.
pub(crate) fn truncate_utf16_at_limit(units: &mut Vec<u16>, limit: usize) -> bool {
    if limit == 0 || units.len() <= limit {
        return false;
    }
    let mut new_len = limit;
    if new_len > 0 {
        let prev = units[new_len - 1];
        let next = units[new_len];
        // Never split a UTF-16 surrogate pair or a CRLF pair at the truncation boundary.
        if (0xD800..=0xDBFF).contains(&prev) || (prev == b'\r' as u16 && next == b'\n' as u16) {
            new_len -= 1;
        }
    }
    units.truncate(new_len);
    true
}

/// Normalize native AppKit line breaks (`\n`, `\r`, or `\r\n`) to Win32 CRLF
/// (`\r\n`) and translate the UTF-16 selection range `(sel_start, sel_end)` into
/// the resulting Win32 UTF-16 offsets. Idempotent on already-CRLF input.
pub(crate) fn native_newlines_to_win32(
    units: &[u16],
    sel_start: usize,
    sel_end: usize,
) -> (Vec<u16>, usize, usize) {
    let lo = sel_start.min(sel_end).min(units.len());
    let hi = sel_start.max(sel_end).min(units.len());
    let mut out = Vec::with_capacity(units.len());
    let mut out_lo = None;
    let mut out_hi = None;
    let mut i = 0usize;
    while i < units.len() {
        if i == lo && out_lo.is_none() {
            out_lo = Some(out.len());
        }
        if i == hi && out_hi.is_none() {
            out_hi = Some(out.len());
        }
        if units[i] == b'\r' as u16 {
            if i + 1 < units.len() && units[i + 1] == b'\n' as u16 {
                out.push(b'\r' as u16);
                if i + 1 == lo && out_lo.is_none() {
                    out_lo = Some(out.len());
                }
                if i + 1 == hi && out_hi.is_none() {
                    out_hi = Some(out.len());
                }
                out.push(b'\n' as u16);
                i += 2;
            } else {
                out.push(b'\r' as u16);
                out.push(b'\n' as u16);
                i += 1;
            }
        } else if units[i] == b'\n' as u16 {
            out.push(b'\r' as u16);
            out.push(b'\n' as u16);
            i += 1;
        } else {
            out.push(units[i]);
            i += 1;
        }
    }
    let final_lo = out_lo.unwrap_or(out.len());
    let final_hi = out_hi.unwrap_or(out.len());
    (out, final_lo, final_hi)
}

/// Convert Win32 text (`\r\n` / `\r` / `\n`) to native AppKit LF (`\n`) text
/// and translate the Win32 UTF-16 selection range `(sel_start, sel_end)` into
/// native UTF-16 offsets.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn win32_newlines_to_native(
    units: &[u16],
    sel_start: usize,
    sel_end: usize,
) -> (Vec<u16>, usize, usize) {
    let lo = sel_start.min(sel_end).min(units.len());
    let hi = sel_start.max(sel_end).min(units.len());
    let mut out = Vec::with_capacity(units.len());
    let mut out_lo = None;
    let mut out_hi = None;
    let mut i = 0usize;
    while i < units.len() {
        if i == lo && out_lo.is_none() {
            out_lo = Some(out.len());
        }
        if i == hi && out_hi.is_none() {
            out_hi = Some(out.len());
        }
        if units[i] == b'\r' as u16 && i + 1 < units.len() && units[i + 1] == b'\n' as u16 {
            if i + 1 == lo && out_lo.is_none() {
                out_lo = Some(out.len());
            }
            if i + 1 == hi && out_hi.is_none() {
                out_hi = Some(out.len());
            }
            out.push(b'\n' as u16);
            i += 2;
        } else if units[i] == b'\r' as u16 {
            out.push(b'\n' as u16);
            i += 1;
        } else {
            out.push(units[i]);
            i += 1;
        }
    }
    let final_lo = out_lo.unwrap_or(out.len());
    let final_hi = out_hi.unwrap_or(out.len());
    (out, final_lo, final_hi)
}

/// Map a Win32 UTF-16 offset within `win32` to the corresponding native LF
/// offset in the text produced by [`win32_newlines_to_native`].
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn win32_offset_to_native(win32: &[u16], offset: usize) -> usize {
    let target = offset.min(win32.len());
    let mut nat = 0usize;
    let mut i = 0usize;
    while i < target {
        if win32[i] == b'\r' as u16 && i + 1 < win32.len() && win32[i + 1] == b'\n' as u16 {
            if i + 1 == target {
                break;
            }
            nat += 1;
            i += 2;
        } else {
            nat += 1;
            i += 1;
        }
    }
    nat
}

/// Map a native LF UTF-16 offset back to the corresponding Win32 UTF-16 offset
/// within `win32`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn native_offset_to_win32(win32: &[u16], nat_offset: usize) -> usize {
    let mut nat = 0usize;
    let mut i = 0usize;
    while i < win32.len() && nat < nat_offset {
        if win32[i] == b'\r' as u16 && i + 1 < win32.len() && win32[i + 1] == b'\n' as u16 {
            i += 2;
            nat += 1;
        } else {
            i += 1;
            nat += 1;
        }
    }
    i
}

/// Result of applying Win32 `EDIT` input constraints (`ES_NUMBER`, `ES_UPPERCASE`,
/// `ES_LOWERCASE`, and range-preserving `EM_LIMITTEXT`) to a native edit transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NormalizedEdit {
    pub units: Vec<u16>,
    pub sel_start: usize,
    pub sel_end: usize,
    /// True if `units` differs from `prev`.
    pub text_changed: bool,
    /// True if normalization altered `next` (so the native AppKit view must be reconciled).
    pub reconcile_native: bool,
}

/// Enforce `ES_NUMBER`, `ES_UPPERCASE`, `ES_LOWERCASE`, and `EM_LIMITTEXT` on the
/// inserted/replaced range between `prev` and `next` without deleting existing text
/// outside that range.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn apply_native_edit_constraints(
    prev: &[u16],
    next: &[u16],
    sel_start: usize,
    sel_end: usize,
    style: u32,
    limit: usize,
) -> NormalizedEdit {
    normalize_native_input(prev, next, sel_start, sel_end, style, limit, None)
}

fn normalize_native_input(
    prev: &[u16],
    next: &[u16],
    sel_start: usize,
    sel_end: usize,
    style: u32,
    limit: usize,
    filter: Option<&editing::InputFilter>,
) -> NormalizedEdit {
    let lo_in = sel_start.min(sel_end).min(next.len());
    let hi_in = sel_start.max(sel_end).min(next.len());

    // Find the minimal changed span [prefix .. len - suffix], anchored around the
    // post-edit selection so inserting duplicate characters preserves the suffix.
    let max_prefix = prev.len().min(lo_in);
    let mut prefix = 0usize;
    while prefix < max_prefix && prev[prefix] == next[prefix] {
        prefix += 1;
    }
    let max_suffix = (prev.len() - prefix).min(next.len() - hi_in);
    let mut suffix = 0usize;
    while suffix < max_suffix && prev[prev.len() - 1 - suffix] == next[next.len() - 1 - suffix] {
        suffix += 1;
    }

    // Keep prefix/suffix boundaries aligned to whole UTF-16 surrogate pairs and
    // CRLF pairs so case conversion or filtering never splits a character.
    let splits_pair = |slice: &[u16], idx: usize| -> bool {
        if idx == 0 || idx >= slice.len() {
            return false;
        }
        let a = slice[idx - 1];
        let b = slice[idx];
        ((0xD800..=0xDBFF).contains(&a) && (0xDC00..=0xDFFF).contains(&b))
            || (a == b'\r' as u16 && b == b'\n' as u16)
    };
    while prefix > 0 && (splits_pair(prev, prefix) || splits_pair(next, prefix)) {
        prefix -= 1;
    }
    while suffix > 0
        && (splits_pair(prev, prev.len() - suffix) || splits_pair(next, next.len() - suffix))
    {
        suffix -= 1;
    }

    let attempted = &next[prefix..next.len() - suffix];
    let filtered = filter.map(|f| f.apply(attempted));
    let raw_inserted = filtered.as_deref().unwrap_or(attempted);
    let mut inserted: Vec<u16> = Vec::with_capacity(raw_inserted.len());

    if (style & ES_NUMBER) != 0 {
        for &u in raw_inserted {
            if (b'0' as u16..=b'9' as u16).contains(&u) {
                inserted.push(u);
            }
        }
    } else if (style & ES_UPPERCASE) != 0 {
        let s = String::from_utf16_lossy(raw_inserted);
        inserted.extend(s.to_uppercase().encode_utf16());
    } else if (style & ES_LOWERCASE) != 0 {
        let s = String::from_utf16_lossy(raw_inserted);
        inserted.extend(s.to_lowercase().encode_utf16());
    } else {
        inserted.extend_from_slice(raw_inserted);
    }

    // Enforce EM_LIMITTEXT strictly against the newly inserted slice so existing
    // prefix/suffix text outside the edited range is never deleted.
    if limit > 0 && !inserted.is_empty() {
        let base_len = prefix + suffix;
        let avail = limit.saturating_sub(base_len);
        if avail == 0 {
            inserted.clear();
        } else {
            truncate_utf16_at_limit(&mut inserted, avail);
        }
    }

    // If the user attempted to insert/replace with non-empty input and style or
    // limit constraints rejected every inserted unit, reject the edit intact
    // rather than deleting the previously selected span.
    if !attempted.is_empty() && inserted.is_empty() {
        let prev_sel_end = prev.len() - suffix;
        return NormalizedEdit {
            units: prev.to_vec(),
            sel_start: prefix,
            sel_end: prev_sel_end,
            text_changed: false,
            reconcile_native: prev != next,
        };
    }

    let mut out = Vec::with_capacity(prefix + inserted.len() + suffix);
    out.extend_from_slice(&prev[..prefix]);
    out.extend_from_slice(&inserted);
    out.extend_from_slice(&prev[prev.len() - suffix..]);

    let reconcile_native = out != next;
    let text_changed = out != prev;
    let (out_lo, out_hi) = if reconcile_native {
        let caret = (prefix + inserted.len()).min(out.len());
        (caret, caret)
    } else {
        (lo_in.min(out.len()), hi_in.min(out.len()))
    };

    NormalizedEdit {
        units: out,
        sel_start: out_lo,
        sel_end: out_hi,
        text_changed,
        reconcile_native,
    }
}

// ---------------------------------------------------------------------------
// Static styles and notifications
// ---------------------------------------------------------------------------

pub const SS_TYPEMASK: u32 = 0x0000_001F;
pub const SS_LEFT: u32 = 0x0000;
pub const SS_CENTER: u32 = 0x0001;
pub const SS_RIGHT: u32 = 0x0002;
pub const SS_ICON: u32 = 0x0003;
pub const SS_BLACKRECT: u32 = 0x0004;
pub const SS_GRAYRECT: u32 = 0x0005;
pub const SS_WHITERECT: u32 = 0x0006;
pub const SS_BLACKFRAME: u32 = 0x0007;
pub const SS_GRAYFRAME: u32 = 0x0008;
pub const SS_WHITEFRAME: u32 = 0x0009;
pub const SS_SIMPLE: u32 = 0x000B;
pub const SS_LEFTNOWORDWRAP: u32 = 0x000C;
pub const SS_BITMAP: u32 = 0x000E;
pub const SS_ETCHEDHORZ: u32 = 0x0010;
pub const SS_ETCHEDVERT: u32 = 0x0011;
pub const SS_ETCHEDFRAME: u32 = 0x0012;
pub const SS_NOPREFIX: u32 = 0x0080;
pub const SS_NOTIFY: u32 = 0x0100;
pub const SS_CENTERIMAGE: u32 = 0x0200;

pub const STN_CLICKED: usize = 0;
pub const STN_DBLCLK: usize = 1;
pub const STN_ENABLE: usize = 2;
pub const STN_DISABLE: usize = 3;

pub const IMAGE_BITMAP: u32 = 0;
pub const IMAGE_ICON: u32 = 1;

// ---------------------------------------------------------------------------
// Dialog code bits
// ---------------------------------------------------------------------------

pub const DLGC_WANTARROWS: isize = 0x0001;
pub const DLGC_WANTMESSAGE: isize = 0x0004;
pub const DLGC_DEFPUSHBUTTON: isize = 0x0010;
pub const DLGC_UNDEFPUSHBUTTON: isize = 0x0020;
pub const DLGC_RADIOBUTTON: isize = 0x0040;
pub const DLGC_WANTCHARS: isize = 0x0080;
pub const DLGC_STATIC: isize = 0x0100;
pub const DLGC_BUTTON: isize = 0x2000;

const VK_RETURN: usize = 0x0D;
const VK_SPACE: usize = 0x20;
const VK_DELETE: usize = 0x2E;

// ---------------------------------------------------------------------------
// Helpers & per-control state tables
// ---------------------------------------------------------------------------

/// Identify whether a registered window class maps to a built-in native AppKit control.
pub fn control_kind_for_class(name: &str) -> Option<NativeControlKind> {
    if name.eq_ignore_ascii_case("Button") {
        Some(NativeControlKind::Button)
    } else if name.eq_ignore_ascii_case("Edit") {
        Some(NativeControlKind::Edit)
    } else if name.eq_ignore_ascii_case("Static") {
        Some(NativeControlKind::Static)
    } else {
        None
    }
}

/// Strip Win32 `&` accelerator mnemonics for AppKit display (`"&OK"` -> `"OK"`, `"A && B"` -> `"A & B"`).
pub fn strip_win32_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Default, Clone, Debug)]
struct ButtonState {
    // The compatibility state WORD also holds opaque application bits.
    other_bits: u16,
    check: u32,
    pushed: bool,
    // A captured press survives pointer motion outside the client area.
    pointer_down: bool,
    image: usize,
    image_type: u32,
    font: usize,
}

#[derive(Clone, Debug)]
struct EditState {
    word_break_proc: usize,
    word_break_ansi: bool,
    undo: Option<editing::Undo>,
    filter: Option<std::sync::Arc<editing::InputFilter>>,
    insert_observer: Option<(fn(usize, u32), u32)>,
    notifying_insert: bool,
    pending_high: Option<u16>,
    reversed: bool,
    margins: (u16, u16),
    tabs: std::sync::Arc<[i32]>,
    format: Option<RECT>,
    scroll_x: i32,
    scroll_y: i32,
    wheel_remainder: i32,
    ime_status: u16,
    sel_start: usize,
    sel_end: usize,
    limit: usize,
    modified: bool,
    password_char: u16,
    font: usize,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            word_break_proc: 0,
            word_break_ansi: false,
            undo: None,
            filter: None,
            insert_observer: None,
            notifying_insert: false,
            pending_high: None,
            reversed: false,
            margins: (0, 0),
            tabs: Default::default(),
            format: None,
            scroll_x: 0,
            scroll_y: 0,
            wheel_remainder: 0,
            ime_status: 0,
            sel_start: 0,
            sel_end: 0,
            limit: DEFAULT_EDIT_LIMIT,
            modified: false,
            password_char: 0,
            font: 0,
        }
    }
}

#[derive(Default, Clone, Debug)]
struct StaticState {
    // Only bitmaps loaded by the control itself need cleanup. STM_SETIMAGE
    // transfers the old handle to the caller and borrows the replacement.
    loaded_bitmap: bool,
    image: usize,
    image_type: u32,
    font: usize,
}

fn button_states() -> &'static Mutex<HashMap<usize, ButtonState>> {
    static B: OnceLock<Mutex<HashMap<usize, ButtonState>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashMap::new()))
}

// Wine 12.0-rc2 dlls/user32/button.c and dlls/win32u/window.c.
// Copyright 1993 Johannes Ruscheinski, David Metcalfe, 1993-1994 Alexandre
// Julliard. LGPL-2.1-or-later. (Get|Set)WindowWord and BM_* messages operate
// on one state, including the check and depressed bits.
pub(super) fn button_word(h: usize, replacement: Option<u16>) -> u16 {
    let (old, check) = {
        let mut buttons = button_states().lock().unwrap_or_else(|e| e.into_inner());
        let st = buttons.entry(h).or_default();
        let old = st.other_bits | (st.check & 3) as u16 | if st.pushed { BST_PUSHED as u16 } else { 0 };
        if let Some(value) = replacement {
            st.check = (value & 3) as u32;
            st.pushed = value & BST_PUSHED as u16 != 0;
            st.other_bits = value & !7;
        }
        (old, st.check)
    };
    if replacement.is_some_and(|next| old != next) {
        labels::invalidate(h);
    }
    if replacement.is_some() && (old & 3) as u32 != check && is_native_control(h) {
        crate::macos::control_set_check(h, check);
    }
    old
}

fn edit_states() -> &'static Mutex<HashMap<usize, EditState>> {
    static E: OnceLock<Mutex<HashMap<usize, EditState>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(HashMap::new()))
}

fn static_states() -> &'static Mutex<HashMap<usize, StaticState>> {
    static S: OnceLock<Mutex<HashMap<usize, StaticState>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Capture transient wide control text, including isolated WCHARs. Null
/// represents an empty value for SETTEXT, REPLACESEL and list insertions.
unsafe fn input_text(lp: LPARAM) -> Option<Vec<u16>> {
    if lp == 0 {
        return Some(Vec::new());
    }
    let Some(text) = guest::wide_units(lp as *const u16, 1 << 20) else {
        set_error(e::NOACCESS);
        return None;
    };
    Some(text)
}

/// Install owned character sets on a live edit. An absent pair removes
/// the constraint. No guest interface or AppKit object is retained.
pub(crate) fn set_edit_input_filter(
    hwnd: usize, allowed: Option<Vec<u16>>, denied: Option<Vec<u16>>,
) -> bool {
    let filter = editing::InputFilter::new(allowed, denied);
    let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = states.get_mut(&hwnd) else { return false };
    state.filter = filter;
    state.pending_high = None;
    true
}

/// A helper that intends to append using WM_SETTEXT must honor the user
/// input filter even though programmatic text replacement bypasses it.
pub(crate) fn edit_accepts_insert(hwnd: usize, suffix: &[u16]) -> bool {
    let filter = {
        let states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = states.get(&hwnd) else { return false };
        state.filter.clone()
    };
    filter.is_none_or(|f| f.apply(suffix) == suffix)
}

/// Native helpers such as shell auto-completion can observe committed
/// insertions on the owner thread. WM_SETTEXT, undo and pure deletions do
/// not trigger this callback. Nothing is registered on the AppKit side.
pub(crate) fn set_edit_insert_observer(
    hwnd: usize, observer: Option<fn(usize, u32)>, flags: u32,
) -> bool {
    let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = states.get_mut(&hwnd) else { return false };
    state.insert_observer = observer.map(|callback| (callback, flags));
    true
}

fn notify_edit_insert(hwnd: usize) {
    let (callback, flags) = {
        let mut states = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = states.get_mut(&hwnd) else { return };
        let Some(observer) = state.insert_observer else { return };
        if state.notifying_insert { return; }
        state.notifying_insert = true;
        observer
    };
    // An observer may replace the selection, install a new observer, or
    // destroy the control during the callback. Never hold the map lock.
    callback(hwnd, flags);
    if let Some(state) = edit_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&hwnd) {
        state.notifying_insert = false;
    }
}

/// Remove per-control state when an HWND is freed.
pub(crate) fn forget_control(hwnd: usize) {
    destroy_window_caret(hwnd);
    combo::forget(hwnd);
    list::forget(hwnd);
    scroll::forget(hwnd);
    mdi::forget(hwnd);
    button_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
    edit_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
    labels::forget_static(hwnd);
}

fn notify_parent_command(hwnd: usize, code: usize) {
    let Some((parent, id)) = window::get(hwnd).map(|w| {
        let d = w.data();
        (d.parent, d.id as u16)
    }) else {
        return;
    };
    if parent != 0 && window::exists(parent) {
        send_message(
            parent,
            wm::COMMAND,
            ((code & 0xFFFF) << 16) | (id as usize),
            hwnd as LPARAM,
        );
    }
}

fn is_native_control(hwnd: usize) -> bool {
    window::get(hwnd).is_some_and(|w| w.data().native_control)
}

// Radio selection controls which member participates in dialog tab traversal.
// Like Wine 12.0-rc2 dlls/user32/button.c, update this bit without sending
// style-changing messages from inside BM_SETCHECK.
fn radio_tab_stop(h: usize, checked: bool) {
    if let Some(w) = window::get(h) {
        let mut data = w.data();
        if checked {
            data.style |= ws::TABSTOP;
        } else {
            data.style &= !ws::TABSTOP;
        }
    }
}

fn uncheck_sibling_auto_radios(hwnd: usize, parent: usize) {
    if parent == 0 {
        return;
    }
    let siblings = window::children_of(parent);
    let Some(pos) = siblings.iter().position(|&c| c == hwnd) else {
        return;
    };
    // Walk backward to the start of the WS_GROUP, and forward until the next WS_GROUP.
    let mut start = pos;
    while start > 0 {
        if window::get(siblings[start]).is_some_and(|w| (w.data().style & ws::GROUP) != 0) {
            break;
        }
        start -= 1;
    }
    let mut end = pos + 1;
    while end < siblings.len() {
        if window::get(siblings[end]).is_some_and(|w| (w.data().style & ws::GROUP) != 0) {
            break;
        }
        end += 1;
    }
    for &sib in &siblings[start..end] {
        if sib == hwnd {
            continue;
        }
        let is_auto_radio = window::get(sib).is_some_and(|w| {
            w.class.name.eq_ignore_ascii_case("Button")
                && (w.data().style & BS_TYPEMASK) == BS_AUTORADIOBUTTON
        });
        if is_auto_radio {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(sib)
                .or_default()
                .check = BST_UNCHECKED;
            radio_tab_stop(sib, false);
            labels::invalidate(sib);
            if is_native_control(sib) {
                crate::macos::control_set_check(sib, BST_UNCHECKED);
            }
        }
    }
}

fn activate_button_click(hwnd: usize, native_check_override: Option<u32>) {
    let Some((btn_type, parent, native)) = window::get(hwnd).map(|w| {
        let d = w.data();
        (d.style & BS_TYPEMASK, d.parent, d.native_control)
    }) else {
        return;
    };

    match btn_type {
        BS_AUTOCHECKBOX => {
            let next = {
                let mut map = button_states().lock().unwrap_or_else(|e| e.into_inner());
                let st = map.entry(hwnd).or_default();
                st.check = native_check_override
                    .map(|c| c & 0x3)
                    .unwrap_or(if st.check == BST_CHECKED { BST_UNCHECKED } else { BST_CHECKED });
                st.check
            };
            if native && native_check_override.is_none() {
                crate::macos::control_set_check(hwnd, next);
            }
        }
        BS_AUTO3STATE => {
            let next = {
                let mut map = button_states().lock().unwrap_or_else(|e| e.into_inner());
                let st = map.entry(hwnd).or_default();
                st.check = native_check_override
                    .map(|c| c & 0x3)
                    .unwrap_or((st.check + 1) % 3);
                st.check
            };
            if native && native_check_override.is_none() {
                crate::macos::control_set_check(hwnd, next);
            }
        }
        BS_AUTORADIOBUTTON => {
            {
                let mut map = button_states().lock().unwrap_or_else(|e| e.into_inner());
                map.entry(hwnd).or_default().check = BST_CHECKED;
            }
            if native && native_check_override.is_none() {
                crate::macos::control_set_check(hwnd, BST_CHECKED);
            }
            radio_tab_stop(hwnd, true);
            uncheck_sibling_auto_radios(hwnd, parent);
        }
        BS_CHECKBOX | BS_3STATE | BS_RADIOBUTTON => {
            // Manual check/radio styles are controlled solely by the application via
            // BM_SETCHECK; if AppKit visually toggled the NSButton on click, restore
            // the stored Win32 check state before notifying the parent.
            if native && native_check_override.is_some() {
                let cur = button_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&hwnd)
                    .map(|s| s.check)
                    .unwrap_or(BST_UNCHECKED);
                crate::macos::control_set_check(hwnd, cur);
            }
        }
        _ => {}
    }

    labels::invalidate(hwnd);
    notify_parent_command(hwnd, BN_CLICKED);
}

// ---------------------------------------------------------------------------
// Native AppKit -> Win32 event bridges (called on the AppKit main thread)
// ---------------------------------------------------------------------------

/// Queue a native AppKit `NSButton` click onto the button's owning Win32 thread.
pub fn native_button_clicked(hwnd: usize, native_check_state: Option<u32>) {
    let Some(w) = window::get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    q.call(move || {
        if !window::effective_child_enabled(hwnd) || !window::effective_child_visible(hwnd) {
            return;
        }
        if input::focus_window() != hwnd {
            input::set_focus(hwnd);
        }
        if window::effective_child_enabled(hwnd) {
            activate_button_click(hwnd, native_check_state);
        }
    });
}

/// Queue a native AppKit `NSTextField` / `NSTextView` text edit and its live
/// UTF-16 selection range onto the owning Win32 thread.
///
/// Applies `ES_NUMBER`, `ES_UPPERCASE`, `ES_LOWERCASE`, and range-preserving
/// `EM_LIMITTEXT` against the edited span; whenever normalization alters the
/// text, the reconciled text and selection are pushed back to AppKit so
/// displayed text and `GetWindowText`/`EN_CHANGE` always agree.
pub fn native_edit_text_changed(hwnd: usize, text: String, sel_start: usize, sel_end: usize) {
    let Some(w) = window::get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    q.call(move || {
        let Some(w) = window::get(hwnd) else { return };
        let (style, native, prev_units) = {
            let d = w.data();
            (d.style, d.native_control, d.text.clone())
        };
        if (style & ES_READONLY) != 0 || !window::effective_child_enabled(hwnd) {
            return;
        }
        let raw_units: Vec<u16> = text.encode_utf16().collect();
        let (next_units, sel_start, sel_end) = if (style & ES_MULTILINE) != 0 {
            native_newlines_to_win32(&raw_units, sel_start, sel_end)
        } else {
            (raw_units, sel_start, sel_end)
        };
        let (limit, filter) = edit_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&hwnd)
            .map(|s| (s.limit, s.filter.clone()))
            .unwrap_or((DEFAULT_EDIT_LIMIT, None));
        let norm = normalize_native_input(
            &prev_units,
            &next_units,
            sel_start,
            sel_end,
            style,
            limit,
            filter.as_deref(),
        );
        let inserted = norm.text_changed && editing::remember_native(hwnd, &prev_units, &norm.units);
        if norm.reconcile_native {
            // Reconcile the displayed native AppKit text + selection with the normalized Win32 text.
            window::set_internal_text(hwnd, norm.units);
            if native {
                crate::macos::control_set_selection(hwnd, norm.sel_start, norm.sel_end);
            }
        } else {
            window::set_internal_text_from_native(hwnd, norm.units);
        }
        {
            let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
            let st = map.entry(hwnd).or_default();
            if norm.text_changed {
                st.modified = true;
            }
            st.reversed = false;
            st.sel_start = norm.sel_start;
            st.sel_end = norm.sel_end;
        }
        edit::sync(hwnd);
        if norm.text_changed {
            notify_parent_command(hwnd, EN_UPDATE);
            notify_parent_command(hwnd, EN_CHANGE);
            if inserted { notify_edit_insert(hwnd); }
        }
    });
}

/// Queue a native AppKit caret/selection change (without text modification) onto
/// the owning Win32 thread so `EM_GETSEL` and `EM_REPLACESEL` track the native caret.
pub fn native_edit_selection_changed(hwnd: usize, sel_start: usize, sel_end: usize) {
    let Some(w) = window::get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    q.call(move || {
        let Some(len) = window::internal_text(hwnd).map(|t| t.len()) else { return };
        let lo = sel_start.min(sel_end).min(len);
        let hi = sel_start.max(sel_end).min(len);
        let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
        let st = map.entry(hwnd).or_default();
        st.sel_start = lo;
        st.sel_end = hi;
        st.reversed = sel_start > sel_end;
        drop(map);
        edit::sync(hwnd);
    });
}

/// Queue a native AppKit focus gain on a child control onto the owning Win32 thread
/// so `GetFocus()` and `IsDialogMessage` target the focused control.
pub fn native_control_focused(hwnd: usize) {
    let Some(w) = window::get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    q.call(move || {
        if window::exists(hwnd) && input::focus_window() != hwnd {
            input::set_focus(hwnd);
        }
    });
}

/// Queue a native AppKit click on a `STATIC` control (delivers `STN_CLICKED` if `SS_NOTIFY`).
pub fn native_static_clicked(hwnd: usize) {
    let Some(w) = window::get(hwnd) else { return };
    let Some(q) = message::queue_of(w.tid) else { return };
    q.call(move || {
        let should_notify = window::effective_child_enabled(hwnd)
            && window::effective_child_visible(hwnd)
            && window::get(hwnd).is_some_and(|w| (w.data().style & SS_NOTIFY) != 0);
        if should_notify {
            notify_parent_command(hwnd, STN_CLICKED);
        }
    });
}

// ---------------------------------------------------------------------------
// BUTTON window procedure
// ---------------------------------------------------------------------------

fn button_hit(h: usize, point: LPARAM) -> bool {
    let x = point as i16 as i32;
    let y = (point >> 16) as i16 as i32;
    window::client_size(h).is_some_and(|(cw, ch)| x >= 0 && y >= 0 && x < cw && y < ch)
}

unsafe fn end_button_press(h: usize, release: bool) -> bool {
    let (armed, pressed) = {
        let mut states = button_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = states.get_mut(&h) else { return false };
        let armed = std::mem::take(&mut state.pointer_down);
        let pressed = armed && std::mem::take(&mut state.pushed);
        (armed, pressed)
    };
    if pressed { labels::invalidate(h); }
    if release && armed && input::GetCapture() == h as HWND { input::ReleaseCapture(); }
    pressed
}

pub(crate) unsafe extern "win64" fn button_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let h = hwnd as usize;
    match msg {
        wm::PAINT | paint::PRINTCLIENT | wm::ERASEBKGND => labels::paint_control(h, msg, wparam, true),
        wm::SETTEXT => {
            let result = DefWindowProcW(hwnd, msg, wparam, lparam);
            if result != 0 { labels::invalidate(h); }
            result
        }
        wm::ENABLE => {
            if wparam == 0 { end_button_press(h, true); }
            labels::invalidate(h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::CREATE => {
            button_states().lock().unwrap_or_else(|e| e.into_inner()).entry(h).or_default();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::BM_GETCHECK => {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.check)
                .unwrap_or(BST_UNCHECKED) as LRESULT
        }
        wm::BM_SETCHECK => {
            let Some(kind) = window::get(h).map(|w| w.data().style & BS_TYPEMASK) else { return 0 };
            let check = match kind {
                BS_CHECKBOX | BS_AUTOCHECKBOX | BS_RADIOBUTTON | BS_AUTORADIOBUTTON => wparam.min(1) as u32,
                BS_3STATE | BS_AUTO3STATE => wparam.min(2) as u32,
                _ => (wparam as u32) & 3,
            };
            if matches!(kind, BS_RADIOBUTTON | BS_AUTORADIOBUTTON) {
                radio_tab_stop(h, check != 0);
            }
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .check = check;
            labels::invalidate(h);
            if is_native_control(h) {
                crate::macos::control_set_check(h, check);
            }
            0
        }
        wm::BM_GETSTATE => button_word(h, None) as LRESULT,
        wm::SETFOCUS | wm::KILLFOCUS => {
            if msg == wm::KILLFOCUS { end_button_press(h, true); }
            if !window::exists(h) { return 0; }
            {
                let mut buttons = button_states().lock().unwrap_or_else(|e| e.into_inner());
                let st = buttons.entry(h).or_default();
                if msg == wm::SETFOCUS {
                    st.other_bits |= BST_FOCUS as u16;
                } else {
                    st.other_bits &= !(BST_FOCUS as u16);
                }
            }
            labels::invalidate(h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::BM_SETSTATE => {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .pushed = wparam != 0;
            labels::invalidate(h);
            0
        }
        wm::BM_SETSTYLE => {
            let new_style = window::get(h).map(|w| {
                let mut d = w.data();
                d.style = (d.style & !BS_TYPEMASK) | ((wparam as u32) & BS_TYPEMASK);
                (d.style, d.native_control)
            });
            if let Some((style, true)) = new_style {
                crate::macos::control_set_style(h, style);
            }
            misc::NotifyWinEvent(0x800a /* EVENT_OBJECT_STATECHANGE */, hwnd, -4 /* OBJID_CLIENT */, 0);
            if lparam != 0 { window::InvalidateRect(hwnd, std::ptr::null(), TRUE); }
            0
        }
        wm::BM_CLICK => {
            activate_button_click(h, None);
            0
        }
        wm::BM_GETIMAGE => {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .filter(|s| s.image_type == wparam as u32)
                .map(|s| s.image as LRESULT)
                .unwrap_or(0)
        }
        wm::BM_SETIMAGE => {
            let mut map = button_states().lock().unwrap_or_else(|e| e.into_inner());
            let st = map.entry(h).or_default();
            let prev = st.image;
            st.image_type = wparam as u32;
            st.image = lparam as usize;
            drop(map);
            labels::invalidate(h);
            prev as LRESULT
        }
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            let Some(style) = window::get(h).filter(|w| w.data().enabled).map(|w| w.data().style) else { return 0 };
            if msg == wm::LBUTTONDBLCLK && (style & 0x4000 /* BS_NOTIFY */ != 0
                || matches!(style & BS_TYPEMASK, BS_RADIOBUTTON | BS_USERBUTTON | 11 /* BS_OWNERDRAW */))
            {
                notify_parent_command(h, 5 /* BN_DOUBLECLICKED */);
                return 0;
            }
            input::SetCapture(hwnd);
            if input::GetCapture() != hwnd { return 0; }
            input::set_focus(h);
            if input::GetCapture() != hwnd || !window::get(h).is_some_and(|w| w.data().enabled) {
                if input::GetCapture() == hwnd { input::ReleaseCapture(); }
                return 0;
            }
            if let Some(st) = button_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h) {
                st.pointer_down = true;
                st.pushed = true;
            }
            labels::invalidate(h);
            0
        }
        wm::MOUSEMOVE if wparam & 1 != 0 && input::GetCapture() == hwnd => {
            let inside = button_hit(h, lparam);
            let changed = {
                let mut states = button_states().lock().unwrap_or_else(|e| e.into_inner());
                states.get_mut(&h).is_some_and(|st| st.pointer_down && std::mem::replace(&mut st.pushed, inside) != inside)
            };
            if changed { labels::invalidate(h); }
            0
        }
        wm::LBUTTONUP => {
            if end_button_press(h, true) && button_hit(h, lparam) && window::get(h).is_some_and(|w| w.data().enabled) {
                activate_button_click(h, None);
            }
            0
        }
        wm::CAPTURECHANGED | 0x001f /* WM_CANCELMODE */ => {
            end_button_press(h, msg != wm::CAPTURECHANGED);
            0
        }
        wm::KEYUP if wparam == VK_SPACE => {
            if window::get(h).is_some_and(|w| w.data().enabled) {
                activate_button_click(h, None);
            }
            0
        }
        wm::SETFONT => {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .font = wparam;
            if lparam != 0 { labels::invalidate(h); }
            0
        }
        wm::GETFONT => {
            button_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.font as LRESULT)
                .unwrap_or(0)
        }
        wm::GETDLGCODE => {
            let btn_type = window::get(h).map(|w| w.data().style & BS_TYPEMASK).unwrap_or(BS_PUSHBUTTON);
            match btn_type {
                BS_DEFPUSHBUTTON | BS_DEFSPLITBUTTON | BS_DEFCOMMANDLINK => {
                    DLGC_BUTTON | DLGC_DEFPUSHBUTTON
                }
                BS_PUSHBUTTON | BS_USERBUTTON | BS_SPLITBUTTON | BS_COMMANDLINK => {
                    DLGC_BUTTON | DLGC_UNDEFPUSHBUTTON
                }
                BS_RADIOBUTTON | BS_AUTORADIOBUTTON => DLGC_BUTTON | DLGC_RADIOBUTTON,
                BS_GROUPBOX => DLGC_STATIC,
                _ => DLGC_BUTTON,
            }
        }
        wm::NCDESTROY => {
            button_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// EDIT window procedure
// ---------------------------------------------------------------------------

/// Compute line start/end ranges (excluding `\r` and `\n`) in UTF-16 code units.
fn edit_line_ranges(text: &[u16]) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        if text[i] == b'\r' as u16 {
            lines.push((start, i));
            i += 1;
            if i < text.len() && text[i] == b'\n' as u16 {
                i += 1;
            }
            start = i;
        } else if text[i] == b'\n' as u16 {
            lines.push((start, i));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push((start, text.len()));
    lines
}

pub(crate) unsafe extern "win64" fn edit_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let h = hwnd as usize;
    if matches!(msg, wm::CHAR | wm::KEYDOWN) && matches!(wparam, VK_RETURN | 0x1b) {
        if let Some((parent, true)) = combo::edit_owner(h) {
            return send_message(parent, wm::KEYDOWN, wparam, lparam);
        }
    }
    if msg == wm::SYSKEYDOWN && matches!(wparam, 0x26 | 0x28) && lparam & (1 << 29) != 0 {
        if let Some((parent, _)) = combo::edit_owner(h) {
            return send_message(parent, msg, wparam, lparam);
        }
    }
    if let Some(result) = editing::message(h, msg, wparam, lparam) {
        return result;
    }
    if let Some(result) = edit::message(h, msg, wparam, lparam) {
        return result;
    }
    match msg {
        wm::CREATE => {
            let style = window::get(h).map(|w| w.data().style).unwrap_or(0);
            let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
            let st = map.entry(h).or_default();
            if (style & ES_MULTILINE) == 0 && (style & ES_PASSWORD) != 0 {
                st.password_char = b'*' as u16;
            }
            drop(map);
            if style & (ws::HSCROLL | ws::VSCROLL) != 0 { edit::sync(h); }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::SETTEXT => {
            let Some(text) = input_text(lparam) else { return 0 };
            window::set_internal_text(h, text);
            {
                let mut map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
                let st = map.entry(h).or_default();
                st.sel_start = 0;
                st.sel_end = 0;
                st.reversed = false;
                st.undo = None;
                st.pending_high = None;
                st.modified = false;
                st.scroll_x = 0;
                st.scroll_y = 0;
            }
            if is_native_control(h) {
                crate::macos::control_set_selection(h, 0, 0);
            }
            edit::sync(h);
            window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
            notify_parent_command(h, EN_UPDATE);
            notify_parent_command(h, EN_CHANGE);
            1
        }
        wm::SETFOCUS => {
            edit::focus(h);
            notify_parent_command(h, EN_SETFOCUS);
            0
        }
        wm::KILLFOCUS => {
            destroy_window_caret(h);
            notify_parent_command(h, EN_KILLFOCUS);
            0
        }
        0x00d0 => { // EM_SETWORDBREAKPROC
            edit::set_word_break(h, lparam as usize, false);
            0
        }
        0x00d1 => { // EM_GETWORDBREAKPROC
            edit_states().lock().unwrap_or_else(|e| e.into_inner())
                .get(&h).map_or(0, |s| s.word_break_proc as LRESULT)
        }
        wm::EM_GETSEL => {
            if (wparam != 0 && !guest::valid(wparam, 4, true))
                || (lparam != 0 && !guest::valid(lparam as usize, 4, true))
            {
                set_error(e::NOACCESS);
                return 0;
            }
            let len = window::internal_text(h).map(|t| t.len()).unwrap_or(0);
            let (start, end) = {
                let map = edit_states().lock().unwrap_or_else(|e| e.into_inner());
                map.get(&h)
                    .map(|s| (s.sel_start.min(len), s.sel_end.min(len)))
                    .unwrap_or((0, 0))
            };
            if wparam != 0 {
                (wparam as *mut u32).write_unaligned(start as u32);
            }
            if lparam != 0 {
                (lparam as *mut u32).write_unaligned(end as u32);
            }
            if end > u16::MAX as usize { -1 } else { make_long(start as i32, end as i32) }
        }
        wm::EM_SETSEL => {
            if wparam as i32 == -1 {
                let end = edit_states().lock().unwrap_or_else(|e| e.into_inner())
                    .get(&h).map_or(0, EditState::active_end);
                editing::select(h, end, end);
            } else {
                editing::select(h, wparam as u32 as usize, lparam as u32 as usize);
            }
            1
        }
        wm::EM_GETMODIFY => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.modified as LRESULT)
                .unwrap_or(0)
        }
        wm::EM_SETMODIFY => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .modified = wparam != 0;
            0
        }
        wm::EM_LIMITTEXT => {
            let limit = if wparam == 0 { DEFAULT_EDIT_LIMIT } else { wparam };
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .limit = limit;
            if is_native_control(h) {
                crate::macos::control_set_limit(h, limit);
            }
            0
        }
        wm::EM_GETLIMITTEXT => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.limit)
                .unwrap_or(DEFAULT_EDIT_LIMIT) as LRESULT
        }
        wm::EM_SETREADONLY => {
            let readonly = wparam != 0;
            let native = window::get(h).map(|w| {
                let mut d = w.data();
                if readonly {
                    d.style |= ES_READONLY;
                } else {
                    d.style &= !ES_READONLY;
                }
                d.native_control
            });
            if native == Some(true) {
                crate::macos::control_set_readonly(h, readonly);
            }
            1
        }
        wm::EM_SETPASSWORDCHAR => {
            let pw = (wparam & 0xFFFF) as u16;
            let (is_multiline, native) = window::get(h)
                .map(|w| {
                    let mut d = w.data();
                    let multiline = (d.style & ES_MULTILINE) != 0;
                    if !multiline {
                        if pw != 0 {
                            d.style |= ES_PASSWORD;
                        } else {
                            d.style &= !ES_PASSWORD;
                        }
                    }
                    (multiline, d.native_control)
                })
                .unwrap_or((false, false));
            if !is_multiline {
                edit_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(h)
                    .or_default()
                    .password_char = pw;
                if native {
                    crate::macos::control_set_password_mode(h, pw != 0);
                }
                edit::sync(h);
            }
            0
        }
        wm::EM_GETPASSWORDCHAR => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.password_char as LRESULT)
                .unwrap_or(0)
        }
        wm::SETFONT => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .font = wparam;
            if input::focus_window() == h { edit::focus(h); }
            edit::sync(h);
            if lparam as u16 != 0 { window::InvalidateRect(hwnd, std::ptr::null(), TRUE); }
            0
        }
        wm::GETFONT => {
            edit_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.font as LRESULT)
                .unwrap_or(0)
        }
        wm::GETDLGCODE => {
            let mut code = DLGC_WANTARROWS | DLGC_WANTCHARS | 8 /* DLGC_HASSETSEL */;
            let style = window::get(h).map(|w| w.data().style).unwrap_or(0);
            if style & ES_MULTILINE != 0 {
                code |= DLGC_WANTMESSAGE;
            }
            let dropped = lparam != 0 && matches!(combo::edit_owner(h), Some((_, true)));
            if lparam != 0 && (dropped || style & ES_WANTRETURN != 0) {
                if !guest::valid(lparam as usize, std::mem::size_of::<MSG>(), false) {
                    set_error(e::NOACCESS);
                    return code;
                }
                let m = (lparam as *const MSG).read_unaligned();
                if m.message == wm::KEYDOWN && (m.wparam == VK_RETURN || (dropped && m.wparam == 0x1b)) {
                    code |= DLGC_WANTMESSAGE;
                }
            }
            code
        }
        wm::SIZE => {
            edit::sync(h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::NCDESTROY => {
            destroy_window_caret(h);
            edit_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// STATIC window procedure
// ---------------------------------------------------------------------------

pub(crate) unsafe extern "win64" fn static_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let h = hwnd as usize;
    match msg {
        wm::PAINT | paint::PRINTCLIENT | wm::ERASEBKGND => labels::paint_control(h, msg, wparam, false),
        wm::SETTEXT => {
            let result = DefWindowProcW(hwnd, msg, wparam, lparam);
            if result != 0 { labels::invalidate(h); }
            result
        }
        wm::ENABLE => {
            labels::invalidate(h);
            if window::get(h).is_some_and(|w| w.data().style & SS_NOTIFY != 0) {
                notify_parent_command(h, if wparam != 0 { STN_ENABLE } else { STN_DISABLE });
            }
            0
        }
        wm::CREATE => {
            static_states().lock().unwrap_or_else(|e| e.into_inner()).entry(h).or_default();
            labels::load_static_image(h, lparam);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        wm::STM_SETICON => labels::set_static_image(h, IMAGE_ICON, wparam, false),
        wm::STM_GETICON => labels::static_image(h, IMAGE_ICON),
        wm::STM_SETIMAGE => labels::set_static_image(h, wparam as u32, lparam as usize, false),
        wm::STM_GETIMAGE => labels::static_image(h, wparam as u32),
        wm::LBUTTONDOWN => {
            let should_notify = window::get(h).is_some_and(|w| {
                let d = w.data();
                d.enabled && (d.style & SS_NOTIFY) != 0
            });
            if should_notify {
                notify_parent_command(h, STN_CLICKED);
            }
            0
        }
        wm::LBUTTONDBLCLK => {
            let should_notify = window::get(h).is_some_and(|w| {
                let d = w.data();
                d.enabled && (d.style & SS_NOTIFY) != 0
            });
            if should_notify {
                notify_parent_command(h, STN_DBLCLK);
            }
            0
        }
        wm::SETFONT => {
            static_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(h)
                .or_default()
                .font = wparam;
            if lparam != 0 { labels::invalidate(h); }
            0
        }
        wm::GETFONT => {
            static_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&h)
                .map(|s| s.font as LRESULT)
                .unwrap_or(0)
        }
        wm::GETDLGCODE => DLGC_STATIC,
        wm::NCDESTROY => {
            labels::forget_static(h);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Generic default control window procedure (ListBox, ScrollBar, ComboBox)
// ---------------------------------------------------------------------------

pub(crate) unsafe extern "win64" fn default_control_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(w) = window::get(hwnd as usize) {
        if w.class.name.eq_ignore_ascii_case("MDIClient") {
            return mdi::wndproc(hwnd, msg, wparam, lparam);
        }
        if w.class.name.eq_ignore_ascii_case("ComboBox") {
            return combo::wndproc(hwnd, msg, wparam, lparam);
        }
        if w.class.name.eq_ignore_ascii_case("ListBox") || w.class.name.eq_ignore_ascii_case("ComboLBox") {
            return list::wndproc(hwnd, msg, wparam, lparam);
        }
        if w.class.name.eq_ignore_ascii_case("ScrollBar") {
            if let Some(result) = misc::user_api_proc(false, hwnd, msg, wparam, lparam, window::IsWindowUnicode(hwnd)) {
                return result;
            }
            return scroll::wndproc(hwnd, msg, wparam, lparam);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(super) fn directory_target(h: usize, combo: bool) -> bool {
    let list = if combo { combo::list_handle(h).unwrap_or(0) } else { h };
    list::accepts_directory(list)
}

pub(super) fn directory_selection(h: usize, combo: bool) -> Option<Vec<u16>> {
    let list = if combo { combo::list_handle(h)? } else { h };
    list::selected_text(list)
}

pub(super) unsafe fn control_message_input_a(
    hwnd: HWND, msg: u32, lparam: LPARAM,
) -> Option<Result<Vec<u16>, ()>> {
    if msg == mdi::WM_MDICREATE && lparam != 0 {
        return Some(mdi::capture_ansi(lparam));
    }
    if lparam != 0 && matches!(msg, 0x145 | 0x18d | 0x196) && dialog::unicode(hwnd as usize).is_some() {
        // CB_DIR, LB_DIR and LB_ADDFILE may be forwarded via a dialog.
        return Some(guest::text(lparam as *const u8, true, 1 << 20)
            .map(|s| crate::strings::to_wide_z(&s)).ok_or_else(|| set_error(e::NOACCESS)));
    }
    list::input_ansi(hwnd, msg, lparam)
}

pub(super) unsafe fn send_list_message_a(
    hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM,
) -> Option<LRESULT> {
    list::get_ansi(hwnd, msg, wparam, lparam)
}

pub(super) fn floating_combo_list(hwnd: usize) -> bool {
    combo::floating_list(hwnd)
}

pub(super) fn floating_combo_lists() -> Vec<usize> {
    combo::floating_lists()
}

pub(super) unsafe fn draw_window_scrollbars(hwnd: usize, dc: usize, outer: RECT) -> bool {
    scroll::draw_nonclient(hwnd, dc, outer)
}

pub(super) unsafe fn scroll_window_message(
    hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM,
) -> Option<LRESULT> {
    scroll::window_message(hwnd, msg, wparam, lparam)
}

pub(super) fn caret_info(tid: u32) -> Option<(usize, RECT, bool)> {
    caret::info(tid)
}

pub(super) fn toggle_caret(hwnd: usize) {
    caret::toggle(hwnd);
}

pub(super) fn paint_caret(hwnd: usize, painting: bool) {
    caret::paint(hwnd, painting);
}

pub(super) fn destroy_window_caret(hwnd: usize) {
    caret::destroy(Some(hwnd));
}

// A/W share this Win64 layout. The creation hook keeps an owned copy alive
// while CREATESTRUCT.lpCreateParams points to the original arguments.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MdiCreate {
    pub(super) class: usize,
    pub(super) title: usize,
    instance: usize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    style: u32,
    padding: u32,
    param: LPARAM,
}
const _: () = assert!(std::mem::size_of::<MdiCreate>() == 56);

pub(super) unsafe fn prepare_mdi_child(a: &mut window::CreateArgs) -> Option<Box<MdiCreate>> {
    mdi::prepare(a)
}

pub(super) unsafe fn mdi_child_created(hwnd: usize) {
    mdi::created(hwnd);
}

pub unsafe extern "win64" fn CalcChildScroll(hwnd: HWND, bar: i32) {
    mdi::calc_scroll(hwnd, bar);
}

pub unsafe extern "win64" fn ScrollChildren(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    mdi::scroll_children(hwnd, msg, wp, lp);
}

pub unsafe extern "win64" fn CreateMDIWindowW(
    class: LPCWSTR, title: LPCWSTR, style: u32, x: i32, y: i32, width: i32, height: i32,
    parent: HWND, instance: HINSTANCE, param: LPARAM,
) -> HWND {
    let args = MdiCreate {
        class: class as usize, title: title as usize, instance: instance as usize,
        x, y, width, height, style, padding: 0, param,
    };
    mdi::create(args, parent, false)
}

pub unsafe extern "win64" fn CreateMDIWindowA(
    class: LPCSTR, title: LPCSTR, style: u32, x: i32, y: i32, width: i32, height: i32,
    parent: HWND, instance: HINSTANCE, param: LPARAM,
) -> HWND {
    let args = MdiCreate {
        class: class as usize, title: title as usize, instance: instance as usize,
        x, y, width, height, style, padding: 0, param,
    };
    mdi::create(args, parent, true)
}

pub unsafe extern "win64" fn DefFrameProcA(
    hwnd: HWND, client: HWND, msg: u32, wp: WPARAM, lp: LPARAM,
) -> LRESULT {
    mdi::frame(hwnd, client, msg, wp, lp, true)
}

pub unsafe extern "win64" fn DefFrameProcW(
    hwnd: HWND, client: HWND, msg: u32, wp: WPARAM, lp: LPARAM,
) -> LRESULT {
    mdi::frame(hwnd, client, msg, wp, lp, false)
}

pub unsafe extern "win64" fn DefMDIChildProcA(
    hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM,
) -> LRESULT {
    mdi::child(hwnd, msg, wp, lp, true)
}

pub unsafe extern "win64" fn DefMDIChildProcW(
    hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM,
) -> LRESULT {
    mdi::child(hwnd, msg, wp, lp, false)
}

pub unsafe extern "win64" fn TranslateMDISysAccel(hwnd: HWND, msg: *const MSG) -> BOOL {
    mdi::translate(hwnd, msg)
}

// Wine 12.0-rc2 user32.spec exports EditWndProc as the ANSI edit procedure.
pub unsafe extern "win64" fn EditWndProc(
    hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM,
) -> LRESULT {
    edit::ansi(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn CreateCaret(hwnd: HWND, bitmap: usize, width: i32, height: i32) -> BOOL {
    caret::create(hwnd as usize, bitmap, width, height)
}

pub unsafe extern "win64" fn DestroyCaret() -> BOOL {
    caret::destroy(None)
}

pub unsafe extern "win64" fn GetCaretPos(pos: *mut POINT) -> BOOL {
    caret::get_pos(pos)
}

pub unsafe extern "win64" fn SetCaretPos(x: i32, y: i32) -> BOOL {
    caret::set_pos(x, y)
}

pub unsafe extern "win64" fn GetCaretBlinkTime() -> u32 {
    caret::blink()
}

pub unsafe extern "win64" fn SetCaretBlinkTime(time: u32) -> BOOL {
    caret::set_blink(time);
    TRUE
}

pub unsafe extern "win64" fn ShowCaret(hwnd: HWND) -> BOOL {
    caret::visible(hwnd as usize, true)
}

pub unsafe extern "win64" fn HideCaret(hwnd: HWND) -> BOOL {
    caret::visible(hwnd as usize, false)
}

pub unsafe extern "win64" fn GetListBoxInfo(hwnd: HWND) -> u32 {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    send_message(hwnd as usize, list::LB_GETLISTBOXINFO, 0, 0) as u32
}

pub unsafe extern "win64" fn GetComboBoxInfo(hwnd: HWND, info: *mut u8) -> BOOL {
    combo::info(hwnd, info)
}

pub(crate) unsafe fn nt_get_scroll_info(hwnd: HWND, bar: i32, info: *mut u8) -> BOOL {
    scroll::nt_get_info(hwnd, bar, info)
}

pub(crate) unsafe fn sb_get_parms(hwnd: HWND, bar: i32, sb_data: *mut u8, info: *mut u8) -> BOOL {
    scroll::sb_get_parms(hwnd, bar, sb_data, info)
}

pub unsafe extern "win64" fn GetScrollInfo(hwnd: HWND, bar: i32, info: *mut u8) -> BOOL {
    scroll::get_info(hwnd, bar, info)
}

pub unsafe extern "win64" fn SetScrollInfo(hwnd: HWND, bar: i32, info: *const u8, redraw: BOOL) -> i32 {
    scroll::set_info(hwnd, bar, info, redraw)
}

pub unsafe extern "win64" fn GetScrollPos(hwnd: HWND, bar: i32) -> i32 {
    scroll::get_pos(hwnd, bar)
}

pub unsafe extern "win64" fn SetScrollPos(hwnd: HWND, bar: i32, pos: i32, redraw: BOOL) -> i32 {
    scroll::set_pos(hwnd, bar, pos, redraw)
}

pub unsafe extern "win64" fn GetScrollRange(hwnd: HWND, bar: i32, min: *mut i32, max: *mut i32) -> BOOL {
    scroll::get_range(hwnd, bar, min, max)
}

pub unsafe extern "win64" fn SetScrollRange(
    hwnd: HWND, bar: i32, min: i32, max: i32, redraw: BOOL,
) -> BOOL {
    scroll::set_range(hwnd, bar, min, max, redraw)
}

pub unsafe extern "win64" fn ShowScrollBar(hwnd: HWND, bar: i32, show: BOOL) -> BOOL {
    scroll::show(hwnd, bar, show)
}

pub unsafe extern "win64" fn EnableScrollBar(hwnd: HWND, bar: u32, flags: u32) -> BOOL {
    scroll::enable(hwnd, bar as i32, flags)
}

pub unsafe extern "win64" fn GetScrollBarInfo(hwnd: HWND, object: i32, info: *mut u8) -> BOOL {
    scroll::get_bar_info(hwnd, object, info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::class::{
        GetClassInfoExA, GetClassInfoExW, GetClassInfoW, RegisterClassExW, UnregisterClassW,
        WNDCLASS, WNDCLASSEX,
    };
    use super::super::dialog::{GetDlgItem, GetDlgItemTextA};
    use super::super::message::{PeekMessageW, SendMessageA, SendMessageW, PM_REMOVE};
    use super::super::window::{
        CreateWindowExA, CreateWindowExW, DestroyWindow, EnableWindow, GetWindowLongPtrW,
        GetWindowTextA, GetWindowTextLengthW, GetWindowTextW, IsWindow, IsWindowEnabled,
        IsWindowVisible, SetWindowTextA, SetWindowTextW, ShowWindow, GWLP_WNDPROC, SW_HIDE,
        SW_SHOW,
    };

    static COMMAND_LOG: Mutex<Vec<(u16, u16, usize)>> = Mutex::new(Vec::new());

    // Test HWNDs run on short-lived owner threads. Unwind on the owner
    // thread, before a later activation can message the stale active HWND.
    pub(super) struct WindowGuard(pub(super) HWND);

    impl Drop for WindowGuard {
        fn drop(&mut self) {
            if window::exists(self.0 as usize) {
                unsafe { DestroyWindow(self.0); }
            }
        }
    }

    unsafe extern "win64" fn parent_capture_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == wm::COMMAND {
            let id = (wparam & 0xFFFF) as u16;
            let code = ((wparam >> 16) & 0xFFFF) as u16;
            COMMAND_LOG.lock().unwrap_or_else(|e| e.into_inner()).push((id, code, lparam as usize));
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe fn make_parent(class_name: &str) -> (HWND, Vec<u16>) {
        let cls_w = crate::strings::to_wide_z(class_name);
        let proc_handle = super::super::register_typed_host_wndproc(parent_capture_proc);
        let wc = WNDCLASSEX {
            cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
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
            icon_sm: 0,
        };
        let _ = RegisterClassExW(&wc);
        let title = crate::strings::to_wide_z("Parent");
        let h = CreateWindowExW(
            0,
            cls_w.as_ptr(),
            title.as_ptr(),
            ws::CAPTION | ws::SYSMENU | ws::VISIBLE,
            20,
            20,
            500,
            360,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!h.is_null(), "parent window creation failed");
        (h, cls_w)
    }

    #[test]
    fn builtin_control_classes_registered_for_unicode_and_ansi() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            let (parent, parent_cls) = make_parent("TestBuiltinClassesParent");
            let _parent_guard = WindowGuard(parent);

            // Query GetClassInfoW / GetClassInfoExW / GetClassInfoExA directly without
            // ever calling DialogBox* or CreateDialog*.
            for (name_w, name_a, expected_proc) in [
                ("EDIT", c"EDIT", super::super::WNDPROC_HANDLE_EDIT),
                ("Edit", c"edit", super::super::WNDPROC_HANDLE_EDIT),
                ("BUTTON", c"BUTTON", super::super::WNDPROC_HANDLE_BUTTON),
                ("Button", c"button", super::super::WNDPROC_HANDLE_BUTTON),
                ("STATIC", c"STATIC", super::super::WNDPROC_HANDLE_STATIC),
                ("Static", c"static", super::super::WNDPROC_HANDLE_STATIC),
                ("#32770", c"#32770", super::super::WNDPROC_HANDLE_DEF_DLG_W),
            ] {
                let w = crate::strings::to_wide_z(name_w);
                let mut wc: WNDCLASS = std::mem::zeroed();
                let atom_w = GetClassInfoW(std::ptr::null_mut(), w.as_ptr(), &mut wc);
                assert_ne!(atom_w, 0, "GetClassInfoW failed for {name_w}");
                assert_eq!(wc.wndproc, expected_proc);

                let mut wcex_w: WNDCLASSEX = std::mem::zeroed();
                wcex_w.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
                let atom_ex_w = GetClassInfoExW(std::ptr::null_mut(), w.as_ptr(), &mut wcex_w);
                assert_eq!(atom_ex_w, atom_w);
                assert_eq!(wcex_w.wndproc, expected_proc);

                let mut wcex_a: WNDCLASSEX = std::mem::zeroed();
                wcex_a.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
                let atom_ex_a = GetClassInfoExA(std::ptr::null_mut(), name_a.as_ptr() as LPCSTR, &mut wcex_a);
                assert_eq!(atom_ex_a, atom_w);
                assert_eq!(wcex_a.wndproc, expected_proc);
            }

            // Built-in system classes cannot be unregistered by an app.
            let edit_w = crate::strings::to_wide_z("EDIT");
            assert_eq!(UnregisterClassW(edit_w.as_ptr(), std::ptr::null_mut()), FALSE);

            // CreateWindowExW + CreateWindowExA succeed for EDIT, BUTTON, STATIC and atom lookups.
            let h_edit_w = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("Wide edit").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                10,
                10,
                200,
                24,
                parent,
                10,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_edit_w.is_null());
            assert_eq!(GetWindowLongPtrW(h_edit_w, GWLP_WNDPROC) as usize, super::super::WNDPROC_HANDLE_EDIT);

            let h_btn_a = CreateWindowExA(
                0,
                c"BUTTON".as_ptr() as LPCSTR,
                c"&OK".as_ptr() as LPCSTR,
                ws::CHILD | ws::VISIBLE | BS_DEFPUSHBUTTON,
                10,
                40,
                80,
                28,
                parent,
                11,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_btn_a.is_null());
            assert_eq!(GetWindowLongPtrW(h_btn_a, GWLP_WNDPROC) as usize, super::super::WNDPROC_HANDLE_BUTTON);

            let h_static_a = CreateWindowExA(
                0,
                c"STATIC".as_ptr() as LPCSTR,
                c"Status label".as_ptr() as LPCSTR,
                ws::CHILD | ws::VISIBLE | SS_LEFT,
                10,
                74,
                200,
                20,
                parent,
                12,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_static_a.is_null());
            assert_eq!(GetWindowLongPtrW(h_static_a, GWLP_WNDPROC) as usize, super::super::WNDPROC_HANDLE_STATIC);

            // Creating via MAKEINTATOM returned by GetClassInfoW also works.
            let mut wc_btn: WNDCLASS = std::mem::zeroed();
            let btn_atom = GetClassInfoW(
                std::ptr::null_mut(),
                crate::strings::to_wide_z("Button").as_ptr(),
                &mut wc_btn,
            ) as u16;
            let h_btn_atom = CreateWindowExW(
                0,
                btn_atom as usize as LPCWSTR,
                crate::strings::to_wide_z("AtomBtn").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                100,
                40,
                80,
                28,
                parent,
                13,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_btn_atom.is_null());

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(IsWindow(h_edit_w), FALSE);
            assert_eq!(IsWindow(h_btn_a), FALSE);
            assert_eq!(IsWindow(h_static_a), FALSE);
            assert_eq!(IsWindow(h_btn_atom), FALSE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn button_text_click_check_radio_enable_and_show() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            COMMAND_LOG.lock().unwrap().clear();
            let (parent, parent_cls) = make_parent("TestButtonBehaviorParent");
            let _parent_guard = WindowGuard(parent);

            let btn_cls = crate::strings::to_wide_z("BUTTON");
            let h_ok = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                crate::strings::to_wide_z("&OK").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_PUSHBUTTON,
                10,
                10,
                90,
                30,
                parent,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_chk = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                crate::strings::to_wide_z("Send crash log").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_AUTOCHECKBOX,
                10,
                50,
                150,
                24,
                parent,
                101,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_tri = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                crate::strings::to_wide_z("Tri").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_AUTO3STATE,
                10,
                80,
                100,
                24,
                parent,
                102,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_r1 = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                crate::strings::to_wide_z("Opt 1").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::GROUP | BS_AUTORADIOBUTTON,
                10,
                110,
                100,
                24,
                parent,
                103,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_r2 = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                crate::strings::to_wide_z("Opt 2").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_AUTORADIOBUTTON,
                120,
                110,
                100,
                24,
                parent,
                104,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );

            // WM_SETTEXT / WM_GETTEXT (W & A)
            let mut buf_w = [0u16; 32];
            assert_eq!(GetWindowTextW(h_ok, buf_w.as_mut_ptr(), 32), 3);
            assert_eq!(String::from_utf16_lossy(&buf_w[..3]), "&OK");
            assert_eq!(SetWindowTextA(h_ok, c"Continue".as_ptr() as LPCSTR), TRUE);
            let mut buf_a = [0u8; 32];
            assert_eq!(GetWindowTextA(h_ok, buf_a.as_mut_ptr(), 32), 8);
            assert_eq!(&buf_a[..8], b"Continue");

            // BM_CLICK sends BN_CLICKED to parent.
            SendMessageW(h_ok, wm::BM_CLICK, 0, 0);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(100, BN_CLICKED as u16, h_ok as usize)]);

            // Mouse press + release inside button client rect clicks it; outside cancels click.
            COMMAND_LOG.lock().unwrap().clear();
            SendMessageW(h_ok, wm::LBUTTONDOWN, 1, make_long(15, 10));
            assert_ne!(SendMessageW(h_ok, wm::BM_GETSTATE, 0, 0) as u32 & BST_PUSHED, 0);
            SendMessageW(h_ok, wm::LBUTTONUP, 0, make_long(15, 10));
            assert_eq!(SendMessageW(h_ok, wm::BM_GETSTATE, 0, 0) as u32 & BST_PUSHED, 0);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(100, BN_CLICKED as u16, h_ok as usize)]);

            COMMAND_LOG.lock().unwrap().clear();
            SendMessageW(h_ok, wm::LBUTTONDOWN, 1, make_long(15, 10));
            SendMessageW(h_ok, wm::LBUTTONUP, 0, make_long(500, 500));
            assert!(COMMAND_LOG.lock().unwrap().is_empty(), "release outside must not fire BN_CLICKED");

            // Capture follows a drag outside and back. Cancellation must
            // discard the armed press before a subsequent button-up arrives.
            SendMessageW(h_ok, wm::LBUTTONDOWN, 1, make_long(15, 10));
            SendMessageW(h_ok, wm::MOUSEMOVE, 1, make_long(-1, 10));
            assert_eq!(SendMessageW(h_ok, wm::BM_GETSTATE, 0, 0) as u32 & BST_PUSHED, 0);
            assert_eq!(input::GetCapture(), h_ok);
            SendMessageW(h_ok, wm::MOUSEMOVE, 1, make_long(15, 10));
            assert_ne!(SendMessageW(h_ok, wm::BM_GETSTATE, 0, 0) as u32 & BST_PUSHED, 0);
            SendMessageW(h_ok, 0x1f /* WM_CANCELMODE */, 0, 0);
            assert!(input::GetCapture().is_null());
            SendMessageW(h_ok, wm::LBUTTONUP, 0, make_long(15, 10));
            assert!(COMMAND_LOG.lock().unwrap().is_empty());

            // EnableWindow(FALSE) blocks mouse and keyboard activation.
            assert_eq!(EnableWindow(h_ok, FALSE), FALSE);
            assert_eq!(IsWindowEnabled(h_ok), FALSE);
            SendMessageW(h_ok, wm::LBUTTONDOWN, 1, make_long(15, 10));
            SendMessageW(h_ok, wm::LBUTTONUP, 0, make_long(15, 10));
            SendMessageW(h_ok, wm::KEYUP, VK_SPACE, 0);
            assert!(COMMAND_LOG.lock().unwrap().is_empty());
            assert_eq!(EnableWindow(h_ok, TRUE), TRUE);
            assert_eq!(IsWindowEnabled(h_ok), TRUE);
            SendMessageW(h_ok, wm::KEYUP, VK_SPACE, 0);
            assert_eq!(COMMAND_LOG.lock().unwrap().len(), 1);

            // ShowWindow toggles visibility.
            assert_eq!(IsWindowVisible(h_ok), TRUE);
            assert_eq!(ShowWindow(h_ok, SW_HIDE), TRUE);
            assert_eq!(IsWindowVisible(h_ok), FALSE);
            assert_eq!(ShowWindow(h_ok, SW_SHOW), FALSE);
            assert_eq!(IsWindowVisible(h_ok), TRUE);

            // Auto-checkbox toggles 0 -> 1 -> 0; auto-3state cycles 0 -> 1 -> 2 -> 0.
            assert_eq!(SendMessageW(h_chk, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);
            SendMessageW(h_chk, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_chk, wm::BM_GETCHECK, 0, 0), BST_CHECKED as LRESULT);
            SendMessageW(h_chk, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_chk, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);

            SendMessageW(h_tri, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_tri, wm::BM_GETCHECK, 0, 0), BST_CHECKED as LRESULT);
            SendMessageW(h_tri, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_tri, wm::BM_GETCHECK, 0, 0), BST_INDETERMINATE as LRESULT);
            SendMessageW(h_tri, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_tri, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);

            // Auto-radio group mutual exclusion.
            SendMessageW(h_r1, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_r1, wm::BM_GETCHECK, 0, 0), BST_CHECKED as LRESULT);
            assert_eq!(SendMessageW(h_r2, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);
            SendMessageW(h_r2, wm::BM_CLICK, 0, 0);
            assert_eq!(SendMessageW(h_r1, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);
            assert_eq!(SendMessageW(h_r2, wm::BM_GETCHECK, 0, 0), BST_CHECKED as LRESULT);
            assert_eq!(window::get(h_r1 as usize).unwrap().data().style & ws::TABSTOP, 0);
            assert_ne!(window::get(h_r2 as usize).unwrap().data().style & ws::TABSTOP, 0);

            // Native AppKit callback bridge delivers BN_CLICKED on the owning thread's queue poll.
            COMMAND_LOG.lock().unwrap().clear();
            native_button_clicked(h_ok as usize, None);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(100, BN_CLICKED as u16, h_ok as usize)]);

            // BM_SETSTYLE + BM_SETIMAGE / BM_GETIMAGE + WM_SETFONT / WM_GETFONT.
            SendMessageW(h_ok, wm::BM_SETSTYLE, BS_DEFPUSHBUTTON as usize, 1);
            assert_eq!(SendMessageW(h_ok, wm::GETDLGCODE, 0, 0), DLGC_BUTTON | DLGC_DEFPUSHBUTTON);
            assert_eq!(SendMessageW(h_ok, wm::BM_SETIMAGE, IMAGE_ICON as usize, 0x1234), 0);
            assert_eq!(SendMessageW(h_ok, wm::BM_GETIMAGE, IMAGE_ICON as usize, 0), 0x1234);
            SendMessageW(h_ok, wm::SETFONT, 0xABCD, 1);
            assert_eq!(SendMessageW(h_ok, wm::GETFONT, 0, 0), 0xABCD);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_text_selection_replacesel_multiline_readonly_and_native_bridge() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            COMMAND_LOG.lock().unwrap().clear();
            let (parent, parent_cls) = make_parent("TestEditBehaviorParent");
            let _parent_guard = WindowGuard(parent);

            let h_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("Line 1\r\nLine 2").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::VSCROLL | ES_MULTILINE,
                10,
                10,
                300,
                120,
                parent,
                200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_edit.is_null());

            // Line queries on multiline text.
            assert_eq!(SendMessageW(h_edit, wm::EM_GETLINECOUNT, 0, 0), 2);
            assert_eq!(SendMessageW(h_edit, wm::EM_LINEINDEX, 0, 0), 0);
            assert_eq!(SendMessageW(h_edit, wm::EM_LINEINDEX, 1, 0), 8);
            assert_eq!(SendMessageW(h_edit, wm::EM_LINEINDEX, 2, 0), -1);
            assert_eq!(SendMessageW(h_edit, wm::EM_LINELENGTH, 0, 0), 6);
            assert_eq!(SendMessageW(h_edit, wm::EM_LINELENGTH, 8, 0), 6);

            let mut line_w = [0u16; 16];
            line_w[0] = 16;
            let got_w = SendMessageW(h_edit, wm::EM_GETLINE, 1, line_w.as_mut_ptr() as LPARAM);
            assert_eq!(got_w, 6);
            assert_eq!(String::from_utf16_lossy(&line_w[..6]), "Line 2");

            let mut line_a = [0u8; 16];
            (line_a.as_mut_ptr() as *mut u16).write_unaligned(16);
            let got_a = SendMessageA(h_edit, wm::EM_GETLINE, 0, line_a.as_mut_ptr() as LPARAM);
            assert_eq!(got_a, 6);
            assert_eq!(&line_a[..6], b"Line 1");

            // EM_SETSEL + EM_GETSEL + EM_REPLACESEL (both W and A) + modify flag.
            assert_eq!(SendMessageW(h_edit, wm::EM_GETMODIFY, 0, 0), 0);
            let end = GetWindowTextLengthW(h_edit) as usize;
            SendMessageW(h_edit, wm::EM_SETSEL, end, end as LPARAM);
            let mut s0 = 0u32;
            let mut s1 = 0u32;
            SendMessageW(h_edit, wm::EM_GETSEL, &mut s0 as *mut u32 as usize, &mut s1 as *mut u32 as LPARAM);
            assert_eq!((s0 as usize, s1 as usize), (end, end));

            COMMAND_LOG.lock().unwrap().clear();
            SendMessageA(h_edit, wm::EM_REPLACESEL, 0, c"\r\nLine 3".as_ptr() as LPARAM);
            assert_eq!(SendMessageW(h_edit, wm::EM_GETMODIFY, 0, 0), 1);
            assert_eq!(SendMessageW(h_edit, wm::EM_GETLINECOUNT, 0, 0), 3);
            assert!(COMMAND_LOG.lock().unwrap().contains(&(200, EN_UPDATE as u16, h_edit as usize)));
            assert!(COMMAND_LOG.lock().unwrap().contains(&(200, EN_CHANGE as u16, h_edit as usize)));

            // WM_CHAR typing + backspace, then EM_SETREADONLY blocks edits.
            SendMessageW(h_edit, wm::CHAR, b'!' as usize, 0);
            let mut txt = [0u16; 64];
            let len = GetWindowTextW(h_edit, txt.as_mut_ptr(), 64) as usize;
            assert_eq!(String::from_utf16_lossy(&txt[..len]), "Line 1\r\nLine 2\r\nLine 3!");
            SendMessageW(h_edit, wm::CHAR, 0x08, 0); // Backspace
            let len2 = GetWindowTextW(h_edit, txt.as_mut_ptr(), 64) as usize;
            assert_eq!(String::from_utf16_lossy(&txt[..len2]), "Line 1\r\nLine 2\r\nLine 3");

            assert_eq!(SendMessageW(h_edit, wm::EM_SETREADONLY, 1, 0), 1);
            SendMessageW(h_edit, wm::CHAR, b'X' as usize, 0);
            let len3 = GetWindowTextW(h_edit, txt.as_mut_ptr(), 64) as usize;
            assert_eq!(len3, len2, "read-only EDIT must ignore WM_CHAR");
            assert_eq!(SendMessageW(h_edit, wm::EM_SETREADONLY, 0, 0), 1);

            // Native AppKit text-change bridge updates Win32 text, selection, and sends EN_CHANGE on queue poll.
            COMMAND_LOG.lock().unwrap().clear();
            native_edit_text_changed(h_edit as usize, "Typed via AppKit".to_string(), 16, 16);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let len4 = GetWindowTextW(h_edit, txt.as_mut_ptr(), 64) as usize;
            assert_eq!(String::from_utf16_lossy(&txt[..len4]), "Typed via AppKit");
            assert!(COMMAND_LOG.lock().unwrap().contains(&(200, EN_CHANGE as u16, h_edit as usize)));
            let mut ns0 = 0u32;
            let mut ns1 = 0u32;
            SendMessageW(h_edit, wm::EM_GETSEL, &mut ns0 as *mut u32 as usize, &mut ns1 as *mut u32 as LPARAM);
            assert_eq!((ns0, ns1), (16, 16));

            // WM_SETTEXT clears modified flag.
            assert_eq!(SetWindowTextW(h_edit, crate::strings::to_wide_z("Reset").as_ptr()), TRUE);
            assert_eq!(SendMessageW(h_edit, wm::EM_GETMODIFY, 0, 0), 0);

            // Limit text & password char (EM_SETPASSWORDCHAR applies to single-line EDITs only).
            SendMessageW(h_edit, wm::EM_LIMITTEXT, 64, 0);
            assert_eq!(SendMessageW(h_edit, wm::EM_GETLIMITTEXT, 0, 0), 64);
            SendMessageW(h_edit, wm::EM_SETPASSWORDCHAR, b'*' as usize, 0);
            assert_eq!(SendMessageW(h_edit, wm::EM_GETPASSWORDCHAR, 0, 0), 0);
            let h_single = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("pw").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                10,
                160,
                200,
                24,
                parent,
                201,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_single.is_null());
            SendMessageW(h_single, wm::EM_SETPASSWORDCHAR, b'*' as usize, 0);
            assert_eq!(SendMessageW(h_single, wm::EM_GETPASSWORDCHAR, 0, 0), b'*' as LRESULT);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn static_text_icon_notify_and_mnemonic_stripping() {
        assert_eq!(strip_win32_mnemonic("&OK"), "OK");
        assert_eq!(strip_win32_mnemonic("Save && &Exit"), "Save & Exit");
        assert_eq!(strip_win32_mnemonic("Plain"), "Plain");

        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            COMMAND_LOG.lock().unwrap().clear();
            let (parent, parent_cls) = make_parent("TestStaticBehaviorParent");
            let _parent_guard = WindowGuard(parent);

            let h_lbl = CreateWindowExW(
                0,
                crate::strings::to_wide_z("STATIC").as_ptr(),
                crate::strings::to_wide_z("Initial label").as_ptr(),
                ws::CHILD | ws::VISIBLE | SS_LEFT | SS_NOTIFY,
                10,
                10,
                250,
                24,
                parent,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_ico = CreateWindowExW(
                0,
                crate::strings::to_wide_z("STATIC").as_ptr(),
                std::ptr::null(),
                ws::CHILD | ws::VISIBLE | SS_ICON,
                10,
                40,
                32,
                32,
                parent,
                301,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_lbl.is_null() && !h_ico.is_null());
            assert_eq!(SendMessageW(h_lbl, wm::GETDLGCODE, 0, 0), DLGC_STATIC);

            // STM_SETICON / STM_GETICON + STM_SETIMAGE / STM_GETIMAGE.
            let hicon_err = cursor::LoadIconW(std::ptr::null_mut(), 32513 as LPCWSTR); // IDI_ERROR
            assert_ne!(hicon_err, 0);
            assert_eq!(SendMessageW(h_ico, wm::STM_SETICON, hicon_err, 0), 0);
            assert_eq!(SendMessageW(h_ico, wm::STM_GETICON, 0, 0) as usize, hicon_err);
            assert_eq!(SendMessageW(h_ico, wm::STM_GETIMAGE, IMAGE_ICON as usize, 0) as usize, hicon_err);

            // SS_NOTIFY click delivers STN_CLICKED when enabled, suppressed when disabled.
            SendMessageW(h_lbl, wm::LBUTTONDOWN, 1, make_long(5, 5));
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(300, STN_CLICKED as u16, h_lbl as usize)]);
            COMMAND_LOG.lock().unwrap().clear();
            EnableWindow(h_lbl, FALSE);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(300, STN_DISABLE as u16, h_lbl as usize)]);
            COMMAND_LOG.lock().unwrap().clear();
            SendMessageW(h_lbl, wm::LBUTTONDOWN, 1, make_long(5, 5));
            assert!(COMMAND_LOG.lock().unwrap().is_empty());

            // Native static click bridge when re-enabled.
            EnableWindow(h_lbl, TRUE);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(300, STN_ENABLE as u16, h_lbl as usize)]);
            COMMAND_LOG.lock().unwrap().clear();
            native_static_clicked(h_lbl as usize);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(300, STN_CLICKED as u16, h_lbl as usize)]);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn error_dialog_fixture_createwindowex_renders_controls_and_handles_dismiss() {
        // Reproduces a standard Win32 ErrorDialog created directly via CreateWindowEx
        // with STATIC, EDIT, and BUTTON child controls (previously failing with
        // `CreateWindowEx: class "EDIT" not registered` / `"BUTTON"` not registered).
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active(), "unit tests must stay headless");
        std::thread::spawn(|| unsafe {
            const ID_STATIC_HEADER: usize = 1000;
            const ID_EDIT_DETAILS: usize = 1001;
            const ID_BTN_COPY: usize = 1002;
            const ID_BTN_CLOSE: usize = 1; // IDOK

            static COPIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            COPIED.store(false, std::sync::atomic::Ordering::SeqCst);
            CLOSED.store(false, std::sync::atomic::Ordering::SeqCst);

            unsafe extern "win64" fn error_dialog_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if msg == wm::COMMAND {
                    let id = (wparam & 0xFFFF) as usize;
                    let code = (wparam >> 16) & 0xFFFF;
                    if code == BN_CLICKED {
                        if id == ID_BTN_COPY {
                            COPIED.store(true, std::sync::atomic::Ordering::SeqCst);
                            return 0;
                        }
                        if id == ID_BTN_CLOSE {
                            CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
                            DestroyWindow(hwnd);
                            return 0;
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            let dlg_cls = crate::strings::to_wide_z("GenericErrorDialogFixture");
            let wc = WNDCLASSEX {
                cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::register_typed_host_wndproc(error_dialog_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: dlg_cls.as_ptr() as usize,
                icon_sm: 0,
            };
            assert_ne!(RegisterClassExW(&wc), 0);

            let hdlg = CreateWindowExW(
                0,
                dlg_cls.as_ptr(),
                crate::strings::to_wide_z("Application Error").as_ptr(),
                ws::CAPTION | ws::SYSMENU,
                100,
                100,
                480,
                320,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!hdlg.is_null());

            let h_header = CreateWindowExW(
                0,
                crate::strings::to_wide_z("STATIC").as_ptr(),
                crate::strings::to_wide_z("A fatal error has occurred.").as_ptr(),
                ws::CHILD | ws::VISIBLE | SS_LEFT,
                16,
                12,
                448,
                24,
                hdlg,
                ID_STATIC_HEADER,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_details = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("Error code: 0x80070057").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::VSCROLL | ES_MULTILINE | ES_READONLY,
                16,
                44,
                448,
                190,
                hdlg,
                ID_EDIT_DETAILS,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_copy = CreateWindowExA(
                0,
                c"BUTTON".as_ptr() as LPCSTR,
                c"&Copy Details".as_ptr() as LPCSTR,
                ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_PUSHBUTTON,
                260,
                248,
                100,
                28,
                hdlg,
                ID_BTN_COPY,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_close = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("&Close").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::TABSTOP | BS_DEFPUSHBUTTON,
                372,
                248,
                92,
                28,
                hdlg,
                ID_BTN_CLOSE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_header.is_null(), "STATIC control must be created");
            assert!(!h_details.is_null(), "EDIT control must be created");
            assert!(!h_copy.is_null(), "ANSI BUTTON control must be created");
            assert!(!h_close.is_null(), "Unicode BUTTON control must be created");

            // Append additional diagnostic line to the read-only EDIT via EM_SETSEL + EM_REPLACESEL.
            let cur_len = GetWindowTextLengthW(h_details) as usize;
            SendMessageW(h_details, wm::EM_SETSEL, cur_len, cur_len as LPARAM);
            let extra = crate::strings::to_wide_z("\r\nModule: renderer.dll");
            SendMessageW(h_details, wm::EM_REPLACESEL, 0, extra.as_ptr() as LPARAM);

            ShowWindow(hdlg, SW_SHOW);
            assert_eq!(IsWindowVisible(hdlg), TRUE);
            assert_eq!(IsWindowVisible(h_details), TRUE);
            assert_eq!(IsWindowVisible(h_close), TRUE);

            // Verify GetDlgItem + GetDlgItemTextA work seamlessly on CreateWindowEx-created controls.
            assert_eq!(GetDlgItem(hdlg, ID_EDIT_DETAILS as i32), h_details);
            let mut details_a = [0u8; 128];
            let n = GetDlgItemTextA(hdlg, ID_EDIT_DETAILS as i32, details_a.as_mut_ptr(), 128) as usize;
            assert_eq!(&details_a[..n], b"Error code: 0x80070057\r\nModule: renderer.dll");

            // Click Copy, then click Close to dismiss the ErrorDialog.
            SendMessageW(h_copy, wm::BM_CLICK, 0, 0);
            assert!(COPIED.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!CLOSED.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(IsWindow(hdlg), TRUE);

            SendMessageW(h_close, wm::BM_CLICK, 0, 0);
            assert!(CLOSED.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(IsWindow(hdlg), FALSE);
            assert_eq!(IsWindow(h_details), FALSE);
            assert_eq!(IsWindow(h_copy), FALSE);
            assert_eq!(IsWindow(h_close), FALSE);

            assert_eq!(UnregisterClassW(dlg_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn native_edit_selection_sync_and_limit_reconciliation() {
        // Surrogate-pair-safe UTF-16 truncation.
        let mut emoji_units: Vec<u16> = "a😀b".encode_utf16().collect(); // ['a', 0xD83D, 0xDE00, 'b']
        assert!(truncate_utf16_at_limit(&mut emoji_units, 2));
        assert_eq!(String::from_utf16_lossy(&emoji_units), "a");

        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            COMMAND_LOG.lock().unwrap().clear();
            let (parent, parent_cls) = make_parent("TestEditSelLimitParent");
            let _parent_guard = WindowGuard(parent);

            let h_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                10,
                10,
                240,
                24,
                parent,
                250,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_edit.is_null());

            // 1. User types "abc" in AppKit (caret moves to offset 3); subsequent EM_REPLACESEL
            //    must append at offset 3 ("abcdef"), not insert at offset 0 ("defabc").
            native_edit_text_changed(h_edit as usize, "abc".to_string(), 3, 3);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let (mut s0, mut s1) = (0u32, 0u32);
            SendMessageW(h_edit, wm::EM_GETSEL, &mut s0 as *mut u32 as usize, &mut s1 as *mut u32 as LPARAM);
            assert_eq!((s0, s1), (3, 3));

            let suffix = crate::strings::to_wide_z("def");
            SendMessageW(h_edit, wm::EM_REPLACESEL, 0, suffix.as_ptr() as LPARAM);
            let mut buf = [0u16; 32];
            let n = GetWindowTextW(h_edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "abcdef");
            SendMessageW(h_edit, wm::EM_GETSEL, &mut s0 as *mut u32 as usize, &mut s1 as *mut u32 as LPARAM);
            assert_eq!((s0, s1), (6, 6));

            // 2. Native caret/selection move without text edit syncs to EM_GETSEL & EM_REPLACESEL.
            native_edit_selection_changed(h_edit as usize, 2, 5);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            SendMessageW(h_edit, wm::EM_GETSEL, &mut s0 as *mut u32 as usize, &mut s1 as *mut u32 as LPARAM);
            assert_eq!((s0, s1), (2, 5));
            let repl = crate::strings::to_wide_z("X");
            SendMessageW(h_edit, wm::EM_REPLACESEL, 0, repl.as_ptr() as LPARAM);
            let n2 = GetWindowTextW(h_edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n2]), "abXf");

            // 3. EM_LIMITTEXT truncates overlong native edits and clamps selection cleanly.
            SendMessageW(h_edit, wm::EM_LIMITTEXT, 5, 0);
            native_edit_text_changed(h_edit as usize, "123456789".to_string(), 9, 9);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let n3 = GetWindowTextW(h_edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n3]), "12345");
            SendMessageW(h_edit, wm::EM_GETSEL, &mut s0 as *mut u32 as usize, &mut s1 as *mut u32 as LPARAM);
            assert_eq!((s0, s1), (5, 5));

            // 4. Native focus bridge updates Win32 GetFocus().
            native_control_focused(h_edit as usize);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(input::GetFocus(), h_edit);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn native_edit_preserves_suffix_at_limit_and_enforces_char_styles() {
        let u = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };

        // 1. At limit=5 with "abcde", typing 'X' at index 0 must NOT delete suffix 'e'.
        let r1 = apply_native_edit_constraints(&u("abcde"), &u("Xabcde"), 1, 1, 0, 5);
        assert_eq!(String::from_utf16_lossy(&r1.units), "abcde");
        assert_eq!((r1.sel_start, r1.sel_end), (0, 0));
        assert!(!r1.text_changed);
        assert!(r1.reconcile_native);

        // 2. With limit=5 and "abc", pasting "XYZ" at index 1 keeps suffix "bc" -> "aXYbc".
        let r2 = apply_native_edit_constraints(&u("abc"), &u("aXYZbc"), 4, 4, 0, 5);
        assert_eq!(String::from_utf16_lossy(&r2.units), "aXYbc");
        assert_eq!((r2.sel_start, r2.sel_end), (3, 3));
        assert!(r2.text_changed);
        assert!(r2.reconcile_native);

        // 3. Replacing "bc" inside "abcde" with "WXYZ" at limit=5 -> "aWXde" (preserves "de").
        let r3 = apply_native_edit_constraints(&u("abcde"), &u("aWXYZde"), 5, 5, 0, 5);
        assert_eq!(String::from_utf16_lossy(&r3.units), "aWXde");
        assert_eq!((r3.sel_start, r3.sel_end), (3, 3));

        // 4. Live EDIT tests: ES_NUMBER, ES_UPPERCASE, ES_LOWERCASE, and range-preserving limit.
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let (parent, parent_cls) = make_parent("TestEditStyleConstraintsParent");
            let _parent_guard = WindowGuard(parent);
            let edit_cls = crate::strings::to_wide_z("EDIT");

            let h_lim = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                crate::strings::to_wide_z("abcde").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                10,
                10,
                200,
                24,
                parent,
                260,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_num = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                crate::strings::to_wide_z("").as_ptr(),
                ws::CHILD | ws::VISIBLE | ES_NUMBER,
                10,
                40,
                200,
                24,
                parent,
                261,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_up = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                crate::strings::to_wide_z("").as_ptr(),
                ws::CHILD | ws::VISIBLE | ES_UPPERCASE,
                10,
                70,
                200,
                24,
                parent,
                262,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let h_lo = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                crate::strings::to_wide_z("").as_ptr(),
                ws::CHILD | ws::VISIBLE | ES_LOWERCASE,
                10,
                100,
                200,
                24,
                parent,
                263,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );

            let mut msg = MSG::default();
            let mut buf = [0u16; 32];

            // Rejecting excess insertion at start preserves "abcde" and suppresses spurious EN_CHANGE.
            SendMessageW(h_lim, wm::EM_LIMITTEXT, 5, 0);
            COMMAND_LOG.lock().unwrap().clear();
            native_edit_text_changed(h_lim as usize, "Xabcde".to_string(), 1, 1);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let n = GetWindowTextW(h_lim, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "abcde");
            assert!(COMMAND_LOG.lock().unwrap().is_empty(), "rejected excess insert must not emit EN_CHANGE");

            // ES_NUMBER strips non-digits and rejects pure-letter typing.
            native_edit_text_changed(h_num as usize, "12a3b".to_string(), 5, 5);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let n = GetWindowTextW(h_num, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "123");
            COMMAND_LOG.lock().unwrap().clear();
            native_edit_text_changed(h_num as usize, "12x3".to_string(), 3, 3);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let n = GetWindowTextW(h_num, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "123");
            assert!(COMMAND_LOG.lock().unwrap().is_empty());

            // ES_UPPERCASE / ES_LOWERCASE convert native typed text.
            native_edit_text_changed(h_up as usize, "Hello".to_string(), 5, 5);
            native_edit_text_changed(h_lo as usize, "HeLLo".to_string(), 5, 5);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            let n_up = GetWindowTextW(h_up, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n_up]), "HELLO");
            let n_lo = GetWindowTextW(h_lo, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n_lo]), "hello");

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn nested_controls_reflect_child_container_visibility() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let (parent, parent_cls) = make_parent("TestNestedContainerVisParent");
            let _parent_guard = WindowGuard(parent);

            // Create an intermediate child container (e.g. a dialog tab page) with nested controls.
            let page = CreateWindowExW(
                0,
                parent_cls.as_ptr(),
                std::ptr::null(),
                ws::CHILD | ws::VISIBLE,
                10,
                10,
                300,
                200,
                parent,
                400,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let nested_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("Inside page").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                8,
                8,
                200,
                24,
                page,
                401,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let nested_btn = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("Apply").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                8,
                40,
                80,
                28,
                page,
                402,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!page.is_null() && !nested_edit.is_null() && !nested_btn.is_null());

            assert!(window::effective_child_visible(nested_edit as usize));
            assert!(window::effective_child_visible(nested_btn as usize));

            // Hiding the child container must make descendant controls effectively hidden.
            assert_eq!(ShowWindow(page, SW_HIDE), TRUE);
            assert!(!window::effective_child_visible(nested_edit as usize));
            assert!(!window::effective_child_visible(nested_btn as usize));
            assert_eq!(IsWindowVisible(nested_edit), FALSE);
            assert_eq!(IsWindowVisible(nested_btn), FALSE);

            // Showing the child container restores descendant effective visibility.
            assert_eq!(ShowWindow(page, SW_SHOW), FALSE);
            assert!(window::effective_child_visible(nested_edit as usize));
            assert!(window::effective_child_visible(nested_btn as usize));
            assert_eq!(IsWindowVisible(nested_edit), TRUE);

            // Toggling WS_VISIBLE via SetWindowLongW on the container also propagates.
            let cur_style = super::super::window::GetWindowLongW(page, super::super::window::GWL_STYLE) as u32;
            super::super::window::SetWindowLongW(page, super::super::window::GWL_STYLE, (cur_style & !ws::VISIBLE) as i32);
            assert!(!window::effective_child_visible(nested_edit as usize));
            super::super::window::SetWindowLongW(page, super::super::window::GWL_STYLE, (cur_style | ws::VISIBLE) as i32);
            assert!(window::effective_child_visible(nested_edit as usize));

            // Moving the child container updates descendant root-relative rects.
            assert_eq!(
                window::root_top_level_and_rect(nested_edit as usize),
                Some((parent as usize, RECT::new(18, 18, 218, 42)))
            );
            assert_eq!(super::super::window::MoveWindow(page, 50, 70, 300, 200, TRUE), TRUE);
            assert_eq!(
                window::root_top_level_and_rect(nested_edit as usize),
                Some((parent as usize, RECT::new(58, 78, 258, 102)))
            );

            // Manual BS_CHECKBOX / BS_3STATE / BS_RADIOBUTTON native clicks keep
            // application-controlled state unchanged when parent ignores BN_CLICKED.
            COMMAND_LOG.lock().unwrap().clear();
            let h_manual_chk = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("Manual").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_CHECKBOX,
                8,
                80,
                120,
                24,
                parent,
                403,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h_manual_chk.is_null());
            assert_eq!(SendMessageW(h_manual_chk, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);
            native_button_clicked(h_manual_chk as usize, Some(BST_CHECKED));
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(SendMessageW(h_manual_chk, wm::BM_GETCHECK, 0, 0), BST_UNCHECKED as LRESULT);
            assert_eq!(*COMMAND_LOG.lock().unwrap(), vec![(403, BN_CLICKED as u16, h_manual_chk as usize)]);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn set_focus_clears_native_edit_focus_and_em_setpasswordchar_updates_native_mode() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            use crate::macos::{capture_control_ops, RecordedControlOp};

            let (parent, parent_cls) = make_parent("FocusAndPasswordParent");
            let _parent_guard = WindowGuard(parent);
            let custom_child = CreateWindowExW(
                0,
                parent_cls.as_ptr(),
                crate::strings::to_wide_z("CustomChild").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                10,
                10,
                120,
                40,
                parent,
                500,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("secret").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::BORDER,
                10,
                60,
                200,
                24,
                parent,
                501,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let multiline_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("multi").as_ptr(),
                ws::CHILD | ws::VISIBLE | ES_MULTILINE,
                10,
                100,
                200,
                60,
                parent,
                502,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!parent.is_null() && !custom_child.is_null() && !edit.is_null() && !multiline_edit.is_null());

            // Simulate native AppKit backing (headless unit tests run with macos::active() == false).
            window::get(parent as usize).unwrap().data().native = true;
            window::get(edit as usize).unwrap().data().native_control = true;
            window::get(multiline_edit as usize).unwrap().data().native_control = true;

            // 1. Focus the native EDIT, then move focus to a custom child window -> must unfocus the native EDIT.
            let (_, ops) = capture_control_ops(|| {
                super::super::input::SetFocus(edit);
                assert_eq!(super::super::input::GetFocus(), edit);
                super::super::input::SetFocus(custom_child);
                assert_eq!(super::super::input::GetFocus(), custom_child);
            });
            assert_eq!(
                ops,
                vec![
                    RecordedControlOp::Focus(edit as usize),
                    RecordedControlOp::Unfocus(edit as usize),
                    RecordedControlOp::ClearWindowFocus(parent as usize),
                ]
            );

            // 2. Focus the native EDIT, then move focus to the top-level window -> must unfocus the native EDIT.
            let (_, ops) = capture_control_ops(|| {
                super::super::input::SetFocus(edit);
                super::super::input::SetFocus(parent);
                assert_eq!(super::super::input::GetFocus(), parent);
            });
            assert_eq!(
                ops,
                vec![
                    RecordedControlOp::Focus(edit as usize),
                    RecordedControlOp::Unfocus(edit as usize),
                    RecordedControlOp::ClearWindowFocus(parent as usize),
                ]
            );

            // 3. Focus the native EDIT, then SetFocus(NULL) -> must unfocus the native EDIT.
            let (_, ops) = capture_control_ops(|| {
                super::super::input::SetFocus(edit);
                super::super::input::SetFocus(std::ptr::null_mut());
                assert!(super::super::input::GetFocus().is_null());
            });
            assert_eq!(
                ops,
                vec![
                    RecordedControlOp::Focus(edit as usize),
                    RecordedControlOp::Unfocus(edit as usize),
                ]
            );

            // 4. EM_SETPASSWORDCHAR on a single-line EDIT toggles ES_PASSWORD, updates the native
            //    password mode bridge, and preserves text + selection.
            let mut buf = [0u16; 32];
            assert_eq!(SendMessageW(edit, wm::EM_GETPASSWORDCHAR, 0, 0), 0);
            SendMessageW(edit, wm::EM_SETSEL, 1, 4);
            let (_, ops) = capture_control_ops(|| {
                SendMessageW(edit, wm::EM_SETPASSWORDCHAR, b'*' as WPARAM, 0);
            });
            assert_eq!(ops, vec![RecordedControlOp::SetPasswordMode(edit as usize, true)]);
            assert_eq!(SendMessageW(edit, wm::EM_GETPASSWORDCHAR, 0, 0), b'*' as LRESULT);
            let style = super::super::window::GetWindowLongW(edit, super::super::window::GWL_STYLE) as u32;
            assert_ne!(style & ES_PASSWORD, 0);
            let n = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "secret");
            let (mut s, mut e) = (0u32, 0u32);
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (1, 4));

            // Clearing password char back to 0 unmasks the native field and clears ES_PASSWORD.
            let (_, ops) = capture_control_ops(|| {
                SendMessageW(edit, wm::EM_SETPASSWORDCHAR, 0, 0);
            });
            assert_eq!(ops, vec![RecordedControlOp::SetPasswordMode(edit as usize, false)]);
            assert_eq!(SendMessageW(edit, wm::EM_GETPASSWORDCHAR, 0, 0), 0);
            let style = super::super::window::GetWindowLongW(edit, super::super::window::GWL_STYLE) as u32;
            assert_eq!(style & ES_PASSWORD, 0);
            let n = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "secret");

            // 5. EM_SETPASSWORDCHAR has no effect on multiline EDIT controls.
            let (_, ops) = capture_control_ops(|| {
                SendMessageW(multiline_edit, wm::EM_SETPASSWORDCHAR, b'*' as WPARAM, 0);
            });
            assert!(ops.is_empty());
            assert_eq!(SendMessageW(multiline_edit, wm::EM_GETPASSWORDCHAR, 0, 0), 0);

            // 6. EM_REPLACESEL must safely read odd-addressed (unaligned) UTF-16 guest buffers.
            let mut raw = [0u8; 32];
            let payload = crate::strings::to_wide_z("XYZ");
            for (i, unit) in payload.iter().enumerate() {
                let bytes = unit.to_le_bytes();
                raw[1 + i * 2] = bytes[0];
                raw[1 + i * 2 + 1] = bytes[1];
            }
            let odd_ptr = raw.as_ptr().add(1);
            assert_eq!((odd_ptr as usize) % 2, 1, "pointer must be odd-addressed");
            SendMessageW(edit, wm::EM_SETSEL, 0, -1);
            SendMessageW(edit, wm::EM_REPLACESEL, 0, odd_ptr as LPARAM);
            let n = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "XYZ");

            // 7. Clicking a native BUTTON synchronizes Win32 focus before BN_CLICKED.
            let btn = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("Click Me").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_PUSHBUTTON,
                10,
                170,
                100,
                28,
                parent,
                503,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!btn.is_null());
            window::get(btn as usize).unwrap().data().native_control = true;
            super::super::input::SetFocus(edit);
            assert_eq!(super::super::input::GetFocus(), edit);
            COMMAND_LOG.lock().unwrap().clear();
            native_button_clicked(btn as usize, None);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert_eq!(super::super::input::GetFocus(), btn);
            assert_eq!(
                *COMMAND_LOG.lock().unwrap(),
                vec![
                    (501, EN_KILLFOCUS as u16, edit as usize),
                    (503, BN_CLICKED as u16, btn as usize),
                ]
            );

            // 8. Disabling a child container propagates effective enabled state to native descendants
            //    while preserving each child's own enabled flag and blocking native clicks/edits.
            let container = CreateWindowExW(
                0,
                parent_cls.as_ptr(),
                std::ptr::null(),
                ws::CHILD | ws::VISIBLE,
                220,
                10,
                160,
                160,
                parent,
                510,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let nested_btn = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("Nested").as_ptr(),
                ws::CHILD | ws::VISIBLE | BS_PUSHBUTTON,
                8,
                8,
                100,
                28,
                container,
                511,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let individually_disabled = CreateWindowExW(
                0,
                crate::strings::to_wide_z("BUTTON").as_ptr(),
                crate::strings::to_wide_z("Off").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::DISABLED | BS_PUSHBUTTON,
                8,
                44,
                100,
                28,
                container,
                512,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let nested_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("keep").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                8,
                80,
                120,
                24,
                container,
                513,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!container.is_null() && !nested_btn.is_null() && !individually_disabled.is_null() && !nested_edit.is_null());
            window::get(nested_btn as usize).unwrap().data().native_control = true;
            window::get(individually_disabled as usize).unwrap().data().native_control = true;
            window::get(nested_edit as usize).unwrap().data().native_control = true;

            let (_, ops) = capture_control_ops(|| {
                EnableWindow(container, FALSE);
            });
            assert!(ops.contains(&RecordedControlOp::SetEnabled(nested_btn as usize, false)));
            assert!(ops.contains(&RecordedControlOp::SetEnabled(individually_disabled as usize, false)));
            assert!(ops.contains(&RecordedControlOp::SetEnabled(nested_edit as usize, false)));
            // Own IsWindowEnabled state of nested_btn stays TRUE, while effective state is false.
            assert_eq!(window::IsWindowEnabled(nested_btn), TRUE);
            assert!(!window::effective_child_enabled(nested_btn as usize));
            assert!(!window::effective_child_enabled(nested_edit as usize));

            // Native clicks and edits inside the disabled container are ignored.
            COMMAND_LOG.lock().unwrap().clear();
            native_button_clicked(nested_btn as usize, None);
            native_edit_text_changed(nested_edit as usize, "mutated".to_string(), 7, 7);
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);
            assert!(COMMAND_LOG.lock().unwrap().is_empty());
            let n = GetWindowTextW(nested_edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "keep");

            // Re-enabling the container re-enables nested_btn and nested_edit,
            // while individually_disabled stays disabled.
            let (_, ops) = capture_control_ops(|| {
                EnableWindow(container, TRUE);
            });
            assert!(ops.contains(&RecordedControlOp::SetEnabled(nested_btn as usize, true)));
            assert!(ops.contains(&RecordedControlOp::SetEnabled(nested_edit as usize, true)));
            assert!(ops.contains(&RecordedControlOp::SetEnabled(individually_disabled as usize, false)));
            assert!(window::effective_child_enabled(nested_btn as usize));
            assert!(!window::effective_child_enabled(individually_disabled as usize));

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn multiline_edit_scroll_notifications_track_committed_positions_and_bounds() {
        const EM_SCROLL: u32 = 0xb5;
        const EM_GETTHUMB: u32 = 0xbe;
        const EM_GETFIRSTVISIBLELINE: u32 = 0xce;
        const WM_HSCROLL: u32 = 0x114;
        const WM_VSCROLL: u32 = 0x115;
        const EN_VSCROLL: u16 = 0x602;
        const EN_HSCROLL: u16 = 0x601;
        let _guard = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (parent, class) = make_parent("EditScrollParent");
            let _parent_guard = WindowGuard(parent);
            let hwnd = CreateWindowExW(
                0, crate::strings::to_wide_z("Edit").as_ptr(),
                crate::strings::to_wide_z("A").as_ptr(),
                ws::CHILD | ws::VISIBLE | ws::VSCROLL | ws::HSCROLL | ES_MULTILINE,
                5, 8, 120, 80, parent, 632, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            let send = |msg, wp, lp| SendMessageW(hwnd, msg, wp, lp);
            for action in 0..=3 {
                assert_eq!(send(EM_SCROLL, action, 0), 0);
            }
            let text = "a long line for horizontal scrolling\r\n".repeat(20);
            assert_eq!(SetWindowTextW(hwnd, crate::strings::to_wide_z(&text).as_ptr()), TRUE);
            let mut info = [28i32, 7, 0, 0, 0, 0, 0];
            assert_eq!(GetScrollInfo(hwnd, 1, info.as_mut_ptr().cast()), TRUE);
            assert_eq!((info[2], info[3], info[5]), (0, 20, 0));
            assert!((1..19).contains(&info[4]));
            COMMAND_LOG.lock().unwrap().clear();
            assert_eq!(send(EM_SCROLL, 1, 0), make_long(1, 1));
            assert_eq!(send(EM_GETFIRSTVISIBLELINE, 0, 0), 1);
            assert_eq!(GetScrollPos(hwnd, 1), 1);
            assert_eq!(send(WM_VSCROLL, 5 | 2 << 16, 0), 0); // SB_THUMBTRACK
            assert_eq!(send(EM_GETFIRSTVISIBLELINE, 0, 0), 2);
            assert_eq!(GetScrollPos(hwnd, 1), 1);
            assert_eq!(COMMAND_LOG.lock().unwrap().len(), 1);
            assert_eq!(send(WM_VSCROLL, 4 | 2 << 16, 0), 0); // SB_THUMBPOSITION
            assert_eq!(GetScrollPos(hwnd, 1), 2);
            assert_eq!(send(EM_GETTHUMB, 0, 0), 2);
            send(WM_HSCROLL, 1, 0);
            let horizontal = GetScrollPos(hwnd, 0);
            assert!(horizontal > 0);
            assert_eq!(send(EM_GETTHUMB, 0, 0), make_long(2, horizontal));
            let events = COMMAND_LOG.lock().unwrap().clone();
            assert_eq!(events, [
                (632, EN_VSCROLL, hwnd as usize),
                (632, EN_VSCROLL, hwnd as usize),
                (632, EN_HSCROLL, hwnd as usize),
            ]);
            send(WM_VSCROLL, 7, 0);
            assert_eq!(GetScrollPos(hwnd, 1), 21 - info[4]);
            assert_eq!(send(EM_SCROLL, 1, 0), 0);
            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(class.as_ptr(), std::ptr::null_mut()), TRUE);
        }).join().unwrap();
    }

    #[test]
    fn native_multiline_edits_normalize_crlf_and_translate_selections() {
        // Pure-helper bidirectional conversion and offset translation.
        let nat: Vec<u16> = "a\nb\nc".encode_utf16().collect();
        let (win32, wlo, whi) = native_newlines_to_win32(&nat, 2, 5);
        assert_eq!(String::from_utf16_lossy(&win32), "a\r\nb\r\nc");
        assert_eq!((wlo, whi), (3, 7));

        // Idempotent when already CRLF.
        let (win32_again, wlo2, whi2) = native_newlines_to_win32(&win32, wlo, whi);
        assert_eq!(win32_again, win32);
        assert_eq!((wlo2, whi2), (3, 7));

        // Inverse Win32 CRLF -> native LF + offsets.
        let (nat_back, nlo, nhi) = win32_newlines_to_native(&win32, 3, 7);
        assert_eq!(nat_back, nat);
        assert_eq!((nlo, nhi), (2, 5));
        assert_eq!(win32_offset_to_native(&win32, 0), 0);
        assert_eq!(win32_offset_to_native(&win32, 1), 1);
        assert_eq!(win32_offset_to_native(&win32, 2), 1); // between \r and \n snaps to \n
        assert_eq!(win32_offset_to_native(&win32, 3), 2);
        assert_eq!(win32_offset_to_native(&win32, 7), 5);
        assert_eq!(native_offset_to_win32(&win32, 0), 0);
        assert_eq!(native_offset_to_win32(&win32, 1), 1);
        assert_eq!(native_offset_to_win32(&win32, 2), 3);
        assert_eq!(native_offset_to_win32(&win32, 4), 6);
        assert_eq!(native_offset_to_win32(&win32, 5), 7);

        // Raw LF text explicitly set by Win32 preserves 1:1 native<->win32 offsets.
        let raw_lf: Vec<u16> = "a\nb".encode_utf16().collect();
        assert_eq!(native_offset_to_win32(&raw_lf, 2), 2);
        assert_eq!(native_offset_to_win32(&raw_lf, 3), 3);

        // EM_LIMITTEXT never splits a \r\n pair when rejecting a Return at limit.
        let prev_ab: Vec<u16> = "ab".encode_utf16().collect();
        let (next_ab_nl, nlo_nl, nhi_nl) =
            native_newlines_to_win32(&"ab\n".encode_utf16().collect::<Vec<_>>(), 3, 3);
        let norm_rej = apply_native_edit_constraints(&prev_ab, &next_ab_nl, nlo_nl, nhi_nl, ES_MULTILINE, 3);
        assert_eq!(String::from_utf16_lossy(&norm_rej.units), "ab");
        assert!(!norm_rej.text_changed);
        assert!(norm_rej.reconcile_native);
        let norm_ok = apply_native_edit_constraints(&prev_ab, &next_ab_nl, nlo_nl, nhi_nl, ES_MULTILINE, 4);
        assert_eq!(String::from_utf16_lossy(&norm_ok.units), "ab\r\n");
        assert_eq!((norm_ok.sel_start, norm_ok.sel_end), (4, 4));
        assert!(norm_ok.text_changed);
        assert!(!norm_ok.reconcile_native);

        // End-to-end ES_MULTILINE | ES_WANTRETURN edit control through native_edit_text_changed.
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let (parent, parent_cls) = make_parent("MultilineCrlfParent");
            let _parent_guard = WindowGuard(parent);
            let edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("").as_ptr(),
                ws::CHILD | ws::VISIBLE | ES_MULTILINE | ES_WANTRETURN,
                10,
                10,
                240,
                100,
                parent,
                600,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!edit.is_null());

            // Simulate AppKit inserting LF ("a\nb") with caret at native offset 2 (start of line 2).
            native_edit_text_changed(edit as usize, "a\nb".to_string(), 2, 2);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE);

            let mut buf = [0u16; 32];
            let n = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n]), "a\r\nb");
            assert_eq!(SendMessageW(edit, wm::EM_GETLINECOUNT, 0, 0), 2);
            assert_eq!(SendMessageW(edit, wm::EM_LINEINDEX, 1, 0), 3);
            let (mut s, mut e) = (0u32, 0u32);
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (3, 3));

            // EM_REPLACESEL at the translated caret inserts cleanly at the start of line 2.
            let ins = crate::strings::to_wide_z("X");
            SendMessageW(edit, wm::EM_REPLACESEL, 0, ins.as_ptr() as LPARAM);
            let n2 = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n2]), "a\r\nXb");
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (4, 4));

            // Backspace right after CRLF removes the entire \r\n pair in one step.
            assert_eq!(SetWindowTextW(edit, crate::strings::to_wide_z("a\r\nb").as_ptr()), TRUE);
            SendMessageW(edit, wm::EM_SETSEL, 3, 3);
            SendMessageW(edit, wm::CHAR, 0x08, 0);
            let n3 = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n3]), "ab");
            assert_eq!(SendMessageW(edit, wm::EM_GETLINECOUNT, 0, 0), 1);
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (1, 1));

            // Delete right before CRLF removes the entire \r\n pair in one step.
            assert_eq!(SetWindowTextW(edit, crate::strings::to_wide_z("a\r\nb").as_ptr()), TRUE);
            SendMessageW(edit, wm::EM_SETSEL, 1, 1);
            SendMessageW(edit, wm::KEYDOWN, VK_DELETE, 0);
            let n4 = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n4]), "ab");
            assert_eq!(SendMessageW(edit, wm::EM_GETLINECOUNT, 0, 0), 1);
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (1, 1));

            // Replacing a supplementary character sharing its high surrogate under
            // ES_UPPERCASE / ES_LOWERCASE must keep the whole surrogate pair intact.
            let prev_emoji: Vec<u16> = "😀".encode_utf16().collect();
            let next_emoji: Vec<u16> = "😁".encode_utf16().collect();
            for st in [ES_UPPERCASE, ES_LOWERCASE] {
                let norm = apply_native_edit_constraints(&prev_emoji, &next_emoji, 2, 2, st, 0);
                assert_eq!(norm.units, next_emoji);
                assert!(norm.text_changed);
                assert!(!norm.reconcile_native);
            }

            // In ES_NUMBER, replacing selected "2" in "123" with "a" must preserve "123"
            // and the original selection (1, 2) instead of deleting "2".
            let prev_123: Vec<u16> = "123".encode_utf16().collect();
            let next_1a3: Vec<u16> = "1a3".encode_utf16().collect();
            let norm_num = apply_native_edit_constraints(&prev_123, &next_1a3, 2, 2, ES_NUMBER, 0);
            assert_eq!(String::from_utf16_lossy(&norm_num.units), "123");
            assert_eq!((norm_num.sel_start, norm_num.sel_end), (1, 2));
            assert!(!norm_num.text_changed);
            assert!(norm_num.reconcile_native);

            // Actual deletion in ES_NUMBER (raw_inserted empty) still deletes "2".
            let next_13: Vec<u16> = "13".encode_utf16().collect();
            let norm_del = apply_native_edit_constraints(&prev_123, &next_13, 1, 1, ES_NUMBER, 0);
            assert_eq!(String::from_utf16_lossy(&norm_del.units), "13");
            assert_eq!((norm_del.sel_start, norm_del.sel_end), (1, 1));
            assert!(norm_del.text_changed);
            assert!(!norm_del.reconcile_native);

            // In ES_UPPERCASE, replacing selected "A" with "a" leaves text unchanged ("A")
            // while advancing the caret to (1, 1).
            let prev_a: Vec<u16> = "A".encode_utf16().collect();
            let next_a: Vec<u16> = "a".encode_utf16().collect();
            let norm_up = apply_native_edit_constraints(&prev_a, &next_a, 1, 1, ES_UPPERCASE, 0);
            assert_eq!(String::from_utf16_lossy(&norm_up.units), "A");
            assert_eq!((norm_up.sel_start, norm_up.sel_end), (1, 1));
            assert!(!norm_up.text_changed);
            assert!(norm_up.reconcile_native);

            // Win32 WM_CHAR Return at EM_LIMITTEXT must not insert a half CRLF ("\r")
            // and must preserve any selected text when the limit rejects the insertion.
            assert_eq!(SetWindowTextW(edit, crate::strings::to_wide_z("ab").as_ptr()), TRUE);
            SendMessageW(edit, wm::EM_LIMITTEXT, 2, 0);
            SendMessageW(edit, wm::EM_SETSEL, 1, 2);
            COMMAND_LOG.lock().unwrap().clear();
            SendMessageW(edit, wm::CHAR, 0x0D, 0);
            let n_sel = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n_sel]), "ab");
            SendMessageW(edit, wm::EM_GETSEL, &mut s as *mut u32 as WPARAM, &mut e as *mut u32 as LPARAM);
            assert_eq!((s, e), (1, 2));
            assert!(COMMAND_LOG.lock().unwrap().is_empty());

            SendMessageW(edit, wm::EM_LIMITTEXT, 3, 0);
            SendMessageW(edit, wm::EM_SETSEL, 2, 2);
            COMMAND_LOG.lock().unwrap().clear();
            SendMessageW(edit, wm::CHAR, 0x0D, 0);
            let n5 = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n5]), "ab");
            assert!(COMMAND_LOG.lock().unwrap().is_empty());
            SendMessageW(edit, wm::EM_LIMITTEXT, 4, 0);
            SendMessageW(edit, wm::CHAR, 0x0D, 0);
            let n6 = GetWindowTextW(edit, buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&buf[..n6]), "ab\r\n");

            // Disabling a focused EDIT (or its container) clears Win32 focus so subsequent
            // hardware keys do not edit the disabled control.
            super::super::input::SetFocus(edit);
            assert_eq!(super::super::input::GetFocus(), edit);
            EnableWindow(edit, FALSE);
            assert!(super::super::input::GetFocus().is_null());
            EnableWindow(edit, TRUE);

            let container = CreateWindowExW(
                0,
                parent_cls.as_ptr(),
                std::ptr::null(),
                ws::CHILD | ws::VISIBLE,
                10,
                120,
                200,
                60,
                parent,
                601,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let child_edit = CreateWindowExW(
                0,
                crate::strings::to_wide_z("EDIT").as_ptr(),
                crate::strings::to_wide_z("ok").as_ptr(),
                ws::CHILD | ws::VISIBLE,
                4,
                4,
                160,
                24,
                container,
                602,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!container.is_null() && !child_edit.is_null());
            super::super::input::SetFocus(child_edit);
            assert_eq!(super::super::input::GetFocus(), child_edit);
            EnableWindow(container, FALSE);
            assert!(super::super::input::GetFocus().is_null());

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(UnregisterClassW(parent_cls.as_ptr(), std::ptr::null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }
}
