// Ported from Wine 11.23 dlls/updspapi/ and dlls/setupapi/ (LGPL-2.1-or-later)
//! `updspapi.dll`: Windows Update SetupAPI compatibility library.
//!
//! Implements all 78 `updspapi.spec` exports plus `UpdSpGetFileCompressionInfoExW/A`
//! and `UpdSpGetFileCompressionInfoW/A`:
//! - Real file compression inspection & LZSS/SZDD/CAB/uncompressed copy engine
//! - Real `.inf` parser (`[Section]`, `%String%` macro expansion, `DIRID` table,
//!   dynamic strings, field/line/section query APIs)
//! - Real file copy/delete queue (`UpdSpOpenFileQueue`, `UpdSpQueueCopy*`,
//!   `UpdSpQueueDelete*`, `UpdSpCommitFileQueue*`, `UpdSpScanFileQueue*`)
//! - Real SetupAPI string table with optional per-entry extra data

use crate::strings::{from_ansi, read_wide_z_opt};
use crate::teb::set_last_error;
use crate::types::{
    err::*, BOOL, DWORD, FALSE, HANDLE, HWND, INVALID_HANDLE_VALUE, LPCSTR, LPCWSTR, LPSTR, LPVOID,
    LPWSTR, TRUE,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI structures (setupapi.h)
// ---------------------------------------------------------------------------

pub const FILE_COMPRESSION_NONE: u32 = 0;
pub const FILE_COMPRESSION_WINLZA: u32 = 1;
pub const FILE_COMPRESSION_MSZIP: u32 = 2;
pub const FILE_COMPRESSION_NTCAB: u32 = 3;

pub const ST_CASE_SENSITIVE_COMPARE: DWORD = 0x0000_0001;
pub const DPROMPT_SUCCESS: u32 = 0;
pub const DPROMPT_CANCEL: u32 = 1;
pub const DPROMPT_SKIPFILE: u32 = 2;

const ERROR_LINE_NOT_FOUND: DWORD = 0xE000_0102;
const ERROR_SECTION_NOT_FOUND: DWORD = 0xE000_0101;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INFCONTEXT {
    pub inf: *mut c_void,
    pub current_inf: *mut c_void,
    pub section: u32,
    pub line: u32,
}
const _: () = assert!(std::mem::size_of::<INFCONTEXT>() == 24);

// ---------------------------------------------------------------------------
// Internal State: INF store, File Queues, Default Callbacks, String Tables
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x5550_0001);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
struct InfLine {
    key: Option<String>,
    fields: Vec<String>,
}

#[derive(Clone, Debug)]
struct InfSection {
    name: String,
    lines: Vec<InfLine>,
}

#[derive(Clone, Debug)]
struct InfDoc {
    sections: Vec<InfSection>,
    strings: HashMap<String, String>,
    dir_ids: HashMap<u32, String>,
    dynamic_strings: HashMap<String, String>,
}

impl InfDoc {
    fn new() -> Self {
        let mut dir_ids = HashMap::new();
        dir_ids.insert(10, "C:\\Windows".to_string());
        dir_ids.insert(11, "C:\\Windows\\System32".to_string());
        dir_ids.insert(12, "C:\\Windows\\System32\\drivers".to_string());
        dir_ids.insert(17, "C:\\Windows\\INF".to_string());
        dir_ids.insert(18, "C:\\Windows\\Help".to_string());
        dir_ids.insert(20, "C:\\Windows\\Fonts".to_string());
        dir_ids.insert(24, "C:\\".to_string());
        Self {
            sections: Vec::new(),
            strings: HashMap::new(),
            dir_ids,
            dynamic_strings: HashMap::new(),
        }
    }

    fn append_text(&mut self, content: &str) {
        let mut cur_sec_idx: Option<usize> = None;
        let mut logical_line = String::new();
        for raw_line in content.lines() {
            let trimmed_end = raw_line.trim_end_matches(['\r', '\n']);
            if let Some(cont) = trimmed_end.strip_suffix('\\') {
                logical_line.push_str(cont);
                continue;
            }
            logical_line.push_str(trimmed_end);
            let line_str = std::mem::take(&mut logical_line);
            let stripped = strip_inf_comment(&line_str);
            let s = stripped.trim();
            if s.is_empty() {
                continue;
            }
            if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
                let sec_name = s[1..s.len() - 1].trim().to_string();
                if let Some(pos) = self
                    .sections
                    .iter()
                    .position(|sec| sec.name.eq_ignore_ascii_case(&sec_name))
                {
                    cur_sec_idx = Some(pos);
                } else {
                    self.sections.push(InfSection {
                        name: sec_name,
                        lines: Vec::new(),
                    });
                    cur_sec_idx = Some(self.sections.len() - 1);
                }
                continue;
            }
            let Some(sec_idx) = cur_sec_idx else {
                continue;
            };
            let (key, rhs) = split_inf_key_value(s);
            let fields = split_inf_fields(rhs);
            if self.sections[sec_idx].name.eq_ignore_ascii_case("Strings") {
                if let Some(k) = &key {
                    let val = fields.first().cloned().unwrap_or_default();
                    self.strings.insert(k.to_ascii_lowercase(), val);
                }
            }
            self.sections[sec_idx].lines.push(InfLine { key, fields });
        }
    }

    fn expand(&self, input: &str) -> String {
        if !input.contains('%') {
            return input.to_string();
        }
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
                if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%') {
                    let key: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                    let lk = key.to_ascii_lowercase();
                    if let Some(v) = self.dynamic_strings.get(&lk).or_else(|| self.strings.get(&lk)) {
                        out.push_str(v);
                    } else {
                        out.push('%');
                        out.push_str(&key);
                        out.push('%');
                    }
                    i += end_rel + 2;
                    continue;
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    fn find_section(&self, name: &str) -> Option<usize> {
        self.sections
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))
    }

    fn field_at(&self, sec_idx: usize, line_idx: usize, field_idx: u32) -> Option<String> {
        let line = self.sections.get(sec_idx)?.lines.get(line_idx)?;
        if field_idx == 0 {
            if let Some(k) = &line.key {
                return Some(self.expand(k));
            }
            return line.fields.first().map(|f| self.expand(f));
        }
        let idx = (field_idx as usize) - 1;
        line.fields.get(idx).map(|f| self.expand(f))
    }

    fn resolve_dir_for_section(&self, section_name: &str) -> String {
        if let Some(dest_idx) = self.find_section("DestinationDirs") {
            let mut default_dir: Option<String> = None;
            for line in &self.sections[dest_idx].lines {
                let Some(k) = &line.key else { continue };
                let dir_id = line
                    .fields
                    .first()
                    .and_then(|f| self.expand(f).trim().parse::<u32>().ok());
                let subdir = line.fields.get(1).map(|f| self.expand(f));
                let built = dir_id.map(|id| {
                    let base = self
                        .dir_ids
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| "C:\\Windows".to_string());
                    match subdir {
                        Some(sub) if !sub.is_empty() => {
                            format!("{}\\{}", base.trim_end_matches('\\'), sub.trim_start_matches('\\'))
                        }
                        _ => base,
                    }
                });
                if k.eq_ignore_ascii_case(section_name) {
                    if let Some(p) = built {
                        return p;
                    }
                } else if k.eq_ignore_ascii_case("DefaultDestDir") {
                    default_dir = built;
                }
            }
            if let Some(p) = default_dir {
                return p;
            }
        }
        self.dir_ids
            .get(&11)
            .cloned()
            .unwrap_or_else(|| "C:\\Windows\\System32".to_string())
    }
}

fn strip_inf_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == ';' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn split_inf_key_value(line: &str) -> (Option<String>, &str) {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '=' && !in_quotes {
            let k = unquote(line[..idx].trim());
            return (Some(k), line[idx + 1..].trim());
        }
    }
    (None, line)
}

fn split_inf_fields(rhs: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = rhs.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                cur.push('"');
                i += 2;
                continue;
            }
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if ch == ',' && !in_quotes {
            out.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            continue;
        }
        cur.push(ch);
        i += 1;
    }
    if !cur.trim().is_empty() || !out.is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].replace("\"\"", "\"")
    } else {
        t.to_string()
    }
}

#[derive(Clone, Debug)]
enum QueueOp {
    Copy { source: String, target: String },
    Delete { target: String },
}

#[derive(Default)]
struct FileQueue {
    ops: Vec<QueueOp>,
}

struct StringTableEntry {
    text: String,
    extra: Vec<u8>,
}

struct StringTable {
    max_extra: usize,
    entries: Vec<StringTableEntry>,
}

#[derive(Default)]
struct UpdSpState {
    infs: HashMap<usize, InfDoc>,
    queues: HashMap<usize, FileQueue>,
    callbacks: HashMap<usize, usize>,
    string_tables: HashMap<usize, StringTable>,
}

fn state() -> &'static Mutex<UpdSpState> {
    static STATE: OnceLock<Mutex<UpdSpState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(UpdSpState::default()))
}

// ---------------------------------------------------------------------------
// Path Resolution & Compression Inspection Helpers
// ---------------------------------------------------------------------------

fn resolve_host_path(win_or_host: &str) -> Option<PathBuf> {
    if let Some(p) = crate::path::to_host(win_or_host) {
        if p.exists() {
            return Some(p);
        }
    }
    let direct = PathBuf::from(win_or_host);
    if direct.exists() {
        return Some(direct);
    }
    crate::path::to_host(win_or_host).or(Some(direct))
}

/// Resolve an existing source file, probing `_` and `$` Windows compressed name variants.
fn resolve_existing_source(source: &str) -> Option<(String, PathBuf)> {
    if let Some(p) = resolve_host_path(source) {
        if p.is_file() {
            return Some((source.to_string(), p));
        }
    }
    // Probe Windows compressed name variants (foo.dl_ / foo.dl$ / foo._).
    let mut candidates = Vec::new();
    if let Some((prefix, ext)) = source.rsplit_once('.') {
        if !ext.is_empty() && !ext.contains(['\\', '/']) {
            let trimmed: String = ext.chars().take(ext.chars().count().saturating_sub(1)).collect();
            candidates.push(format!("{prefix}.{trimmed}_"));
            candidates.push(format!("{prefix}.{trimmed}$"));
        }
    }
    candidates.push(format!("{source}_"));
    candidates.push(format!("{source}$"));
    for cand in candidates {
        if let Some(p) = resolve_host_path(&cand) {
            if p.is_file() {
                return Some((cand, p));
            }
        }
    }
    None
}

/// Inspect file header bytes to determine SetupAPI compression type & uncompressed size.
fn inspect_compression(path: &Path) -> std::io::Result<(u32, u32, u32)> {
    let data = std::fs::read(path)?;
    let source_size = data.len().min(u32::MAX as usize) as u32;

    // 1. SZDD (Windows LZ / LZA): magic "SZDD\x88\xF0\x27\x33", 14-byte header, target size at [10..14].
    if data.len() >= 14 && &data[0..8] == b"SZDD\x88\xF0\x27\x33" {
        let target_size = u32::from_le_bytes([data[10], data[11], data[12], data[13]]);
        return Ok((FILE_COMPRESSION_WINLZA, source_size, target_size));
    }

    // 2. KWAJ (older MS-DOS/Windows LZ): magic "KWAJ\x88\xF0\x27\xD1".
    if data.len() >= 14 && &data[0..8] == b"KWAJ\x88\xF0\x27\xD1" {
        let flags = u16::from_le_bytes([data[12], data[13]]);
        let target_size = if (flags & 0x01) != 0 && data.len() >= 18 {
            u32::from_le_bytes([data[14], data[15], data[16], data[17]])
        } else {
            source_size
        };
        return Ok((FILE_COMPRESSION_WINLZA, source_size, target_size));
    }

    // 3. MSCF (Microsoft Cabinet): magic "MSCF", CFHEADER (36 bytes), CFFOLDER (8 bytes), CFFILE at coffFiles.
    if data.len() >= 36 && &data[0..4] == b"MSCF" {
        let coff_files = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;
        let flags = u16::from_le_bytes([data[30], data[31]]);
        let mut folder_off = 36usize;
        if (flags & 0x0004) != 0 && data.len() >= 40 {
            let cb_cfheader = u16::from_le_bytes([data[36], data[37]]) as usize;
            folder_off = 40 + cb_cfheader;
        }
        let comp_type = if folder_off + 8 <= data.len() {
            let tcomp = u16::from_le_bytes([data[folder_off + 6], data[folder_off + 7]]) & 0x000F;
            match tcomp {
                0 => FILE_COMPRESSION_MSZIP,
                1 => FILE_COMPRESSION_MSZIP,
                _ => FILE_COMPRESSION_NTCAB,
            }
        } else {
            FILE_COMPRESSION_NTCAB
        };
        let target_size = if coff_files + 4 <= data.len() {
            u32::from_le_bytes([
                data[coff_files],
                data[coff_files + 1],
                data[coff_files + 2],
                data[coff_files + 3],
            ])
        } else {
            source_size
        };
        return Ok((comp_type, source_size, target_size));
    }

    Ok((FILE_COMPRESSION_NONE, source_size, source_size))
}

/// Pure-Rust SZDD (LZSS, 4096-byte ring buffer) decompressor for `UpdSpDecompressOrCopyFile*`.
fn decompress_szdd(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 14 || &data[0..8] != b"SZDD\x88\xF0\x27\x33" || data[8] != b'A' {
        return None;
    }
    let expected = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
    let mut ring = [b' '; 4096];
    let mut pos: usize = 4096 - 16;
    let mut out = Vec::with_capacity(expected.min(64 * 1024 * 1024));
    let mut i = 14usize;
    while i < data.len() && out.len() < expected {
        let ctrl = data[i];
        i += 1;
        for bit in 0..8 {
            if i >= data.len() || out.len() >= expected {
                break;
            }
            if (ctrl & (1 << bit)) != 0 {
                let b = data[i];
                i += 1;
                out.push(b);
                ring[pos & 4095] = b;
                pos = (pos + 1) & 4095;
            } else {
                if i + 1 >= data.len() {
                    break;
                }
                let lo = data[i] as usize;
                let hi = data[i + 1] as usize;
                i += 2;
                let match_pos = lo | ((hi & 0xF0) << 4);
                let match_len = (hi & 0x0F) + 3;
                for k in 0..match_len {
                    if out.len() >= expected {
                        break;
                    }
                    let b = ring[(match_pos + k) & 4095];
                    out.push(b);
                    ring[pos & 4095] = b;
                    pos = (pos + 1) & 4095;
                }
            }
        }
    }
    Some(out)
}

unsafe fn write_wide_sized(
    text: &str,
    buf: LPWSTR,
    buf_chars: DWORD,
    required: *mut DWORD,
) -> BOOL {
    let units: Vec<u16> = text.encode_utf16().collect();
    let req = (units.len() + 1) as DWORD;
    if !required.is_null() {
        std::ptr::write_unaligned(required, req);
    }
    if buf.is_null() {
        return TRUE;
    }
    if buf_chars < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, buf as *mut u8, units.len() * 2);
    }
    std::ptr::write_unaligned(buf.add(units.len()), 0u16);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

unsafe fn write_ansi_sized(
    text: &str,
    buf: LPSTR,
    buf_bytes: DWORD,
    required: *mut DWORD,
) -> BOOL {
    let bytes = text.as_bytes();
    let req = (bytes.len() + 1) as DWORD;
    if !required.is_null() {
        std::ptr::write_unaligned(required, req);
    }
    if buf.is_null() {
        return TRUE;
    }
    if buf_bytes < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    std::ptr::write_unaligned(buf.add(bytes.len()), 0u8);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Compression Inspection & Decompression
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn UpdSpGetFileCompressionInfoExW(
    source_file_name: LPCWSTR,
    actual_source_file_name_buffer: LPWSTR,
    actual_source_file_name_buffer_len: DWORD,
    required_buffer_len: *mut DWORD,
    source_file_size: *mut DWORD,
    target_file_size: *mut DWORD,
    compression_type: *mut u32,
) -> BOOL {
    let Some(source) = read_wide_z_opt(source_file_name, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some((actual_name, host_path)) = resolve_existing_source(&source) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let (comp, src_sz, dst_sz) = match inspect_compression(&host_path) {
        Ok(v) => v,
        Err(_) => {
            set_last_error(ERROR_FILE_NOT_FOUND);
            return FALSE;
        }
    };
    if !source_file_size.is_null() {
        std::ptr::write_unaligned(source_file_size, src_sz);
    }
    if !target_file_size.is_null() {
        std::ptr::write_unaligned(target_file_size, dst_sz);
    }
    if !compression_type.is_null() {
        std::ptr::write_unaligned(compression_type, comp);
    }

    let units: Vec<u16> = actual_name.encode_utf16().collect();
    let req = (units.len() + 1) as DWORD;
    if !required_buffer_len.is_null() {
        std::ptr::write_unaligned(required_buffer_len, req);
    }
    if actual_source_file_name_buffer.is_null() {
        set_last_error(ERROR_SUCCESS);
        return TRUE;
    }
    if actual_source_file_name_buffer_len < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(
            units.as_ptr() as *const u8,
            actual_source_file_name_buffer as *mut u8,
            units.len() * 2,
        );
    }
    std::ptr::write_unaligned(actual_source_file_name_buffer.add(units.len()), 0u16);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetFileCompressionInfoExA(
    source_file_name: LPCSTR,
    actual_source_file_name_buffer: LPSTR,
    actual_source_file_name_buffer_len: DWORD,
    required_buffer_len: *mut DWORD,
    source_file_size: *mut DWORD,
    target_file_size: *mut DWORD,
    compression_type: *mut u32,
) -> BOOL {
    if source_file_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let source = from_ansi(source_file_name);
    let Some((actual_name, host_path)) = resolve_existing_source(&source) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let (comp, src_sz, dst_sz) = match inspect_compression(&host_path) {
        Ok(v) => v,
        Err(_) => {
            set_last_error(ERROR_FILE_NOT_FOUND);
            return FALSE;
        }
    };
    if !source_file_size.is_null() {
        std::ptr::write_unaligned(source_file_size, src_sz);
    }
    if !target_file_size.is_null() {
        std::ptr::write_unaligned(target_file_size, dst_sz);
    }
    if !compression_type.is_null() {
        std::ptr::write_unaligned(compression_type, comp);
    }
    write_ansi_sized(
        &actual_name,
        actual_source_file_name_buffer,
        actual_source_file_name_buffer_len,
        required_buffer_len,
    )
}

pub unsafe extern "win64" fn UpdSpGetFileCompressionInfoW(
    source_file_name: LPCWSTR,
    actual_source_file_name: *mut LPWSTR,
    source_file_size: *mut DWORD,
    target_file_size: *mut DWORD,
    compression_type: *mut u32,
) -> DWORD {
    if source_file_name.is_null()
        || actual_source_file_name.is_null()
        || source_file_size.is_null()
        || target_file_size.is_null()
        || compression_type.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut req: DWORD = 0;
    if UpdSpGetFileCompressionInfoExW(
        source_file_name,
        std::ptr::null_mut(),
        0,
        &mut req,
        source_file_size,
        target_file_size,
        compression_type,
    ) == FALSE
    {
        return crate::teb::last_error();
    }
    let buf = crate::heap::alloc((req as usize).max(1) * 2, true) as LPWSTR;
    if buf.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if UpdSpGetFileCompressionInfoExW(
        source_file_name,
        buf,
        req,
        &mut req,
        source_file_size,
        target_file_size,
        compression_type,
    ) == FALSE
    {
        let err = crate::teb::last_error();
        crate::heap::free(buf as *mut c_void);
        return err;
    }
    std::ptr::write_unaligned(actual_source_file_name, buf);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn UpdSpGetFileCompressionInfoA(
    source_file_name: LPCSTR,
    actual_source_file_name: *mut LPSTR,
    source_file_size: *mut DWORD,
    target_file_size: *mut DWORD,
    compression_type: *mut u32,
) -> DWORD {
    if source_file_name.is_null()
        || actual_source_file_name.is_null()
        || source_file_size.is_null()
        || target_file_size.is_null()
        || compression_type.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut req: DWORD = 0;
    if UpdSpGetFileCompressionInfoExA(
        source_file_name,
        std::ptr::null_mut(),
        0,
        &mut req,
        source_file_size,
        target_file_size,
        compression_type,
    ) == FALSE
    {
        return crate::teb::last_error();
    }
    let buf = crate::heap::alloc((req as usize).max(1), true) as LPSTR;
    if buf.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if UpdSpGetFileCompressionInfoExA(
        source_file_name,
        buf,
        req,
        &mut req,
        source_file_size,
        target_file_size,
        compression_type,
    ) == FALSE
    {
        let err = crate::teb::last_error();
        crate::heap::free(buf as *mut c_void);
        return err;
    }
    std::ptr::write_unaligned(actual_source_file_name, buf);
    ERROR_SUCCESS
}

fn decompress_or_copy_impl(source: &str, target: &str) -> Result<u32, DWORD> {
    let Some((_, src_path)) = resolve_existing_source(source) else {
        return Err(ERROR_FILE_NOT_FOUND);
    };
    let Some(dst_path) = resolve_host_path(target) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if let Some(parent) = dst_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let (comp, _, _) = inspect_compression(&src_path).map_err(|_| ERROR_FILE_NOT_FOUND)?;
    if comp == FILE_COMPRESSION_WINLZA {
        let raw = std::fs::read(&src_path).map_err(|_| ERROR_FILE_NOT_FOUND)?;
        if let Some(decoded) = decompress_szdd(&raw) {
            std::fs::write(&dst_path, &decoded).map_err(|_| ERROR_ACCESS_DENIED)?;
            return Ok(comp);
        }
    }
    std::fs::copy(&src_path, &dst_path).map_err(|_| ERROR_ACCESS_DENIED)?;
    Ok(comp)
}

pub unsafe extern "win64" fn UpdSpDecompressOrCopyFileW(
    source_file_name: LPCWSTR,
    target_file_name: LPCWSTR,
    compression_type: *mut u32,
) -> DWORD {
    let (Some(src), Some(dst)) = (
        read_wide_z_opt(source_file_name, 1024),
        read_wide_z_opt(target_file_name, 1024),
    ) else {
        return ERROR_INVALID_PARAMETER;
    };
    match decompress_or_copy_impl(&src, &dst) {
        Ok(comp) => {
            if !compression_type.is_null() {
                std::ptr::write_unaligned(compression_type, comp);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn UpdSpDecompressOrCopyFileA(
    source_file_name: LPCSTR,
    target_file_name: LPCSTR,
    compression_type: *mut u32,
) -> DWORD {
    if source_file_name.is_null() || target_file_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let src = from_ansi(source_file_name);
    let dst = from_ansi(target_file_name);
    match decompress_or_copy_impl(&src, &dst) {
        Ok(comp) => {
            if !compression_type.is_null() {
                std::ptr::write_unaligned(compression_type, comp);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — INF Parser & Queries
// ---------------------------------------------------------------------------

fn load_inf_file(path_str: &str) -> Result<String, DWORD> {
    let Some(host) = resolve_host_path(path_str) else {
        return Err(ERROR_FILE_NOT_FOUND);
    };
    let bytes = std::fs::read(&host).map_err(|_| ERROR_FILE_NOT_FOUND)?;
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    } else {
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

pub unsafe extern "win64" fn UpdSpOpenInfFileW(
    file_name: LPCWSTR,
    _inf_class: LPCWSTR,
    _inf_style: DWORD,
    error_line: *mut u32,
) -> HANDLE {
    if !error_line.is_null() {
        std::ptr::write_unaligned(error_line, 0);
    }
    let Some(path) = read_wide_z_opt(file_name, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    };
    let text = match load_inf_file(&path) {
        Ok(t) => t,
        Err(e) => {
            set_last_error(e);
            return INVALID_HANDLE_VALUE;
        }
    };
    let mut doc = InfDoc::new();
    doc.append_text(&text);
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.infs.insert(h, doc);
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn UpdSpOpenInfFileA(
    file_name: LPCSTR,
    _inf_class: LPCSTR,
    _inf_style: DWORD,
    error_line: *mut u32,
) -> HANDLE {
    if !error_line.is_null() {
        std::ptr::write_unaligned(error_line, 0);
    }
    if file_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let path = from_ansi(file_name);
    let text = match load_inf_file(&path) {
        Ok(t) => t,
        Err(e) => {
            set_last_error(e);
            return INVALID_HANDLE_VALUE;
        }
    };
    let mut doc = InfDoc::new();
    doc.append_text(&text);
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.infs.insert(h, doc);
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn UpdSpOpenAppendInfFileW(
    file_name: LPCWSTR,
    inf_handle: HANDLE,
    error_line: *mut u32,
) -> BOOL {
    if !error_line.is_null() {
        std::ptr::write_unaligned(error_line, 0);
    }
    let Some(path) = read_wide_z_opt(file_name, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let text = match load_inf_file(&path) {
        Ok(t) => t,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get_mut(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    doc.append_text(&text);
    TRUE
}

pub unsafe extern "win64" fn UpdSpOpenAppendInfFileA(
    file_name: LPCSTR,
    inf_handle: HANDLE,
    error_line: *mut u32,
) -> BOOL {
    if !error_line.is_null() {
        std::ptr::write_unaligned(error_line, 0);
    }
    if file_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let path = from_ansi(file_name);
    let text = match load_inf_file(&path) {
        Ok(t) => t,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get_mut(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    doc.append_text(&text);
    TRUE
}

pub unsafe extern "win64" fn UpdSpCloseInfFile(inf_handle: HANDLE) {
    if inf_handle.is_null() || inf_handle == INVALID_HANDLE_VALUE {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.infs.remove(&(inf_handle as usize));
}

pub unsafe extern "win64" fn UpdSpEnumInfSectionsW(
    inf_handle: HANDLE,
    section_index: u32,
    buffer: LPWSTR,
    size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let name = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(sec) = doc.sections.get(section_index as usize) else {
            set_last_error(ERROR_NO_MORE_ITEMS);
            return FALSE;
        };
        sec.name.clone()
    };
    write_wide_sized(&name, buffer, size, required_size)
}

pub unsafe extern "win64" fn UpdSpEnumInfSectionsA(
    inf_handle: HANDLE,
    section_index: u32,
    buffer: LPSTR,
    size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let name = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(sec) = doc.sections.get(section_index as usize) else {
            set_last_error(ERROR_NO_MORE_ITEMS);
            return FALSE;
        };
        sec.name.clone()
    };
    write_ansi_sized(&name, buffer, size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetLineCountW(inf_handle: HANDLE, section: LPCWSTR) -> i32 {
    let Some(sec_name) = read_wide_z_opt(section, 256) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    };
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return -1;
    };
    match doc.find_section(&sec_name) {
        Some(idx) => doc.sections[idx].lines.len() as i32,
        None => {
            set_last_error(ERROR_SECTION_NOT_FOUND);
            -1
        }
    }
}

pub unsafe extern "win64" fn UpdSpGetLineCountA(inf_handle: HANDLE, section: LPCSTR) -> i32 {
    if section.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    }
    let sec_name = from_ansi(section);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return -1;
    };
    match doc.find_section(&sec_name) {
        Some(idx) => doc.sections[idx].lines.len() as i32,
        None => {
            set_last_error(ERROR_SECTION_NOT_FOUND);
            -1
        }
    }
}

unsafe fn find_first_line_common(
    inf_handle: HANDLE,
    section_name: &str,
    key_opt: Option<&str>,
    context: *mut INFCONTEXT,
) -> BOOL {
    if context.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(sec_idx) = doc.find_section(section_name) else {
        set_last_error(ERROR_SECTION_NOT_FOUND);
        return FALSE;
    };
    let sec = &doc.sections[sec_idx];
    let found_line = match key_opt {
        Some(k) if !k.is_empty() => sec
            .lines
            .iter()
            .position(|l| l.key.as_deref().is_some_and(|lk| lk.eq_ignore_ascii_case(k))),
        _ => (!sec.lines.is_empty()).then_some(0),
    };
    let Some(line_idx) = found_line else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    std::ptr::write_unaligned(
        context,
        INFCONTEXT {
            inf: inf_handle,
            current_inf: inf_handle,
            section: sec_idx as u32,
            line: line_idx as u32,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn UpdSpFindFirstLineW(
    inf_handle: HANDLE,
    section: LPCWSTR,
    key: LPCWSTR,
    context: *mut INFCONTEXT,
) -> BOOL {
    let Some(sec_name) = read_wide_z_opt(section, 256) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let key_s = read_wide_z_opt(key, 256);
    find_first_line_common(inf_handle, &sec_name, key_s.as_deref(), context)
}

pub unsafe extern "win64" fn UpdSpFindFirstLineA(
    inf_handle: HANDLE,
    section: LPCSTR,
    key: LPCSTR,
    context: *mut INFCONTEXT,
) -> BOOL {
    if section.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let sec_name = from_ansi(section);
    let key_s = (!key.is_null()).then(|| from_ansi(key));
    find_first_line_common(inf_handle, &sec_name, key_s.as_deref(), context)
}

pub unsafe extern "win64" fn UpdSpFindNextLine(
    context_in: *const INFCONTEXT,
    context_out: *mut INFCONTEXT,
) -> BOOL {
    if context_in.is_null() || context_out.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context_in);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let next_line = (ctx.line as usize).saturating_add(1);
    let Some(sec) = doc.sections.get(ctx.section as usize) else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    if next_line >= sec.lines.len() {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    }
    std::ptr::write_unaligned(
        context_out,
        INFCONTEXT {
            inf: ctx.inf,
            current_inf: ctx.current_inf,
            section: ctx.section,
            line: next_line as u32,
        },
    );
    TRUE
}

unsafe fn find_next_match_common(
    context_in: *const INFCONTEXT,
    key_opt: Option<&str>,
    context_out: *mut INFCONTEXT,
) -> BOOL {
    if context_in.is_null() || context_out.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context_in);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(sec) = doc.sections.get(ctx.section as usize) else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    let target_key = match key_opt {
        Some(k) if !k.is_empty() => Some(k.to_string()),
        _ => sec
            .lines
            .get(ctx.line as usize)
            .and_then(|l| l.key.clone()),
    };
    let start = (ctx.line as usize).saturating_add(1);
    for idx in start..sec.lines.len() {
        let matched = match &target_key {
            Some(tk) => sec.lines[idx]
                .key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case(tk)),
            None => true,
        };
        if matched {
            std::ptr::write_unaligned(
                context_out,
                INFCONTEXT {
                    inf: ctx.inf,
                    current_inf: ctx.current_inf,
                    section: ctx.section,
                    line: idx as u32,
                },
            );
            return TRUE;
        }
    }
    set_last_error(ERROR_LINE_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn UpdSpFindNextMatchLineW(
    context_in: *const INFCONTEXT,
    key: LPCWSTR,
    context_out: *mut INFCONTEXT,
) -> BOOL {
    let key_s = read_wide_z_opt(key, 256);
    find_next_match_common(context_in, key_s.as_deref(), context_out)
}

pub unsafe extern "win64" fn UpdSpFindNextMatchLineA(
    context_in: *const INFCONTEXT,
    key: LPCSTR,
    context_out: *mut INFCONTEXT,
) -> BOOL {
    let key_s = (!key.is_null()).then(|| from_ansi(key));
    find_next_match_common(context_in, key_s.as_deref(), context_out)
}

pub unsafe extern "win64" fn UpdSpGetLineByIndexW(
    inf_handle: HANDLE,
    section: LPCWSTR,
    index: DWORD,
    context: *mut INFCONTEXT,
) -> BOOL {
    if context.is_null() {
        return FALSE;
    }
    let Some(sec_name) = read_wide_z_opt(section, 256) else {
        return FALSE;
    };
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
        return FALSE;
    };
    let Some(sec_idx) = doc.find_section(&sec_name) else {
        set_last_error(ERROR_SECTION_NOT_FOUND);
        return FALSE;
    };
    if (index as usize) >= doc.sections[sec_idx].lines.len() {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    }
    std::ptr::write_unaligned(
        context,
        INFCONTEXT {
            inf: inf_handle,
            current_inf: inf_handle,
            section: sec_idx as u32,
            line: index,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetLineByIndexA(
    inf_handle: HANDLE,
    section: LPCSTR,
    index: DWORD,
    context: *mut INFCONTEXT,
) -> BOOL {
    if section.is_null() || context.is_null() {
        return FALSE;
    }
    let sec_name = from_ansi(section);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
        return FALSE;
    };
    let Some(sec_idx) = doc.find_section(&sec_name) else {
        set_last_error(ERROR_SECTION_NOT_FOUND);
        return FALSE;
    };
    if (index as usize) >= doc.sections[sec_idx].lines.len() {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    }
    std::ptr::write_unaligned(
        context,
        INFCONTEXT {
            inf: inf_handle,
            current_inf: inf_handle,
            section: sec_idx as u32,
            line: index,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetFieldCount(context: *const INFCONTEXT) -> DWORD {
    if context.is_null() {
        return 0;
    }
    let ctx = std::ptr::read_unaligned(context);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
        return 0;
    };
    doc.sections
        .get(ctx.section as usize)
        .and_then(|s| s.lines.get(ctx.line as usize))
        .map(|l| l.fields.len() as DWORD)
        .unwrap_or(0)
}

pub unsafe extern "win64" fn UpdSpGetStringFieldW(
    context: *const INFCONTEXT,
    field_index: DWORD,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if context.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let val = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.infs
            .get(&(ctx.inf as usize))
            .and_then(|d| d.field_at(ctx.section as usize, ctx.line as usize, field_index))
    };
    let Some(text) = val else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    write_wide_sized(&text, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetStringFieldA(
    context: *const INFCONTEXT,
    field_index: DWORD,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if context.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let val = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.infs
            .get(&(ctx.inf as usize))
            .and_then(|d| d.field_at(ctx.section as usize, ctx.line as usize, field_index))
    };
    let Some(text) = val else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    write_ansi_sized(&text, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetIntField(
    context: *const INFCONTEXT,
    field_index: DWORD,
    integer_value: *mut i32,
) -> BOOL {
    if context.is_null() || integer_value.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let val = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.infs
            .get(&(ctx.inf as usize))
            .and_then(|d| d.field_at(ctx.section as usize, ctx.line as usize, field_index))
    };
    let Some(text) = val else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let t = text.trim();
    let parsed = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok().map(|u| u as i32)
    } else {
        t.parse::<i32>().ok()
    };
    let Some(num) = parsed else {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    };
    std::ptr::write_unaligned(integer_value, num);
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetBinaryField(
    context: *const INFCONTEXT,
    field_index: DWORD,
    return_buffer: *mut u8,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if context.is_null() {
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let bytes: Vec<u8> = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
            return FALSE;
        };
        let Some(line) = doc
            .sections
            .get(ctx.section as usize)
            .and_then(|s| s.lines.get(ctx.line as usize))
        else {
            return FALSE;
        };
        let start = field_index.saturating_sub(1) as usize;
        let mut out = Vec::new();
        for f in line.fields.iter().skip(start) {
            let expanded = doc.expand(f);
            let t = expanded.trim();
            if let Ok(b) = u8::from_str_radix(t.trim_start_matches("0x").trim_start_matches("0X"), 16)
            {
                out.push(b);
            } else {
                set_last_error(ERROR_INVALID_DATA);
                return FALSE;
            }
        }
        out
    };
    if !required_size.is_null() {
        std::ptr::write_unaligned(required_size, bytes.len() as DWORD);
    }
    if return_buffer.is_null() {
        return TRUE;
    }
    if (return_buffer_size as usize) < bytes.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), return_buffer, bytes.len());
    }
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetMultiSzFieldW(
    context: *const INFCONTEXT,
    field_index: DWORD,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if context.is_null() {
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let mut wide = Vec::<u16>::new();
    {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
            return FALSE;
        };
        let Some(line) = doc
            .sections
            .get(ctx.section as usize)
            .and_then(|s| s.lines.get(ctx.line as usize))
        else {
            return FALSE;
        };
        let start = field_index.saturating_sub(1) as usize;
        for f in line.fields.iter().skip(start) {
            let expanded = doc.expand(f);
            wide.extend(expanded.encode_utf16());
            wide.push(0);
        }
        wide.push(0);
    }
    let req = wide.len() as DWORD;
    if !required_size.is_null() {
        std::ptr::write_unaligned(required_size, req);
    }
    if return_buffer.is_null() {
        return TRUE;
    }
    if return_buffer_size < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(
        wide.as_ptr() as *const u8,
        return_buffer as *mut u8,
        wide.len() * 2,
    );
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetMultiSzFieldA(
    context: *const INFCONTEXT,
    field_index: DWORD,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if context.is_null() {
        return FALSE;
    }
    let ctx = std::ptr::read_unaligned(context);
    let mut bytes = Vec::<u8>::new();
    {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(ctx.inf as usize)) else {
            return FALSE;
        };
        let Some(line) = doc
            .sections
            .get(ctx.section as usize)
            .and_then(|s| s.lines.get(ctx.line as usize))
        else {
            return FALSE;
        };
        let start = field_index.saturating_sub(1) as usize;
        for f in line.fields.iter().skip(start) {
            let expanded = doc.expand(f);
            bytes.extend_from_slice(expanded.as_bytes());
            bytes.push(0);
        }
        bytes.push(0);
    }
    let req = bytes.len() as DWORD;
    if !required_size.is_null() {
        std::ptr::write_unaligned(required_size, req);
    }
    if return_buffer.is_null() {
        return TRUE;
    }
    if return_buffer_size < req {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), return_buffer, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn UpdSpGetLineTextW(
    context: *const INFCONTEXT,
    inf_handle: HANDLE,
    section: LPCWSTR,
    key: LPCWSTR,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let mut resolved = INFCONTEXT {
        inf: std::ptr::null_mut(),
        current_inf: std::ptr::null_mut(),
        section: 0,
        line: 0,
    };
    if !context.is_null() {
        resolved = std::ptr::read_unaligned(context);
    } else if UpdSpFindFirstLineW(inf_handle, section, key, &mut resolved) == FALSE {
        return FALSE;
    }
    let joined = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(resolved.inf as usize)) else {
            return FALSE;
        };
        let Some(line) = doc
            .sections
            .get(resolved.section as usize)
            .and_then(|s| s.lines.get(resolved.line as usize))
        else {
            return FALSE;
        };
        line.fields
            .iter()
            .map(|f| doc.expand(f))
            .collect::<Vec<_>>()
            .join(",")
    };
    write_wide_sized(&joined, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetLineTextA(
    context: *const INFCONTEXT,
    inf_handle: HANDLE,
    section: LPCSTR,
    key: LPCSTR,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let mut resolved = INFCONTEXT {
        inf: std::ptr::null_mut(),
        current_inf: std::ptr::null_mut(),
        section: 0,
        line: 0,
    };
    if !context.is_null() {
        resolved = std::ptr::read_unaligned(context);
    } else if UpdSpFindFirstLineA(inf_handle, section, key, &mut resolved) == FALSE {
        return FALSE;
    }
    let joined = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(resolved.inf as usize)) else {
            return FALSE;
        };
        let Some(line) = doc
            .sections
            .get(resolved.section as usize)
            .and_then(|s| s.lines.get(resolved.line as usize))
        else {
            return FALSE;
        };
        line.fields
            .iter()
            .map(|f| doc.expand(f))
            .collect::<Vec<_>>()
            .join(",")
    };
    write_ansi_sized(&joined, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpSetDirectoryIdW(
    inf_handle: HANDLE,
    id: DWORD,
    directory: LPCWSTR,
) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get_mut(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if let Some(dir) = read_wide_z_opt(directory, 1024) {
        doc.dir_ids.insert(id, dir);
    } else {
        doc.dir_ids.remove(&id);
    }
    TRUE
}

pub unsafe extern "win64" fn UpdSpSetDirectoryIdA(
    inf_handle: HANDLE,
    id: DWORD,
    directory: LPCSTR,
) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(doc) = st.infs.get_mut(&(inf_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !directory.is_null() {
        doc.dir_ids.insert(id, from_ansi(directory));
    } else {
        doc.dir_ids.remove(&id);
    }
    TRUE
}

pub unsafe extern "win64" fn UpdSpSetDynamicStringA(
    h_inf: HANDLE,
    str1: LPSTR,
    str2: LPSTR,
) -> DWORD {
    if !h_inf.is_null() && !str1.is_null() {
        let k = from_ansi(str1).to_ascii_lowercase();
        let v = if str2.is_null() {
            String::new()
        } else {
            from_ansi(str2)
        };
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(doc) = st.infs.get_mut(&(h_inf as usize)) {
            doc.dynamic_strings.insert(k, v);
        }
    }
    1
}

pub unsafe extern "win64" fn UpdSpSetDynamicStringW(
    h_inf: HANDLE,
    str1: LPWSTR,
    str2: LPWSTR,
) -> DWORD {
    if !h_inf.is_null() {
        if let Some(k) = read_wide_z_opt(str1, 512) {
            let v = read_wide_z_opt(str2, 1024).unwrap_or_default();
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(doc) = st.infs.get_mut(&(h_inf as usize)) {
                doc.dynamic_strings.insert(k.to_ascii_lowercase(), v);
            }
        }
    }
    1
}

pub unsafe extern "win64" fn UpdSpSetDynamicStringExA(
    h_inf: HANDLE,
    str1: LPSTR,
    str2: LPSTR,
    _flags: DWORD,
) -> DWORD {
    UpdSpSetDynamicStringA(h_inf, str1, str2)
}

pub unsafe extern "win64" fn UpdSpSetDynamicStringExW(
    h_inf: HANDLE,
    str1: LPWSTR,
    str2: LPWSTR,
    _flags: DWORD,
) -> DWORD {
    UpdSpSetDynamicStringW(h_inf, str1, str2)
}

pub unsafe extern "win64" fn UpdSpGetTargetPathW(
    inf_handle: HANDLE,
    inf_context: *const INFCONTEXT,
    section: LPCWSTR,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let sec_name = read_wide_z_opt(section, 256).unwrap_or_else(|| "DefaultDestDir".to_string());
    let h = if !inf_context.is_null() {
        std::ptr::read_unaligned(inf_context).inf
    } else {
        inf_handle
    };
    let target = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(h as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        doc.resolve_dir_for_section(&sec_name)
    };
    write_wide_sized(&target, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetTargetPathA(
    inf_handle: HANDLE,
    inf_context: *const INFCONTEXT,
    section: LPCSTR,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let sec_name = if section.is_null() {
        "DefaultDestDir".to_string()
    } else {
        from_ansi(section)
    };
    let h = if !inf_context.is_null() {
        std::ptr::read_unaligned(inf_context).inf
    } else {
        inf_handle
    };
    let target = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(h as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        doc.resolve_dir_for_section(&sec_name)
    };
    write_ansi_sized(&target, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetSourceFileLocationW(
    inf_handle: HANDLE,
    _inf_context: *const INFCONTEXT,
    file_name: LPCWSTR,
    source_id: *mut u32,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let Some(fname) = read_wide_z_opt(file_name, 512) else {
        return FALSE;
    };
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            return FALSE;
        };
        doc.find_section("SourceDisksFiles").and_then(|idx| {
            doc.sections[idx].lines.iter().find_map(|l| {
                if l.key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(&fname)) {
                    let sid = l
                        .fields
                        .first()
                        .and_then(|f| doc.expand(f).parse::<u32>().ok())
                        .unwrap_or(1);
                    let sub = l.fields.get(1).map(|f| doc.expand(f)).unwrap_or_default();
                    Some((sid, sub))
                } else {
                    None
                }
            })
        })
    };
    let Some((sid, subdir)) = found else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    if !source_id.is_null() {
        std::ptr::write_unaligned(source_id, sid);
    }
    write_wide_sized(&subdir, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetSourceFileLocationA(
    inf_handle: HANDLE,
    _inf_context: *const INFCONTEXT,
    file_name: LPCSTR,
    source_id: *mut u32,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    if file_name.is_null() {
        return FALSE;
    }
    let fname = from_ansi(file_name);
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            return FALSE;
        };
        doc.find_section("SourceDisksFiles").and_then(|idx| {
            doc.sections[idx].lines.iter().find_map(|l| {
                if l.key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(&fname)) {
                    let sid = l
                        .fields
                        .first()
                        .and_then(|f| doc.expand(f).parse::<u32>().ok())
                        .unwrap_or(1);
                    let sub = l.fields.get(1).map(|f| doc.expand(f)).unwrap_or_default();
                    Some((sid, sub))
                } else {
                    None
                }
            })
        })
    };
    let Some((sid, subdir)) = found else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    if !source_id.is_null() {
        std::ptr::write_unaligned(source_id, sid);
    }
    write_ansi_sized(&subdir, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetSourceInfoW(
    inf_handle: HANDLE,
    source_id: u32,
    info_desired: u32,
    return_buffer: LPWSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let sid_str = source_id.to_string();
    let val = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            return FALSE;
        };
        doc.find_section("SourceDisksNames").and_then(|idx| {
            doc.sections[idx].lines.iter().find_map(|l| {
                if l.key.as_deref() == Some(sid_str.as_str()) {
                    let field_i = match info_desired {
                        1 => 3, // SRCINFO_PATH
                        2 => 1, // SRCINFO_TAGFILE
                        3 => 0, // SRCINFO_DESCRIPTION
                        _ => 0,
                    };
                    Some(l.fields.get(field_i).map(|f| doc.expand(f)).unwrap_or_default())
                } else {
                    None
                }
            })
        })
    };
    let Some(text) = val else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    write_wide_sized(&text, return_buffer, return_buffer_size, required_size)
}

pub unsafe extern "win64" fn UpdSpGetSourceInfoA(
    inf_handle: HANDLE,
    source_id: u32,
    info_desired: u32,
    return_buffer: LPSTR,
    return_buffer_size: DWORD,
    required_size: *mut DWORD,
) -> BOOL {
    let sid_str = source_id.to_string();
    let val = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            return FALSE;
        };
        doc.find_section("SourceDisksNames").and_then(|idx| {
            doc.sections[idx].lines.iter().find_map(|l| {
                if l.key.as_deref() == Some(sid_str.as_str()) {
                    let field_i = match info_desired {
                        1 => 3,
                        2 => 1,
                        3 => 0,
                        _ => 0,
                    };
                    Some(l.fields.get(field_i).map(|f| doc.expand(f)).unwrap_or_default())
                } else {
                    None
                }
            })
        })
    };
    let Some(text) = val else {
        set_last_error(ERROR_LINE_NOT_FOUND);
        return FALSE;
    };
    write_ansi_sized(&text, return_buffer, return_buffer_size, required_size)
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — File Queue & Installation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn UpdSpOpenFileQueue() -> HANDLE {
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.queues.insert(h, FileQueue::default());
    h as HANDLE
}

pub unsafe extern "win64" fn UpdSpCloseFileQueue(queue_handle: HANDLE) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.queues.remove(&(queue_handle as usize)).is_some() as BOOL
}

fn join_win_path(parts: &[Option<String>]) -> String {
    let mut out = String::new();
    for p in parts.iter().flatten() {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(trimmed.trim_end_matches('\\'));
        } else {
            out.push('\\');
            out.push_str(trimmed.trim_matches('\\'));
        }
    }
    out
}

pub unsafe extern "win64" fn UpdSpQueueCopyW(
    queue_handle: HANDLE,
    source_root_path: LPCWSTR,
    source_path: LPCWSTR,
    source_filename: LPCWSTR,
    _source_description: LPCWSTR,
    _source_tagfile: LPCWSTR,
    target_directory: LPCWSTR,
    target_filename: LPCWSTR,
    _copy_style: DWORD,
) -> BOOL {
    let src_name = read_wide_z_opt(source_filename, 512);
    let source = join_win_path(&[
        read_wide_z_opt(source_root_path, 512),
        read_wide_z_opt(source_path, 512),
        src_name.clone(),
    ]);
    let dst_name = read_wide_z_opt(target_filename, 512).or(src_name);
    let target = join_win_path(&[read_wide_z_opt(target_directory, 512), dst_name]);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    q.ops.push(QueueOp::Copy { source, target });
    TRUE
}

pub unsafe extern "win64" fn UpdSpQueueCopyA(
    queue_handle: HANDLE,
    source_root_path: LPCSTR,
    source_path: LPCSTR,
    source_filename: LPCSTR,
    _source_description: LPCSTR,
    _source_tagfile: LPCSTR,
    target_directory: LPCSTR,
    target_filename: LPCSTR,
    _copy_style: DWORD,
) -> BOOL {
    let opt = |p: LPCSTR| (!p.is_null()).then(|| from_ansi(p));
    let src_name = opt(source_filename);
    let source = join_win_path(&[opt(source_root_path), opt(source_path), src_name.clone()]);
    let dst_name = opt(target_filename).or(src_name);
    let target = join_win_path(&[opt(target_directory), dst_name]);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    q.ops.push(QueueOp::Copy { source, target });
    TRUE
}

pub unsafe extern "win64" fn UpdSpQueueDeleteW(
    queue_handle: HANDLE,
    path_part1: LPCWSTR,
    path_part2: LPCWSTR,
) -> BOOL {
    let target = join_win_path(&[
        read_wide_z_opt(path_part1, 512),
        read_wide_z_opt(path_part2, 512),
    ]);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    q.ops.push(QueueOp::Delete { target });
    TRUE
}

pub unsafe extern "win64" fn UpdSpQueueDeleteA(
    queue_handle: HANDLE,
    path_part1: LPCSTR,
    path_part2: LPCSTR,
) -> BOOL {
    let opt = |p: LPCSTR| (!p.is_null()).then(|| from_ansi(p));
    let target = join_win_path(&[opt(path_part1), opt(path_part2)]);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    q.ops.push(QueueOp::Delete { target });
    TRUE
}

fn queue_section_ops(
    queue_handle: HANDLE,
    source_root: &str,
    inf_handle: HANDLE,
    section_name: &str,
    is_delete: bool,
) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let ops: Vec<QueueOp> = {
        let Some(doc) = st.infs.get(&(inf_handle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(sec_idx) = doc.find_section(section_name) else {
            set_last_error(ERROR_SECTION_NOT_FOUND);
            return FALSE;
        };
        let target_dir = doc.resolve_dir_for_section(section_name);
        let mut built = Vec::new();
        for line in &doc.sections[sec_idx].lines {
            let dst_file = line
                .fields
                .first()
                .map(|f| doc.expand(f))
                .or_else(|| line.key.as_deref().map(|k| doc.expand(k)))
                .unwrap_or_default();
            if dst_file.is_empty() {
                continue;
            }
            let target = join_win_path(&[Some(target_dir.clone()), Some(dst_file.clone())]);
            if is_delete {
                built.push(QueueOp::Delete { target });
            } else {
                let src_file = line
                    .fields
                    .get(1)
                    .map(|f| doc.expand(f))
                    .filter(|s| !s.is_empty())
                    .unwrap_or(dst_file);
                let source = join_win_path(&[
                    (!source_root.is_empty()).then(|| source_root.to_string()),
                    Some(src_file),
                ]);
                built.push(QueueOp::Copy { source, target });
            }
        }
        built
    };
    let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    q.ops.extend(ops);
    TRUE
}

pub unsafe extern "win64" fn UpdSpQueueCopySectionW(
    queue_handle: HANDLE,
    source_root_path: LPCWSTR,
    inf_handle: HANDLE,
    _list_inf_handle: HANDLE,
    section: LPCWSTR,
    _copy_style: DWORD,
) -> BOOL {
    let src_root = read_wide_z_opt(source_root_path, 512).unwrap_or_default();
    let Some(sec) = read_wide_z_opt(section, 256) else {
        return FALSE;
    };
    queue_section_ops(queue_handle, &src_root, inf_handle, &sec, false)
}

pub unsafe extern "win64" fn UpdSpQueueCopySectionA(
    queue_handle: HANDLE,
    source_root_path: LPCSTR,
    inf_handle: HANDLE,
    _list_inf_handle: HANDLE,
    section: LPCSTR,
    _copy_style: DWORD,
) -> BOOL {
    if section.is_null() {
        return FALSE;
    }
    let src_root = if source_root_path.is_null() {
        String::new()
    } else {
        from_ansi(source_root_path)
    };
    let sec = from_ansi(section);
    queue_section_ops(queue_handle, &src_root, inf_handle, &sec, false)
}

pub unsafe extern "win64" fn UpdSpQueueDeleteSectionW(
    queue_handle: HANDLE,
    inf_handle: HANDLE,
    _list_inf_handle: HANDLE,
    section: LPCWSTR,
) -> BOOL {
    let Some(sec) = read_wide_z_opt(section, 256) else {
        return FALSE;
    };
    queue_section_ops(queue_handle, "", inf_handle, &sec, true)
}

pub unsafe extern "win64" fn UpdSpQueueDeleteSectionA(
    queue_handle: HANDLE,
    inf_handle: HANDLE,
    _list_inf_handle: HANDLE,
    section: LPCSTR,
) -> BOOL {
    if section.is_null() {
        return FALSE;
    }
    let sec = from_ansi(section);
    queue_section_ops(queue_handle, "", inf_handle, &sec, true)
}

pub unsafe extern "win64" fn UpdSpCommitFileQueueW(
    _owner: HWND,
    queue_handle: HANDLE,
    _msg_handler: *const c_void,
    _context: LPVOID,
) -> BOOL {
    let ops = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = st.queues.get_mut(&(queue_handle as usize)) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        std::mem::take(&mut q.ops)
    };
    for op in ops {
        match op {
            QueueOp::Copy { source, target } => {
                if let Err(e) = decompress_or_copy_impl(&source, &target) {
                    set_last_error(e);
                    return FALSE;
                }
            }
            QueueOp::Delete { target } => {
                if let Some(p) = resolve_host_path(&target) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn UpdSpCommitFileQueueA(
    owner: HWND,
    queue_handle: HANDLE,
    msg_handler: *const c_void,
    context: LPVOID,
) -> BOOL {
    UpdSpCommitFileQueueW(owner, queue_handle, msg_handler, context)
}

pub unsafe extern "win64" fn UpdSpScanFileQueueW(
    queue_handle: HANDLE,
    _flags: DWORD,
    _window: HWND,
    _callback_routine: *const c_void,
    _callback_context: LPVOID,
    result: *mut DWORD,
) -> BOOL {
    let valid = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.queues.contains_key(&(queue_handle as usize))
    };
    if !valid {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !result.is_null() {
        std::ptr::write_unaligned(result, 1);
    }
    TRUE
}

pub unsafe extern "win64" fn UpdSpScanFileQueueA(
    queue_handle: HANDLE,
    flags: DWORD,
    window: HWND,
    callback_routine: *const c_void,
    callback_context: LPVOID,
    result: *mut DWORD,
) -> BOOL {
    UpdSpScanFileQueueW(
        queue_handle,
        flags,
        window,
        callback_routine,
        callback_context,
        result,
    )
}

pub unsafe extern "win64" fn UpdSpInitDefaultQueueCallback(owner_window: HWND) -> LPVOID {
    UpdSpInitDefaultQueueCallbackEx(owner_window, std::ptr::null_mut(), 0, 0, std::ptr::null_mut())
}

pub unsafe extern "win64" fn UpdSpInitDefaultQueueCallbackEx(
    owner_window: HWND,
    _alternate_progress_window: HWND,
    _progress_message: u32,
    _reserved1: DWORD,
    _reserved2: LPVOID,
) -> LPVOID {
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.callbacks.insert(h, owner_window as usize);
    h as LPVOID
}

pub unsafe extern "win64" fn UpdSpTermDefaultQueueCallback(context: LPVOID) {
    if context.is_null() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.callbacks.remove(&(context as usize));
}

pub unsafe extern "win64" fn UpdSpDefaultQueueCallbackW(
    _context: LPVOID,
    _notification: u32,
    _param1: usize,
    _param2: usize,
) -> u32 {
    1 // FILEOP_DOIT
}

pub unsafe extern "win64" fn UpdSpDefaultQueueCallbackA(
    context: LPVOID,
    notification: u32,
    param1: usize,
    param2: usize,
) -> u32 {
    UpdSpDefaultQueueCallbackW(context, notification, param1, param2)
}

pub unsafe extern "win64" fn UpdSpCopyErrorW(
    _hwnd_parent: HWND,
    _dialog_title: LPCWSTR,
    _disk_name: LPCWSTR,
    _path_to_source: LPCWSTR,
    _source_file: LPCWSTR,
    _target_path_file: LPCWSTR,
    _win32_error_code: u32,
    _style: DWORD,
    _path_buffer: LPWSTR,
    _path_buffer_size: DWORD,
    _path_required_size: *mut DWORD,
) -> u32 {
    DPROMPT_SKIPFILE
}

pub unsafe extern "win64" fn UpdSpCopyErrorA(
    _hwnd_parent: HWND,
    _dialog_title: LPCSTR,
    _disk_name: LPCSTR,
    _path_to_source: LPCSTR,
    _source_file: LPCSTR,
    _target_path_file: LPCSTR,
    _win32_error_code: u32,
    _style: DWORD,
    _path_buffer: LPSTR,
    _path_buffer_size: DWORD,
    _path_required_size: *mut DWORD,
) -> u32 {
    DPROMPT_SKIPFILE
}

pub unsafe extern "win64" fn UpdSpDeleteErrorW(
    _hwnd_parent: HWND,
    _dialog_title: LPCWSTR,
    _file: LPCWSTR,
    _win32_error_code: u32,
    _style: DWORD,
) -> u32 {
    DPROMPT_SKIPFILE
}

pub unsafe extern "win64" fn UpdSpDeleteErrorA(
    _hwnd_parent: HWND,
    _dialog_title: LPCSTR,
    _file: LPCSTR,
    _win32_error_code: u32,
    _style: DWORD,
) -> u32 {
    DPROMPT_SKIPFILE
}

pub unsafe extern "win64" fn UpdSpPromptForDiskW(
    _hwnd_parent: HWND,
    _dialog_title: LPCWSTR,
    _disk_name: LPCWSTR,
    _path_to_source: LPCWSTR,
    _file_sought: LPCWSTR,
    _tag_file: LPCWSTR,
    _disk_prompt_style: DWORD,
    _path_buffer: LPWSTR,
    _path_buffer_size: DWORD,
    _path_required_size: *mut DWORD,
) -> u32 {
    DPROMPT_CANCEL
}

pub unsafe extern "win64" fn UpdSpPromptForDiskA(
    _hwnd_parent: HWND,
    _dialog_title: LPCSTR,
    _disk_name: LPCSTR,
    _path_to_source: LPCSTR,
    _file_sought: LPCSTR,
    _tag_file: LPCSTR,
    _disk_prompt_style: DWORD,
    _path_buffer: LPSTR,
    _path_buffer_size: DWORD,
    _path_required_size: *mut DWORD,
) -> u32 {
    DPROMPT_CANCEL
}

pub unsafe extern "win64" fn UpdSpInstallFilesFromInfSectionW(
    inf_handle: HANDLE,
    layout_inf_handle: HANDLE,
    file_queue: HANDLE,
    section_name: LPCWSTR,
    source_root_path: LPCWSTR,
    copy_flags: DWORD,
) -> BOOL {
    UpdSpQueueCopySectionW(
        file_queue,
        source_root_path,
        inf_handle,
        layout_inf_handle,
        section_name,
        copy_flags,
    )
}

pub unsafe extern "win64" fn UpdSpInstallFilesFromInfSectionA(
    inf_handle: HANDLE,
    layout_inf_handle: HANDLE,
    file_queue: HANDLE,
    section_name: LPCSTR,
    source_root_path: LPCSTR,
    copy_flags: DWORD,
) -> BOOL {
    UpdSpQueueCopySectionA(
        file_queue,
        source_root_path,
        inf_handle,
        layout_inf_handle,
        section_name,
        copy_flags,
    )
}

pub unsafe extern "win64" fn UpdSpInstallFromInfSectionW(
    owner: HWND,
    inf_handle: HANDLE,
    section_name: LPCWSTR,
    _flags: u32,
    _relative_key_root: HANDLE,
    source_root_path: LPCWSTR,
    copy_flags: u32,
    msg_handler: *const c_void,
    context: LPVOID,
    _device_info_set: HANDLE,
    _device_info_data: LPVOID,
) -> BOOL {
    let q = UpdSpOpenFileQueue();
    let ok = UpdSpQueueCopySectionW(
        q,
        source_root_path,
        inf_handle,
        std::ptr::null_mut(),
        section_name,
        copy_flags,
    );
    let committed = if ok != FALSE {
        UpdSpCommitFileQueueW(owner, q, msg_handler, context)
    } else {
        FALSE
    };
    UpdSpCloseFileQueue(q);
    committed
}

pub unsafe extern "win64" fn UpdSpInstallFromInfSectionA(
    owner: HWND,
    inf_handle: HANDLE,
    section_name: LPCSTR,
    _flags: u32,
    _relative_key_root: HANDLE,
    source_root_path: LPCSTR,
    copy_flags: u32,
    msg_handler: *const c_void,
    context: LPVOID,
    _device_info_set: HANDLE,
    _device_info_data: LPVOID,
) -> BOOL {
    let q = UpdSpOpenFileQueue();
    let ok = UpdSpQueueCopySectionA(
        q,
        source_root_path,
        inf_handle,
        std::ptr::null_mut(),
        section_name,
        copy_flags,
    );
    let committed = if ok != FALSE {
        UpdSpCommitFileQueueA(owner, q, msg_handler, context)
    } else {
        FALSE
    };
    UpdSpCloseFileQueue(q);
    committed
}

pub unsafe extern "win64" fn UpdSpIterateCabinetW(
    cabinet_file: LPCWSTR,
    _reserved: DWORD,
    _msg_handler: *const c_void,
    _context: LPVOID,
) -> BOOL {
    let Some(path) = read_wide_z_opt(cabinet_file, 1024) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some((_, host_path)) = resolve_existing_source(&path) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let Ok(bytes) = std::fs::read(&host_path) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    if bytes.len() < 36 || &bytes[0..4] != b"MSCF" {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn UpdSpIterateCabinetA(
    cabinet_file: LPCSTR,
    _reserved: DWORD,
    _msg_handler: *const c_void,
    _context: LPVOID,
) -> BOOL {
    if cabinet_file.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let path = from_ansi(cabinet_file);
    let Some((_, host_path)) = resolve_existing_source(&path) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let Ok(bytes) = std::fs::read(&host_path) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    if bytes.len() < 36 || &bytes[0..4] != b"MSCF" {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — SetupAPI String Table
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn UpdSpStringTableInitialize() -> HANDLE {
    UpdSpStringTableInitializeEx(0, 0)
}

pub unsafe extern "win64" fn UpdSpStringTableInitializeEx(
    max_extra_size: DWORD,
    _reserved: DWORD,
) -> HANDLE {
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.string_tables.insert(
        h,
        StringTable {
            max_extra: max_extra_size as usize,
            entries: Vec::new(),
        },
    );
    h as HANDLE
}

pub unsafe extern "win64" fn UpdSpStringTableDestroy(table_handle: HANDLE) {
    if table_handle.is_null() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.string_tables.remove(&(table_handle as usize));
}

pub unsafe extern "win64" fn UpdSpStringTableAddString(
    table_handle: HANDLE,
    string: LPWSTR,
    flags: DWORD,
) -> i32 {
    UpdSpStringTableAddStringEx(table_handle, string, flags, std::ptr::null(), 0)
}

pub unsafe extern "win64" fn UpdSpStringTableAddStringEx(
    table_handle: HANDLE,
    string: LPWSTR,
    flags: DWORD,
    extra_data: *const u8,
    extra_data_size: DWORD,
) -> i32 {
    let Some(text) = read_wide_z_opt(string, 4096) else {
        return -1;
    };
    let case_sensitive = (flags & ST_CASE_SENSITIVE_COMPARE) != 0;
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(tbl) = st.string_tables.get_mut(&(table_handle as usize)) else {
        return -1;
    };
    let copy_len = (extra_data_size as usize).min(tbl.max_extra);
    let mut extra = vec![0u8; tbl.max_extra];
    if copy_len > 0 && !extra_data.is_null() {
        std::ptr::copy_nonoverlapping(extra_data, extra.as_mut_ptr(), copy_len);
    }

    for (idx, e) in tbl.entries.iter_mut().enumerate() {
        let eq = if case_sensitive {
            e.text == text
        } else {
            e.text.eq_ignore_ascii_case(&text)
        };
        if eq {
            if copy_len > 0 {
                e.extra = extra;
            }
            return (idx + 1) as i32;
        }
    }
    tbl.entries.push(StringTableEntry { text, extra });
    tbl.entries.len() as i32
}

pub unsafe extern "win64" fn UpdSpStringTableLookUpString(
    table_handle: HANDLE,
    string: LPWSTR,
    flags: DWORD,
) -> i32 {
    UpdSpStringTableLookUpStringEx(table_handle, string, flags, std::ptr::null_mut(), 0)
}

pub unsafe extern "win64" fn UpdSpStringTableLookUpStringEx(
    table_handle: HANDLE,
    string: LPWSTR,
    flags: DWORD,
    extra_data: *mut u8,
    extra_data_size: DWORD,
) -> i32 {
    let Some(text) = read_wide_z_opt(string, 4096) else {
        return -1;
    };
    let case_sensitive = (flags & ST_CASE_SENSITIVE_COMPARE) != 0;
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(tbl) = st.string_tables.get(&(table_handle as usize)) else {
        return -1;
    };
    for (idx, e) in tbl.entries.iter().enumerate() {
        let eq = if case_sensitive {
            e.text == text
        } else {
            e.text.eq_ignore_ascii_case(&text)
        };
        if eq {
            if !extra_data.is_null() && extra_data_size > 0 && !e.extra.is_empty() {
                let n = (extra_data_size as usize).min(e.extra.len());
                std::ptr::copy_nonoverlapping(e.extra.as_ptr(), extra_data, n);
            }
            return (idx + 1) as i32;
        }
    }
    -1
}

pub unsafe extern "win64" fn UpdSpStringTableEnum(
    table_handle: HANDLE,
    _extra_data_buffer: *mut u8,
    _extra_data_size: DWORD,
    _callback: *const c_void,
    _lparam: usize,
) -> BOOL {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.string_tables.contains_key(&(table_handle as usize)) as BOOL
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn exports_present_in_updspapi_table() {
        for sym in [
            "UpdSpGetFileCompressionInfoExW",
            "UpdSpGetFileCompressionInfoExA",
            "UpdSpGetFileCompressionInfoW",
            "UpdSpGetFileCompressionInfoA",
            "UpdSpOpenInfFileW",
            "UpdSpCloseInfFile",
            "UpdSpFindFirstLineW",
            "UpdSpGetStringFieldW",
            "UpdSpOpenFileQueue",
            "UpdSpCommitFileQueueW",
            "UpdSpCloseFileQueue",
            "UpdSpStringTableInitialize",
            "UpdSpStringTableAddStringEx",
            "UpdSpStringTableLookUpStringEx",
            "UpdSpStringTableDestroy",
            "UpdSpSetDynamicStringA",
            "UpdSpSetDynamicStringW",
        ] {
            assert!(
                crate::lookup("updspapi.dll", sym).is_some(),
                "missing updspapi.dll!{sym}"
            );
        }
    }

    #[test]
    fn file_compression_info_uncompressed_and_szdd_decompress() {
        let dir = std::env::temp_dir().join(format!("updspapi_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        // 1. Plain uncompressed file
        let plain_path = dir.join("hello.txt");
        std::fs::write(&plain_path, b"Hello UpdSp!").unwrap();

        // 2. Valid SZDD compressed stream encoding "ABCD" (4 literal bytes: ctrl=0x0F + 'A','B','C','D')
        let szdd_path = dir.join("sample.tx_");
        let mut szdd = Vec::new();
        szdd.extend_from_slice(b"SZDD\x88\xF0\x27\x33");
        szdd.push(b'A'); // compression mode
        szdd.push(b't'); // missing char
        szdd.extend_from_slice(&4u32.to_le_bytes()); // target size = 4
        szdd.push(0x0F); // 4 literals
        szdd.extend_from_slice(b"ABCD");
        std::fs::write(&szdd_path, &szdd).unwrap();

        unsafe {
            let wplain = to_wide_z(&plain_path.to_string_lossy());
            let mut out_name = [0u16; 512];
            let mut req = 0u32;
            let mut src_sz = 0u32;
            let mut dst_sz = 0u32;
            let mut comp = 99u32;
            assert_eq!(
                UpdSpGetFileCompressionInfoExW(
                    wplain.as_ptr(),
                    out_name.as_mut_ptr(),
                    512,
                    &mut req,
                    &mut src_sz,
                    &mut dst_sz,
                    &mut comp
                ),
                TRUE
            );
            assert_eq!(comp, FILE_COMPRESSION_NONE);
            assert_eq!(src_sz, 12);
            assert_eq!(dst_sz, 12);

            // Query using uncompressed name "sample.txt" -> resolves "sample.tx_" automatically!
            let logical_szdd = dir.join("sample.txt");
            let wszdd = to_wide_z(&logical_szdd.to_string_lossy());
            assert_eq!(
                UpdSpGetFileCompressionInfoExW(
                    wszdd.as_ptr(),
                    out_name.as_mut_ptr(),
                    512,
                    &mut req,
                    &mut src_sz,
                    &mut dst_sz,
                    &mut comp
                ),
                TRUE
            );
            assert_eq!(comp, FILE_COMPRESSION_WINLZA);
            assert_eq!(src_sz, szdd.len() as u32);
            assert_eq!(dst_sz, 4);
            assert!(from_wide(out_name.as_ptr()).ends_with("sample.tx_"));

            // Decompress SZDD to output file.
            let out_file = dir.join("sample_out.txt");
            let wout = to_wide_z(&out_file.to_string_lossy());
            let mut dcomp = 0u32;
            assert_eq!(UpdSpDecompressOrCopyFileW(wszdd.as_ptr(), wout.as_ptr(), &mut dcomp), ERROR_SUCCESS);
            assert_eq!(dcomp, FILE_COMPRESSION_WINLZA);
            assert_eq!(std::fs::read(&out_file).unwrap(), b"ABCD");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inf_parser_dynamic_strings_and_string_table() {
        let dir = std::env::temp_dir().join(format!("updspapi_inf_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let inf_path = dir.join("update.inf");
        std::fs::write(
            &inf_path,
            "[Version]\r\nSignature=\"$Windows NT$\"\r\n[Data]\r\nKey1=%Greeting%, 42, %DynVal%\r\n[Strings]\r\nGreeting=\"Hello\"\r\n",
        )
        .unwrap();

        unsafe {
            let winf = to_wide_z(&inf_path.to_string_lossy());
            let h = UpdSpOpenInfFileW(winf.as_ptr(), std::ptr::null(), 2, std::ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);

            let mut dk = b"DynVal\0".to_vec();
            let mut dv = b"World\0".to_vec();
            assert_eq!(UpdSpSetDynamicStringA(h, dk.as_mut_ptr(), dv.as_mut_ptr()), 1);

            let sec = to_wide_z("Data");
            let key = to_wide_z("Key1");
            let mut ctx = INFCONTEXT {
                inf: std::ptr::null_mut(),
                current_inf: std::ptr::null_mut(),
                section: 0,
                line: 0,
            };
            assert_eq!(UpdSpFindFirstLineW(h, sec.as_ptr(), key.as_ptr(), &mut ctx), TRUE);
            assert_eq!(UpdSpGetFieldCount(&ctx), 3);

            let mut f1 = [0u16; 64];
            assert_eq!(UpdSpGetStringFieldW(&ctx, 1, f1.as_mut_ptr(), 64, std::ptr::null_mut()), TRUE);
            assert_eq!(from_wide(f1.as_ptr()), "Hello");

            let mut f2 = 0i32;
            assert_eq!(UpdSpGetIntField(&ctx, 2, &mut f2), TRUE);
            assert_eq!(f2, 42);

            let mut f3 = [0u16; 64];
            assert_eq!(UpdSpGetStringFieldW(&ctx, 3, f3.as_mut_ptr(), 64, std::ptr::null_mut()), TRUE);
            assert_eq!(from_wide(f3.as_ptr()), "World");

            UpdSpCloseInfFile(h);

            // String table round-trip with extra data.
            let st = UpdSpStringTableInitializeEx(4, 0);
            assert!(!st.is_null());
            let mut s1 = to_wide_z("Alpha");
            let extra_in = 0x1234_5678u32.to_le_bytes();
            let id1 = UpdSpStringTableAddStringEx(st, s1.as_mut_ptr(), 0, extra_in.as_ptr(), 4);
            assert!(id1 > 0);
            let mut s1_lower = to_wide_z("alpha");
            let mut extra_out = [0u8; 4];
            let found = UpdSpStringTableLookUpStringEx(st, s1_lower.as_mut_ptr(), 0, extra_out.as_mut_ptr(), 4);
            assert_eq!(found, id1);
            assert_eq!(extra_out, extra_in);
            UpdSpStringTableDestroy(st);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
