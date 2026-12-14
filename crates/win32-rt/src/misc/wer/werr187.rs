//! Guest-local `wer.dll` AppCompat matching-file XML attachment API
//! (`WerpAddAppCompatData`).
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and exact RSDS-matched `Wer.pdb`
//! files:
//!
//! 1. **Windows 10 (`10.0.10240.18519`) x64 `wer.dll`** (MSDL key
//!    `5E5F690Ca0000`, SHA-256
//!    `120cd337dd3a3a80a486758cc1bbc2ffd3ef7afa63a06dfcb879430438d36af6`;
//!    RSDS `Wer.pdb` `B8489DB7F9B646C894B809DC3161F32B1`):
//!    - `WerpAddAppCompatData` (ord `#5`, RVA `0x8df0`,
//!      `?WerpAddAppCompatData@@YAJPEAXPEBG1@Z`): validates non-NULL
//!      `hReportHandle` and `pwzAppPath` (`E_INVALIDARG`), allocates a guest
//!      temp file with suffix `.appcompat.txt` (`UtilGetTempFile`, `0x48a2c`),
//!      computes the application collection filter via `GetAppCompatFlag`
//!      (`0x200e0`), runs up to three `CollectMatchingInfoByHandle` (`0x45330`)
//!      passes (application path, optional `pwzModPath` with
//!      `CMI_FILTER_THISFILEONLY`, and `<SystemDirectory>\kernel32.dll` when
//!      `app_flag != CMI_FILTER_SYSTEM`), and attaches the XML file via
//!      `WerpAddFile(hReport, tempPath, 5, 0x01000003, L"AppCompat.txt", NULL)`.
//!    - `_CmiCollectMatchingInfoDir` (`0x44824`) & `_CmiSanitizeXML`
//!      (`0x446ac`): writes UTF-16LE BOM (`0xFEFF`), XML header
//!      `<?xml version="1.0" encoding="UTF-16"?>\r\n<DATABASE>\r\n`,
//!      `<EXE NAME="..." FILTER="CMI_FILTER_...">`, per-file
//!      `<MATCHING_FILE>` / `<SYS>` elements populated via `apphelp.dll`
//!      `SdbGetFileAttributes` / `SdbFormatAttribute` / `SdbFreeFileAttributes`
//!      (rewriting leading `16BIT` attribute names to `BIT16`, capping
//!      recursion at depth 3, non-primary files at 10 per directory, and
//!      total files at 100 when bit 30 `0x40000000` is set), and closing
//!      `</EXE>` / `</DATABASE>` tags.
//!
//! 2. **Windows 10/11 reference x64 `wer.dll`** (SHA-256
//!    `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`;
//!    RSDS `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!    - Confirms identical ABI and semantics for `WerpAddAppCompatData`
//!      (ord `#35`, RVA `0x51160`), `GetAppCompatFlag` (`0x6a174`),
//!      `CollectMatchingInfoByHandle` (`0x49c8`), `_CmiCollectMatchingInfoDir`
//!      (`0x4d1c`), and `_CmiSanitizeXML` (`0x590c`).
//!
//! # Withheld export
//! - `WerpRestartApplication` (Win10 `10.0.10240.18519` ord `#67`, RVA
//!   `0x92b0`, `?WerpRestartApplication@@YAJPEAXPEBG1PEAH2@Z`; Win10/11 ord
//!   `#113`, RVA `0x557a0`): terminates the target process via
//!   `TerminateProcess(hProcess, 0xFF)` and launches an external process via
//!   `CreateProcessAsUserW` (and `WerpLaunchPackagedCWA` on Win10/11).
//!   Withheld because positive execution requires process termination and
//!   external process launch.
//!
//! # Scope and limits
//! - Strictly guest-local: operates only on live guest `HREPORT` handles,
//!   guest `%TEMP%`, guest `%SystemRoot%\System32`, guest virtual filesystem
//!   paths, and guest `apphelp` file attributes (`SdbGetFileAttributes`).
//! - Never reads host files, skips reparse points/symlinks, skips Windows
//!   `Amcache.hve` (`AeWERQueryFileInfo`), and enforces strict memory, depth,
//!   and file-count budgets.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::kernel32::file::{
    CreateFileW, DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, GetCurrentDirectoryW,
    GetDriveTypeW, GetFileAttributesW, GetLongPathNameW, GetTempPathW, WriteFile,
    INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::process::{ExpandEnvironmentStringsW, GetCurrentProcessId};
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threads::CloseHandle;
use crate::kernel32::time::civil_from_days;
use crate::misc::apphelp::{
    SdbFreeFileAttributes, SdbGetFileAttributes, SdbTagToString, TAG_BIN_FILE_VERSION,
    TAG_BIN_PRODUCT_VERSION, TAG_LINK_DATE, TAG_TYPE_DWORD, TAG_TYPE_MASK, TAG_TYPE_QWORD,
    TAG_TYPE_STRING, TAG_TYPE_STRINGREF, TAG_UPTO_BIN_FILE_VERSION, TAG_UPTO_BIN_PRODUCT_VERSION,
    TAG_UPTO_LINK_DATE,
};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
use crate::types::{
    E_FAIL, E_INVALIDARG, FALSE, HANDLE, HRESULT, INVALID_HANDLE_VALUE, LPCWSTR, S_OK,
};

use super::{hresult_from_win32, wer_state, WerpAddFile, WER_FILE_TYPE_OTHER};

const CMI_FILTER_NORMAL: u32 = 0;
const CMI_FILTER_PRIVACY: u32 = 1;
const CMI_FILTER_DRIVERS: u32 = 2;
const CMI_FILTER_VERBOSE: u32 = 3;
const CMI_FILTER_SYSTEM: u32 = 4;
const CMI_FILTER_THISFILEONLY: u32 = 5;

const CMI_FLAG_LIMIT_100: u32 = 0x4000_0000;
const CMI_FLAG_NO_SUBDIRS: u32 = 0x8000_0000;

// Retail WerpAddFile flags at wer.dll 0x908a / 0x513f0:
// WER_FILE_DELETE_WHEN_DONE (1) | WER_FILE_ANONYMOUS_DATA (2) | 0x01000000.
const WER_APPCOMPAT_FILE_FLAGS: u32 = 0x0100_0003;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_READ_DATA: u32 = 0x0000_0001;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOTE: u32 = 4;

const MAX_WIDE_SCAN: usize = 32768;
const MAX_ATTR_TEXT_SCAN: usize = 4096;
const MAX_RECURSION_DEPTH: usize = 3;
const MAX_OTHER_FILES_PER_DIR: usize = 10;
const CMI_LIMIT_FILES: usize = 0x64; // 100 (wer.dll 0x4542e)
const MAX_HARD_FILES: usize = 1024;
const MAX_DIRS_VISITED: usize = 128;
const MAX_DIR_ENTRIES: usize = 2048;
const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
const MAX_TEMP_ATTEMPTS: u32 = 64;
const WIN32_FIND_DATAW_SIZE: usize = 592;

// Retail g_szGrabmiFilterSystem (wer.dll 0x7f1c0 / 0xb34d0).
const CMI_SYSTEM_FILES: &[&str] = &["ntdll.dll", "kernel32.dll"];

// Retail g_szGrabmiFilterNormal (wer.dll 0x7f1d8 / 0xb34e8).
const CMI_PRIMARY_EXTS: &[&str] = &[".exe", ".icd", "._mp", ".msi", ".dll"];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

// Win64 ATTRINFO layout matching apphelp/file.rs.
#[repr(C)]
#[derive(Clone, Copy)]
struct AttrInfo {
    id: u16,
    _reserved: u16,
    flags: u32,
    value: u64,
}
const _: () = assert!(std::mem::size_of::<AttrInfo>() == 16);

struct FileHandleGuard(HANDLE);

impl Drop for FileHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct FindHandleGuard(HANDLE);

impl Drop for FindHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }
}

struct SdbAttrsGuard(*mut u8);

impl Drop for SdbAttrsGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = SdbFreeFileAttributes(self.0);
        }
    }
}

struct TempFileGuard {
    path_z: Vec<u16>,
    armed: bool,
}

impl TempFileGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed && self.path_z.len() > 1 {
            unsafe {
                let _ = DeleteFileW(self.path_z.as_ptr());
            }
        }
    }
}

fn wide_units_bounded(p: LPCWSTR, max_chars: usize) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(p as usize, max_chars.saturating_add(1)).ok()?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if units.len() > max_chars {
        return None;
    }
    Some(units)
}

fn units_to_vec_z(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len() + 1);
    out.extend_from_slice(units);
    out.push(0);
    out
}

fn ensure_trailing_backslash(units: &mut Vec<u16>) {
    if units.last().copied() != Some(b'\\' as u16) {
        units.push(b'\\' as u16);
    }
}

fn ascii_lower_u16(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 32
    } else {
        c
    }
}

fn eq_ascii_icase_u16(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(&x, &y)| ascii_lower_u16(x) == ascii_lower_u16(y))
}

/// Retail `UtilPathTail` (`wer.dll` 0x49040): returns index immediately after
/// the last `'/'`, `':'`, or `'\\'`, or `0` if none is present.
fn util_path_tail_index(units: &[u16]) -> usize {
    for (idx, &ch) in units.iter().enumerate().rev() {
        if ch == b'\\' as u16 || ch == b'/' as u16 || ch == b':' as u16 {
            return idx + 1;
        }
    }
    0
}

unsafe fn expand_env_wide(units: &[u16]) -> Option<Vec<u16>> {
    let src_z = units_to_vec_z(units);
    let mut buf = vec![0u16; 512];
    let mut n = ExpandEnvironmentStringsW(src_z.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
    if n == 0 {
        return None;
    }
    if n as usize > buf.len() {
        let cap = (n as usize).min(MAX_WIDE_SCAN + 1);
        buf.resize(cap, 0);
        n = ExpandEnvironmentStringsW(src_z.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
        if n == 0 || n as usize > buf.len() {
            return None;
        }
    }
    let len = (n as usize).saturating_sub(1);
    buf.truncate(len);
    Some(buf)
}

unsafe fn get_system_dir_with_slash() -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 260];
    let mut n = GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32);
    if n == 0 {
        return None;
    }
    if n as usize >= buf.len() {
        let cap = (n as usize + 1).min(MAX_WIDE_SCAN + 1);
        buf.resize(cap, 0);
        n = GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32);
        if n == 0 || n as usize >= buf.len() {
            return None;
        }
    }
    buf.truncate(n as usize);
    ensure_trailing_backslash(&mut buf);
    Some(buf)
}

unsafe fn get_current_dir_with_slash() -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 260];
    let mut n = GetCurrentDirectoryW(buf.len() as u32, buf.as_mut_ptr());
    if n == 0 {
        return None;
    }
    if n as usize >= buf.len() {
        let cap = (n as usize + 1).min(MAX_WIDE_SCAN + 1);
        buf.resize(cap, 0);
        n = GetCurrentDirectoryW(buf.len() as u32, buf.as_mut_ptr());
        if n == 0 || n as usize >= buf.len() {
            return None;
        }
    }
    buf.truncate(n as usize);
    ensure_trailing_backslash(&mut buf);
    Some(buf)
}

/// Retail `UtilFileExists` (`wer.dll` 0x4f458): expands guest environment
/// variables, rejects missing files, directories, and reparse points, and
/// confirms the file is readable via `CreateFileW`.
unsafe fn util_file_exists(units: &[u16]) -> bool {
    let Some(expanded) = expand_env_wide(units) else {
        return false;
    };
    if expanded.is_empty() {
        return false;
    }
    let exp_z = units_to_vec_z(&expanded);
    let attrs = GetFileAttributesW(exp_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES
        || (attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0
    {
        return false;
    }
    let h = CreateFileW(
        exp_z.as_ptr(),
        FILE_READ_DATA,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        ptr::null_mut(),
        OPEN_EXISTING,
        0,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return false;
    }
    let _ = CloseHandle(h);
    true
}

/// Retail `GetAppCompatFlag` (`wer.dll` 0x200e0 / 0x6a174).
unsafe fn get_app_compat_flag(app_units: &[u16]) -> Option<u32> {
    if app_units.is_empty() || !util_file_exists(app_units) {
        return None;
    }
    if app_units.len() < 3 {
        return None;
    }
    if app_units[0] == b'\\' as u16 && app_units[1] == b'\\' as u16 {
        return Some(CMI_FILTER_THISFILEONLY);
    }
    let prefix_len = util_path_tail_index(app_units);
    if prefix_len <= 3 {
        return Some(CMI_FILTER_THISFILEONLY);
    }
    if let Some(sys_dir) = get_system_dir_with_slash() {
        if prefix_len <= sys_dir.len()
            && eq_ascii_icase_u16(&sys_dir[..prefix_len], &app_units[..prefix_len])
        {
            return Some(CMI_FILTER_SYSTEM);
        }
    }
    let drive_root = [app_units[0], app_units[1], b'\\' as u16, 0];
    let drive_type = GetDriveTypeW(drive_root.as_ptr());
    if drive_type <= DRIVE_NO_ROOT_DIR {
        return None;
    }
    if drive_type == DRIVE_REMOTE {
        Some(CMI_FILTER_THISFILEONLY)
    } else {
        Some(CMI_FILTER_PRIVACY)
    }
}

/// Retail `_CmiSanitizeXML` (`wer.dll` 0x446ac / 0x590c): escapes `&`, `"`,
/// `<`, and `>` while preserving already-escaped `&amp;`, `&quot;`, `&lt;`,
/// and `&gt;` entities (case-insensitive) without double-escaping.
fn sanitize_xml_cmi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        match ch {
            '&' => {
                let mut preserved = None;
                for ent in ["&amp;", "&quot;", "&lt;", "&gt;"] {
                    if rest
                        .get(..ent.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ent))
                    {
                        preserved = Some(ent.len());
                        break;
                    }
                }
                if let Some(len) = preserved {
                    out.push_str(&rest[..len]);
                    i += len;
                } else {
                    out.push_str("&amp;");
                    i += 1;
                }
            }
            '"' => {
                out.push_str("&quot;");
                i += 1;
            }
            '<' => {
                out.push_str("&lt;");
                i += 1;
            }
            '>' => {
                out.push_str("&gt;");
                i += 1;
            }
            _ => {
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

fn cmi_filter_name(filter_type: u32) -> Option<&'static str> {
    match filter_type {
        CMI_FILTER_NORMAL => Some("CMI_FILTER_NORMAL"),
        CMI_FILTER_PRIVACY => Some("CMI_FILTER_PRIVACY"),
        CMI_FILTER_DRIVERS => Some("CMI_FILTER_DRIVERS"),
        CMI_FILTER_VERBOSE => Some("CMI_FILTER_VERBOSE"),
        CMI_FILTER_SYSTEM => Some("CMI_FILTER_SYSTEM"),
        CMI_FILTER_THISFILEONLY => Some("CMI_FILTER_THISFILEONLY"),
        _ => None,
    }
}

fn format_version_qword(v: u64) -> String {
    format!(
        "{}.{}.{}.{}",
        (v >> 48) as u16,
        (v >> 32) as u16,
        (v >> 16) as u16,
        v as u16
    )
}

fn format_unix_timestamp_utc(ts: u32) -> String {
    let days = (ts as i64) / 86_400;
    let rem = ts % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{month:02}/{day:02}/{year:04} {hour:02}:{min:02}:{sec:02}")
}

/// Formats one `ATTRINFO` entry matching `SdbFormatAttribute` + `wer.dll`
/// `_CmiCollectMatchingInfoDir` (`0x44e87..0x44f03`), including the leading
/// `"16BIT"` -> `"BIT16"` XML attribute name rewrite.
unsafe fn format_cmi_attribute(filter_type: u32, attr: &AttrInfo) -> Option<String> {
    if attr.flags != 1 {
        return None;
    }
    if filter_type == CMI_FILTER_DRIVERS
        && !matches!(
            attr.id,
            TAG_BIN_PRODUCT_VERSION
                | TAG_UPTO_BIN_PRODUCT_VERSION
                | TAG_LINK_DATE
                | TAG_UPTO_LINK_DATE
        )
    {
        return None;
    }
    let name_ptr = SdbTagToString(attr.id);
    let name_units = wide_units_bounded(name_ptr, 128)?;
    let mut name = String::from_utf16_lossy(&name_units);
    if name.is_empty() || name == "InvalidTag" {
        return None;
    }
    if name.starts_with("16BIT") {
        name.replace_range(..5, "BIT16");
    }
    let value = match attr.id {
        TAG_BIN_FILE_VERSION
        | TAG_BIN_PRODUCT_VERSION
        | TAG_UPTO_BIN_FILE_VERSION
        | TAG_UPTO_BIN_PRODUCT_VERSION => format_version_qword(attr.value),
        TAG_LINK_DATE | TAG_UPTO_LINK_DATE => format_unix_timestamp_utc(attr.value as u32),
        tag if (tag & TAG_TYPE_MASK) == TAG_TYPE_DWORD => format!("0x{:X}", attr.value as u32),
        tag if (tag & TAG_TYPE_MASK) == TAG_TYPE_QWORD => format!("0x{:X}", attr.value),
        tag if matches!(tag & TAG_TYPE_MASK, TAG_TYPE_STRINGREF | TAG_TYPE_STRING) => {
            if attr.value == 0 {
                return None;
            }
            let units = wide_units_bounded(attr.value as LPCWSTR, MAX_ATTR_TEXT_SCAN)?;
            sanitize_xml_cmi(&String::from_utf16_lossy(&units))
        }
        _ => return None,
    };
    Some(format!("{name}=\"{value}\""))
}

fn append_utf16le_checked(out: &mut Vec<u8>, text: &str, budget_remaining: usize) -> bool {
    let needed = text.encode_utf16().count().saturating_mul(2);
    if needed > budget_remaining.saturating_sub(out.len()) {
        return false;
    }
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    true
}

unsafe fn write_all_handle(handle: HANDLE, bytes: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let chunk = (bytes.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        let ok = WriteFile(
            handle,
            bytes.as_ptr().add(offset).cast::<c_void>(),
            chunk,
            &mut written,
            ptr::null_mut(),
        );
        if ok == FALSE || written == 0 {
            return false;
        }
        offset += written as usize;
    }
    true
}

fn find_data_attrs(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> u32 {
    u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])
}

fn find_data_name_units(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> Vec<u16> {
    let mut out = Vec::new();
    for i in 0..260 {
        let off = 44 + i * 2;
        let ch = u16::from_le_bytes([buf[off], buf[off + 1]]);
        if ch == 0 {
            break;
        }
        out.push(ch);
    }
    out
}

fn is_dot_or_dotdot(units: &[u16]) -> bool {
    units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16]
}

fn file_extension_lower(name: &str) -> Option<String> {
    let mut dot_pos = None;
    for (idx, ch) in name.char_indices() {
        match ch {
            '.' => dot_pos = Some(idx),
            ' ' | '\\' => dot_pos = None,
            _ => {}
        }
    }
    dot_pos.map(|idx| name[idx..].to_ascii_lowercase())
}

fn is_primary_normal_ext(ext: Option<&str>) -> bool {
    ext.is_some_and(|e| CMI_PRIMARY_EXTS.contains(&e))
}

struct CmiScan {
    filter_type: u32,
    no_subdirs: bool,
    max_files: usize,
    emitted_files: usize,
    dirs_visited: usize,
    budget_remaining: usize,
    xml_bytes: Vec<u8>,
}

impl CmiScan {
    fn hit_file_limit(&self) -> bool {
        self.emitted_files >= self.max_files
    }

    unsafe fn emit_file_element(&mut self, full_units: &[u16], rel_name: &str) -> bool {
        let mut line = String::with_capacity(256);
        if self.filter_type == CMI_FILTER_DRIVERS {
            line.push_str("    <SYS NAME=\"");
        } else {
            line.push_str("    <MATCHING_FILE NAME=\"");
        }
        line.push_str(&sanitize_xml_cmi(rel_name));
        line.push_str("\" ");

        let full_z = units_to_vec_z(full_units);
        let mut attr_ptr: *mut u8 = ptr::null_mut();
        let mut attr_count: u32 = 0;
        if SdbGetFileAttributes(full_z.as_ptr(), &mut attr_ptr, &mut attr_count) != FALSE
            && !attr_ptr.is_null()
        {
            let _guard = SdbAttrsGuard(attr_ptr);
            let n = (attr_count as usize).min(256);
            for i in 0..n {
                let info = ptr::read_unaligned((attr_ptr as *const AttrInfo).add(i));
                if let Some(formatted) = format_cmi_attribute(self.filter_type, &info) {
                    line.push_str(&formatted);
                    line.push(' ');
                }
            }
        }
        line.push_str("/>\r\n");

        if !append_utf16le_checked(&mut self.xml_bytes, &line, self.budget_remaining) {
            return false;
        }
        self.emitted_files += 1;
        true
    }

    unsafe fn scan_dir(
        &mut self,
        dir_units: &[u16],
        exe_name: &str,
        rel_prefix: &str,
        depth: usize,
        write_header: bool,
    ) -> bool {
        if self.dirs_visited >= MAX_DIRS_VISITED {
            return true;
        }
        self.dirs_visited += 1;

        let mut search = dir_units.to_vec();
        ensure_trailing_backslash(&mut search);
        let dir_base_len = search.len();
        if self.filter_type == CMI_FILTER_THISFILEONLY {
            search.extend(exe_name.encode_utf16());
        } else {
            search.push(b'*' as u16);
        }
        let search_z = units_to_vec_z(&search);

        let mut find_buf = [0u8; WIN32_FIND_DATAW_SIZE];
        let hfind = FindFirstFileW(search_z.as_ptr(), find_buf.as_mut_ptr());
        if hfind == INVALID_HANDLE_VALUE {
            return false;
        }
        let _find_guard = FindHandleGuard(hfind);

        if depth == 0 {
            if write_header {
                if self.xml_bytes.len() + 2 > self.budget_remaining {
                    return false;
                }
                self.xml_bytes.extend_from_slice(&[0xFF, 0xFE]);
                if !append_utf16le_checked(
                    &mut self.xml_bytes,
                    "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n",
                    self.budget_remaining,
                ) {
                    return false;
                }
            }
            let Some(filter_label) = cmi_filter_name(self.filter_type) else {
                return false;
            };
            let exe_hdr = format!(
                "<EXE NAME=\"{}\" FILTER=\"{}\">\r\n",
                sanitize_xml_cmi(exe_name),
                filter_label
            );
            if !append_utf16le_checked(&mut self.xml_bytes, &exe_hdr, self.budget_remaining) {
                return false;
            }
        }

        let mut files: Vec<Vec<u16>> = Vec::new();
        let mut subdirs: Vec<Vec<u16>> = Vec::new();
        let mut seen = 0usize;
        loop {
            let attrs = find_data_attrs(&find_buf);
            let name_u = find_data_name_units(&find_buf);
            if !name_u.is_empty() && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
                if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                    if !is_dot_or_dotdot(&name_u) {
                        subdirs.push(name_u);
                    }
                } else {
                    files.push(name_u);
                }
            }
            seen += 1;
            if seen >= MAX_DIR_ENTRIES
                || FindNextFileW(hfind, find_buf.as_mut_ptr()) == FALSE
            {
                break;
            }
        }
        drop(_find_guard);

        // Sort entries case-insensitively for deterministic guest output.
        files.sort_by(|a, b| {
            a.iter()
                .map(|&c| ascii_lower_u16(c))
                .cmp(b.iter().map(|&c| ascii_lower_u16(c)))
        });
        subdirs.sort_by(|a, b| {
            a.iter()
                .map(|&c| ascii_lower_u16(c))
                .cmp(b.iter().map(|&c| ascii_lower_u16(c)))
        });

        let mut other_count = if matches!(
            self.filter_type,
            CMI_FILTER_PRIVACY | CMI_FILTER_SYSTEM | CMI_FILTER_THISFILEONLY
        ) {
            MAX_OTHER_FILES_PER_DIR
        } else {
            0
        };

        for name_u in files {
            if self.hit_file_limit() {
                break;
            }
            let name_str = String::from_utf16_lossy(&name_u);
            let ext = file_extension_lower(&name_str);
            let is_non_primary = match self.filter_type {
                CMI_FILTER_NORMAL | CMI_FILTER_PRIVACY => !is_primary_normal_ext(ext.as_deref()),
                CMI_FILTER_DRIVERS => ext.as_deref() != Some(".sys"),
                CMI_FILTER_VERBOSE => false,
                CMI_FILTER_SYSTEM => !CMI_SYSTEM_FILES
                    .iter()
                    .any(|f| name_str.eq_ignore_ascii_case(f)),
                CMI_FILTER_THISFILEONLY => !name_str.eq_ignore_ascii_case(exe_name),
                _ => true,
            };
            if is_non_primary {
                if other_count >= MAX_OTHER_FILES_PER_DIR {
                    continue;
                }
                other_count += 1;
            }

            let mut full = Vec::with_capacity(dir_base_len + name_u.len());
            full.extend_from_slice(&search[..dir_base_len]);
            full.extend_from_slice(&name_u);

            let rel = if rel_prefix.is_empty() {
                name_str
            } else {
                format!("{rel_prefix}\\{name_str}")
            };
            if !self.emit_file_element(&full, &rel) {
                return false;
            }
        }

        if !self.hit_file_limit()
            && !self.no_subdirs
            && depth < MAX_RECURSION_DEPTH
            && !matches!(
                self.filter_type,
                CMI_FILTER_SYSTEM | CMI_FILTER_THISFILEONLY
            )
        {
            for sub_u in subdirs {
                if self.hit_file_limit() || self.dirs_visited >= MAX_DIRS_VISITED {
                    break;
                }
                let mut child_dir = Vec::with_capacity(dir_base_len + sub_u.len() + 1);
                child_dir.extend_from_slice(&search[..dir_base_len]);
                child_dir.extend_from_slice(&sub_u);
                child_dir.push(b'\\' as u16);

                let sub_str = String::from_utf16_lossy(&sub_u);
                let child_rel = if rel_prefix.is_empty() {
                    sub_str
                } else {
                    format!("{rel_prefix}\\{sub_str}")
                };
                let checkpoint = (self.xml_bytes.len(), self.emitted_files);
                if !self.scan_dir(&child_dir, exe_name, &child_rel, depth + 1, false) {
                    self.xml_bytes.truncate(checkpoint.0);
                    self.emitted_files = checkpoint.1;
                }
            }
        }

        if depth == 0 {
            if !append_utf16le_checked(&mut self.xml_bytes, "</EXE>\r\n", self.budget_remaining) {
                return false;
            }
        }
        true
    }
}

/// Retail `CollectMatchingInfoByHandle` (`wer.dll` 0x45330 / 0x49c8).
unsafe fn collect_matching_info(
    path_units: &[u16],
    flags: u32,
    xml: &mut Vec<u8>,
) -> bool {
    let filter_type = flags & 0xFFFF;
    if filter_type > CMI_FILTER_THISFILEONLY {
        return false;
    }
    let limit_100 = (flags & CMI_FLAG_LIMIT_100) != 0;
    let no_subdirs = (flags & CMI_FLAG_NO_SUBDIRS) != 0;

    let (search_dir, exe_name) = if filter_type == CMI_FILTER_SYSTEM {
        let Some(sys_dir) = get_system_dir_with_slash() else {
            return false;
        };
        (sys_dir, String::from("SYSTEM INFO"))
    } else {
        if path_units.is_empty() {
            return false;
        }
        let path_z = units_to_vec_z(path_units);
        let attrs = GetFileAttributesW(path_z.as_ptr());
        if attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
        if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            if filter_type == CMI_FILTER_THISFILEONLY {
                return false;
            }
            let mut dir = path_units.to_vec();
            ensure_trailing_backslash(&mut dir);
            (dir, String::from("Exe Not Specified"))
        } else {
            let sep_pos = path_units
                .iter()
                .rposition(|&c| c == b'\\' as u16)
                .or_else(|| path_units.iter().rposition(|&c| c == b'/' as u16));
            match sep_pos {
                Some(idx) => {
                    let dir = path_units[..=idx].to_vec();
                    let leaf = String::from_utf16_lossy(&path_units[idx + 1..]);
                    if leaf.is_empty() {
                        return false;
                    }
                    (dir, leaf)
                }
                None => {
                    let Some(cwd) = get_current_dir_with_slash() else {
                        return false;
                    };
                    (cwd, String::from_utf16_lossy(path_units))
                }
            }
        }
    };

    let budget_remaining = MAX_XML_BYTES.saturating_sub(xml.len());
    if budget_remaining == 0 {
        return false;
    }

    let mut scan = CmiScan {
        filter_type,
        no_subdirs,
        max_files: if limit_100 {
            CMI_LIMIT_FILES
        } else {
            MAX_HARD_FILES
        },
        emitted_files: 0,
        dirs_visited: 0,
        budget_remaining,
        xml_bytes: Vec::with_capacity(4096),
    };

    if !scan.scan_dir(&search_dir, &exe_name, "", 0, xml.is_empty()) || scan.emitted_files == 0 {
        return false;
    }
    xml.extend_from_slice(&scan.xml_bytes);
    true
}

/// Guest-local equivalent of `UtilGetTempFile(..., L".appcompat.txt", ...)`.
unsafe fn create_appcompat_temp_file() -> Result<(FileHandleGuard, TempFileGuard, Vec<u16>), HRESULT> {
    let mut dir_buf = vec![0u16; 260];
    let mut n = GetTempPathW(dir_buf.len() as u32, dir_buf.as_mut_ptr());
    if n == 0 {
        return Err(E_FAIL);
    }
    if n as usize >= dir_buf.len() {
        let cap = (n as usize + 1).min(MAX_WIDE_SCAN + 1);
        dir_buf.resize(cap, 0);
        n = GetTempPathW(dir_buf.len() as u32, dir_buf.as_mut_ptr());
        if n == 0 || n as usize >= dir_buf.len() {
            return Err(E_FAIL);
        }
    }
    dir_buf.truncate(n as usize);
    ensure_trailing_backslash(&mut dir_buf);

    let pid = GetCurrentProcessId() & 0xFFFF;
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed) & 0xFFFF_FFFF;
        let leaf = format!("WER{pid:04X}_{seq:04X}.tmp.appcompat.txt");
        let mut candidate = dir_buf.clone();
        candidate.extend(leaf.encode_utf16());
        let cand_z = units_to_vec_z(&candidate);

        let h = CreateFileW(
            cand_z.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ,
            ptr::null_mut(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if h != INVALID_HANDLE_VALUE {
            let mut long_buf = vec![0u16; 512];
            let ln = GetLongPathNameW(cand_z.as_ptr(), long_buf.as_mut_ptr(), long_buf.len() as u32);
            let final_z = if ln > 0 && (ln as usize) < long_buf.len() {
                long_buf.truncate(ln as usize);
                long_buf.push(0);
                long_buf
            } else {
                cand_z
            };
            let cleanup = TempFileGuard {
                path_z: final_z.clone(),
                armed: true,
            };
            return Ok((FileHandleGuard(h), cleanup, final_z));
        }

        let err = teb::last_error();
        if err != ERROR_FILE_EXISTS && err != ERROR_ALREADY_EXISTS {
            return Err(if err != 0 {
                hresult_from_win32(err)
            } else {
                E_FAIL
            });
        }
    }
    Err(E_FAIL)
}

/// `WerpAddAppCompatData` (`wer.dll` Win10 10240 ord `#5`, RVA `0x8df0`;
/// Win10/11 ord `#35`, RVA `0x51160`).
///
/// Generates a guest-local UTF-16LE AppCompat matching-file XML document
/// (`*.appcompat.txt`) for `pwzAppPath`, optional `pwzModPath`, and
/// `<SystemDirectory>\kernel32.dll` (unless `pwzAppPath` resolves to
/// `CMI_FILTER_SYSTEM`), then attaches it to `hReportHandle` via `WerpAddFile`
/// with `WER_FILE_TYPE_OTHER` (`5`), flags `0x01000003`, and display name
/// `L"AppCompat.txt"`.
pub unsafe extern "win64" fn WerpAddAppCompatData(
    hReportHandle: HANDLE,
    pwzAppPath: LPCWSTR,
    pwzModPath: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() || pwzAppPath.is_null() {
        return E_INVALIDARG;
    }

    let Some(app_units) = wide_units_bounded(pwzAppPath, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    let mod_units = if pwzModPath.is_null() {
        None
    } else {
        let Some(units) = wide_units_bounded(pwzModPath, MAX_WIDE_SCAN) else {
            return E_INVALIDARG;
        };
        Some(units)
    };

    // Verify live report handle before touching the guest filesystem.
    {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.reports.contains_key(&(hReportHandle as usize)) {
            return E_INVALIDARG;
        }
    }

    let app_flag = get_app_compat_flag(&app_units);
    // Stage each successful pass in a single document. A guest may have
    // no on-disk kernel32.dll, so the last pass cannot own the closing tag.
    let mut xml = Vec::new();

    // Pass 1: Application path (wer.dll 0x8eea..0x8f45 / 0x51287..0x512e0).
    if let Some(af) = app_flag {
        let mut flags = af;
        if af != CMI_FILTER_SYSTEM {
            flags |= CMI_FLAG_LIMIT_100;
        }
        if !collect_matching_info(&app_units, flags, &mut xml) {
            return E_FAIL;
        }
    }

    // Pass 2: Optional module path (wer.dll 0x8f4e..0x8fb7 / 0x512e7..0x51343).
    if let Some(module) = mod_units.as_deref() {
        if !collect_matching_info(module, CMI_FILTER_THISFILEONLY | CMI_FLAG_LIMIT_100, &mut xml) {
            return E_FAIL;
        }
    }

    // Pass 3: System kernel32.dll (wer.dll 0x8fbe..0x906f / 0x51343..0x513db).
    if app_flag != Some(CMI_FILTER_SYSTEM) {
        if let Some(mut sys_k32) = get_system_dir_with_slash() {
            sys_k32.extend("kernel32.dll".encode_utf16());
            let _ = collect_matching_info(&sys_k32, CMI_FILTER_THISFILEONLY, &mut xml);
        }
    }

    if xml.is_empty() || !append_utf16le_checked(&mut xml, "</DATABASE>\r\n", MAX_XML_BYTES) {
        return E_FAIL;
    }
    let (file_guard, mut temp_guard, temp_path_z) = match create_appcompat_temp_file() {
        Ok(triple) => triple,
        Err(hr) => return hr,
    };
    if !write_all_handle(file_guard.0, &xml) {
        drop(file_guard);
        return E_FAIL;
    }

    // Keep the no-delete/no-write share reservation until registration.
    let display_z = to_wide_z("AppCompat.txt");
    let hr = WerpAddFile(
        hReportHandle,
        temp_path_z.as_ptr(),
        WER_FILE_TYPE_OTHER as i32,
        WER_APPCOMPAT_FILE_FLAGS,
        display_z.as_ptr(),
        ptr::null(),
    );
    drop(file_guard);
    if hr < 0 {
        return hr;
    }

    temp_guard.disarm();
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerReportCloseHandle, WerReportCreate, WerpExtractReportFiles, WerpGetFileByIndex,
        WerpGetFilePathByIndex, WerpGetNumFiles, WER_REPORT_APPLICATION_CRASH,
    };
    use super::*;
    use crate::kernel32::file::{CreateDirectoryW, ReadFile};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::process::{GetEnvironmentVariableW, SetEnvironmentVariableW};
    use crate::strings::from_wide;

    const CREATE_ALWAYS: u32 = 2;

    struct EnvRestore {
        name_z: Vec<u16>,
        prev: Option<Vec<u16>>,
    }

    impl EnvRestore {
        unsafe fn set(name: &str, value: &str) -> Self {
            let name_z = to_wide_z(name);
            let mut buf = vec![0u16; 1024];
            let n = GetEnvironmentVariableW(name_z.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
            let prev = if n > 0 && (n as usize) < buf.len() {
                buf.truncate(n as usize);
                buf.push(0);
                Some(buf)
            } else {
                None
            };
            let val_z = to_wide_z(value);
            assert_ne!(SetEnvironmentVariableW(name_z.as_ptr(), val_z.as_ptr()), FALSE);
            Self { name_z, prev }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            unsafe {
                let ptr = self
                    .prev
                    .as_ref()
                    .map_or(ptr::null(), |v| v.as_ptr());
                let _ = SetEnvironmentVariableW(self.name_z.as_ptr(), ptr);
            }
        }
    }

    fn minimal_pe64_bytes(timestamp: u32, pe_checksum: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 512];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        buf[0x88..0x8c].copy_from_slice(&timestamp.to_le_bytes());
        buf[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        let opt = 0x98;
        buf[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes()); // PE32+
        buf[opt + 44..opt + 46].copy_from_slice(&14u16.to_le_bytes());
        buf[opt + 46..opt + 48].copy_from_slice(&30u16.to_le_bytes());
        buf[opt + 64..opt + 68].copy_from_slice(&pe_checksum.to_le_bytes());
        buf
    }

    unsafe fn write_guest_bytes(path: &str, data: &[u8]) {
        let pz = to_wide_z(path);
        let h = CreateFileW(
            pz.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "CreateFileW failed for {path}");
        let _guard = FileHandleGuard(h);
        assert!(write_all_handle(h, data));
    }

    unsafe fn read_guest_bytes(path: &str) -> Vec<u8> {
        let pz = to_wide_z(path);
        let h = CreateFileW(
            pz.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "open failed for {path}");
        let _guard = FileHandleGuard(h);
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut got = 0u32;
            assert_ne!(
                ReadFile(
                    h,
                    chunk.as_mut_ptr().cast::<c_void>(),
                    chunk.len() as u32,
                    &mut got,
                    ptr::null_mut()
                ),
                FALSE
            );
            if got == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..got as usize]);
        }
        out
    }

    fn decode_utf16le_bom(raw: &[u8]) -> String {
        assert!(raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE, "missing UTF-16LE BOM");
        assert_eq!(raw.len() % 2, 0);
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    }

    fn write_unaligned_wide(buf: &mut [u8], offset: usize, s: &str) -> LPCWSTR {
        let units = to_wide_z(s);
        let bytes_needed = units.len() * 2;
        assert!(offset + bytes_needed <= buf.len());
        for (i, u) in units.iter().enumerate() {
            let le = u.to_le_bytes();
            buf[offset + i * 2] = le[0];
            buf[offset + i * 2 + 1] = le[1];
        }
        unsafe { buf.as_ptr().add(offset) as LPCWSTR }
    }

    #[test]
    fn export_present_and_restart_withheld() {
        assert_eq!(crate::lookup("wer.dll", "WerpAddAppCompatData"), Some(WerpAddAppCompatData as *const ()));
        assert!(crate::lookup("wer.dll", "WerpRestartApplication").is_some_and(crate::is_wine_stub));
    }

    #[test]
    fn xml_sanitization_preserves_existing_entities_and_escapes_raw() {
        assert_eq!(
            sanitize_xml_cmi(r#"a&b "c" <d> &amp; &QUOT; &lt; &gt;"#),
            r#"a&amp;b &quot;c&quot; &lt;d&gt; &amp; &QUOT; &lt; &gt;"#
        );
    }

    #[test]
    fn negative_validation_inaccessible_and_closed_handle() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h),
                S_OK
            );

            let valid_path = to_wide_z(r"C:\nonexistent\app.exe");
            assert_eq!(
                WerpAddAppCompatData(ptr::null_mut(), valid_path.as_ptr(), ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddAppCompatData(0x5745_9999usize as HANDLE, valid_path.as_ptr(), ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddAppCompatData(h, ptr::null(), ptr::null()),
                E_INVALIDARG
            );

            // Guard-page inaccessible & unterminated UTF-16 inputs fail cleanly.
            let page = 0x4000usize;
            let region = VirtualAlloc(
                ptr::null_mut(),
                page * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(page);
            let mut old = 0u32;
            assert_ne!(VirtualProtect(guard.cast(), page, PAGE_NOACCESS, &mut old), FALSE);

            ptr::write_unaligned(guard.sub(4) as *mut u16, b'C' as u16);
            ptr::write_unaligned(guard.sub(2) as *mut u16, b':' as u16);
            assert_eq!(
                WerpAddAppCompatData(h, guard as LPCWSTR, ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddAppCompatData(h, guard.sub(4) as LPCWSTR, ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddAppCompatData(h, valid_path.as_ptr(), guard as LPCWSTR),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddAppCompatData(h, valid_path.as_ptr(), guard.sub(4) as LPCWSTR),
                E_INVALIDARG
            );
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), FALSE);

            let mut count = 0xDEADu32;
            assert_eq!(WerpGetNumFiles(h, &mut count), S_OK);
            assert_eq!(count, 0);

            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(
                WerpAddAppCompatData(h, valid_path.as_ptr(), ptr::null()),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn positive_app_module_unaligned_and_extract_roundtrip() {
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"C:\wer-werr187");
            for dir in [
                r"C:\wer-werr187\tmp",
                r"C:\wer-werr187\app",
                r"C:\wer-werr187\app\sub",
                r"C:\wer-werr187\mods",
                r"C:\wer-werr187\extract",
            ] {
                assert_ne!(CreateDirectoryW(to_wide_z(dir).as_ptr(), ptr::null_mut()), FALSE);
            }
            let _tmp_env = EnvRestore::set("TMP", r"C:\wer-werr187\tmp");
            let _temp_env = EnvRestore::set("TEMP", r"C:\wer-werr187\tmp");

            let app_path = r"C:\wer-werr187\app\sample&1.exe";
            let sib_dll = r"C:\wer-werr187\app\helper.dll";
            let sib_txt = r"C:\wer-werr187\app\ignore.txt";
            let sub_dll = r"C:\wer-werr187\app\sub\nested.dll";
            let mod_path = r"C:\wer-werr187\mods\fault.dll";

            write_guest_bytes(app_path, &minimal_pe64_bytes(0x6500_0000, 0x1234_5678));
            write_guest_bytes(sib_dll, &minimal_pe64_bytes(0x6500_0100, 0x2222_3333));
            write_guest_bytes(sib_txt, b"ignored under privacy filter");
            write_guest_bytes(sub_dll, &minimal_pe64_bytes(0x6500_0200, 0x4444_5555));
            write_guest_bytes(mod_path, &minimal_pe64_bytes(0x6500_0300, 0x6666_7777));

            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h),
                S_OK
            );

            // 1. App-only call (pwzModPath == NULL).
            assert_eq!(
                WerpAddAppCompatData(h, to_wide_z(app_path).as_ptr(), ptr::null()),
                S_OK
            );

            let mut nfiles = 0u32;
            assert_eq!(WerpGetNumFiles(h, &mut nfiles), S_OK);
            assert_eq!(nfiles, 1);

            let mut ftype = 0u32;
            let mut fflags = 0u32;
            let mut disp: LPCWSTR = ptr::null();
            let mut fpath: LPCWSTR = ptr::null();
            let mut cab: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetFileByIndex(h, 0, &mut ftype, &mut fflags, &mut disp, &mut fpath, &mut cab),
                S_OK
            );
            assert_eq!(ftype, WER_FILE_TYPE_OTHER);
            assert_eq!(fflags, WER_APPCOMPAT_FILE_FLAGS | 0x0001_0000);
            assert_eq!(from_wide(disp), "AppCompat.txt");
            let p0 = from_wide(fpath);
            assert!(p0.to_ascii_lowercase().ends_with(".appcompat.txt"), "got {p0}");

            let mut p0_alt: LPCWSTR = ptr::null();
            assert_eq!(WerpGetFilePathByIndex(h, 0, &mut p0_alt), S_OK);
            assert_eq!(from_wide(p0_alt), p0);

            let raw0 = read_guest_bytes(&p0);
            let xml0 = decode_utf16le_bom(&raw0);
            assert!(xml0.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n"));
            assert!(xml0.contains("<EXE NAME=\"sample&amp;1.exe\" FILTER=\"CMI_FILTER_PRIVACY\">\r\n"));
            assert!(xml0.contains("<MATCHING_FILE NAME=\"sample&amp;1.exe\" "));
            assert!(xml0.contains("MODULE_TYPE=\"0x3\""));
            assert!(xml0.contains("PE_CHECKSUM=\"0x12345678\""));
            assert!(xml0.contains("LINK_DATE=\""));
            assert!(xml0.contains("<MATCHING_FILE NAME=\"helper.dll\" "));
            assert!(xml0.contains("<MATCHING_FILE NAME=\"sub\\nested.dll\" "));
            assert!(!xml0.contains("ignore.txt"));
            assert!(xml0.contains("</EXE>\r\n"));
            assert!(xml0.contains("</DATABASE>\r\n"));

            // Extract via WerpExtractReportFiles and verify byte-identical AppCompat.txt.
            let ext_dir = to_wide_z(r"C:\wer-werr187\extract");
            assert_eq!(WerpExtractReportFiles(h, ext_dir.as_ptr(), ptr::null_mut()), S_OK);
            let extracted = read_guest_bytes(r"C:\wer-werr187\extract\AppCompat.txt");
            assert_eq!(extracted, raw0);

            // 2. Dual app + module call using odd-byte unaligned UTF-16LE pointers.
            let mut unaligned_a = [0u8; 512];
            let mut unaligned_m = [0u8; 512];
            let ptr_a = write_unaligned_wide(&mut unaligned_a, 1, app_path);
            let ptr_m = write_unaligned_wide(&mut unaligned_m, 3, mod_path);
            assert_eq!(WerpAddAppCompatData(h, ptr_a, ptr_m), S_OK);

            assert_eq!(WerpGetNumFiles(h, &mut nfiles), S_OK);
            assert_eq!(nfiles, 2);

            let mut p1_ptr: LPCWSTR = ptr::null();
            assert_eq!(WerpGetFilePathByIndex(h, 1, &mut p1_ptr), S_OK);
            let p1 = from_wide(p1_ptr);
            let raw1 = read_guest_bytes(&p1);
            let xml1 = decode_utf16le_bom(&raw1);
            assert!(xml1.contains("<EXE NAME=\"sample&amp;1.exe\" FILTER=\"CMI_FILTER_PRIVACY\">"));
            assert!(xml1.contains("<EXE NAME=\"fault.dll\" FILTER=\"CMI_FILTER_THISFILEONLY\">"));
            assert!(xml1.contains("<MATCHING_FILE NAME=\"fault.dll\" "));
            assert!(xml1.contains("PE_CHECKSUM=\"0x66667777\""));
            assert!(!xml1.contains('\u{FEFF}'), "duplicate BOM in appended XML");

            // 3. Missing app path + valid module path: pass 1 skipped, pass 2 writes BOM + header.
            let missing_app = to_wide_z(r"C:\wer-werr187\app\missing.exe");
            assert_eq!(
                WerpAddAppCompatData(h, missing_app.as_ptr(), to_wide_z(mod_path).as_ptr()),
                S_OK
            );
            assert_eq!(WerpGetNumFiles(h, &mut nfiles), S_OK);
            assert_eq!(nfiles, 3);
            let mut p2_ptr: LPCWSTR = ptr::null();
            assert_eq!(WerpGetFilePathByIndex(h, 2, &mut p2_ptr), S_OK);
            let raw2 = read_guest_bytes(&from_wide(p2_ptr));
            let xml2 = decode_utf16le_bom(&raw2);
            assert!(xml2.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n"));
            assert!(xml2.contains("<EXE NAME=\"fault.dll\" FILTER=\"CMI_FILTER_THISFILEONLY\">"));

            assert_eq!(WerReportCloseHandle(h), S_OK);
        }
    }
}
