//! Verified guest-local Win64 `windows.storage.dll!SHSysErrorMessageBox` export
//! replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `SHSysErrorMessageBox` (Wine 12 `windows.storage.spec` line 269:
//!   `@ stub SHSysErrorMessageBox`, named-only `-`; retail Windows 11 x64
//!   `windows.storage.dll` `10.0.26100.863`, SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, retail ord `#527`, RVA `0x568c40..0x568d95`;
//!   matching public `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`;
//!   internal caller at RVA `0x36b25f` passing `MAKEINTRESOURCEW(0x80c4)` as
//!   `pszTitle` and `MB_ICONHAND (0x10)` as `fuStyle`).
//! - Cross-corroborated against retail x64 `shlwapi.dll!ShellMessageBoxW`
//!   (RVA `0xfd10..0xff60` and `_ConstructMessageStringW` `0x101b4..0x10280`).
//!
//! # Verified retail x64 ABI & behavioral semantics
//! - Signature:
//!   `int WINAPI SHSysErrorMessageBox(HWND hwnd, LPCWSTR pszTitle, UINT idTemplate, DWORD err, LPCWSTR pszParam, UINT fuStyle)`
//! - Initializes return value `ret = IDCANCEL (2)` (`0x180568cbd`).
//! - Calls `_VarArgsFormatMessage(szErr, 0x208, err, ...)` (`0x18056547c`),
//!   which invokes `FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, NULL, err, 0, szErr, 0x208, &va)`:
//!   - When `err == ERROR_MR_MID_NOT_FOUND (0x13d)`: `%1 = L""`, `%2 = pszParam`, `%3..%5 = L""`.
//!   - Otherwise: `%1 = pszParam`, `%2..%5 = L""`.
//! - When `FormatMessageW` returns `0`:
//!   - Loads guest `shell32.dll` / `shell32.dll.mui` string `0x1084` (`_LoadErrMsg`,
//!     `0x180564db0`, 256-WCHAR template buffer) and formats `err` via
//!     `StringCchPrintfW(szErr, 0x208, szFmt, err)`.
//!   - If `0x1084` cannot be loaded, skips the dialog and returns `IDCANCEL (2)`
//!     (`0x180568cf3 -> 0x180568d61`).
//! - Before truncating `idTemplate` to 16 bits (`movzx ebx, bx` at `0x180568d25`):
//!   - If `idTemplate == 0x1086` and either `pszParam == NULL` or
//!     `StrStrW(szErr, pszParam) != NULL`, replaces `idTemplate` with `0x1087`.
//!   - Note: `StrStrW(szErr, L"")` returns `NULL`, so an empty non-NULL `pszParam`
//!     does not trigger the `0x1086 -> 0x1087` replacement.
//! - Loads `MAKEINTRESOURCEW(idTemplate & 0xFFFF)` from guest `shell32.dll.mui` /
//!   `shell32.dll` `RT_STRING` via the shared bounded PE/MUI reader (`undo200.rs`),
//!   formats `%1 = szErr` and `%2 = pszParam`, and resolves `pszTitle` per retail
//!   `ShellMessageBoxW` (`0x18000fd54..0x18000fe1f`):
//!   - `pszTitle >= 0x10000`: explicit guest UTF-16 string pointer.
//!   - `1..=0xFFFF`: `RT_STRING` resource ID loaded from guest `shell32.dll.mui` /
//!     `shell32.dll` (up to `0x50` WCHARs), falling back to `GetWindowTextW(hwnd, ...)`
//!     when absent, else `""`.
//!   - `NULL`: `GetWindowTextW(hwnd, ...)` when `hwnd != NULL`, else `""`.
//! - Presents a genuine modal Win32 USER32 dialog (`DialogBoxIndirectParamW`) with
//!   real `Static` and `Button` controls matching `fuStyle & MB_TYPEMASK`, default
//!   focus from `MB_DEFBUTTON1..4`, owner / `MB_TASKMODAL` disabling, and `MB_OK`
//!   close-to-`IDOK` normalization (`0x18000feaf..0x18000febe`).
//!
//! # Scope and invariants
//! - Zero invented fallback strings: missing/corrupt guest `shell32.dll.mui` /
//!   `shell32.dll` resources never synthesize placeholder templates.
//! - Zero headless acceptance: in non-interactive headless sessions without an
//!   active guest Win32 hook driver, fails honestly with `0` and
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)`, including for `MB_OK`.
//! - Private bounded ownership with monotonic integer modal tokens (zero Rust
//!   pointers in `lParam` or `DWLP_USER`), checked unaligned guest reads, and
//!   post-callback handle/driver revalidation.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::kernel32::process::FormatMessageW;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, DWORD, FALSE, HWND, LPCWSTR, TRUE};
use crate::user32::{
    self, controls, cursor, dialog, input, message, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

use super::undo200::{
    format_message_two_args, read_guest_wide_bounded, GuestStringResourceStore,
};

const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
const FORMAT_MESSAGE_ARGUMENT_ARRAY: u32 = 0x0000_2000;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const IDS_SYSERR_FALLBACK: u32 = 0x1084;
const IDS_SYSERR_WITH_PARAM: u32 = 0x1086;
const IDS_SYSERR_NO_PARAM: u32 = 0x1087;

const MAX_ERR_MSG_CCH: usize = 0x208; // szErr[0x208] (520 WCHARs)
const MAX_LOAD_ERR_FMT_CCH: usize = 0x100; // _LoadErrMsg LoadStringW(..., 0x100)
const MAX_TITLE_RES_CCH: usize = 0x50; // ShellMessageBoxW szTitle[0x50]
const MAX_GUEST_STR_CCH: usize = 4096;
const MAX_TEMPLATE_CCH: usize = 4096;
// `user32::dialog::TemplateCursor` caps template strings at 4096 code units incl. NUL.
const MAX_DIALOG_STR_CCH: usize = 4095;
const MAX_PRINTF_PAD_WIDTH: usize = 4096;

const MB_TYPEMASK: u32 = 0x0000_000F;
const MB_ICONMASK: u32 = 0x0000_00F0;
const MB_USERICON: u32 = 0x0000_0080;
const MB_SYSTEMMODAL: u32 = 0x0000_1000;
const MB_TASKMODAL: u32 = 0x0000_2000;
const MB_HELP: u32 = 0x0000_4000;
const MB_TOPMOST: u32 = 0x0004_0000;
const MB_RIGHT: u32 = 0x0008_0000;
const MB_RTLREADING: u32 = 0x0010_0000;
const MB_DEFAULT_DESKTOP_ONLY: u32 = 0x0002_0000;
const MB_SERVICE_NOTIFICATION: u32 = 0x0020_0000;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;
const SS_RIGHT: u32 = 0x0000_0002;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_RTLREADING: u32 = 0x0000_2000;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDABORT: i32 = 3;
const IDRETRY: i32 = 4;
const IDIGNORE: i32 = 5;
const IDYES: i32 = 6;
const IDNO: i32 = 7;
const IDTRYAGAIN: i32 = 10;
const IDCONTINUE: i32 = 11;

const IDICON: i32 = 20;
const IDTEXT: i32 = 0xFFFF;

enum TitleSource {
    Null,
    ResourceId(u16),
    Explicit(Vec<u16>),
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn has_active_guest_driver() -> bool {
    misc::can_invoke_guest_hooks_on_this_thread()
        && (misc::has_hooks(misc::WH_CALLWNDPROC)
            || misc::has_hooks(misc::WH_GETMESSAGE)
            || misc::has_hooks(misc::WH_MSGFILTER)
            || misc::has_hooks(misc::WH_SYSMSGFILTER))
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

fn validate_style(fu_style: u32) -> Result<(), u32> {
    if (fu_style & MB_TYPEMASK) > 6 || (fu_style & (MB_SYSTEMMODAL | MB_TASKMODAL)) == (MB_SYSTEMMODAL | MB_TASKMODAL) {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if (fu_style & (MB_HELP | MB_DEFAULT_DESKTOP_ONLY | MB_SERVICE_NOTIFICATION)) != 0
        || (fu_style & MB_ICONMASK) == MB_USERICON
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

fn box_buttons(style: u32) -> &'static [(&'static str, i32)] {
    match style & MB_TYPEMASK {
        0 => &[("OK", IDOK)],
        1 => &[("OK", IDOK), ("Cancel", IDCANCEL)],
        2 => &[("Abort", IDABORT), ("Retry", IDRETRY), ("Ignore", IDIGNORE)],
        3 => &[("Yes", IDYES), ("No", IDNO), ("Cancel", IDCANCEL)],
        4 => &[("Yes", IDYES), ("No", IDNO)],
        5 => &[("Retry", IDRETRY), ("Cancel", IDCANCEL)],
        6 => &[
            ("Cancel", IDCANCEL),
            ("Try Again", IDTRYAGAIN),
            ("Continue", IDCONTINUE),
        ],
        _ => &[("OK", IDOK)],
    }
}

/// Safe UTF-16 `StringCchPrintfW(szErr, 0x208, szFmt, err)` for `_LoadErrMsg`
/// (`0x180564db0`), accepting only integer specifiers for `err: DWORD` so a
/// malformed `.mui` resource can never dereference nonexistent pointer varargs.
fn format_single_int_spec(spec: &[u16], value: u32) -> Option<Vec<u16>> {
    let mut pos = 0usize;
    let mut left_align = false;
    let mut plus_sign = false;
    let mut space_sign = false;
    let mut alt_form = false;
    let mut zero_pad = false;

    while pos < spec.len() {
        match spec[pos] {
            0x2D => left_align = true, // '-'
            0x2B => plus_sign = true,  // '+'
            0x20 => space_sign = true, // ' '
            0x23 => alt_form = true,   // '#'
            0x30 => zero_pad = true,   // '0'
            _ => break,
        }
        pos += 1;
    }

    let mut width = 0usize;
    while pos < spec.len() && (0x30..=0x39).contains(&spec[pos]) {
        width = width
            .saturating_mul(10)
            .saturating_add((spec[pos] - 0x30) as usize)
            .min(MAX_PRINTF_PAD_WIDTH);
        pos += 1;
    }

    let mut precision: Option<usize> = None;
    if pos < spec.len() && spec[pos] == b'.' as u16 {
        pos += 1;
        let mut prec = 0usize;
        while pos < spec.len() && (0x30..=0x39).contains(&spec[pos]) {
            prec = prec
                .saturating_mul(10)
                .saturating_add((spec[pos] - 0x30) as usize)
                .min(MAX_PRINTF_PAD_WIDTH);
            pos += 1;
        }
        precision = Some(prec);
    }

    // Optional integer length modifier (`hh`, `h`, `ll`, `l`, `I64`, `I32`, `I`, `z`, `w`).
    if pos + 2 < spec.len()
        && spec[pos] == b'I' as u16
        && ((spec[pos + 1] == b'3' as u16 && spec[pos + 2] == b'2' as u16)
            || (spec[pos + 1] == b'6' as u16 && spec[pos + 2] == b'4' as u16))
    {
        pos += 3;
    } else if pos + 1 < spec.len()
        && ((spec[pos] == b'h' as u16 && spec[pos + 1] == b'h' as u16)
            || (spec[pos] == b'l' as u16 && spec[pos + 1] == b'l' as u16))
    {
        pos += 2;
    } else if pos < spec.len()
        && matches!(
            spec[pos],
            0x68 | 0x6C | 0x49 | 0x7A | 0x77 // 'h', 'l', 'I', 'z', 'w'
        )
    {
        pos += 1;
    }

    if pos + 1 != spec.len() {
        return None;
    }

    let conv = spec[pos];
    let mut prefix = String::new();
    let mut digits = match conv {
        0x64 | 0x69 => {
            // 'd' / 'i'
            let signed = value as i32;
            if signed < 0 {
                prefix.push('-');
            } else if plus_sign {
                prefix.push('+');
            } else if space_sign {
                prefix.push(' ');
            }
            if precision == Some(0) && value == 0 {
                String::new()
            } else {
                signed.unsigned_abs().to_string()
            }
        }
        0x75 => {
            // 'u'
            if precision == Some(0) && value == 0 {
                String::new()
            } else {
                value.to_string()
            }
        }
        0x78 => {
            // 'x'
            if alt_form && value != 0 {
                prefix.push_str("0x");
            }
            if precision == Some(0) && value == 0 {
                String::new()
            } else {
                format!("{value:x}")
            }
        }
        0x58 => {
            // 'X'
            if alt_form && value != 0 {
                prefix.push_str("0X");
            }
            if precision == Some(0) && value == 0 {
                String::new()
            } else {
                format!("{value:X}")
            }
        }
        0x6F => {
            // 'o'
            let mut s = if precision == Some(0) && value == 0 {
                String::new()
            } else {
                format!("{value:o}")
            };
            if alt_form && !s.starts_with('0') {
                s.insert(0, '0');
            }
            s
        }
        _ => return None,
    };

    if let Some(p) = precision {
        if digits.len() < p {
            let zeros = p - digits.len();
            let mut padded = String::with_capacity(p);
            for _ in 0..zeros {
                padded.push('0');
            }
            padded.push_str(&digits);
            digits = padded;
        }
    }

    let total = prefix.len().saturating_add(digits.len());
    let pad = width.saturating_sub(total);
    let mut rendered = String::with_capacity(total.saturating_add(pad));
    if left_align {
        rendered.push_str(&prefix);
        rendered.push_str(&digits);
        for _ in 0..pad {
            rendered.push(' ');
        }
    } else if zero_pad && precision.is_none() {
        rendered.push_str(&prefix);
        for _ in 0..pad {
            rendered.push('0');
        }
        rendered.push_str(&digits);
    } else {
        for _ in 0..pad {
            rendered.push(' ');
        }
        rendered.push_str(&prefix);
        rendered.push_str(&digits);
    }
    Some(rendered.encode_utf16().collect())
}

fn format_err_printf(template: &[u16], err_code: u32, max_chars: usize) -> Vec<u16> {
    if max_chars == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut arg_used = false;

    while i < template.len() && out.len() < max_chars {
        let ch = template[i];
        if ch != b'%' as u16 {
            out.push(ch);
            i += 1;
            continue;
        }
        if i + 1 >= template.len() {
            out.push(b'%' as u16);
            break;
        }
        if template[i + 1] == b'%' as u16 {
            out.push(b'%' as u16);
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < template.len() && matches!(template[j], 0x2D | 0x2B | 0x20 | 0x23 | 0x30) {
            j += 1;
        }
        while j < template.len() && (0x30..=0x39).contains(&template[j]) {
            j += 1;
        }
        if j < template.len() && template[j] == b'.' as u16 {
            j += 1;
            while j < template.len() && (0x30..=0x39).contains(&template[j]) {
                j += 1;
            }
        }
        if j + 2 < template.len()
            && template[j] == b'I' as u16
            && ((template[j + 1] == b'3' as u16 && template[j + 2] == b'2' as u16)
                || (template[j + 1] == b'6' as u16 && template[j + 2] == b'4' as u16))
        {
            j += 3;
        } else if j + 1 < template.len()
            && ((template[j] == b'h' as u16 && template[j + 1] == b'h' as u16)
                || (template[j] == b'l' as u16 && template[j + 1] == b'l' as u16))
        {
            j += 2;
        } else if j < template.len() && matches!(template[j], 0x68 | 0x6C | 0x49 | 0x7A | 0x77) {
            j += 1;
        }

        if j < template.len()
            && matches!(template[j], 0x64 | 0x69 | 0x75 | 0x78 | 0x58 | 0x6F)
        {
            let spec = &template[i + 1..=j];
            let arg = if !arg_used {
                arg_used = true;
                err_code
            } else {
                0
            };
            if let Some(piece) = format_single_int_spec(spec, arg) {
                let room = max_chars.saturating_sub(out.len());
                out.extend_from_slice(&piece[..piece.len().min(room)]);
            }
            i = j + 1;
        } else {
            out.push(b'%' as u16);
            i += 1;
        }
    }
    out
}

/// Retail `_VarArgsFormatMessage(szErr, 0x208, err, ...)` (`0x18056547c`).
unsafe fn format_system_error(err_code: DWORD, param: Option<&[u16]>) -> Option<Vec<u16>> {
    let empty_z: [u16; 1] = [0];
    let mut param_z = Vec::new();
    let param_ptr = if let Some(units) = param {
        param_z.reserve_exact(units.len() + 1);
        param_z.extend_from_slice(units);
        param_z.push(0);
        param_z.as_ptr() as u64
    } else {
        empty_z.as_ptr() as u64
    };
    let empty_ptr = empty_z.as_ptr() as u64;

    // Retail `0x180568c7c..0x180568cb8`: for ERROR_MR_MID_NOT_FOUND (0x13d),
    // %1 = L"" and %2 = pszParam; for all other errors, %1 = pszParam and %2 = L"".
    let args: [u64; 5] = if err_code == err::ERROR_MR_MID_NOT_FOUND {
        [empty_ptr, param_ptr, empty_ptr, empty_ptr, empty_ptr]
    } else {
        [param_ptr, empty_ptr, empty_ptr, empty_ptr, empty_ptr]
    };

    let mut buf = [0u16; MAX_ERR_MSG_CCH];
    let saved_err = last_error();
    let written = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_ARGUMENT_ARRAY,
        null(),
        err_code,
        0,
        buf.as_mut_ptr(),
        buf.len() as u32,
        args.as_ptr(),
    );
    set_last_error(saved_err);

    if written == 0 {
        return None;
    }
    let len = (written as usize).min(buf.len() - 1);
    let end = buf[..len].iter().position(|&u| u == 0).unwrap_or(len);
    Some(buf[..end].to_vec())
}

/// Reads up to `MAX_TITLE_RES_CCH` (80) WCHARs from the owner window title,
/// matching retail `shlwapi!ShellMessageBoxW` (`0x18000fd97..0x18000fdaf`).
unsafe fn owner_window_title(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; MAX_TITLE_RES_CCH];
    let copied = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if copied <= 0 {
        return String::new();
    }
    let n = (copied as usize).min(buf.len() - 1);
    let end = buf[..n].iter().position(|&u| u == 0).unwrap_or(n);
    String::from_utf16_lossy(&buf[..end])
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for &v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_wide_z_sanitized(bytes: &mut Vec<u8>, text: &str, max_units: usize) {
    let mut count = 0usize;
    for unit in text.encode_utf16() {
        if unit == 0 {
            continue;
        }
        if count >= max_units {
            break;
        }
        bytes.extend_from_slice(&unit.to_le_bytes());
        count += 1;
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

fn build_error_dialog_template(text: &str, caption: &str, style: u32) -> (Vec<u8>, i32, u32) {
    let buttons = box_buttons(style);
    let default_idx = ((style >> 8) & 3) as usize;
    let default_button = buttons.get(default_idx).unwrap_or(&buttons[0]).1;
    let icon = match style & MB_ICONMASK {
        0x10 => 32513u32, // IDI_ERROR
        0x20 => 32514u32, // IDI_QUESTION
        0x30 => 32515u32, // IDI_WARNING
        0x40 => 32516u32, // IDI_INFORMATION
        _ => 0u32,
    };

    let (mut columns, mut rows) = (0u16, 0usize);
    for line in text.lines() {
        let units = line.encode_utf16().count();
        columns = columns.max(units.min(72) as u16);
        rows += units.max(1).div_ceil(72);
    }
    let inset = if icon != 0 { 32u16 } else { 8u16 };
    let width = (columns.saturating_mul(4).saturating_add(inset + 10))
        .max(64u16.saturating_mul(buttons.len() as u16).saturating_add(12))
        .max(140);
    let height = (rows.clamp(2, 24) as u16 * 10 + 42).max(68);

    // Omit WS_VISIBLE so DialogBoxIndirectParamW completes WM_INITDIALOG before
    // ShowWindow emits WM_SHOWWINDOW.
    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
    let mut ex_style = ws::EX_DLGMODALFRAME;
    if style & (MB_TOPMOST | MB_SYSTEMMODAL) != 0 {
        ex_style |= WS_EX_TOPMOST;
    }
    if style & MB_RTLREADING != 0 {
        ex_style |= WS_EX_RTLREADING;
    }

    let cdit = buttons.len() as u16 + 1 + u16::from(icon != 0);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, width, height, 0, 0]);
    push_wide_z_sanitized(&mut bytes, caption, MAX_DIALOG_STR_CCH);

    let mut add_item = |class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra_style).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xFFFF, class_atom]);
        // Guard against leading 0xFFFF being interpreted as an ordinal resource ID.
        if title.starts_with('\u{ffff}') {
            push_words(&mut bytes, &[0x200B]);
            push_wide_z_sanitized(&mut bytes, title, MAX_DIALOG_STR_CCH - 1);
        } else {
            push_wide_z_sanitized(&mut bytes, title, MAX_DIALOG_STR_CCH);
        }
        push_words(&mut bytes, &[0]);
    };

    if icon != 0 {
        add_item(0x0082, IDICON, controls::SS_ICON, [8, 10, 20, 20], "");
    }
    let align = if style & MB_RIGHT != 0 { SS_RIGHT } else { 0 };
    add_item(
        0x0082,
        IDTEXT,
        SS_NOPREFIX | align,
        [inset, 10, width - inset - 8, height - 38],
        text,
    );

    let mut left = (width - buttons.len() as u16 * 64) / 2;
    for &(label, id) in buttons {
        let def_style = if id == default_button {
            controls::BS_DEFPUSHBUTTON
        } else {
            0
        };
        add_item(
            0x0080,
            id,
            ws::TABSTOP | def_style,
            [left + 2, height - 22, 60, 15],
            label,
        );
        left += 64;
    }

    (bytes, default_button, icon)
}

struct ErrorDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    default_button: i32,
    icon: u32,
    is_mb_ok: bool,
}

static NEXT_DIALOG_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_DIALOGS: RefCell<Vec<Rc<ErrorDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_DIALOGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

struct DisabledWindowsGuard(Vec<usize>);

impl Drop for DisabledWindowsGuard {
    fn drop(&mut self) {
        let saved = last_error();
        for &h in self.0.iter().rev() {
            if window::exists(h) {
                unsafe {
                    window::EnableWindow(h as HWND, TRUE);
                }
            }
        }
        set_last_error(saved);
    }
}

unsafe extern "win64" fn error_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_DIALOGS.with(|stack| {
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
                // In interactive GUI mode, a modal dialog cannot make progress without native buttons.
                let def_btn = dialog::GetDlgItem(hwnd, session.default_button);
                if !window::get(def_btn as usize).is_some_and(|w| w.data().native_control) {
                    set_last_error(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, 0);
                    return 1;
                }
            }
            if session.icon != 0 {
                let hicon = cursor::LoadIconW(null_mut(), session.icon as usize as LPCWSTR);
                let icon_ctrl = dialog::GetDlgItem(hwnd, IDICON);
                if hicon != 0 && !icon_ctrl.is_null() {
                    message::send_message(icon_ctrl as usize, wm::STM_SETICON, hicon, 0);
                }
            }
            let button = dialog::GetDlgItem(hwnd, session.default_button);
            if !button.is_null() {
                input::SetFocus(button);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 || !matches!(id, IDOK..=IDNO | IDTRYAGAIN | IDCONTINUE) {
                return 1;
            }
            let target = dialog::GetDlgItem(hwnd, id);
            if target.is_null() {
                // Retail ShellMessageBoxW (`0x18000feaf..0x18000febe`): closing/cancelling
                // an MB_OK box maps IDCANCEL -> IDOK.
                if id == IDCANCEL && session.is_mb_ok && !dialog::GetDlgItem(hwnd, IDOK).is_null() {
                    dialog::EndDialog(hwnd, IDOK as isize);
                }
                return 1;
            }
            if lp != 0 && lp as HWND != target {
                return 1;
            }
            dialog::EndDialog(hwnd, id as isize);
            1
        }
        wm::CLOSE => {
            if !dialog::GetDlgItem(hwnd, IDCANCEL).is_null() {
                dialog::EndDialog(hwnd, IDCANCEL as isize);
            } else if session.is_mb_ok && !dialog::GetDlgItem(hwnd, IDOK).is_null() {
                dialog::EndDialog(hwnd, IDOK as isize);
            }
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

unsafe fn present_error_dialog(owner: HWND, caption: &str, body: &str, style: u32) -> i32 {
    if !interactive() && !has_active_guest_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return 0;
    }

    // Re-validate owner window (may have been destroyed during WM_GETTEXT).
    if let Err(code) = validate_owner(owner) {
        set_last_error(code);
        return 0;
    }

    let mut disabled = DisabledWindowsGuard(Vec::new());
    if owner.is_null() && (style & MB_TASKMODAL) != 0 {
        let tid = thread_id();
        for h in window::top_level_windows() {
            let Some(w) = window::get(h) else { continue };
            if w.tid != tid || w.data().message_only {
                continue;
            }
            if window::IsWindowEnabled(h as HWND) != FALSE
                && window::EnableWindow(h as HWND, FALSE) == FALSE
            {
                disabled.0.push(h);
            }
        }
    }

    let (template, default_button, icon) = build_error_dialog_template(body, caption, style);
    let token = NEXT_DIALOG_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(ErrorDialogSession {
        token,
        hwnd: Cell::new(0),
        default_button,
        icon,
        is_mb_ok: (style & MB_TYPEMASK) == 0,
    });

    ACTIVE_DIALOGS.with(|stack| stack.borrow_mut().push(session));
    let _session_guard = SessionGuard(token);

    let proc = user32::register_typed_host_wndproc(error_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        owner,
        proc,
        token as LPARAM,
    );
    drop(disabled);

    if res <= 0 {
        0
    } else {
        res as i32
    }
}

unsafe fn get_or_open_shell32_store(
    slot: &mut Option<Option<GuestStringResourceStore>>,
) -> Option<&GuestStringResourceStore> {
    slot.get_or_insert_with(|| {
        GuestStringResourceStore::open_for_module("shell32.dll", "shell32.dll.mui")
    })
    .as_ref()
}

// ---------------------------------------------------------------------------
// Exported Win64 API (re-exported via misc/windows_storage.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `int WINAPI SHSysErrorMessageBox(HWND hwnd, LPCWSTR pszTitle, UINT idTemplate, DWORD err, LPCWSTR pszParam, UINT fuStyle)`
///
/// Formats a Win32 system error (or guest `shell32.dll.mui` fallback `0x1084`),
/// substitutes it with optional `pszParam` into the guest `shell32.dll.mui`
/// `RT_STRING` template `idTemplate` (applying retail `0x1086 -> 0x1087`
/// deduplication and 16-bit ID truncation), and displays a genuine modal Win32
/// dialog without headless auto-acceptance or invented strings.
pub unsafe extern "win64" fn SHSysErrorMessageBox(
    hwnd: HWND,
    psz_title: LPCWSTR,
    id_template: u32,
    err_code: DWORD,
    psz_param: LPCWSTR,
    fu_style: u32,
) -> i32 {
    if let Err(code) = validate_owner(hwnd) {
        set_last_error(code);
        return 0;
    }
    if let Err(code) = validate_style(fu_style) {
        set_last_error(code);
        return 0;
    }

    // Snapshot optional guest string pointers using checked unaligned reads before
    // any Win32 calls or guest callbacks.
    let param_units: Option<Vec<u16>> = if psz_param.is_null() {
        None
    } else {
        match read_guest_wide_bounded(psz_param, MAX_GUEST_STR_CCH) {
            Some(v) => Some(v),
            None => {
                set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
        }
    };

    let title_raw = psz_title as usize;
    let title_src = if title_raw == 0 {
        TitleSource::Null
    } else if title_raw <= u16::MAX as usize {
        TitleSource::ResourceId(title_raw as u16)
    } else {
        match read_guest_wide_bounded(psz_title, MAX_GUEST_STR_CCH) {
            Some(v) => TitleSource::Explicit(v),
            None => {
                set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
        }
    };

    // Step 1: Format system error message, or fall back to shell32.dll.mui RT_STRING 0x1084.
    let mut shell32_store: Option<Option<GuestStringResourceStore>> = None;

    let err_units: Vec<u16> = match format_system_error(err_code, param_units.as_deref()) {
        Some(units) => units,
        None => {
            let Some(store) = get_or_open_shell32_store(&mut shell32_store) else {
                // Retail `0x180568cbd`/`0x180568cf3`: both FormatMessageW and _LoadErrMsg(0x1084)
                // failed -> skip ShellMessageBoxW and return IDCANCEL (2).
                return IDCANCEL;
            };
            let Some(err_fmt) = store.load_string(IDS_SYSERR_FALLBACK, MAX_LOAD_ERR_FMT_CCH) else {
                return IDCANCEL;
            };
            format_err_printf(&err_fmt, err_code, MAX_ERR_MSG_CCH - 1)
        }
    };

    // Step 2: Retail `0x180568cf5..0x180568d25`:
    // Compare full 32-bit idTemplate against 0x1086 before 16-bit truncation (`movzx ebx, bx`).
    let mut resolved_template = id_template;
    if resolved_template == IDS_SYSERR_WITH_PARAM {
        let replace = match &param_units {
            None => true,
            Some(needle) => {
                !needle.is_empty()
                    && err_units
                        .windows(needle.len())
                        .any(|w| w == needle.as_slice())
            }
        };
        if replace {
            resolved_template = IDS_SYSERR_NO_PARAM;
        }
    }
    let template_id = (resolved_template & 0xFFFF) as u16;

    // Step 3: Load template string from guest shell32.dll.mui / shell32.dll RT_STRING.
    let Some(store) = get_or_open_shell32_store(&mut shell32_store) else {
        set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    };
    let Some(template_units) = store.load_string(template_id as u32, MAX_TEMPLATE_CCH) else {
        set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
        return 0;
    };

    // Step 4: Format template with %1 = szErr, %2 = pszParam (safe bounded FormatMessage).
    let param_slice: &[u16] = param_units.as_deref().unwrap_or(&[]);
    let Some(body_units) =
        format_message_two_args(&template_units, &err_units, param_slice, MAX_DIALOG_STR_CCH)
    else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let body = String::from_utf16_lossy(&body_units);

    // Step 5: Resolve title per retail ShellMessageBoxW (`0x18000fd54..0x18000fe1f`).
    let caption = match title_src {
        TitleSource::Explicit(units) => String::from_utf16_lossy(&units),
        TitleSource::ResourceId(res_id) => {
            if let Some(units) = store.load_string(res_id as u32, MAX_TITLE_RES_CCH) {
                String::from_utf16_lossy(&units)
            } else {
                owner_window_title(hwnd)
            }
        }
        TitleSource::Null => owner_window_title(hwnd),
    };

    // Release resource store before entering the modal message loop.
    drop(shell32_store);

    // Step 6: Present genuine guest Win32 modal dialog (no headless auto-acceptance).
    present_error_dialog(hwnd, &caption, &body, fu_style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{read_unaligned, write_unaligned};

    use super::super::undo200::tests::{build_non_string_rsrc_pe, build_synthetic_mui_pe};
    use super::super::undo200::{LANG_EN_US, LANG_NEUTRAL};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::path::tests::temp_mount;
    use crate::strings::to_wide_z;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const PAGE_STRIDE: usize = 0x4000;

    const MB_OK: u32 = 0x0000_0000;
    const MB_OKCANCEL: u32 = 0x0000_0001;
    const MB_ABORTRETRYIGNORE: u32 = 0x0000_0002;
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_RETRYCANCEL: u32 = 0x0000_0005;
    const MB_CANCELTRYCONTINUE: u32 = 0x0000_0006;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_DEFBUTTON2: u32 = 0x0000_0100;

    fn base_shell32_entries() -> Vec<(u16, &'static str)> {
        vec![
            (0x1084, "Unknown shell error %u %%"),
            (0x1086, "Cannot access %2: %1"),
            (0x1087, "Operation failed: %1"),
            (0x2218, "Custom template [%1] for [%2!s!]"),
            (0x80C4, "Resource Title"),
            (0x2220, "Hostile %3 insert"),
        ]
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn read_dlg_item_text(hdlg: HWND, id: i32) -> String {
        let item = dialog::GetDlgItem(hdlg, id);
        if item.is_null() {
            return String::new();
        }
        read_window_text(item)
    }

    enum DismissAction {
        ClickButton(i32),
        Close,
        CloseThenClickButton(i32),
        CommandId(i32),
    }

    struct HookPlan {
        action: DismissAction,
        owner_to_check: HWND,
        captured_caption: String,
        captured_body: String,
        captured_focus_id: i32,
        owner_disabled_during_modal: bool,
        has_icon: bool,
        fired: bool,
    }

    impl HookPlan {
        fn new(action: DismissAction, owner_to_check: HWND) -> Self {
            Self {
                action,
                owner_to_check,
                captured_caption: String::new(),
                captured_body: String::new(),
                captured_focus_id: 0,
                owner_disabled_during_modal: false,
                has_icon: false,
                fired: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK_PLAN: RefCell<Option<HookPlan>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_callwndproc_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDTEXT).is_null() {
                    let should_run = TEST_HOOK_PLAN.with(|p| {
                        p.borrow_mut().as_mut().is_some_and(|plan| {
                            if plan.fired {
                                false
                            } else {
                                plan.fired = true;
                                true
                            }
                        })
                    });
                    if should_run {
                        let caption = read_window_text(hdlg);
                        let body = read_dlg_item_text(hdlg, IDTEXT);
                        let has_icon = !dialog::GetDlgItem(hdlg, IDICON).is_null();
                        let focus_hwnd = input::GetFocus();
                        let focus_id = if focus_hwnd.is_null() {
                            0
                        } else {
                            dialog::GetDlgCtrlID(focus_hwnd)
                        };
                        let owner = TEST_HOOK_PLAN.with(|p| {
                            p.borrow().as_ref().map_or(null_mut(), |pl| pl.owner_to_check)
                        });
                        let owner_disabled = !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;

                        TEST_HOOK_PLAN.with(|p| {
                            if let Some(plan) = p.borrow_mut().as_mut() {
                                plan.captured_caption = caption;
                                plan.captured_body = body;
                                plan.captured_focus_id = focus_id;
                                plan.owner_disabled_during_modal = owner_disabled;
                                plan.has_icon = has_icon;
                            }
                        });

                        let action_kind = TEST_HOOK_PLAN.with(|p| {
                            let borrow = p.borrow();
                            let plan = borrow.as_ref().unwrap();
                            match plan.action {
                                DismissAction::ClickButton(id) => (0, id),
                                DismissAction::Close => (1, 0),
                                DismissAction::CloseThenClickButton(id) => (2, id),
                                DismissAction::CommandId(id) => (3, id),
                            }
                        });
                        match action_kind {
                            (0, id) => {
                                let btn = dialog::GetDlgItem(hdlg, id);
                                assert!(!btn.is_null(), "expected button id={id}");
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (1, _) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            (2, id) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                                let btn = dialog::GetDlgItem(hdlg, id);
                                assert!(!btn.is_null(), "expected button id={id}");
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (3, id) => {
                                message::PostMessageW(hdlg, wm::COMMAND, id as WPARAM, 0);
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_hook_plan<F: FnOnce()>(plan: HookPlan, f: F) -> HookPlan {
        TEST_HOOK_PLAN.with(|p| *p.borrow_mut() = Some(plan));
        let hook_ptr = test_callwndproc_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, hook_ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK_PLAN.with(|p| p.borrow_mut().take().unwrap())
    }

    unsafe fn create_owner_window(title: &str) -> HWND {
        let cls = to_wide_z("Static");
        let name = to_wide_z(title);
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            name.as_ptr(),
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
        assert!(!h.is_null());
        h
    }

    #[test]
    fn export_registered_named_only_without_ordinal_527_conflict() {
        let _: unsafe extern "win64" fn(HWND, LPCWSTR, u32, DWORD, LPCWSTR, u32) -> i32 =
            SHSysErrorMessageBox;

        let ptr = crate::lookup("windows.storage.dll", "SHSysErrorMessageBox")
            .expect("windows.storage.dll!SHSysErrorMessageBox");
        assert_eq!(ptr, SHSysErrorMessageBox as *const ());
        assert!(!crate::is_wine_stub(ptr));

        // Wine 12 windows.storage.spec declares SHSysErrorMessageBox named-only (`@`).
        if let Some(ord_ptr) = crate::lookup_ordinal("windows.storage.dll", 527) {
            assert_ne!(
                ord_ptr, ptr,
                "ordinal #527 must not alias named-only SHSysErrorMessageBox"
            );
        }
    }

    #[test]
    fn headless_missing_corrupt_and_guard_cases_never_auto_accept_or_fabricate() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let mui_path = en_dir.join("shell32.dll.mui");

        unsafe {
            // 1. Missing shell32.dll.mui:
            //    - Known system error -> 0 + ERROR_RESOURCE_NAME_NOT_FOUND (zero invented templates).
            //    - Unknown error (FormatMessageW fails AND _LoadErrMsg 0x1084 fails) -> IDCANCEL (2).
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, 0x1234_5678, null(), MB_OK),
                IDCANCEL
            );

            // 2. Non-PE garbage, language-neutral PE (no RT_STRING), truncated PE -> rejected cleanly.
            std::fs::write(&mui_path, b"not a valid PE mui").unwrap();
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);

            std::fs::write(&mui_path, build_non_string_rsrc_pe()).unwrap();
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);

            let entries = base_shell32_entries();
            let valid = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
            std::fs::write(&mui_path, &valid[..0x220]).unwrap();
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);

            // Install valid shell32.dll.mui for headless/style/owner/guard checks.
            std::fs::write(&mui_path, &valid).unwrap();

            // 3. Headless without any guest hook MUST fail honestly (even for MB_OK!).
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_YESNO),
                0
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // 4. Invalid owner, invalid flags, unsupported flags, missing template, hostile %3.
            assert_eq!(
                SHSysErrorMessageBox(0xDEAD_BEEFusize as HWND, null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), 7),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_SYSTEMMODAL | MB_TASKMODAL),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_HELP),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_USERICON),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x2299, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x2220, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // 5. 0x4000 PAGE_NOACCESS guard boundaries for pszTitle and pszParam.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let guard = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), guard.cast(), 0x1086, err::ERROR_ACCESS_DENIED, null(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, guard.cast(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            let unterm = guard.sub(6).cast::<u16>();
            write_unaligned(unterm, b'X' as u16);
            write_unaligned(unterm.add(1), b'Y' as u16);
            write_unaligned(unterm.add(2), b'Z' as u16);
            assert_eq!(
                SHSysErrorMessageBox(null_mut(), null(), 0x1086, err::ERROR_ACCESS_DENIED, unterm.cast_const(), MB_OK),
                0
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn interactive_modal_dialog_templates_dedup_fallback_buttons_and_unaligned() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let entries = base_shell32_entries();
        let pe64 = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
        std::fs::write(en_dir.join("shell32.dll.mui"), &pe64).unwrap();

        unsafe {
            let owner = create_owner_window("Owner Caption");

            // 1. 0x1086 with non-matching pszParam + explicit pszTitle + MB_OKCANCEL (click Cancel).
            let title_w = to_wide_z("Explicit Title");
            let param_w = to_wide_z("C:\\secret.dat");
            let mut ret = 0;
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDCANCEL), owner), || {
                ret = SHSysErrorMessageBox(
                    owner,
                    title_w.as_ptr(),
                    0x1086,
                    err::ERROR_ACCESS_DENIED,
                    param_w.as_ptr(),
                    MB_OKCANCEL | MB_ICONERROR,
                );
            });
            assert_eq!(ret, IDCANCEL);
            assert!(plan.fired);
            assert!(plan.has_icon);
            assert!(plan.owner_disabled_during_modal);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(plan.captured_caption, "Explicit Title");
            assert!(
                plan.captured_body.starts_with("Cannot access C:\\secret.dat: Access is denied."),
                "got {:?}",
                plan.captured_body
            );

            // 2. 0x1086 -> 0x1087 replacement when pszParam == NULL; NULL title uses owner caption.
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDOK), owner), || {
                ret = SHSysErrorMessageBox(
                    owner,
                    null(),
                    0x1086,
                    err::ERROR_FILE_NOT_FOUND,
                    null(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK);
            assert_eq!(plan.captured_caption, "Owner Caption");
            assert!(
                plan.captured_body
                    .starts_with("Operation failed: The system cannot find the file specified."),
                "got {:?}",
                plan.captured_body
            );

            // 3. 0x1086 -> 0x1087 replacement when pszParam is already contained in szErr ("denied").
            let dup_param = to_wide_z("denied");
            let plan = with_hook_plan(HookPlan::new(DismissAction::Close, owner), || {
                ret = SHSysErrorMessageBox(
                    owner,
                    0x80C4usize as LPCWSTR, // MAKEINTRESOURCEW(0x80c4)
                    0x1086,
                    err::ERROR_ACCESS_DENIED,
                    dup_param.as_ptr(),
                    MB_OK,
                );
            });
            // Retail ShellMessageBoxW: WM_CLOSE on MB_OK returns IDOK.
            assert_eq!(ret, IDOK);
            assert_eq!(plan.captured_caption, "Resource Title");
            assert!(
                plan.captured_body.starts_with("Operation failed: Access is denied."),
                "got {:?}",
                plan.captured_body
            );

            // 4. 0x1086 NOT replaced when pszParam == L"" (StrStrW returns NULL for empty needle).
            let empty_param = to_wide_z("");
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDOK), owner), || {
                ret = SHSysErrorMessageBox(
                    owner,
                    0x80C4usize as LPCWSTR,
                    0x1086,
                    err::ERROR_ACCESS_DENIED,
                    empty_param.as_ptr(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK);
            assert!(
                plan.captured_body.starts_with("Cannot access : Access is denied."),
                "got {:?}",
                plan.captured_body
            );

            // 5. High bits in idTemplate (0x0001_1086) skip 0x1086->0x1087 before 16-bit truncation.
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDOK), owner), || {
                ret = SHSysErrorMessageBox(
                    owner,
                    0x80C4usize as LPCWSTR,
                    0x0001_1086,
                    err::ERROR_ACCESS_DENIED,
                    null(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK);
            assert!(
                plan.captured_body.starts_with("Cannot access : Access is denied."),
                "got {:?}",
                plan.captured_body
            );

            // 6. Unknown error falls back to _LoadErrMsg(0x1084) + MB_YESNO | MB_DEFBUTTON2
            //    where WM_CLOSE is ignored and clicking IDNO returns IDNO.
            let plan = with_hook_plan(
                HookPlan::new(DismissAction::CloseThenClickButton(IDNO), owner),
                || {
                    ret = SHSysErrorMessageBox(
                        owner,
                        0x9999usize as LPCWSTR, // missing title res falls back to owner text
                        0x2218,
                        0x0000_270F, // 9999 (not in FormatMessageW system table)
                        param_w.as_ptr(),
                        MB_YESNO | MB_DEFBUTTON2,
                    );
                },
            );
            assert_eq!(ret, IDNO);
            assert_eq!(plan.captured_focus_id, IDNO);
            assert_eq!(plan.captured_caption, "Owner Caption");
            assert_eq!(
                plan.captured_body,
                "Custom template [Unknown shell error 9999 %] for [C:\\secret.dat]"
            );

            // 7. Additional button sets: MB_ABORTRETRYIGNORE, MB_RETRYCANCEL, MB_CANCELTRYCONTINUE.
            let _ = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDRETRY), null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    null(),
                    0x1087,
                    err::ERROR_ACCESS_DENIED,
                    null(),
                    MB_ABORTRETRYIGNORE,
                );
            });
            assert_eq!(ret, IDRETRY);

            let _ = with_hook_plan(HookPlan::new(DismissAction::Close, null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    null(),
                    0x1087,
                    err::ERROR_ACCESS_DENIED,
                    null(),
                    MB_RETRYCANCEL,
                );
            });
            assert_eq!(ret, IDCANCEL);

            let _ = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDCONTINUE), null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    null(),
                    0x1087,
                    err::ERROR_ACCESS_DENIED,
                    null(),
                    MB_CANCELTRYCONTINUE,
                );
            });
            assert_eq!(ret, IDCONTINUE);

            // 8. Unaligned (odd +1 byte offset) pszTitle & pszParam + exact-fit guard page.
            let mut raw_title = [0xAAu8; 40];
            let mut raw_param = [0xBBu8; 40];
            let t_units = to_wide_z("OddTitle");
            let p_units = to_wide_z("OddParam");
            for (i, &u) in t_units.iter().enumerate() {
                raw_title[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            for (i, &u) in p_units.iter().enumerate() {
                raw_param[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let plan = with_hook_plan(HookPlan::new(DismissAction::CommandId(IDCANCEL), null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    raw_title.as_ptr().add(1).cast::<u16>(),
                    0x1086,
                    err::ERROR_ACCESS_DENIED,
                    raw_param.as_ptr().add(1).cast::<u16>(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK); // IDCANCEL command on MB_OK normalizes to IDOK
            assert_eq!(plan.captured_caption, "OddTitle");
            assert!(plan.captured_body.starts_with("Cannot access OddParam: Access is denied."));

            // 8b. Exact-fit NUL-terminated pszTitle & pszParam ending right at PAGE_NOACCESS guard.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let guard = pages.cast::<u8>().add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            let exact_title = guard.sub(8).cast::<u16>(); // "Cap\0" (4 WCHARs = 8 bytes)
            write_unaligned(exact_title, b'C' as u16);
            write_unaligned(exact_title.add(1), b'a' as u16);
            write_unaligned(exact_title.add(2), b'p' as u16);
            write_unaligned(exact_title.add(3), 0);
            let exact_param = guard.sub(16).cast::<u16>(); // "Arg\0"
            write_unaligned(exact_param, b'A' as u16);
            write_unaligned(exact_param.add(1), b'r' as u16);
            write_unaligned(exact_param.add(2), b'g' as u16);
            write_unaligned(exact_param.add(3), 0);
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDOK), null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    exact_title.cast_const(),
                    0x1086,
                    err::ERROR_ACCESS_DENIED,
                    exact_param.cast_const(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK);
            assert_eq!(plan.captured_caption, "Cap");
            assert!(plan.captured_body.starts_with("Cannot access Arg: Access is denied."));
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            // 9. PE32 (0x10B) flat shell32.dll.mui fallback when en-US satellite is removed.
            std::fs::remove_file(en_dir.join("shell32.dll.mui")).unwrap();
            let pe32 = build_synthetic_mui_pe(
                false,
                &[(LANG_NEUTRAL, &[(0x1087, "PE32Flat: %1")])],
            );
            std::fs::write(mount.root.join("shell32.dll.mui"), &pe32).unwrap();
            let plan = with_hook_plan(HookPlan::new(DismissAction::ClickButton(IDOK), null_mut()), || {
                ret = SHSysErrorMessageBox(
                    null_mut(),
                    null(),
                    0x1087,
                    err::ERROR_ACCESS_DENIED,
                    null(),
                    MB_OK,
                );
            });
            assert_eq!(ret, IDOK);
            assert!(plan.captured_body.starts_with("PE32Flat: Access is denied."));

            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }

    #[test]
    fn format_err_printf_handles_integer_specs_and_rejects_hostile_formats() {
        let fmt = |s: &str, code: u32| -> String {
            let units: Vec<u16> = s.encode_utf16().collect();
            String::from_utf16_lossy(&format_err_printf(&units, code, MAX_ERR_MSG_CCH - 1))
        };
        assert_eq!(fmt("Error %u", 9999), "Error 9999");
        assert_eq!(fmt("Signed %d", 0xFFFF_FFFF), "Signed -1");
        assert_eq!(fmt("Hex 0x%08X", 0x270F), "Hex 0x0000270F");
        assert_eq!(fmt("Alt %#x %%", 0x2A), "Alt 0x2a %");
        assert_eq!(fmt("Long %lu", 42), "Long 42");
        // Second integer specifier safely formats 0; hostile %s/%n never dereference.
        assert_eq!(fmt("Two %u %u", 7), "Two 7 0");
        assert_eq!(fmt("Hostile %s %n %u", 9), "Hostile %s %n 9");
    }
}
