// Ported from Wine 11.23 dlls/advpack/ and include/advpub.h (LGPL-2.1-or-later)
//! `advpack.dll`: Windows Advanced INF Package Installer runtime.
//!
//! Provides a complete pure-Rust INF parsing & macro-expansion engine (`OpenINFEngineA/W`,
//! `CloseINFEngine`, `TranslateInfStringA/W`, `TranslateInfStringExA/W`), PE version queries
//! (`GetVersionFromFileA/W`, `GetVersionFromFileExA/W` backed by `misc::version`), recursive
//! directory/file deletion (`DelNodeA/W`, `DelNodeRunDLL32A/W`), CAB extraction
//! (`ExtractFilesA/W` backed by `misc::cabinet`), file installation & backup/restore
//! (`AdvInstallFileA/W`, `AddDelBackupEntryA/W`, `FileSaveMarkNotExistA/W`,
//! `FileSaveRestoreA/W`, `FileSaveRestoreOnINFA/W`), registry installation & backup/restore
//! (`RegInstallA/W`, `RegSaveRestoreA/W`, `RegSaveRestoreOnINFA/W`, `RegRestoreAllA/W`),
//! INF/CAB/EXE execution (`RunSetupCommandA/W`, `DoInfInstall`, `ExecuteCabA/W`,
//! `LaunchINFSectionA/W`, `LaunchINFSectionExA/W`, `RegisterOCX`), per-user Active Setup
//! helpers (`SetPerUserSecValuesA/W`, `UserInstStubWrapperA/W`, `UserUnInstStubWrapperA/W`),
//! and admin/reboot checks (`IsNTAdmin`, `NeedRebootInit`, `NeedReboot`,
//! `RebootCheckOnInstallA/W`).

use crate::advapi32;
use crate::kernel32::{file as k32_file, module as k32_module, process as k32_process, sysinfo};
use crate::misc::{cabinet, version};
use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Export tables (advpack.spec: 56 functions + 25 ANSI non-suffixed aliases)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "AddDelBackupEntry", ptr: crate::Ptr(AddDelBackupEntryA as *const ()) },
    crate::Export { name: "AdvInstallFile", ptr: crate::Ptr(AdvInstallFileA as *const ()) },
    crate::Export { name: "DelNode", ptr: crate::Ptr(DelNodeA as *const ()) },
    crate::Export { name: "DelNodeRunDLL32", ptr: crate::Ptr(DelNodeRunDLL32A as *const ()) },
    crate::Export { name: "ExecuteCab", ptr: crate::Ptr(ExecuteCabA as *const ()) },
    crate::Export { name: "ExtractFiles", ptr: crate::Ptr(ExtractFilesA as *const ()) },
    crate::Export { name: "FileSaveMarkNotExist", ptr: crate::Ptr(FileSaveMarkNotExistA as *const ()) },
    crate::Export { name: "FileSaveRestore", ptr: crate::Ptr(FileSaveRestoreA as *const ()) },
    crate::Export { name: "FileSaveRestoreOnINF", ptr: crate::Ptr(FileSaveRestoreOnINFA as *const ()) },
    crate::Export { name: "GetVersionFromFile", ptr: crate::Ptr(GetVersionFromFileA as *const ()) },
    crate::Export { name: "GetVersionFromFileEx", ptr: crate::Ptr(GetVersionFromFileExA as *const ()) },
    crate::Export { name: "LaunchINFSection", ptr: crate::Ptr(LaunchINFSectionA as *const ()) },
    crate::Export { name: "LaunchINFSectionEx", ptr: crate::Ptr(LaunchINFSectionExA as *const ()) },
    crate::Export { name: "OpenINFEngine", ptr: crate::Ptr(OpenINFEngineA as *const ()) },
    crate::Export { name: "RebootCheckOnInstall", ptr: crate::Ptr(RebootCheckOnInstallA as *const ()) },
    crate::Export { name: "RegInstall", ptr: crate::Ptr(RegInstallA as *const ()) },
    crate::Export { name: "RegRestoreAll", ptr: crate::Ptr(RegRestoreAllA as *const ()) },
    crate::Export { name: "RegSaveRestore", ptr: crate::Ptr(RegSaveRestoreA as *const ()) },
    crate::Export { name: "RegSaveRestoreOnINF", ptr: crate::Ptr(RegSaveRestoreOnINFA as *const ()) },
    crate::Export { name: "RunSetupCommand", ptr: crate::Ptr(RunSetupCommandA as *const ()) },
    crate::Export { name: "SetPerUserSecValues", ptr: crate::Ptr(SetPerUserSecValuesA as *const ()) },
    crate::Export { name: "TranslateInfString", ptr: crate::Ptr(TranslateInfStringA as *const ()) },
    crate::Export { name: "TranslateInfStringEx", ptr: crate::Ptr(TranslateInfStringExA as *const ()) },
    crate::Export { name: "UserInstStubWrapper", ptr: crate::Ptr(UserInstStubWrapperA as *const ()) },
    crate::Export { name: "UserUnInstStubWrapper", ptr: crate::Ptr(UserUnInstStubWrapperA as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures (advpub.h)
// ---------------------------------------------------------------------------

pub const S_ASYNCHRONOUS: HRESULT = 0x0004_01E8;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const SPAPI_E_LINE_NOT_FOUND: HRESULT = 0x800F_0102u32 as i32;
const SPAPI_E_SECTION_NOT_FOUND: HRESULT = 0x800F_0101u32 as i32;
const ERROR_DIRECTORY: u32 = 267;

// AddDelBackupEntry flags
pub const AADBE_ADD_ENTRY: DWORD = 0x01;
pub const AADBE_DEL_ENTRY: DWORD = 0x02;

// AdvInstallFile flags
pub const AIF_WARNIFSKIP: DWORD = 0x0000_0001;
pub const AIF_NOSKIP: DWORD = 0x0000_0002;
pub const AIF_NOVERSIONCHECK: DWORD = 0x0000_0004;
pub const AIF_FORCE_FILE_IN_USE: DWORD = 0x0000_0008;
pub const AIF_NOOVERWRITE: DWORD = 0x0000_0010;
pub const AIF_NO_VERSION_DIALOG: DWORD = 0x0000_0020;
pub const AIF_REPLACEONLY: DWORD = 0x0000_0400;
pub const AIF_NOLANGUAGECHECK: DWORD = 0x1000_0000;
pub const AIF_QUIET: DWORD = 0x2000_0000;

// RunSetupCommand flags
pub const RSC_FLAG_INF: DWORD = 0x0000_0001;
pub const RSC_FLAG_SKIPDISKSPACECHECK: DWORD = 0x0000_0002;
pub const RSC_FLAG_QUIET: DWORD = 0x0000_0004;
pub const RSC_FLAG_NGCONV: DWORD = 0x0000_0008;
pub const RSC_FLAG_UPDHLPDLLS: DWORD = 0x0000_0010;
pub const RSC_FLAG_DELAYREGISTEROCX: DWORD = 0x0000_0200;
pub const RSC_FLAG_SETUPAPI: DWORD = 0x0000_0400;

// LaunchINFSection flags
pub const LIS_QUIET: DWORD = 0x0000_0001;
pub const LIS_NOGRPCONV: DWORD = 0x0000_0002;

// DelNode flags
pub const ADN_DEL_IF_EMPTY: DWORD = 0x0000_0001;
pub const ADN_DONT_DEL_SUBDIRS: DWORD = 0x0000_0002;
pub const ADN_DONT_DEL_DIR: DWORD = 0x0000_0004;
pub const ADN_DEL_UNC_PATHS: DWORD = 0x0000_0008;

// RegSaveRestore / FileSaveRestore flags
pub const IE4_RESTORE: DWORD = 0x0000_0001;
pub const IE4_BACKNEW: DWORD = 0x0000_0002;
pub const IE4_NODELETENEW: DWORD = 0x0000_0004;

pub const AFSR_RESTORE: DWORD = IE4_RESTORE;

const ADV_SUCCESS: INT = 0;
const ADV_FAILURE: INT = 1;

const MAX_PATH_LEN: usize = 260;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;

const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

const EXTRACT_FILLFILELIST: i32 = 0x0000_0001;
const EXTRACT_EXTRACTFILES: i32 = 0x0000_0002;

const ACTIVE_SETUP_KEY: &str = "SOFTWARE\\Microsoft\\Active Setup\\Installed Components";

const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

#[inline]
const fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        S_OK
    } else {
        ((err & 0xFFFF) | 0x8007_0000) as HRESULT
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CABINFOA {
    pub pszCab: LPSTR,
    pub pszInf: LPSTR,
    pub pszSection: LPSTR,
    pub szSrcPath: [u8; MAX_PATH_LEN],
    pub dwFlags: DWORD,
}
const _: () = assert!(std::mem::size_of::<CABINFOA>() == 288);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CABINFOW {
    pub pszCab: LPWSTR,
    pub pszInf: LPWSTR,
    pub pszSection: LPWSTR,
    pub szSrcPath: [u16; MAX_PATH_LEN],
    pub dwFlags: DWORD,
}
const _: () = assert!(std::mem::size_of::<CABINFOW>() == 552);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PERUSERSECTIONA {
    pub szGUID: [u8; 59],
    pub szDispName: [u8; 128],
    pub szLocale: [u8; 10],
    pub szStub: [u8; MAX_PATH_LEN * 4],
    pub szVersion: [u8; 32],
    pub szCompID: [u8; 128],
    pub dwIsInstalled: DWORD,
    pub bRollback: BOOL,
}
const _: () = assert!(std::mem::size_of::<PERUSERSECTIONA>() == 1408);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PERUSERSECTIONW {
    pub szGUID: [u16; 59],
    pub szDispName: [u16; 128],
    pub szLocale: [u16; 10],
    pub szStub: [u16; MAX_PATH_LEN * 4],
    pub szVersion: [u16; 32],
    pub szCompID: [u16; 128],
    pub dwIsInstalled: DWORD,
    pub bRollback: BOOL,
}
const _: () = assert!(std::mem::size_of::<PERUSERSECTIONW>() == 2804);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STRENTRYA {
    pub pszName: LPSTR,
    pub pszValue: LPSTR,
}
const _: () = assert!(std::mem::size_of::<STRENTRYA>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STRENTRYW {
    pub pszName: LPWSTR,
    pub pszValue: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<STRENTRYW>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STRTABLEA {
    pub cEntries: DWORD,
    pub pse: *const STRENTRYA,
}
const _: () = assert!(std::mem::size_of::<STRTABLEA>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STRTABLEW {
    pub cEntries: DWORD,
    pub pse: *const STRENTRYW,
}
const _: () = assert!(std::mem::size_of::<STRTABLEW>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SETUPCOMMAND_PARAMS {
    pub hwnd: HWND,
    pub title: LPCSTR,
    pub inf_name: LPCSTR,
    pub dir: LPCSTR,
    pub section_name: LPCSTR,
}
const _: () = assert!(std::mem::size_of::<SETUPCOMMAND_PARAMS>() == 40);

// ---------------------------------------------------------------------------
// Global state: INF handle table, reboot counter, temp sequence
// ---------------------------------------------------------------------------

static NEXT_HINF: AtomicUsize = AtomicUsize::new(0x494E_4601);
static REBOOT_COUNTER: AtomicU32 = AtomicU32::new(0);
static TEMP_SEQ: AtomicU32 = AtomicU32::new(1);

fn inf_table() -> &'static Mutex<HashMap<usize, InfDocument>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, InfDocument>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------------------
// String & buffer helpers (unaligned-safe)
// ---------------------------------------------------------------------------

fn fixed_ansi_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn fixed_wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

unsafe fn read_double_nul_ansi(mut p: LPCSTR) -> Vec<String> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    loop {
        let mut bytes = Vec::new();
        loop {
            let b = std::ptr::read_unaligned(p);
            p = p.add(1);
            if b == 0 {
                break;
            }
            bytes.push(b);
            if bytes.len() > 65536 {
                return out;
            }
        }
        if bytes.is_empty() {
            break;
        }
        out.push(String::from_utf8_lossy(&bytes).into_owned());
        if out.len() > 4096 {
            break;
        }
    }
    out
}

unsafe fn read_double_nul_wide(mut p: LPCWSTR) -> Vec<String> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    loop {
        let mut units = Vec::new();
        loop {
            let u = std::ptr::read_unaligned(p);
            p = p.add(1);
            if u == 0 {
                break;
            }
            units.push(u);
            if units.len() > 65536 {
                return out;
            }
        }
        if units.is_empty() {
            break;
        }
        out.push(String::from_utf16_lossy(&units));
        if out.len() > 4096 {
            break;
        }
    }
    out
}

unsafe fn write_wide_exact_or_size(
    text: &str,
    buf: LPWSTR,
    buf_chars: DWORD,
    required_out: *mut DWORD,
) -> HRESULT {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let req = wide.len() as DWORD;
    if !required_out.is_null() {
        std::ptr::write_unaligned(required_out, req);
    }
    if buf.is_null() {
        return S_OK;
    }
    if buf_chars < req {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    for (i, &u) in wide.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    S_OK
}

unsafe fn write_ansi_exact_or_size(
    text: &str,
    buf: LPSTR,
    buf_bytes: DWORD,
    required_out: *mut DWORD,
) -> HRESULT {
    let bytes = text.as_bytes();
    let req = (bytes.len() + 1) as DWORD;
    if !required_out.is_null() {
        std::ptr::write_unaligned(required_out, req);
    }
    if buf.is_null() {
        return S_OK;
    }
    if buf_bytes < req {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    std::ptr::write_unaligned(buf.add(bytes.len()), 0);
    S_OK
}

fn windows_dir_string() -> String {
    let mut buf = [0u16; MAX_PATH_LEN];
    let n = unsafe { sysinfo::GetWindowsDirectoryW(buf.as_mut_ptr(), MAX_PATH_LEN as u32) };
    if n > 0 && (n as usize) < buf.len() {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        "C:\\Windows".to_string()
    }
}

fn join_win_path(dir: &str, leaf: &str) -> String {
    let d = dir.trim_end_matches(['\\', '/']);
    let l = leaf.trim_start_matches(['\\', '/']);
    if d.is_empty() {
        l.to_string()
    } else if l.is_empty() {
        d.to_string()
    } else {
        format!("{d}\\{l}")
    }
}

fn is_full_win_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 3 {
        return false;
    }
    (b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || (b[0] == b'\\' && b[1] == b'\\')
}

/// Split comma-separated parameter string (supporting optional `"..."` quotes),
/// matching Wine `get_parameter`.
fn split_params(cmdline: &str, sep: char, quoted: bool) -> Vec<Option<String>> {
    let mut out = Vec::new();
    let mut chars = cmdline.chars().peekable();
    loop {
        if chars.peek().is_none() {
            break;
        }
        let mut tok = String::new();
        if quoted && chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '"' {
                    break;
                }
                tok.push(c);
            }
            // Skip until separator or end.
            while let Some(&c) = chars.peek() {
                chars.next();
                if c == sep {
                    break;
                }
            }
        } else {
            while let Some(c) = chars.next() {
                if c == sep {
                    break;
                }
                tok.push(c);
            }
        }
        if tok.is_empty() {
            out.push(None);
        } else {
            out.push(Some(tok));
        }
    }
    out
}

fn strip_single_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        inner
    } else {
        trimmed
    }
}

fn strip_double_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        inner
    } else {
        trimmed
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust INF parser & macro expansion engine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct InfLine {
    key: Option<String>,
    raw_value: String,
    fields: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct InfDocument {
    /// Section name (uppercase) -> list of lines.
    sections: HashMap<String, Vec<InfLine>>,
    /// `[Strings]` key (uppercase) -> value.
    strings: HashMap<String, String>,
    /// Logical directory ID -> path.
    ldids: HashMap<i32, String>,
}

fn decode_inf_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn strip_inf_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_quotes = false;
    for c in line.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
            out.push(c);
        } else if c == ';' && !in_quotes {
            break;
        } else {
            out.push(c);
        }
    }
    out
}

fn split_inf_key_value(line: &str) -> (Option<String>, String) {
    let mut in_quotes = false;
    for (idx, c) in line.char_indices() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c == '=' && !in_quotes {
            let lhs = line[..idx].trim();
            let rhs = line[idx + 1..].trim();
            return (Some(strip_double_quotes(lhs).to_string()), rhs.to_string());
        }
    }
    (None, line.trim().to_string())
}

fn parse_inf_fields(raw: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if c == ',' && !in_quotes {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

fn default_ldids() -> HashMap<i32, String> {
    let win_dir = windows_dir_string();
    let drive = win_dir
        .get(..2)
        .filter(|s| s.ends_with(':'))
        .unwrap_or("C:");
    let mut m = HashMap::new();
    m.insert(10, win_dir.clone());
    m.insert(11, format!("{win_dir}\\System32"));
    m.insert(12, format!("{win_dir}\\System32\\drivers"));
    m.insert(17, format!("{win_dir}\\INF"));
    m.insert(18, format!("{win_dir}\\Help"));
    m.insert(20, format!("{win_dir}\\Fonts"));
    m.insert(23, format!("{win_dir}\\System32\\spool\\drivers\\color"));
    m.insert(24, format!("{drive}\\"));
    m.insert(25, win_dir.clone());
    m.insert(30, format!("{drive}\\"));
    m.insert(50, format!("{win_dir}\\System"));
    m.insert(16422, format!("{drive}\\Program Files"));
    m.insert(16426, format!("{drive}\\Program Files (x86)"));
    m.insert(16427, format!("{drive}\\Program Files\\Common Files"));
    m
}

impl InfDocument {
    fn parse(text: &str) -> Self {
        let mut doc = InfDocument {
            sections: HashMap::new(),
            strings: HashMap::new(),
            ldids: default_ldids(),
        };

        // Join backslash-continued lines after stripping comments.
        let mut logical_lines = Vec::new();
        let mut accum = String::new();
        for raw_line in text.lines() {
            let cleaned = strip_inf_comment(raw_line);
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                if !accum.is_empty() {
                    logical_lines.push(std::mem::take(&mut accum));
                }
                continue;
            }
            if let Some(prefix) = trimmed.strip_suffix('\\') {
                accum.push_str(prefix);
            } else {
                accum.push_str(trimmed);
                logical_lines.push(std::mem::take(&mut accum));
            }
        }
        if !accum.is_empty() {
            logical_lines.push(accum);
        }

        let mut current_section = String::new();
        for line in logical_lines {
            let t = line.trim();
            if t.starts_with('[') && t.ends_with(']') && t.len() >= 2 {
                current_section = t[1..t.len() - 1].trim().to_ascii_uppercase();
                doc.sections.entry(current_section.clone()).or_default();
                continue;
            }
            if current_section.is_empty() {
                continue;
            }
            let (key, raw_value) = split_inf_key_value(t);
            let fields = parse_inf_fields(&raw_value);
            if current_section == "STRINGS" || current_section.starts_with("STRINGS.") {
                if let Some(ref k) = key {
                    let val = strip_double_quotes(&raw_value).to_string();
                    doc.strings.insert(k.to_ascii_uppercase(), val);
                }
            }
            doc.sections
                .entry(current_section.clone())
                .or_default()
                .push(InfLine { key, raw_value, fields });
        }

        doc
    }

    fn from_win_path(win_path: &str) -> Result<Self, u32> {
        let host = crate::path::to_host(win_path).ok_or(ERROR_FILE_NOT_FOUND)?;
        let data = std::fs::read(&host).map_err(|e| {
            crate::types::errno_to_win32(e.raw_os_error().unwrap_or(libc::ENOENT))
        })?;
        let text = decode_inf_bytes(&data);
        Ok(Self::parse(&text))
    }

    fn expand_once(&self, input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let chars: Vec<char> = input.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '%' {
                if i + 1 < chars.len() && chars[i + 1] == '%' {
                    out.push('%');
                    i += 2;
                    continue;
                }
                if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '%') {
                    let end = i + 1 + rel_end;
                    let token: String = chars[i + 1..end].iter().collect();
                    let upper = token.to_ascii_uppercase();
                    if let Ok(ldid) = token.parse::<i32>() {
                        if let Some(dir) = self.ldids.get(&ldid) {
                            // Trim trailing backslash if followed directly by `\`.
                            let next_is_sep =
                                end + 1 < chars.len() && (chars[end + 1] == '\\' || chars[end + 1] == '/');
                            if next_is_sep && dir.ends_with('\\') && dir.len() > 2 {
                                out.push_str(dir.trim_end_matches('\\'));
                            } else {
                                out.push_str(dir);
                            }
                            i = end + 1;
                            continue;
                        }
                    } else if let Some(val) = self.strings.get(&upper) {
                        out.push_str(val);
                        i = end + 1;
                        continue;
                    }
                    // Unresolved token remains literal `%token%`.
                    out.push('%');
                    out.push_str(&token);
                    out.push('%');
                    i = end + 1;
                    continue;
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    fn expand(&self, input: &str) -> String {
        let mut cur = input.to_string();
        for _ in 0..8 {
            let next = self.expand_once(&cur);
            if next == cur {
                break;
            }
            cur = next;
        }
        cur
    }

    fn section_lines(&self, section: &str) -> Option<&[InfLine]> {
        self.sections.get(&section.to_ascii_uppercase()).map(|v| v.as_slice())
    }

    fn find_line(&self, section: &str, key: &str) -> Option<&InfLine> {
        let lines = self.section_lines(section)?;
        lines.iter().find(|l| {
            l.key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case(key))
        })
    }

    fn get_line_text(&self, section: &str, key: &str) -> Option<String> {
        let line = self.find_line(section, key)?;
        // Strip outer quotes on single-field string values, then expand macros.
        let unquoted = if line.fields.len() == 1 {
            line.fields[0].as_str()
        } else {
            strip_double_quotes(&line.raw_value)
        };
        Some(self.expand(unquoted))
    }

    fn resolve_dest_dir(&self, section: &str) -> Option<String> {
        let lines = self.section_lines(section)?;
        let line = lines.first()?;
        let root_str = strip_single_quotes(line.fields.first().map(|s| s.as_str()).unwrap_or(""));
        let key_str = strip_single_quotes(line.fields.get(1).map(|s| s.as_str()).unwrap_or(""));
        let val_str = strip_single_quotes(line.fields.get(2).map(|s| s.as_str()).unwrap_or(""));
        let fallback = strip_single_quotes(line.fields.get(4).map(|s| s.as_str()).unwrap_or(""));

        let root_key = match root_str.to_ascii_uppercase().as_str() {
            "HKLM" => Some(HKEY_LOCAL_MACHINE),
            "HKCU" => Some(HKEY_CURRENT_USER),
            "HKCR" => Some(HKEY_CLASSES_ROOT),
            "HKU" => Some(HKEY_USERS),
            _ => None,
        };
        if let Some(root) = root_key {
            let sub_w = to_wide_z(&self.expand(key_str));
            let val_w = to_wide_z(&self.expand(val_str));
            let mut hsub: HANDLE = std::ptr::null_mut();
            let rc = unsafe { advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hsub) };
            if rc == ERROR_SUCCESS && !hsub.is_null() {
                let mut buf = [0u16; MAX_PATH_LEN];
                let mut cb = (buf.len() * 2) as u32;
                let mut ty = 0u32;
                let qrc = unsafe {
                    advapi32::RegQueryValueExW(
                        hsub,
                        val_w.as_ptr(),
                        std::ptr::null_mut(),
                        &mut ty,
                        buf.as_mut_ptr() as *mut u8,
                        &mut cb,
                    )
                };
                unsafe { advapi32::RegCloseKey(hsub) };
                if qrc == ERROR_SUCCESS && cb >= 2 {
                    let s = fixed_wide_to_string(&buf[..(cb as usize / 2).min(buf.len())]);
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
        Some(self.expand(fallback))
    }

    /// Loads custom LDIDs specified via `CustomDestination` in `install_section`.
    fn set_ldids(&mut self, install_section: Option<&str>, working_dir: Option<&str>) {
        let Some(sec) = install_section.filter(|s| !s.is_empty()) else {
            return;
        };
        let Some(custom_sec) = self.get_line_text(sec, "CustomDestination") else {
            return;
        };
        let Some(lines) = self.section_lines(&custom_sec).map(|s| s.to_vec()) else {
            return;
        };
        for line in lines {
            let Some(ref key_list) = line.key else {
                continue;
            };
            let target_sec = line.fields.first().map(|s| s.trim()).unwrap_or("");
            if target_sec.is_empty() {
                continue;
            }
            let dest = if target_sec.eq_ignore_ascii_case("SourceDir") {
                working_dir.unwrap_or("").to_string()
            } else {
                self.resolve_dest_dir(target_sec).unwrap_or_default()
            };
            for part in key_list.split(',') {
                if let Ok(ldid) = part.trim().parse::<i32>() {
                    self.ldids.insert(ldid, dest.clone());
                }
            }
        }
    }

    fn dest_dir_for_section(&self, file_section: &str) -> String {
        if let Some(lines) = self.section_lines("DestinationDirs") {
            for target in [file_section, "DefaultDestDir"] {
                if let Some(l) = lines.iter().find(|l| {
                    l.key
                        .as_deref()
                        .is_some_and(|k| k.eq_ignore_ascii_case(target))
                }) {
                    let ldid_s = l.fields.first().map(|s| s.trim()).unwrap_or("");
                    let subdir = l.fields.get(1).map(|s| self.expand(s.trim())).unwrap_or_default();
                    if let Ok(ldid) = ldid_s.parse::<i32>() {
                        if let Some(base) = self.ldids.get(&ldid) {
                            return if subdir.is_empty() {
                                base.clone()
                            } else {
                                join_win_path(base, &subdir)
                            };
                        }
                    }
                }
            }
        }
        windows_dir_string()
    }
}

// ---------------------------------------------------------------------------
// INI file helpers (for AddDelBackupEntry / FileSaveRestore / UpdateInis)
// ---------------------------------------------------------------------------

fn read_ini_sections(host: &Path) -> Vec<(String, Vec<(String, String)>)> {
    let Ok(text) = std::fs::read_to_string(host) else {
        return Vec::new();
    };
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut cur_idx: Option<usize> = None;
    for raw in text.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') && t.len() >= 2 {
            let name = t[1..t.len() - 1].trim().to_string();
            if let Some(pos) = sections.iter().position(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                cur_idx = Some(pos);
            } else {
                sections.push((name, Vec::new()));
                cur_idx = Some(sections.len() - 1);
            }
        } else if let Some(idx) = cur_idx {
            if let Some((k, v)) = t.split_once('=') {
                sections[idx].1.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    sections
}

fn write_ini_sections(host: &Path, sections: &[(String, Vec<(String, String)>)]) -> std::io::Result<()> {
    let mut out = String::new();
    for (sec, kvs) in sections {
        out.push('[');
        out.push_str(sec);
        out.push_str("]\r\n");
        for (k, v) in kvs {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push_str("\r\n");
        }
    }
    std::fs::write(host, out)
}

fn ini_set_key(host: &Path, section: &str, key: &str, value: Option<&str>) -> std::io::Result<()> {
    let mut sections = read_ini_sections(host);
    if let Some((_, kvs)) = sections.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(section)) {
        if let Some(val) = value {
            if let Some(entry) = kvs.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                entry.1 = val.to_string();
            } else {
                kvs.push((key.to_string(), val.to_string()));
            }
        } else {
            kvs.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
        }
    } else if let Some(val) = value {
        sections.push((section.to_string(), vec![(key.to_string(), val.to_string())]));
    }
    write_ini_sections(host, &sections)
}

// ---------------------------------------------------------------------------
// INF installation execution helpers (AddReg, DelReg, CopyFiles, DelFiles, OCX)
// ---------------------------------------------------------------------------

fn root_key_from_inf(name: &str) -> Option<HANDLE> {
    match name.trim().to_ascii_uppercase().as_str() {
        "HKCR" | "HKEY_CLASSES_ROOT" => Some(HKEY_CLASSES_ROOT),
        "HKCU" | "HKEY_CURRENT_USER" => Some(HKEY_CURRENT_USER),
        "HKLM" | "HKEY_LOCAL_MACHINE" => Some(HKEY_LOCAL_MACHINE),
        "HKU" | "HKEY_USERS" => Some(HKEY_USERS),
        _ => None,
    }
}

fn parse_inf_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u32>().ok()
    }
}

fn apply_add_reg_section(doc: &InfDocument, section: &str) -> HRESULT {
    let Some(lines) = doc.section_lines(section) else {
        return S_OK;
    };
    for line in lines {
        let root_s = doc.expand(line.fields.first().map(|s| s.as_str()).unwrap_or(""));
        let Some(root) = root_key_from_inf(&root_s) else {
            continue;
        };
        let subkey = doc.expand(line.fields.get(1).map(|s| s.as_str()).unwrap_or(""));
        let val_name = doc.expand(line.fields.get(2).map(|s| s.as_str()).unwrap_or(""));
        let flags = line
            .fields
            .get(3)
            .and_then(|s| parse_inf_u32(s))
            .unwrap_or(0);

        let sub_w = to_wide_z(&subkey);
        let mut hkey: HANDLE = std::ptr::null_mut();
        let rc = unsafe {
            advapi32::RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                std::ptr::null_mut(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS || hkey.is_null() {
            continue;
        }

        // FLG_ADDREG_DELVAL = 0x0000_0004
        if (flags & 0x0000_0004) != 0 {
            let vn_w = to_wide_z(&val_name);
            unsafe {
                advapi32::RegDeleteValueW(hkey, vn_w.as_ptr());
                advapi32::RegCloseKey(hkey);
            }
            continue;
        }

        // FLG_ADDREG_KEYONLY = 0x0000_0010
        if (flags & 0x0000_0010) != 0 || line.fields.len() <= 2 {
            unsafe { advapi32::RegCloseKey(hkey) };
            continue;
        }

        // FLG_ADDREG_NOCLOBBER = 0x0000_0002
        let vn_w = to_wide_z(&val_name);
        let vn_ptr = if val_name.is_empty() {
            std::ptr::null()
        } else {
            vn_w.as_ptr()
        };
        if (flags & 0x0000_0002) != 0 {
            let mut cb = 0u32;
            let exists = unsafe {
                advapi32::RegQueryValueExW(
                    hkey,
                    vn_ptr,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut cb,
                )
            };
            if exists == ERROR_SUCCESS || exists == ERROR_MORE_DATA {
                unsafe { advapi32::RegCloseKey(hkey) };
                continue;
            }
        }

        let reg_type = match flags & 0x0003_0001 {
            0x0000_0001 => REG_BINARY,
            0x0001_0000 => REG_MULTI_SZ,
            0x0002_0000 => REG_EXPAND_SZ,
            0x0001_0001 => REG_DWORD,
            _ => REG_SZ,
        };

        match reg_type {
            REG_DWORD => {
                let raw_val = doc.expand(line.fields.get(4).map(|s| s.as_str()).unwrap_or("0"));
                let dw = parse_inf_u32(&raw_val).unwrap_or(0).to_le_bytes();
                unsafe {
                    advapi32::RegSetValueExW(hkey, vn_ptr, 0, REG_DWORD, dw.as_ptr(), 4);
                }
            }
            REG_BINARY => {
                let mut bytes = Vec::new();
                for f in line.fields.iter().skip(4) {
                    if let Ok(b) = u8::from_str_radix(f.trim(), 16) {
                        bytes.push(b);
                    }
                }
                unsafe {
                    advapi32::RegSetValueExW(
                        hkey,
                        vn_ptr,
                        0,
                        REG_BINARY,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    );
                }
            }
            REG_MULTI_SZ => {
                let mut wide = Vec::<u16>::new();
                for f in line.fields.iter().skip(4) {
                    let s = doc.expand(f);
                    wide.extend(s.encode_utf16());
                    wide.push(0);
                }
                wide.push(0);
                let byte_slice: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
                unsafe {
                    advapi32::RegSetValueExW(
                        hkey,
                        vn_ptr,
                        0,
                        REG_MULTI_SZ,
                        byte_slice.as_ptr(),
                        byte_slice.len() as u32,
                    );
                }
            }
            _ => {
                let val_str = doc.expand(line.fields.get(4).map(|s| s.as_str()).unwrap_or(""));
                let wide = to_wide_z(&val_str);
                let byte_slice: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
                unsafe {
                    advapi32::RegSetValueExW(
                        hkey,
                        vn_ptr,
                        0,
                        reg_type,
                        byte_slice.as_ptr(),
                        byte_slice.len() as u32,
                    );
                }
            }
        }
        unsafe { advapi32::RegCloseKey(hkey) };
    }
    S_OK
}

fn apply_del_reg_section(doc: &InfDocument, section: &str) -> HRESULT {
    let Some(lines) = doc.section_lines(section) else {
        return S_OK;
    };
    for line in lines {
        let root_s = doc.expand(line.fields.first().map(|s| s.as_str()).unwrap_or(""));
        let Some(root) = root_key_from_inf(&root_s) else {
            continue;
        };
        let subkey = doc.expand(line.fields.get(1).map(|s| s.as_str()).unwrap_or(""));
        let val_name = line.fields.get(2).map(|s| doc.expand(s)).unwrap_or_default();
        let sub_w = to_wide_z(&subkey);
        if val_name.is_empty() {
            unsafe {
                advapi32::RegDeleteTreeW(root, sub_w.as_ptr());
            }
        } else {
            let mut hkey: HANDLE = std::ptr::null_mut();
            if unsafe { advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) }
                == ERROR_SUCCESS
                && !hkey.is_null()
            {
                let vn_w = to_wide_z(&val_name);
                unsafe {
                    advapi32::RegDeleteValueW(hkey, vn_w.as_ptr());
                    advapi32::RegCloseKey(hkey);
                }
            }
        }
    }
    S_OK
}

fn apply_copy_files_section(doc: &InfDocument, section: &str, working_dir: &str) -> HRESULT {
    let Some(lines) = doc.section_lines(section) else {
        return S_OK;
    };
    let dest_dir = doc.dest_dir_for_section(section);
    for line in lines {
        let dst_name = doc.expand(line.fields.first().map(|s| s.as_str()).unwrap_or(""));
        if dst_name.is_empty() {
            continue;
        }
        let src_name = line
            .fields
            .get(1)
            .map(|s| doc.expand(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dst_name.clone());
        let src_w = to_wide_z(working_dir);
        let sf_w = to_wide_z(&src_name);
        let dst_w = to_wide_z(&dest_dir);
        let df_w = to_wide_z(&dst_name);
        let hr = unsafe {
            AdvInstallFileW(
                std::ptr::null_mut(),
                src_w.as_ptr(),
                sf_w.as_ptr(),
                dst_w.as_ptr(),
                df_w.as_ptr(),
                AIF_QUIET,
                0,
            )
        };
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

fn apply_del_files_section(doc: &InfDocument, section: &str) -> HRESULT {
    let Some(lines) = doc.section_lines(section) else {
        return S_OK;
    };
    let dest_dir = doc.dest_dir_for_section(section);
    for line in lines {
        let name = doc.expand(line.fields.first().map(|s| s.as_str()).unwrap_or(""));
        if name.is_empty() {
            continue;
        }
        let full = join_win_path(&dest_dir, &name);
        if let Some(host) = crate::path::to_host(&full) {
            let _ = std::fs::remove_file(host);
        }
    }
    S_OK
}

fn do_ocx_reg_impl(hm: HMODULE, do_reg: bool, flags: Option<&str>, param: Option<&str>) -> HRESULT {
    if hm.is_null() {
        return E_FAIL;
    }
    let flags_up = flags.unwrap_or("").to_ascii_uppercase();
    let call_install_only = flags_up.contains('N');
    let call_both = flags_up.contains('I');

    let mut hr = S_OK;
    if !call_install_only {
        let sym: &[u8] = if do_reg {
            b"DllRegisterServer\0"
        } else {
            b"DllUnregisterServer\0"
        };
        let proc = unsafe { k32_module::GetProcAddress(hm, sym.as_ptr()) };
        if proc.is_null() {
            return E_FAIL;
        }
        hr = unsafe { crate::call_guest8(proc as usize, 0, 0, 0, 0, 0, 0, 0, 0) as HRESULT };
        if hr < 0 {
            return hr;
        }
    }
    if call_install_only || call_both {
        let proc = unsafe { k32_module::GetProcAddress(hm, b"DllInstall\0".as_ptr()) };
        if proc.is_null() {
            return E_FAIL;
        }
        let param_w = param.map(to_wide_z);
        let p_ptr = param_w.as_ref().map_or(0u64, |v| v.as_ptr() as u64);
        hr = unsafe {
            crate::call_guest8(
                proc as usize,
                if do_reg { TRUE as u64 } else { FALSE as u64 },
                p_ptr,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT
        };
    }
    hr
}

fn launch_exe_impl(cmd: &str, dir: Option<&str>, ph_exe: *mut HANDLE) -> HRESULT {
    unsafe {
        if !ph_exe.is_null() {
            std::ptr::write_unaligned(ph_exe, std::ptr::null_mut());
        }
    }
    if let Some(d) = dir.filter(|s| !s.is_empty()) {
        match crate::path::to_host(d) {
            Some(p) if p.is_dir() => {}
            _ => return hresult_from_win32(ERROR_DIRECTORY),
        }
    }
    let mut cmd_w = to_wide_z(cmd);
    let dir_w = dir.filter(|s| !s.is_empty()).map(to_wide_z);
    let mut si = [0u8; 104]; // STARTUPINFOW (x64)
    si[0..4].copy_from_slice(&(104u32).to_le_bytes());
    let mut pi = [0u8; 24]; // PROCESS_INFORMATION (x64): hProcess, hThread, dwProcessId, dwThreadId
    let ok = unsafe {
        k32_process::CreateProcessW(
            std::ptr::null(),
            cmd_w.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            FALSE,
            0x0400_0200, // CREATE_DEFAULT_ERROR_MODE | CREATE_NEW_PROCESS_GROUP
            std::ptr::null_mut(),
            dir_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            si.as_mut_ptr() as *mut c_void,
            pi.as_mut_ptr() as *mut c_void,
        )
    };
    if ok == FALSE {
        let err = unsafe { k32_process::GetLastError() };
        return hresult_from_win32(if err == 0 { ERROR_FILE_NOT_FOUND } else { err });
    }
    let h_proc = usize::from_le_bytes(pi[0..8].try_into().unwrap()) as HANDLE;
    let h_thread = usize::from_le_bytes(pi[8..16].try_into().unwrap()) as HANDLE;
    if !h_thread.is_null() {
        crate::handles::close(h_thread);
    }
    if !ph_exe.is_null() {
        unsafe { std::ptr::write_unaligned(ph_exe, h_proc) };
        return S_ASYNCHRONOUS;
    }
    if !h_proc.is_null() {
        unsafe {
            crate::kernel32::threads::WaitForSingleObject(h_proc, INFINITE);
        }
        crate::handles::close(h_proc);
    }
    S_OK
}

fn execute_inf_section(doc: &InfDocument, section: &str, working_dir: &str) -> HRESULT {
    let Some(lines) = doc.section_lines(section).map(|s| s.to_vec()) else {
        return SPAPI_E_SECTION_NOT_FOUND;
    };

    // 1. CheckAdminRights
    if let Some(check) = doc.get_line_text(section, "CheckAdminRights") {
        if check.trim() == "1" && unsafe { IsNTAdmin(0, std::ptr::null_mut()) } == FALSE {
            return E_FAIL;
        }
    }

    let collect_refs = |directive: &str| -> Vec<String> {
        let mut refs = Vec::new();
        for l in &lines {
            if l.key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(directive)) {
                for f in &l.fields {
                    let expanded = doc.expand(f).trim().to_string();
                    if !expanded.is_empty() {
                        refs.push(expanded);
                    }
                }
            }
        }
        refs
    };

    // 2. SetupAPI-level directives: CopyFiles, DelFiles, AddReg, DelReg
    for sec in collect_refs("CopyFiles") {
        if let Some(single) = sec.strip_prefix('@') {
            let dst = doc.dest_dir_for_section("DefaultDestDir");
            let s_w = to_wide_z(working_dir);
            let f_w = to_wide_z(single);
            let d_w = to_wide_z(&dst);
            let hr = unsafe {
                AdvInstallFileW(
                    std::ptr::null_mut(),
                    s_w.as_ptr(),
                    f_w.as_ptr(),
                    d_w.as_ptr(),
                    f_w.as_ptr(),
                    AIF_QUIET,
                    0,
                )
            };
            if hr < 0 {
                return hr;
            }
        } else {
            let hr = apply_copy_files_section(doc, &sec, working_dir);
            if hr < 0 {
                return hr;
            }
        }
    }
    for sec in collect_refs("DelFiles") {
        let _ = apply_del_files_section(doc, &sec);
    }
    for sec in collect_refs("AddReg") {
        let hr = apply_add_reg_section(doc, &sec);
        if hr < 0 {
            return hr;
        }
    }
    for sec in collect_refs("DelReg") {
        let hr = apply_del_reg_section(doc, &sec);
        if hr < 0 {
            return hr;
        }
    }

    // 3. RunPreSetupCommands
    for sec in collect_refs("RunPreSetupCommands") {
        if let Some(cmd_lines) = doc.section_lines(&sec) {
            for cl in cmd_lines {
                let cmd = doc.expand(&cl.raw_value);
                if !cmd.is_empty() {
                    let hr = launch_exe_impl(&cmd, Some(working_dir), std::ptr::null_mut());
                    if hr < 0 {
                        return E_FAIL;
                    }
                }
            }
        }
    }

    // 4. RegisterOCXs / UnregisterOCXs
    for (directive, do_reg) in [("RegisterOCXs", true), ("UnregisterOCXs", false)] {
        for sec in collect_refs(directive) {
            if let Some(ocx_lines) = doc.section_lines(&sec) {
                for ol in ocx_lines {
                    let target = doc.expand(ol.fields.first().map(|s| s.as_str()).unwrap_or(""));
                    if target.is_empty() || target.starts_with('@') {
                        continue;
                    }
                    let target_w = to_wide_z(&target);
                    let hm = unsafe {
                        k32_module::LoadLibraryExW(
                            target_w.as_ptr(),
                            std::ptr::null_mut(),
                            LOAD_WITH_ALTERED_SEARCH_PATH,
                        )
                    };
                    if hm.is_null() {
                        return E_FAIL;
                    }
                    let hr = do_ocx_reg_impl(hm, do_reg, None, None);
                    unsafe { k32_module::FreeLibrary(hm) };
                    if hr < 0 {
                        return E_FAIL;
                    }
                }
            }
        }
    }

    // 5. PerUserInstall
    for sec in collect_refs("PerUserInstall") {
        let mut per_user: PERUSERSECTIONW = unsafe { std::mem::zeroed() };
        let fill_w = |dst: &mut [u16], key: &str| {
            if let Some(val) = doc.get_line_text(&sec, key) {
                let w: Vec<u16> = val.encode_utf16().collect();
                let n = w.len().min(dst.len().saturating_sub(1));
                dst[..n].copy_from_slice(&w[..n]);
                dst[n] = 0;
            }
        };
        fill_w(&mut per_user.szDispName, "DisplayName");
        fill_w(&mut per_user.szVersion, "Version");
        fill_w(&mut per_user.szCompID, "ComponentID");
        fill_w(&mut per_user.szGUID, "GUID");
        fill_w(&mut per_user.szLocale, "Locale");
        fill_w(&mut per_user.szStub, "StubPath");
        if let Some(inst) = doc.get_line_text(&sec, "IsInstalled") {
            per_user.dwIsInstalled = parse_inf_u32(&inst).unwrap_or(0);
        }
        let hr = unsafe { SetPerUserSecValuesW(&mut per_user) };
        if hr < 0 {
            return hr;
        }
    }

    // 6. RunPostSetupCommands
    for sec in collect_refs("RunPostSetupCommands") {
        if let Some(cmd_lines) = doc.section_lines(&sec) {
            for cl in cmd_lines {
                let cmd = doc.expand(&cl.raw_value);
                if !cmd.is_empty() {
                    let hr = launch_exe_impl(&cmd, Some(working_dir), std::ptr::null_mut());
                    if hr < 0 {
                        return E_FAIL;
                    }
                }
            }
        }
    }

    // 7. DelDirs
    for sec in collect_refs("DelDirs") {
        if let Some(dir_lines) = doc.section_lines(&sec) {
            for dl in dir_lines {
                let dir = doc.expand(&dl.raw_value);
                if !dir.is_empty() {
                    let dw = to_wide_z(&dir);
                    if unsafe { DelNodeW(dw.as_ptr(), ADN_DEL_IF_EMPTY) } != S_OK {
                        return E_FAIL;
                    }
                }
            }
        }
    }

    S_OK
}

fn resolve_inf_path_and_workdir(
    inf_filename: &str,
    working_dir: Option<&str>,
    rsc_inf_mode: bool,
) -> (String, String) {
    if rsc_inf_mode {
        let wd = working_dir
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if let Some(pos) = inf_filename.rfind(['\\', '/']) {
                    inf_filename[..pos].to_string()
                } else {
                    crate::path::cwd()
                }
            });
        return (inf_filename.to_string(), wd);
    }
    if let Some(pos) = inf_filename.rfind(['\\', '/']) {
        let dir = inf_filename[..pos].to_string();
        return (inf_filename.to_string(), dir);
    }
    if let Some(wd) = working_dir.filter(|s| !s.is_empty()) {
        return (join_win_path(wd, inf_filename), wd.to_string());
    }
    let cwd = crate::path::cwd();
    let in_cwd = join_win_path(&cwd, inf_filename);
    if crate::path::to_host(&in_cwd).is_some_and(|p| p.exists()) {
        return (in_cwd, cwd);
    }
    let inf_dir = join_win_path(&windows_dir_string(), "INF");
    (join_win_path(&inf_dir, inf_filename), inf_dir)
}

fn install_inf_file(
    inf_filename: &str,
    install_section: Option<&str>,
    working_dir: Option<&str>,
    flags: DWORD,
) -> HRESULT {
    let sec = install_section
        .filter(|s| !s.is_empty())
        .unwrap_or("DefaultInstall");
    let (inf_path, wd) =
        resolve_inf_path_and_workdir(inf_filename, working_dir, (flags & RSC_FLAG_INF) != 0);
    let mut doc = match InfDocument::from_win_path(&inf_path) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    // Verify it looks like an INF (must have at least one parsed section).
    if doc.sections.is_empty() {
        return SPAPI_E_SECTION_NOT_FOUND;
    }
    doc.set_ldids(Some(sec), Some(&wd));
    execute_inf_section(&doc, sec, &wd)
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenINFEngineW(
    pszInfFilename: LPCWSTR,
    pszInstallSection: LPCWSTR,
    _dwFlags: DWORD,
    phInf: *mut HANDLE,
    _pvReserved: LPVOID,
) -> HRESULT {
    if pszInfFilename.is_null() || phInf.is_null() {
        return E_INVALIDARG;
    }
    let filename = from_wide(pszInfFilename);
    if filename.is_empty() {
        return hresult_from_win32(ERROR_FILE_NOT_FOUND);
    }
    let install_sec = if pszInstallSection.is_null() {
        None
    } else {
        Some(from_wide(pszInstallSection))
    };
    let mut doc = match InfDocument::from_win_path(&filename) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    doc.set_ldids(install_sec.as_deref(), None);

    let id = NEXT_HINF.fetch_add(1, Ordering::Relaxed);
    inf_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, doc);
    std::ptr::write_unaligned(phInf, id as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn OpenINFEngineA(
    pszInfFilename: LPCSTR,
    pszInstallSection: LPCSTR,
    dwFlags: DWORD,
    phInf: *mut HANDLE,
    pvReserved: LPVOID,
) -> HRESULT {
    if pszInfFilename.is_null() || phInf.is_null() {
        return E_INVALIDARG;
    }
    let f_w = to_wide_z(&from_ansi(pszInfFilename));
    let s_w = if pszInstallSection.is_null() {
        None
    } else {
        Some(to_wide_z(&from_ansi(pszInstallSection)))
    };
    OpenINFEngineW(
        f_w.as_ptr(),
        s_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dwFlags,
        phInf,
        pvReserved,
    )
}

pub unsafe extern "win64" fn CloseINFEngine(hInf: HANDLE) -> HRESULT {
    if hInf.is_null() || hInf == INVALID_HANDLE_VALUE {
        return E_INVALIDARG;
    }
    let id = hInf as usize;
    let removed = inf_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
        .is_some();
    if removed { S_OK } else { E_INVALIDARG }
}

pub unsafe extern "win64" fn TranslateInfStringW(
    pszInfFilename: LPCWSTR,
    pszInstallSection: LPCWSTR,
    pszTranslateSection: LPCWSTR,
    pszTranslateKey: LPCWSTR,
    pszBuffer: LPWSTR,
    dwBufferSize: DWORD,
    pdwRequiredSize: *mut DWORD,
    _pvReserved: LPVOID,
) -> HRESULT {
    if pszInfFilename.is_null()
        || pszTranslateSection.is_null()
        || pszTranslateKey.is_null()
        || pdwRequiredSize.is_null()
    {
        return E_INVALIDARG;
    }
    let filename = from_wide(pszInfFilename);
    let install_sec = if pszInstallSection.is_null() {
        None
    } else {
        Some(from_wide(pszInstallSection))
    };
    let section = from_wide(pszTranslateSection);
    let key = from_wide(pszTranslateKey);

    let mut doc = match InfDocument::from_win_path(&filename) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    doc.set_ldids(install_sec.as_deref(), None);

    let Some(translated) = doc.get_line_text(&section, &key) else {
        return SPAPI_E_LINE_NOT_FOUND;
    };
    write_wide_exact_or_size(&translated, pszBuffer, dwBufferSize, pdwRequiredSize)
}

pub unsafe extern "win64" fn TranslateInfStringA(
    pszInfFilename: LPCSTR,
    pszInstallSection: LPCSTR,
    pszTranslateSection: LPCSTR,
    pszTranslateKey: LPCSTR,
    pszBuffer: LPSTR,
    dwBufferSize: DWORD,
    pdwRequiredSize: *mut DWORD,
    _pvReserved: LPVOID,
) -> HRESULT {
    if pszInfFilename.is_null()
        || pszTranslateSection.is_null()
        || pszTranslateKey.is_null()
        || pdwRequiredSize.is_null()
    {
        return E_INVALIDARG;
    }
    let filename = from_ansi(pszInfFilename);
    let install_sec = if pszInstallSection.is_null() {
        None
    } else {
        Some(from_ansi(pszInstallSection))
    };
    let section = from_ansi(pszTranslateSection);
    let key = from_ansi(pszTranslateKey);

    let mut doc = match InfDocument::from_win_path(&filename) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    doc.set_ldids(install_sec.as_deref(), None);

    let Some(translated) = doc.get_line_text(&section, &key) else {
        return SPAPI_E_LINE_NOT_FOUND;
    };
    write_ansi_exact_or_size(&translated, pszBuffer, dwBufferSize, pdwRequiredSize)
}

pub unsafe extern "win64" fn TranslateInfStringExW(
    hInf: HANDLE,
    pszInfFilename: LPCWSTR,
    pszTranslateSection: LPCWSTR,
    pszTranslateKey: LPCWSTR,
    pszBuffer: LPWSTR,
    dwBufferSize: DWORD,
    pdwRequiredSize: *mut DWORD,
    _pvReserved: LPVOID,
) -> HRESULT {
    if hInf.is_null()
        || pszInfFilename.is_null()
        || pszTranslateSection.is_null()
        || pszTranslateKey.is_null()
    {
        return E_INVALIDARG;
    }
    let section = from_wide(pszTranslateSection);
    let key = from_wide(pszTranslateKey);
    let translated = {
        let table = inf_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = table.get(&(hInf as usize)) else {
            return E_INVALIDARG;
        };
        doc.get_line_text(&section, &key)
    };
    let Some(translated) = translated else {
        return SPAPI_E_LINE_NOT_FOUND;
    };
    write_wide_exact_or_size(&translated, pszBuffer, dwBufferSize, pdwRequiredSize)
}

pub unsafe extern "win64" fn TranslateInfStringExA(
    hInf: HANDLE,
    pszInfFilename: LPCSTR,
    pszTranslateSection: LPCSTR,
    pszTranslateKey: LPCSTR,
    pszBuffer: LPSTR,
    dwBufferSize: DWORD,
    pdwRequiredSize: *mut DWORD,
    _pvReserved: LPVOID,
) -> HRESULT {
    if hInf.is_null()
        || pszInfFilename.is_null()
        || pszTranslateSection.is_null()
        || pszTranslateKey.is_null()
        || pdwRequiredSize.is_null()
    {
        return E_INVALIDARG;
    }
    let section = from_ansi(pszTranslateSection);
    let key = from_ansi(pszTranslateKey);
    let translated = {
        let table = inf_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = table.get(&(hInf as usize)) else {
            return E_INVALIDARG;
        };
        doc.get_line_text(&section, &key)
    };
    let Some(translated) = translated else {
        return SPAPI_E_LINE_NOT_FOUND;
    };
    write_ansi_exact_or_size(&translated, pszBuffer, dwBufferSize, pdwRequiredSize)
}

pub unsafe extern "win64" fn GetVersionFromFileExW(
    lpszFilename: LPCWSTR,
    pdwMSVer: *mut DWORD,
    pdwLSVer: *mut DWORD,
    bVersion: BOOL,
) -> HRESULT {
    if !pdwMSVer.is_null() {
        std::ptr::write_unaligned(pdwMSVer, 0);
    }
    if !pdwLSVer.is_null() {
        std::ptr::write_unaligned(pdwLSVer, 0);
    }
    if lpszFilename.is_null() {
        return S_OK;
    }
    let mut handle = 0u32;
    let info_size = version::GetFileVersionInfoSizeW(lpszFilename, &mut handle);
    if info_size == 0 {
        return S_OK;
    }
    let mut buf = vec![0u8; info_size as usize];
    if version::GetFileVersionInfoW(lpszFilename, handle, info_size, buf.as_mut_ptr()) == FALSE {
        return S_OK;
    }
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0u32;
    if bVersion != FALSE {
        let sub = to_wide_z("\\");
        if version::VerQueryValueW(buf.as_ptr(), sub.as_ptr(), &mut out_ptr, &mut out_len) != FALSE
            && !out_ptr.is_null()
            && out_len >= 16
        {
            // VS_FIXEDFILEINFO: dwSignature (0), dwStrucVersion (4), dwFileVersionMS (8), dwFileVersionLS (12)
            let ms = std::ptr::read_unaligned(out_ptr.add(8) as *const u32);
            let ls = std::ptr::read_unaligned(out_ptr.add(12) as *const u32);
            if !pdwMSVer.is_null() {
                std::ptr::write_unaligned(pdwMSVer, ms);
            }
            if !pdwLSVer.is_null() {
                std::ptr::write_unaligned(pdwLSVer, ls);
            }
        }
    } else {
        let sub = to_wide_z("\\VarFileInfo\\Translation");
        if version::VerQueryValueW(buf.as_ptr(), sub.as_ptr(), &mut out_ptr, &mut out_len) != FALSE
            && !out_ptr.is_null()
            && out_len >= 4
        {
            let lang = std::ptr::read_unaligned(out_ptr as *const u16) as u32;
            let cp = std::ptr::read_unaligned(out_ptr.add(2) as *const u16) as u32;
            if !pdwMSVer.is_null() {
                std::ptr::write_unaligned(pdwMSVer, lang);
            }
            if !pdwLSVer.is_null() {
                std::ptr::write_unaligned(pdwLSVer, cp);
            }
        }
    }
    S_OK
}

pub unsafe extern "win64" fn GetVersionFromFileExA(
    lpszFilename: LPCSTR,
    pdwMSVer: *mut DWORD,
    pdwLSVer: *mut DWORD,
    bVersion: BOOL,
) -> HRESULT {
    if lpszFilename.is_null() {
        return GetVersionFromFileExW(std::ptr::null(), pdwMSVer, pdwLSVer, bVersion);
    }
    let w = to_wide_z(&from_ansi(lpszFilename));
    GetVersionFromFileExW(w.as_ptr(), pdwMSVer, pdwLSVer, bVersion)
}

pub unsafe extern "win64" fn GetVersionFromFileW(
    lpszFilename: LPCWSTR,
    pdwMSVer: *mut DWORD,
    pdwLSVer: *mut DWORD,
    bVersion: BOOL,
) -> HRESULT {
    GetVersionFromFileExW(lpszFilename, pdwMSVer, pdwLSVer, bVersion)
}

pub unsafe extern "win64" fn GetVersionFromFileA(
    lpszFilename: LPCSTR,
    pdwMSVer: *mut DWORD,
    pdwLSVer: *mut DWORD,
    bVersion: BOOL,
) -> HRESULT {
    GetVersionFromFileExA(lpszFilename, pdwMSVer, pdwLSVer, bVersion)
}

fn make_writable(p: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(p) {
        if !meta.file_type().is_symlink() {
            let mut perms = meta.permissions();
            let mode = perms.mode();
            if (mode & 0o200) == 0 {
                perms.set_mode(mode | 0o200);
                let _ = std::fs::set_permissions(p, perms);
            }
        }
    }
}

fn delnode_recursive(path: &Path, flags: DWORD, is_root: bool) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        if (flags & ADN_DEL_IF_EMPTY) != 0 {
            make_writable(path);
            return std::fs::remove_dir(path).is_ok();
        }
        make_writable(path);
        let Ok(entries) = std::fs::read_dir(path) else {
            return false;
        };
        let mut all_ok = true;
        for entry in entries.flatten() {
            let ep = entry.path();
            let is_sub_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            if is_sub_dir && (flags & ADN_DONT_DEL_SUBDIRS) != 0 {
                continue;
            }
            if !delnode_recursive(&ep, flags, false) {
                all_ok = false;
            }
        }
        if is_root && (flags & ADN_DONT_DEL_DIR) != 0 {
            return all_ok;
        }
        if (flags & ADN_DONT_DEL_SUBDIRS) != 0 {
            // Only remove top dir if empty when subdirs were skipped.
            let _ = std::fs::remove_dir(path);
            return all_ok;
        }
        all_ok && std::fs::remove_dir(path).is_ok()
    } else {
        make_writable(path);
        std::fs::remove_file(path).is_ok()
    }
}

fn is_protected_system_path(win_path: &str) -> bool {
    let norm = win_path
        .trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_uppercase();
    norm.is_empty()
        || norm.len() <= 2
        || norm == "C:\\WINDOWS"
        || norm == "C:\\WINDOWS\\SYSTEM32"
        || norm == "C:\\WINDOWS\\SYSWOW64"
}

pub unsafe extern "win64" fn DelNodeW(pszFileOrDirName: LPCWSTR, dwFlags: DWORD) -> HRESULT {
    if pszFileOrDirName.is_null() {
        return E_FAIL;
    }
    let name = from_wide(pszFileOrDirName);
    if name.is_empty() || is_protected_system_path(&name) {
        return E_FAIL;
    }
    if name.starts_with("\\\\") && (dwFlags & ADN_DEL_UNC_PATHS) == 0 {
        return E_FAIL;
    }
    let Some(host) = crate::path::to_host(&name) else {
        return E_FAIL;
    };
    if host == Path::new("/") || crate::path::is_protected_host_write(&host) {
        return E_FAIL;
    }
    if delnode_recursive(&host, dwFlags, true) {
        S_OK
    } else {
        E_FAIL
    }
}

pub unsafe extern "win64" fn DelNodeA(pszFileOrDirName: LPCSTR, dwFlags: DWORD) -> HRESULT {
    if pszFileOrDirName.is_null() {
        return E_FAIL;
    }
    let w = to_wide_z(&from_ansi(pszFileOrDirName));
    DelNodeW(w.as_ptr(), dwFlags)
}

pub unsafe extern "win64" fn DelNodeRunDLL32W(
    _hWnd: HWND,
    _hInst: HINSTANCE,
    cmdline: LPWSTR,
    _show: INT,
) -> HRESULT {
    if cmdline.is_null() {
        return E_FAIL;
    }
    let line = from_wide(cmdline);
    let params = split_params(&line, ',', true);
    let Some(Some(target)) = params.first() else {
        return E_FAIL;
    };
    let flags = params
        .get(1)
        .and_then(|o| o.as_deref())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let target_w = to_wide_z(target);
    DelNodeW(target_w.as_ptr(), flags)
}

pub unsafe extern "win64" fn DelNodeRunDLL32A(
    hWnd: HWND,
    hInst: HINSTANCE,
    cmdline: LPSTR,
    show: INT,
) -> HRESULT {
    if cmdline.is_null() {
        return E_FAIL;
    }
    let mut w = to_wide_z(&from_ansi(cmdline));
    DelNodeRunDLL32W(hWnd, hInst, w.as_mut_ptr(), show)
}

pub unsafe extern "win64" fn AddDelBackupEntryW(
    lpcszFileList: LPCWSTR,
    lpcszBackupDir: LPCWSTR,
    lpcszBaseName: LPCWSTR,
    dwFlags: DWORD,
) -> HRESULT {
    let files = read_double_nul_wide(lpcszFileList);
    if files.is_empty() || lpcszBaseName.is_null() {
        return S_OK;
    }
    let base_name = from_wide(lpcszBaseName);
    if base_name.is_empty() {
        return S_OK;
    }
    if (dwFlags & (AADBE_ADD_ENTRY | AADBE_DEL_ENTRY)) == 0 {
        return S_OK;
    }
    let dir = if lpcszBackupDir.is_null() {
        windows_dir_string()
    } else {
        let d = from_wide(lpcszBackupDir);
        if d.is_empty() {
            windows_dir_string()
        } else {
            d
        }
    };
    let Some(dir_host) = crate::path::to_host(&dir) else {
        return S_OK;
    };
    if !dir_host.is_dir() {
        return S_OK;
    }
    let ini_win = join_win_path(&dir, &format!("{base_name}.ini"));
    let Some(ini_host) = crate::path::to_host(&ini_win) else {
        return S_OK;
    };
    let ini_w = to_wide_z(&ini_win);
    k32_file::SetFileAttributesW(ini_w.as_ptr(), FILE_ATTRIBUTE_NORMAL);
    make_writable(&ini_host);

    let val = if (dwFlags & AADBE_ADD_ENTRY) != 0 {
        Some("-1,0,0,0,0,0,-1")
    } else {
        None
    };
    for entry in &files {
        let _ = ini_set_key(&ini_host, "backup", entry, val);
    }
    k32_file::SetFileAttributesW(ini_w.as_ptr(), FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN);
    S_OK
}

pub unsafe extern "win64" fn AddDelBackupEntryA(
    lpcszFileList: LPCSTR,
    lpcszBackupDir: LPCSTR,
    lpcszBaseName: LPCSTR,
    dwFlags: DWORD,
) -> HRESULT {
    let files = read_double_nul_ansi(lpcszFileList);
    if files.is_empty() || lpcszBaseName.is_null() {
        return S_OK;
    }
    let mut wide_list = Vec::<u16>::new();
    for f in &files {
        wide_list.extend(f.encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0);

    let dir_w = if lpcszBackupDir.is_null() {
        None
    } else {
        Some(to_wide_z(&from_ansi(lpcszBackupDir)))
    };
    let base_w = to_wide_z(&from_ansi(lpcszBaseName));
    AddDelBackupEntryW(
        wide_list.as_ptr(),
        dir_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        base_w.as_ptr(),
        dwFlags,
    )
}

pub unsafe extern "win64" fn FileSaveMarkNotExistW(
    pszFileList: LPWSTR,
    pszDir: LPWSTR,
    pszBaseName: LPWSTR,
) -> HRESULT {
    AddDelBackupEntryW(pszFileList, pszDir, pszBaseName, AADBE_DEL_ENTRY)
}

pub unsafe extern "win64" fn FileSaveMarkNotExistA(
    pszFileList: LPSTR,
    pszDir: LPSTR,
    pszBaseName: LPSTR,
) -> HRESULT {
    AddDelBackupEntryA(pszFileList, pszDir, pszBaseName, AADBE_DEL_ENTRY)
}

pub unsafe extern "win64" fn FileSaveRestoreW(
    _hDlg: HWND,
    pszFileList: LPWSTR,
    pszDir: LPWSTR,
    pszBaseName: LPWSTR,
    dwFlags: DWORD,
) -> HRESULT {
    if pszBaseName.is_null() {
        return E_INVALIDARG;
    }
    let base = from_wide(pszBaseName);
    if base.is_empty() {
        return E_INVALIDARG;
    }
    let dir = if pszDir.is_null() {
        windows_dir_string()
    } else {
        let d = from_wide(pszDir);
        if d.is_empty() { windows_dir_string() } else { d }
    };
    let Some(dir_host) = crate::path::to_host(&dir) else {
        return E_FAIL;
    };
    if !dir_host.is_dir() && std::fs::create_dir_all(&dir_host).is_err() {
        return E_FAIL;
    }
    let ini_host = dir_host.join(format!("{base}.ini"));
    let files = read_double_nul_wide(pszFileList);

    if (dwFlags & AFSR_RESTORE) == 0 {
        // Save mode: back up existing files into `<dir>\<base>_<idx>.bak` and record in INI.
        make_writable(&ini_host);
        for (idx, win_file) in files.iter().enumerate() {
            if let Some(src_host) = crate::path::to_host(win_file) {
                if src_host.is_file() {
                    let bak_name = format!("{base}_{idx}.bak");
                    let bak_host = dir_host.join(&bak_name);
                    if std::fs::copy(&src_host, &bak_host).is_err() {
                        return E_FAIL;
                    }
                    let _ = ini_set_key(&ini_host, "files", win_file, Some(&bak_name));
                }
            }
        }
        S_OK
    } else {
        // Restore mode: restore matching (or all, if pszFileList is NULL) files from INI.
        if !ini_host.is_file() {
            return E_FAIL;
        }
        let sections = read_ini_sections(&ini_host);
        let Some((_, entries)) = sections.iter().find(|(n, _)| n.eq_ignore_ascii_case("files")) else {
            return S_OK;
        };
        for (orig_win, bak_name) in entries {
            if !files.is_empty() && !files.iter().any(|f| f.eq_ignore_ascii_case(orig_win)) {
                continue;
            }
            let bak_host = dir_host.join(bak_name);
            if bak_host.is_file() {
                if let Some(dst_host) = crate::path::to_host(orig_win) {
                    if let Some(parent) = dst_host.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    make_writable(&dst_host);
                    if std::fs::copy(&bak_host, &dst_host).is_err() {
                        return E_FAIL;
                    }
                }
            }
        }
        S_OK
    }
}

pub unsafe extern "win64" fn FileSaveRestoreA(
    hDlg: HWND,
    pszFileList: LPSTR,
    pszDir: LPSTR,
    pszBaseName: LPSTR,
    dwFlags: DWORD,
) -> HRESULT {
    let files = read_double_nul_ansi(pszFileList);
    let mut wide_list = Vec::<u16>::new();
    for f in &files {
        wide_list.extend(f.encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0);

    let mut dir_w = if pszDir.is_null() {
        None
    } else {
        Some(to_wide_z(&from_ansi(pszDir)))
    };
    let mut base_w = if pszBaseName.is_null() {
        None
    } else {
        Some(to_wide_z(&from_ansi(pszBaseName)))
    };
    FileSaveRestoreW(
        hDlg,
        if pszFileList.is_null() {
            std::ptr::null_mut()
        } else {
            wide_list.as_mut_ptr()
        },
        dir_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        base_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        dwFlags,
    )
}

pub unsafe extern "win64" fn FileSaveRestoreOnINFW(
    hWnd: HWND,
    _pszTitle: LPCWSTR,
    pszINF: LPCWSTR,
    pszSection: LPCWSTR,
    pszBackupDir: LPCWSTR,
    pszBaseBackupFile: LPCWSTR,
    dwFlags: DWORD,
) -> HRESULT {
    if pszINF.is_null() || pszBaseBackupFile.is_null() {
        return E_INVALIDARG;
    }
    let inf = from_wide(pszINF);
    let sec = if pszSection.is_null() {
        "DefaultInstall".to_string()
    } else {
        let s = from_wide(pszSection);
        if s.is_empty() { "DefaultInstall".to_string() } else { s }
    };
    let mut doc = match InfDocument::from_win_path(&inf) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    doc.set_ldids(Some(&sec), None);

    let mut target_files = Vec::<String>::new();
    if let Some(lines) = doc.section_lines(&sec) {
        for l in lines {
            if l.key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("CopyFiles")) {
                for f in &l.fields {
                    let cf_sec = doc.expand(f);
                    let dest_dir = doc.dest_dir_for_section(&cf_sec);
                    if let Some(flines) = doc.section_lines(&cf_sec) {
                        for fl in flines {
                            let name = doc.expand(fl.fields.first().map(|s| s.as_str()).unwrap_or(""));
                            if !name.is_empty() {
                                target_files.push(join_win_path(&dest_dir, &name));
                            }
                        }
                    }
                }
            }
        }
    }
    let mut wide_list = Vec::<u16>::new();
    for f in &target_files {
        wide_list.extend(f.encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0);

    let mut dir_w = if pszBackupDir.is_null() {
        None
    } else {
        Some(to_wide_z(&from_wide(pszBackupDir)))
    };
    let mut base_w = to_wide_z(&from_wide(pszBaseBackupFile));
    FileSaveRestoreW(
        hWnd,
        if target_files.is_empty() && (dwFlags & AFSR_RESTORE) != 0 {
            std::ptr::null_mut()
        } else {
            wide_list.as_mut_ptr()
        },
        dir_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        base_w.as_mut_ptr(),
        dwFlags,
    )
}

pub unsafe extern "win64" fn FileSaveRestoreOnINFA(
    hWnd: HWND,
    pszTitle: LPCSTR,
    pszINF: LPCSTR,
    pszSection: LPCSTR,
    pszBackupDir: LPCSTR,
    pszBaseBackupFile: LPCSTR,
    dwFlags: DWORD,
) -> HRESULT {
    let title_w = (!pszTitle.is_null()).then(|| to_wide_z(&from_ansi(pszTitle)));
    let inf_w = (!pszINF.is_null()).then(|| to_wide_z(&from_ansi(pszINF)));
    let sec_w = (!pszSection.is_null()).then(|| to_wide_z(&from_ansi(pszSection)));
    let dir_w = (!pszBackupDir.is_null()).then(|| to_wide_z(&from_ansi(pszBackupDir)));
    let base_w = (!pszBaseBackupFile.is_null()).then(|| to_wide_z(&from_ansi(pszBaseBackupFile)));
    FileSaveRestoreOnINFW(
        hWnd,
        title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        inf_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        sec_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dir_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        base_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dwFlags,
    )
}

pub unsafe extern "win64" fn AdvInstallFileW(
    _hwnd: HWND,
    lpszSourceDir: LPCWSTR,
    lpszSourceFile: LPCWSTR,
    lpszDestDir: LPCWSTR,
    lpszDestFile: LPCWSTR,
    dwFlags: DWORD,
    _dwReserved: DWORD,
) -> HRESULT {
    if lpszSourceDir.is_null() || lpszSourceFile.is_null() || lpszDestDir.is_null() {
        return E_INVALIDARG;
    }
    let src_dir = from_wide(lpszSourceDir);
    let src_file = from_wide(lpszSourceFile);
    let dst_dir = from_wide(lpszDestDir);
    let dst_file = if lpszDestFile.is_null() {
        src_file.clone()
    } else {
        let df = from_wide(lpszDestFile);
        if df.is_empty() { src_file.clone() } else { df }
    };

    let src_win = join_win_path(&src_dir, &src_file);
    let dst_win = join_win_path(&dst_dir, &dst_file);
    let Some(src_host) = crate::path::to_host(&src_win) else {
        return hresult_from_win32(ERROR_FILE_NOT_FOUND);
    };
    let Some(dst_host) = crate::path::to_host(&dst_win) else {
        return hresult_from_win32(ERROR_PATH_NOT_FOUND);
    };
    if !src_host.is_file() {
        return hresult_from_win32(ERROR_FILE_NOT_FOUND);
    }

    let dst_exists = dst_host.exists();
    if (dwFlags & AIF_REPLACEONLY) != 0 && !dst_exists {
        return S_OK;
    }
    if (dwFlags & AIF_NOOVERWRITE) != 0 && dst_exists {
        return S_OK;
    }

    if dst_exists && (dwFlags & AIF_NOVERSIONCHECK) == 0 {
        let src_w = to_wide_z(&src_win);
        let dst_w = to_wide_z(&dst_win);
        let (mut s_ms, mut s_ls, mut d_ms, mut d_ls) = (0u32, 0u32, 0u32, 0u32);
        GetVersionFromFileW(src_w.as_ptr(), &mut s_ms, &mut s_ls, TRUE);
        GetVersionFromFileW(dst_w.as_ptr(), &mut d_ms, &mut d_ls, TRUE);
        let s_ver = ((s_ms as u64) << 32) | (s_ls as u64);
        let d_ver = ((d_ms as u64) << 32) | (d_ls as u64);
        if d_ver > 0 && s_ver > 0 && s_ver < d_ver {
            return S_OK;
        }
    }

    if let Some(parent) = dst_host.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return hresult_from_win32(crate::types::errno_to_win32(
                e.raw_os_error().unwrap_or(libc::EACCES),
            ));
        }
    }
    make_writable(&dst_host);
    match std::fs::copy(&src_host, &dst_host) {
        Ok(_) => S_OK,
        Err(e) => hresult_from_win32(crate::types::errno_to_win32(
            e.raw_os_error().unwrap_or(libc::EIO),
        )),
    }
}

pub unsafe extern "win64" fn AdvInstallFileA(
    hwnd: HWND,
    lpszSourceDir: LPCSTR,
    lpszSourceFile: LPCSTR,
    lpszDestDir: LPCSTR,
    lpszDestFile: LPCSTR,
    dwFlags: DWORD,
    dwReserved: DWORD,
) -> HRESULT {
    if lpszSourceDir.is_null() || lpszSourceFile.is_null() || lpszDestDir.is_null() {
        return E_INVALIDARG;
    }
    let sd_w = to_wide_z(&from_ansi(lpszSourceDir));
    let sf_w = to_wide_z(&from_ansi(lpszSourceFile));
    let dd_w = to_wide_z(&from_ansi(lpszDestDir));
    let df_w = (!lpszDestFile.is_null()).then(|| to_wide_z(&from_ansi(lpszDestFile)));
    AdvInstallFileW(
        hwnd,
        sd_w.as_ptr(),
        sf_w.as_ptr(),
        dd_w.as_ptr(),
        df_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dwFlags,
        dwReserved,
    )
}

unsafe fn free_cabinet_filelist(mut head: *mut cabinet::FILELIST) {
    while !head.is_null() {
        let node = std::ptr::read_unaligned(head);
        if !node.FileName.is_null() {
            crate::heap::free(node.FileName as *mut c_void);
        }
        crate::heap::free(head as *mut c_void);
        head = node.next;
    }
}

fn parse_extract_file_list(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim_matches(|c| c == ' ' || c == '\t' || c == ':');
    if trimmed.is_empty() {
        return None;
    }
    let mut items = Vec::new();
    for part in trimmed.split(':') {
        if part.is_empty() {
            return None;
        }
        items.push(part.to_string());
    }
    Some(items)
}

fn norm_cab_rel(s: &str) -> String {
    s.replace('/', "\\").trim_start_matches('\\').to_ascii_lowercase()
}

pub unsafe extern "win64" fn ExtractFilesA(
    CabName: LPCSTR,
    ExpandDir: LPCSTR,
    _Flags: DWORD,
    FileList: LPCSTR,
    _LReserved: LPVOID,
    _Reserved: DWORD,
) -> HRESULT {
    if CabName.is_null() || ExpandDir.is_null() {
        return E_INVALIDARG;
    }
    let cab_name = from_ansi(CabName);
    let expand_dir = from_ansi(ExpandDir);
    if cab_name.is_empty() || expand_dir.is_empty() {
        return E_INVALIDARG;
    }
    let Some(expand_host) = crate::path::to_host(&expand_dir) else {
        return hresult_from_win32(ERROR_PATH_NOT_FOUND);
    };
    if !expand_host.is_dir() {
        return hresult_from_win32(ERROR_PATH_NOT_FOUND);
    }

    let mut cab_z = cab_name.as_bytes().to_vec();
    cab_z.push(0);

    let filter = if FileList.is_null() {
        None
    } else {
        let raw = from_ansi(FileList);
        match parse_extract_file_list(&raw) {
            Some(v) => Some(v),
            None => return E_FAIL,
        }
    };

    if let Some(wanted) = filter {
        // Step 1: enumerate files inside the CAB to validate all requested entries exist.
        let mut list_sess: cabinet::SESSION = std::mem::zeroed();
        list_sess.Operation = EXTRACT_FILLFILELIST;
        let dest_bytes = expand_dir.as_bytes();
        let n = dest_bytes.len().min(list_sess.Destination.len() - 1);
        list_sess.Destination[..n].copy_from_slice(&dest_bytes[..n]);
        let hr = cabinet::Extract(&mut list_sess, cab_z.as_ptr());
        let mut cab_files = Vec::<String>::new();
        let mut cur = list_sess.FileList;
        while !cur.is_null() {
            let node = std::ptr::read_unaligned(cur);
            if !node.FileName.is_null() {
                cab_files.push(from_ansi(node.FileName));
            }
            cur = node.next;
        }
        free_cabinet_filelist(list_sess.FileList);
        if hr != S_OK {
            return E_FAIL;
        }

        // Validate all CAB paths before extracting to prevent path traversal out of ExpandDir.
        let sanitize_cab_rel = |raw: &str| -> Option<String> {
            let norm = raw.replace('\\', "/");
            let clean = norm.trim_start_matches('/');
            if clean.is_empty()
                || clean.split('/').any(|c| c == "..")
                || clean.as_bytes().get(1) == Some(&b':')
            {
                None
            } else {
                Some(clean.to_string())
            }
        };
        if cab_files.iter().any(|f| sanitize_cab_rel(f).is_none()) {
            return E_FAIL;
        }

        // Match every requested file against the CAB inventory.
        let mut matched_entries = Vec::<String>::new();
        for req in &wanted {
            let req_norm = norm_cab_rel(req);
            let Some(found) = cab_files.iter().find(|f| norm_cab_rel(f) == req_norm) else {
                return E_FAIL;
            };
            let Some(clean) = sanitize_cab_rel(found) else {
                return E_FAIL;
            };
            matched_entries.push(clean);
        }

        // Step 2: extract into a temporary staging folder inside ExpandDir, then move only matched files.
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_name = format!("_advpack_stage_{}_{}", std::process::id(), seq);
        let stage_win = join_win_path(&expand_dir, &stage_name);
        let stage_host = expand_host.join(&stage_name);
        if std::fs::create_dir_all(&stage_host).is_err() {
            return E_FAIL;
        }

        let mut ext_sess: cabinet::SESSION = std::mem::zeroed();
        ext_sess.Operation = EXTRACT_EXTRACTFILES;
        let sb = stage_win.as_bytes();
        let sn = sb.len().min(ext_sess.Destination.len() - 1);
        ext_sess.Destination[..sn].copy_from_slice(&sb[..sn]);
        let hr = cabinet::Extract(&mut ext_sess, cab_z.as_ptr());
        free_cabinet_filelist(ext_sess.FileList);

        let mut result = hr;
        if result == S_OK {
            for rel_clean in &matched_entries {
                let src_p = stage_host.join(rel_clean);
                let dst_p = expand_host.join(rel_clean);
                if let Some(parent) = dst_p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::rename(&src_p, &dst_p).is_err()
                    && std::fs::copy(&src_p, &dst_p).is_err()
                {
                    result = E_FAIL;
                    break;
                }
            }
        }
        let _ = std::fs::remove_dir_all(&stage_host);
        result
    } else {
        // Extract all files directly into ExpandDir.
        let mut sess: cabinet::SESSION = std::mem::zeroed();
        sess.Operation = EXTRACT_FILLFILELIST | EXTRACT_EXTRACTFILES;
        let db = expand_dir.as_bytes();
        let dn = db.len().min(sess.Destination.len() - 1);
        sess.Destination[..dn].copy_from_slice(&db[..dn]);
        let hr = cabinet::Extract(&mut sess, cab_z.as_ptr());
        free_cabinet_filelist(sess.FileList);
        hr
    }
}

pub unsafe extern "win64" fn ExtractFilesW(
    CabName: LPCWSTR,
    ExpandDir: LPCWSTR,
    Flags: DWORD,
    FileList: LPCWSTR,
    LReserved: LPVOID,
    Reserved: DWORD,
) -> HRESULT {
    let cab_a = (!CabName.is_null()).then(|| {
        let mut b = from_wide(CabName).into_bytes();
        b.push(0);
        b
    });
    let dir_a = (!ExpandDir.is_null()).then(|| {
        let mut b = from_wide(ExpandDir).into_bytes();
        b.push(0);
        b
    });
    let list_a = (!FileList.is_null()).then(|| {
        let mut b = from_wide(FileList).into_bytes();
        b.push(0);
        b
    });
    ExtractFilesA(
        cab_a.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dir_a.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        Flags,
        list_a.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        LReserved,
        Reserved,
    )
}

pub unsafe extern "win64" fn IsNTAdmin(_reserved: DWORD, _pReserved: *mut DWORD) -> BOOL {
    let nt_auth: [u8; 6] = [0, 0, 0, 0, 0, 5]; // SECURITY_NT_AUTHORITY
    let mut admin_sid: *mut c_void = std::ptr::null_mut();
    if advapi32::AllocateAndInitializeSid(
        nt_auth.as_ptr(),
        2,
        32,  // SECURITY_BUILTIN_DOMAIN_RID
        544, // DOMAIN_ALIAS_RID_ADMINS
        0,
        0,
        0,
        0,
        0,
        0,
        &mut admin_sid,
    ) == FALSE
        || admin_sid.is_null()
    {
        return FALSE;
    }
    let mut is_member: BOOL = FALSE;
    let ok = advapi32::CheckTokenMembership(std::ptr::null_mut(), admin_sid, &mut is_member);
    advapi32::FreeSid(admin_sid);
    if ok != FALSE { is_member } else { FALSE }
}

pub unsafe extern "win64" fn NeedRebootInit() -> DWORD {
    REBOOT_COUNTER.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn NeedReboot(dwRebootCheck: DWORD) -> BOOL {
    if REBOOT_COUNTER.load(Ordering::Acquire) != dwRebootCheck {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn RebootCheckOnInstallW(
    _hWnd: HWND,
    pszINF: LPCWSTR,
    pszSec: LPCWSTR,
    _dwReserved: DWORD,
) -> HRESULT {
    if pszINF.is_null() {
        return E_INVALIDARG;
    }
    let inf = from_wide(pszINF);
    let _sec = if pszSec.is_null() {
        "DefaultInstall".to_string()
    } else {
        from_wide(pszSec)
    };
    match InfDocument::from_win_path(&inf) {
        Ok(_) => S_FALSE, // Valid INF, no reboot required on macOS/iOS host.
        Err(e) => hresult_from_win32(e),
    }
}

pub unsafe extern "win64" fn RebootCheckOnInstallA(
    hWnd: HWND,
    pszINF: LPCSTR,
    pszSec: LPCSTR,
    dwReserved: DWORD,
) -> HRESULT {
    if pszINF.is_null() || pszSec.is_null() {
        return E_INVALIDARG;
    }
    let inf_w = to_wide_z(&from_ansi(pszINF));
    let sec_w = to_wide_z(&from_ansi(pszSec));
    RebootCheckOnInstallW(hWnd, inf_w.as_ptr(), sec_w.as_ptr(), dwReserved)
}

pub unsafe extern "win64" fn RegisterOCX(
    _hWnd: HWND,
    _hInst: HINSTANCE,
    cmdline: LPCSTR,
    _show: INT,
) -> HRESULT {
    if cmdline.is_null() {
        return E_FAIL;
    }
    let line = from_ansi(cmdline);
    let params = split_params(&line, ',', true);
    let Some(Some(ocx)) = params.first() else {
        return E_FAIL;
    };
    let flags = params.get(1).and_then(|o| o.as_deref());
    let param = params.get(2).and_then(|o| o.as_deref());

    let ocx_w = to_wide_z(ocx);
    let hm = k32_module::LoadLibraryExW(
        ocx_w.as_ptr(),
        std::ptr::null_mut(),
        LOAD_WITH_ALTERED_SEARCH_PATH,
    );
    if hm.is_null() {
        return E_FAIL;
    }
    let hr = do_ocx_reg_impl(hm, true, flags, param);
    k32_module::FreeLibrary(hm);
    hr
}

pub unsafe extern "win64" fn SetPerUserSecValuesW(pPerUser: *const PERUSERSECTIONW) -> HRESULT {
    if pPerUser.is_null() {
        return S_OK;
    }
    let pu = std::ptr::read_unaligned(pPerUser);
    let guid_s = fixed_wide_to_string(&pu.szGUID);
    if guid_s.is_empty() {
        return S_OK;
    }

    let setup_w = to_wide_z(ACTIVE_SETUP_KEY);
    let mut h_setup: HANDLE = std::ptr::null_mut();
    if advapi32::RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        setup_w.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_WRITE,
        std::ptr::null_mut(),
        &mut h_setup,
        std::ptr::null_mut(),
    ) != ERROR_SUCCESS
        || h_setup.is_null()
    {
        return E_FAIL;
    }

    let guid_w = to_wide_z(&guid_s);
    let mut h_guid: HANDLE = std::ptr::null_mut();
    if advapi32::RegCreateKeyExW(
        h_setup,
        guid_w.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_ALL_ACCESS,
        std::ptr::null_mut(),
        &mut h_guid,
        std::ptr::null_mut(),
    ) != ERROR_SUCCESS
        || h_guid.is_null()
    {
        advapi32::RegCloseKey(h_setup);
        return E_FAIL;
    }

    let write_sz = |h: HANDLE, name: Option<&str>, val: &str| {
        if val.is_empty() {
            return;
        }
        let name_w = name.map(to_wide_z);
        let wide = to_wide_z(val);
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        advapi32::RegSetValueExW(
            h,
            name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
    };

    write_sz(h_guid, Some("StubPath"), &fixed_wide_to_string(&pu.szStub));
    write_sz(h_guid, Some("Version"), &fixed_wide_to_string(&pu.szVersion));
    write_sz(h_guid, Some("Locale"), &fixed_wide_to_string(&pu.szLocale));
    write_sz(h_guid, Some("ComponentID"), &fixed_wide_to_string(&pu.szCompID));
    write_sz(h_guid, None, &fixed_wide_to_string(&pu.szDispName));

    let inst_w = to_wide_z("IsInstalled");
    let inst_bytes = pu.dwIsInstalled.to_le_bytes();
    advapi32::RegSetValueExW(
        h_guid,
        inst_w.as_ptr(),
        0,
        REG_DWORD,
        inst_bytes.as_ptr(),
        4,
    );

    advapi32::RegCloseKey(h_guid);
    advapi32::RegCloseKey(h_setup);
    S_OK
}

pub unsafe extern "win64" fn SetPerUserSecValuesA(pPerUser: *const PERUSERSECTIONA) -> HRESULT {
    if pPerUser.is_null() {
        return E_INVALIDARG;
    }
    let pa = std::ptr::read_unaligned(pPerUser);
    let mut pw: PERUSERSECTIONW = std::mem::zeroed();
    let copy_a_to_w = |src: &[u8], dst: &mut [u16]| {
        let s = fixed_ansi_to_string(src);
        let w: Vec<u16> = s.encode_utf16().collect();
        let n = w.len().min(dst.len().saturating_sub(1));
        dst[..n].copy_from_slice(&w[..n]);
        dst[n] = 0;
    };
    copy_a_to_w(&pa.szGUID, &mut pw.szGUID);
    copy_a_to_w(&pa.szDispName, &mut pw.szDispName);
    copy_a_to_w(&pa.szLocale, &mut pw.szLocale);
    copy_a_to_w(&pa.szStub, &mut pw.szStub);
    copy_a_to_w(&pa.szVersion, &mut pw.szVersion);
    copy_a_to_w(&pa.szCompID, &mut pw.szCompID);
    pw.dwIsInstalled = pa.dwIsInstalled;
    pw.bRollback = pa.bRollback;
    SetPerUserSecValuesW(&pw)
}

pub unsafe extern "win64" fn UserInstStubWrapperW(
    _hWnd: HWND,
    _hInstance: HINSTANCE,
    pszParms: LPWSTR,
    _nShow: INT,
) -> HRESULT {
    if pszParms.is_null() {
        return E_INVALIDARG;
    }
    let parms = from_wide(pszParms);
    if parms.is_empty() {
        return E_INVALIDARG;
    }
    let setup_w = to_wide_z(ACTIVE_SETUP_KEY);
    let mut h_setup: HANDLE = std::ptr::null_mut();
    if advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, setup_w.as_ptr(), 0, KEY_READ, &mut h_setup)
        != ERROR_SUCCESS
        || h_setup.is_null()
    {
        return E_FAIL;
    }
    let guid_w = to_wide_z(&parms);
    let mut h_guid: HANDLE = std::ptr::null_mut();
    if advapi32::RegOpenKeyExW(h_setup, guid_w.as_ptr(), 0, KEY_READ, &mut h_guid) != ERROR_SUCCESS
        || h_guid.is_null()
    {
        advapi32::RegCloseKey(h_setup);
        return E_FAIL;
    }

    let val_w = to_wide_z("RealStubPath");
    let mut buf = [0u16; MAX_PATH_LEN];
    let mut cb = (buf.len() * 2) as u32;
    let rc = advapi32::RegQueryValueExW(
        h_guid,
        val_w.as_ptr(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        buf.as_mut_ptr() as *mut u8,
        &mut cb,
    );
    advapi32::RegCloseKey(h_guid);
    advapi32::RegCloseKey(h_setup);

    if rc != ERROR_SUCCESS || cb < 2 {
        return S_OK;
    }
    let stub = fixed_wide_to_string(&buf[..(cb as usize / 2).min(buf.len())]);
    if stub.is_empty() {
        return S_OK;
    }
    launch_exe_impl(&stub, None, std::ptr::null_mut())
}

pub unsafe extern "win64" fn UserInstStubWrapperA(
    hWnd: HWND,
    hInstance: HINSTANCE,
    pszParms: LPSTR,
    nShow: INT,
) -> HRESULT {
    if pszParms.is_null() {
        return E_INVALIDARG;
    }
    let mut w = to_wide_z(&from_ansi(pszParms));
    UserInstStubWrapperW(hWnd, hInstance, w.as_mut_ptr(), nShow)
}

pub unsafe extern "win64" fn UserUnInstStubWrapperW(
    _hWnd: HWND,
    _hInstance: HINSTANCE,
    pszParms: LPWSTR,
    _nShow: INT,
) -> HRESULT {
    if pszParms.is_null() {
        return E_INVALIDARG;
    }
    let parms = from_wide(pszParms);
    if parms.is_empty() {
        return E_INVALIDARG;
    }
    let sub = format!("{ACTIVE_SETUP_KEY}\\{parms}");
    let sub_w = to_wide_z(&sub);
    let rc = advapi32::RegDeleteTreeW(HKEY_CURRENT_USER, sub_w.as_ptr());
    if rc == ERROR_SUCCESS { S_OK } else { E_FAIL }
}

pub unsafe extern "win64" fn UserUnInstStubWrapperA(
    hWnd: HWND,
    hInstance: HINSTANCE,
    pszParms: LPSTR,
    nShow: INT,
) -> HRESULT {
    if pszParms.is_null() {
        return E_INVALIDARG;
    }
    let mut w = to_wide_z(&from_ansi(pszParms));
    UserUnInstStubWrapperW(hWnd, hInstance, w.as_mut_ptr(), nShow)
}

pub unsafe extern "win64" fn RunSetupCommandW(
    _hWnd: HWND,
    szCmdName: LPCWSTR,
    szInfSection: LPCWSTR,
    szDir: LPCWSTR,
    _lpszTitle: LPCWSTR,
    phEXE: *mut HANDLE,
    dwFlags: DWORD,
    _pvReserved: LPVOID,
) -> HRESULT {
    if szCmdName.is_null() || szDir.is_null() {
        return E_INVALIDARG;
    }
    let cmd = from_wide(szCmdName);
    let dir = from_wide(szDir);
    if (dwFlags & RSC_FLAG_INF) == 0 {
        return launch_exe_impl(&cmd, Some(&dir), phEXE);
    }
    let sec = (!szInfSection.is_null()).then(|| from_wide(szInfSection));
    install_inf_file(&cmd, sec.as_deref(), Some(&dir), dwFlags)
}

pub unsafe extern "win64" fn RunSetupCommandA(
    hWnd: HWND,
    szCmdName: LPCSTR,
    szInfSection: LPCSTR,
    szDir: LPCSTR,
    lpszTitle: LPCSTR,
    phEXE: *mut HANDLE,
    dwFlags: DWORD,
    pvReserved: LPVOID,
) -> HRESULT {
    if szCmdName.is_null() || szDir.is_null() {
        return E_INVALIDARG;
    }
    let cmd_w = to_wide_z(&from_ansi(szCmdName));
    let sec_w = (!szInfSection.is_null()).then(|| to_wide_z(&from_ansi(szInfSection)));
    let dir_w = to_wide_z(&from_ansi(szDir));
    let title_w = (!lpszTitle.is_null()).then(|| to_wide_z(&from_ansi(lpszTitle)));
    RunSetupCommandW(
        hWnd,
        cmd_w.as_ptr(),
        sec_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dir_w.as_ptr(),
        title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        phEXE,
        dwFlags,
        pvReserved,
    )
}

pub unsafe extern "win64" fn DoInfInstall(setup: *const SETUPCOMMAND_PARAMS) -> HRESULT {
    if setup.is_null() {
        return E_INVALIDARG;
    }
    let p = std::ptr::read_unaligned(setup);
    if p.inf_name.is_null() {
        return E_INVALIDARG;
    }
    let inf = from_ansi(p.inf_name);
    let sec = (!p.section_name.is_null()).then(|| from_ansi(p.section_name));
    let dir = (!p.dir.is_null()).then(|| from_ansi(p.dir));
    install_inf_file(&inf, sec.as_deref(), dir.as_deref(), 0)
}

pub unsafe extern "win64" fn ExecuteCabW(
    _hwnd: HWND,
    pCab: *const CABINFOW,
    _pReserved: LPVOID,
) -> HRESULT {
    if pCab.is_null() {
        return E_INVALIDARG;
    }
    let cab = std::ptr::read_unaligned(pCab);
    let cab_name = (!cab.pszCab.is_null()).then(|| from_wide(cab.pszCab));
    let inf_name = (!cab.pszInf.is_null()).then(|| from_wide(cab.pszInf));
    let sec_name = (!cab.pszSection.is_null()).then(|| from_wide(cab.pszSection));
    let src_path = fixed_wide_to_string(&cab.szSrcPath);

    if let (Some(cn), Some(inf)) = (cab_name.as_deref(), inf_name.as_deref()) {
        if !cn.is_empty() && !inf.is_empty() && !src_path.is_empty() {
            let cn_w = to_wide_z(cn);
            let sp_w = to_wide_z(&src_path);
            let inf_w = to_wide_z(inf);
            let _ = ExtractFilesW(
                cn_w.as_ptr(),
                sp_w.as_ptr(),
                0,
                inf_w.as_ptr(),
                std::ptr::null_mut(),
                0,
            );
        }
    }

    let Some(inf) = inf_name.filter(|s| !s.is_empty()) else {
        return E_INVALIDARG;
    };
    install_inf_file(&inf, sec_name.as_deref(), Some(&src_path), cab.dwFlags)
}

pub unsafe extern "win64" fn ExecuteCabA(
    hwnd: HWND,
    pCab: *const CABINFOA,
    pReserved: LPVOID,
) -> HRESULT {
    if pCab.is_null() {
        return E_INVALIDARG;
    }
    let ca = std::ptr::read_unaligned(pCab);
    let mut cab_w = (!ca.pszCab.is_null()).then(|| to_wide_z(&from_ansi(ca.pszCab)));
    let mut inf_w = (!ca.pszInf.is_null()).then(|| to_wide_z(&from_ansi(ca.pszInf)));
    let mut sec_w = (!ca.pszSection.is_null()).then(|| to_wide_z(&from_ansi(ca.pszSection)));

    let mut cw: CABINFOW = std::mem::zeroed();
    cw.pszCab = cab_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    cw.pszInf = inf_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    cw.pszSection = sec_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    let sp = fixed_ansi_to_string(&ca.szSrcPath);
    let sp_u16: Vec<u16> = sp.encode_utf16().collect();
    let n = sp_u16.len().min(cw.szSrcPath.len() - 1);
    cw.szSrcPath[..n].copy_from_slice(&sp_u16[..n]);
    cw.dwFlags = ca.dwFlags;

    ExecuteCabW(hwnd, &cw, pReserved)
}

pub unsafe extern "win64" fn LaunchINFSectionW(
    _hWnd: HWND,
    _hInst: HINSTANCE,
    cmdline: LPWSTR,
    _show: INT,
) -> INT {
    if cmdline.is_null() {
        return ADV_FAILURE;
    }
    let line = from_wide(cmdline);
    let params = split_params(&line, ',', true);
    let Some(Some(inf)) = params.first() else {
        return ADV_FAILURE;
    };
    let sec = params.get(1).and_then(|o| o.as_deref());
    let mut flags = 0u32;
    if let Some(Some(fs)) = params.get(2) {
        if let Ok(lf) = fs.trim().parse::<u32>() {
            if (lf & LIS_QUIET) != 0 {
                flags |= RSC_FLAG_QUIET;
            }
            if (lf & LIS_NOGRPCONV) != 0 {
                flags |= RSC_FLAG_NGCONV;
            }
        }
    }
    let hr = install_inf_file(inf, sec, None, flags);
    if hr >= 0 { ADV_SUCCESS } else { ADV_FAILURE }
}

pub unsafe extern "win64" fn LaunchINFSectionA(
    hWnd: HWND,
    hInst: HINSTANCE,
    cmdline: LPSTR,
    show: INT,
) -> INT {
    if cmdline.is_null() {
        return ADV_FAILURE;
    }
    let mut w = to_wide_z(&from_ansi(cmdline));
    LaunchINFSectionW(hWnd, hInst, w.as_mut_ptr(), show)
}

pub unsafe extern "win64" fn LaunchINFSectionExW(
    hWnd: HWND,
    _hInst: HINSTANCE,
    cmdline: LPWSTR,
    _show: INT,
) -> HRESULT {
    if cmdline.is_null() {
        return ADV_FAILURE;
    }
    let line = from_wide(cmdline);
    let params = split_params(&line, ',', true);
    let inf = params.first().and_then(|o| o.clone());
    let sec = params.get(1).and_then(|o| o.clone());
    let cab = params.get(2).and_then(|o| o.clone());
    let flags = params
        .get(3)
        .and_then(|o| o.as_deref())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);

    let cab_full = cab.as_deref().is_some_and(is_full_win_path);
    let inf_full = inf.as_deref().is_some_and(is_full_win_path);
    if !cab_full && !inf_full {
        return E_INVALIDARG;
    }

    let mut inf_w = inf.as_deref().map(to_wide_z);
    let mut sec_w = sec.as_deref().map(to_wide_z);
    let mut cab_w = cab.as_deref().map(to_wide_z);
    let mut cw: CABINFOW = std::mem::zeroed();
    cw.pszInf = inf_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    cw.pszSection = sec_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    cw.pszCab = cab_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
    cw.dwFlags = flags;

    if let Some(ref c) = cab {
        if !c.is_empty() {
            let src = if cab_full {
                c.as_str()
            } else {
                inf.as_deref().unwrap_or("")
            };
            if let Some(pos) = src.rfind(['\\', '/']) {
                let prefix = &src[..=pos];
                let u16s: Vec<u16> = prefix.encode_utf16().collect();
                let n = u16s.len().min(cw.szSrcPath.len() - 1);
                cw.szSrcPath[..n].copy_from_slice(&u16s[..n]);
            }
        }
    }

    let hr = ExecuteCabW(hWnd, &cw, std::ptr::null_mut());
    if hr >= 0 { ADV_SUCCESS } else { ADV_FAILURE }
}

pub unsafe extern "win64" fn LaunchINFSectionExA(
    hWnd: HWND,
    hInst: HINSTANCE,
    cmdline: LPSTR,
    show: INT,
) -> HRESULT {
    if cmdline.is_null() {
        return ADV_FAILURE;
    }
    let mut w = to_wide_z(&from_ansi(cmdline));
    LaunchINFSectionExW(hWnd, hInst, w.as_mut_ptr(), show)
}

pub unsafe extern "win64" fn RegInstallW(
    hm: HMODULE,
    pszSection: LPCWSTR,
    pstTable: *const STRTABLEW,
) -> HRESULT {
    let reginst_w = to_wide_z("REGINST");
    let hrsrc = k32_module::FindResourceW(hm, reginst_w.as_ptr(), reginst_w.as_ptr());
    if hrsrc.is_null() {
        return E_FAIL;
    }
    let sz = k32_module::SizeofResource(hm, hrsrc) as usize;
    let hmem = k32_module::LoadResource(hm, hrsrc);
    let data = k32_module::LockResource(hmem) as *const u8;
    if data.is_null() || sz == 0 {
        return E_FAIL;
    }
    let raw = std::slice::from_raw_parts(data, sz);
    let text = decode_inf_bytes(raw);
    let mut doc = InfDocument::parse(&text);

    // Predefined _MOD_PATH / _SYS_MOD_PATH strings.
    let mut mod_buf = [0u16; MAX_PATH_LEN];
    let n = k32_module::GetModuleFileNameW(hm, mod_buf.as_mut_ptr(), MAX_PATH_LEN as u32);
    if n > 0 && (n as usize) < mod_buf.len() {
        let mod_path = String::from_utf16_lossy(&mod_buf[..n as usize]);
        let win_dir = windows_dir_string();
        let sys_mod_path = if mod_path.len() >= win_dir.len()
            && mod_path
                .get(..win_dir.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(&win_dir))
        {
            format!("%SystemRoot%{}", &mod_path[win_dir.len()..])
        } else {
            mod_path.clone()
        };
        doc.strings.insert("_MOD_PATH".to_string(), mod_path);
        doc.strings.insert("_SYS_MOD_PATH".to_string(), sys_mod_path);
    }

    // Apply caller-supplied string substitution table.
    if !pstTable.is_null() {
        let tbl = std::ptr::read_unaligned(pstTable);
        if !tbl.pse.is_null() {
            for i in 0..tbl.cEntries as usize {
                let entry = std::ptr::read_unaligned(tbl.pse.add(i));
                if !entry.pszName.is_null() && !entry.pszValue.is_null() {
                    let k = from_wide(entry.pszName).to_ascii_uppercase();
                    let v = from_wide(entry.pszValue);
                    doc.strings.insert(k, v);
                }
            }
        }
    }

    let sec = if pszSection.is_null() {
        "DefaultInstall".to_string()
    } else {
        let s = from_wide(pszSection);
        if s.is_empty() { "DefaultInstall".to_string() } else { s }
    };
    doc.set_ldids(Some(&sec), None);
    let cwd = crate::path::cwd();
    execute_inf_section(&doc, &sec, &cwd)
}

pub unsafe extern "win64" fn RegInstallA(
    hm: HMODULE,
    pszSection: LPCSTR,
    pstTable: *const STRTABLEA,
) -> HRESULT {
    let sec_w = (!pszSection.is_null()).then(|| to_wide_z(&from_ansi(pszSection)));
    let mut owned_strings: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
    let mut w_entries: Vec<STRENTRYW> = Vec::new();
    if !pstTable.is_null() {
        let tbl = std::ptr::read_unaligned(pstTable);
        if !tbl.pse.is_null() {
            for i in 0..tbl.cEntries as usize {
                let e = std::ptr::read_unaligned(tbl.pse.add(i));
                if !e.pszName.is_null() && !e.pszValue.is_null() {
                    owned_strings.push((
                        to_wide_z(&from_ansi(e.pszName)),
                        to_wide_z(&from_ansi(e.pszValue)),
                    ));
                }
            }
            for (k, v) in &mut owned_strings {
                w_entries.push(STRENTRYW {
                    pszName: k.as_mut_ptr(),
                    pszValue: v.as_mut_ptr(),
                });
            }
        }
    }
    let w_tbl = STRTABLEW {
        cEntries: w_entries.len() as DWORD,
        pse: if w_entries.is_empty() {
            std::ptr::null()
        } else {
            w_entries.as_ptr()
        },
    };
    RegInstallW(
        hm,
        sec_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        if pstTable.is_null() {
            std::ptr::null()
        } else {
            &w_tbl
        },
    )
}

/// Binary encoding stored inside `hkBackupKey` for `RegSaveRestore` / `RegRestoreAll`:
/// `[magic: 4 "ADVR"][existed: 1][reg_type: 4][root_len: 4][root][sub_len: 4][sub][val_len: 4][val][data_len: 4][data]`
fn encode_reg_backup(
    existed: bool,
    reg_type: u32,
    root: &str,
    subkey: &str,
    value_name: &str,
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"ADVR");
    out.push(if existed { 1 } else { 0 });
    out.extend_from_slice(&reg_type.to_le_bytes());
    for s in [root.as_bytes(), subkey.as_bytes(), value_name.as_bytes(), data] {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s);
    }
    out
}

fn decode_reg_backup(blob: &[u8]) -> Option<(bool, u32, String, String, String, Vec<u8>)> {
    if blob.len() < 9 || &blob[0..4] != b"ADVR" {
        return None;
    }
    let existed = blob[4] != 0;
    let reg_type = u32::from_le_bytes(blob[5..9].try_into().ok()?);
    let mut off = 9usize;
    let mut read_chunk = || -> Option<&[u8]> {
        let len = u32::from_le_bytes(blob.get(off..off + 4)?.try_into().ok()?) as usize;
        off += 4;
        let slice = blob.get(off..off + len)?;
        off += len;
        Some(slice)
    };
    let root = String::from_utf8_lossy(read_chunk()?).into_owned();
    let subkey = String::from_utf8_lossy(read_chunk()?).into_owned();
    let value_name = String::from_utf8_lossy(read_chunk()?).into_owned();
    let data = read_chunk()?.to_vec();
    Some((existed, reg_type, root, subkey, value_name, data))
}

fn backup_slot_name(root: &str, subkey: &str, value_name: &str) -> String {
    format!("{}|{}|{}", root.to_ascii_uppercase(), subkey, value_name)
}

unsafe fn restore_backup_blob(blob: &[u8]) -> HRESULT {
    let Some((existed, reg_type, root_s, subkey, value_name, data)) = decode_reg_backup(blob) else {
        return E_FAIL;
    };
    let Some(root) = root_key_from_inf(&root_s) else {
        return E_FAIL;
    };
    let sub_w = to_wide_z(&subkey);
    let val_w = to_wide_z(&value_name);
    let val_ptr = if value_name.is_empty() {
        std::ptr::null()
    } else {
        val_w.as_ptr()
    };
    if existed {
        let mut hkey: HANDLE = std::ptr::null_mut();
        if advapi32::RegCreateKeyExW(
            root,
            sub_w.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_WRITE,
            std::ptr::null_mut(),
            &mut hkey,
            std::ptr::null_mut(),
        ) != ERROR_SUCCESS
            || hkey.is_null()
        {
            return E_FAIL;
        }
        let rc = advapi32::RegSetValueExW(
            hkey,
            val_ptr,
            0,
            reg_type,
            data.as_ptr(),
            data.len() as u32,
        );
        advapi32::RegCloseKey(hkey);
        if rc == ERROR_SUCCESS { S_OK } else { E_FAIL }
    } else {
        let mut hkey: HANDLE = std::ptr::null_mut();
        if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == ERROR_SUCCESS
            && !hkey.is_null()
        {
            let _ = advapi32::RegDeleteValueW(hkey, val_ptr);
            advapi32::RegCloseKey(hkey);
        }
        S_OK
    }
}

pub unsafe extern "win64" fn RegSaveRestoreW(
    _hWnd: HWND,
    _pszTitleString: LPCWSTR,
    hkBackupKey: HANDLE,
    pcszRootKey: LPCWSTR,
    pcszSubKey: LPCWSTR,
    pcszValueName: LPCWSTR,
    dwFlags: DWORD,
) -> HRESULT {
    if hkBackupKey.is_null() || pcszRootKey.is_null() || pcszSubKey.is_null() {
        return E_INVALIDARG;
    }
    let root_s = from_wide(pcszRootKey);
    let Some(root) = root_key_from_inf(&root_s) else {
        return E_INVALIDARG;
    };
    let subkey = from_wide(pcszSubKey);
    let value_name = if pcszValueName.is_null() {
        String::new()
    } else {
        from_wide(pcszValueName)
    };
    let slot_w = to_wide_z(&backup_slot_name(&root_s, &subkey, &value_name));

    if (dwFlags & IE4_RESTORE) == 0 {
        // Save current value (or record absence if IE4_BACKNEW).
        let sub_w = to_wide_z(&subkey);
        let val_w = to_wide_z(&value_name);
        let val_ptr = if value_name.is_empty() {
            std::ptr::null()
        } else {
            val_w.as_ptr()
        };
        let mut hsrc: HANDLE = std::ptr::null_mut();
        let mut existed = false;
        let mut reg_type = REG_SZ;
        let mut data = Vec::<u8>::new();
        if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hsrc) == ERROR_SUCCESS
            && !hsrc.is_null()
        {
            let mut cb = 0u32;
            let q1 = advapi32::RegQueryValueExW(
                hsrc,
                val_ptr,
                std::ptr::null_mut(),
                &mut reg_type,
                std::ptr::null_mut(),
                &mut cb,
            );
            if q1 == ERROR_SUCCESS || q1 == ERROR_MORE_DATA {
                data.resize(cb as usize, 0);
                let q2 = advapi32::RegQueryValueExW(
                    hsrc,
                    val_ptr,
                    std::ptr::null_mut(),
                    &mut reg_type,
                    data.as_mut_ptr(),
                    &mut cb,
                );
                if q2 == ERROR_SUCCESS {
                    data.truncate(cb as usize);
                    existed = true;
                }
            }
            advapi32::RegCloseKey(hsrc);
        }
        if !existed && (dwFlags & IE4_BACKNEW) == 0 {
            return S_OK;
        }
        let blob = encode_reg_backup(existed, reg_type, &root_s, &subkey, &value_name, &data);
        let rc = advapi32::RegSetValueExW(
            hkBackupKey,
            slot_w.as_ptr(),
            0,
            REG_BINARY,
            blob.as_ptr(),
            blob.len() as u32,
        );
        if rc == ERROR_SUCCESS { S_OK } else { E_FAIL }
    } else {
        // Restore previously saved entry.
        let mut cb = 0u32;
        let mut ty = 0u32;
        let q1 = advapi32::RegQueryValueExW(
            hkBackupKey,
            slot_w.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut cb,
        );
        if q1 != ERROR_SUCCESS && q1 != ERROR_MORE_DATA {
            return E_FAIL;
        }
        let mut blob = vec![0u8; cb as usize];
        let q2 = advapi32::RegQueryValueExW(
            hkBackupKey,
            slot_w.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            blob.as_mut_ptr(),
            &mut cb,
        );
        if q2 != ERROR_SUCCESS {
            return E_FAIL;
        }
        blob.truncate(cb as usize);
        restore_backup_blob(&blob)
    }
}

pub unsafe extern "win64" fn RegSaveRestoreA(
    hWnd: HWND,
    pszTitleString: LPCSTR,
    hkBackupKey: HANDLE,
    pcszRootKey: LPCSTR,
    pcszSubKey: LPCSTR,
    pcszValueName: LPCSTR,
    dwFlags: DWORD,
) -> HRESULT {
    let title_w = (!pszTitleString.is_null()).then(|| to_wide_z(&from_ansi(pszTitleString)));
    let root_w = (!pcszRootKey.is_null()).then(|| to_wide_z(&from_ansi(pcszRootKey)));
    let sub_w = (!pcszSubKey.is_null()).then(|| to_wide_z(&from_ansi(pcszSubKey)));
    let val_w = (!pcszValueName.is_null()).then(|| to_wide_z(&from_ansi(pcszValueName)));
    RegSaveRestoreW(
        hWnd,
        title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        hkBackupKey,
        root_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        sub_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        val_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dwFlags,
    )
}

pub unsafe extern "win64" fn RegRestoreAllW(
    _hWnd: HWND,
    _pszTitleString: LPWSTR,
    hkBackupKey: HANDLE,
) -> HRESULT {
    if hkBackupKey.is_null() {
        return E_INVALIDARG;
    }
    let mut blobs = Vec::<Vec<u8>>::new();
    let mut idx = 0u32;
    loop {
        let mut name_buf = [0u16; 512];
        let mut name_len = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut data_len = 0u32;
        let rc = advapi32::RegEnumValueW(
            hkBackupKey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut data_len,
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
            return E_FAIL;
        }
        let mut data = vec![0u8; data_len as usize];
        name_len = name_buf.len() as u32;
        let rc2 = advapi32::RegEnumValueW(
            hkBackupKey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut ty,
            data.as_mut_ptr(),
            &mut data_len,
        );
        if rc2 == ERROR_SUCCESS && ty == REG_BINARY {
            data.truncate(data_len as usize);
            blobs.push(data);
        }
        idx += 1;
    }
    for blob in &blobs {
        let hr = restore_backup_blob(blob);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn RegRestoreAllA(
    hWnd: HWND,
    pszTitleString: LPSTR,
    hkBackupKey: HANDLE,
) -> HRESULT {
    let mut title_w = (!pszTitleString.is_null()).then(|| to_wide_z(&from_ansi(pszTitleString)));
    RegRestoreAllW(
        hWnd,
        title_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        hkBackupKey,
    )
}

pub unsafe extern "win64" fn RegSaveRestoreOnINFW(
    hWnd: HWND,
    pszTitle: LPCWSTR,
    pszINF: LPCWSTR,
    pszSection: LPCWSTR,
    hHKLMBackKey: HANDLE,
    hHKCUBackKey: HANDLE,
    dwFlags: DWORD,
) -> HRESULT {
    if pszINF.is_null() {
        return E_INVALIDARG;
    }
    let inf = from_wide(pszINF);
    let sec = if pszSection.is_null() {
        "DefaultInstall".to_string()
    } else {
        let s = from_wide(pszSection);
        if s.is_empty() { "DefaultInstall".to_string() } else { s }
    };
    let mut doc = match InfDocument::from_win_path(&inf) {
        Ok(d) => d,
        Err(e) => return hresult_from_win32(e),
    };
    doc.set_ldids(Some(&sec), None);

    let mut reg_sections = Vec::<String>::new();
    if let Some(lines) = doc.section_lines(&sec) {
        for l in lines {
            if l.key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case("AddReg") || k.eq_ignore_ascii_case("DelReg"))
            {
                for f in &l.fields {
                    reg_sections.push(doc.expand(f));
                }
            }
        }
    }
    for rsec in reg_sections {
        if let Some(rlines) = doc.section_lines(&rsec) {
            for rl in rlines {
                let root_s = doc.expand(rl.fields.first().map(|s| s.as_str()).unwrap_or(""));
                let sub_s = doc.expand(rl.fields.get(1).map(|s| s.as_str()).unwrap_or(""));
                let val_s = doc.expand(rl.fields.get(2).map(|s| s.as_str()).unwrap_or(""));
                let bak_key = match root_s.to_ascii_uppercase().as_str() {
                    "HKCU" | "HKEY_CURRENT_USER" => hHKCUBackKey,
                    _ => hHKLMBackKey,
                };
                if bak_key.is_null() || sub_s.is_empty() {
                    continue;
                }
                let root_w = to_wide_z(&root_s);
                let sub_w = to_wide_z(&sub_s);
                let val_w = to_wide_z(&val_s);
                let hr = RegSaveRestoreW(
                    hWnd,
                    pszTitle,
                    bak_key,
                    root_w.as_ptr(),
                    sub_w.as_ptr(),
                    if val_s.is_empty() { std::ptr::null() } else { val_w.as_ptr() },
                    dwFlags,
                );
                if hr < 0 {
                    return hr;
                }
            }
        }
    }
    S_OK
}

pub unsafe extern "win64" fn RegSaveRestoreOnINFA(
    hWnd: HWND,
    pszTitle: LPCSTR,
    pszINF: LPCSTR,
    pszSection: LPCSTR,
    hHKLMBackKey: HANDLE,
    hHKCUBackKey: HANDLE,
    dwFlags: DWORD,
) -> HRESULT {
    let title_w = (!pszTitle.is_null()).then(|| to_wide_z(&from_ansi(pszTitle)));
    let inf_w = (!pszINF.is_null()).then(|| to_wide_z(&from_ansi(pszINF)));
    let sec_w = (!pszSection.is_null()).then(|| to_wide_z(&from_ansi(pszSection)));
    RegSaveRestoreOnINFW(
        hWnd,
        title_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        inf_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        sec_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        hHKLMBackKey,
        hHKCUBackKey,
        dwFlags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_mount_dir(tag: &str) -> (PathBuf, String) {
        let host = std::env::temp_dir().join(format!(
            "advpack_test_{}_{}_{}",
            tag,
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).unwrap();
        let win = format!("T:\\advpack_{tag}_{}", TEMP_SEQ.fetch_add(1, Ordering::Relaxed));
        crate::path::add_mount(&win, &host);
        (host, win)
    }

    #[test]
    fn inf_engine_open_translate_custom_ldid_and_close() {
        let (host, win) = test_mount_dir("inf");
        let inf_host = host.join("sample.inf");
        std::fs::write(
            &inf_host,
            "[Version]\r\n\
             Signature=\"$Chicago$\"\r\n\
             [CustDest]\r\n\
             49001=AppDest\r\n\
             [AppDest]\r\n\
             HKLM,\"Software\\NonExistentAdvPackKey\",\"Dir\",,'%24%\\%SubDir%'\r\n\
             [MyInstall]\r\n\
             CustomDestination=CustDest\r\n\
             [Options]\r\n\
             InstallDir=%49001%\\%AppName%\r\n\
             [Strings]\r\n\
             SubDir=\"MyApps\"\r\n\
             AppName=\"Widget\"\r\n",
        )
        .unwrap();

        let inf_win = format!("{win}\\sample.inf");
        let inf_a = format!("{inf_win}\0");
        let mut hinf: HANDLE = std::ptr::null_mut();

        unsafe {
            assert_eq!(
                OpenINFEngineA(std::ptr::null(), b"MyInstall\0".as_ptr(), 0, &mut hinf, std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                OpenINFEngineA(inf_a.as_ptr(), b"MyInstall\0".as_ptr(), 0, &mut hinf, std::ptr::null_mut()),
                S_OK
            );
            assert!(!hinf.is_null());

            // Size query + small buffer + exact read.
            let mut req = 0u32;
            assert_eq!(
                TranslateInfStringExA(
                    hinf,
                    inf_a.as_ptr(),
                    b"Options\0".as_ptr(),
                    b"InstallDir\0".as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut req,
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(req, ("C:\\MyApps\\Widget".len() + 1) as u32);

            let mut small = [0u8; 4];
            assert_eq!(
                TranslateInfStringExA(
                    hinf,
                    inf_a.as_ptr(),
                    b"Options\0".as_ptr(),
                    b"InstallDir\0".as_ptr(),
                    small.as_mut_ptr(),
                    small.len() as u32,
                    &mut req,
                    std::ptr::null_mut(),
                ),
                E_NOT_SUFFICIENT_BUFFER
            );

            let mut buf = [0u8; 64];
            assert_eq!(
                TranslateInfStringExA(
                    hinf,
                    inf_a.as_ptr(),
                    b"Options\0".as_ptr(),
                    b"InstallDir\0".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(fixed_ansi_to_string(&buf), "C:\\MyApps\\Widget");

            // Missing key -> SPAPI_E_LINE_NOT_FOUND.
            assert_eq!(
                TranslateInfStringExA(
                    hinf,
                    inf_a.as_ptr(),
                    b"Options\0".as_ptr(),
                    b"MissingKey\0".as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                    std::ptr::null_mut(),
                ),
                SPAPI_E_LINE_NOT_FOUND
            );

            assert_eq!(CloseINFEngine(std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(CloseINFEngine(hinf), S_OK);
            assert_eq!(CloseINFEngine(hinf), E_INVALIDARG);

            // One-shot TranslateInfStringA without install section leaves %49001% literal.
            let mut buf2 = [0u8; 64];
            assert_eq!(
                TranslateInfStringA(
                    inf_a.as_ptr(),
                    b"MissingSec\0".as_ptr(),
                    b"Options\0".as_ptr(),
                    b"InstallDir\0".as_ptr(),
                    buf2.as_mut_ptr(),
                    buf2.len() as u32,
                    &mut req,
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(fixed_ansi_to_string(&buf2), "%49001%\\Widget");
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn delnode_advinstallfile_and_backup_entries() {
        let (host, win) = test_mount_dir("files");
        let src_dir = host.join("src");
        let dst_dir = host.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("hello.txt"), b"payload-v1").unwrap();

        let src_win = format!("{win}\\src\0");
        let dst_win = format!("{win}\\dst\0");
        unsafe {
            assert_eq!(
                AdvInstallFileA(
                    std::ptr::null_mut(),
                    src_win.as_ptr(),
                    b"hello.txt\0".as_ptr(),
                    dst_win.as_ptr(),
                    b"out.txt\0".as_ptr(),
                    AIF_QUIET,
                    0,
                ),
                S_OK
            );
            assert_eq!(std::fs::read(dst_dir.join("out.txt")).unwrap(), b"payload-v1");

            // AIF_NOOVERWRITE keeps existing contents.
            std::fs::write(src_dir.join("hello.txt"), b"payload-v2").unwrap();
            assert_eq!(
                AdvInstallFileA(
                    std::ptr::null_mut(),
                    src_win.as_ptr(),
                    b"hello.txt\0".as_ptr(),
                    dst_win.as_ptr(),
                    b"out.txt\0".as_ptr(),
                    AIF_NOOVERWRITE | AIF_QUIET,
                    0,
                ),
                S_OK
            );
            assert_eq!(std::fs::read(dst_dir.join("out.txt")).unwrap(), b"payload-v1");

            // AddDelBackupEntryA + FileSaveMarkNotExistA.
            assert_eq!(
                AddDelBackupEntryA(
                    b"one.dll\0two.dll\0\0".as_ptr(),
                    dst_win.as_ptr(),
                    b"mybak\0".as_ptr(),
                    AADBE_ADD_ENTRY,
                ),
                S_OK
            );
            let ini_text = std::fs::read_to_string(dst_dir.join("mybak.ini")).unwrap();
            assert!(ini_text.contains("one.dll=-1,0,0,0,0,0,-1"));
            assert!(ini_text.contains("two.dll=-1,0,0,0,0,0,-1"));

            let mut list_del = b"one.dll\0\0".to_vec();
            let mut dst_mut = dst_win.as_bytes().to_vec();
            let mut base_mut = b"mybak\0".to_vec();
            assert_eq!(
                FileSaveMarkNotExistA(list_del.as_mut_ptr(), dst_mut.as_mut_ptr(), base_mut.as_mut_ptr()),
                S_OK
            );
            let ini_text2 = std::fs::read_to_string(dst_dir.join("mybak.ini")).unwrap();
            assert!(!ini_text2.contains("one.dll"));
            assert!(ini_text2.contains("two.dll"));

            // DelNode with ADN_DEL_IF_EMPTY fails on non-empty dir, succeeds recursively with 0.
            assert_eq!(DelNodeA(std::ptr::null(), 0), E_FAIL);
            assert_eq!(DelNodeA(dst_win.as_ptr(), ADN_DEL_IF_EMPTY), E_FAIL);
            assert!(dst_dir.exists());
            assert_eq!(DelNodeA(dst_win.as_ptr(), 0), S_OK);
            assert!(!dst_dir.exists());
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn per_user_sec_values_and_reg_save_restore() {
        unsafe {
            let mut pu: PERUSERSECTIONA = std::mem::zeroed();
            let set = |dst: &mut [u8], s: &[u8]| {
                dst[..s.len()].copy_from_slice(s);
            };
            set(&mut pu.szGUID, b"{11111111-2222-3333-4444-555555555555}");
            set(&mut pu.szDispName, b"AdvPack Test Component");
            set(&mut pu.szVersion, b"1,0,0,0");
            set(&mut pu.szLocale, b"en");
            set(&mut pu.szCompID, b"TESTCOMP");
            set(&mut pu.szStub, b"stub.exe");
            pu.dwIsInstalled = 1;
            assert_eq!(SetPerUserSecValuesA(&pu), S_OK);

            // Verify registry values written, then save, overwrite, and restore via RegSaveRestore / RegRestoreAll.
            let bak_sub = to_wide_z("Software\\AdvPackTestBackup");
            let mut hbak: HANDLE = std::ptr::null_mut();
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    bak_sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null_mut(),
                    &mut hbak,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let target_sub = format!("{ACTIVE_SETUP_KEY}\\{{11111111-2222-3333-4444-555555555555}}\0");
            assert_eq!(
                RegSaveRestoreA(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    hbak,
                    b"HKLM\0".as_ptr(),
                    target_sub.as_ptr(),
                    b"Version\0".as_ptr(),
                    0,
                ),
                S_OK
            );

            // Overwrite Version to "2,0,0,0".
            set(&mut pu.szVersion, b"2,0,0,0");
            assert_eq!(SetPerUserSecValuesA(&pu), S_OK);

            // Restore via RegRestoreAllW.
            assert_eq!(RegRestoreAllW(std::ptr::null_mut(), std::ptr::null_mut(), hbak), S_OK);

            // Confirm Version is back to "1,0,0,0".
            let full_w = to_wide_z(&format!(
                "{ACTIVE_SETUP_KEY}\\{{11111111-2222-3333-4444-555555555555}}"
            ));
            let mut hchk: HANDLE = std::ptr::null_mut();
            assert_eq!(
                advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, full_w.as_ptr(), 0, KEY_READ, &mut hchk),
                ERROR_SUCCESS
            );
            let mut vbuf = [0u16; 32];
            let mut cb = (vbuf.len() * 2) as u32;
            let ver_w = to_wide_z("Version");
            assert_eq!(
                advapi32::RegQueryValueExW(
                    hchk,
                    ver_w.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    vbuf.as_mut_ptr() as *mut u8,
                    &mut cb,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(fixed_wide_to_string(&vbuf), "1,0,0,0");
            advapi32::RegCloseKey(hchk);
            advapi32::RegCloseKey(hbak);
            advapi32::RegDeleteTreeW(HKEY_CURRENT_USER, bak_sub.as_ptr());
            advapi32::RegDeleteTreeW(HKEY_LOCAL_MACHINE, full_w.as_ptr());

            // Admin & reboot helpers.
            let _ = IsNTAdmin(0, std::ptr::null_mut());
            let snap = NeedRebootInit();
            assert_eq!(NeedReboot(snap), FALSE);
        }
    }

    #[test]
    fn get_version_from_file_and_launch_inf_section() {
        let (host, win) = test_mount_dir("launch");
        let inf_host = host.join("run.inf");
        std::fs::write(
            &inf_host,
            "[Version]\r\n\
             Signature=\"$Chicago$\"\r\n\
             [DefaultInstall]\r\n\
             AddReg=TestAddReg\r\n\
             [TestAddReg]\r\n\
             HKCU,\"Software\\AdvPackLaunchTest\",\"Greeting\",0,\"Hello\"\r\n",
        )
        .unwrap();
        let cmd = format!("{win}\\run.inf,DefaultInstall,1,0\0");
        let mut cmd_mut = cmd.into_bytes();
        unsafe {
            assert_eq!(
                LaunchINFSectionA(std::ptr::null_mut(), std::ptr::null_mut(), cmd_mut.as_mut_ptr(), 0),
                ADV_SUCCESS
            );
            let sub_w = to_wide_z("Software\\AdvPackLaunchTest");
            let mut hk: HANDLE = std::ptr::null_mut();
            assert_eq!(
                advapi32::RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hk),
                ERROR_SUCCESS
            );
            let val_w = to_wide_z("Greeting");
            let mut out = [0u16; 32];
            let mut cb = (out.len() * 2) as u32;
            assert_eq!(
                advapi32::RegQueryValueExW(
                    hk,
                    val_w.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    out.as_mut_ptr() as *mut u8,
                    &mut cb,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(fixed_wide_to_string(&out), "Hello");
            advapi32::RegCloseKey(hk);
            advapi32::RegDeleteTreeW(HKEY_CURRENT_USER, sub_w.as_ptr());

            // GetVersionFromFileA on non-PE returns S_OK with 0, 0.
            let (mut ms, mut ls) = (0xDEAD_BEEFu32, 0xCAFE_BABEu32);
            let inf_a = format!("{win}\\run.inf\0");
            assert_eq!(GetVersionFromFileA(inf_a.as_ptr(), &mut ms, &mut ls, TRUE), S_OK);
            assert_eq!((ms, ls), (0, 0));
            assert_eq!(
                RebootCheckOnInstallA(
                    std::ptr::null_mut(),
                    inf_a.as_ptr(),
                    b"DefaultInstall\0".as_ptr(),
                    0,
                ),
                S_FALSE
            );
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    fn build_uncompressed_cab(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cffiles = Vec::new();
        let mut payload = Vec::new();
        for &(name, data) in files {
            let off = payload.len() as u32;
            cffiles.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cffiles.extend_from_slice(&off.to_le_bytes());
            cffiles.extend_from_slice(&0u16.to_le_bytes()); // iFolder
            cffiles.extend_from_slice(&0x5221u16.to_le_bytes()); // date
            cffiles.extend_from_slice(&0u16.to_le_bytes()); // time
            cffiles.extend_from_slice(&0x20u16.to_le_bytes()); // attribs
            cffiles.extend_from_slice(name.as_bytes());
            cffiles.push(0);
            payload.extend_from_slice(data);
        }
        let coff_files: u32 = 36 + 8;
        let coff_data: u32 = coff_files + cffiles.len() as u32;
        let total: u32 = coff_data + 8 + payload.len() as u32;

        let mut cab = Vec::with_capacity(total as usize);
        cab.extend_from_slice(b"MSCF");
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.extend_from_slice(&total.to_le_bytes());
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.extend_from_slice(&coff_files.to_le_bytes());
        cab.extend_from_slice(&0u32.to_le_bytes());
        cab.push(3); // versionMinor
        cab.push(1); // versionMajor
        cab.extend_from_slice(&1u16.to_le_bytes()); // cFolders
        cab.extend_from_slice(&(files.len() as u16).to_le_bytes()); // cFiles
        cab.extend_from_slice(&0u16.to_le_bytes()); // flags
        cab.extend_from_slice(&1u16.to_le_bytes()); // setID
        cab.extend_from_slice(&0u16.to_le_bytes()); // iCabinet
        // CFFOLDER
        cab.extend_from_slice(&coff_data.to_le_bytes());
        cab.extend_from_slice(&1u16.to_le_bytes()); // cCFData
        cab.extend_from_slice(&0u16.to_le_bytes()); // typeCompress = NONE
        // CFFILEs
        cab.extend_from_slice(&cffiles);
        // CFDATA
        cab.extend_from_slice(&0u32.to_le_bytes()); // csum = 0 (unverified)
        cab.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        cab.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        cab.extend_from_slice(&payload);
        cab
    }

    #[test]
    fn extract_files_cab_and_file_save_restore() {
        let (host, win) = test_mount_dir("cab_fsr");
        let cab_bytes = build_uncompressed_cab(&[
            ("alpha.txt", b"alpha-contents"),
            ("beta.txt", b"beta-contents"),
        ]);
        std::fs::write(host.join("pkg.cab"), &cab_bytes).unwrap();
        let all_dir = host.join("out_all");
        let sel_dir = host.join("out_sel");
        std::fs::create_dir_all(&all_dir).unwrap();
        std::fs::create_dir_all(&sel_dir).unwrap();

        unsafe {
            let cab_a = format!("{win}\\pkg.cab\0");
            let all_a = format!("{win}\\out_all\0");
            let sel_w = to_wide_z(&format!("{win}\\out_sel"));
            let cab_w = to_wide_z(&format!("{win}\\pkg.cab"));

            // Extract all files.
            assert_eq!(
                ExtractFilesA(cab_a.as_ptr(), all_a.as_ptr(), 0, std::ptr::null(), std::ptr::null_mut(), 0),
                S_OK
            );
            assert_eq!(std::fs::read(all_dir.join("alpha.txt")).unwrap(), b"alpha-contents");
            assert_eq!(std::fs::read(all_dir.join("beta.txt")).unwrap(), b"beta-contents");

            // Extract selective file via ExtractFilesW.
            let only_beta = to_wide_z("beta.txt");
            assert_eq!(
                ExtractFilesW(cab_w.as_ptr(), sel_w.as_ptr(), 0, only_beta.as_ptr(), std::ptr::null_mut(), 0),
                S_OK
            );
            assert!(!sel_dir.join("alpha.txt").exists());
            assert_eq!(std::fs::read(sel_dir.join("beta.txt")).unwrap(), b"beta-contents");

            // Requesting a file not in CAB returns E_FAIL.
            let missing_w = to_wide_z("gamma.txt");
            assert_eq!(
                ExtractFilesW(cab_w.as_ptr(), sel_w.as_ptr(), 0, missing_w.as_ptr(), std::ptr::null_mut(), 0),
                E_FAIL
            );

            // CAB entry with leading backslash/slash must stay confined inside ExpandDir
            // (never escape onto the host root filesystem).
            let leading_cab = build_uncompressed_cab(&[("\\leading.txt", b"safe-leading")]);
            std::fs::write(host.join("leading.cab"), &leading_cab).unwrap();
            let lead_dir = host.join("out_lead");
            std::fs::create_dir_all(&lead_dir).unwrap();
            let lead_cab_w = to_wide_z(&format!("{win}\\leading.cab"));
            let lead_dir_w = to_wide_z(&format!("{win}\\out_lead"));
            let lead_name_w = to_wide_z("leading.txt");
            assert_eq!(
                ExtractFilesW(
                    lead_cab_w.as_ptr(),
                    lead_dir_w.as_ptr(),
                    0,
                    lead_name_w.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                ),
                S_OK
            );
            assert_eq!(std::fs::read(lead_dir.join("leading.txt")).unwrap(), b"safe-leading");

            // CAB entry attempting directory traversal via `..` must fail.
            let trav_cab = build_uncompressed_cab(&[("\\..\\escape.txt", b"bad")]);
            std::fs::write(host.join("trav.cab"), &trav_cab).unwrap();
            let trav_cab_w = to_wide_z(&format!("{win}\\trav.cab"));
            let trav_name_w = to_wide_z("..\\escape.txt");
            assert_eq!(
                ExtractFilesW(
                    trav_cab_w.as_ptr(),
                    lead_dir_w.as_ptr(),
                    0,
                    trav_name_w.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                ),
                E_FAIL
            );
            assert!(!host.join("escape.txt").exists());

            // FileSaveRestoreW save -> overwrite -> restore round-trip.
            let bak_dir = host.join("bak");
            std::fs::create_dir_all(&bak_dir).unwrap();
            std::fs::write(host.join("target.txt"), b"original").unwrap();
            let mut target_w = to_wide_z(&format!("{win}\\target.txt"));
            target_w.push(0); // double-NUL terminated file list
            let mut bak_w = to_wide_z(&format!("{win}\\bak"));
            let mut base_w = to_wide_z("testpkg");
            assert_eq!(
                FileSaveRestoreW(
                    std::ptr::null_mut(),
                    target_w.as_mut_ptr(),
                    bak_w.as_mut_ptr(),
                    base_w.as_mut_ptr(),
                    0,
                ),
                S_OK
            );
            std::fs::write(host.join("target.txt"), b"modified").unwrap();
            assert_eq!(
                FileSaveRestoreW(
                    std::ptr::null_mut(),
                    target_w.as_mut_ptr(),
                    bak_w.as_mut_ptr(),
                    base_w.as_mut_ptr(),
                    AFSR_RESTORE,
                ),
                S_OK
            );
            assert_eq!(std::fs::read(host.join("target.txt")).unwrap(), b"original");
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn exports_present_in_advpack_table() {
        for sym in [
            "AddDelBackupEntry",
            "AddDelBackupEntryA",
            "AddDelBackupEntryW",
            "AdvInstallFile",
            "AdvInstallFileA",
            "AdvInstallFileW",
            "CloseINFEngine",
            "DelNode",
            "DelNodeA",
            "DelNodeW",
            "DelNodeRunDLL32",
            "DelNodeRunDLL32A",
            "DelNodeRunDLL32W",
            "DoInfInstall",
            "ExecuteCab",
            "ExecuteCabA",
            "ExecuteCabW",
            "ExtractFiles",
            "ExtractFilesA",
            "ExtractFilesW",
            "FileSaveMarkNotExist",
            "FileSaveMarkNotExistA",
            "FileSaveMarkNotExistW",
            "FileSaveRestore",
            "FileSaveRestoreA",
            "FileSaveRestoreW",
            "FileSaveRestoreOnINF",
            "FileSaveRestoreOnINFA",
            "FileSaveRestoreOnINFW",
            "GetVersionFromFile",
            "GetVersionFromFileA",
            "GetVersionFromFileW",
            "GetVersionFromFileEx",
            "GetVersionFromFileExA",
            "GetVersionFromFileExW",
            "IsNTAdmin",
            "LaunchINFSection",
            "LaunchINFSectionA",
            "LaunchINFSectionW",
            "LaunchINFSectionEx",
            "LaunchINFSectionExA",
            "LaunchINFSectionExW",
            "NeedReboot",
            "NeedRebootInit",
            "OpenINFEngine",
            "OpenINFEngineA",
            "OpenINFEngineW",
            "RebootCheckOnInstall",
            "RebootCheckOnInstallA",
            "RebootCheckOnInstallW",
            "RegInstall",
            "RegInstallA",
            "RegInstallW",
            "RegRestoreAll",
            "RegRestoreAllA",
            "RegRestoreAllW",
            "RegSaveRestore",
            "RegSaveRestoreA",
            "RegSaveRestoreW",
            "RegSaveRestoreOnINF",
            "RegSaveRestoreOnINFA",
            "RegSaveRestoreOnINFW",
            "RegisterOCX",
            "RunSetupCommand",
            "RunSetupCommandA",
            "RunSetupCommandW",
            "SetPerUserSecValues",
            "SetPerUserSecValuesA",
            "SetPerUserSecValuesW",
            "TranslateInfString",
            "TranslateInfStringA",
            "TranslateInfStringW",
            "TranslateInfStringEx",
            "TranslateInfStringExA",
            "TranslateInfStringExW",
            "UserInstStubWrapper",
            "UserInstStubWrapperA",
            "UserInstStubWrapperW",
            "UserUnInstStubWrapper",
            "UserUnInstStubWrapperA",
            "UserUnInstStubWrapperW",
        ] {
            assert!(
                crate::lookup("advpack.dll", sym).is_some(),
                "missing export advpack.dll!{sym}"
            );
        }
    }
}
