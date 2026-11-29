// Ported from Wine 11.23 dlls/npptools/ (LGPL-2.1-or-later)
//! `npptools.dll`: Microsoft Network Monitor NPP Blob, Heap, & Registry Utility Library.
//!
//! Exports all 60 symbols from `npptools.spec`:
//! - Real `NmHeap*` allocator backed by the Win32 process heap with max-size tracking.
//! - Real in-memory `HBLOB` hierarchical `(owner, category, tag) -> value` store
//!   supporting `CreateBlob`, `DestroyBlob`, `DuplicateBlob`, `LockBlob`, `UnlockBlob`,
//!   `MergeBlob`, `RemoveFromBlob`, typed getters/setters (`String`, `Strings`, `Bool`,
//!   `Dword`, `ClassID`, `MacAddress`, `NetworkInfo`, NPP filters/triggers), binary
//!   `MarshalBlob`/`UnMarshalBlob`, file I/O (`WriteBlobToFile`/`ReadBlobFromFile`/
//!   `WriteCrackedBlobToFile`), and Win32 registry persistence (`RegCreateBlobKey`,
//!   `RegOpenBlobKey`, `SubkeyExists`, `recursiveDeleteKey`, `setKeyAndValue`).

#![allow(non_snake_case)]

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExA, RegDeleteTreeA, RegOpenKeyExA, RegQueryValueExA, RegSetValueExA,
};
use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree, HeapReAlloc, HeapSize};
use crate::strings;
use crate::types::err::ERROR_SUCCESS;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub type HBLOB = HANDLE;

// Network Monitor (`nmerr.h`) status codes.
pub const NMERR_SUCCESS: DWORD = 0;
pub const NMERR_INVALID_PARAMETER: DWORD = 47;
pub const NMERR_OUT_OF_MEMORY: DWORD = 64;
pub const NMERR_NO_NPPS: DWORD = 1003;
pub const NMERR_BLOB_ENTRY_DOES_NOT_EXIST: DWORD = 1007;
pub const NMERR_BLOB_ENTRY_ALREADY_EXISTS: DWORD = 1008;
pub const NMERR_BLOB_NOT_INITIALIZED: DWORD = 1011;
pub const NMERR_INVALID_HBLOB: DWORD = 1012;
pub const NMERR_UPLEVEL_BLOB: DWORD = 1014;
pub const NMERR_BLOB_LOCKED: DWORD = 1015;
pub const NMERR_INVALID_FILE: DWORD = 1020;
pub const NMERR_NOT_IMPLEMENTED: DWORD = 1021;

const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

const BLOB_MAGIC: &[u8; 4] = b"NPPB";

// ---------------------------------------------------------------------------
// Internal Blob Store
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct BlobEntry {
    owner: String,
    category: String,
    tag: String,
    value: String,
    // Heap-pinned NUL-terminated C strings so returned LPCSTR pointers stay valid
    // across insertions of unrelated entries until removed/destroyed.
    owner_c: Box<[u8]>,
    category_c: Box<[u8]>,
    tag_c: Box<[u8]>,
    value_c: Box<[u8]>,
}

impl BlobEntry {
    fn new(owner: String, category: String, tag: String, value: String) -> Self {
        let to_c = |s: &str| -> Box<[u8]> {
            let mut v = s.as_bytes().to_vec();
            v.push(0);
            v.into_boxed_slice()
        };
        let owner_c = to_c(&owner);
        let category_c = to_c(&category);
        let tag_c = to_c(&tag);
        let value_c = to_c(&value);
        Self {
            owner,
            category,
            tag,
            value,
            owner_c,
            category_c,
            tag_c,
            value_c,
        }
    }

    fn key_matches(&self, owner: &str, category: &str, tag: &str) -> bool {
        self.owner.eq_ignore_ascii_case(owner)
            && self.category.eq_ignore_ascii_case(category)
            && self.tag.eq_ignore_ascii_case(tag)
    }
}

#[derive(Clone, Default)]
struct BlobData {
    locked: bool,
    entries: Vec<BlobEntry>,
    binary_sections: HashMap<String, Vec<u8>>,
}

impl BlobData {
    fn set_str(&mut self, owner: &str, category: &str, tag: &str, value: &str) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.key_matches(owner, category, tag))
        {
            *existing = BlobEntry::new(
                owner.to_string(),
                category.to_string(),
                tag.to_string(),
                value.to_string(),
            );
        } else {
            self.entries.push(BlobEntry::new(
                owner.to_string(),
                category.to_string(),
                tag.to_string(),
                value.to_string(),
            ));
        }
    }

    fn find(&self, owner: &str, category: &str, tag: &str) -> Option<&BlobEntry> {
        self.entries
            .iter()
            .find(|e| e.key_matches(owner, category, tag))
    }

    fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(BLOB_MAGIC);
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            for field in [&e.owner, &e.category, &e.tag, &e.value] {
                let b = field.as_bytes();
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                out.extend_from_slice(b);
            }
        }
        out.extend_from_slice(&(self.binary_sections.len() as u32).to_le_bytes());
        let mut keys: Vec<&String> = self.binary_sections.keys().collect();
        keys.sort();
        for k in keys {
            let kb = k.as_bytes();
            let vb = &self.binary_sections[k];
            out.extend_from_slice(&(kb.len() as u32).to_le_bytes());
            out.extend_from_slice(kb);
            out.extend_from_slice(&(vb.len() as u32).to_le_bytes());
            out.extend_from_slice(vb);
        }
        out
    }

    fn deserialize(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 || &bytes[0..4] != BLOB_MAGIC {
            return None;
        }
        let mut off = 4usize;
        let read_u32 = |pos: &mut usize| -> Option<u32> {
            let end = pos.checked_add(4)?;
            if end > bytes.len() {
                return None;
            }
            let v = u32::from_le_bytes([
                bytes[*pos],
                bytes[*pos + 1],
                bytes[*pos + 2],
                bytes[*pos + 3],
            ]);
            *pos = end;
            Some(v)
        };
        let read_bytes = |pos: &mut usize| -> Option<Vec<u8>> {
            let len = read_u32(pos)? as usize;
            let end = pos.checked_add(len)?;
            if end > bytes.len() {
                return None;
            }
            let slice = bytes[*pos..end].to_vec();
            *pos = end;
            Some(slice)
        };

        let count = read_u32(&mut off)? as usize;
        let mut data = BlobData::default();
        for _ in 0..count {
            let owner = String::from_utf8_lossy(&read_bytes(&mut off)?).into_owned();
            let category = String::from_utf8_lossy(&read_bytes(&mut off)?).into_owned();
            let tag = String::from_utf8_lossy(&read_bytes(&mut off)?).into_owned();
            let value = String::from_utf8_lossy(&read_bytes(&mut off)?).into_owned();
            data.entries.push(BlobEntry::new(owner, category, tag, value));
        }
        if off < bytes.len() {
            let bin_count = read_u32(&mut off)? as usize;
            for _ in 0..bin_count {
                let key = String::from_utf8_lossy(&read_bytes(&mut off)?).into_owned();
                let val = read_bytes(&mut off)?;
                data.binary_sections.insert(key, val);
            }
        }
        Some(data)
    }
}

static NEXT_BLOB_HANDLE: AtomicUsize = AtomicUsize::new(0x5D00_0001);
static NM_HEAP_MAX_SIZE: AtomicU32 = AtomicU32::new(u32::MAX);

fn blobs() -> &'static Mutex<HashMap<usize, BlobData>> {
    static MAP: OnceLock<Mutex<HashMap<usize, BlobData>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resolve_blob_file_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    if let Some(p) = crate::path::to_host(raw) {
        return Some(p);
    }
    if raw.starts_with('/') {
        return Some(PathBuf::from(raw));
    }
    None
}

fn format_guid_str(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

fn parse_guid_str(s: &str) -> Option<GUID> {
    let hex: String = s
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .chars()
        .filter(|&c| c != '-')
        .collect();
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let d1 = u32::from_str_radix(hex.get(0..8)?, 16).ok()?;
    let d2 = u16::from_str_radix(hex.get(8..12)?, 16).ok()?;
    let d3 = u16::from_str_radix(hex.get(12..16)?, 16).ok()?;
    let mut d4 = [0u8; 8];
    for i in 0..8 {
        let start = 16 + i * 2;
        d4[i] = u8::from_str_radix(hex.get(start..start + 2)?, 16).ok()?;
    }
    Some(GUID { data1: d1, data2: d2, data3: d3, data4: d4 })
}

// ---------------------------------------------------------------------------
// 1. Network Monitor Heap APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NmHeapAllocate(u_size: DWORD) -> LPVOID {
    let limit = NM_HEAP_MAX_SIZE.load(Ordering::Acquire);
    if u_size > limit {
        return ptr::null_mut();
    }
    HeapAlloc(process_heap(), HEAP_ZERO_MEMORY, (u_size as usize).max(1))
}

pub unsafe extern "win64" fn NmHeapReallocate(p_mem: LPVOID, u_size: DWORD) -> LPVOID {
    if p_mem.is_null() {
        return NmHeapAllocate(u_size);
    }
    if u_size == 0 {
        NmHeapFree(p_mem);
        return ptr::null_mut();
    }
    let limit = NM_HEAP_MAX_SIZE.load(Ordering::Acquire);
    if u_size > limit {
        return ptr::null_mut();
    }
    HeapReAlloc(process_heap(), HEAP_ZERO_MEMORY, p_mem, u_size as usize)
}

pub unsafe extern "win64" fn NmHeapFree(p_mem: LPVOID) {
    if !p_mem.is_null() {
        HeapFree(process_heap(), 0, p_mem);
    }
}

pub unsafe extern "win64" fn NmHeapSize(p_mem: LPVOID) -> DWORD {
    if p_mem.is_null() {
        return 0;
    }
    let sz = HeapSize(process_heap(), 0, p_mem);
    if sz == usize::MAX { 0 } else { sz as DWORD }
}

pub unsafe extern "win64" fn NmHeapSetMaxSize(u_max_size: DWORD) -> DWORD {
    let next = if u_max_size == 0 { u32::MAX } else { u_max_size };
    NM_HEAP_MAX_SIZE.swap(next, Ordering::AcqRel)
}

pub unsafe extern "win64" fn NmAddUsedEntry(_h_blob: HBLOB, _sz_name: LPCSTR) -> DWORD {
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn NmRemoveUsedEntry(_h_blob: HBLOB, _sz_name: LPCSTR) -> DWORD {
    NMERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 2. Blob Lifecycle, Locking, Merging & Removal
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateBlob(ph_blob: *mut HBLOB) -> DWORD {
    if ph_blob.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let h = NEXT_BLOB_HANDLE.fetch_add(1, Ordering::AcqRel);
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(h, BlobData::default());
    ptr::write_unaligned(ph_blob, h as HBLOB);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn DestroyBlob(h_blob: HBLOB) -> DWORD {
    if h_blob.is_null() {
        return NMERR_INVALID_HBLOB;
    }
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if map.remove(&(h_blob as usize)).is_some() {
        NMERR_SUCCESS
    } else {
        NMERR_INVALID_HBLOB
    }
}

pub unsafe extern "win64" fn DuplicateBlob(h_src: HBLOB, ph_dst: *mut HBLOB) -> DWORD {
    if ph_dst.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    ptr::write_unaligned(ph_dst, ptr::null_mut());
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut cloned) = map.get(&(h_src as usize)).cloned() else {
        return NMERR_INVALID_HBLOB;
    };
    cloned.locked = false;
    let h = NEXT_BLOB_HANDLE.fetch_add(1, Ordering::AcqRel);
    map.insert(h, cloned);
    ptr::write_unaligned(ph_dst, h as HBLOB);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn LockBlob(h_blob: HBLOB) -> DWORD {
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    b.locked = true;
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn UnlockBlob(h_blob: HBLOB) -> DWORD {
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    b.locked = false;
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn MergeBlob(h_dst: HBLOB, h_src: HBLOB) -> DWORD {
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = map.get(&(h_src as usize)).cloned() else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(dst) = map.get_mut(&(h_dst as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if dst.locked {
        return NMERR_BLOB_LOCKED;
    }
    for e in &src.entries {
        dst.set_str(&e.owner, &e.category, &e.tag, &e.value);
    }
    for (k, v) in src.binary_sections {
        dst.binary_sections.insert(k, v);
    }
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn RemoveFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
) -> DWORD {
    if owner.is_null() || category.is_null() || tag.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    let before = b.entries.len();
    b.entries.retain(|e| !e.key_matches(&o, &c, &t));
    if b.entries.len() < before {
        NMERR_SUCCESS
    } else {
        NMERR_BLOB_ENTRY_DOES_NOT_EXIST
    }
}

// ---------------------------------------------------------------------------
// 3. Typed Blob Getters & Setters
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SetStringInBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    string: LPCSTR,
) -> DWORD {
    if owner.is_null() || category.is_null() || tag.is_null() || string.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t, v) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
        strings::from_ansi(string),
    );
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    b.set_str(&o, &c, &t, &v);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn GetStringFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    pp_string: *mut LPCSTR,
) -> DWORD {
    if !pp_string.is_null() {
        ptr::write_unaligned(pp_string, ptr::null());
    }
    if owner.is_null() || category.is_null() || tag.is_null() || pp_string.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(entry) = b.find(&o, &c, &t) else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    ptr::write_unaligned(pp_string, entry.value_c.as_ptr());
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn GetStringsFromBlob(
    h_blob: HBLOB,
    requested_owner: LPCSTR,
    requested_category: LPCSTR,
    requested_tag: LPCSTR,
    pp_found_owner: *mut LPCSTR,
    pp_found_category: *mut LPCSTR,
    pp_found_tag: *mut LPCSTR,
    pp_string: *mut LPCSTR,
    p_restart_key: *mut DWORD,
) -> DWORD {
    if p_restart_key.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let req_o = strings::from_ansi_opt(requested_owner);
    let req_c = strings::from_ansi_opt(requested_category);
    let req_t = strings::from_ansi_opt(requested_tag);
    let start = ptr::read_unaligned(p_restart_key) as usize;

    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    for (idx, e) in b.entries.iter().enumerate().skip(start) {
        let ok_o = req_o
            .as_deref()
            .is_none_or(|r| e.owner.eq_ignore_ascii_case(r));
        let ok_c = req_c
            .as_deref()
            .is_none_or(|r| e.category.eq_ignore_ascii_case(r));
        let ok_t = req_t
            .as_deref()
            .is_none_or(|r| e.tag.eq_ignore_ascii_case(r));
        if ok_o && ok_c && ok_t {
            if !pp_found_owner.is_null() {
                ptr::write_unaligned(pp_found_owner, e.owner_c.as_ptr());
            }
            if !pp_found_category.is_null() {
                ptr::write_unaligned(pp_found_category, e.category_c.as_ptr());
            }
            if !pp_found_tag.is_null() {
                ptr::write_unaligned(pp_found_tag, e.tag_c.as_ptr());
            }
            if !pp_string.is_null() {
                ptr::write_unaligned(pp_string, e.value_c.as_ptr());
            }
            ptr::write_unaligned(p_restart_key, (idx + 1) as DWORD);
            return NMERR_SUCCESS;
        }
    }
    NMERR_BLOB_ENTRY_DOES_NOT_EXIST
}

pub unsafe extern "win64" fn SetBoolInBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    b_val: BOOL,
) -> DWORD {
    let lit = if b_val != 0 { b"TRUE\0".as_ptr() } else { b"FALSE\0".as_ptr() };
    SetStringInBlob(h_blob, owner, category, tag, lit)
}

pub unsafe extern "win64" fn GetBoolFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    pb_val: *mut BOOL,
) -> DWORD {
    if pb_val.is_null() || owner.is_null() || category.is_null() || tag.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(entry) = b.find(&o, &c, &t) else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    let parsed = match entry.value.trim().to_ascii_uppercase().as_str() {
        "TRUE" | "1" | "YES" => TRUE,
        "FALSE" | "0" | "NO" => FALSE,
        _ => return NMERR_INVALID_PARAMETER,
    };
    ptr::write_unaligned(pb_val, parsed);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SetDwordInBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    dw_val: DWORD,
) -> DWORD {
    let s = format!("{dw_val}\0");
    SetStringInBlob(h_blob, owner, category, tag, s.as_ptr())
}

pub unsafe extern "win64" fn GetDwordFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    pdw_val: *mut DWORD,
) -> DWORD {
    if pdw_val.is_null() || owner.is_null() || category.is_null() || tag.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(entry) = b.find(&o, &c, &t) else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    let trimmed = entry.value.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    };
    let Some(val) = parsed else {
        return NMERR_INVALID_PARAMETER;
    };
    ptr::write_unaligned(pdw_val, val);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SetClassIDInBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    p_clsid: *const GUID,
) -> DWORD {
    if p_clsid.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let g = ptr::read_unaligned(p_clsid);
    let mut s = format_guid_str(&g);
    s.push('\0');
    SetStringInBlob(h_blob, owner, category, tag, s.as_ptr())
}

pub unsafe extern "win64" fn GetClassIDFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    p_clsid: *mut GUID,
) -> DWORD {
    if p_clsid.is_null() || owner.is_null() || category.is_null() || tag.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(entry) = b.find(&o, &c, &t) else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    let Some(g) = parse_guid_str(&entry.value) else {
        return NMERR_INVALID_PARAMETER;
    };
    ptr::write_unaligned(p_clsid, g);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SetMacAddressInBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    p_mac: *const BYTE,
) -> DWORD {
    if p_mac.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let mut mac = [0u8; 6];
    ptr::copy_nonoverlapping(p_mac, mac.as_mut_ptr(), 6);
    let s = format!(
        "{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}\0",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    SetStringInBlob(h_blob, owner, category, tag, s.as_ptr())
}

pub unsafe extern "win64" fn GetMacAddressFromBlob(
    h_blob: HBLOB,
    owner: LPCSTR,
    category: LPCSTR,
    tag: LPCSTR,
    p_mac: *mut BYTE,
) -> DWORD {
    if p_mac.is_null() || owner.is_null() || category.is_null() || tag.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let (o, c, t) = (
        strings::from_ansi(owner),
        strings::from_ansi(category),
        strings::from_ansi(tag),
    );
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(entry) = b.find(&o, &c, &t) else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    let hex: String = entry
        .value
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if hex.len() != 12 {
        return NMERR_INVALID_PARAMETER;
    }
    let mut mac = [0u8; 6];
    for i in 0..6 {
        let Some(pair) = hex.get(i * 2..i * 2 + 2) else {
            return NMERR_INVALID_PARAMETER;
        };
        let Ok(byte) = u8::from_str_radix(pair, 16) else {
            return NMERR_INVALID_PARAMETER;
        };
        mac[i] = byte;
    }
    ptr::copy_nonoverlapping(mac.as_ptr(), p_mac, 6);
    NMERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 4. NPP NetworkInfo, Filters, Triggers & Blob Discovery
// ---------------------------------------------------------------------------

/// `NETWORKINFO` is 114 bytes under `#include <pshpack1.h>` (`netmon.h`):
/// `PermanentAddr[6]` (6) + `CurrentAddr[6]` (6) + `Reserved[14]` (14) +
/// 5 `DWORD`s (20) + `NodeName[32]` (32) + `BOOL PModeSupported` (4) +
/// `Comment[32]` (32) = 114 bytes.
const NETWORKINFO_SIZE: usize = 114;

pub unsafe extern "win64" fn SetNetworkInfoInBlob(
    h_blob: HBLOB,
    p_network_info: *const c_void,
) -> DWORD {
    if p_network_info.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let mut raw = vec![0u8; NETWORKINFO_SIZE];
    ptr::copy_nonoverlapping(p_network_info as *const u8, raw.as_mut_ptr(), NETWORKINFO_SIZE);
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    b.binary_sections.insert("NetworkInfo".to_string(), raw);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn GetNetworkInfoFromBlob(
    h_blob: HBLOB,
    p_network_info: *mut c_void,
) -> DWORD {
    if p_network_info.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    let Some(raw) = b.binary_sections.get("NetworkInfo") else {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    };
    let n = raw.len().min(NETWORKINFO_SIZE);
    ptr::copy_nonoverlapping(raw.as_ptr(), p_network_info as *mut u8, n);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn GetNPPMacTypeAsNumber(
    h_blob: HBLOB,
    p_mac_type: *mut DWORD,
) -> DWORD {
    if p_mac_type.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let r = GetDwordFromBlob(
        h_blob,
        b"NPP\0".as_ptr(),
        b"Config\0".as_ptr(),
        b"MacType\0".as_ptr(),
        p_mac_type,
    );
    if r == NMERR_SUCCESS {
        return NMERR_SUCCESS;
    }
    ptr::write_unaligned(p_mac_type, 0);
    r
}

pub unsafe extern "win64" fn IsRemoteNPP(h_blob: HBLOB) -> BOOL {
    let mut val: BOOL = FALSE;
    if GetBoolFromBlob(
        h_blob,
        b"NPP\0".as_ptr(),
        b"Config\0".as_ptr(),
        b"IsRemote\0".as_ptr(),
        &mut val,
    ) == NMERR_SUCCESS
    {
        val
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn SetNPPAddressFilterInBlob(
    h_blob: HBLOB,
    p_addr_table: *const c_void,
) -> DWORD {
    if p_addr_table.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn GetNPPAddressFilterFromBlob(
    h_blob: HBLOB,
    p_addr_table: *mut c_void,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_addr_table.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SetNPPEtypeSapFilter(
    h_blob: HBLOB,
    n_saps: WORD,
    n_etypes: WORD,
    lp_sap_table: *const BYTE,
    lp_etype_table: *const WORD,
    filter_flags: DWORD,
    _h_err_blob: HBLOB,
) -> DWORD {
    if (n_saps > 0 && lp_sap_table.is_null()) || (n_etypes > 0 && lp_etype_table.is_null()) {
        return NMERR_INVALID_PARAMETER;
    }
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    let sap_bytes = n_saps as usize;
    let etype_bytes = (n_etypes as usize) * 2;
    let mut payload = Vec::with_capacity(8 + sap_bytes + etype_bytes);
    payload.extend_from_slice(&n_saps.to_le_bytes());
    payload.extend_from_slice(&n_etypes.to_le_bytes());
    payload.extend_from_slice(&filter_flags.to_le_bytes());
    if sap_bytes > 0 {
        let mut saps = vec![0u8; sap_bytes];
        ptr::copy_nonoverlapping(lp_sap_table, saps.as_mut_ptr(), sap_bytes);
        payload.extend_from_slice(&saps);
    }
    if etype_bytes > 0 {
        let mut etypes = vec![0u8; etype_bytes];
        ptr::copy_nonoverlapping(lp_etype_table as *const u8, etypes.as_mut_ptr(), etype_bytes);
        payload.extend_from_slice(&etypes);
    }
    b.binary_sections.insert("EtypeSapFilter".to_string(), payload);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn GetNPPEtypeSapFilter(
    h_blob: HBLOB,
    pn_saps: *mut WORD,
    pn_etypes: *mut WORD,
    pp_sap_table: *mut *mut BYTE,
    pp_etype_table: *mut *mut WORD,
    p_filter_flags: *mut DWORD,
    _h_err_blob: HBLOB,
) -> DWORD {
    if !pn_saps.is_null() {
        ptr::write_unaligned(pn_saps, 0);
    }
    if !pn_etypes.is_null() {
        ptr::write_unaligned(pn_etypes, 0);
    }
    if !pp_sap_table.is_null() {
        ptr::write_unaligned(pp_sap_table, ptr::null_mut());
    }
    if !pp_etype_table.is_null() {
        ptr::write_unaligned(pp_etype_table, ptr::null_mut());
    }
    if !p_filter_flags.is_null() {
        ptr::write_unaligned(p_filter_flags, 0);
    }

    let payload = {
        let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = map.get(&(h_blob as usize)) else {
            return NMERR_INVALID_HBLOB;
        };
        let Some(data) = b.binary_sections.get("EtypeSapFilter") else {
            return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
        };
        data.clone()
    };

    if payload.len() < 8 {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    }
    let n_saps = u16::from_le_bytes([payload[0], payload[1]]);
    let n_etypes = u16::from_le_bytes([payload[2], payload[3]]);
    let flags = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let sap_bytes = n_saps as usize;
    let etype_bytes = (n_etypes as usize) * 2;
    if payload.len() != 8 + sap_bytes + etype_bytes {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    }

    let sap_out: *mut BYTE = if sap_bytes > 0 && !pp_sap_table.is_null() {
        let mem = NmHeapAllocate(sap_bytes as DWORD) as *mut BYTE;
        if mem.is_null() {
            return NMERR_OUT_OF_MEMORY;
        }
        ptr::copy_nonoverlapping(payload.as_ptr().add(8), mem, sap_bytes);
        mem
    } else {
        ptr::null_mut()
    };

    let etype_out: *mut WORD = if etype_bytes > 0 && !pp_etype_table.is_null() {
        let mem = NmHeapAllocate(etype_bytes as DWORD) as *mut WORD;
        if mem.is_null() {
            if !sap_out.is_null() {
                NmHeapFree(sap_out as LPVOID);
            }
            return NMERR_OUT_OF_MEMORY;
        }
        ptr::copy_nonoverlapping(payload.as_ptr().add(8 + sap_bytes), mem as *mut u8, etype_bytes);
        mem
    } else {
        ptr::null_mut()
    };

    if !pn_saps.is_null() {
        ptr::write_unaligned(pn_saps, n_saps);
    }
    if !pn_etypes.is_null() {
        ptr::write_unaligned(pn_etypes, n_etypes);
    }
    if !p_filter_flags.is_null() {
        ptr::write_unaligned(p_filter_flags, flags);
    }
    if !pp_sap_table.is_null() {
        ptr::write_unaligned(pp_sap_table, sap_out);
    }
    if !pp_etype_table.is_null() {
        ptr::write_unaligned(pp_etype_table, etype_out);
    }
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SetNPPPatternFilterInBlob(
    h_blob: HBLOB,
    p_expr: *const c_void,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_expr.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn GetNPPPatternFilterFromBlob(
    h_blob: HBLOB,
    p_expr: *mut c_void,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_expr.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SetNPPTriggerInBlob(
    h_blob: HBLOB,
    p_trigger: *const c_void,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_trigger.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = map.get(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if b.locked {
        return NMERR_BLOB_LOCKED;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn GetNPPTriggerFromBlob(
    h_blob: HBLOB,
    p_trigger: *mut c_void,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_trigger.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn GetNPPBlobTable(
    _h_filter_blob: HBLOB,
    pp_blob_table: *mut LPVOID,
) -> DWORD {
    if pp_blob_table.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    ptr::write_unaligned(pp_blob_table, ptr::null_mut());
    NMERR_NO_NPPS
}

pub unsafe extern "win64" fn DestroyNPPBlobTable(p_blob_table: LPVOID) -> DWORD {
    if !p_blob_table.is_null() {
        NmHeapFree(p_blob_table);
    }
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn FilterNPPBlob(h_blob: HBLOB, h_filter_blob: HBLOB) -> DWORD {
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) || !map.contains_key(&(h_filter_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SelectNPPBlobFromTable(
    _hwnd: HWND,
    _p_blob_table: LPVOID,
    ph_blob: *mut HBLOB,
) -> DWORD {
    if !ph_blob.is_null() {
        ptr::write_unaligned(ph_blob, ptr::null_mut());
    }
    NMERR_NO_NPPS
}

pub unsafe extern "win64" fn GetNPPBlobFromUI(
    _hwnd: HWND,
    _h_filter_blob: HBLOB,
    ph_npp_blob: *mut HBLOB,
) -> DWORD {
    if !ph_npp_blob.is_null() {
        ptr::write_unaligned(ph_npp_blob, ptr::null_mut());
    }
    NMERR_NO_NPPS
}

pub unsafe extern "win64" fn CreateNPPInterface(
    _h_blob: HBLOB,
    _riid: *const GUID,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    if !ppv_object.is_null() {
        ptr::write_unaligned(ppv_object, ptr::null_mut());
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// 5. Marshaling, File I/O & Validation Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MarshalBlob(
    h_blob: HBLOB,
    p_size: *mut DWORD,
    pp_bytes: *mut *mut BYTE,
) -> DWORD {
    if !p_size.is_null() {
        ptr::write_unaligned(p_size, 0);
    }
    if !pp_bytes.is_null() {
        ptr::write_unaligned(pp_bytes, ptr::null_mut());
    }
    if p_size.is_null() || pp_bytes.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let bytes = {
        let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = map.get(&(h_blob as usize)) else {
            return NMERR_INVALID_HBLOB;
        };
        b.serialize()
    };
    let mem = NmHeapAllocate(bytes.len() as DWORD) as *mut BYTE;
    if mem.is_null() {
        return NMERR_OUT_OF_MEMORY;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    ptr::write_unaligned(p_size, bytes.len() as DWORD);
    ptr::write_unaligned(pp_bytes, mem);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn UnMarshalBlob(
    h_blob: HBLOB,
    size: DWORD,
    p_bytes: *const BYTE,
) -> DWORD {
    if p_bytes.is_null() || size < 8 {
        return NMERR_INVALID_PARAMETER;
    }
    let raw = std::slice::from_raw_parts(p_bytes, size as usize);
    let Some(parsed) = BlobData::deserialize(raw) else {
        return NMERR_UPLEVEL_BLOB;
    };
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dst) = map.get_mut(&(h_blob as usize)) else {
        return NMERR_INVALID_HBLOB;
    };
    if dst.locked {
        return NMERR_BLOB_LOCKED;
    }
    *dst = parsed;
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn WriteBlobToFile(h_blob: HBLOB, p_filename: LPCSTR) -> DWORD {
    if p_filename.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let name = strings::from_ansi(p_filename);
    let Some(host_path) = resolve_blob_file_path(&name) else {
        return NMERR_INVALID_FILE;
    };
    if crate::path::is_protected_host_write(&host_path) {
        return NMERR_INVALID_FILE;
    }
    let bytes = {
        let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = map.get(&(h_blob as usize)) else {
            return NMERR_INVALID_HBLOB;
        };
        b.serialize()
    };
    match std::fs::write(&host_path, &bytes) {
        Ok(()) => NMERR_SUCCESS,
        Err(_) => NMERR_INVALID_FILE,
    }
}

pub unsafe extern "win64" fn ReadBlobFromFile(ph_blob: *mut HBLOB, p_filename: LPCSTR) -> DWORD {
    if ph_blob.is_null() || p_filename.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    ptr::write_unaligned(ph_blob, ptr::null_mut());
    let name = strings::from_ansi(p_filename);
    let Some(host_path) = resolve_blob_file_path(&name) else {
        return NMERR_INVALID_FILE;
    };
    let Ok(bytes) = std::fs::read(&host_path) else {
        return NMERR_INVALID_FILE;
    };
    let Some(parsed) = BlobData::deserialize(&bytes) else {
        return NMERR_UPLEVEL_BLOB;
    };
    let h = NEXT_BLOB_HANDLE.fetch_add(1, Ordering::AcqRel);
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(h, parsed);
    ptr::write_unaligned(ph_blob, h as HBLOB);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn WriteCrackedBlobToFile(
    h_blob: HBLOB,
    p_filename: LPCSTR,
) -> DWORD {
    if p_filename.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let name = strings::from_ansi(p_filename);
    let Some(host_path) = resolve_blob_file_path(&name) else {
        return NMERR_INVALID_FILE;
    };
    if crate::path::is_protected_host_write(&host_path) {
        return NMERR_INVALID_FILE;
    }
    let text = {
        let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = map.get(&(h_blob as usize)) else {
            return NMERR_INVALID_HBLOB;
        };
        let mut s = String::new();
        for e in &b.entries {
            s.push_str(&format!("{} : {} : {} = {}\n", e.owner, e.category, e.tag, e.value));
        }
        s
    };
    match std::fs::write(&host_path, text.as_bytes()) {
        Ok(()) => NMERR_SUCCESS,
        Err(_) => NMERR_INVALID_FILE,
    }
}

pub unsafe extern "win64" fn FindOneOf(sz_str: LPCSTR, sz_chars: LPCSTR) -> LPSTR {
    if sz_str.is_null() || sz_chars.is_null() {
        return ptr::null_mut();
    }
    let mut needles = Vec::new();
    let mut j = 0usize;
    loop {
        let b = ptr::read_unaligned(sz_chars.add(j));
        if b == 0 {
            break;
        }
        needles.push(b);
        j += 1;
    }
    let mut i = 0usize;
    loop {
        let b = ptr::read_unaligned(sz_str.add(i));
        if b == 0 {
            return ptr::null_mut();
        }
        if needles.contains(&b) {
            return sz_str.add(i) as LPSTR;
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn FindUnknownBlobCategories(
    h_blob: HBLOB,
    p_owner: LPCSTR,
    _p_known_categories: *const LPCSTR,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_owner.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn FindUnknownBlobTags(
    h_blob: HBLOB,
    p_owner: LPCSTR,
    p_category: LPCSTR,
    _p_known_tags: *const LPCSTR,
    _h_err_blob: HBLOB,
) -> DWORD {
    if p_owner.is_null() || p_category.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(h_blob as usize)) {
        return NMERR_INVALID_HBLOB;
    }
    NMERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 6. Registry & Event Utilities
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RegCreateBlobKey(
    h_key: HANDLE,
    sz_blob_name: LPCSTR,
    h_blob: HBLOB,
) -> DWORD {
    if h_key.is_null() || sz_blob_name.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    let bytes = {
        let map = blobs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = map.get(&(h_blob as usize)) else {
            return NMERR_INVALID_HBLOB;
        };
        b.serialize()
    };
    let mut sub: HANDLE = ptr::null_mut();
    if RegCreateKeyExA(
        h_key,
        sz_blob_name,
        0,
        ptr::null_mut(),
        0,
        KEY_WRITE,
        ptr::null_mut(),
        &mut sub,
        ptr::null_mut(),
    ) != ERROR_SUCCESS
    {
        return NMERR_BLOB_NOT_INITIALIZED;
    }
    let r = RegSetValueExA(
        sub,
        b"BlobData\0".as_ptr(),
        0,
        REG_BINARY,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    RegCloseKey(sub);
    if r == ERROR_SUCCESS {
        NMERR_SUCCESS
    } else {
        NMERR_BLOB_NOT_INITIALIZED
    }
}

pub unsafe extern "win64" fn RegOpenBlobKey(
    h_key: HANDLE,
    sz_blob_name: LPCSTR,
    ph_blob: *mut HBLOB,
) -> DWORD {
    if h_key.is_null() || sz_blob_name.is_null() || ph_blob.is_null() {
        return NMERR_INVALID_PARAMETER;
    }
    ptr::write_unaligned(ph_blob, ptr::null_mut());
    let mut sub: HANDLE = ptr::null_mut();
    if RegOpenKeyExA(h_key, sz_blob_name, 0, KEY_READ, &mut sub) != ERROR_SUCCESS {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    }
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let r = RegQueryValueExA(
        sub,
        b"BlobData\0".as_ptr(),
        ptr::null_mut(),
        &mut ty,
        ptr::null_mut(),
        &mut len,
    );
    if r != ERROR_SUCCESS || len == 0 {
        RegCloseKey(sub);
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    }
    let mut buf = vec![0u8; len as usize];
    let r2 = RegQueryValueExA(
        sub,
        b"BlobData\0".as_ptr(),
        ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(sub);
    if r2 != ERROR_SUCCESS {
        return NMERR_BLOB_ENTRY_DOES_NOT_EXIST;
    }
    let Some(parsed) = BlobData::deserialize(&buf[..len as usize]) else {
        return NMERR_UPLEVEL_BLOB;
    };
    let h = NEXT_BLOB_HANDLE.fetch_add(1, Ordering::AcqRel);
    let mut map = blobs().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(h, parsed);
    ptr::write_unaligned(ph_blob, h as HBLOB);
    NMERR_SUCCESS
}

pub unsafe extern "win64" fn SubkeyExists(
    sz_path: LPCSTR,
    sz_subkey: LPCSTR,
    h_root: HANDLE,
) -> BOOL {
    if h_root.is_null() {
        return FALSE;
    }
    let full = match (strings::from_ansi_opt(sz_path), strings::from_ansi_opt(sz_subkey)) {
        (Some(p), Some(s)) if !p.is_empty() && !s.is_empty() => format!("{p}\\{s}\0"),
        (Some(p), _) if !p.is_empty() => format!("{p}\0"),
        (_, Some(s)) if !s.is_empty() => format!("{s}\0"),
        _ => return FALSE,
    };
    let mut out: HANDLE = ptr::null_mut();
    if RegOpenKeyExA(h_root, full.as_ptr(), 0, KEY_READ, &mut out) == ERROR_SUCCESS {
        RegCloseKey(out);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn recursiveDeleteKey(h_key_parent: HANDLE, sz_key_child: LPCSTR) -> LONG {
    if h_key_parent.is_null() || sz_key_child.is_null() {
        return NMERR_INVALID_PARAMETER as LONG;
    }
    RegDeleteTreeA(h_key_parent, sz_key_child) as LONG
}

pub unsafe extern "win64" fn setKeyAndValue(
    sz_key: LPCSTR,
    sz_subkey: LPCSTR,
    sz_value: LPCSTR,
    h_root: HANDLE,
) -> BOOL {
    if h_root.is_null() || sz_key.is_null() {
        return FALSE;
    }
    let key_s = strings::from_ansi(sz_key);
    let full = match strings::from_ansi_opt(sz_subkey) {
        Some(sub) if !sub.is_empty() => format!("{key_s}\\{sub}\0"),
        _ => format!("{key_s}\0"),
    };
    let mut hkey: HANDLE = ptr::null_mut();
    if RegCreateKeyExA(
        h_root,
        full.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        KEY_WRITE,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    ) != ERROR_SUCCESS
    {
        return FALSE;
    }
    let ok = if !sz_value.is_null() {
        let val = strings::from_ansi(sz_value);
        let mut bytes = val.into_bytes();
        bytes.push(0);
        RegSetValueExA(
            hkey,
            ptr::null(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        ) == ERROR_SUCCESS
    } else {
        true
    };
    RegCloseKey(hkey);
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn ClearEventData(_p_event_data: LPVOID) {}

pub unsafe extern "win64" fn RaiseNMEvent(
    _h_inst: HINSTANCE,
    _event_type: WORD,
    _event_id: DWORD,
    _n_strings: DWORD,
    _a_insert_strs: *const LPCSTR,
    _lpv_data: LPVOID,
    _dw_data_size: DWORD,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn ReleaseEventSystem() {}

pub unsafe extern "win64" fn SendEvent(_p_event_data: LPVOID) -> DWORD {
    NMERR_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_60_exports_present_in_npptools_table() {
        for sym in [
            "ClearEventData",
            "CreateBlob",
            "CreateNPPInterface",
            "DestroyBlob",
            "DestroyNPPBlobTable",
            "DuplicateBlob",
            "FilterNPPBlob",
            "FindOneOf",
            "FindUnknownBlobCategories",
            "FindUnknownBlobTags",
            "GetBoolFromBlob",
            "GetClassIDFromBlob",
            "GetDwordFromBlob",
            "GetMacAddressFromBlob",
            "GetNPPAddressFilterFromBlob",
            "GetNPPBlobFromUI",
            "GetNPPBlobTable",
            "GetNPPEtypeSapFilter",
            "GetNPPMacTypeAsNumber",
            "GetNPPPatternFilterFromBlob",
            "GetNPPTriggerFromBlob",
            "GetNetworkInfoFromBlob",
            "GetStringFromBlob",
            "GetStringsFromBlob",
            "IsRemoteNPP",
            "LockBlob",
            "MarshalBlob",
            "MergeBlob",
            "NmAddUsedEntry",
            "NmHeapAllocate",
            "NmHeapFree",
            "NmHeapReallocate",
            "NmHeapSetMaxSize",
            "NmHeapSize",
            "NmRemoveUsedEntry",
            "RaiseNMEvent",
            "ReadBlobFromFile",
            "RegCreateBlobKey",
            "RegOpenBlobKey",
            "ReleaseEventSystem",
            "RemoveFromBlob",
            "SelectNPPBlobFromTable",
            "SendEvent",
            "SetBoolInBlob",
            "SetClassIDInBlob",
            "SetDwordInBlob",
            "SetMacAddressInBlob",
            "SetNPPAddressFilterInBlob",
            "SetNPPEtypeSapFilter",
            "SetNPPPatternFilterInBlob",
            "SetNPPTriggerInBlob",
            "SetNetworkInfoInBlob",
            "SetStringInBlob",
            "SubkeyExists",
            "UnMarshalBlob",
            "UnlockBlob",
            "WriteBlobToFile",
            "WriteCrackedBlobToFile",
            "recursiveDeleteKey",
            "setKeyAndValue",
        ] {
            assert!(
                crate::lookup("npptools.dll", sym).is_some(),
                "missing npptools.dll!{sym}"
            );
        }
    }

    #[test]
    fn blob_crud_typed_values_marshal_file_and_registry() {
        unsafe {
            // Heap lifecycle
            let mem = NmHeapAllocate(128);
            assert!(!mem.is_null());
            assert!(NmHeapSize(mem) >= 128);
            let mem2 = NmHeapReallocate(mem, 256);
            assert!(!mem2.is_null());
            assert!(NmHeapSize(mem2) >= 256);
            NmHeapFree(mem2);

            // Blob CRUD & typed accessors
            let mut h: HBLOB = ptr::null_mut();
            assert_eq!(CreateBlob(&mut h), NMERR_SUCCESS);
            assert!(!h.is_null());

            let owner = b"NPP\0".as_ptr();
            let cat = b"Config\0".as_ptr();
            assert_eq!(
                SetStringInBlob(h, owner, cat, b"Name\0".as_ptr(), b"eth0\0".as_ptr()),
                NMERR_SUCCESS
            );
            assert_eq!(SetBoolInBlob(h, owner, cat, b"IsRemote\0".as_ptr(), TRUE), NMERR_SUCCESS);
            assert_eq!(SetDwordInBlob(h, owner, cat, b"MacType\0".as_ptr(), 1), NMERR_SUCCESS);

            let clsid_in = GUID {
                data1: 0x1122_3344,
                data2: 0x5566,
                data3: 0x7788,
                data4: [1, 2, 3, 4, 5, 6, 7, 8],
            };
            assert_eq!(
                SetClassIDInBlob(h, owner, cat, b"ClassID\0".as_ptr(), &clsid_in),
                NMERR_SUCCESS
            );
            let mac_in = [0xAAu8, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
            assert_eq!(
                SetMacAddressInBlob(h, owner, cat, b"Mac\0".as_ptr(), mac_in.as_ptr()),
                NMERR_SUCCESS
            );

            // Read back
            let mut s_ptr: LPCSTR = ptr::null();
            assert_eq!(
                GetStringFromBlob(h, owner, cat, b"Name\0".as_ptr(), &mut s_ptr),
                NMERR_SUCCESS
            );
            assert_eq!(strings::from_ansi(s_ptr), "eth0");

            let mut b_out: BOOL = FALSE;
            assert_eq!(
                GetBoolFromBlob(h, owner, cat, b"IsRemote\0".as_ptr(), &mut b_out),
                NMERR_SUCCESS
            );
            assert_eq!(b_out, TRUE);
            assert_eq!(IsRemoteNPP(h), TRUE);

            let mut mac_type: DWORD = 0;
            assert_eq!(GetNPPMacTypeAsNumber(h, &mut mac_type), NMERR_SUCCESS);
            assert_eq!(mac_type, 1);

            let mut clsid_out = GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
            assert_eq!(
                GetClassIDFromBlob(h, owner, cat, b"ClassID\0".as_ptr(), &mut clsid_out),
                NMERR_SUCCESS
            );
            assert_eq!(clsid_out.data1, clsid_in.data1);
            assert_eq!(clsid_out.data4, clsid_in.data4);

            let mut mac_out = [0u8; 6];
            assert_eq!(
                GetMacAddressFromBlob(h, owner, cat, b"Mac\0".as_ptr(), mac_out.as_mut_ptr()),
                NMERR_SUCCESS
            );
            assert_eq!(mac_out, mac_in);

            // Lock prevents writes until unlocked
            assert_eq!(LockBlob(h), NMERR_SUCCESS);
            assert_eq!(
                SetStringInBlob(h, owner, cat, b"Locked\0".as_ptr(), b"nope\0".as_ptr()),
                NMERR_BLOB_LOCKED
            );
            assert_eq!(UnlockBlob(h), NMERR_SUCCESS);

            // Marshal / UnMarshal roundtrip
            let mut sz: DWORD = 0;
            let mut raw: *mut BYTE = ptr::null_mut();
            assert_eq!(MarshalBlob(h, &mut sz, &mut raw), NMERR_SUCCESS);
            assert!(sz > 8 && !raw.is_null());

            let mut h2: HBLOB = ptr::null_mut();
            assert_eq!(CreateBlob(&mut h2), NMERR_SUCCESS);
            assert_eq!(UnMarshalBlob(h2, sz, raw), NMERR_SUCCESS);
            NmHeapFree(raw as LPVOID);

            let mut s2: LPCSTR = ptr::null();
            assert_eq!(
                GetStringFromBlob(h2, owner, cat, b"Name\0".as_ptr(), &mut s2),
                NMERR_SUCCESS
            );
            assert_eq!(strings::from_ansi(s2), "eth0");

            // Duplicate, Remove, Merge
            let mut h3: HBLOB = ptr::null_mut();
            assert_eq!(DuplicateBlob(h2, &mut h3), NMERR_SUCCESS);
            assert_eq!(RemoveFromBlob(h3, owner, cat, b"Name\0".as_ptr()), NMERR_SUCCESS);
            assert_eq!(
                GetStringFromBlob(h3, owner, cat, b"Name\0".as_ptr(), &mut s2),
                NMERR_BLOB_ENTRY_DOES_NOT_EXIST
            );
            assert_eq!(MergeBlob(h3, h), NMERR_SUCCESS);
            assert_eq!(
                GetStringFromBlob(h3, owner, cat, b"Name\0".as_ptr(), &mut s2),
                NMERR_SUCCESS
            );

            // File roundtrip in system temp dir
            let tmp = std::env::temp_dir().join("portfactory_npptools_test.blob");
            let tmp_c = format!("{}\0", tmp.to_string_lossy());
            assert_eq!(WriteBlobToFile(h, tmp_c.as_ptr()), NMERR_SUCCESS);
            let mut h_file: HBLOB = ptr::null_mut();
            assert_eq!(ReadBlobFromFile(&mut h_file, tmp_c.as_ptr()), NMERR_SUCCESS);
            assert_eq!(
                GetStringFromBlob(h_file, owner, cat, b"Name\0".as_ptr(), &mut s2),
                NMERR_SUCCESS
            );
            assert_eq!(strings::from_ansi(s2), "eth0");
            let _ = std::fs::remove_file(&tmp);

            // FindOneOf helper
            let hay = b"hello:world\0";
            let hit = FindOneOf(hay.as_ptr(), b";:\0".as_ptr());
            assert_eq!(hit, hay.as_ptr().add(5) as LPSTR);
            assert!(FindOneOf(hay.as_ptr(), b"xyz\0".as_ptr()).is_null());

            // Registry helpers
            const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
            let reg_key = b"Software\\PortFactoryNppToolsTest\0";
            assert_eq!(
                setKeyAndValue(reg_key.as_ptr(), b"Sub\0".as_ptr(), b"Val\0".as_ptr(), HKCU),
                TRUE
            );
            assert_eq!(SubkeyExists(reg_key.as_ptr(), b"Sub\0".as_ptr(), HKCU), TRUE);
            assert_eq!(RegCreateBlobKey(HKCU, b"Software\\PortFactoryNppToolsTest\\Blob\0".as_ptr(), h), NMERR_SUCCESS);
            let mut h_reg: HBLOB = ptr::null_mut();
            assert_eq!(
                RegOpenBlobKey(HKCU, b"Software\\PortFactoryNppToolsTest\\Blob\0".as_ptr(), &mut h_reg),
                NMERR_SUCCESS
            );
            assert_eq!(
                GetStringFromBlob(h_reg, owner, cat, b"Name\0".as_ptr(), &mut s2),
                NMERR_SUCCESS
            );
            assert_eq!(strings::from_ansi(s2), "eth0");
            assert_eq!(recursiveDeleteKey(HKCU, reg_key.as_ptr()), ERROR_SUCCESS as LONG);

            // Cleanup
            for blob in [h, h2, h3, h_file, h_reg] {
                assert_eq!(DestroyBlob(blob), NMERR_SUCCESS);
            }
            assert_eq!(DestroyBlob(h), NMERR_INVALID_HBLOB);
        }
    }

    #[test]
    fn network_info_114_bytes_etype_sap_words_and_honest_filter_errors() {
        unsafe {
            let mut h: HBLOB = ptr::null_mut();
            assert_eq!(CreateBlob(&mut h), NMERR_SUCCESS);

            // 1. NETWORKINFO full 114-byte roundtrip (including 32-byte Comment at [82..114]).
            let mut ni_in = [0u8; 114];
            for (i, b) in ni_in.iter_mut().enumerate() {
                *b = ((i * 7 + 13) & 0xFF) as u8;
            }
            ni_in[113] = 0x5A;
            assert_eq!(
                SetNetworkInfoInBlob(h, ni_in.as_ptr() as *const c_void),
                NMERR_SUCCESS
            );
            let mut ni_out = [0u8; 114];
            assert_eq!(
                GetNetworkInfoFromBlob(h, ni_out.as_mut_ptr() as *mut c_void),
                NMERR_SUCCESS
            );
            assert_eq!(ni_out, ni_in);

            // 2. SetNPPEtypeSapFilter / GetNPPEtypeSapFilter: exact WORD counts (no 2-byte overflow)
            //    and real allocated SAP & Etype tables.
            let saps_in: [BYTE; 3] = [0xAA, 0xF0, 0x06];
            let etypes_in: [WORD; 2] = [0x0800, 0x86DD];
            assert_eq!(
                SetNPPEtypeSapFilter(
                    h,
                    saps_in.len() as WORD,
                    etypes_in.len() as WORD,
                    saps_in.as_ptr(),
                    etypes_in.as_ptr(),
                    0x0000_0003,
                    ptr::null_mut(),
                ),
                NMERR_SUCCESS
            );

            // Surround each WORD out-parameter with 0xBEEF canaries to verify no 4-byte write overflow.
            let mut saps_slot: [WORD; 3] = [0xBEEF, 0xFFFF, 0xBEEF];
            let mut etypes_slot: [WORD; 3] = [0xBEEF, 0xFFFF, 0xBEEF];
            let mut sap_tbl: *mut BYTE = ptr::null_mut();
            let mut etype_tbl: *mut WORD = ptr::null_mut();
            let mut flags_out: DWORD = 0;

            assert_eq!(
                GetNPPEtypeSapFilter(
                    h,
                    &mut saps_slot[1],
                    &mut etypes_slot[1],
                    &mut sap_tbl,
                    &mut etype_tbl,
                    &mut flags_out,
                    ptr::null_mut(),
                ),
                NMERR_SUCCESS
            );
            assert_eq!(saps_slot, [0xBEEF, 3, 0xBEEF]);
            assert_eq!(etypes_slot, [0xBEEF, 2, 0xBEEF]);
            assert_eq!(flags_out, 0x0000_0003);
            assert!(!sap_tbl.is_null());
            assert!(!etype_tbl.is_null());
            assert_eq!(std::slice::from_raw_parts(sap_tbl, 3), &saps_in);
            assert_eq!(ptr::read_unaligned(etype_tbl), 0x0800);
            assert_eq!(ptr::read_unaligned(etype_tbl.add(1)), 0x86DD);
            NmHeapFree(sap_tbl as LPVOID);
            NmHeapFree(etype_tbl as LPVOID);

            // 3. Address / Pattern / Trigger filter APIs honestly return NMERR_NOT_IMPLEMENTED.
            let mut dummy = [0u8; 32];
            let dp = dummy.as_mut_ptr() as *mut c_void;
            assert_eq!(SetNPPAddressFilterInBlob(h, dp), NMERR_NOT_IMPLEMENTED);
            assert_eq!(GetNPPAddressFilterFromBlob(h, dp, ptr::null_mut()), NMERR_NOT_IMPLEMENTED);
            assert_eq!(SetNPPPatternFilterInBlob(h, dp, ptr::null_mut()), NMERR_NOT_IMPLEMENTED);
            assert_eq!(GetNPPPatternFilterFromBlob(h, dp, ptr::null_mut()), NMERR_NOT_IMPLEMENTED);
            assert_eq!(SetNPPTriggerInBlob(h, dp, ptr::null_mut()), NMERR_NOT_IMPLEMENTED);
            assert_eq!(GetNPPTriggerFromBlob(h, dp, ptr::null_mut()), NMERR_NOT_IMPLEMENTED);

            // 4. SelectNPPBlobFromTable 3-parameter ABI clears *ph_blob and returns NMERR_NO_NPPS.
            let mut selected: HBLOB = 0x1234usize as HBLOB;
            assert_eq!(
                SelectNPPBlobFromTable(ptr::null_mut(), ptr::null_mut(), &mut selected),
                NMERR_NO_NPPS
            );
            assert!(selected.is_null());

            assert_eq!(DestroyBlob(h), NMERR_SUCCESS);
        }
    }
}
