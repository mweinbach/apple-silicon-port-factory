//! Verified historical Windows Server 2003 SP2 x64 `shdocvw.dll` ordinal-only
//! (`-noname`) export:
//! - `#223` `ResetWebSettings`
//!
//! # Retail PE/PDB verification
//! Verified statically via read-only disassembly (`llvm-objdump`) and matched
//! `S_PUB32` / OMAP PDB resolution against Windows Server 2003 SP2 QFE x64
//! `shdocvw.dll` `6.00.3790.5662` (KB3065822, SHA-256
//! `17ea7a0abaf1417babaeee46f72ab0cd174a4f4f44e0502e3730ae5def786ede`,
//! `shdocvw.pdb` RSDS `F9D86C68FE0C4F86A53FCE957B1E68F62`, SHA-256
//! `ac1b70a0c912d8395dbfc83c306df08ea4c54799a7a42aeb4a0041322c80ddd1`):
//!
//! - Export `#223` (`-noname` in both WS03 SP2 x64 `shdocvw.dll` and Wine 12
//!   `dlls/shdocvw/shdocvw.spec`):
//!   `ResetWebSettings_IeframeProxy` (RVA `0x7c330`) -> `ResetWebSettings`
//!   (RVA `0xbf410`):
//!   `HRESULT WINAPI ResetWebSettings(HWND hwnd, BOOL *pfChangedHomePage)`.
//! - Initializes `*pfChangedHomePage = FALSE` when non-null (`0xbf437..0xbf43c`).
//! - Displays modal confirmation dialog `0x6005` with `ResetWebSettingsDlgProc`
//!   (RVA `0xbf2a0`) via `SHFusionDialogBoxParam` (`0x1582d0`):
//!   - `WM_INITDIALOG` (`0xbf3d1..0xbf409`): centers on `GetDesktopWindow()`,
//!     checks checkbox `0x6006` (`"Also reset my home page"`) via
//!     `CheckDlgButton(hdlg, 0x6006, BST_CHECKED)`.
//!   - `WM_COMMAND`:
//!     - `IDCANCEL` (`2`) / `IDNO` (`7`) (and `WM_CLOSE`): `EndDialog(hdlg, 0)`
//!       -> `ResetWebSettings` returns `S_FALSE` (`1`) with no second dialog.
//!     - `IDYES` (`6`, `0xbf2e2..0xbf3b1`): checks `IsDlgButtonChecked(hdlg, 0x6006)`,
//!       invokes `ResetWebSettingsHelper(fResetHomePage)` (RVA `0xbf060`), checks
//!       default browser state via `super::assoc450::is_ie_default_browser()` and
//!       restores via `super::assoc450::install_browser_associations()` when not
//!       default, then calls `EndDialog(hdlg, -1)` on failure, `EndDialog(hdlg, 2)`
//!       when home page was reset, or `EndDialog(hdlg, 1)` otherwise.
//! - `ResetWebSettingsHelper` (RVA `0xbf060`): resolves `<WindowsDir>\inf\iereset.inf`
//!   and executes `[RestoreBrowserSettings]`, followed by `[RestoreHomePage]` when
//!   checkbox `0x6006` was checked.
//! - On return from dialog `0x6005` (`0xbf488..0xbf50a`):
//!   - `0` -> returns `S_FALSE` (`1`), no message box.
//!   - `2` -> writes `*pfChangedHomePage = TRUE`, presents modal confirmation
//!     `MLShellMessageBox(hwnd, 0x6003, 0x6002, MB_ICONINFORMATION)` (`0x40`),
//!     returns `S_OK`.
//!   - `1` -> presents modal confirmation `0x6003`/`0x6002` (`0x40`), returns `S_OK`.
//!   - `-1` / error -> presents modal error box `0x6004`/`0x6002`
//!     (`MB_ICONEXCLAMATION`, `0x30`), returns `E_FAIL`.
//!
//! # Security & guest-local invariants
//! - Strictly guest-local: `<WindowsDir>\inf\iereset.inf` must exist as a regular
//!   file inside a fixed guest mount (no symlinks/escapes, never accepts missing
//!   INF, zero host mutation).
//! - Restricts `iereset.inf` strictly to benign local IE registry settings
//!   (`AddReg`/`DelReg` under `HKCU`/`HKLM` allowlisted `Software\Microsoft\Internet
//!   Explorer\...` subtrees); rejects execution, OCX/DLL registration, file/dir
//!   directives, unknown flags/tokens, and out-of-scope registry keys before
//!   applying any write.
//! - Confirms actual positive execution by reading back every applied registry
//!   change and requiring at least one verified effect per requested section.
//! - Genuine interactive modal dialogs only (via live macOS GUI or active guest
//!   Win32 hook driver); never auto-accepts, auto-declines, or fake-dismisses
//!   either dialog `0x6005` or the completion/error confirmation box.
//! - Validates `*changed` writability and owner `HWND` generation (`Arc::ptr_eq`)
//!   across both modal dialogs.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::size_of;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::ptr::{null, null_mut, read_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use crate::heap::OutputSpan;
use crate::kernel32::file::{create_file, get_file, FileKind, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::guest;
use crate::kernel32::sysinfo::GetWindowsDirectoryW;
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::threads::CloseHandle;
use crate::misc::windows_storage::{present_modal_dialog, GuestStringResourceStore};
use crate::path::{fixed_mount_root, to_host};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_POINTER, FALSE, HANDLE, HRESULT, HWND, S_FALSE, S_OK, TRUE,
};
use crate::user32::{
    self, dialog, guest as ui_guest, misc as ui, register_typed_host_wndproc, window, wm, ws,
    LPARAM, LRESULT, RECT, WPARAM,
};

const IDC_RESET_HOME_PAGE: i32 = 0x6006;
const IDC_RESET_PROMPT_TEXT: i32 = 0xFFFF;

const IDS_RESET_TITLE: u32 = 0x6002;
const IDS_RESET_SUCCESS: u32 = 0x6003;
const IDS_RESET_FAILURE: u32 = 0x6004;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDYES: i32 = 6;
const IDNO: i32 = 7;

const BST_CHECKED: u32 = 1;

const MB_OK: u32 = 0x0000_0000;
const MB_ICONEXCLAMATION: u32 = 0x0000_0030;
const MB_ICONINFORMATION: u32 = 0x0000_0040;

const DS_MODALFRAME: u32 = 0x0080;
const DS_CENTER: u32 = 0x0800;
const BS_TYPEMASK: u32 = 0x000F;
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const SS_NOPREFIX: u32 = 0x0080;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;

const ERROR_BUSY: u32 = 170;
const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const FLG_ADDREG_BINVALUETYPE: u32 = 0x0000_0001;
const FLG_ADDREG_NOCLOBBER: u32 = 0x0000_0002;
const FLG_ADDREG_DELVAL: u32 = 0x0000_0004;
const FLG_ADDREG_KEYONLY: u32 = 0x0000_0010;
const FLG_ADDREG_TYPE_MULTI_SZ: u32 = 0x0001_0000;
const FLG_ADDREG_TYPE_EXPAND_SZ: u32 = 0x0002_0000;
const FLG_ADDREG_TYPE_DWORD: u32 = 0x0001_0001;
const FLG_ADDREG_TYPE_MASK: u32 = 0x0003_0001;
const ALLOWED_ADDREG_FLAGS: u32 = FLG_ADDREG_BINVALUETYPE
    | FLG_ADDREG_NOCLOBBER
    | FLG_ADDREG_DELVAL
    | FLG_ADDREG_KEYONLY
    | FLG_ADDREG_TYPE_MULTI_SZ
    | FLG_ADDREG_TYPE_EXPAND_SZ;

const MAX_PATH_CCH: usize = 0x104; // 260 WCHARs incl. NUL
const MAX_RES_STRING_CCH: usize = 0x400; // 1024 WCHARs (MLShellMessageBox 0x7a796)
const MAX_INF_BYTES: usize = 256 * 1024;
const MAX_INF_LINE_BYTES: usize = 8192;
const MAX_INF_LINES: usize = 2048;
const MAX_INF_SECTIONS: usize = 64;
const MAX_LINE_CONTINUATIONS: usize = 8;
const MAX_REG_OPS: usize = 256;
const MAX_SUBKEY_CHARS: usize = 256;
const MAX_VALUE_NAME_CHARS: usize = 256;
const MAX_VALUE_CHARS: usize = 2048;
const MAX_BINARY_BYTES: usize = 256;
const MAX_INF_FIELDS: usize = 4 + MAX_BINARY_BYTES;
const MAX_MULTI_SZ_BYTES: usize = 4096;

const IE_SUBKEY_PREFIX: &str = r"software\microsoft\internet explorer\";

/// Strictly allowlisted benign Internet Explorer settings subtrees beneath
/// `Software\Microsoft\Internet Explorer\`. Excludes executable/extension and
/// command-bearing subtrees (`Extensions`, `MenuExt`, `Explorer Bars`,
/// `Low Rights`, `ElevationPolicy`, `Plugins`, `Desktop`,
/// `Default HTML Editor`, etc.).
const ALLOWED_IE_CATEGORIES: &[&str] = &[
    "main",
    "search",
    "searchurl",
    "searchscopes",
    "abouturls",
    "settings",
    "toolbar",
    "typedurls",
    "help_menu_urls",
    "international",
    "document windows",
];

#[inline]
fn hresult_from_win32(code: DWORD) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn is_interactive_gui() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn writable(addr: usize, size: usize) -> bool {
    let ptr = addr as *mut BOOL;
    addr > u16::MAX as usize
        && guest::writable(ptr, size)
        && !unsafe { crate::heap::size(ptr.cast()) }.is_some_and(|limit| size > limit)
}

unsafe fn validate_owner(owner: HWND) -> Result<Option<Arc<window::Window>>, u32> {
    if owner.is_null() {
        return Ok(None);
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    let d = w.data();
    if d.destroying {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let wp = d.wndproc;
    if wp != 0 && user32::resolve_typed_wndproc(wp).is_none() && !valid_callback(wp) {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    drop(d);
    Ok(Some(w))
}

unsafe fn revalidate_owner(
    owner: HWND,
    original: Option<&Arc<window::Window>>,
) -> Result<(), u32> {
    match (original, validate_owner(owner)) {
        (None, Ok(None)) => Ok(()),
        (Some(before), Ok(Some(after))) if Arc::ptr_eq(before, &after) => Ok(()),
        (_, Err(code)) => Err(code),
        _ => Err(err::ERROR_INVALID_WINDOW_HANDLE),
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let saved = last_error();
            unsafe {
                RegCloseKey(self.0);
            }
            set_last_error(saved);
        }
    }
}

// ---------------------------------------------------------------------------
// Restricted guest-local iereset.inf parser, validator, and verified executor
// ---------------------------------------------------------------------------

struct InfDocument {
    sections: HashMap<String, Vec<String>>,
    strings: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RegOp {
    SetValue {
        root: usize,
        subkey: String,
        value_name: Option<String>,
        reg_type: u32,
        data: Vec<u8>,
        no_clobber: bool,
    },
    DeleteValue {
        root: usize,
        subkey: String,
        value_name: String,
    },
    DeleteSubkey {
        root: usize,
        subkey: String,
    },
    CreateKeyOnly {
        root: usize,
        subkey: String,
    },
}

#[derive(Debug, Clone, Copy, Default)]
struct SectionExecSummary {
    positive_writes: usize,
    actual_deletes: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    no_clobber_skips: usize,
}

impl SectionExecSummary {
    fn has_positive_effect(self) -> bool {
        self.positive_writes > 0 || self.actual_deletes > 0
    }
}

fn decode_inf_bytes(bytes: &[u8]) -> Result<String, u32> {
    if bytes.is_empty() || bytes.len() > MAX_INF_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let rest = &bytes[2..];
        if rest.len() % 2 != 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut units = Vec::with_capacity(rest.len() / 2);
        for chunk in rest.chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                return Err(err::ERROR_INVALID_DATA);
            }
            units.push(u);
        }
        return String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_DATA);
    }
    let slice = if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        &bytes[3..]
    } else {
        bytes
    };
    if slice.contains(&0) {
        return Err(err::ERROR_INVALID_DATA);
    }
    match std::str::from_utf8(slice) {
        Ok(s) => Ok(s.to_string()),
        Err(_) => Ok(slice.iter().map(|&b| b as char).collect()),
    }
}

fn strip_inf_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b';' if !in_quotes => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

fn unquote_inf_value(raw: &str) -> Result<String, u32> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"') {
        let Some(body) = inner.strip_suffix('"') else {
            return Err(err::ERROR_INVALID_DATA);
        };
        Ok(body.replace("\"\"", "\""))
    } else {
        Ok(trimmed.to_string())
    }
}

fn split_inf_fields(raw: &str, max_fields: usize) -> Result<Vec<String>, u32> {
    if max_fields == 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    in_quotes = true;
                }
            }
            ',' if !in_quotes => {
                if fields.len() + 1 >= max_fields {
                    return Err(err::ERROR_INVALID_DATA);
                }
                fields.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
        if cur.len() > MAX_VALUE_CHARS {
            return Err(err::ERROR_INVALID_DATA);
        }
    }
    if in_quotes {
        return Err(err::ERROR_INVALID_DATA);
    }
    fields.push(cur.trim().to_string());
    Ok(fields)
}

fn split_key_value_outside_quotes(line: &str) -> Option<(&str, &str)> {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '=' if !in_quotes => return Some((line[..idx].trim(), line[idx + 1..].trim())),
            _ => {}
        }
    }
    None
}

impl InfDocument {
    fn parse(text: &str) -> Result<Self, u32> {
        let mut sections: HashMap<String, Vec<String>> = HashMap::new();
        let mut strings: HashMap<String, String> = HashMap::new();
        let mut current_section: Option<String> = None;
        let mut pending = String::new();
        let mut continuations = 0usize;
        let mut logical_lines = 0usize;

        for raw_line in text.lines() {
            let no_comment = strip_inf_comment(raw_line);
            let trimmed_end = no_comment.trim_end();
            if let Some(prefix) = trimmed_end.strip_suffix('\\') {
                continuations += 1;
                if continuations > MAX_LINE_CONTINUATIONS
                    || pending.len().saturating_add(prefix.len()) > MAX_INF_LINE_BYTES
                {
                    return Err(err::ERROR_INVALID_DATA);
                }
                pending.push_str(prefix);
                continue;
            }
            let combined = if pending.is_empty() {
                trimmed_end.trim().to_string()
            } else {
                let tail = trimmed_end.trim_start();
                if pending.len().saturating_add(tail.len()) > MAX_INF_LINE_BYTES {
                    return Err(err::ERROR_INVALID_DATA);
                }
                pending.push_str(tail);
                continuations = 0;
                std::mem::take(&mut pending).trim().to_string()
            };
            if combined.is_empty() {
                continue;
            }
            if combined.len() > MAX_INF_LINE_BYTES {
                return Err(err::ERROR_INVALID_DATA);
            }
            logical_lines += 1;
            if logical_lines > MAX_INF_LINES {
                return Err(err::ERROR_INVALID_DATA);
            }
            if combined.starts_with('[') {
                if !combined.ends_with(']') || combined.len() <= 2 {
                    return Err(err::ERROR_INVALID_DATA);
                }
                let sec_name = combined[1..combined.len() - 1].trim().to_ascii_lowercase();
                if sec_name.is_empty()
                    || sec_name.contains('[')
                    || sec_name.contains(']')
                    || sec_name.chars().any(|c| c.is_control())
                {
                    return Err(err::ERROR_INVALID_DATA);
                }
                if !sections.contains_key(&sec_name) && sections.len() >= MAX_INF_SECTIONS {
                    return Err(err::ERROR_INVALID_DATA);
                }
                sections.entry(sec_name.clone()).or_default();
                current_section = Some(sec_name);
                continue;
            }

            let Some(ref sec) = current_section else {
                return Err(err::ERROR_INVALID_DATA);
            };
            if sec == "strings" || sec == "strings.0409" {
                let Some((k, v)) = split_key_value_outside_quotes(&combined) else {
                    return Err(err::ERROR_INVALID_DATA);
                };
                if k.is_empty() || k.len() > MAX_VALUE_NAME_CHARS {
                    return Err(err::ERROR_INVALID_DATA);
                }
                let val = unquote_inf_value(v)?;
                if val.len() > MAX_VALUE_CHARS {
                    return Err(err::ERROR_INVALID_DATA);
                }
                let key_low = k.to_ascii_lowercase();
                if sec == "strings" || !strings.contains_key(&key_low) {
                    strings.insert(key_low, val);
                }
            }
            if let Some(list) = sections.get_mut(sec) {
                list.push(combined);
            }
        }
        if !pending.is_empty() {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(Self { sections, strings })
    }

    fn expand_strings(&self, input: &str) -> Result<String, u32> {
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'%' {
                let ch = input[i..].chars().next().ok_or(err::ERROR_INVALID_DATA)?;
                out.push(ch);
                i += ch.len_utf8();
                if out.len() > MAX_VALUE_CHARS {
                    return Err(err::ERROR_INVALID_DATA);
                }
                continue;
            }
            let Some(rel_end) = input[i + 1..].find('%') else {
                return Err(err::ERROR_INVALID_DATA);
            };
            let end = i + 1 + rel_end;
            let token = &input[i + 1..end];
            if token.is_empty() {
                out.push('%');
            } else {
                let key = token.to_ascii_lowercase();
                let Some(val) = self.strings.get(&key) else {
                    // Reject undefined %TOKEN% / LDID / host-env expansions.
                    return Err(err::ERROR_INVALID_DATA);
                };
                out.push_str(val);
            }
            if out.len() > MAX_VALUE_CHARS {
                return Err(err::ERROR_INVALID_DATA);
            }
            i = end + 1;
        }
        Ok(out)
    }

    fn section_lines(&self, name: &str) -> Option<&[String]> {
        self.sections
            .get(&name.to_ascii_lowercase())
            .map(|v| v.as_slice())
    }
}

fn parse_allowed_root(raw: &str) -> Result<usize, u32> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => Ok(HKEY_CURRENT_USER as usize),
        "HKLM" | "HKEY_LOCAL_MACHINE" => Ok(HKEY_LOCAL_MACHINE as usize),
        _ => Err(err::ERROR_ACCESS_DENIED),
    }
}

fn validate_ie_subkey(subkey: &str, require_leaf_child: bool) -> Result<String, u32> {
    let trimmed = subkey.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SUBKEY_CHARS
        || trimmed.starts_with('\\')
        || trimmed.ends_with('\\')
        || trimmed.contains('/')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    for seg in trimmed.split('\\') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    let lowered = trimmed.to_ascii_lowercase();
    let Some(rest) = lowered.strip_prefix(IE_SUBKEY_PREFIX) else {
        return Err(err::ERROR_ACCESS_DENIED);
    };
    let mut parts = rest.split('\\');
    let Some(category) = parts.next() else {
        return Err(err::ERROR_ACCESS_DENIED);
    };
    if !ALLOWED_IE_CATEGORIES.contains(&category) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if require_leaf_child && parts.next().is_none() {
        // Never allow deleting an entire top-level IE settings category key.
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(trimmed.to_string())
}

fn parse_inf_u32(raw: &str) -> Option<u32> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    } else {
        if !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse::<u32>().ok()
    }
}

fn parse_inf_hex_byte(raw: &str) -> Result<u8, u32> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err::ERROR_INVALID_DATA);
    }
    u8::from_str_radix(t, 16).map_err(|_| err::ERROR_INVALID_DATA)
}

fn parse_add_reg_line(doc: &InfDocument, line: &str) -> Result<RegOp, u32> {
    let fields = split_inf_fields(line, MAX_INF_FIELDS)?;
    if fields.len() < 2 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let root_s = doc.expand_strings(&fields[0])?;
    let root = parse_allowed_root(&root_s)?;
    let subkey_raw = doc.expand_strings(&fields[1])?;
    let subkey = validate_ie_subkey(&subkey_raw, false)?;

    if fields.len() == 2 {
        return Ok(RegOp::CreateKeyOnly { root, subkey });
    }

    let value_name_raw = doc.expand_strings(&fields[2])?;
    if value_name_raw.len() > MAX_VALUE_NAME_CHARS
        || value_name_raw.chars().any(|c| c.is_control())
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let value_name = if value_name_raw.is_empty() {
        None
    } else {
        Some(value_name_raw)
    };

    let flags = match fields.get(3).map(|s| s.trim()) {
        None | Some("") => 0u32,
        Some(f) => {
            let expanded = doc.expand_strings(f)?;
            parse_inf_u32(&expanded).ok_or(err::ERROR_INVALID_DATA)?
        }
    };
    if (flags & !ALLOWED_ADDREG_FLAGS) != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }

    if (flags & FLG_ADDREG_DELVAL) != 0 {
        // DELVAL cannot combine with other flags, must not carry trailing value data,
        // and must name a specific value.
        if flags != FLG_ADDREG_DELVAL || fields.len() != 4 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let Some(name) = value_name else {
            return Err(err::ERROR_INVALID_DATA);
        };
        return Ok(RegOp::DeleteValue {
            root,
            subkey,
            value_name: name,
        });
    }

    if (flags & FLG_ADDREG_KEYONLY) != 0 {
        // KEYONLY cannot combine with other flags, must not specify a value name,
        // and must not carry trailing value data.
        if flags != FLG_ADDREG_KEYONLY || value_name.is_some() || fields.len() != 4 {
            return Err(err::ERROR_INVALID_DATA);
        }
        return Ok(RegOp::CreateKeyOnly { root, subkey });
    }

    let no_clobber = (flags & FLG_ADDREG_NOCLOBBER) != 0;
    let (reg_type, data) = match flags & FLG_ADDREG_TYPE_MASK {
        FLG_ADDREG_TYPE_DWORD => {
            let bytes = if fields.len() == 5 {
                let raw_val = doc.expand_strings(&fields[4])?;
                let dw = parse_inf_u32(&raw_val).ok_or(err::ERROR_INVALID_DATA)?;
                dw.to_le_bytes().to_vec()
            } else if fields.len() == 8 {
                let mut b = Vec::with_capacity(4);
                for f in &fields[4..8] {
                    let expanded = doc.expand_strings(f)?;
                    b.push(parse_inf_hex_byte(&expanded)?);
                }
                b
            } else {
                return Err(err::ERROR_INVALID_DATA);
            };
            (REG_DWORD, bytes)
        }
        FLG_ADDREG_BINVALUETYPE => {
            if fields.len() < 5 {
                return Err(err::ERROR_INVALID_DATA);
            }
            let count = fields.len() - 4;
            if count > MAX_BINARY_BYTES {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut bytes = Vec::with_capacity(count);
            for f in &fields[4..] {
                let expanded = doc.expand_strings(f)?;
                bytes.push(parse_inf_hex_byte(&expanded)?);
            }
            (REG_BINARY, bytes)
        }
        FLG_ADDREG_TYPE_MULTI_SZ => {
            if fields.len() < 5 {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut wide = Vec::<u16>::new();
            for f in fields.iter().skip(4) {
                let s = doc.expand_strings(f)?;
                if s.is_empty() {
                    return Err(err::ERROR_INVALID_DATA);
                }
                wide.extend(s.encode_utf16());
                wide.push(0);
                if wide.len() * 2 + 2 > MAX_MULTI_SZ_BYTES {
                    return Err(err::ERROR_INVALID_DATA);
                }
            }
            wide.push(0);
            let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
            (REG_MULTI_SZ, bytes)
        }
        FLG_ADDREG_TYPE_EXPAND_SZ => {
            if fields.len() != 5 {
                return Err(err::ERROR_INVALID_DATA);
            }
            let val = doc.expand_strings(&fields[4])?;
            let wide = to_wide_z(&val);
            let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
            (REG_EXPAND_SZ, bytes)
        }
        0 => {
            if fields.len() != 5 {
                return Err(err::ERROR_INVALID_DATA);
            }
            let val = doc.expand_strings(&fields[4])?;
            let wide = to_wide_z(&val);
            let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
            (REG_SZ, bytes)
        }
        _ => return Err(err::ERROR_INVALID_DATA),
    };

    Ok(RegOp::SetValue {
        root,
        subkey,
        value_name,
        reg_type,
        data,
        no_clobber,
    })
}

fn parse_del_reg_line(doc: &InfDocument, line: &str) -> Result<RegOp, u32> {
    let fields = split_inf_fields(line, 3)?;
    if fields.len() < 2 || fields.len() > 3 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let root_s = doc.expand_strings(&fields[0])?;
    let root = parse_allowed_root(&root_s)?;
    let subkey_raw = doc.expand_strings(&fields[1])?;
    if fields.len() == 2 {
        let subkey = validate_ie_subkey(&subkey_raw, true)?;
        return Ok(RegOp::DeleteSubkey { root, subkey });
    }
    let value_name_raw = doc.expand_strings(&fields[2])?;
    if value_name_raw.is_empty()
        || value_name_raw.len() > MAX_VALUE_NAME_CHARS
        || value_name_raw.chars().any(|c| c.is_control())
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let subkey = validate_ie_subkey(&subkey_raw, false)?;
    Ok(RegOp::DeleteValue {
        root,
        subkey,
        value_name: value_name_raw,
    })
}

fn plan_install_section(doc: &InfDocument, section_name: &str) -> Result<Vec<RegOp>, u32> {
    let Some(lines) = doc.section_lines(section_name) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    if lines.is_empty() {
        return Err(err::ERROR_INVALID_DATA);
    }

    let mut ops = Vec::new();
    let mut has_substantive_op = false;
    for line in lines {
        let Some((key, rhs)) = split_key_value_outside_quotes(line) else {
            return Err(err::ERROR_INVALID_DATA);
        };
        let is_add = key.eq_ignore_ascii_case("AddReg");
        let is_del = key.eq_ignore_ascii_case("DelReg");
        if !is_add && !is_del {
            // Strictly forbid RunPreSetupCommands, RunPostSetupCommands,
            // RegisterOCXs, CopyFiles, DelFiles, DelDirs, PerUserInstall, etc.
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let target_secs = split_inf_fields(rhs, MAX_INF_SECTIONS)?;
        if target_secs.is_empty() {
            return Err(err::ERROR_INVALID_DATA);
        }
        for raw_sec in target_secs {
            let sec = doc.expand_strings(&raw_sec)?;
            let sec = sec.trim();
            if sec.is_empty() {
                return Err(err::ERROR_INVALID_DATA);
            }
            let Some(reg_lines) = doc.section_lines(sec) else {
                return Err(err::ERROR_INVALID_DATA);
            };
            if reg_lines.is_empty() {
                return Err(err::ERROR_INVALID_DATA);
            }
            for reg_line in reg_lines {
                let op = if is_add {
                    parse_add_reg_line(doc, reg_line)?
                } else {
                    parse_del_reg_line(doc, reg_line)?
                };
                if !matches!(op, RegOp::CreateKeyOnly { .. }) {
                    has_substantive_op = true;
                }
                if ops.len() >= MAX_REG_OPS {
                    return Err(err::ERROR_INVALID_DATA);
                }
                ops.push(op);
            }
        }
    }

    if ops.is_empty() || !has_substantive_op {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(ops)
}

unsafe fn execute_and_verify_ops(ops: &[RegOp]) -> Result<SectionExecSummary, u32> {
    let mut summary = SectionExecSummary::default();

    for op in ops {
        match op {
            RegOp::SetValue {
                root,
                subkey,
                value_name,
                reg_type,
                data,
                no_clobber,
            } => {
                let sub_w = to_wide_z(subkey);
                let mut hkey: HANDLE = null_mut();
                let rc = RegCreateKeyExW(
                    *root as HANDLE,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                );
                if rc != err::ERROR_SUCCESS || hkey.is_null() {
                    return Err(if rc == 0 { err::ERROR_GEN_FAILURE } else { rc });
                }
                let _key_guard = RegKeyGuard(hkey);

                let vn_w = value_name.as_deref().map(to_wide_z);
                let vn_ptr = vn_w.as_ref().map_or(null(), |v| v.as_ptr());

                if *no_clobber {
                    let mut existing_cb = 0u32;
                    let qrc = RegQueryValueExW(
                        hkey,
                        vn_ptr,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        &mut existing_cb,
                    );
                    if qrc == err::ERROR_SUCCESS || qrc == err::ERROR_MORE_DATA {
                        summary.no_clobber_skips += 1;
                        continue;
                    }
                }

                let wrc = RegSetValueExW(
                    hkey,
                    vn_ptr,
                    0,
                    *reg_type,
                    data.as_ptr(),
                    data.len() as u32,
                );
                if wrc != err::ERROR_SUCCESS {
                    return Err(wrc);
                }

                // Positive readback verification against the live guest registry.
                let mut got_type = 0u32;
                let mut got_len = data.len() as u32;
                let mut readback = vec![0u8; data.len().max(1)];
                let vrc = RegQueryValueExW(
                    hkey,
                    vn_ptr,
                    null_mut(),
                    &mut got_type,
                    if data.is_empty() {
                        null_mut()
                    } else {
                        readback.as_mut_ptr()
                    },
                    &mut got_len,
                );
                if vrc != err::ERROR_SUCCESS
                    || got_type != *reg_type
                    || got_len as usize != data.len()
                    || &readback[..data.len()] != data.as_slice()
                {
                    return Err(err::ERROR_GEN_FAILURE);
                }
                summary.positive_writes += 1;
            }
            RegOp::DeleteValue {
                root,
                subkey,
                value_name,
            } => {
                let sub_w = to_wide_z(subkey);
                let mut hkey: HANDLE = null_mut();
                let orc = RegOpenKeyExW(*root as HANDLE, sub_w.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey);
                if orc == err::ERROR_FILE_NOT_FOUND || orc == err::ERROR_PATH_NOT_FOUND {
                    continue;
                }
                if orc != err::ERROR_SUCCESS || hkey.is_null() {
                    return Err(if orc == 0 { err::ERROR_GEN_FAILURE } else { orc });
                }
                let _key_guard = RegKeyGuard(hkey);
                let vn_w = to_wide_z(value_name);
                let drc = RegDeleteValueW(hkey, vn_w.as_ptr());
                if drc == err::ERROR_SUCCESS {
                    let mut cb = 0u32;
                    let check = RegQueryValueExW(
                        hkey,
                        vn_w.as_ptr(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        &mut cb,
                    );
                    if check == err::ERROR_SUCCESS || check == err::ERROR_MORE_DATA {
                        return Err(err::ERROR_GEN_FAILURE);
                    }
                    summary.actual_deletes += 1;
                } else if drc != err::ERROR_FILE_NOT_FOUND {
                    return Err(drc);
                }
            }
            RegOp::DeleteSubkey { root, subkey } => {
                let sub_w = to_wide_z(subkey);
                let mut pre_key: HANDLE = null_mut();
                let existed =
                    RegOpenKeyExW(*root as HANDLE, sub_w.as_ptr(), 0, KEY_READ, &mut pre_key)
                        == err::ERROR_SUCCESS
                        && !pre_key.is_null();
                if existed {
                    RegCloseKey(pre_key);
                }
                let drc = RegDeleteTreeW(*root as HANDLE, sub_w.as_ptr());
                if drc != err::ERROR_SUCCESS
                    && drc != err::ERROR_FILE_NOT_FOUND
                    && drc != err::ERROR_PATH_NOT_FOUND
                {
                    return Err(drc);
                }
                let mut post_key: HANDLE = null_mut();
                let still_exists =
                    RegOpenKeyExW(*root as HANDLE, sub_w.as_ptr(), 0, KEY_READ, &mut post_key)
                        == err::ERROR_SUCCESS
                        && !post_key.is_null();
                if still_exists {
                    RegCloseKey(post_key);
                    return Err(err::ERROR_GEN_FAILURE);
                }
                if existed {
                    summary.actual_deletes += 1;
                }
            }
            RegOp::CreateKeyOnly { root, subkey } => {
                let sub_w = to_wide_z(subkey);
                let mut hkey: HANDLE = null_mut();
                let rc = RegCreateKeyExW(
                    *root as HANDLE,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                );
                if rc != err::ERROR_SUCCESS || hkey.is_null() {
                    return Err(if rc == 0 { err::ERROR_GEN_FAILURE } else { rc });
                }
                RegCloseKey(hkey);
            }
        }
    }

    if !summary.has_positive_effect() {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(summary)
}

/// Builds `<WindowsDir>\inf\iereset.inf` matching WS03 `ResetWebSettingsHelper`
/// (`0xbf0b0..0xbf0f7`, `wnsprintfW(..., 0x104, L"%s\\%s\\%s", szWinDir, L"inf", L"iereset.inf")`).
unsafe fn resolve_iereset_inf_win_path() -> Result<String, u32> {
    let mut win_dir = [0u16; MAX_PATH_CCH];
    let len = GetWindowsDirectoryW(win_dir.as_mut_ptr(), MAX_PATH_CCH as u32) as usize;
    if len == 0 || len >= MAX_PATH_CCH {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let dir_str = String::from_utf16(&win_dir[..len]).map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
    let trimmed = dir_str.trim_end_matches('\\');
    let full = format!(r"{trimmed}\inf\iereset.inf");
    if full.encode_utf16().count() >= MAX_PATH_CCH {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(full)
}

unsafe fn read_guest_iereset_inf_bytes(win_path: &str) -> Result<Vec<u8>, u32> {
    let mount_root = fixed_mount_root(win_path).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    let host_path = to_host(win_path).ok_or(err::ERROR_FILE_NOT_FOUND)?;

    // Reject missing files, directories, and symlinks (no escape outside guest VFS).
    let link_meta = std::fs::symlink_metadata(&host_path).map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
    if !link_meta.file_type().is_file() || link_meta.nlink() != 1 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let canon_root = mount_root.canonicalize().map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
    let canon_file = host_path.canonicalize().map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
    if !canon_file.starts_with(&canon_root) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let file_len = link_meta.len();
    if file_len == 0 || file_len > MAX_INF_BYTES as u64 {
        return Err(err::ERROR_INVALID_DATA);
    }

    let saved = last_error();
    let read_res = (|| -> Result<Vec<u8>, u32> {
        let handle = create_file(
            win_path,
            GENERIC_READ,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
        )
        .map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
        let file_obj = get_file(handle);
        let _ = CloseHandle(handle);
        let Some(file_obj) = file_obj.filter(|f| f.kind == FileKind::Disk) else {
            return Err(err::ERROR_ACCESS_DENIED);
        };
        let meta = file_obj.file().metadata().map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
        let identity = |m: &std::fs::Metadata| {
            (m.dev(), m.ino(), m.nlink(), m.len(), m.ctime(), m.ctime_nsec(), m.mtime(), m.mtime_nsec())
        };
        if !meta.is_file() || identity(&meta) != identity(&link_meta) {
            return Err(err::ERROR_INVALID_DATA);
        }
        let size = meta.len() as usize;
        let mut buf = Vec::new();
        buf.try_reserve_exact(size).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        buf.resize(size, 0);
        file_obj
            .file()
            .read_exact_at(&mut buf, 0)
            .map_err(|_| err::ERROR_GEN_FAILURE)?;
        if !std::fs::symlink_metadata(&host_path).is_ok_and(|m| identity(&m) == identity(&meta))
            || host_path.canonicalize().ok().as_ref() != Some(&canon_file)
        {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(buf)
    })();
    set_last_error(saved);
    read_res
}

/// Verified guest-local equivalent of WS03 `ResetWebSettingsHelper` (`0xbf060`).
///
/// Loads `<WindowsDir>\inf\iereset.inf`, validates `[RestoreBrowserSettings]`
/// (and `[RestoreHomePage]` when `reset_home_page` is true) completely before
/// applying any change, executes only benign allowlisted IE registry writes/deletes,
/// and positively verifies readback of every applied setting.
unsafe fn reset_web_settings_helper(reset_home_page: bool) -> Result<(), (HRESULT, u32)> {
    let win_path = resolve_iereset_inf_win_path().map_err(|e| (E_FAIL, e))?;
    let bytes = read_guest_iereset_inf_bytes(&win_path).map_err(|e| (E_FAIL, e))?;
    let text = decode_inf_bytes(&bytes).map_err(|e| (E_FAIL, e))?;
    let doc = InfDocument::parse(&text).map_err(|e| (E_FAIL, e))?;

    // Validate ALL requested sections completely before touching the registry.
    let browser_ops =
        plan_install_section(&doc, "RestoreBrowserSettings").map_err(|e| (E_FAIL, e))?;
    let home_ops = if reset_home_page {
        Some(plan_install_section(&doc, "RestoreHomePage").map_err(|e| (E_FAIL, e))?)
    } else {
        None
    };

    execute_and_verify_ops(&browser_ops).map_err(|e| (E_FAIL, e))?;
    if let Some(ref ops) = home_ops {
        execute_and_verify_ops(ops).map_err(|e| (E_FAIL, e))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Guest MUI resource helpers + modal dialog 0x6005
// ---------------------------------------------------------------------------

unsafe fn load_shdoclc_string(res_id: u32, fallback: &str) -> String {
    let saved = last_error();
    let loaded = (|| -> Option<String> {
        let store = GuestStringResourceStore::open_for_module("shdoclc.dll", "shdoclc.dll.mui")?;
        let units = store.load_string(res_id, MAX_RES_STRING_CCH)?;
        if units.is_empty() {
            return None;
        }
        Some(String::from_utf16_lossy(&units))
    })();
    set_last_error(saved);
    loaded.unwrap_or_else(|| fallback.to_string())
}

fn push_words(bytes: &mut Vec<u8>, values: &[u16]) {
    for &v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_str_z(bytes: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        if unit != 0 {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
}

/// Builds an in-memory Win32 `DLGTEMPLATE` matching WS03 `shdoclc.dll` dialog
/// `0x6005` (`24581`) with prompt text, checkbox `0x6006` (`"Also reset my home
/// page"`), `IDYES` (`6`), and `IDNO` (`7`).
///
/// Omits `WS_VISIBLE` so `DialogBoxIndirectParamW` completes `WM_INITDIALOG`
/// (including `CheckDlgButton(0x6006, BST_CHECKED)`) before `ShowWindow` fires
/// `WM_SHOWWINDOW` / `WM_WINDOWPOSCHANGED`.
fn build_reset_web_settings_template(title: &str) -> Vec<u8> {
    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
    let ex_style = ws::EX_DLGMODALFRAME;
    let cdit = 4u16;

    let mut bytes = Vec::with_capacity(512);
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex_style.to_le_bytes());
    push_words(&mut bytes, &[cdit, 0, 0, 240, 96, 0, 0]);
    push_str_z(&mut bytes, title);

    let mut add_item = |class: u16, id: i32, extra: u32, rect: [u16; 4], text: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        push_words(&mut bytes, &rect);
        push_words(&mut bytes, &[id as u16, 0xFFFF, class]);
        push_str_z(&mut bytes, text);
        push_words(&mut bytes, &[0]);
    };

    add_item(
        CLASS_STATIC,
        IDC_RESET_PROMPT_TEXT,
        SS_NOPREFIX,
        [10, 10, 220, 32],
        "Do you want to reset your Internet Explorer Web settings to their original defaults?",
    );
    add_item(
        CLASS_BUTTON,
        IDC_RESET_HOME_PAGE,
        ws::TABSTOP | BS_AUTOCHECKBOX,
        [10, 48, 220, 12],
        "&Also reset my home page",
    );
    add_item(
        CLASS_BUTTON,
        IDYES,
        ws::TABSTOP | BS_DEFPUSHBUTTON,
        [124, 72, 50, 14],
        "&Yes",
    );
    add_item(
        CLASS_BUTTON,
        IDNO,
        ws::TABSTOP | BS_PUSHBUTTON,
        [180, 72, 50, 14],
        "&No",
    );

    bytes
}

unsafe fn center_window_on_desktop(hdlg: HWND) {
    let desktop = window::GetDesktopWindow();
    if desktop.is_null() {
        return;
    }
    let mut rc_dlg = RECT::default();
    let mut rc_desk = RECT::default();
    if window::GetWindowRect(hdlg, &mut rc_dlg) == FALSE
        || window::GetWindowRect(desktop, &mut rc_desk) == FALSE
    {
        return;
    }
    let dlg_w = rc_dlg.right.saturating_sub(rc_dlg.left);
    let dlg_h = rc_dlg.bottom.saturating_sub(rc_dlg.top);
    let desk_w = rc_desk.right.saturating_sub(rc_desk.left);
    let desk_h = rc_desk.bottom.saturating_sub(rc_desk.top);
    let x = rc_desk.left.saturating_add((desk_w.saturating_sub(dlg_w)) / 2);
    let y = rc_desk.top.saturating_add((desk_h.saturating_sub(dlg_h)) / 2);
    window::SetWindowPos(
        hdlg,
        null_mut(),
        x,
        y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPhase {
    Init,
    Open,
    Confirming,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DlgOutcome {
    Pending,
    Declined,
    ResetWithoutHomePage,
    ResetWithHomePage,
    ResetFailed(u32),
    Aborted(HRESULT, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    PushButton,
    CheckBox,
}

struct ResetDialogSession {
    token: usize,
    hwnd: Cell<usize>,
    dlg_win: RefCell<Option<Arc<window::Window>>>,
    prompt_win: RefCell<Option<Arc<window::Window>>>,
    chk_win: RefCell<Option<Arc<window::Window>>>,
    yes_win: RefCell<Option<Arc<window::Window>>>,
    no_win: RefCell<Option<Arc<window::Window>>>,
    require_native: bool,
    phase: Cell<DialogPhase>,
    ended_by_us: Cell<bool>,
    owner: HWND,
    owner_ref: Option<Arc<window::Window>>,
    output: Option<OutputSpan>,
    outcome: Cell<DlgOutcome>,
}

static NEXT_RESET_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static IN_RESET_DIALOG: Cell<bool> = const { Cell::new(false) };
    static ACTIVE_RESET_DLGS: RefCell<Vec<Rc<ResetDialogSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        IN_RESET_DIALOG.set(false);
    }
}

struct SessionGuard(usize);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE_RESET_DLGS.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

fn button_style_matches(style: u32, kind: Option<ButtonKind>) -> bool {
    match kind {
        None => true,
        Some(ButtonKind::PushButton) => (style & BS_TYPEMASK) <= BS_DEFPUSHBUTTON,
        Some(ButtonKind::CheckBox) => (style & BS_TYPEMASK) == BS_AUTOCHECKBOX,
    }
}

unsafe fn capture_control(
    hdlg: HWND,
    id: i32,
    class_name: &str,
    expected_wndproc: usize,
    btn_kind: Option<ButtonKind>,
    require_native: bool,
) -> Result<Arc<window::Window>, (HRESULT, u32)> {
    let ctrl_hwnd = dialog::GetDlgItem(hdlg, id);
    let Some(w) = window::get(ctrl_hwnd as usize).filter(|w| {
        let d = w.data();
        w.tid == thread_id()
            && w.class.system
            && w.class.name.eq_ignore_ascii_case(class_name)
            && d.parent == hdlg as usize
            && d.id == id as usize
            && !d.destroying
            && d.wndproc == expected_wndproc
            && button_style_matches(d.style, btn_kind)
    }) else {
        return Err((hresult_from_win32(err::ERROR_INVALID_DATA), err::ERROR_INVALID_DATA));
    };
    if require_native && !w.data().native_control {
        return Err((
            hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION),
            ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION,
        ));
    }
    Ok(w)
}

impl ResetDialogSession {
    fn disarm(&self) {
        self.phase.set(DialogPhase::Closed);
    }

    unsafe fn abort(&self, hdlg: HWND, hr: HRESULT, code: u32) {
        if self.phase.get() == DialogPhase::Closed {
            return;
        }
        self.phase.set(DialogPhase::Closed);
        self.outcome.set(DlgOutcome::Aborted(hr, code));
        self.ended_by_us.set(false);
        if !hdlg.is_null() {
            dialog::EndDialog(hdlg, -1);
        }
    }

    unsafe fn decline(&self, hdlg: HWND) {
        if self.phase.get() != DialogPhase::Open {
            return;
        }
        // Lock active session outcome before EndDialog callbacks run.
        self.phase.set(DialogPhase::Closed);
        self.outcome.set(DlgOutcome::Declined);
        self.ended_by_us.set(true);
        dialog::EndDialog(hdlg, 0);
    }

    fn verify_dialog_live(&self, hdlg: HWND) -> Option<Arc<window::Window>> {
        if hdlg.is_null() || self.hwnd.get() != hdlg as usize {
            return None;
        }
        let expected = self.dlg_win.borrow().clone()?;
        let live = window::get(hdlg as usize)?;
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

    fn dialog_is_visible(&self, hdlg: HWND) -> bool {
        self.verify_dialog_live(hdlg)
            .is_some_and(|w| w.data().visible)
    }

    unsafe fn verify_control(
        &self,
        hdlg: HWND,
        id: i32,
        class_name: &str,
        expected_wndproc: usize,
        btn_kind: Option<ButtonKind>,
        require_native: bool,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_dialog_live(hdlg)?;
        let expected = slot.borrow().clone()?;
        let ctrl_hwnd = dialog::GetDlgItem(hdlg, id);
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
        if d.parent != hdlg as usize
            || d.id != id as usize
            || d.destroying
            || d.wndproc != expected_wndproc
            || !button_style_matches(d.style, btn_kind)
            || (require_native && !d.native_control)
        {
            return None;
        }
        Some(ctrl_hwnd)
    }

    unsafe fn verify_push_button(
        &self,
        hdlg: HWND,
        id: i32,
        slot: &RefCell<Option<Arc<window::Window>>>,
    ) -> Option<HWND> {
        self.verify_control(
            hdlg,
            id,
            "Button",
            user32::WNDPROC_HANDLE_BUTTON,
            Some(ButtonKind::PushButton),
            self.require_native,
            slot,
        )
    }

    unsafe fn verify_all_controls(&self, hdlg: HWND) -> Option<HWND> {
        self.verify_control(
            hdlg,
            IDC_RESET_PROMPT_TEXT,
            "Static",
            user32::WNDPROC_HANDLE_STATIC,
            None,
            false,
            &self.prompt_win,
        )?;
        let chk = self.verify_control(
            hdlg,
            IDC_RESET_HOME_PAGE,
            "Button",
            user32::WNDPROC_HANDLE_BUTTON,
            Some(ButtonKind::CheckBox),
            self.require_native,
            &self.chk_win,
        )?;
        self.verify_push_button(hdlg, IDYES, &self.yes_win)?;
        self.verify_push_button(hdlg, IDNO, &self.no_win)?;
        Some(chk)
    }
}

/// Retail `ResetWebSettingsDlgProc` (`0xbf2a0`) for dialog `0x6005`.
unsafe extern "win64" fn reset_web_settings_dlg_proc(
    hdlg: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_RESET_DLGS.with(|stack| {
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
                .find(|s| s.hwnd.get() == hdlg as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            let Some(dlg_win) = window::get(hdlg as usize).filter(|w| {
                let d = w.data();
                w.tid == thread_id()
                    && !d.destroying
                    && d.wndproc == user32::WNDPROC_HANDLE_DEF_DLG_W
            }) else {
                session.disarm();
                return 0;
            };
            session.hwnd.set(hdlg as usize);
            *session.dlg_win.borrow_mut() = Some(dlg_win);

            if let Err(code) = revalidate_owner(session.owner, session.owner_ref.as_ref()) {
                session.abort(hdlg, hresult_from_win32(code), code);
                return 0;
            }
            let prompt_win = match capture_control(
                hdlg,
                IDC_RESET_PROMPT_TEXT,
                "Static",
                user32::WNDPROC_HANDLE_STATIC,
                None,
                false,
            ) {
                Ok(w) => w,
                Err((hr, code)) => {
                    session.abort(hdlg, hr, code);
                    return 0;
                }
            };
            let chk_win = match capture_control(
                hdlg,
                IDC_RESET_HOME_PAGE,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::CheckBox),
                session.require_native,
            ) {
                Ok(w) => w,
                Err((hr, code)) => {
                    session.abort(hdlg, hr, code);
                    return 0;
                }
            };
            let yes_win = match capture_control(
                hdlg,
                IDYES,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::PushButton),
                session.require_native,
            ) {
                Ok(w) => w,
                Err((hr, code)) => {
                    session.abort(hdlg, hr, code);
                    return 0;
                }
            };
            let no_win = match capture_control(
                hdlg,
                IDNO,
                "Button",
                user32::WNDPROC_HANDLE_BUTTON,
                Some(ButtonKind::PushButton),
                session.require_native,
            ) {
                Ok(w) => w,
                Err((hr, code)) => {
                    session.abort(hdlg, hr, code);
                    return 0;
                }
            };

            *session.prompt_win.borrow_mut() = Some(prompt_win);
            *session.chk_win.borrow_mut() = Some(chk_win);
            *session.yes_win.borrow_mut() = Some(yes_win);
            *session.no_win.borrow_mut() = Some(no_win);

            // Retail `0xbf3d1..0xbf3f0`: CenterWindow(hdlg, GetDesktopWindow()),
            // then CheckDlgButton(hdlg, 0x6006, BST_CHECKED).
            center_window_on_desktop(hdlg);
            if session.phase.get() != DialogPhase::Init {
                return 0;
            }
            dialog::CheckDlgButton(hdlg, IDC_RESET_HOME_PAGE, BST_CHECKED);
            if session.phase.get() != DialogPhase::Init {
                return 0;
            }
            if session.verify_all_controls(hdlg).is_none() {
                session.abort(
                    hdlg,
                    hresult_from_win32(err::ERROR_INVALID_DATA),
                    err::ERROR_INVALID_DATA,
                );
                return 0;
            }
            if let Err(code) = revalidate_owner(session.owner, session.owner_ref.as_ref()) {
                session.abort(hdlg, hresult_from_win32(code), code);
                return 0;
            }
            if session.output.as_ref().is_some_and(|s| !s.publish(None, || {})) {
                session.abort(hdlg, E_POINTER, err::ERROR_NOACCESS);
                return 0;
            }
            session.phase.set(DialogPhase::Open);
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as usize;
            if notify != 0 {
                return 0;
            }
            if session.phase.get() != DialogPhase::Open || !session.dialog_is_visible(hdlg) {
                return 0;
            }
            match id {
                IDCANCEL => {
                    // Dialog 0x6005 has no IDCANCEL control; only a null control HWND
                    // (e.g. Escape / DefDlgProc WM_CLOSE translation) is authorized.
                    if lp != 0 || !dialog::GetDlgItem(hdlg, IDCANCEL).is_null() {
                        return 0;
                    }
                    if session.verify_all_controls(hdlg).is_none() {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    }
                    session.decline(hdlg);
                    1
                }
                IDNO => {
                    let Some(target) = session.verify_push_button(hdlg, IDNO, &session.no_win)
                    else {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    };
                    if lp as usize != target as usize {
                        return 0;
                    }
                    if window::IsWindowEnabled(target) == FALSE
                        || window::IsWindowVisible(target) == FALSE
                    {
                        return 0;
                    }
                    if session.verify_all_controls(hdlg).is_none() {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    }
                    session.decline(hdlg);
                    1
                }
                IDYES => {
                    let Some(target) = session.verify_push_button(hdlg, IDYES, &session.yes_win)
                    else {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    };
                    if lp as usize != target as usize {
                        return 0;
                    }
                    if window::IsWindowEnabled(target) == FALSE
                        || window::IsWindowVisible(target) == FALSE
                    {
                        return 0;
                    }
                    if session.verify_all_controls(hdlg).is_none() {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    }

                    session.phase.set(DialogPhase::Confirming);
                    if let Err(code) = revalidate_owner(session.owner, session.owner_ref.as_ref()) {
                        session.abort(hdlg, hresult_from_win32(code), code);
                        return 1;
                    }
                    let reset_home_page =
                        dialog::IsDlgButtonChecked(hdlg, IDC_RESET_HOME_PAGE) == BST_CHECKED;
                    if session.phase.get() != DialogPhase::Confirming
                        || !session.dialog_is_visible(hdlg)
                        || session.verify_all_controls(hdlg).is_none()
                    {
                        session.abort(
                            hdlg,
                            hresult_from_win32(err::ERROR_INVALID_DATA),
                            err::ERROR_INVALID_DATA,
                        );
                        return 1;
                    }
                    if let Err(code) = revalidate_owner(session.owner, session.owner_ref.as_ref()) {
                        session.abort(hdlg, hresult_from_win32(code), code);
                        return 1;
                    }
                    // Re-check output pointer writability BEFORE mutating guest state.
                    if session.output.as_ref().is_some_and(|s| !s.publish(None, || {})) {
                        session.abort(hdlg, E_POINTER, err::ERROR_NOACCESS);
                        return 1;
                    }

                    match reset_web_settings_helper(reset_home_page) {
                        Ok(()) => {
                            let (outcome, end_code) = if reset_home_page {
                                (DlgOutcome::ResetWithHomePage, 2isize)
                            } else {
                                (DlgOutcome::ResetWithoutHomePage, 1isize)
                            };
                            // Lock active session outcome before association broadcasts and EndDialog callbacks.
                            session.phase.set(DialogPhase::Closed);
                            session.outcome.set(outcome);
                            session.ended_by_us.set(true);
                            if !super::assoc450::is_ie_default_browser() {
                                let _ = super::assoc450::install_browser_associations();
                            }
                            dialog::EndDialog(hdlg, end_code);
                        }
                        Err((_hr, code)) => {
                            session.phase.set(DialogPhase::Closed);
                            session.outcome.set(DlgOutcome::ResetFailed(code));
                            session.ended_by_us.set(true);
                            dialog::EndDialog(hdlg, -1);
                        }
                    }
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            if session.phase.get() == DialogPhase::Open
                && session.dialog_is_visible(hdlg)
                && session.verify_all_controls(hdlg).is_some()
            {
                session.decline(hdlg);
            }
            1
        }
        wm::SHOWWINDOW => {
            if wp == 0 && session.phase.get() != DialogPhase::Closed {
                session.abort(
                    hdlg,
                    hresult_from_win32(err::ERROR_INVALID_DATA),
                    err::ERROR_INVALID_DATA,
                );
            }
            0
        }
        wm::WINDOWPOSCHANGING | wm::WINDOWPOSCHANGED => {
            if lp != 0
                && session.phase.get() != DialogPhase::Closed
                && ui_guest::valid(lp as usize, size_of::<window::WINDOWPOS>(), false)
            {
                let wpos = read_unaligned(lp as *const window::WINDOWPOS);
                if (wpos.flags & window::SWP_HIDEWINDOW) != 0 {
                    session.abort(
                        hdlg,
                        hresult_from_win32(err::ERROR_INVALID_DATA),
                        err::ERROR_INVALID_DATA,
                    );
                }
            }
            0
        }
        wm::DESTROY => {
            if session.phase.get() != DialogPhase::Closed {
                session.disarm();
            }
            0
        }
        wm::NCDESTROY => {
            if session.phase.get() != DialogPhase::Closed {
                session.disarm();
            }
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

/// Historical WS03 SP2 x64 `shdocvw.dll` private ordinal `#223`
/// (`ResetWebSettings_IeframeProxy` RVA `0x7c330` -> `ResetWebSettings` RVA
/// `0xbf410`, ordinal-only `-noname`).
///
/// `HRESULT WINAPI ResetWebSettings(HWND hwnd, BOOL *pfChangedHomePage)`
pub(super) unsafe extern "win64" fn reset_web_settings(
    owner: HWND,
    changed: *mut BOOL,
) -> HRESULT {
    if IN_RESET_DIALOG.replace(true) {
        set_last_error(ERROR_BUSY);
        return hresult_from_win32(ERROR_BUSY);
    }
    let _reentry = ReentrancyGuard;

    let output = if changed.is_null() {
        None
    } else {
        let Some(out) = OutputSpan::capture(changed as usize, size_of::<BOOL>(), writable) else {
            set_last_error(err::ERROR_NOACCESS);
            return E_POINTER;
        };
        Some(out)
    };

    let owner_ref = match validate_owner(owner) {
        Ok(r) => r,
        Err(code) => {
            set_last_error(code);
            return hresult_from_win32(code);
        }
    };

    if output.as_ref().is_some_and(|s| !s.publish(None, || changed.write_unaligned(FALSE))) {
        set_last_error(err::ERROR_NOACCESS);
        return E_POINTER;
    }

    let interactive = is_interactive_gui();
    if !interactive && !ui::has_modal_driver() {
        log::warn!(
            "ResetWebSettings: non-interactive headless session -> ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION"
        );
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let title = load_shdoclc_string(IDS_RESET_TITLE, "Reset Web Settings");

    let token = NEXT_RESET_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(ResetDialogSession {
        token,
        hwnd: Cell::new(0),
        dlg_win: RefCell::new(None),
        prompt_win: RefCell::new(None),
        chk_win: RefCell::new(None),
        yes_win: RefCell::new(None),
        no_win: RefCell::new(None),
        require_native: interactive,
        phase: Cell::new(DialogPhase::Init),
        ended_by_us: Cell::new(false),
        owner,
        owner_ref: owner_ref.clone(),
        output,
        outcome: Cell::new(DlgOutcome::Pending),
    });
    ACTIVE_RESET_DLGS.with(|stack| stack.borrow_mut().push(Rc::clone(&session)));
    let _session_guard = SessionGuard(token);

    let proc = register_typed_host_wndproc(reset_web_settings_dlg_proc);
    let template = build_reset_web_settings_template(&title);
    let dlg_ret =
        dialog::DialogBoxIndirectParamW(null_mut(), template.as_ptr(), owner, proc, token as LPARAM);

    let outcome = session.outcome.get();
    let ended_by_us = session.ended_by_us.get();
    match (dlg_ret, ended_by_us, outcome) {
        (0, true, DlgOutcome::Declined) => S_FALSE,
        (2, true, DlgOutcome::ResetWithHomePage)
        | (1, true, DlgOutcome::ResetWithoutHomePage) => {
            if let Err(code) = revalidate_owner(owner, owner_ref.as_ref()) {
                set_last_error(code);
                return hresult_from_win32(code);
            }
            if dlg_ret == 2
                && session
                    .output
                    .as_ref()
                    .is_some_and(|s| !s.publish(None, || changed.write_unaligned(TRUE)))
            {
                set_last_error(err::ERROR_NOACCESS);
                return E_POINTER;
            }
            if !is_interactive_gui() && !ui::has_modal_driver() {
                set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
                return hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            }
            let body = load_shdoclc_string(
                IDS_RESET_SUCCESS,
                "Internet Explorer has finished resetting your Web settings.",
            );
            let confirm = present_modal_dialog(owner, &title, &body, MB_OK | MB_ICONINFORMATION);
            if confirm != IDOK {
                let code = last_error();
                return if code != 0 {
                    hresult_from_win32(code)
                } else {
                    E_FAIL
                };
            }
            S_OK
        }
        (_, true, DlgOutcome::ResetFailed(code)) => {
            if let Err(owner_err) = revalidate_owner(owner, owner_ref.as_ref()) {
                set_last_error(owner_err);
                return hresult_from_win32(owner_err);
            }
            if !is_interactive_gui() && !ui::has_modal_driver() {
                set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
                return hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            }
            let body = load_shdoclc_string(
                IDS_RESET_FAILURE,
                "Internet Explorer could not reset your Web settings.",
            );
            let confirm = present_modal_dialog(owner, &title, &body, MB_OK | MB_ICONEXCLAMATION);
            if confirm != IDOK {
                let err_code = last_error();
                if err_code != 0 {
                    return hresult_from_win32(err_code);
                }
            }
            set_last_error(code);
            E_FAIL
        }
        (_, _, DlgOutcome::Aborted(hr, code)) => {
            if hr == E_POINTER {
                set_last_error(code);
                return hr;
            }
            if let Err(owner_err) = revalidate_owner(owner, owner_ref.as_ref()) {
                set_last_error(owner_err);
                return hresult_from_win32(owner_err);
            }
            set_last_error(code);
            hr
        }
        _ => {
            if let Err(code) = revalidate_owner(owner, owner_ref.as_ref()) {
                set_last_error(code);
                return hresult_from_win32(code);
            }
            set_last_error(err::ERROR_INVALID_DATA);
            hresult_from_win32(err::ERROR_INVALID_DATA)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::assoc450::tests::RegistrySandbox;
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::user32::{class, message, WNDPROC_HANDLE_DEF_WINDOW_W};

    const IE_MAIN_KEY: &str = r"Software\Microsoft\Internet Explorer\Main";
    const IE_SEARCH_KEY: &str = r"Software\Microsoft\Internet Explorer\Search";
    const IE_SEARCHURL_CHILD: &str = r"Software\Microsoft\Internet Explorer\SearchUrl\Reset450Tmp";

    const SAMPLE_VALID_INF: &str = "\
[Version]\r\n\
Signature=\"$CHICAGO$\"\r\n\
AdvancedINF=2.5\r\n\
\r\n\
[RestoreBrowserSettings]\r\n\
AddReg=AddReg.Browser\r\n\
DelReg=DelReg.Browser\r\n\
\r\n\
[RestoreHomePage]\r\n\
AddReg=AddReg.Home\r\n\
\r\n\
[AddReg.Browser]\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0,\"%SEARCH_PAGE_URL%\"\r\n\
HKLM,\"Software\\Microsoft\\Internet Explorer\\Search\",\"SearchAssistant\",0,\"%SEARCH_ASSISTANT_URL%\"\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Use Custom Search URL\",0x00010001,0\r\n\
\r\n\
[DelReg.Browser]\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Reset450Hijack\"\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\SearchUrl\\Reset450Tmp\"\r\n\
\r\n\
[AddReg.Home]\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"%START_PAGE_URL%\"\r\n\
HKLM,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Default_Page_URL\",0,\"%START_PAGE_URL%\"\r\n\
\r\n\
[Strings]\r\n\
START_PAGE_URL=\"http://home.reset450.invalid/\"\r\n\
SEARCH_PAGE_URL=\"http://search.reset450.invalid/\"\r\n\
SEARCH_ASSISTANT_URL=\"http://assistant.reset450.invalid/\"\r\n";

    thread_local! {
        static HOOK_STEPS: RefCell<Vec<Box<dyn FnOnce(HWND)>>> = const {
            RefCell::new(Vec::new())
        };
        static DESTROY_ON_DLG1_DESTROY: Cell<usize> = const { Cell::new(0) };
        static DLG1_HWND: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "win64" fn test_driver_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code >= 0 && lp != 0 {
            let cwp = (lp as *const ui::CWPSTRUCT).read_unaligned();
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let is_dlg1 = !dialog::GetDlgItem(hdlg, IDC_RESET_HOME_PAGE).is_null()
                    && !dialog::GetDlgItem(hdlg, IDYES).is_null();
                let is_dlg2 = dialog::GetDlgItem(hdlg, IDC_RESET_HOME_PAGE).is_null()
                    && !dialog::GetDlgItem(hdlg, IDOK).is_null();
                if is_dlg1 {
                    DLG1_HWND.with(|c| c.set(hdlg as usize));
                }
                if is_dlg1 || is_dlg2 {
                    let step = HOOK_STEPS.with(|q| {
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
            } else if cwp.message == wm::DESTROY {
                let target_dlg = DLG1_HWND.with(|c| c.get());
                if target_dlg != 0 && cwp.hwnd == target_dlg {
                    let to_destroy = DESTROY_ON_DLG1_DESTROY.with(|c| c.replace(0));
                    if to_destroy != 0 && window::exists(to_destroy) {
                        window::DestroyWindow(to_destroy as HWND);
                    }
                }
            }
        }
        ui::CallNextHookEx(0, code, wp, lp)
    }

    struct HookGuard(usize);

    impl Drop for HookGuard {
        fn drop(&mut self) {
            HOOK_STEPS.with(|q| q.borrow_mut().clear());
            DESTROY_ON_DLG1_DESTROY.with(|c| c.set(0));
            DLG1_HWND.with(|c| c.set(0));
            if self.0 != 0 {
                unsafe {
                    ui::UnhookWindowsHookEx(self.0);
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
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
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
            let title = to_wide_z("Reset450Owner");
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

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, name: &str, val: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut(),
            ),
            err::ERROR_SUCCESS
        );
        let vn_w = to_wide_z(name);
        let val_w = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                hk,
                vn_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            err::ERROR_SUCCESS
        );
        RegCloseKey(hk);
    }

    unsafe fn set_reg_dw(root: HANDLE, subkey: &str, name: &str, val: u32) {
        let sub_w = to_wide_z(subkey);
        let mut hk: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                null_mut(),
            ),
            err::ERROR_SUCCESS
        );
        let vn_w = to_wide_z(name);
        assert_eq!(
            RegSetValueExW(hk, vn_w.as_ptr(), 0, REG_DWORD, val.to_le_bytes().as_ptr(), 4),
            err::ERROR_SUCCESS
        );
        RegCloseKey(hk);
    }

    unsafe fn get_reg_sz(root: HANDLE, subkey: &str, name: &str) -> Option<String> {
        let sub_w = to_wide_z(subkey);
        let mut hk: HANDLE = null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hk) != err::ERROR_SUCCESS {
            return None;
        }
        let vn_w = to_wide_z(name);
        let mut ty = 0u32;
        let mut buf = [0u16; 512];
        let mut cb = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            hk,
            vn_w.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr().cast(),
            &mut cb,
        );
        RegCloseKey(hk);
        if rc != err::ERROR_SUCCESS || !matches!(ty, REG_SZ | REG_EXPAND_SZ) || cb < 2 {
            return None;
        }
        let n = (cb as usize / 2).min(buf.len());
        let end = buf[..n].iter().position(|&u| u == 0).unwrap_or(n);
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    unsafe fn write_guest_iereset_inf(content: &str) {
        let win_path = resolve_iereset_inf_win_path().expect("win path");
        let host_path = to_host(&win_path).expect("host path");
        std::fs::create_dir_all(host_path.parent().expect("inf parent")).expect("mkdir inf");
        std::fs::write(&host_path, content.as_bytes()).expect("write iereset.inf");
    }

    unsafe fn remove_guest_iereset_inf() {
        if let Ok(win_path) = resolve_iereset_inf_win_path() {
            if let Some(host_path) = to_host(&win_path) {
                let _ = std::fs::remove_file(host_path);
            }
        }
    }

    #[test]
    fn ordinal_223_is_private_and_inf_sandbox_rejects_untrusted_directives() {
        assert_eq!(
            crate::lookup_ordinal("shdocvw.dll", 223),
            Some(reset_web_settings as *const ())
        );
        assert_eq!(crate::lookup("shdocvw.dll", "ResetWebSettings"), None);

        // Build an oversized AddReg binary line exceeding MAX_INF_FIELDS.
        let mut too_many_fields = String::from(
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Blob\",1",
        );
        for _ in 0..=MAX_BINARY_BYTES {
            too_many_fields.push_str(",00");
        }
        too_many_fields.push_str("\r\n");

        // Reject RunPostSetupCommands / RunPreSetupCommands / RegisterOCXs / CopyFiles
        // plus Default HTML Editor, excess fields, invalid KEYONLY/DELVAL, and truncated lines.
        for bad_inf in [
            "[RestoreBrowserSettings]\r\nRunPostSetupCommands=Cmds\r\n[Cmds]\r\ncalc.exe\r\n",
            "[RestoreBrowserSettings]\r\nRunPreSetupCommands=Cmds\r\n[Cmds]\r\ncalc.exe\r\n",
            "[RestoreBrowserSettings]\r\nRegisterOCXs=Ocx\r\n[Ocx]\r\nfoo.dll\r\n",
            "[RestoreBrowserSettings]\r\nCopyFiles=Files\r\n[Files]\r\na.txt\r\n",
            // Disallowed registry root (HKCR) and non-IE Run key.
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCR,\"http\",\"x\",0,\"y\"\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Windows\\CurrentVersion\\Run\",\"Evil\",0,\"x\"\r\n",
            // Dangerous IE subtrees (Extensions, Default HTML Editor).
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Extensions\\{1}\",\"Exec\",0,\"x\"\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Default HTML Editor\\shell\\edit\\command\",\"\",0,\"notepad.exe\"\r\n",
            // Broad DelReg of top-level IE category, extra DelReg fields, empty DelReg value name.
            "[RestoreBrowserSettings]\r\nDelReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\"\r\n",
            "[RestoreBrowserSettings]\r\nDelReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"A\",\"Extra\"\r\n",
            "[RestoreBrowserSettings]\r\nDelReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\SearchUrl\\Reset450Tmp\",\r\n",
            // Invalid KEYONLY combinations (extra flags, value name, trailing value data).
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"\",0x12\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Val\",0x10\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"\",0x10,\"Extra\"\r\n",
            // Invalid DELVAL combinations (extra flags, missing value name, trailing value data).
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Val\",0x06\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Val\",0x14\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"\",0x04\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Val\",0x04,\"Extra\"\r\n",
            // Truncated SetValue lines missing required data field.
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\"\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x2\r\n",
            // Signed prefix or malformed hex byte in flags/binary/dword.
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",+0,\"http://x/\"\r\n",
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Blob\",1,+1\r\n",
            // Unresolved %TOKEN% expansion.
            "[RestoreBrowserSettings]\r\nAddReg=Bad\r\n[Bad]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"%UNDEFINED%\"\r\n",
            // Empty section.
            "[RestoreBrowserSettings]\r\n",
            too_many_fields.as_str(),
        ] {
            let doc = InfDocument::parse(bad_inf).expect("parseable syntax");
            assert!(
                plan_install_section(&doc, "RestoreBrowserSettings").is_err(),
                "expected rejection for INF: {bad_inf}"
            );
        }
    }

    #[test]
    fn no_clobber_skips_existing_values_and_does_not_count_as_write() {
        unsafe {
            let _sb = RegistrySandbox::new("reset_noclobber");
            set_reg_sz(
                HKEY_CURRENT_USER,
                IE_MAIN_KEY,
                "Search Page",
                "http://existing.invalid/",
            );

            // 1. Only a NOCLOBBER entry for an already-existing value -> skips, 0 writes -> Err.
            let only_skip_inf = "\
[RestoreBrowserSettings]\r\n\
AddReg=SkipOnly\r\n\
[SkipOnly]\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x2,\"http://clobber.invalid/\"\r\n";
            let doc = InfDocument::parse(only_skip_inf).expect("parse");
            let ops = plan_install_section(&doc, "RestoreBrowserSettings").expect("plan");
            assert!(execute_and_verify_ops(&ops).is_err());
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://existing.invalid/")
            );

            // 2. NOCLOBBER on existing value + real write on absent value -> preserves existing, writes absent.
            let mixed_inf = "\
[RestoreBrowserSettings]\r\n\
AddReg=Mixed\r\n\
[Mixed]\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x2,\"http://clobber.invalid/\"\r\n\
HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0x2,\"http://new-home.invalid/\"\r\n";
            let doc = InfDocument::parse(mixed_inf).expect("parse");
            let ops = plan_install_section(&doc, "RestoreBrowserSettings").expect("plan");
            let summary = execute_and_verify_ops(&ops).expect("mixed should succeed");
            assert_eq!(summary.no_clobber_skips, 1);
            assert_eq!(summary.positive_writes, 1);
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://existing.invalid/")
            );
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Start Page").as_deref(),
                Some("http://new-home.invalid/")
            );
        }
    }

    #[test]
    fn invalid_inputs_and_headless_refusal_do_not_mutate_state() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\inf");
        unsafe {
            let _sb = RegistrySandbox::new("reset_invalid");
            write_guest_iereset_inf(SAMPLE_VALID_INF);
            set_reg_sz(
                HKEY_CURRENT_USER,
                IE_MAIN_KEY,
                "Search Page",
                "http://keep.invalid/",
            );

            // Invalid owner HWND.
            let mut changed: BOOL = 77;
            set_last_error(0);
            let hr = reset_web_settings(0xDEAD_BEEFusize as HWND, &mut changed);
            assert!(hr < 0);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Unwritable non-null changed pointer.
            let owner = OwnerWindow::create("Reset450InvalidOwner");
            set_last_error(0);
            let hr = reset_web_settings(owner.hwnd, 0x100usize as *mut BOOL);
            assert_eq!(hr, E_POINTER);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // Headless without interactive GUI or hooks -> 1459, *changed = FALSE.
            changed = 99;
            set_last_error(0);
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION));
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(changed, FALSE);
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://keep.invalid/")
            );

            // A hook registered on another thread must NOT unlock the current thread.
            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let cur_tid = GetCurrentThreadId();
            let other_tid = if cur_tid == u32::MAX { 1 } else { cur_tid + 1 };
            let foreign_hhk =
                ui::SetWindowsHookExW(ui::WH_CALLWNDPROC, hook_proc, null_mut(), other_tid);
            assert_ne!(foreign_hhk, 0);
            let _foreign_guard = HookGuard(foreign_hhk);
            changed = 99;
            set_last_error(0);
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION));
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            assert_eq!(changed, FALSE);

            // Owner generation check rejects distinct window identity.
            let owner2 = OwnerWindow::create("Reset450GenOwner2");
            let ref1 = validate_owner(owner.hwnd).expect("owner1").expect("some");
            assert!(revalidate_owner(owner.hwnd, Some(&ref1)).is_ok());
            assert!(revalidate_owner(owner2.hwnd, Some(&ref1)).is_err());

            remove_guest_iereset_inf();
        }
    }

    #[test]
    fn interactive_success_checkbox_decline_missing_inf_and_no_fake_confirm() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\inf");
        unsafe {
            let _sb = RegistrySandbox::new("reset_modal");
            let owner = OwnerWindow::create("Reset450ModalOwner");
            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            // 1. Missing iereset.inf -> Dialog 1 (IDYES) + Dialog 2 error box -> E_FAIL.
            remove_guest_iereset_inf();
            let seen_dlg2_err = Rc::new(Cell::new(false));
            let s2 = Rc::clone(&seen_dlg2_err);
            HOOK_STEPS.with(|q| {
                let mut list = q.borrow_mut();
                list.push(Box::new(|hdlg| {
                    assert_eq!(dialog::IsDlgButtonChecked(hdlg, IDC_RESET_HOME_PAGE), BST_CHECKED);
                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes, wm::BM_CLICK, 0, 0);
                }));
                list.push(Box::new(move |hdlg| {
                    s2.set(true);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    assert!(!ok.is_null());
                    message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                }));
            });
            let mut changed: BOOL = TRUE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, E_FAIL);
            assert_eq!(changed, FALSE);
            assert!(seen_dlg2_err.get());

            // 2. Decline (IDNO) with valid INF -> S_FALSE, no Dialog 2, no registry mutation.
            write_guest_iereset_inf(SAMPLE_VALID_INF);
            set_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page", "http://dirty.invalid/");
            set_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Start Page", "http://dirty-home.invalid/");
            let dlg_count = Rc::new(Cell::new(0u32));
            let dc = Rc::clone(&dlg_count);
            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    dc.set(dc.get() + 1);
                    let no = dialog::GetDlgItem(hdlg, IDNO);
                    message::PostMessageW(no, wm::BM_CLICK, 0, 0);
                }));
            });
            changed = TRUE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, S_FALSE);
            assert_eq!(changed, FALSE);
            assert_eq!(dlg_count.get(), 1);
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://dirty.invalid/")
            );

            // 3. Success with checkbox 0x6006 UNCHECKED -> browser settings reset, home page kept, *changed == FALSE.
            set_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Reset450Hijack", "bad");
            set_reg_sz(HKEY_CURRENT_USER, IE_SEARCHURL_CHILD, "Provider", "hijack");
            let confirm_seen = Rc::new(Cell::new(false));
            let cs = Rc::clone(&confirm_seen);
            HOOK_STEPS.with(|q| {
                let mut list = q.borrow_mut();
                list.push(Box::new(|hdlg| {
                    assert_eq!(dialog::IsDlgButtonChecked(hdlg, IDC_RESET_HOME_PAGE), BST_CHECKED);
                    dialog::CheckDlgButton(hdlg, IDC_RESET_HOME_PAGE, 0);
                    assert_eq!(dialog::IsDlgButtonChecked(hdlg, IDC_RESET_HOME_PAGE), 0);
                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes, wm::BM_CLICK, 0, 0);
                }));
                list.push(Box::new(move |hdlg| {
                    cs.set(true);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                }));
            });
            changed = TRUE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, S_OK);
            assert_eq!(changed, FALSE);
            assert!(confirm_seen.get());
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://search.reset450.invalid/")
            );
            assert_eq!(
                get_reg_sz(HKEY_LOCAL_MACHINE, IE_SEARCH_KEY, "SearchAssistant").as_deref(),
                Some("http://assistant.reset450.invalid/")
            );
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Start Page").as_deref(),
                Some("http://dirty-home.invalid/")
            );
            assert!(get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Reset450Hijack").is_none());

            // 4. Success with checkbox 0x6006 CHECKED (default) -> both reset, *changed == TRUE.
            set_reg_dw(HKEY_CURRENT_USER, IE_MAIN_KEY, "Use Custom Search URL", 1);
            let confirm_seen2 = Rc::new(Cell::new(false));
            let cs2 = Rc::clone(&confirm_seen2);
            HOOK_STEPS.with(|q| {
                let mut list = q.borrow_mut();
                list.push(Box::new(|hdlg| {
                    assert_eq!(dialog::IsDlgButtonChecked(hdlg, IDC_RESET_HOME_PAGE), BST_CHECKED);
                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes, wm::BM_CLICK, 0, 0);
                }));
                list.push(Box::new(move |hdlg| {
                    cs2.set(true);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                }));
            });
            changed = FALSE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, S_OK);
            assert_eq!(changed, TRUE);
            assert!(confirm_seen2.get());
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Start Page").as_deref(),
                Some("http://home.reset450.invalid/")
            );
            assert_eq!(
                get_reg_sz(HKEY_LOCAL_MACHINE, IE_MAIN_KEY, "Default_Page_URL").as_deref(),
                Some("http://home.reset450.invalid/")
            );

            // 5. Owner destroyed during Dialog 1 teardown (after IDYES, before Dialog 2)
            //    must NOT present Dialog 2 on stale owner.
            let doomed = OwnerWindow::create("Reset450DoomedOwner");
            let doomed_hwnd = doomed.hwnd as usize;
            let unexpected_dlg2 = Rc::new(Cell::new(false));
            let ud2 = Rc::clone(&unexpected_dlg2);
            HOOK_STEPS.with(|q| {
                let mut list = q.borrow_mut();
                list.push(Box::new(move |hdlg| {
                    DESTROY_ON_DLG1_DESTROY.with(|c| c.set(doomed_hwnd));
                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes, wm::BM_CLICK, 0, 0);
                }));
                list.push(Box::new(move |hdlg| {
                    ud2.set(true);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    if !ok.is_null() {
                        message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                    }
                }));
            });
            changed = FALSE;
            let hr = reset_web_settings(doomed.hwnd, &mut changed);
            assert_eq!(hr, hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE));
            assert!(!unexpected_dlg2.get());

            // 6. No fake dismissal of confirmation: unhooking after Dialog 1 causes
            //    Dialog 2 to fail with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459).
            HOOK_STEPS.with(|q| {
                q.borrow_mut().clear();
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    message::PostMessageW(yes, wm::BM_CLICK, 0, 0);
                    ui::UnhookWindowsHookEx(hhk);
                }));
            });
            changed = FALSE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION));
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            remove_guest_iereset_inf();
        }
    }

    #[test]
    fn rejects_direct_enddialog_forged_command_and_same_thread_reentry() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\inf");
        unsafe {
            let _sb = RegistrySandbox::new("reset_hardening");
            write_guest_iereset_inf(SAMPLE_VALID_INF);
            set_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page", "http://dirty.invalid/");
            set_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Start Page", "http://dirty-home.invalid/");

            let owner = OwnerWindow::create("Reset450HardeningOwner");
            let hook_proc = test_driver_hook as *const () as usize;
            crate::register_native_va(hook_proc as u64, hook_proc);
            let hhk = ui::SetWindowsHookExW(
                ui::WH_CALLWNDPROC,
                hook_proc,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);
            let _hook_guard = HookGuard(hhk);

            // 1. Direct EndDialog(hdlg, 2) bypass must fail without mutating registry or showing Dialog 2.
            let unexpected_dlg2 = Rc::new(Cell::new(false));
            let ud2 = Rc::clone(&unexpected_dlg2);
            HOOK_STEPS.with(|q| {
                let mut list = q.borrow_mut();
                list.push(Box::new(|hdlg| {
                    dialog::EndDialog(hdlg, 2);
                }));
                list.push(Box::new(move |hdlg| {
                    ud2.set(true);
                    let ok = dialog::GetDlgItem(hdlg, IDOK);
                    if !ok.is_null() {
                        message::PostMessageW(ok, wm::BM_CLICK, 0, 0);
                    }
                }));
            });
            let mut changed: BOOL = TRUE;
            set_last_error(0);
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(hr, hresult_from_win32(err::ERROR_INVALID_DATA));
            assert_eq!(last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(changed, FALSE);
            assert!(!unexpected_dlg2.get());
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://dirty.invalid/")
            );

            // 2. Reentry inside modal hook returns ERROR_BUSY, and forged WM_COMMANDs
            //    (null lParam, wrong control HWND, non-zero notify, disabled IDYES, non-zero IDCANCEL lParam)
            //    are ignored without mutating state.
            HOOK_STEPS.with(|q| q.borrow_mut().clear());
            let owner_h = owner.hwnd;
            let re_hr = Rc::new(Cell::new(0i32));
            let re_c = Rc::clone(&re_hr);
            HOOK_STEPS.with(|q| {
                q.borrow_mut().push(Box::new(move |hdlg| {
                    let mut nested_changed: BOOL = TRUE;
                    re_c.set(reset_web_settings(owner_h, &mut nested_changed));
                    assert_eq!(nested_changed, TRUE);

                    let yes = dialog::GetDlgItem(hdlg, IDYES);
                    let no = dialog::GetDlgItem(hdlg, IDNO);
                    assert!(!yes.is_null() && !no.is_null());

                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, 0);
                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, no as LPARAM);
                    message::PostMessageW(
                        hdlg,
                        wm::COMMAND,
                        ((1usize << 16) | (IDYES as usize)) as WPARAM,
                        yes as LPARAM,
                    );
                    message::PostMessageW(hdlg, wm::COMMAND, IDCANCEL as WPARAM, no as LPARAM);
                    window::EnableWindow(yes, FALSE);
                    message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, yes as LPARAM);
                    // Legitimate IDNO click closes cleanly as declined.
                    message::PostMessageW(no, wm::BM_CLICK, 0, 0);
                }));
            });
            changed = TRUE;
            let hr = reset_web_settings(owner.hwnd, &mut changed);
            assert_eq!(re_hr.get(), hresult_from_win32(ERROR_BUSY));
            assert_eq!(hr, S_FALSE);
            assert_eq!(changed, FALSE);
            assert_eq!(
                get_reg_sz(HKEY_CURRENT_USER, IE_MAIN_KEY, "Search Page").as_deref(),
                Some("http://dirty.invalid/")
            );

            remove_guest_iereset_inf();
        }
    }
}
