//! Historical Windows Server 2003 SP2 x64 / Windows 10 `apphelp.dll` file-info,
//! AppHelp information context, and Help Center URL exports replacing Wine 12
//! `db/wine12_exports.tsv` stub rows:
//! - `SdbGetFileInfo`
//! - `SdbFreeFileInfo`
//! - `SdbOpenApphelpInformation`
//! - `SdbOpenApphelpInformationByID`
//! - `SdbQueryApphelpInformation`
//! - `SdbCloseApphelpInformation`
//! - `SdbCreateHelpCenterURL`
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` + `OMAP_FROM_SRC` symbol resolution, and `llvm-objdump -d`
//! against Microsoft retail binaries in isolated scratch directories:
//! 1. **Windows Server 2003 SP2 x64 `apphelp.dll` `5.2.3790.3959`**
//!    (`srv03_sp2_rtm.070216-1710`, Machine `0x8664`, `TimeDateStamp 0x45D6CBF8`,
//!    `SizeOfImage 0x41000`, `ImageBase 0x7ff7ce50000`, SHA-256
//!    `66d12eae5951cfe5e8812fa7f44dd3dd6090a4911ed20b38f887a79c287a542a`) with
//!    matching **`apphelp.pdb`** (GUID `{7B002929-B71D-4E86-83A8-0BF090156736}`,
//!    Age `2`, SHA-256
//!    `8bd7cd51df24f9080f5b17051d468a5a682c87a6332600d3281e1af1d5acde00`):
//!    - `SdbGetFileInfo` (ord #70, RVA `0x06720`, helpers `CreateFileInfo`
//!      `0x06880`, `FindFileInfo` `0x06d20`/`0x0bc1a`)
//!    - `SdbFreeFileInfo` (ord #54, RVA `0x27720`)
//!    - `SdbOpenApphelpInformationByID` (ord #102, RVA `0x21160`, helper
//!      `SdbpReadApphelpBasicInfo` `0x20fe0`)
//!    - `SdbOpenApphelpInformation` (ord #101, RVA `0x213a0`)
//!    - `SdbCloseApphelpInformation` (ord #22, RVA `0x216d0`)
//!    - `SdbCreateHelpCenterURL` (ord #28, RVA `0x22010`, helper
//!      `SdbpGetChmFilePath` `0x21a00`)
//!    - `SdbQueryApphelpInformation` (ord #106, RVA `0x232c0`, jump table
//!      `0x237b4` classes `0..=13`, helpers `SdbpReadApphelpLinkInformation`
//!      `0x21750`, `SdbCreateURL` `0x230b0`)
//! 2. **Windows 10 1507 x64 `apphelp.dll` `10.0.10240.16384`**
//!    (Machine `0x8664`, MSDL key `559F389C78000`, SHA-256
//!    `ff85417ff4a574a5e9e84618b1286749c7b9959583b0683674f61ddaec1565a7`) with
//!    matching **`apphelp.pdb`** (GUID `{1FE3127E-C5D1-4715-8B41-3407C1ECE696}`,
//!    Age `1`, SHA-256
//!    `5e469a7212a2272855f0ea51ad258deee3473e1fb624b66bd309a1d0305b9719`),
//!    corroborating identical ABIs, `0xd8`-byte `APPHELPINFOCONTEXT` layout,
//!    all 14 `SdbQueryApphelpInformation` classes (`0x2c1f0`), and
//!    `SdbCreateHelpCenterURL` (`0x2b280`) while confirming `SdbGetFileInfo` /
//!    `SdbFreeFileInfo` were later stubbed in Win10.

use super::*;
use crate::kernel32::memory::{
    inaccessible, read_terminated_bytes, read_terminated_text, GetProcessHeap, HeapAlloc, HeapFree,
};
use crate::kernel32::string::GetUserDefaultUILanguage;
use crate::kernel32::sysinfo::GetSystemWindowsDirectoryW;
use crate::ntdll::{RtlCreateUnicodeString, RtlFreeUnicodeString, UNICODE_STRING};
use std::sync::Arc;

const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const HID_NO_DATABASE: u32 = 0x0000_0004;
const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const SDB_DATABASE_MAIN_MASK: u32 = 0x8000_0000;

const MAX_PATH_WCHARS: usize = 32768;
const MAX_URL_WCHARS: usize = 0x0010_0000;

/// Win64 `FILEINFO` header + 26 × 16-byte `ATTRINFO` array (`0x50 + 26 * 0x10 = 0x1F0`),
/// followed immediately by the inline NUL-terminated UTF-16 full file path (`+0x1F0`).
/// Verified from `CreateFileInfo` (`0x068cf`: `leaq 0x1f0(%rax,%rax), %rbp`).
const FILEINFO_FIXED_SIZE: usize = 0x1F0;
const FILEINFO_OFF_HFILE: usize = 0x08;
const FILEINFO_OFF_IMAGE_BASE: usize = 0x10;
const FILEINFO_OFF_IMAGE_SIZE: usize = 0x18;
const FILEINFO_OFF_NEXT: usize = 0x20;
const FILEINFO_OFF_PATH: usize = 0x28;

/// Win64 `APPHELPINFOCONTEXT` size (`0xD8` = 216 bytes), verified in both
/// Server 2003 SP2 x64 (`0x211a2`, `0x214e2`) and Windows 10 (`0x2bef8`, `0x2bdbf`).
pub(super) const APPHELP_CTX_SIZE: usize = 0xD8;
const APPHELP_CTX_OFF_HSDB: usize = 0x00;
const APPHELP_CTX_OFF_PDB: usize = 0x08;
const APPHELP_CTX_OFF_PDB_DETAILS: usize = 0x10;
const APPHELP_CTX_OFF_DB_TYPE: usize = 0x18;
const APPHELP_CTX_OFF_FLAGS: usize = 0x1C;
const APPHELP_CTX_OFF_GUID_DB: usize = 0x20;
const APPHELP_CTX_OFF_GUID_ID: usize = 0x30;
const APPHELP_CTX_OFF_TI_EXE: usize = 0x44;
const APPHELP_CTX_OFF_TI_APPHELP: usize = 0x48;
const APPHELP_CTX_OFF_HTMLHELPID: usize = 0x4C;
const APPHELP_CTX_OFF_SEVERITY: usize = 0x50;
const APPHELP_CTX_OFF_APPHELP_FLAGS: usize = 0x54;
const APPHELP_CTX_OFF_TI_DETAILS: usize = 0x58;
const APPHELP_CTX_OFF_TI_LINK: usize = 0x5C;
const APPHELP_CTX_OFF_APP_NAME: usize = 0x60;
const APPHELP_CTX_OFF_VENDOR: usize = 0x70;
const APPHELP_CTX_OFF_EXE_NAME: usize = 0x78;
const APPHELP_CTX_OFF_LINK_URL: usize = 0x80;
const APPHELP_CTX_OFF_LINK_TEXT: usize = 0x88;
const APPHELP_CTX_OFF_APP_TITLE: usize = 0x90;
const APPHELP_CTX_OFF_APP_DETAILS: usize = 0x98;
const APPHELP_CTX_OFF_APP_CONTACT: usize = 0xA0;
const APPHELP_CTX_OFF_CREATED_URL: usize = 0xA8;
const APPHELP_CTX_OFF_OFFLINE_CONTENT: usize = 0xB0;
const APPHELP_CTX_OFF_USE_HTML_HELP: usize = 0xB4;
const APPHELP_CTX_OFF_CHM_FILE: usize = 0xB8;
const APPHELP_CTX_OFF_DETAILS_DB: usize = 0xC8;

const ZERO_UNICODE_STRING: UNICODE_STRING = UNICODE_STRING {
    len: 0,
    max: 0,
    buf: std::ptr::null_mut(),
};

/// Maximum UTF-16 code units (excluding NUL) accepted by `RtlCreateUnicodeString`.
pub(super) const MAX_UNICODE_STRING_WCHARS: usize = 0x7FFE;

/// `APPHELPINFOCONTEXT.dwFlags` bits (`SdbCloseApphelpInformation` `0x216e7`, `0x216fb`).
const APPHELP_CTX_FLAG_BORROWED_DETAILS: u32 = 0x1;
const APPHELP_CTX_FLAG_BORROWED_HSDB: u32 = 0x2;

/// `TAG_APPHELP_SP` (`0x1005`, `TAG_TYPE_NULL`) checked by `SdbCreateURL` (`0x230df`).
const TAG_APPHELP_SP: u16 = 0x1005;

const HCP_TOPIC_PREFIX: &str = "hcp://services/layout/fullwindow?topic=";

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

fn guid_to_le_bytes(g: Guid) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&g.d1.to_le_bytes());
    out[4..6].copy_from_slice(&g.d2.to_le_bytes());
    out[6..8].copy_from_slice(&g.d3.to_le_bytes());
    out[8..16].copy_from_slice(&g.d4);
    out
}

fn guid_xor_key(g: Guid) -> u64 {
    let raw = guid_to_le_bytes(g);
    let lo = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    let hi = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    lo ^ hi
}

unsafe fn write_u32_at(base: *mut u8, off: usize, val: u32) {
    base.add(off).cast::<u32>().write_unaligned(val);
}

unsafe fn write_u64_at(base: *mut u8, off: usize, val: u64) {
    base.add(off).cast::<u64>().write_unaligned(val);
}

unsafe fn read_wide_units_bounded(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, max_units).ok()?;
    let mut units = Vec::new();
    units.try_reserve_exact(raw.len() / 2).ok()?;
    for chunk in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Some(units)
}

unsafe fn write_wide_units_z(dst: LPWSTR, units: &[u16]) {
    let raw = dst.cast::<u8>();
    for (i, &u) in units.iter().enumerate() {
        let le = u.to_le_bytes();
        std::ptr::copy_nonoverlapping(le.as_ptr(), raw.add(i * 2), 2);
    }
    let nul = [0u8; 2];
    std::ptr::copy_nonoverlapping(nul.as_ptr(), raw.add(units.len() * 2), 2);
}

fn wide_units_z_bytes(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity((units.len() + 1) * 2);
    for &u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn find_pdb_index_bytes<'a>(db: &'a PdbData, target: u16, key: u16) -> Option<&'a [u8]> {
    let indexes = db.find_child(TAGID_ROOT, TAG_INDEXES)?;
    let mut cur = db.first_child(indexes);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == TAG_INDEX {
            let t = db
                .find_child(cur, TAG_INDEX_TAG)
                .map_or(0, |id| db.read_word(id, 0));
            let k = db
                .find_child(cur, TAG_INDEX_KEY)
                .map_or(0, |id| db.read_word(id, 0));
            if t == target && k == key {
                let bits = db.find_child(cur, TAG_INDEX_BITS)?;
                let (off, len, _) = db.record_bounds(bits)?;
                if len % 12 == 0 {
                    return db.bytes.get(off..off + len);
                }
            }
        }
        cur = db.next_child(indexes, cur);
    }
    None
}

fn read_binary_guid(db: &PdbData, tagid: u32) -> Option<Guid> {
    if (db.tag_at(tagid) & TAG_TYPE_MASK) != TAG_TYPE_BINARY {
        return None;
    }
    let (off, len, _) = db.record_bounds(tagid)?;
    if len != 16 {
        return None;
    }
    let b = db.bytes.get(off..off + 16)?;
    Some(Guid::new(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    ))
}

/// Locates `TAG_EXE` matching `target_guid` (`TAG_EXE_ID`) using the GUID index
/// (`lo ^ hi` hash, matching `SdbFindFirstGUIDIndexedTag` `0x26a60`) if present,
/// or falling back to a verified scan of `TAG_DATABASE` children.
fn find_exe_by_guid(pdb: HANDLE, target_guid: Guid) -> u32 {
    if pdb.is_null() {
        return TAGID_NULL;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = state.pdbs.get(&(pdb as usize)) else {
        return TAGID_NULL;
    };

    if let Some(index_bytes) = find_pdb_index_bytes(db, TAG_EXE, TAG_EXE_ID) {
        let want_key = guid_xor_key(target_guid);
        for chunk in index_bytes.chunks_exact(12) {
            let key = le_u64(chunk, 0).unwrap_or(0);
            if key != want_key {
                continue;
            }
            let id = le_u32(chunk, 8).unwrap_or(TAGID_NULL);
            if db.tag_at(id) == TAG_EXE
                && db.contains_record(id)
                && db
                    .find_child(id, TAG_EXE_ID)
                    .and_then(|t| read_binary_guid(db, t))
                    == Some(target_guid)
            {
                return id;
            }
        }
        return TAGID_NULL;
    }

    let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
        return TAGID_NULL;
    };
    let mut cur = db.first_child(root);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == TAG_EXE
            && db
                .find_child(cur, TAG_EXE_ID)
                .and_then(|t| read_binary_guid(db, t))
                == Some(target_guid)
        {
            return cur;
        }
        cur = db.next_child(root, cur);
    }
    TAGID_NULL
}

fn find_unindexed_apphelp_details(pdb: HANDLE, html_help_id: u32) -> u32 {
    if pdb.is_null() {
        return TAGID_NULL;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = state.pdbs.get(&(pdb as usize)) else {
        return TAGID_NULL;
    };
    let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
        return TAGID_NULL;
    };
    let scan = |parent: u32| -> u32 {
        let mut cur = db.first_child(parent);
        while cur != TAGID_NULL {
            if db.tag_at(cur) == TAG_APPHELP
                && db
                    .find_child(cur, TAG_HTMLHELPID)
                    .is_some_and(|t| db.read_dword(t, !html_help_id) == html_help_id)
            {
                return cur;
            }
            cur = db.next_child(parent, cur);
        }
        TAGID_NULL
    };
    let found = scan(root);
    if found != TAGID_NULL {
        return found;
    }
    if let Some(lib) = db.find_child(root, TAG_LIBRARY) {
        return scan(lib);
    }
    TAGID_NULL
}

/// Mirrors `SdbpReadApphelpBasicInfo` (`0x20fe0`): requires a child `TAG_APPHELP`
/// on `ti_exe` and extracts optional `TAG_HTMLHELPID`, `TAG_PROBLEMSEVERITY`, and
/// `TAG_FLAGS` (each defaulting to `0`).
unsafe fn read_apphelp_basic_info(pdb: HANDLE, ti_exe: u32) -> Option<(u32, u32, u32, u32)> {
    if pdb.is_null() || ti_exe == TAGID_NULL {
        return None;
    }
    let ti_apphelp = SdbFindFirstTag(pdb, ti_exe, TAG_APPHELP);
    if ti_apphelp == TAGID_NULL {
        return None;
    }
    let html_help_id = match SdbFindFirstTag(pdb, ti_apphelp, TAG_HTMLHELPID) {
        TAGID_NULL => 0,
        ti => SdbReadDWORDTag(pdb, ti, 0),
    };
    let severity = match SdbFindFirstTag(pdb, ti_apphelp, TAG_PROBLEMSEVERITY) {
        TAGID_NULL => 0,
        ti => SdbReadDWORDTag(pdb, ti, 0),
    };
    let flags = match SdbFindFirstTag(pdb, ti_apphelp, TAG_FLAGS) {
        TAGID_NULL => 0,
        ti => SdbReadDWORDTag(pdb, ti, 0),
    };
    Some((ti_apphelp, html_help_id, severity, flags))
}

unsafe fn read_tag_wide_units_and_ptr(pdb: HANDLE, parent: u32, tag: u16) -> Option<(Vec<u16>, usize)> {
    if pdb.is_null() || parent == TAGID_NULL {
        return None;
    }
    // Keep the database alive until the copy is complete, including when
    // a caller concurrently releases a borrowed HSDB.
    let mut state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = state.pdbs.get_mut(&(pdb as usize))?;
    let ti = db.find_child(parent, tag)?;
    if db.string_bytes(ti)?.len() > 2 * MAX_URL_WCHARS {
        return None;
    }
    let ptr = db.get_string_ptr(ti);
    let units = db.wide_cache.get(&ti)?.strip_suffix(&[0])?.to_vec();
    Some((units, ptr as usize))
}

// ---------------------------------------------------------------------------
// FILEINFO state & tracking (`SdbGetFileInfo` / `SdbFreeFileInfo`)
// ---------------------------------------------------------------------------

struct FileInfoRecord {
    hsdb: Option<usize>,
    path_lower: String,
}

#[derive(Default)]
struct FileInfoState {
    /// Owned guest `FILEINFO*` pointers allocated by `SdbGetFileInfo`.
    owned: HashMap<usize, FileInfoRecord>,
    /// Per-`HSDB` singly-linked cache (head = last element, matching retail
    /// prepend-to-`hsdb+0x228` order).
    hsdb_lists: HashMap<usize, Vec<usize>>,
}

fn file_info_state() -> &'static Mutex<FileInfoState> {
    static STATE: OnceLock<Mutex<FileInfoState>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

unsafe fn free_file_info_heap_block(base: usize) {
    // The path is inline. No provider populates the optional attribute
    // allocations, so guest-written child slots never confer ownership.
    let _ = HeapFree(GetProcessHeap(), 0, base as *mut c_void);
}

pub(super) unsafe fn cleanup_hsdb_file_infos(hsdb: usize) {
    let to_free: Vec<usize> = {
        let mut st = file_info_state().lock().unwrap_or_else(|e| e.into_inner());
        let list = st.hsdb_lists.remove(&hsdb).unwrap_or_default();
        for &ptr in &list {
            st.owned.remove(&ptr);
        }
        list
    };
    for ptr in to_free {
        free_file_info_heap_block(ptr);
    }
}

/// Allocates or retrieves a cached Win64 `FILEINFO` structure (`0x1F0` bytes
/// plus inline UTF-16 full file path) for `file_path`.
///
/// Matches Windows Server 2003 SP2 x64 `apphelp.dll` `SdbGetFileInfo` (`0x06720`),
/// `CreateFileInfo` (`0x06880`), and `FindFileInfo` (`0x06d20` / `0x0bc1a`).
/// - When `file_handle == INVALID_HANDLE_VALUE` and `image_base == NULL`, resolves
///   the guest path inside mounted guest VFS and requires the file to exist.
/// - When `file_handle != INVALID_HANDLE_VALUE` or `image_base != NULL`, stores
///   `file_path` verbatim without disk existence probing.
/// - When `no_cache == FALSE`, looks up/links the entry in `hsdb`'s cache
///   (case-insensitive path match); when `no_cache != FALSE`, `hsdb` may be
///   `NULL` and the returned pointer is caller-owned via `SdbFreeFileInfo`.
pub unsafe extern "win64" fn SdbGetFileInfo(
    hsdb: HANDLE,
    file_path: LPCWSTR,
    file_handle: HANDLE,
    image_base: *mut c_void,
    image_size: u32,
    no_cache: BOOL,
) -> *mut c_void {
    let Ok(raw_path) = read_terminated_text(file_path as usize, true, MAX_PATH_WCHARS) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if raw_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }

    let use_cache = no_cache == FALSE;
    if use_cache {
        if hsdb.is_null() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
        let valid_hsdb = apphelp_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hsdbs
            .contains_key(&(hsdb as usize));
        if !valid_hsdb {
            set_last_error(ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
    }

    let path_only_mode = file_handle == INVALID_HANDLE_VALUE && image_base.is_null();
    let (resolved_path, clean_path_opt) = if path_only_mode {
        let clean = raw_path.strip_prefix(r"\??\").unwrap_or(&raw_path);
        match super::file::resolve_guest_host(clean, false) {
            Ok((full, _)) => (full, Some(clean.to_string())),
            Err(code) => {
                set_last_error(code);
                return std::ptr::null_mut();
            }
        }
    } else {
        (raw_path, None)
    };

    let path_lower = resolved_path.to_lowercase();

    // Retail (`0x067d9`): when `no_cache == FALSE`, check `hsdb` cache before
    // probing disk existence.
    if use_cache {
        let st = file_info_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = st.hsdb_lists.get(&(hsdb as usize)) {
            for &ptr in list.iter().rev() {
                if st
                    .owned
                    .get(&ptr)
                    .is_some_and(|rec| rec.path_lower == path_lower)
                {
                    return ptr as *mut c_void;
                }
            }
        }
    }

    if let Some(clean) = clean_path_opt {
        match super::file::resolve_guest_host(&clean, true) {
            Ok((_, host)) if host.is_file() => {}
            Ok(_) => {
                set_last_error(ERROR_ACCESS_DENIED);
                return std::ptr::null_mut();
            }
            Err(code) => {
                set_last_error(code);
                return std::ptr::null_mut();
            }
        }
    }

    let units: Vec<u16> = resolved_path.encode_utf16().collect();
    let Some(path_bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return std::ptr::null_mut();
    };
    let Some(total_bytes) = FILEINFO_FIXED_SIZE.checked_add(path_bytes) else {
        return std::ptr::null_mut();
    };

    let raw = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total_bytes).cast::<u8>();
    if raw.is_null() {
        return std::ptr::null_mut();
    }

    let base_addr = raw as usize;
    let inline_path_addr = base_addr + FILEINFO_FIXED_SIZE;

    write_u64_at(raw, FILEINFO_OFF_HFILE, file_handle as usize as u64);
    write_u64_at(raw, FILEINFO_OFF_IMAGE_BASE, image_base as usize as u64);
    write_u32_at(raw, FILEINFO_OFF_IMAGE_SIZE, image_size);
    write_u64_at(raw, FILEINFO_OFF_PATH, inline_path_addr as u64);
    write_wide_units_z(inline_path_addr as LPWSTR, &units);

    {
        // Serialize publication with HSDB teardown and racing cache misses.
        let db = use_cache.then(|| apphelp_state().lock().unwrap_or_else(|e| e.into_inner()));
        if db.as_ref().is_some_and(|s| !s.hsdbs.contains_key(&(hsdb as usize))) {
            drop(db);
            free_file_info_heap_block(base_addr);
            set_last_error(ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
        let mut st = file_info_state().lock().unwrap_or_else(|e| e.into_inner());
        let prev_head = if use_cache {
            if let Some(&existing) = st.hsdb_lists.get(&(hsdb as usize)).and_then(|list| {
                list.iter().find(|p| st.owned.get(*p).is_some_and(|r| r.path_lower == path_lower))
            }) {
                drop(st);
                drop(db);
                free_file_info_heap_block(base_addr);
                return existing as *mut c_void;
            }
            st.hsdb_lists
                .get(&(hsdb as usize))
                .and_then(|v| v.last().copied())
                .unwrap_or(0)
        } else {
            0
        };
        write_u64_at(raw, FILEINFO_OFF_NEXT, prev_head as u64);
        st.owned.insert(
            base_addr,
            FileInfoRecord {
                hsdb: use_cache.then_some(hsdb as usize),
                path_lower,
            },
        );
        if use_cache {
            st.hsdb_lists
                .entry(hsdb as usize)
                .or_default()
                .push(base_addr);
        }
    }

    raw.cast::<c_void>()
}

/// Frees a `FILEINFO` structure allocated by `SdbGetFileInfo`.
///
/// Matches Windows Server 2003 SP2 x64 `apphelp.dll` `SdbFreeFileInfo` (`0x27720`).
pub unsafe extern "win64" fn SdbFreeFileInfo(file_info: *mut c_void) {
    if file_info.is_null() {
        return;
    }
    let addr = file_info as usize;
    let removed = {
        let mut st = file_info_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = st.owned.remove(&addr) else {
            return;
        };
        if let Some(hsdb_key) = rec.hsdb {
            if let Some(list) = st.hsdb_lists.get_mut(&hsdb_key) {
                if let Some(idx) = list.iter().position(|&p| p == addr) {
                    let prev_next = if idx > 0 { list[idx - 1] } else { 0 };
                    // If a newer cached node pointed to `addr` at `+0x20`, relink it.
                    if idx + 1 < list.len() {
                        let successor = list[idx + 1];
                        if inaccessible(successor, FILEINFO_OFF_NEXT + 8, true).is_none() {
                            write_u64_at(successor as *mut u8, FILEINFO_OFF_NEXT, prev_next as u64);
                        }
                    }
                    list.remove(idx);
                }
                if list.is_empty() {
                    st.hsdb_lists.remove(&hsdb_key);
                }
            }
        }
        true
    };
    if removed {
        free_file_info_heap_block(addr);
    }
}

// ---------------------------------------------------------------------------
// APPHELPINFOCONTEXT state (`SdbOpen/Query/CloseApphelpInformation`)
// ---------------------------------------------------------------------------

/// Process-heap `UNICODE_STRING` buffer owned privately by an
/// `APPHELPINFOCONTEXT`. Consumers read `units` and `Drop` frees only `ptr` so
/// mutable guest writes to `+0xB8`/`+0xC8` can never redirect or double-free
/// heap memory.
pub(super) struct OwnedWideHeapBuf {
    ptr: usize,
    byte_len: u16,
    max_len: u16,
    units: Vec<u16>,
}

impl OwnedWideHeapBuf {
    pub(super) unsafe fn from_units(units: Vec<u16>) -> Option<Self> {
        if units.len() > MAX_UNICODE_STRING_WCHARS {
            return None;
        }
        let mut wide_z = Vec::new();
        wide_z.try_reserve_exact(units.len() + 1).ok()?;
        wide_z.extend_from_slice(&units);
        wide_z.push(0);

        let mut us = ZERO_UNICODE_STRING;
        if RtlCreateUnicodeString(&mut us, wide_z.as_ptr()) == 0 || us.buf.is_null() {
            return None;
        }
        Some(Self {
            ptr: us.buf as usize,
            byte_len: us.len,
            max_len: us.max,
            units,
        })
    }

    pub(super) fn unicode_string(&self) -> UNICODE_STRING {
        UNICODE_STRING {
            len: self.byte_len,
            max: self.max_len,
            buf: self.ptr as *mut u16,
        }
    }

    pub(super) fn units(&self) -> &[u16] {
        &self.units
    }

    fn range(&self) -> (usize, usize) {
        (self.ptr, self.max_len as usize)
    }
}

impl Drop for OwnedWideHeapBuf {
    fn drop(&mut self) {
        if self.ptr != 0 {
            let mut us = UNICODE_STRING {
                len: self.byte_len,
                max: self.max_len,
                buf: self.ptr as *mut u16,
            };
            self.ptr = 0;
            unsafe {
                RtlFreeUnicodeString(&mut us);
            }
        }
    }
}

struct ApphelpInfoInner {
    closed: bool,
    hsdb: usize,
    pdb: usize,
    pdb_details: usize,
    retired_details_pdbs: Vec<usize>,
    active_details_users: usize,
    details_gen: u64,
    db_type: u32,
    flags: u32,
    guid_db: Guid,
    guid_id: Guid,
    ti_exe: u32,
    ti_apphelp: u32,
    dw_html_help_id: u32,
    dw_problem_severity: u32,
    dw_apphelp_flags: u32,
    ti_apphelp_details: u32,
    ti_link: u32,
    link_loaded: bool,
    exe_name: Option<Vec<u16>>,
    app_name: Option<Vec<u16>>,
    vendor: Option<Vec<u16>>,
    link_url: Option<Vec<u16>>,
    link_text: Option<Vec<u16>>,
    app_title: Option<Vec<u16>>,
    app_details: Option<Vec<u16>>,
    app_contact: Option<Vec<u16>>,
    created_url_heap: usize,
    created_url_len: usize,
    debug_offline_content: BOOL,
    debug_use_html_help: BOOL,
    debug_chm_file: Option<OwnedWideHeapBuf>,
    debug_details_db: Option<OwnedWideHeapBuf>,
}

pub(super) struct ApphelpInfoContext {
    ctx_addr: usize,
    inner: Mutex<ApphelpInfoInner>,
}

impl ApphelpInfoContext {
    pub(super) fn addr(&self) -> usize {
        self.ctx_addr
    }

    fn overlaps_owned(&self, inner: &ApphelpInfoInner, addr: usize, len: usize) -> bool {
        if ranges_overlap(addr, len, self.ctx_addr, APPHELP_CTX_SIZE) {
            return true;
        }
        if inner.created_url_heap != 0
            && ranges_overlap(addr, len, inner.created_url_heap, inner.created_url_len)
        {
            return true;
        }
        if let Some(chm) = inner.debug_chm_file.as_ref() {
            let (p, n) = chm.range();
            if ranges_overlap(addr, len, p, n) {
                return true;
            }
        }
        if let Some(det) = inner.debug_details_db.as_ref() {
            let (p, n) = det.range();
            if ranges_overlap(addr, len, p, n) {
                return true;
            }
        }
        false
    }

    pub(super) unsafe fn apply_debug_parameters(
        &self,
        offline_content: BOOL,
        use_html_help: BOOL,
        new_chm: Option<OwnedWideHeapBuf>,
        new_details: Option<OwnedWideHeapBuf>,
    ) -> bool {
        let (ok, old_chm, old_details, pdb_to_close) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed || inaccessible(self.ctx_addr, APPHELP_CTX_SIZE, true).is_some() {
                (false, new_chm, new_details, None)
            } else {
                let prev_chm = std::mem::replace(&mut inner.debug_chm_file, new_chm);
                let prev_details = std::mem::replace(&mut inner.debug_details_db, new_details);
                inner.debug_offline_content = offline_content;
                inner.debug_use_html_help = use_html_help;
                inner.details_gen = inner.details_gen.wrapping_add(1);

                // Invalidate cached details metadata so subsequent queries honor
                // any new details DB override or cleared override immediately.
                inner.ti_apphelp_details = TAGID_NULL;
                inner.ti_link = TAGID_NULL;
                inner.link_loaded = false;
                inner.link_url = None;
                inner.link_text = None;
                inner.app_title = None;
                inner.app_details = None;
                inner.app_contact = None;

                let mut close_now = None;
                if inner.pdb_details != 0 {
                    let old_pdb = inner.pdb_details;
                    inner.pdb_details = 0;
                    let borrowed = (inner.flags & APPHELP_CTX_FLAG_BORROWED_DETAILS) != 0;
                    inner.flags &= !APPHELP_CTX_FLAG_BORROWED_DETAILS;
                    if !borrowed {
                        if inner.active_details_users == 0 {
                            close_now = Some(old_pdb);
                        } else {
                            inner.retired_details_pdbs.push(old_pdb);
                        }
                    }
                }

                if inaccessible(self.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
                    let p = self.ctx_addr as *mut u8;
                    write_u64_at(p, APPHELP_CTX_OFF_LINK_URL, 0);
                    write_u64_at(p, APPHELP_CTX_OFF_LINK_TEXT, 0);
                    write_u64_at(p, APPHELP_CTX_OFF_APP_TITLE, 0);
                    write_u64_at(p, APPHELP_CTX_OFF_APP_DETAILS, 0);
                    write_u64_at(p, APPHELP_CTX_OFF_APP_CONTACT, 0);
                }
                sync_guest_ctx_header(self.ctx_addr, &inner);
                (true, prev_chm, prev_details, close_now)
            }
        };

        // Release replaced resources strictly outside the context lock.
        if let Some(pdb) = pdb_to_close {
            SdbCloseDatabase(pdb as HANDLE);
        }
        drop(old_chm);
        drop(old_details);
        ok
    }
}

impl Drop for ApphelpInfoContext {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        let hsdb = if inner.hsdb != 0 && (inner.flags & APPHELP_CTX_FLAG_BORROWED_HSDB) == 0 {
            inner.hsdb
        } else {
            0
        };
        let pdb_details =
            if inner.pdb_details != 0 && (inner.flags & APPHELP_CTX_FLAG_BORROWED_DETAILS) == 0 {
                inner.pdb_details
            } else {
                0
            };
        let retired = std::mem::take(&mut inner.retired_details_pdbs);
        let created_url_heap = inner.created_url_heap;
        inner.created_url_heap = 0;
        inner.created_url_len = 0;
        let debug_chm = inner.debug_chm_file.take();
        let debug_details = inner.debug_details_db.take();

        unsafe {
            if hsdb != 0 {
                SdbReleaseDatabase(hsdb as HANDLE);
            }
            if pdb_details != 0 {
                SdbCloseDatabase(pdb_details as HANDLE);
            }
            for pdb in retired {
                SdbCloseDatabase(pdb as HANDLE);
            }
            let heap = GetProcessHeap();
            if created_url_heap != 0 {
                let _ = HeapFree(heap, 0, created_url_heap as *mut c_void);
            }
            drop(debug_chm);
            drop(debug_details);
            if inaccessible(self.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
                std::ptr::write_bytes(self.ctx_addr as *mut u8, 0, APPHELP_CTX_SIZE);
            }
            let _ = HeapFree(heap, 0, self.ctx_addr as *mut c_void);
        }
    }
}

fn apphelp_info_table() -> &'static Mutex<HashMap<usize, Arc<ApphelpInfoContext>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<ApphelpInfoContext>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) fn pin_apphelp_info_ctx(ctx_handle: HANDLE) -> Option<Arc<ApphelpInfoContext>> {
    if ctx_handle.is_null() {
        return None;
    }
    let tbl = apphelp_info_table().lock().unwrap_or_else(|e| e.into_inner());
    tbl.get(&(ctx_handle as usize)).cloned()
}

unsafe fn sync_guest_ctx_header(ctx_addr: usize, entry: &ApphelpInfoInner) {
    if inaccessible(ctx_addr, APPHELP_CTX_SIZE, true).is_some() {
        return;
    }
    let p = ctx_addr as *mut u8;
    write_u64_at(p, APPHELP_CTX_OFF_HSDB, entry.hsdb as u64);
    write_u64_at(p, APPHELP_CTX_OFF_PDB, entry.pdb as u64);
    write_u64_at(p, APPHELP_CTX_OFF_PDB_DETAILS, entry.pdb_details as u64);
    write_u32_at(p, APPHELP_CTX_OFF_DB_TYPE, entry.db_type);
    write_u32_at(p, APPHELP_CTX_OFF_FLAGS, entry.flags);
    let gdb = guid_to_le_bytes(entry.guid_db);
    let gid = guid_to_le_bytes(entry.guid_id);
    std::ptr::copy_nonoverlapping(gdb.as_ptr(), p.add(APPHELP_CTX_OFF_GUID_DB), 16);
    std::ptr::copy_nonoverlapping(gid.as_ptr(), p.add(APPHELP_CTX_OFF_GUID_ID), 16);
    write_u32_at(p, APPHELP_CTX_OFF_TI_EXE, entry.ti_exe);
    write_u32_at(p, APPHELP_CTX_OFF_TI_APPHELP, entry.ti_apphelp);
    write_u32_at(p, APPHELP_CTX_OFF_HTMLHELPID, entry.dw_html_help_id);
    write_u32_at(p, APPHELP_CTX_OFF_SEVERITY, entry.dw_problem_severity);
    write_u32_at(p, APPHELP_CTX_OFF_APPHELP_FLAGS, entry.dw_apphelp_flags);
    write_u32_at(p, APPHELP_CTX_OFF_TI_DETAILS, entry.ti_apphelp_details);
    write_u32_at(p, APPHELP_CTX_OFF_TI_LINK, entry.ti_link);
    write_u64_at(p, APPHELP_CTX_OFF_CREATED_URL, entry.created_url_heap as u64);
    write_u32_at(
        p,
        APPHELP_CTX_OFF_OFFLINE_CONTENT,
        entry.debug_offline_content as u32,
    );
    write_u32_at(
        p,
        APPHELP_CTX_OFF_USE_HTML_HELP,
        entry.debug_use_html_help as u32,
    );
    let chm_us = entry
        .debug_chm_file
        .as_ref()
        .map_or(ZERO_UNICODE_STRING, OwnedWideHeapBuf::unicode_string);
    let det_us = entry
        .debug_details_db
        .as_ref()
        .map_or(ZERO_UNICODE_STRING, OwnedWideHeapBuf::unicode_string);
    std::ptr::write_unaligned(p.add(APPHELP_CTX_OFF_CHM_FILE).cast::<UNICODE_STRING>(), chm_us);
    std::ptr::write_unaligned(p.add(APPHELP_CTX_OFF_DETAILS_DB).cast::<UNICODE_STRING>(), det_us);
}

unsafe fn alloc_apphelp_info_ctx(entry: ApphelpInfoInner) -> HANDLE {
    let raw = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, APPHELP_CTX_SIZE).cast::<u8>();
    if raw.is_null() {
        return NULL;
    }
    let addr = raw as usize;
    sync_guest_ctx_header(addr, &entry);
    let ctx = Arc::new(ApphelpInfoContext {
        ctx_addr: addr,
        inner: Mutex::new(entry),
    });
    apphelp_info_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, ctx);
    addr as HANDLE
}

/// Opens an `APPHELPINFOCONTEXT` handle for an executable entry identified by
/// database GUID (`guid_db`) and EXE entry GUID (`guid_id`).
///
/// Matches Windows Server 2003 SP2 x64 `SdbOpenApphelpInformation` (`0x213a0`)
/// and Windows 10 `10.0.10240` (`0x2bcb0`). Caller owns the returned handle
/// and must release it with `SdbCloseApphelpInformation`.
pub unsafe extern "win64" fn SdbOpenApphelpInformation(
    guid_db: *const Guid,
    guid_id: *const Guid,
) -> HANDLE {
    if guid_db.is_null()
        || guid_id.is_null()
        || inaccessible(guid_db as usize, 16, false).is_some()
        || inaccessible(guid_id as usize, 16, false).is_some()
    {
        return NULL;
    }
    let g_db = guid_db.read_unaligned();
    let g_id = guid_id.read_unaligned();

    let hsdb = SdbInitDatabaseEx(HID_NO_DATABASE, std::ptr::null(), IMAGE_FILE_MACHINE_I386);
    if hsdb.is_null() {
        return NULL;
    }

    let mut db_type = 0u32;
    let mut path_buf = [0u16; 260];
    let cch = SdbResolveDatabase(
        hsdb,
        &g_db,
        &mut db_type,
        path_buf.as_mut_ptr(),
        path_buf.len() as u32,
    );
    if cch == 0 || cch as usize > path_buf.len() {
        SdbReleaseDatabase(hsdb);
        return NULL;
    }
    if SdbOpenLocalDatabase(hsdb, path_buf.as_ptr()) == FALSE {
        SdbReleaseDatabase(hsdb);
        return NULL;
    }
    let pdb = SdbGetLocalPDB(hsdb);
    if pdb.is_null() {
        SdbReleaseDatabase(hsdb);
        return NULL;
    }

    let ti_exe = find_exe_by_guid(pdb, g_id);
    if ti_exe == TAGID_NULL {
        SdbReleaseDatabase(hsdb);
        return NULL;
    }
    let Some((ti_apphelp, dw_html_help_id, dw_problem_severity, dw_apphelp_flags)) =
        read_apphelp_basic_info(pdb, ti_exe)
    else {
        SdbReleaseDatabase(hsdb);
        return NULL;
    };

    let entry = ApphelpInfoInner {
        closed: false,
        hsdb: hsdb as usize,
        pdb: pdb as usize,
        pdb_details: 0,
        retired_details_pdbs: Vec::new(),
        active_details_users: 0,
        details_gen: 0,
        db_type,
        flags: 0,
        guid_db: g_db,
        guid_id: g_id,
        ti_exe,
        ti_apphelp,
        dw_html_help_id,
        dw_problem_severity,
        dw_apphelp_flags,
        ti_apphelp_details: TAGID_NULL,
        ti_link: TAGID_NULL,
        link_loaded: false,
        exe_name: None,
        app_name: None,
        vendor: None,
        link_url: None,
        link_text: None,
        app_title: None,
        app_details: None,
        app_contact: None,
        created_url_heap: 0,
        created_url_len: 0,
        debug_offline_content: FALSE,
        debug_use_html_help: FALSE,
        debug_chm_file: None,
        debug_details_db: None,
    };

    let handle = alloc_apphelp_info_ctx(entry);
    if handle.is_null() {
        SdbReleaseDatabase(hsdb);
        return NULL;
    }
    handle
}

/// Opens an `APPHELPINFOCONTEXT` handle from an already-open `hsdb` and
/// executable `TAGREF` (`tr_exe`), borrowing `hsdb` (`dwFlags |= 2`) so
/// `SdbCloseApphelpInformation` does not call `SdbReleaseDatabase`.
///
/// Matches Windows Server 2003 SP2 x64 `SdbOpenApphelpInformationByID`
/// (`0x21160`) and Windows 10 `10.0.10240` (`0x2bec0`).
pub unsafe extern "win64" fn SdbOpenApphelpInformationByID(
    hsdb: HANDLE,
    tr_exe: u32,
    db_type: u32,
) -> HANDLE {
    if hsdb.is_null() || tr_exe == TAGID_NULL {
        return NULL;
    }
    let mut pdb: HANDLE = NULL;
    let mut ti_exe = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_exe, &mut pdb, &mut ti_exe) == FALSE
        || pdb.is_null()
        || ti_exe == TAGID_NULL
    {
        return NULL;
    }

    let mut g_db = Guid::ZERO;
    if SdbGetDatabaseID(pdb, &mut g_db) == FALSE {
        return NULL;
    }

    let g_id = {
        let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        st.pdbs
            .get(&(pdb as usize))
            .and_then(|db| db.find_child(ti_exe, TAG_EXE_ID).and_then(|t| read_binary_guid(db, t)))
            .unwrap_or(Guid::ZERO)
    };

    let Some((ti_apphelp, dw_html_help_id, dw_problem_severity, dw_apphelp_flags)) =
        read_apphelp_basic_info(pdb, ti_exe)
    else {
        return NULL;
    };

    let entry = ApphelpInfoInner {
        closed: false,
        hsdb: hsdb as usize,
        pdb: pdb as usize,
        pdb_details: 0,
        retired_details_pdbs: Vec::new(),
        active_details_users: 0,
        details_gen: 0,
        db_type,
        flags: APPHELP_CTX_FLAG_BORROWED_HSDB,
        guid_db: g_db,
        guid_id: g_id,
        ti_exe,
        ti_apphelp,
        dw_html_help_id,
        dw_problem_severity,
        dw_apphelp_flags,
        ti_apphelp_details: TAGID_NULL,
        ti_link: TAGID_NULL,
        link_loaded: false,
        exe_name: None,
        app_name: None,
        vendor: None,
        link_url: None,
        link_text: None,
        app_title: None,
        app_details: None,
        app_contact: None,
        created_url_heap: 0,
        created_url_len: 0,
        debug_offline_content: FALSE,
        debug_use_html_help: FALSE,
        debug_chm_file: None,
        debug_details_db: None,
    };

    alloc_apphelp_info_ctx(entry)
}

/// Closes an `APPHELPINFOCONTEXT` handle opened by `SdbOpenApphelpInformation`
/// or `SdbOpenApphelpInformationByID`, releasing owned database handles, cached
/// URL buffers, and owned debug `UNICODE_STRING` buffers without trusting
/// mutable guest pointers. Returns `TRUE` for `NULL` and valid handles.
///
/// Matches Windows Server 2003 SP2 x64 `SdbCloseApphelpInformation` (`0x216d0`)
/// and Windows 10 `10.0.10240` (`0x2b1d0`).
pub unsafe extern "win64" fn SdbCloseApphelpInformation(ctx_handle: HANDLE) -> BOOL {
    if ctx_handle.is_null() {
        return TRUE;
    }
    let addr = ctx_handle as usize;
    let Some(ctx) = apphelp_info_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&addr)
    else {
        return FALSE;
    };

    {
        let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.closed = true;
    }
    // Dropping `ctx` synchronously releases all owned handles/buffers when no
    // concurrent operation holds a pin; otherwise cleanup completes when the
    // last in-flight pin drops.
    drop(ctx);
    TRUE
}

struct DetailsLease {
    ctx: Arc<ApphelpInfoContext>,
    pdb_details: HANDLE,
    ti_details: u32,
}

impl Drop for DetailsLease {
    fn drop(&mut self) {
        let to_close = {
            let mut inner = self.ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active_details_users = inner.active_details_users.saturating_sub(1);
            if inner.active_details_users == 0 && !inner.retired_details_pdbs.is_empty() {
                std::mem::take(&mut inner.retired_details_pdbs)
            } else {
                Vec::new()
            }
        };
        for pdb in to_close {
            unsafe {
                SdbCloseDatabase(pdb as HANDLE);
            }
        }
    }
}

/// Ensures `pdb_details` and `ti_apphelp_details` are resolved for query classes
/// `6..=10` (and custom class `11`), honoring any `pszDetailsDatabase` override
/// set by `SdbSetApphelpDebugParameters` and pinning `pdb_details` for the
/// lifetime of the returned `DetailsLease`.
unsafe fn ensure_details_entry(ctx: &Arc<ApphelpInfoContext>) -> Option<DetailsLease> {
    let mut lease: Option<DetailsLease> = None;
    let (pdb, db_type, html_help_id, details_override, details_gen) = {
        let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return None;
        }
        if inner.pdb_details != 0 {
            inner.active_details_users += 1;
            let l = DetailsLease {
                ctx: Arc::clone(ctx),
                pdb_details: inner.pdb_details as HANDLE,
                ti_details: inner.ti_apphelp_details,
            };
            if l.ti_details != TAGID_NULL {
                return Some(l);
            }
            lease = Some(l);
        }
        (
            inner.pdb as HANDLE,
            inner.db_type,
            inner.dw_html_help_id,
            inner.debug_details_db.as_ref().map(|b| b.units().to_vec()),
            inner.details_gen,
        )
    };

    let mut lease = if let Some(l) = lease {
        l
    } else {
        let (pdb_details, opened_new_details) = if let Some(mut override_units) = details_override {
            override_units.push(0);
            let h = SdbOpenApphelpDetailsDatabase(override_units.as_ptr());
            if h.is_null() {
                return None;
            }
            (h, true)
        } else if (db_type & SDB_DATABASE_MAIN_MASK) != 0 {
            let h = SdbOpenApphelpDetailsDatabase(std::ptr::null());
            if h.is_null() {
                return None;
            }
            (h, true)
        } else {
            if pdb.is_null() {
                return None;
            }
            (pdb, false)
        };

        let mut close_dup = false;
        let acquired = {
            let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed || inner.details_gen != details_gen {
                close_dup = opened_new_details;
                None
            } else if inner.pdb_details == 0 {
                inner.pdb_details = pdb_details as usize;
                if opened_new_details {
                    inner.flags &= !APPHELP_CTX_FLAG_BORROWED_DETAILS;
                } else {
                    inner.flags |= APPHELP_CTX_FLAG_BORROWED_DETAILS;
                }
                sync_guest_ctx_header(ctx.ctx_addr, &inner);
                inner.active_details_users += 1;
                Some(DetailsLease {
                    ctx: Arc::clone(ctx),
                    pdb_details,
                    ti_details: inner.ti_apphelp_details,
                })
            } else {
                // Another thread won the race; reuse existing handle and close our duplicate.
                close_dup = opened_new_details;
                inner.active_details_users += 1;
                Some(DetailsLease {
                    ctx: Arc::clone(ctx),
                    pdb_details: inner.pdb_details as HANDLE,
                    ti_details: inner.ti_apphelp_details,
                })
            }
        };
        if close_dup {
            SdbCloseDatabase(pdb_details);
        }
        acquired?
    };

    if lease.ti_details == TAGID_NULL {
        let has_index = SdbGetIndex(
            lease.pdb_details,
            TAG_APPHELP,
            TAG_HTMLHELPID,
            std::ptr::null_mut(),
        ) != TAGID_NULL;
        let ti_details = if has_index {
            let mut find_info = [0u8; 40];
            SdbFindFirstDWORDIndexedTag(
                lease.pdb_details,
                TAG_APPHELP,
                TAG_HTMLHELPID,
                html_help_id,
                find_info.as_mut_ptr(),
            )
        } else {
            find_unindexed_apphelp_details(lease.pdb_details, html_help_id)
        };
        if ti_details == TAGID_NULL {
            return None;
        }
        let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed || inner.pdb_details != lease.pdb_details as usize {
            return None;
        }
        inner.ti_apphelp_details = ti_details;
        sync_guest_ctx_header(ctx.ctx_addr, &inner);
        lease.ti_details = ti_details;
    }

    Some(lease)
}

/// Mirrors `SdbpReadApphelpLinkInformation` (`0x21750`): finds child `TAG_LINK`
/// (`0x700E`) under `ti_apphelp_details` and caches `TAG_LINK_URL` (`0x6019`)
/// and `TAG_LINK_TEXT` (`0x601A`).
unsafe fn ensure_link_info(
    ctx: &Arc<ApphelpInfoContext>,
    pdb_details: HANDLE,
    ti_details: u32,
) -> bool {
    {
        let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed || inner.pdb_details != pdb_details as usize {
            return false;
        }
        if inner.link_loaded {
            return true;
        }
    }

    let ti_link = SdbFindFirstTag(pdb_details, ti_details, TAG_LINK);
    if ti_link == TAGID_NULL {
        return false;
    }
    let url_res = read_tag_wide_units_and_ptr(pdb_details, ti_link, TAG_LINK_URL);
    let text_res = read_tag_wide_units_and_ptr(pdb_details, ti_link, TAG_LINK_TEXT);

    let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.closed || inner.pdb_details != pdb_details as usize {
        return false;
    }
    inner.ti_link = ti_link;
    inner.link_loaded = true;
    if let Some((units, ptr)) = url_res {
        inner.link_url = Some(units);
        if inaccessible(ctx.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
            write_u64_at(ctx.ctx_addr as *mut u8, APPHELP_CTX_OFF_LINK_URL, ptr as u64);
        }
    }
    if let Some((units, ptr)) = text_res {
        inner.link_text = Some(units);
        if inaccessible(ctx.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
            write_u64_at(ctx.ctx_addr as *mut u8, APPHELP_CTX_OFF_LINK_TEXT, ptr as u64);
        }
    }
    sync_guest_ctx_header(ctx.ctx_addr, &inner);
    true
}

/// Queries an `APPHELPINFOCONTEXT` handle for one of the 14 information classes
/// (`0..=13`). Returns the required/written size in bytes (including NUL for
/// UTF-16 strings), or `0` when the handle/class is invalid or the requested
/// field is absent. When `buf` is `NULL` or `buf_size < required`, returns
/// `required` without writing to `buf`.
///
/// Matches Windows Server 2003 SP2 x64 `SdbQueryApphelpInformation` (`0x232c0`,
/// jump table `0x237b4`) and Windows 10 `10.0.10240` (`0x2c1f0`).
pub unsafe extern "win64" fn SdbQueryApphelpInformation(
    ctx_handle: HANDLE,
    info_class: i32,
    buf: *mut c_void,
    buf_size: u32,
) -> u32 {
    if ctx_handle.is_null() || !(0..=13).contains(&info_class) {
        return 0;
    }
    let Some(ctx) = pin_apphelp_info_ctx(ctx_handle) else {
        return 0;
    };

    let details_lease = if (6..=10).contains(&info_class) {
        match ensure_details_entry(&ctx) {
            Some(lease) => Some(lease),
            None => return 0,
        }
    } else {
        None
    };

    let payload: Vec<u8> = match info_class {
        0 => {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            inner.dw_apphelp_flags.to_le_bytes().to_vec()
        }
        1..=3 => {
            let (tag, field_off, cached, pdb, ti_exe) = {
                let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return 0;
                }
                match info_class {
                    1 => (
                        TAG_NAME,
                        APPHELP_CTX_OFF_EXE_NAME,
                        inner.exe_name.clone(),
                        inner.pdb as HANDLE,
                        inner.ti_exe,
                    ),
                    2 => (
                        TAG_APP_NAME,
                        APPHELP_CTX_OFF_APP_NAME,
                        inner.app_name.clone(),
                        inner.pdb as HANDLE,
                        inner.ti_exe,
                    ),
                    _ => (
                        TAG_VENDOR,
                        APPHELP_CTX_OFF_VENDOR,
                        inner.vendor.clone(),
                        inner.pdb as HANDLE,
                        inner.ti_exe,
                    ),
                }
            };
            let units = if let Some(u) = cached {
                u
            } else {
                let Some((u, ptr)) = read_tag_wide_units_and_ptr(pdb, ti_exe, tag) else {
                    return 0;
                };
                let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return 0;
                }
                match info_class {
                    1 => inner.exe_name = Some(u.clone()),
                    2 => inner.app_name = Some(u.clone()),
                    _ => inner.vendor = Some(u.clone()),
                }
                if inaccessible(ctx.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
                    write_u64_at(ctx.ctx_addr as *mut u8, field_off, ptr as u64);
                }
                u
            };
            wide_units_z_bytes(&units)
        }
        4 => {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            inner.dw_html_help_id.to_le_bytes().to_vec()
        }
        5 => {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            inner.dw_problem_severity.to_le_bytes().to_vec()
        }
        6 | 7 => {
            let lease = details_lease.as_ref().unwrap();
            if !ensure_link_info(&ctx, lease.pdb_details, lease.ti_details) {
                return 0;
            }
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            let maybe = if info_class == 6 {
                inner.link_url.as_ref()
            } else {
                inner.link_text.as_ref()
            };
            let Some(units) = maybe else {
                return 0;
            };
            wide_units_z_bytes(units)
        }
        8..=10 => {
            let lease = details_lease.as_ref().unwrap();
            let (tag, field_off, cached) = {
                let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return 0;
                }
                match info_class {
                    8 => (
                        TAG_APPHELP_TITLE,
                        APPHELP_CTX_OFF_APP_TITLE,
                        inner.app_title.clone(),
                    ),
                    9 => (
                        TAG_APPHELP_DETAILS,
                        APPHELP_CTX_OFF_APP_DETAILS,
                        inner.app_details.clone(),
                    ),
                    _ => (
                        TAG_APPHELP_CONTACT,
                        APPHELP_CTX_OFF_APP_CONTACT,
                        inner.app_contact.clone(),
                    ),
                }
            };
            let units = if let Some(u) = cached {
                u
            } else {
                let Some((u, ptr)) =
                    read_tag_wide_units_and_ptr(lease.pdb_details, lease.ti_details, tag)
                else {
                    return 0;
                };
                let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed || inner.pdb_details != lease.pdb_details as usize {
                    return 0;
                }
                match info_class {
                    8 => inner.app_title = Some(u.clone()),
                    9 => inner.app_details = Some(u.clone()),
                    _ => inner.app_contact = Some(u.clone()),
                }
                if inaccessible(ctx.ctx_addr, APPHELP_CTX_SIZE, true).is_none() {
                    write_u64_at(ctx.ctx_addr as *mut u8, field_off, ptr as u64);
                }
                u
            };
            wide_units_z_bytes(&units)
        }
        11 => {
            // Mirrors `SdbCreateURL` (`0x230b0` / Win10 `0x2b790`), honoring
            // `bOfflineContent`, `bUseHtmlHelp`, and `pszChmFile` debug settings.
            let (pdb, ti_apphelp, db_type, html_help_id, offline, use_hh, chm_override) = {
                let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return 0;
                }
                (
                    inner.pdb as HANDLE,
                    inner.ti_apphelp,
                    inner.db_type,
                    inner.dw_html_help_id,
                    inner.debug_offline_content,
                    inner.debug_use_html_help,
                    inner.debug_chm_file.as_ref().map(|b| b.units().to_vec()),
                )
            };

            let custom_chm = chm_override.filter(|u| !u.is_empty());
            let force_offline = offline != FALSE || use_hh != FALSE || custom_chm.is_some();
            let use_custom_link = (db_type & SDB_DATABASE_MAIN_MASK) == 0 && !force_offline;

            let final_units: Vec<u16> = if use_custom_link {
                let Some(lease) = ensure_details_entry(&ctx) else {
                    return 0;
                };
                if !ensure_link_info(&ctx, lease.pdb_details, lease.ti_details) {
                    return 0;
                }
                let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed {
                    return 0;
                }
                let Some(units) = inner.link_url.clone() else {
                    return 0;
                };
                units
            } else {
                let is_sp = BOOL::from(
                    !pdb.is_null()
                        && ti_apphelp != TAGID_NULL
                        && SdbFindFirstTag(pdb, ti_apphelp, TAG_APPHELP_SP) != TAGID_NULL,
                );
                let Some((default_chm, suffix)) = resolve_chm_path_and_suffix(is_sp) else {
                    return 0;
                };
                let chm_path = match custom_chm {
                    Some(units) => String::from_utf16_lossy(&units),
                    None => default_chm,
                };
                if use_hh != FALSE {
                    format!("{chm_path}::/idh_w2_{}{suffix}", html_help_id as i32)
                        .encode_utf16()
                        .collect()
                } else {
                    let Some(hcp) = build_hcp_url_for_chm(&chm_path, html_help_id, &suffix) else {
                        return 0;
                    };
                    hcp
                }
            };

            wide_units_z_bytes(&final_units)
        }
        12 => {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            inner.ti_exe.to_le_bytes().to_vec()
        }
        13 => {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return 0;
            }
            guid_to_le_bytes(inner.guid_db).to_vec()
        }
        _ => return 0,
    };

    let Ok(needed) = u32::try_from(payload.len()) else {
        return 0;
    };
    if needed > 0 && !buf.is_null() && needed <= buf_size {
        if inaccessible(buf as usize, payload.len(), true).is_some() {
            return 0;
        }
        {
            let inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed || ctx.overlaps_owned(&inner, buf as usize, payload.len()) {
                return 0;
            }
        }
        if info_class == 11 {
            // Cache the generated URL on the process heap at `ctx+0xa8` (freeing
            // any prior cached buffer outside the lock).
            let heap = GetProcessHeap();
            let url_heap = HeapAlloc(heap, HEAP_ZERO_MEMORY, payload.len()).cast::<u8>();
            if url_heap.is_null() {
                return 0;
            }
            std::ptr::copy_nonoverlapping(payload.as_ptr(), url_heap, payload.len());
            let (installed, to_free) = {
                let mut inner = ctx.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.closed || ctx.overlaps_owned(&inner, buf as usize, payload.len()) {
                    (false, url_heap as usize)
                } else {
                    let prev = inner.created_url_heap;
                    inner.created_url_heap = url_heap as usize;
                    inner.created_url_len = payload.len();
                    sync_guest_ctx_header(ctx.ctx_addr, &inner);
                    (true, prev)
                }
            };
            if to_free != 0 {
                let _ = HeapFree(heap, 0, to_free as *mut c_void);
            }
            if !installed {
                return 0;
            }
        }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), buf.cast::<u8>(), payload.len());
    }
    needed
}

// ---------------------------------------------------------------------------
// SdbCreateHelpCenterURL (`0x22010` / Win10 `0x2b280`)
// ---------------------------------------------------------------------------

unsafe fn resolve_chm_path_and_suffix(is_service_pack: BOOL) -> Option<(String, String)> {
    let mut dir_buf = [0u16; 260];
    let len = GetSystemWindowsDirectoryW(dir_buf.as_mut_ptr(), dir_buf.len() as u32) as usize;
    if len == 0 || len >= dir_buf.len() {
        return None;
    }
    let win_dir = String::from_utf16_lossy(&dir_buf[..len]);
    let lang_id = GetUserDefaultUILanguage();

    if is_service_pack != FALSE {
        let chm = format!(r"{win_dir}\Help\apps_sp.chm");
        let suffix = format!("_{lang_id:x}.htm");
        return Some((chm, suffix));
    }

    let suffix = String::from(".htm");
    if lang_id != 0x0409 {
        let mui = format!(r"{win_dir}\Help\MUI\{lang_id:04x}\apps.chm");
        if super::file::resolve_guest_host(&mui, true).is_ok_and(|(_, h)| h.is_file()) {
            return Some((mui, suffix));
        }
    }
    let chm = format!(r"{win_dir}\Help\apps.chm");
    Some((chm, suffix))
}

unsafe fn build_hcp_url_for_chm(
    chm_path: &str,
    html_help_id: u32,
    suffix: &str,
) -> Option<Vec<u16>> {
    let topic = format!("ms-its:{chm_path}::/idh_w2_{}{suffix}", html_help_id as i32);
    let topic_z = to_wide_z(&topic);

    let mut esc_cch = 0u32;
    let _ = SdbEscapeApphelpURL(std::ptr::null_mut(), &mut esc_cch, topic_z.as_ptr());
    if esc_cch == 0 || esc_cch as usize > MAX_URL_WCHARS {
        return None;
    }
    let mut esc_buf = vec![0u16; esc_cch as usize];
    let mut esc_cap = esc_cch;
    if SdbEscapeApphelpURL(esc_buf.as_mut_ptr(), &mut esc_cap, topic_z.as_ptr()) == FALSE {
        return None;
    }
    let esc_len = esc_buf
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(esc_buf.len());

    let mut full: Vec<u16> = HCP_TOPIC_PREFIX.encode_utf16().collect();
    full.extend_from_slice(&esc_buf[..esc_len]);
    Some(full)
}

/// Builds a Help Center URL for either a standard database (`db_type & 0x8000_0000 != 0`,
/// returning `hcp://services/layout/fullwindow?topic=<escaped ms-its:...>`) or a custom
/// database (`db_type & 0x8000_0000 == 0`, returning `url` verbatim).
///
/// `*pcb_buf` is in **bytes** (including the UTF-16 NUL terminator).
/// Matches Windows Server 2003 SP2 x64 `SdbCreateHelpCenterURL` (`0x22010`, helper
/// `SdbpGetChmFilePath` `0x21a00`) and Windows 10 `10.0.10240` (`0x2b280`).
pub unsafe extern "win64" fn SdbCreateHelpCenterURL(
    is_service_pack: BOOL,
    db_type: u32,
    html_help_id: u32,
    url: LPCWSTR,
    out_buf: LPWSTR,
    pcb_buf: *mut u32,
) -> BOOL {
    let final_units: Vec<u16> = if (db_type & SDB_DATABASE_MAIN_MASK) == 0 {
        // Custom DB: requires non-null readable URL, returned verbatim.
        let Some(units) = read_wide_units_bounded(url, MAX_URL_WCHARS) else {
            return FALSE;
        };
        units
    } else {
        // Standard DB: construct `hcp://services/layout/fullwindow?topic=` +
        // `SdbEscapeApphelpURL("ms-its:<chm>::/idh_w2_<id><suffix>")`.
        let Some((chm_path, suffix)) = resolve_chm_path_and_suffix(is_service_pack) else {
            return FALSE;
        };
        let Some(full) = build_hcp_url_for_chm(&chm_path, html_help_id, &suffix) else {
            return FALSE;
        };
        full
    };

    let Some(needed_bytes_usize) = final_units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
    else {
        return FALSE;
    };
    let Ok(needed_bytes) = u32::try_from(needed_bytes_usize) else {
        return FALSE;
    };

    if !pcb_buf.is_null() && inaccessible(pcb_buf as usize, 4, true).is_some() {
        return FALSE;
    }

    if out_buf.is_null() {
        if !pcb_buf.is_null() {
            pcb_buf.write_unaligned(needed_bytes);
        }
        return TRUE;
    }

    if pcb_buf.is_null() {
        // Retail (`0x22509` / Win10 `0x2b6a2`): returns TRUE without writing.
        return TRUE;
    }

    let cap_bytes = pcb_buf.read_unaligned();
    if needed_bytes > cap_bytes
        || ranges_overlap(out_buf as usize, needed_bytes_usize, pcb_buf as usize, 4)
    {
        // Retail (`0x22515` / Win10 `0x2b6aa`): leaves `*pcb_buf` and `out_buf` untouched.
        return FALSE;
    }

    if inaccessible(out_buf as usize, needed_bytes_usize, true).is_some() {
        return FALSE;
    }
    write_wide_units_z(out_buf, &final_units);
    pcb_buf.write_unaligned(needed_bytes);
    TRUE
}

// ---------------------------------------------------------------------------
// Native unit tests (MUST stay below all `extern "win64"` exports for build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;

    unsafe fn read_u64_at(base: *const u8, off: usize) -> u64 {
        base.add(off).cast::<u64>().read_unaligned()
    }

    struct RawSdb {
        buf: Vec<u8>,
        strings: Vec<u8>,
    }

    impl RawSdb {
        fn new() -> Self {
            Self {
                buf: Vec::new(),
                strings: Vec::new(),
            }
        }

        fn add_string(&mut self, s: &str) -> u32 {
            let rel = (self.strings.len() + 6) as u32;
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = (units.len() * 2) as u32;
            self.strings
                .extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            self.strings.extend_from_slice(&byte_len.to_le_bytes());
            for u in units {
                self.strings.extend_from_slice(&u.to_le_bytes());
            }
            rel
        }

        fn w_list(out: &mut Vec<u8>, tag: u16, body: &[u8]) -> u32 {
            let off = out.len() as u32;
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(body);
            off
        }

        fn w_dword(out: &mut Vec<u8>, tag: u16, val: u32) {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
        }

        fn w_word(out: &mut Vec<u8>, tag: u16, val: u16) {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
        }

        fn w_null(out: &mut Vec<u8>, tag: u16) {
            out.extend_from_slice(&tag.to_le_bytes());
        }

        fn w_bin(out: &mut Vec<u8>, tag: u16, data: &[u8]) {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }

        fn build_indexed(
            db_guid: Guid,
            exe_guid: Guid,
            html_help_id: u32,
            severity: u32,
            ah_flags: u32,
            with_sp_tag: bool,
        ) -> Vec<u8> {
            Self::build_indexed_custom(
                db_guid,
                exe_guid,
                html_help_id,
                severity,
                ah_flags,
                with_sp_tag,
                "https://example.invalid/kb/98",
                "More Info 98",
                "AppHelp Title 98",
                "AppHelp Details 98",
                "support@example.invalid",
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn build_indexed_custom(
            db_guid: Guid,
            exe_guid: Guid,
            html_help_id: u32,
            severity: u32,
            ah_flags: u32,
            with_sp_tag: bool,
            link_url: &str,
            link_text: &str,
            title: &str,
            details: &str,
            contact: &str,
        ) -> Vec<u8> {
            let mut s = Self::new();
            let s_dbname = s.add_string("TestApphelpDB98");
            let s_exe = s.add_string("sample98.exe");
            let s_app = s.add_string("Sample App 98");
            let s_vendor = s.add_string("Contoso Labs");
            let s_url = s.add_string(link_url);
            let s_link_text = s.add_string(link_text);
            let s_title = s.add_string(title);
            let s_details = s.add_string(details);
            let s_contact = s.add_string(contact);

            // Build EXE child TAG_APPHELP
            let mut exe_ah = Vec::new();
            Self::w_dword(&mut exe_ah, TAG_HTMLHELPID, html_help_id);
            Self::w_dword(&mut exe_ah, TAG_PROBLEMSEVERITY, severity);
            Self::w_dword(&mut exe_ah, TAG_FLAGS, ah_flags);
            if with_sp_tag {
                Self::w_null(&mut exe_ah, TAG_APPHELP_SP);
            }

            let mut exe_body = Vec::new();
            Self::w_dword(&mut exe_body, TAG_NAME, s_exe);
            Self::w_dword(&mut exe_body, TAG_APP_NAME, s_app);
            Self::w_dword(&mut exe_body, TAG_VENDOR, s_vendor);
            Self::w_bin(&mut exe_body, TAG_EXE_ID, &guid_to_le_bytes(exe_guid));
            Self::w_list(&mut exe_body, TAG_APPHELP, &exe_ah);

            // Build top-level details TAG_APPHELP (with TAG_LINK + details strings)
            let mut link_body = Vec::new();
            Self::w_dword(&mut link_body, TAG_LINK_URL, s_url);
            Self::w_dword(&mut link_body, TAG_LINK_TEXT, s_link_text);

            let mut details_ah = Vec::new();
            Self::w_dword(&mut details_ah, TAG_HTMLHELPID, html_help_id);
            Self::w_dword(&mut details_ah, TAG_PROBLEMSEVERITY, severity);
            Self::w_dword(&mut details_ah, TAG_FLAGS, ah_flags);
            Self::w_list(&mut details_ah, TAG_LINK, &link_body);
            Self::w_dword(&mut details_ah, TAG_APPHELP_TITLE, s_title);
            Self::w_dword(&mut details_ah, TAG_APPHELP_DETAILS, s_details);
            Self::w_dword(&mut details_ah, TAG_APPHELP_CONTACT, s_contact);

            let mut db_body = Vec::new();
            Self::w_dword(&mut db_body, TAG_NAME, s_dbname);
            Self::w_bin(&mut db_body, TAG_DATABASE_ID, &guid_to_le_bytes(db_guid));
            let exe_rel = Self::w_list(&mut db_body, TAG_EXE, &exe_body);
            let details_rel = Self::w_list(&mut db_body, TAG_APPHELP, &details_ah);

            // Compute exact absolute offsets after header + TAG_INDEXES block.
            // Build dummy index block first to measure exact byte size.
            let make_indexes = |exe_off: u32, details_off: u32| -> Vec<u8> {
                let mut idx_exe = Vec::new();
                Self::w_word(&mut idx_exe, TAG_INDEX_TAG, TAG_EXE);
                Self::w_word(&mut idx_exe, TAG_INDEX_KEY, TAG_EXE_ID);
                let mut bits_exe = Vec::new();
                bits_exe.extend_from_slice(&guid_xor_key(exe_guid).to_le_bytes());
                bits_exe.extend_from_slice(&exe_off.to_le_bytes());
                Self::w_bin(&mut idx_exe, TAG_INDEX_BITS, &bits_exe);

                let mut idx_ah = Vec::new();
                Self::w_word(&mut idx_ah, TAG_INDEX_TAG, TAG_APPHELP);
                Self::w_word(&mut idx_ah, TAG_INDEX_KEY, TAG_HTMLHELPID);
                let mut bits_ah = Vec::new();
                bits_ah.extend_from_slice(&(html_help_id as u64).to_le_bytes());
                bits_ah.extend_from_slice(&details_off.to_le_bytes());
                Self::w_bin(&mut idx_ah, TAG_INDEX_BITS, &bits_ah);

                let mut all_idx = Vec::new();
                Self::w_list(&mut all_idx, TAG_INDEX, &idx_exe);
                Self::w_list(&mut all_idx, TAG_INDEX, &idx_ah);
                let mut wrap = Vec::new();
                Self::w_list(&mut wrap, TAG_INDEXES, &all_idx);
                wrap
            };

            let dummy_idx = make_indexes(0, 0);
            let db_start = (SDB_HEADER_SIZE + dummy_idx.len() + 6) as u32;
            let indexes = make_indexes(db_start + exe_rel, db_start + details_rel);
            assert_eq!(indexes.len(), dummy_idx.len());

            s.buf.extend_from_slice(&2u32.to_le_bytes());
            s.buf.extend_from_slice(&1u32.to_le_bytes());
            s.buf.extend_from_slice(b"sdbf");
            s.buf.extend_from_slice(&indexes);
            Self::w_list(&mut s.buf, TAG_DATABASE, &db_body);
            Self::w_list(&mut s.buf, TAG_STRINGTABLE, &s.strings);
            s.buf
        }
    }

    fn read_wide_slice(bytes: &[u8]) -> String {
        assert!(bytes.len() >= 2 && bytes.len() % 2 == 0);
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(*units.last().unwrap(), 0);
        String::from_utf16_lossy(&units[..units.len() - 1])
    }

    #[test]
    fn file_info_uncached_cached_subfree_and_validation() {
        let dir = std::env::temp_dir().join(format!("apphelp_sdb98_fi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\sdb98-fi", &dir);
        let sample = dir.join("sample98.bin");
        std::fs::write(&sample, b"hello sdb98 file info").unwrap();

        unsafe {
            let guest_path = r"Q:\sdb98-fi\sample98.bin";
            let guest_path_w = to_wide_z(guest_path);
            let missing_w = to_wide_z(r"Q:\sdb98-fi\does_not_exist_98.bin");

            // Negative checks: NULL path, non-existent file, cache without valid HSDB
            assert!(SdbGetFileInfo(
                NULL,
                std::ptr::null(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                TRUE,
            )
            .is_null());
            assert!(SdbGetFileInfo(
                NULL,
                missing_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                TRUE,
            )
            .is_null());
            assert!(SdbGetFileInfo(
                NULL,
                guest_path_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                FALSE,
            )
            .is_null());

            // Uncached path-only lookup (`hsdb == NULL`, `no_cache == TRUE`)
            let fi1 = SdbGetFileInfo(
                NULL,
                guest_path_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                TRUE,
            );
            assert!(!fi1.is_null());
            let p1 = fi1.cast::<u8>();
            assert_eq!(
                read_u64_at(p1, FILEINFO_OFF_HFILE),
                INVALID_HANDLE_VALUE as usize as u64
            );
            assert_eq!(read_u64_at(p1, FILEINFO_OFF_IMAGE_BASE), 0);
            assert_eq!(
                p1.add(FILEINFO_OFF_IMAGE_SIZE)
                    .cast::<u32>()
                    .read_unaligned(),
                0
            );
            assert_eq!(read_u64_at(p1, FILEINFO_OFF_NEXT), 0);
            let path_ptr = read_u64_at(p1, FILEINFO_OFF_PATH) as LPCWSTR;
            assert_eq!(path_ptr as usize, (fi1 as usize) + FILEINFO_FIXED_SIZE);
            let got_path = read_terminated_text(path_ptr as usize, true, 1024).unwrap();
            assert!(got_path.eq_ignore_ascii_case(guest_path));

            // A forged attribute pointer must not transfer ownership.
            let sub = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
            assert!(!sub.is_null());
            write_u64_at(p1, 0x38, sub as usize as u64);
            SdbFreeFileInfo(fi1);
            assert_eq!(HeapFree(GetProcessHeap(), 0, sub), TRUE);
            // Repeated free and NULL free must both be safe no-ops.
            SdbFreeFileInfo(fi1);
            SdbFreeFileInfo(std::ptr::null_mut());

            // Cached lookup via HSDB (case-insensitive cache hit + image-base verbatim mode)
            let hsdb = SdbInitDatabaseEx(HID_NO_DATABASE, std::ptr::null(), IMAGE_FILE_MACHINE_I386);
            assert!(!hsdb.is_null());
            let fi_a = SdbGetFileInfo(
                hsdb,
                guest_path_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                FALSE,
            );
            assert!(!fi_a.is_null());
            let upper_w = to_wide_z(&guest_path.to_uppercase());
            let fi_a_dup = SdbGetFileInfo(
                hsdb,
                upper_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                FALSE,
            );
            assert_eq!(fi_a, fi_a_dup);

            // Verbatim image_base mode skips disk existence check
            let mut img = [0u8; 64];
            let fake_w = to_wide_z(r"C:\Virtual\InMemory98.exe");
            let fi_b = SdbGetFileInfo(
                hsdb,
                fake_w.as_ptr(),
                INVALID_HANDLE_VALUE,
                img.as_mut_ptr().cast(),
                64,
                FALSE,
            );
            assert!(!fi_b.is_null());
            assert_ne!(fi_b, fi_a);
            let pb = fi_b.cast::<u8>();
            assert_eq!(
                read_u64_at(pb, FILEINFO_OFF_IMAGE_BASE),
                img.as_ptr() as usize as u64
            );
            assert_eq!(
                pb.add(FILEINFO_OFF_IMAGE_SIZE)
                    .cast::<u32>()
                    .read_unaligned(),
                64
            );
            assert_eq!(read_u64_at(pb, FILEINFO_OFF_NEXT), fi_a as usize as u64);

            SdbFreeFileInfo(fi_a);
            assert_eq!(read_u64_at(pb, FILEINFO_OFF_NEXT), 0);
            SdbFreeFileInfo(fi_b);
            SdbReleaseDatabase(hsdb);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn help_center_url_standard_sp_custom_and_unaligned_buffers() {
        unsafe {
            let mut win_buf = [0u16; 260];
            let wlen = GetSystemWindowsDirectoryW(win_buf.as_mut_ptr(), 260) as usize;
            let win_dir = String::from_utf16_lossy(&win_buf[..wlen]);
            let lang = GetUserDefaultUILanguage();

            // Custom DB (bit 31 clear): NULL url fails; non-null URL copied verbatim
            let mut cb = 0xDEADu32;
            assert_eq!(
                SdbCreateHelpCenterURL(FALSE, 0, 42, std::ptr::null(), std::ptr::null_mut(), &mut cb),
                FALSE
            );
            assert_eq!(cb, 0xDEADu32);

            let custom_url = "https://example.invalid/custom?a=1&b=2";
            let custom_w = to_wide_z(custom_url);
            let mut size_guard = [0xAAu8; 8];
            let unaligned_cb = size_guard.as_mut_ptr().add(1).cast::<u32>();
            unaligned_cb.write_unaligned(0);
            assert_eq!(
                SdbCreateHelpCenterURL(
                    FALSE,
                    0,
                    42,
                    custom_w.as_ptr(),
                    std::ptr::null_mut(),
                    unaligned_cb,
                ),
                TRUE
            );
            let needed = unaligned_cb.read_unaligned();
            assert_eq!(needed as usize, (custom_url.len() + 1) * 2);

            // Buffer too small returns FALSE and leaves `*pcb_buf` untouched
            let mut out_guard = [0xCCu8; 256];
            let unaligned_out = out_guard.as_mut_ptr().add(1).cast::<u16>();
            unaligned_cb.write_unaligned(needed - 2);
            assert_eq!(
                SdbCreateHelpCenterURL(FALSE, 0, 42, custom_w.as_ptr(), unaligned_out, unaligned_cb),
                FALSE
            );
            assert_eq!(unaligned_cb.read_unaligned(), needed - 2);
            assert_eq!(out_guard[1], 0xCC);

            // Exact-size unaligned buffer succeeds
            unaligned_cb.write_unaligned(needed);
            assert_eq!(
                SdbCreateHelpCenterURL(FALSE, 0, 42, custom_w.as_ptr(), unaligned_out, unaligned_cb),
                TRUE
            );
            assert_eq!(unaligned_cb.read_unaligned(), needed);
            assert_eq!(
                read_wide_slice(&out_guard[1..1 + needed as usize]),
                custom_url
            );

            // Standard DB (bit 31 set), non-SP vs SP
            let mut std_cb = 0u32;
            assert_eq!(
                SdbCreateHelpCenterURL(
                    FALSE,
                    SDB_DATABASE_MAIN_SHIM,
                    1234,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut std_cb,
                ),
                TRUE
            );
            let mut std_buf = vec![0u16; (std_cb as usize) / 2];
            assert_eq!(
                SdbCreateHelpCenterURL(
                    FALSE,
                    SDB_DATABASE_MAIN_SHIM,
                    1234,
                    std::ptr::null(),
                    std_buf.as_mut_ptr(),
                    &mut std_cb,
                ),
                TRUE
            );
            let std_str = String::from_utf16_lossy(&std_buf[..std_buf.len() - 1]);
            assert!(std_str.starts_with(HCP_TOPIC_PREFIX));
            assert!(std_str.contains("apps.chm%3A%3A/idh_w2_1234.htm"));
            assert!(std_str.contains(&win_dir.replace(':', "%3A").replace('\\', "%5C")));

            let mut sp_cb = 0u32;
            assert_eq!(
                SdbCreateHelpCenterURL(
                    TRUE,
                    SDB_DATABASE_MAIN_SHIM,
                    5678,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut sp_cb,
                ),
                TRUE
            );
            let mut sp_buf = vec![0u16; (sp_cb as usize) / 2];
            assert_eq!(
                SdbCreateHelpCenterURL(
                    TRUE,
                    SDB_DATABASE_MAIN_SHIM,
                    5678,
                    std::ptr::null(),
                    sp_buf.as_mut_ptr(),
                    &mut sp_cb,
                ),
                TRUE
            );
            let sp_str = String::from_utf16_lossy(&sp_buf[..sp_buf.len() - 1]);
            let expected_tail = format!("apps_sp.chm%3A%3A/idh_w2_5678_{lang:x}.htm");
            assert!(sp_str.starts_with(HCP_TOPIC_PREFIX));
            assert!(sp_str.ends_with(&expected_tail));
        }
    }

    #[test]
    fn apphelp_information_open_by_guid_and_by_id_all_14_classes() {
        let dir = std::env::temp_dir().join(format!("apphelp_sdb98_info_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\sdb98-info", &dir);

        let apppatch_dir =
            std::env::temp_dir().join(format!("apphelp_sdb98_apppatch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&apppatch_dir);
        std::fs::create_dir_all(&apppatch_dir).unwrap();
        let _mount_ap =
            crate::path::tests::scoped_mount_for_test(r"C:\Windows\AppPatch", &apppatch_dir);

        unsafe {
            let db_guid = guid("98000001-1234-5678-9abc-def012345678");
            let exe_guid = guid("98000002-aaaa-bbbb-cccc-ddddeeeeffff");
            let sdb_bytes = RawSdb::build_indexed(db_guid, exe_guid, 4321, 3, 0x25, true);

            let sdb_host = dir.join("custom98.sdb");
            std::fs::write(&sdb_host, &sdb_bytes).unwrap();
            // Also place an Apphelp.sdb under mounted C:\Windows\AppPatch for standard-DB test
            std::fs::write(apppatch_dir.join("Apphelp.sdb"), &sdb_bytes).unwrap();

            let guest_sdb_w = to_wide_z(r"Q:\sdb98-info\custom98.sdb");
            assert_eq!(SdbRegisterDatabase(guest_sdb_w.as_ptr(), 0), TRUE);

            // Open by (guidDB, guidID) with unaligned GUID buffers
            let mut gbuf = [0u8; 40];
            let g_db_ptr = gbuf.as_mut_ptr().add(1).cast::<Guid>();
            let g_id_ptr = gbuf.as_mut_ptr().add(19).cast::<Guid>();
            g_db_ptr.write_unaligned(db_guid);
            g_id_ptr.write_unaligned(exe_guid);

            let ctx = SdbOpenApphelpInformation(g_db_ptr, g_id_ptr);
            assert!(!ctx.is_null());

            // Class 0: dwApphelpFlags
            let mut dw_guard = [0x55u8; 8];
            let dw_ptr = dw_guard.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SdbQueryApphelpInformation(ctx, 0, dw_ptr.cast(), 4), 4);
            assert_eq!(dw_ptr.read_unaligned(), 0x25);

            // Class 1, 2, 3: ExeName, AppName, Vendor
            for (cls, expect) in [
                (1, "sample98.exe"),
                (2, "Sample App 98"),
                (3, "Contoso Labs"),
            ] {
                let req = SdbQueryApphelpInformation(ctx, cls, std::ptr::null_mut(), 0);
                assert_eq!(req as usize, (expect.len() + 1) * 2);
                // Short buffer returns required size without writing
                let mut short = [0x77u8; 4];
                assert_eq!(
                    SdbQueryApphelpInformation(ctx, cls, short.as_mut_ptr().cast(), 2),
                    req
                );
                assert_eq!(short, [0x77u8; 4]);
                let mut out = vec![0u8; req as usize + 2];
                assert_eq!(
                    SdbQueryApphelpInformation(ctx, cls, out.as_mut_ptr().add(1).cast(), req),
                    req
                );
                assert_eq!(read_wide_slice(&out[1..1 + req as usize]), expect);
            }

            // Class 4 & 5: HTMLHelpID, ProblemSeverity
            assert_eq!(SdbQueryApphelpInformation(ctx, 4, dw_ptr.cast(), 4), 4);
            assert_eq!(dw_ptr.read_unaligned(), 4321);
            assert_eq!(SdbQueryApphelpInformation(ctx, 5, dw_ptr.cast(), 4), 4);
            assert_eq!(dw_ptr.read_unaligned(), 3);

            // A direct URL query must not depend on a previous class 6 query.
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 11, std::ptr::null_mut(), 0),
                ("https://example.invalid/kb/98".len() as u32 + 1) * 2
            );

            // Classes 6..=10: LinkURL, LinkText, AppTitle, AppDetails, AppContact
            for (cls, expect) in [
                (6, "https://example.invalid/kb/98"),
                (7, "More Info 98"),
                (8, "AppHelp Title 98"),
                (9, "AppHelp Details 98"),
                (10, "support@example.invalid"),
            ] {
                let req = SdbQueryApphelpInformation(ctx, cls, std::ptr::null_mut(), 0);
                assert_eq!(req as usize, (expect.len() + 1) * 2);
                let mut out = vec![0u8; req as usize];
                assert_eq!(
                    SdbQueryApphelpInformation(ctx, cls, out.as_mut_ptr().cast(), req),
                    req
                );
                assert_eq!(read_wide_slice(&out), expect);
            }

            // Class 11 AFTER class 6 on custom DB -> returns custom LinkURL verbatim
            let req11 = SdbQueryApphelpInformation(ctx, 11, std::ptr::null_mut(), 0);
            assert_eq!(
                req11 as usize,
                ("https://example.invalid/kb/98".len() + 1) * 2
            );
            let mut out11 = vec![0u8; req11 as usize];
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 11, out11.as_mut_ptr().cast(), req11),
                req11
            );
            assert_eq!(read_wide_slice(&out11), "https://example.invalid/kb/98");

            // Class 12 (tiExe) and Class 13 (guidDB)
            assert_eq!(SdbQueryApphelpInformation(ctx, 12, dw_ptr.cast(), 4), 4);
            assert_ne!(dw_ptr.read_unaligned(), TAGID_NULL);
            let mut out_guid = [0u8; 20];
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 13, out_guid.as_mut_ptr().add(1).cast(), 16),
                16
            );
            assert_eq!(&out_guid[1..17], &guid_to_le_bytes(db_guid));

            // Invalid classes
            assert_eq!(SdbQueryApphelpInformation(ctx, -1, dw_ptr.cast(), 4), 0);
            assert_eq!(SdbQueryApphelpInformation(ctx, 14, dw_ptr.cast(), 4), 0);

            assert_eq!(SdbCloseApphelpInformation(ctx), TRUE);
            assert_eq!(SdbCloseApphelpInformation(ctx), FALSE);
            assert_eq!(SdbCloseApphelpInformation(NULL), TRUE);

            // Open by ID (`SdbOpenApphelpInformationByID`) with standard DB type bit set
            let hsdb = SdbInitDatabaseEx(HID_NO_DATABASE, std::ptr::null(), IMAGE_FILE_MACHINE_I386);
            assert_eq!(SdbOpenLocalDatabase(hsdb, guest_sdb_w.as_ptr()), TRUE);
            let pdb = SdbGetLocalPDB(hsdb);
            let ti_exe = find_exe_by_guid(pdb, exe_guid);
            assert_ne!(ti_exe, TAGID_NULL);
            let mut tr_exe = TAGID_NULL;
            assert_eq!(SdbTagIDToTagRef(hsdb, pdb, ti_exe, &mut tr_exe), TRUE);

            let ctx_id = SdbOpenApphelpInformationByID(hsdb, tr_exe, SDB_DATABASE_MAIN_SHIM);
            assert!(!ctx_id.is_null());
            // Standard DB opens C:\Windows\AppPatch\Apphelp.sdb for details classes 6..=10
            let req_title = SdbQueryApphelpInformation(ctx_id, 8, std::ptr::null_mut(), 0);
            assert_eq!(req_title as usize, ("AppHelp Title 98".len() + 1) * 2);
            let mut out_title = vec![0u8; req_title as usize];
            assert_eq!(
                SdbQueryApphelpInformation(ctx_id, 8, out_title.as_mut_ptr().cast(), req_title),
                req_title
            );
            assert_eq!(read_wide_slice(&out_title), "AppHelp Title 98");

            // Class 11 with standard DB bit + TAG_APPHELP_SP produces SP hcp:// URL
            let req_sp = SdbQueryApphelpInformation(ctx_id, 11, std::ptr::null_mut(), 0);
            assert!(req_sp > 40);
            let mut out_sp = vec![0u8; req_sp as usize];
            assert_eq!(
                SdbQueryApphelpInformation(ctx_id, 11, out_sp.as_mut_ptr().cast(), req_sp),
                req_sp
            );
            let url_sp = read_wide_slice(&out_sp);
            assert!(url_sp.starts_with(HCP_TOPIC_PREFIX));
            assert!(url_sp.contains("apps_sp.chm%3A%3A/idh_w2_4321_"));

            // Closing ByID context must NOT release caller's `hsdb`
            assert_eq!(SdbCloseApphelpInformation(ctx_id), TRUE);
            assert_eq!(SdbGetLocalPDB(hsdb), pdb);

            SdbReleaseDatabase(hsdb);
            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&apppatch_dir);
    }

    #[test]
    fn apphelp_debug_parameters_live_binding_consumers_pinning_overlaps_and_forged_ptrs() {
        use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};

        const MEM_COMMIT_RESERVE: u32 = 0x3000;
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_NOACCESS: u32 = 0x01;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;

        let dir =
            std::env::temp_dir().join(format!("apphelp_sdb98_dbg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\sdb98-dbg", &dir);

        unsafe {
            let db_guid = guid("98000011-1234-5678-9abc-def012345678");
            let exe_guid = guid("98000012-aaaa-bbbb-cccc-ddddeeeeffff");
            let primary_bytes = RawSdb::build_indexed_custom(
                db_guid,
                exe_guid,
                4321,
                3,
                0x25,
                false,
                "https://example.invalid/primary",
                "Primary Link",
                "Primary Title",
                "Primary Details",
                "primary@example.invalid",
            );
            let override_bytes = RawSdb::build_indexed_custom(
                guid("98000013-1234-5678-9abc-def012345678"),
                exe_guid,
                4321,
                3,
                0x25,
                false,
                "https://example.invalid/override",
                "Override Link",
                "Override Title",
                "Override Details",
                "override@example.invalid",
            );

            std::fs::write(dir.join("primary.sdb"), &primary_bytes).unwrap();
            std::fs::write(dir.join("override.sdb"), &override_bytes).unwrap();

            let primary_w = to_wide_z(r"Q:\sdb98-dbg\primary.sdb");
            let override_w = to_wide_z(r"Q:\sdb98-dbg\override.sdb");
            let chm_w = to_wide_z(r"C:\Debug\override98.chm");
            assert_eq!(SdbRegisterDatabase(primary_w.as_ptr(), 0), TRUE);

            let ctx = SdbOpenApphelpInformation(&db_guid, &exe_guid);
            assert!(!ctx.is_null());

            let query_str = |h: HANDLE, cls: i32| -> String {
                let req = SdbQueryApphelpInformation(h, cls, std::ptr::null_mut(), 0);
                assert!(req >= 2, "expected non-empty class {cls}");
                let mut buf = vec![0u8; req as usize];
                assert_eq!(
                    SdbQueryApphelpInformation(h, cls, buf.as_mut_ptr().cast(), req),
                    req
                );
                read_wide_slice(&buf)
            };

            // Baseline: primary DB details and verbatim custom link URL.
            assert_eq!(query_str(ctx, 8), "Primary Title");
            assert_eq!(query_str(ctx, 11), "https://example.invalid/primary");

            // Override details DB + CHM (offline Help Center URL).
            assert_eq!(
                SdbSetApphelpDebugParameters(
                    ctx,
                    override_w.as_ptr(),
                    TRUE,
                    FALSE,
                    chm_w.as_ptr(),
                ),
                TRUE
            );
            assert_eq!(query_str(ctx, 6), "https://example.invalid/override");
            assert_eq!(query_str(ctx, 8), "Override Title");
            assert_eq!(query_str(ctx, 9), "Override Details");
            let offline_url = query_str(ctx, 11);
            assert!(offline_url.starts_with(HCP_TOPIC_PREFIX));
            assert!(offline_url.contains("override98.chm%3A%3A/idh_w2_4321.htm"));

            // HTML Help flag coerces bOfflineContent -> TRUE and produces direct CHM topic URL.
            assert_eq!(
                SdbSetApphelpDebugParameters(
                    ctx,
                    override_w.as_ptr(),
                    FALSE,
                    TRUE,
                    chm_w.as_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                ((ctx as usize + APPHELP_CTX_OFF_OFFLINE_CONTENT) as *const u32).read_unaligned(),
                1
            );
            assert_eq!(query_str(ctx, 11), r"C:\Debug\override98.chm::/idh_w2_4321.htm");

            // Self-aliasing inputs: feeding current UNICODE_STRING.Buffer pointers back in
            // (and swapping them) must snapshot safely before replacing owned buffers.
            let det_us =
                ((ctx as usize + APPHELP_CTX_OFF_DETAILS_DB) as *const UNICODE_STRING)
                    .read_unaligned();
            let chm_us =
                ((ctx as usize + APPHELP_CTX_OFF_CHM_FILE) as *const UNICODE_STRING)
                    .read_unaligned();
            assert!(!det_us.buf.is_null() && !chm_us.buf.is_null());
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, det_us.buf, TRUE, FALSE, chm_us.buf),
                TRUE
            );
            assert_eq!(query_str(ctx, 8), "Override Title");

            // Output overlap rejection: buf overlapping ctx or owned debug/URL buffers fails cleanly.
            let req8 = SdbQueryApphelpInformation(ctx, 8, std::ptr::null_mut(), 0);
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 8, ctx, APPHELP_CTX_SIZE as u32),
                0
            );
            let det_us2 =
                ((ctx as usize + APPHELP_CTX_OFF_DETAILS_DB) as *const UNICODE_STRING)
                    .read_unaligned();
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 8, det_us2.buf.cast(), req8),
                0
            );
            let url_ptr = read_u64_at(ctx.cast::<u8>(), APPHELP_CTX_OFF_CREATED_URL) as usize;
            assert_ne!(url_ptr, 0);
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 11, url_ptr as *mut c_void, 512),
                0
            );

            // Invalid/read-only output pages fail cleanly without faulting.
            let guard_mem = VirtualAlloc(
                std::ptr::null_mut(),
                0x8000,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!guard_mem.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_mem.add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 8, guard_mem.add(0x4000).cast(), 64),
                0
            );
            assert_eq!(
                VirtualProtect(
                    guard_mem.add(0x4000).cast(),
                    0x4000,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(
                SdbQueryApphelpInformation(ctx, 8, guard_mem.add(0x4000).cast(), 64),
                0
            );
            assert_eq!(VirtualFree(guard_mem.cast(), 0, MEM_RELEASE), TRUE);

            // Never trust mutable guest pointers: forging a live HeapAlloc block into
            // +0xA8 / +0xC0 / +0xD0 must not free the forged allocation on reset or close.
            let sentinel = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 48);
            assert!(!sentinel.is_null());
            let forged_us = || UNICODE_STRING {
                len: 8,
                max: 10,
                buf: sentinel.cast::<u16>(),
            };
            std::ptr::write_unaligned(
                ((ctx as usize) + APPHELP_CTX_OFF_CHM_FILE) as *mut UNICODE_STRING,
                forged_us(),
            );
            std::ptr::write_unaligned(
                ((ctx as usize) + APPHELP_CTX_OFF_DETAILS_DB) as *mut UNICODE_STRING,
                forged_us(),
            );
            write_u64_at(ctx.cast::<u8>(), APPHELP_CTX_OFF_CREATED_URL, sentinel as usize as u64);

            // Clearing debug parameters restores primary details & leaves forged sentinel intact.
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, std::ptr::null(), FALSE, FALSE, std::ptr::null()),
                TRUE
            );
            assert_eq!(query_str(ctx, 8), "Primary Title");
            assert_eq!(query_str(ctx, 11), "https://example.invalid/primary");

            // Pinning across concurrent close: hold an explicit Arc pin while closing.
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, override_w.as_ptr(), TRUE, FALSE, chm_w.as_ptr()),
                TRUE
            );
            std::ptr::write_unaligned(
                ((ctx as usize) + APPHELP_CTX_OFF_CHM_FILE) as *mut UNICODE_STRING,
                forged_us(),
            );
            let pin = pin_apphelp_info_ctx(ctx).expect("live ctx must pin");
            assert_eq!(SdbCloseApphelpInformation(ctx), TRUE);
            assert_eq!(SdbCloseApphelpInformation(ctx), FALSE);
            assert_eq!(SdbQueryApphelpInformation(ctx, 8, std::ptr::null_mut(), 0), 0);
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, std::ptr::null(), FALSE, FALSE, std::ptr::null()),
                FALSE
            );
            // Applying debug parameters on a closed pinned context fails cleanly without leaking.
            let late_buf = OwnedWideHeapBuf::from_units(to_wide_z(r"C:\late.chm")[..11].to_vec());
            assert!(!pin.apply_debug_parameters(TRUE, FALSE, late_buf, None));
            drop(pin);

            // Forged sentinel must still be live and freeable by its true owner.
            assert_eq!(HeapFree(GetProcessHeap(), 0, sentinel), TRUE);
            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
