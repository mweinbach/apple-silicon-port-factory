//! Windows `apphelp.dll` MSI package execution, MSI properties, NTVDM
//! compatibility info, AppCompat data creation, and module data query exports
//! replacing Wine 12 `db/wine12_exports.tsv` stub rows:
//! - `ApphelpFixMsiPackageExe`
//! - `ApphelpGetMsiProperties`
//! - `ApphelpGetNTVDMInfo`
//! - `ApphelpCreateAppcompatData`
//! - `ApphelpParseModuleData`
//! - `ApphelpQueryModuleData`
//! - `ApphelpQueryModuleDataEx`
//!
//! # Omitted export
//! - `ApphelpFixMsiPackage` (ord #47, RVA `0x3adc0`): every matched package
//!   custom action unconditionally calls `ApphelpFixExe` (`0x3084c`) ->
//!   `SE_DynamicShim` (`0x23910`), which requires the Shim Engine dynamic IAT
//!   hooker (`g_Engine`). Excluded per zero-SE-hooks / no-fake-success policy.
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` symbol resolution, and `llvm-objdump -d` against retail Windows
//! 11 24H2 x64 `apphelp.dll` `10.0.26100.712` (`Machine 0x8664`,
//! `TimeDateStamp 0x8F2BC02F`, `SizeOfImage 0xA0000`, `ImageBase 0x180000000`,
//! SHA-256 `a322063c041e93490b4a0c37e358866b0b6181e672b47653e65a17e5e09aacf9`)
//! with matching `apphelp.pdb` (GUID `{8F1E9F98-0DAB-4A9E-7C39-1EF6A9F3681C}`,
//! Age `1`, SHA-256
//! `f0a02c73e37a1bc022e79d48c6221356a55e2504a2025238b2b224abca588558`):
//! - `ApphelpCreateAppcompatData` (ord #46, RVA `0x381d0`, flag->exe table
//!   `0x823c0`, `SdbAddExeTagRefToQuery` `0x35858`, `SdbQueryGetExtraFlags`
//!   `0x125f4`, `SdbExeGetExtraFlags` `0x02258`)
//! - `ApphelpFixMsiPackageExe` (ord #48, RVA `0x3b090`, 5-arg Win64 ABI,
//!   `SdbFindMsiPackageByID` `0x4b810`, `SdbFindCustomActionForPackage`
//!   `0x4b6c0`, `SdbBuildCompatEnvVariables` `0x48640`)
//! - `ApphelpGetMsiProperties` (ord #51, RVA `0x3b340`, 56-byte struct,
//!   `GetMsiPropertiesFromPermLayers` `0x3b860`,
//!   `GetMsiPropertiesFromProcessId` `0x3b9dc`,
//!   `GetMsiPropertiesFromQueryResult` `0x3bbe0`, `SdbIsValidQueryResult`
//!   `0x22500`, `SdbParseLayerString` `0x43478`)
//! - `ApphelpGetNTVDMInfo` (ord #52, RVA `0x3b400`, 8-arg Win64 ABI,
//!   `InternalCheckRunApp` `0x539a8`, `GetExeNTVDMData` `0x3b544`,
//!   `ParseSdbQueryResult` `0x3be3c`, `SdbQueryFlagMask` `0x43a00`,
//!   `SdbpGetFlagCmdLine` `0x44218`, `SdbPackCmdLineInfo` `0x4334c`)
//! - `ApphelpParseModuleData` (ord #56, RVA `0x531f0`, 8-arg Win64 ABI)
//! - `ApphelpQueryModuleData` (ord #58, RVA `0x53550`, 5-arg Win64 ABI ->
//!   `ApphelpQueryModuleDataEx`)
//! - `ApphelpQueryModuleDataEx` (ord #59, RVA `0x53590`, 7-arg Win64 ABI,
//!   `AslFileMappingCreate` `0x11428`, `SdbGetMatchingExeEx` `0x11a00`)

use super::*;
use crate::advapi32::{RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::{
    inaccessible, read_terminated_text, GetProcessHeap, HeapAlloc, HeapFree,
};
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::sysinfo::GetSystemWindowsDirectoryW;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const DB_CORRUPT: u32 = 1358;

const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_TYPE_ANY: u16 = 0x7FFF;

const LOCAL_TAGREF_MASK: u32 = 0x1000_0000;
const TAGREF_INDEX_MASK: u32 = 0xF000_0000;
const TAGREF_OFFSET_MASK: u32 = 0x0FFF_FFFF;

const SDBQUERYRESULT_SIZE: usize = 0x1C8; // 456 bytes
const SDB_MAX_EXES: usize = 16;
const SDB_MAX_LAYERS: usize = 8;
const MAX_COMPAT_LAYER_WCHARS: usize = 0x100; // 256 WCHARs (`GetExeNTVDMData` `0x3b5f0`)
const MAX_PATH_WCHARS: usize = 32768;
const MAX_DATA_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_MATCH_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENV_WCHARS: usize = 65536;
const MAX_CUSTOM_SDB_VALUES: u32 = 4096;

const MSI_PROPS_SIZE: usize = 0x38; // 56 bytes (`ApphelpGetMsiProperties` `0x3b360`)
const NTVDM_FLAGS_SIZE: usize = 0x20; // 32 bytes (`ApphelpGetNTVDMInfo` `0x3b446`)
const APPHELP_INFO_SIZE: usize = 0x58; // 88 bytes (`ApphelpGetNTVDMInfo` `0x3b45f`)
const APPHELP_DATA_SIZE: usize = 0x50; // 80 bytes (`SdbReadApphelpData`)

const SHIMDATA_MAGIC: u32 = 0xAC0D_EDAB;
const SHIMDATA_WIN7_SIZE: usize = 1500;
const PEB_SHIMDATA_OFFSET: usize = 0x2D8;

const TAG_MERGE_REMOVE: u16 = 0x1018;
const TAG_FLAG_TAGID: u16 = 0x4020;
const TAG_MSI_CUSTOM_ACTION: u16 = 0x7014;
const TAG_CONTEXT_REF: u16 = 0x7019;
const TAG_QUIRK_REF: u16 = 0x702C;
const TAG_EXE_ALT: u16 = 0x7036;
const TAG_MSI_WILDCARD_PACKAGE: u16 = 0x7061;

const LAYERS_REG_KEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
const CUSTOM_SDB_KEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Custom";

/// Retail `ApphelpCreateAppcompatData` flag-to-entry table (`apphelp.dll` `.data` `0x823c0`).
const CREATE_APPCOMPAT_ENTRIES: [(u32, &str); 4] = [
    (0x1, "InstallerDetectionSetupLayer.exe"),
    (0x2, "DXGUseWarpRenderingEntry.exe"),
    (0x4, "Container32bitCompatModeEntry.exe"),
    (0x8, "msedgewebview2.exe"),
];

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn spans_overlap(a_addr: usize, a_len: usize, b_addr: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let (Some(a_end), Some(b_end)) = (a_addr.checked_add(a_len), b_addr.checked_add(b_len)) else {
        return true;
    };
    a_addr < b_end && b_addr < a_end
}

fn guid_to_le_bytes(g: Guid) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&g.d1.to_le_bytes());
    out[4..6].copy_from_slice(&g.d2.to_le_bytes());
    out[6..8].copy_from_slice(&g.d3.to_le_bytes());
    out[8..16].copy_from_slice(&g.d4);
    out
}

fn guid_from_slice(raw: &[u8]) -> Option<Guid> {
    if raw.len() != 16 {
        return None;
    }
    Some(Guid::new(
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u16::from_le_bytes([raw[4], raw[5]]),
        u16::from_le_bytes([raw[6], raw[7]]),
        [
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ],
    ))
}

fn guid_index_key(g: Guid) -> u64 {
    let raw = guid_to_le_bytes(g);
    let lo = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    let hi = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    lo ^ hi
}

fn string_index_key(text: &str) -> Option<u64> {
    let mut key = [0u8; 8];
    for (slot, unit) in key.iter_mut().zip(text.encode_utf16()) {
        if unit > 0x7F {
            return None;
        }
        *slot = (unit as u8).to_ascii_uppercase();
    }
    Some(u64::from_le_bytes(key))
}

fn find_index_bytes<'a>(db: &'a PdbData, target: u16, key: u16) -> Option<&'a [u8]> {
    let indexes = db.find_child(TAGID_ROOT, TAG_INDEXES)?;
    let mut cur = db.first_child(indexes);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == TAG_INDEX {
            let t = db
                .find_child(cur, TAG_INDEX_TAG)
                .map(|id| db.read_word(id, 0))
                .unwrap_or(0);
            let k = db
                .find_child(cur, TAG_INDEX_KEY)
                .map(|id| db.read_word(id, 0))
                .unwrap_or(0);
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

fn read_guid_tag_in_pdb(db: &PdbData, tagid: u32) -> Option<Guid> {
    if (db.tag_at(tagid) & TAG_TYPE_MASK) != TAG_TYPE_BINARY {
        return None;
    }
    let (off, sz, _) = db.record_bounds(tagid)?;
    if sz != 16 {
        return None;
    }
    guid_from_slice(db.bytes.get(off..off + 16)?)
}

fn strip_nt_dos_prefix(path: &str) -> &str {
    let b = path.as_bytes();
    if b.len() >= 6
        && b[0] == b'\\'
        && b[1] == b'?'
        && b[2] == b'?'
        && b[3] == b'\\'
        && b[4].is_ascii_alphabetic()
        && b[5] == b':'
    {
        &path[4..]
    } else {
        path
    }
}

fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(pos) => &trimmed[pos + 1..],
        None => trimmed,
    }
}

fn path_dirname(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(pos) => &trimmed[..pos],
        None => "",
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let s: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_si = si;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn image_type_to_os_platform_bit(image_type: u16) -> Option<u32> {
    match image_type {
        IMAGE_FILE_MACHINE_I386 => Some(0x1),
        IMAGE_FILE_MACHINE_AMD64 => Some(0x4),
        0x0200 => Some(0x2),
        0x01C4 | 0xAA64 => Some(0x8),
        _ => None,
    }
}

unsafe fn guest_apppatch_dir() -> String {
    let mut buf = [0u16; 260];
    let n = GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
    let win_dir = if n > 0 && n < buf.len() {
        String::from_utf16_lossy(&buf[..n])
            .trim_end_matches('\\')
            .to_string()
    } else {
        String::from(r"C:\Windows")
    };
    format!(r"{win_dir}\AppPatch")
}

/// Opens an `HSDB` backed by the matching guest AppPatch `.sdb` file when present
/// (`sysmain.sdb`, `AppPatch64\sysmain.sdb`, `msimain.sdb`, or `drvmain.sdb`),
/// falling back to an empty main `PdbData` when no platform SDB is installed.
unsafe fn open_main_hsdb(flags: u32, image_type: u16) -> HANDLE {
    let apppatch = guest_apppatch_dir();
    let db_kind = flags & 0xF00F_0000;
    let candidates: Vec<String> = match db_kind {
        SDB_DATABASE_MAIN_MSI => vec![format!(r"{apppatch}\msimain.sdb")],
        SDB_DATABASE_MAIN_DRIVERS => vec![format!(r"{apppatch}\drvmain.sdb")],
        _ if image_type == IMAGE_FILE_MACHINE_AMD64 => vec![
            format!(r"{apppatch}\AppPatch64\sysmain.sdb"),
            format!(r"{apppatch}\sysmain.sdb"),
        ],
        _ => vec![
            format!(r"{apppatch}\sysmain.sdb"),
            format!(r"{apppatch}\AppPatch64\sysmain.sdb"),
        ],
    };

    let mut loaded = None;
    for cand in &candidates {
        if let Ok(db) = read_sdb(cand, 0) {
            loaded = Some(db);
            break;
        }
    }
    let pdb = loaded.unwrap_or_else(PdbData::empty);
    let pdb_handle = alloc_handle();
    let hsdb = alloc_handle();
    let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    app.pdbs.insert(pdb_handle, pdb);
    app.hsdbs.insert(
        hsdb,
        HsdbContext {
            main_pdb: pdb_handle,
            image_type,
            ..Default::default()
        },
    );
    hsdb as HANDLE
}

unsafe fn query_reg_sz(root: HANDLE, subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = NULL;
    if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let val_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        std::ptr::null_mut(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || cb < 2 || cb > 65536 {
        RegCloseKey(hkey);
        return None;
    }
    let mut bytes = vec![0u8; cb as usize];
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut cb,
    );
    RegCloseKey(hkey);
    if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let len = (cb as usize).min(bytes.len()) & !1;
    let mut units = Vec::with_capacity(len / 2);
    for chunk in bytes[..len].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn lookup_perm_layers(path: &str) -> Option<String> {
    let path_w = to_wide_z(path);
    let mut buf = [0u16; 512];
    let mut cb = (buf.len() * 2) as u32;
    if SdbGetPermLayerKeys(path_w.as_ptr(), buf.as_mut_ptr(), &mut cb, 3) != FALSE {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        if !s.is_empty() {
            return Some(s);
        }
    }
    if let Some(s) = query_reg_sz(HKEY_CURRENT_USER, LAYERS_REG_KEY, path) {
        if !s.is_empty() {
            return Some(s);
        }
    }
    if let Some(s) = query_reg_sz(HKEY_LOCAL_MACHINE, LAYERS_REG_KEY, path) {
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

unsafe fn enum_custom_sdb_guids(exe_basename: &str) -> Vec<Guid> {
    let subkey = format!(r"{CUSTOM_SDB_KEY}\{exe_basename}");
    let sub_w = to_wide_z(&subkey);
    let mut hkey: HANDLE = NULL;
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        sub_w.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    ) != ERROR_SUCCESS
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for idx in 0..MAX_CUSTOM_SDB_VALUES {
        let mut name_buf = [0u16; 260];
        let mut name_cch = name_buf.len() as u32;
        let rc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_cch,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if rc != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name_buf[..name_cch as usize]);
        let trimmed = name
            .strip_suffix(".sdb")
            .or_else(|| name.strip_suffix(".SDB"))
            .unwrap_or(&name);
        let guid_w = to_wide_z(trimmed);
        let mut g = Guid::ZERO;
        if SdbGUIDFromString(guid_w.as_ptr(), &mut g) != FALSE && g != Guid::ZERO {
            out.push(g);
        }
    }
    RegCloseKey(hkey);
    out
}

/// Reads `TAG_DATA` children from a `TAG_EXE`, `TAG_LAYER`, or `TAG_MSI_CUSTOM_ACTION`
/// record in `db`, supporting single or backslash-separated multi-name lookups
/// (matches retail `SdbQueryDataEx` `0x4f810`).
fn read_data_from_pdb(db: &PdbData, node: u32, names: Option<&str>) -> Result<(u32, Vec<u8>), u32> {
    let tag = db.tag_at(node);
    if (tag != TAG_EXE && tag != TAG_LAYER && tag != TAG_MSI_CUSTOM_ACTION)
        || !db.contains_record(node)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut all_tags = Vec::new();
    let mut lookup: HashMap<String, u32> = HashMap::new();
    let mut item = db.first_child(node);
    while item != TAGID_NULL {
        if db.tag_at(item) == TAG_DATA {
            let name = db
                .find_child(item, TAG_NAME)
                .and_then(|id| db.read_string(id))
                .ok_or(DB_CORRUPT)?;
            all_tags.push(item);
            lookup.entry(name.to_lowercase()).or_insert(item);
        }
        item = db.next_child(node, item);
    }
    if all_tags.is_empty() {
        return Err(ERROR_NOT_FOUND);
    }

    let selected: Vec<u32> = if let Some(spec) = names {
        let mut sel = Vec::new();
        for part in spec.split('\\') {
            if part.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let tid = *lookup.get(&part.to_lowercase()).ok_or(ERROR_NOT_FOUND)?;
            sel.push(tid);
        }
        sel
    } else {
        all_tags
    };

    let read_one = |data_tag: u32| -> Result<(u32, &[u8]), u32> {
        let ty_tag = db.find_child(data_tag, TAG_VALUETYPE).ok_or(DB_CORRUPT)?;
        let kind = db.read_dword(ty_tag, u32::MAX);
        let bytes = match kind {
            0 | 3 | 4 | 7 | 11 => {
                let key = match kind {
                    4 => TAG_DATA_DWORD,
                    11 => TAG_DATA_QWORD,
                    _ => TAG_DATA_BITS,
                };
                let field = db.find_child(data_tag, key).ok_or(DB_CORRUPT)?;
                let (off, sz, _) = db.record_bounds(field).ok_or(DB_CORRUPT)?;
                let slice = db.bytes.get(off..off + sz).ok_or(DB_CORRUPT)?;
                if kind == 7 && (sz % 2 != 0 || !slice.ends_with(&[0; 4])) {
                    return Err(DB_CORRUPT);
                }
                slice
            }
            1 => {
                let field = db.find_child(data_tag, TAG_DATA_STRING).ok_or(DB_CORRUPT)?;
                db.string_bytes(field).ok_or(DB_CORRUPT)?
            }
            _ => return Err(DB_CORRUPT),
        };
        Ok((kind, bytes))
    };

    let (first_kind, first_bytes) = read_one(selected[0])?;
    if selected.len() == 1 {
        if first_bytes.len() > MAX_DATA_BYTES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        return Ok((first_kind, first_bytes.to_vec()));
    }

    let mut out = Vec::new();
    for tid in selected {
        let (kind, bytes) = read_one(tid)?;
        let src = match kind {
            1 => bytes,
            7 => &bytes[..bytes.len() - 2],
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        if out.len() + src.len() + 2 > MAX_DATA_BYTES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        out.extend_from_slice(src);
    }
    out.extend_from_slice(&[0, 0]);
    Ok((7, out))
}

unsafe fn query_tagref_data(
    hsdb: HANDLE,
    tagref: u32,
    data_name: LPCWSTR,
    data_type_out: *mut u32,
    buffer_out: *mut u8,
    buffer_size_inout: *mut u32,
) -> u32 {
    if buffer_size_inout.is_null()
        || inaccessible(buffer_size_inout as usize, 4, true).is_some()
        || (!data_type_out.is_null() && inaccessible(data_type_out as usize, 4, true).is_some())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let name_opt = if data_name.is_null() {
        None
    } else {
        match read_terminated_text(data_name as usize, true, MAX_PATH_WCHARS) {
            Ok(s) => Some(s),
            Err(_) => return ERROR_INVALID_PARAMETER,
        }
    };

    let (ty, bytes) = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some((pdb_key, tagid, _)) = sdb52::resolve_tagref_any(&app, hsdb, tagref) else {
            return ERROR_NOT_FOUND;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return ERROR_NOT_FOUND;
        };
        match read_data_from_pdb(db, tagid, name_opt.as_deref()) {
            Ok(v) => v,
            Err(e) => return e,
        }
    };

    let needed = bytes.len();
    let avail = buffer_size_inout.read_unaligned() as usize;
    if buffer_out.is_null() || avail < needed {
        buffer_size_inout.write_unaligned(needed as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if needed > 0 && inaccessible(buffer_out as usize, needed, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    if needed > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer_out, needed);
    }
    buffer_size_inout.write_unaligned(needed as u32);
    if !data_type_out.is_null() {
        data_type_out.write_unaligned(ty);
    }
    ERROR_SUCCESS
}

unsafe fn query_tagref_dword_data(hsdb: HANDLE, tagref: u32, name: &str) -> Option<u32> {
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let (pdb_key, tagid, _) = sdb52::resolve_tagref_any(&app, hsdb, tagref)?;
    let db = app.pdbs.get(&pdb_key)?;
    let (ty, bytes) = read_data_from_pdb(db, tagid, Some(name)).ok()?;
    if ty == REG_DWORD && bytes.len() == 4 {
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    } else {
        None
    }
}

/// Retail `SdbFindMsiPackageByID` (`0x4b810`): searches the local database's
/// `(TAG_MSI_PACKAGE, TAG_EXE_ID)` GUID index first, then scans
/// `TAG_MSI_WILDCARD_PACKAGE` (`0x7061`) children of `TAG_DATABASE` by `TAG_EXE_ID`
/// (`0x9004`). Returns `LOCAL_TAGREF_MASK | ti_pkg`, or `0`.
unsafe fn find_msi_package_by_id(hsdb: HANDLE, wanted: Guid) -> u32 {
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
        return TAGID_NULL;
    };
    if ctx.local_pdb == 0 {
        return TAGID_NULL;
    }
    let Some(db) = app.pdbs.get(&ctx.local_pdb) else {
        return TAGID_NULL;
    };

    // 1. Indexed lookup: (TAG_MSI_PACKAGE 0x7012, TAG_EXE_ID 0x9004).
    if let Some(idx_bytes) = find_index_bytes(db, TAG_MSI_PACKAGE, TAG_EXE_ID) {
        let key = guid_index_key(wanted);
        for chunk in idx_bytes.chunks_exact(12) {
            if le_u64(chunk, 0) != Some(key) {
                continue;
            }
            let tid = le_u32(chunk, 8).unwrap_or(TAGID_NULL);
            if tid == TAGID_NULL
                || (tid & TAGREF_INDEX_MASK) != 0
                || db.tag_at(tid) != TAG_MSI_PACKAGE
                || !db.contains_record(tid)
            {
                continue;
            }
            if db
                .find_child(tid, TAG_EXE_ID)
                .and_then(|g| read_guid_tag_in_pdb(db, g))
                == Some(wanted)
            {
                return LOCAL_TAGREF_MASK | tid;
            }
        }
    }

    // 2. Fallback scan: TAG_MSI_WILDCARD_PACKAGE (0x7061) children under TAG_DATABASE.
    let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
        return TAGID_NULL;
    };
    let mut cur = db.first_child(root);
    while cur != TAGID_NULL {
        if db.tag_at(cur) == TAG_MSI_WILDCARD_PACKAGE
            && (cur & TAGREF_INDEX_MASK) == 0
            && db
                .find_child(cur, TAG_EXE_ID)
                .and_then(|g| read_guid_tag_in_pdb(db, g))
                == Some(wanted)
        {
            return LOCAL_TAGREF_MASK | cur;
        }
        cur = db.next_child(root, cur);
    }
    TAGID_NULL
}

/// Retail `SdbFindCustomActionForPackage` (`0x4b6c0`): finds a child
/// `TAG_MSI_CUSTOM_ACTION` (`0x7014`) under `tr_pkg` whose `TAG_NAME` (`0x6001`)
/// matches `ca_name` case-insensitively.
unsafe fn find_custom_action_for_package(hsdb: HANDLE, tr_pkg: u32, ca_name: &str) -> u32 {
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((pdb_key, ti_pkg, prefix)) = sdb52::resolve_tagref_any(&app, hsdb, tr_pkg) else {
        return TAGID_NULL;
    };
    let Some(db) = app.pdbs.get(&pdb_key) else {
        return TAGID_NULL;
    };
    let ti_ca = db.named_tag(ti_pkg, TAG_MSI_CUSTOM_ACTION, TAG_NAME, ca_name);
    if ti_ca == TAGID_NULL || (ti_ca & TAGREF_INDEX_MASK) != 0 || !db.contains_record(ti_ca) {
        return TAGID_NULL;
    }
    prefix | ti_ca
}

/// Retail `SdbIsValidQueryResult` (`0x22500`): validates `atrLayers`, `atrExes`,
/// `trApphelp`, `dwLayerCount`, and `dwExeCount`.
unsafe fn is_valid_query_result(hsdb: HANDLE, qr: &[u8; SDBQUERYRESULT_SIZE]) -> bool {
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut layer_count = 0u32;
    for i in 0..SDB_MAX_LAYERS {
        let tr = le_u32(qr, 0x80 + i * 4).unwrap_or(0);
        if tr == 0 {
            continue;
        }
        let Some((pdb_key, tid, _)) = sdb52::resolve_tagref_any(&app, hsdb, tr) else {
            return false;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return false;
        };
        if db.tag_at(tid) != TAG_LAYER {
            return false;
        }
        layer_count += 1;
    }

    let mut exe_count = 0u32;
    for i in 0..SDB_MAX_EXES {
        let tr = le_u32(qr, i * 4).unwrap_or(0);
        if tr == 0 {
            continue;
        }
        let Some((pdb_key, tid, _)) = sdb52::resolve_tagref_any(&app, hsdb, tr) else {
            return false;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return false;
        };
        let t = db.tag_at(tid);
        if t != TAG_EXE && t != TAG_MSI_CUSTOM_ACTION && t != TAG_EXE_ALT {
            return false;
        }
        exe_count += 1;
    }

    let tr_ah = le_u32(qr, 0xA4).unwrap_or(0);
    if tr_ah != 0 {
        let Some((pdb_key, tid, _)) = sdb52::resolve_tagref_any(&app, hsdb, tr_ah) else {
            return false;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return false;
        };
        let t = db.tag_at(tid);
        if t != TAG_EXE && t != TAG_EXE_ALT {
            return false;
        }
    }

    layer_count == le_u32(qr, 0xAC).unwrap_or(0) && exe_count == le_u32(qr, 0xA8).unwrap_or(0)
}

/// Retail `SdbParseLayerString` (`0x43478`): parses space-separated layer tokens
/// (stripping leading `!#$~^@` prefixes), resolves each `TAG_LAYER` in `hsdb`,
/// and adds unique `TAGREF`s into `qr.atrLayers` (up to `SDB_MAX_LAYERS`).
unsafe fn parse_layer_string_into_qr(
    hsdb: HANDLE,
    layer_str: &str,
    qr: &mut [u8; SDBQUERYRESULT_SIZE],
) -> u32 {
    let mut added = 0u32;
    for raw_tok in layer_str.split_whitespace() {
        let has_modifier = raw_tok.starts_with(['!', '#', '$', '~', '^', '@']);
        if has_modifier {
            let cur_flags = le_u32(qr, 0xC0).unwrap_or(0) | (1 << 9);
            qr[0xC0..0xC4].copy_from_slice(&cur_flags.to_le_bytes());
        }
        let clean = raw_tok.trim_start_matches(['!', '#', '$', '~', '^', '@']);
        if clean.is_empty() {
            continue;
        }
        let tr = {
            let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
                break;
            };
            let mut found = TAGID_NULL;
            if let Some(db) = app.pdbs.get(&ctx.main_pdb) {
                if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
                    let tid = db.named_tag(root, TAG_LAYER, TAG_NAME, clean);
                    if tid != TAGID_NULL
                        && (tid & TAGREF_INDEX_MASK) == 0
                        && db.contains_record(tid)
                        && db.find_child(tid, TAG_MERGE_REMOVE).is_none()
                    {
                        found = tid;
                    }
                }
            }
            if found == TAGID_NULL && ctx.local_pdb != 0 {
                if let Some(db) = app.pdbs.get(&ctx.local_pdb) {
                    if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
                        let tid = db.named_tag(root, TAG_LAYER, TAG_NAME, clean);
                        if tid != TAGID_NULL
                            && (tid & TAGREF_INDEX_MASK) == 0
                            && db.contains_record(tid)
                            && db.find_child(tid, TAG_MERGE_REMOVE).is_none()
                        {
                            found = LOCAL_TAGREF_MASK | tid;
                        }
                    }
                }
            }
            found
        };
        if tr == TAGID_NULL {
            continue;
        }
        if add_layer_to_qr(qr, tr) {
            added += 1;
        }
    }
    added
}

fn add_layer_to_qr(qr: &mut [u8; SDBQUERYRESULT_SIZE], tr_layer: u32) -> bool {
    if tr_layer == TAGID_NULL {
        return false;
    }
    let count = (le_u32(qr, 0xAC).unwrap_or(0) as usize).min(SDB_MAX_LAYERS);
    for i in 0..count {
        if le_u32(qr, 0x80 + i * 4).unwrap_or(0) == tr_layer {
            return false;
        }
    }
    if count >= SDB_MAX_LAYERS {
        return false;
    }
    qr[0x80 + count * 4..0x80 + count * 4 + 4].copy_from_slice(&tr_layer.to_le_bytes());
    qr[0xAC..0xB0].copy_from_slice(&((count + 1) as u32).to_le_bytes());
    true
}

fn add_exe_to_qr(qr: &mut [u8; SDBQUERYRESULT_SIZE], tr_exe: u32, exe_flags: u32) -> bool {
    if tr_exe == TAGID_NULL {
        return false;
    }
    let count = (le_u32(qr, 0xA8).unwrap_or(0) as usize).min(SDB_MAX_EXES);
    for i in 0..count {
        if le_u32(qr, i * 4).unwrap_or(0) == tr_exe {
            return false;
        }
    }
    if count >= SDB_MAX_EXES {
        return false;
    }
    qr[count * 4..count * 4 + 4].copy_from_slice(&tr_exe.to_le_bytes());
    qr[0x40 + count * 4..0x40 + count * 4 + 4].copy_from_slice(&exe_flags.to_le_bytes());
    qr[0xA8..0xAC].copy_from_slice(&((count + 1) as u32).to_le_bytes());
    true
}

/// Retail `GetMsiPropertiesFromQueryResult` (`0x3bbe0`): iterates layers in `qr`,
/// resolves each via `SdbGetNamedLayer`, and applies `SHIMFLAGS`, `SHIMVERSIONNT`,
/// and `SHIMSERVICEPACKLEVEL` DWORD `TAG_DATA` children into `props`.
unsafe fn apply_msi_properties_from_qr(
    hsdb: HANDLE,
    qr: &[u8; SDBQUERYRESULT_SIZE],
    props: &mut [u8; MSI_PROPS_SIZE],
) -> bool {
    if !is_valid_query_result(hsdb, qr) {
        return false;
    }
    for slot in 0..SDB_MAX_LAYERS {
        let tr = le_u32(qr, 0x80 + slot * 4).unwrap_or(0);
        if tr == 0 {
            break;
        }
        let resolved = SdbGetNamedLayer(hsdb, tr);
        if resolved == TAGID_NULL {
            continue;
        }
        if let Some(flags_val) = query_tagref_dword_data(hsdb, resolved, "SHIMFLAGS") {
            let cur = le_u32(props, 0x24).unwrap_or(0) | flags_val;
            props[0x24..0x28].copy_from_slice(&cur.to_le_bytes());
        }
        if let Some(ver_val) = query_tagref_dword_data(hsdb, resolved, "SHIMVERSIONNT") {
            props[0x28..0x2C].copy_from_slice(&ver_val.to_le_bytes());
            props[0x2C..0x30].copy_from_slice(&ver_val.to_le_bytes());
        }
        if let Some(sp_val) = query_tagref_dword_data(hsdb, resolved, "SHIMSERVICEPACKLEVEL") {
            props[0x30..0x34].copy_from_slice(&sp_val.to_le_bytes());
        }
    }
    true
}

/// Lightweight file/PE attribute snapshot for matching `TAG_EXE` / `TAG_MATCHING_FILE`.
#[derive(Default)]
struct PeMatchAttrs {
    size: Option<u32>,
    checksum: Option<u32>,
    module_type: Option<u32>,
    pe_checksum: Option<u32>,
    linker_version: Option<u32>,
    link_date: Option<u32>,
    bin_file_version: Option<u64>,
    bin_product_version: Option<u64>,
}

impl PeMatchAttrs {
    fn from_bytes(bytes: &[u8], full_size: u64) -> Self {
        let mut out = Self {
            size: Some(full_size.min(u32::MAX as u64) as u32),
            ..Default::default()
        };
        if bytes.len() >= 4096 {
            let mut sum = 0u32;
            for chunk in bytes[..4096].chunks_exact(4) {
                let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                sum = sum.rotate_right(1) ^ word;
            }
            out.checksum = Some(sum);
        }
        if bytes.len() >= 64 && &bytes[0..2] == b"MZ" {
            let pe = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
            let mut is_pe = false;
            if pe + 24 <= bytes.len() {
                if &bytes[pe..pe + 4] == b"PE\0\0" {
                    is_pe = true;
                    out.module_type = Some(3);
                    out.link_date = le_u32(bytes, pe + 8);
                    let opt = pe + 24;
                    if opt + 68 <= bytes.len() {
                        let magic = le_u16(bytes, opt).unwrap_or(0);
                        if magic == 0x10B || magic == 0x20B {
                            let maj = bytes[opt + 2] as u32;
                            let min = bytes[opt + 3] as u32;
                            out.linker_version = Some((maj << 8) | min);
                            out.pe_checksum = le_u32(bytes, opt + 64);
                        }
                    }
                } else if bytes.get(pe..pe + 2) == Some(b"NE")
                    || bytes.get(pe..pe + 2) == Some(b"LE")
                {
                    out.module_type = Some(2);
                    is_pe = true;
                }
            }
            if !is_pe {
                out.module_type = Some(1);
            }
        }
        out
    }

    fn from_file_attributes(fa: &super::file::FileAttributes) -> Self {
        let mut out = Self::default();
        for attr in &fa.items {
            if attr.flags != 1 {
                continue;
            }
            match attr.id {
                TAG_SIZE => out.size = Some(attr.value as u32),
                TAG_CHECKSUM => out.checksum = Some(attr.value as u32),
                TAG_MODULE_TYPE => out.module_type = Some(attr.value as u32),
                TAG_PE_CHECKSUM => out.pe_checksum = Some(attr.value as u32),
                TAG_LINKER_VERSION => out.linker_version = Some(attr.value as u32),
                TAG_LINK_DATE => out.link_date = Some(attr.value as u32),
                TAG_BIN_FILE_VERSION => out.bin_file_version = Some(attr.value),
                TAG_BIN_PRODUCT_VERSION => out.bin_product_version = Some(attr.value),
                _ => {}
            }
        }
        out
    }

    fn satisfies_node(&self, db: &PdbData, node: u32, os_platform_bit: Option<u32>) -> bool {
        let mut cur = db.first_child(node);
        while cur != TAGID_NULL {
            match db.tag_at(cur) {
                TAG_SIZE => {
                    if self.size != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_CHECKSUM => {
                    if self.checksum != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_MODULE_TYPE => {
                    if self.module_type != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_PE_CHECKSUM => {
                    if self.pe_checksum != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_LINKER_VERSION => {
                    if self.linker_version != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_LINK_DATE => {
                    if self.link_date != Some(db.read_dword(cur, u32::MAX)) {
                        return false;
                    }
                }
                TAG_UPTO_LINK_DATE => {
                    let max_date = db.read_dword(cur, 0);
                    if !self.link_date.is_some_and(|d| d <= max_date) {
                        return false;
                    }
                }
                TAG_BIN_FILE_VERSION => {
                    if self.bin_file_version != Some(db.read_qword(cur, u64::MAX)) {
                        return false;
                    }
                }
                TAG_UPTO_BIN_FILE_VERSION => {
                    let max_ver = db.read_qword(cur, 0);
                    if !self.bin_file_version.is_some_and(|v| v <= max_ver) {
                        return false;
                    }
                }
                TAG_BIN_PRODUCT_VERSION => {
                    if self.bin_product_version != Some(db.read_qword(cur, u64::MAX)) {
                        return false;
                    }
                }
                TAG_UPTO_BIN_PRODUCT_VERSION => {
                    let max_ver = db.read_qword(cur, 0);
                    if !self.bin_product_version.is_some_and(|v| v <= max_ver) {
                        return false;
                    }
                }
                TAG_OS_PLATFORM => {
                    if let Some(bit) = os_platform_bit {
                        let mask = db.read_dword(cur, 0);
                        if (mask & bit) == 0 {
                            return false;
                        }
                    }
                }
                _ => {}
            }
            cur = db.next_child(node, cur);
        }
        true
    }
}

/// Retail `SdbExeGetExtraFlags` (`0x02258`) + `SdbQueryGetExtraFlags` (`0x125f4`).
unsafe fn compute_query_extra_flags(hsdb: HANDLE, qr: &[u8; SDBQUERYRESULT_SIZE]) -> u32 {
    let mut flags = 0u32;
    let exe_count = (le_u32(qr, 0xA8).unwrap_or(0) as usize).min(SDB_MAX_EXES);
    for i in 0..exe_count {
        let tr = le_u32(qr, i * 4).unwrap_or(0);
        if tr == 0 {
            continue;
        }
        let eflags = le_u32(qr, 0x40 + i * 4).unwrap_or(0);
        if (eflags & 1) != 0 {
            continue;
        }
        if (eflags & (1 << 9)) != 0 {
            flags |= 1 << 11;
        }
        if (eflags & 0x80) != 0 {
            flags |= 1 << 12;
        }
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((pdb_key, tid, _)) = sdb52::resolve_tagref_any(&app, hsdb, tr) {
            if let Some(db) = app.pdbs.get(&pdb_key) {
                let mut cur = db.first_child(tid);
                let mut has_fix = false;
                while cur != TAGID_NULL {
                    match db.tag_at(cur) {
                        TAG_SHIM_REF | TAG_PATCH_REF | TAG_LAYER | TAG_APPHELP | TAG_FLAG_REF => {
                            has_fix = true;
                        }
                        TAG_CONTEXT_REF => flags |= 0x80,
                        TAG_QUIRK_REF => {
                            flags |= 0x400;
                            has_fix = true;
                        }
                        _ => {}
                    }
                    cur = db.next_child(tid, cur);
                }
                if has_fix {
                    flags |= 0x1;
                }
            }
        }
    }

    let layer_count = (le_u32(qr, 0xAC).unwrap_or(0) as usize).min(SDB_MAX_LAYERS);
    for i in 0..layer_count {
        let tr = le_u32(qr, 0x80 + i * 4).unwrap_or(0);
        if tr == 0 {
            continue;
        }
        let mut lf = 0x1u32;
        if SdbFindFirstTagRef(hsdb, tr, TAG_CONTEXT_REF) != TAGID_NULL {
            lf |= 0x80;
        }
        if SdbFindFirstTagRef(hsdb, tr, TAG_QUIRK_REF) != TAGID_NULL {
            lf |= 0x400;
        }
        if (tr & 0xD000_0000) != 0 {
            lf |= 0x20;
        }
        flags |= lf;
    }

    if le_u32(qr, 0xA4).unwrap_or(0) != 0 {
        flags |= 0x20;
    }
    flags
}

/// Retail `SdbAddExeTagRefToQuery` (`0x35858`): looks up a named `TAG_EXE` in
/// `hsdb`'s main database (via `(TAG_EXE, TAG_NAME)` index or linear scan), adds
/// it and its child `TAG_LAYER` refs to `qr`, and ORs extra flags into `qr.dwFlags`.
unsafe fn add_exe_tagref_to_query(
    hsdb: HANDLE,
    qr: &mut [u8; SDBQUERYRESULT_SIZE],
    exe_name: &str,
) -> bool {
    let found: Option<(u32, Option<Guid>, Option<Guid>)> = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            return false;
        };
        let Some(db) = app.pdbs.get(&ctx.main_pdb) else {
            return false;
        };
        let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
            return false;
        };
        let db_guid = db
            .find_child(root, TAG_DATABASE_ID)
            .and_then(|t| read_guid_tag_in_pdb(db, t));
        let lower = exe_name.to_lowercase();
        let mut ti = TAGID_NULL;

        if let Some(idx_bytes) = find_index_bytes(db, TAG_EXE, TAG_NAME) {
            if let Some(khash) = string_index_key(exe_name) {
                for chunk in idx_bytes.chunks_exact(12) {
                    if le_u64(chunk, 0) != Some(khash) {
                        continue;
                    }
                    let id = le_u32(chunk, 8).unwrap_or(TAGID_NULL);
                    if id != TAGID_NULL
                        && (id & TAGREF_INDEX_MASK) == 0
                        && db.tag_at(id) == TAG_EXE
                        && db.contains_record(id)
                        && db
                            .find_child(id, TAG_NAME)
                            .and_then(|t| db.read_string(t))
                            .is_some_and(|s| s.to_lowercase() == lower)
                    {
                        ti = id;
                        break;
                    }
                }
            }
        }
        if ti == TAGID_NULL {
            ti = db.named_tag(root, TAG_EXE, TAG_NAME, exe_name);
        }
        if ti == TAGID_NULL || (ti & TAGREF_INDEX_MASK) != 0 || !db.contains_record(ti) {
            None
        } else {
            let exe_guid = db
                .find_child(ti, TAG_EXE_ID)
                .and_then(|t| read_guid_tag_in_pdb(db, t));
            Some((ti, exe_guid, db_guid))
        }
    };

    let Some((tr_exe, exe_guid, db_guid)) = found else {
        return false;
    };

    let mut entry_flags = 0u32;
    if let Some(g) = exe_guid {
        let _ = SdbGetEntryFlags(&g, &mut entry_flags);
        qr[0xB0..0xC0].copy_from_slice(&guid_to_le_bytes(g));
    }
    if let Some(dg) = db_guid {
        if qr[0xC8..0xD8].iter().all(|&b| b == 0) {
            qr[0xC8..0xD8].copy_from_slice(&guid_to_le_bytes(dg));
        }
    }

    add_exe_to_qr(qr, tr_exe, entry_flags);

    // Collect TAG_LAYER children of the matched EXE and resolve via SdbGetNamedLayer.
    if (entry_flags & 0x20) == 0 {
        let mut tr_lref = SdbFindFirstTagRef(hsdb, tr_exe, TAG_LAYER);
        while tr_lref != TAGID_NULL {
            let resolved = SdbGetNamedLayer(hsdb, tr_lref);
            if resolved != TAGID_NULL {
                let _ = add_layer_to_qr(qr, resolved);
            }
            tr_lref = SdbFindNextTagRef(hsdb, tr_exe, tr_lref);
        }
    }

    let extra = compute_query_extra_flags(hsdb, qr);
    let cur_flags = le_u32(qr, 0xC0).unwrap_or(0) | extra;
    qr[0xC0..0xC4].copy_from_slice(&cur_flags.to_le_bytes());
    true
}

/// Safely scans a double-NUL-terminated UTF-16LE environment block for
/// `__COMPAT_LAYER=<value>`. Returns `Err(())` if an inaccessible/guard page is hit.
unsafe fn extract_compat_layer_from_env(env: LPCWSTR) -> Result<Option<String>, ()> {
    if env.is_null() {
        return Ok(None);
    }
    let mut cur = env as usize;
    let mut remaining = MAX_ENV_WCHARS;
    while remaining > 0 {
        let entry = read_terminated_text(cur, true, remaining).map_err(|_| ())?;
        if entry.is_empty() {
            return Ok(None);
        }
        let step_wchars = entry.encode_utf16().count() + 1;
        remaining = remaining.saturating_sub(step_wchars);
        cur = cur.checked_add(step_wchars * 2).ok_or(())?;
        if let Some((k, v)) = entry.split_once('=') {
            if k.eq_ignore_ascii_case("__COMPAT_LAYER") {
                return Ok(Some(v.to_string()));
            }
        }
    }
    Ok(None)
}

/// Matches `win_path` (with optional 16-bit `module_name`, optional `env_layers`,
/// optional mapped guest image view) against `hsdb`'s main DB and any registered
/// `Custom\<basename>` SDB, populating `qr` (`SDBQUERYRESULT`).
unsafe fn match_exe_to_query(
    hsdb: HANDLE,
    win_path: &str,
    module_name_16: Option<&str>,
    env_layers: Option<&str>,
    image_buf: *const u8,
    image_size: usize,
    qr: &mut [u8; SDBQUERYRESULT_SIZE],
) {
    let base_name = path_basename(win_path);
    if base_name.is_empty() {
        return;
    }

    let file_attrs = if !image_buf.is_null() && image_size > 0 {
        let sample_len = image_size.min(65536);
        if image_size <= MAX_IMAGE_MATCH_BYTES
            && inaccessible(image_buf as usize, sample_len, false).is_none()
        {
            let mut buf = vec![0u8; sample_len];
            std::ptr::copy_nonoverlapping(image_buf, buf.as_mut_ptr(), sample_len);
            Some(PeMatchAttrs::from_bytes(&buf, image_size as u64))
        } else {
            None
        }
    } else {
        super::file::collect_file_attributes(win_path)
            .ok()
            .map(|fa| PeMatchAttrs::from_file_attributes(&fa))
    };

    let os_platform_bit = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        app.hsdbs
            .get(&(hsdb as usize))
            .and_then(|c| image_type_to_os_platform_bit(c.image_type))
    };

    let parent_dir = path_dirname(win_path);
    match_in_pdb_slot(
        hsdb,
        0,
        base_name,
        parent_dir,
        module_name_16,
        file_attrs.as_ref(),
        os_platform_bit,
        qr,
    );

    // If no main DB match, check registered Custom\<basename> SDBs.
    if le_u32(qr, 0xA8).unwrap_or(0) == 0 {
        for custom_guid in enum_custom_sdb_guids(base_name) {
            let mut db_type = 0u32;
            let mut path_buf = [0u16; 260];
            let len = SdbResolveDatabase(
                hsdb,
                &custom_guid,
                &mut db_type,
                path_buf.as_mut_ptr(),
                path_buf.len() as u32,
            );
            if len == 0 || len as usize >= path_buf.len() {
                continue;
            }
            if SdbOpenLocalDatabase(hsdb, path_buf.as_ptr()) == FALSE {
                continue;
            }
            match_in_pdb_slot(
                hsdb,
                LOCAL_TAGREF_MASK,
                base_name,
                parent_dir,
                module_name_16,
                file_attrs.as_ref(),
                os_platform_bit,
                qr,
            );
            if le_u32(qr, 0xA8).unwrap_or(0) > 0 {
                // Record custom DB GUID in slot 1 (matching LOCAL_TAGREF_MASK >> 28 == 1).
                qr[0xC8 + 16..0xC8 + 32].copy_from_slice(&guid_to_le_bytes(custom_guid));
                let cmap = le_u32(qr, 0xC4).unwrap_or(0) | 1;
                qr[0xC4..0xC8].copy_from_slice(&cmap.to_le_bytes());
                break;
            }
        }
    }

    // Apply layers from environment __COMPAT_LAYER and permanent layer keys.
    if let Some(el) = env_layers {
        let _ = parse_layer_string_into_qr(hsdb, el, qr);
    }
    if let Some(pl) = lookup_perm_layers(win_path) {
        let _ = parse_layer_string_into_qr(hsdb, &pl, qr);
    }

    let extra = compute_query_extra_flags(hsdb, qr);
    let cur_flags = le_u32(qr, 0xC0).unwrap_or(0) | extra;
    qr[0xC0..0xC4].copy_from_slice(&cur_flags.to_le_bytes());
}

#[allow(clippy::too_many_arguments)]
unsafe fn match_in_pdb_slot(
    hsdb: HANDLE,
    prefix: u32,
    base_name: &str,
    parent_dir: &str,
    module_name_16: Option<&str>,
    file_attrs: Option<&PeMatchAttrs>,
    os_platform_bit: Option<u32>,
    qr: &mut [u8; SDBQUERYRESULT_SIZE],
) {
    struct SiblingReq {
        name: String,
        size: Option<u32>,
        checksum: Option<u32>,
        module_type: Option<u32>,
        pe_checksum: Option<u32>,
    }
    struct Candidate {
        tagid: u32,
        exe_guid: Option<Guid>,
        siblings: Vec<SiblingReq>,
    }

    let (db_guid, candidates): (Option<Guid>, Vec<Candidate>) = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            return;
        };
        let pdb_key = if prefix == 0 {
            ctx.main_pdb
        } else {
            ctx.local_pdb
        };
        if pdb_key == 0 {
            return;
        }
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return;
        };
        let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
            return;
        };
        let db_g = db
            .find_child(root, TAG_DATABASE_ID)
            .and_then(|t| read_guid_tag_in_pdb(db, t));
        let base_lower = base_name.to_lowercase();
        let mod16_lower = module_name_16
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());

        let mut ordered_ids: Vec<u32> = Vec::new();
        if let Some(idx_bytes) = find_index_bytes(db, TAG_EXE, TAG_NAME) {
            if let Some(khash) = string_index_key(base_name) {
                for chunk in idx_bytes.chunks_exact(12) {
                    if le_u64(chunk, 0) != Some(khash) {
                        continue;
                    }
                    let id = le_u32(chunk, 8).unwrap_or(TAGID_NULL);
                    if id != TAGID_NULL
                        && (id & TAGREF_INDEX_MASK) == 0
                        && db.tag_at(id) == TAG_EXE
                        && db.contains_record(id)
                        && !ordered_ids.contains(&id)
                    {
                        ordered_ids.push(id);
                    }
                }
            }
        }
        let mut cur = db.first_child(root);
        while cur != TAGID_NULL {
            if db.tag_at(cur) == TAG_EXE
                && (cur & TAGREF_INDEX_MASK) == 0
                && !ordered_ids.contains(&cur)
            {
                ordered_ids.push(cur);
            }
            cur = db.next_child(root, cur);
        }

        let default_attrs = PeMatchAttrs::default();
        let attrs = file_attrs.unwrap_or(&default_attrs);
        let mut out = Vec::new();
        for exe_id in ordered_ids {
            let name_ok = db
                .find_child(exe_id, TAG_NAME)
                .and_then(|t| db.read_string(t))
                .is_some_and(|n| n.to_lowercase() == base_lower);
            let wc_ok = db
                .find_child(exe_id, TAG_WILDCARD_NAME)
                .and_then(|t| db.read_string(t))
                .is_some_and(|pat| wildcard_match(&pat, base_name));
            let mod16_tag = db
                .find_child(exe_id, TAG_16BIT_MODULE_NAME)
                .and_then(|t| db.read_string(t));
            let mod16_ok = match (&mod16_tag, &mod16_lower) {
                (Some(tag_m), Some(req_m)) => tag_m.to_lowercase() == *req_m,
                (Some(_), None) => false,
                (None, _) => true,
            };
            if (!name_ok && !wc_ok) || !mod16_ok {
                continue;
            }
            if !attrs.satisfies_node(db, exe_id, os_platform_bit) {
                continue;
            }
            let exe_guid = db
                .find_child(exe_id, TAG_EXE_ID)
                .and_then(|t| read_guid_tag_in_pdb(db, t));
            let mut siblings = Vec::new();
            let mut mf = db.first_child(exe_id);
            while mf != TAGID_NULL {
                if db.tag_at(mf) == TAG_MATCHING_FILE {
                    if let Some(sib) = db
                        .find_child(mf, TAG_NAME)
                        .and_then(|t| db.read_string(t))
                    {
                        siblings.push(SiblingReq {
                            name: sib,
                            size: db.find_child(mf, TAG_SIZE).map(|t| db.read_dword(t, 0)),
                            checksum: db.find_child(mf, TAG_CHECKSUM).map(|t| db.read_dword(t, 0)),
                            module_type: db
                                .find_child(mf, TAG_MODULE_TYPE)
                                .map(|t| db.read_dword(t, 0)),
                            pe_checksum: db
                                .find_child(mf, TAG_PE_CHECKSUM)
                                .map(|t| db.read_dword(t, 0)),
                        });
                    }
                }
                mf = db.next_child(exe_id, mf);
            }
            out.push(Candidate {
                tagid: exe_id,
                exe_guid,
                siblings,
            });
            if out.len() >= SDB_MAX_EXES {
                break;
            }
        }
        (db_g, out)
    };

    let mut matched_any = false;
    'cand: for cand in candidates {
        for req in &cand.siblings {
            let sib_path = if parent_dir.is_empty() {
                req.name.clone()
            } else {
                format!(r"{parent_dir}\{}", req.name)
            };
            let Ok(fa) = super::file::collect_file_attributes(&sib_path) else {
                continue 'cand;
            };
            let sa = PeMatchAttrs::from_file_attributes(&fa);
            if req.size.is_some_and(|v| sa.size != Some(v))
                || req.checksum.is_some_and(|v| sa.checksum != Some(v))
                || req.module_type.is_some_and(|v| sa.module_type != Some(v))
                || req.pe_checksum.is_some_and(|v| sa.pe_checksum != Some(v))
            {
                continue 'cand;
            }
        }

        let mut eflags = 0u32;
        if let Some(g) = cand.exe_guid {
            let _ = SdbGetEntryFlags(&g, &mut eflags);
        }
        let tr_exe = prefix | cand.tagid;
        add_exe_to_qr(qr, tr_exe, eflags);
        matched_any = true;

        if (eflags & 0x20) == 0 {
            let mut tr_lref = SdbFindFirstTagRef(hsdb, tr_exe, TAG_LAYER);
            while tr_lref != TAGID_NULL {
                let resolved = SdbGetNamedLayer(hsdb, tr_lref);
                if resolved != TAGID_NULL {
                    let _ = add_layer_to_qr(qr, resolved);
                }
                tr_lref = SdbFindNextTagRef(hsdb, tr_exe, tr_lref);
            }
        }
    }

    if matched_any {
        if let Some(g) = db_guid {
            if prefix == 0 && qr[0xC8..0xD8].iter().all(|&b| b == 0) {
                qr[0xC8..0xD8].copy_from_slice(&guid_to_le_bytes(g));
            }
        }
    }
}

/// Entry collected by `query_flag_mask_with_cmdlines` for packing into a
/// `SdbQueryFlagInfo`-compatible `FLAGINFO` buffer (`SdbPackCmdLineInfo` `0x4334c`).
struct FlagCmdEntry {
    mask: u64,
    tag: u16,
    cmdline: Vec<u16>,
}

unsafe fn collect_flag_mask_from_parent(
    hsdb: HANDLE,
    parent_tr: u32,
    flag_tag: u16,
    overwrite: bool,
    total: &mut u64,
    list: &mut Vec<FlagCmdEntry>,
) {
    let mut fref = SdbFindFirstTagRef(hsdb, parent_tr, TAG_FLAG_REF);
    while fref != TAGID_NULL {
        let tr_flag = SdbGetItemFromItemRef(hsdb, fref, TAG_NAME, TAG_FLAG_TAGID, TAG_FLAG);
        if tr_flag != TAGID_NULL {
            let tr_mask = SdbFindFirstTagRef(hsdb, tr_flag, flag_tag);
            if tr_mask != TAGID_NULL {
                let mask = SdbReadQWORDTagRef(hsdb, tr_mask, 0);
                *total |= mask;
                if mask != 0 {
                    let tr_cmd = SdbFindFirstTagRef(hsdb, fref, TAG_COMMAND_LINE);
                    if tr_cmd != TAGID_NULL {
                        let cmd_str = {
                            let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
                            sdb52::resolve_tagref_any(&app, hsdb, tr_cmd)
                                .and_then(|(pk, tid, _)| app.pdbs.get(&pk)?.read_string(tid))
                        };
                        if let Some(s) = cmd_str {
                            let units: Vec<u16> = s.encode_utf16().collect();
                            if let Some(pos) =
                                list.iter().position(|e| e.tag == flag_tag && e.mask == mask)
                            {
                                if overwrite {
                                    list.remove(pos);
                                    list.insert(
                                        0,
                                        FlagCmdEntry {
                                            mask,
                                            tag: flag_tag,
                                            cmdline: units,
                                        },
                                    );
                                }
                            } else {
                                list.insert(
                                    0,
                                    FlagCmdEntry {
                                        mask,
                                        tag: flag_tag,
                                        cmdline: units,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        fref = SdbFindNextTagRef(hsdb, parent_tr, fref);
    }
}

/// Retail `SdbQueryFlagMask` (`0x43a00`) + `SdbpGetFlagCmdLine` (`0x44218`).
unsafe fn query_flag_mask_with_cmdlines(
    hsdb: HANDLE,
    qr: &[u8; SDBQUERYRESULT_SIZE],
    flag_tag: u16,
    cmdlines: &mut Vec<FlagCmdEntry>,
) -> u64 {
    let mut total_mask = 0u64;

    let exe_count = (le_u32(qr, 0xA8).unwrap_or(0) as usize).min(SDB_MAX_EXES);
    for i in 0..exe_count {
        let tr_exe = le_u32(qr, i * 4).unwrap_or(0);
        if tr_exe != 0 {
            collect_flag_mask_from_parent(hsdb, tr_exe, flag_tag, true, &mut total_mask, cmdlines);
        }
    }

    let layer_count = (le_u32(qr, 0xAC).unwrap_or(0) as usize).min(SDB_MAX_LAYERS);
    for i in 0..layer_count {
        let tr_layer = le_u32(qr, 0x80 + i * 4).unwrap_or(0);
        if tr_layer != 0 {
            collect_flag_mask_from_parent(
                hsdb,
                tr_layer,
                flag_tag,
                false,
                &mut total_mask,
                cmdlines,
            );
        }
    }

    total_mask
}

/// Retail `SdbPackCmdLineInfo` (`0x4334c`): packs `FlagCmdEntry` items into a
/// process-heap `FLAGINFO` block (`[+0] u32 cbSize`, `[+4] u32 dwCount`,
/// `[+8..]` 8-byte-aligned `{ u64 mask, u32 entry_size, u16 tag, WCHAR cmd[] }`)
/// consumable by `SdbQueryFlagInfo` and freeable via `SdbFreeFlagInfo`.
unsafe fn pack_cmd_line_info(entries: &[FlagCmdEntry]) -> *mut c_void {
    let mut sizes = Vec::with_capacity(entries.len());
    let mut total = 8usize;
    for e in entries {
        // Retail `0x43385`: `(2 * wcslen + 0x19) & !7`.
        let entry_sz = (e.cmdline.len().saturating_mul(2).saturating_add(0x19)) & !7usize;
        sizes.push(entry_sz);
        total = total.saturating_add(entry_sz);
    }

    let raw = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total).cast::<u8>();
    if raw.is_null() {
        return std::ptr::null_mut();
    }

    std::ptr::copy_nonoverlapping((total as u32).to_le_bytes().as_ptr(), raw, 4);
    std::ptr::copy_nonoverlapping(
        (entries.len() as u32).to_le_bytes().as_ptr(),
        raw.add(4),
        4,
    );

    let mut off = 8usize;
    for (e, &entry_sz) in entries.iter().zip(sizes.iter()) {
        std::ptr::copy_nonoverlapping(e.mask.to_le_bytes().as_ptr(), raw.add(off), 8);
        std::ptr::copy_nonoverlapping((entry_sz as u32).to_le_bytes().as_ptr(), raw.add(off + 8), 4);
        std::ptr::copy_nonoverlapping(e.tag.to_le_bytes().as_ptr(), raw.add(off + 12), 2);
        let max_chars = (entry_sz.saturating_sub(16)) / 2;
        let copy_chars = e.cmdline.len().min(max_chars.saturating_sub(1));
        for (i, &u) in e.cmdline[..copy_chars].iter().enumerate() {
            let p = raw.add(off + 14 + i * 2);
            std::ptr::copy_nonoverlapping(u.to_le_bytes().as_ptr(), p, 2);
        }
        // Trailing NUL is already zero from HEAP_ZERO_MEMORY.
        off += entry_sz;
    }

    raw.cast()
}

// ---------------------------------------------------------------------------
// Exported Win64 AppHelp APIs (column-0 for crates/win32-rt/build.rs scanner)
// ---------------------------------------------------------------------------

/// Resolves an MSI package and custom action from a database GUID, builds the
/// `__COMPAT_LAYER=...` environment block for its child layers, and writes it
/// into `env_out` / `*cch_env` (`apphelp.dll` ord #48, RVA `0x3b090`).
pub unsafe extern "win64" fn ApphelpFixMsiPackageExe(
    guid_db: *const Guid,
    guid_id: *const Guid,
    custom_action: LPCWSTR,
    env_out: LPWSTR,
    cch_env: *mut u32,
) -> BOOL {
    if !env_out.is_null() {
        if inaccessible(env_out as usize, 2, true).is_some() {
            return FALSE;
        }
        env_out.write_unaligned(0);
    }
    if !cch_env.is_null() && inaccessible(cch_env as usize, 4, true).is_some() {
        return FALSE;
    }
    if guid_db.is_null()
        || guid_id.is_null()
        || inaccessible(guid_db as usize, 16, false).is_some()
        || inaccessible(guid_id as usize, 16, false).is_some()
    {
        return FALSE;
    }
    let Ok(ca_name) = read_terminated_text(custom_action as usize, true, MAX_PATH_WCHARS) else {
        return FALSE;
    };
    if ca_name.is_empty() {
        return FALSE;
    }

    let hsdb = open_main_hsdb(SDB_DATABASE_MAIN_MSI, IMAGE_TYPE_ANY);
    if hsdb.is_null() {
        return FALSE;
    }

    let mut db_type = 0u32;
    let mut path_buf = [0u16; 260];
    let resolved_len = SdbResolveDatabase(
        hsdb,
        guid_db,
        &mut db_type,
        path_buf.as_mut_ptr(),
        path_buf.len() as u32,
    );
    if resolved_len == 0 || resolved_len as usize >= path_buf.len() {
        SdbReleaseDatabase(hsdb);
        return FALSE;
    }

    if SdbOpenLocalDatabase(hsdb, path_buf.as_ptr()) == FALSE {
        SdbReleaseDatabase(hsdb);
        return FALSE;
    }

    let id_guid = guid_id.read_unaligned();
    let tr_pkg = find_msi_package_by_id(hsdb, id_guid);
    if tr_pkg == TAGID_NULL {
        SdbReleaseDatabase(hsdb);
        return FALSE;
    }

    let mut entry_flags = 0u32;
    if SdbGetEntryFlags(&id_guid, &mut entry_flags) != FALSE && (entry_flags & 1) != 0 {
        SdbReleaseDatabase(hsdb);
        return FALSE;
    }

    let tr_ca = find_custom_action_for_package(hsdb, tr_pkg, &ca_name);
    if tr_ca == TAGID_NULL {
        SdbReleaseDatabase(hsdb);
        return FALSE;
    }

    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
    qr[0xB0..0xC0].copy_from_slice(&guid_to_le_bytes(id_guid));

    let mut tr_layer = SdbFindFirstTagRef(hsdb, tr_ca, TAG_LAYER);
    let mut count = 0usize;
    while tr_layer != TAGID_NULL && count < SDB_MAX_LAYERS {
        qr[0x80 + count * 4..0x80 + count * 4 + 4].copy_from_slice(&tr_layer.to_le_bytes());
        count += 1;
        qr[0xAC..0xB0].copy_from_slice(&(count as u32).to_le_bytes());
        tr_layer = SdbFindNextTagRef(hsdb, tr_ca, tr_layer);
    }

    let in_cch = if !cch_env.is_null() {
        cch_env.read_unaligned()
    } else {
        0
    };

    if !env_out.is_null() && in_cch > 0 {
        let req = SdbBuildCompatEnvVariables(
            hsdb,
            qr.as_ptr(),
            0,
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        );
        if req > 0 && in_cch >= req {
            let needed_bytes = (req as usize).saturating_mul(2);
            if inaccessible(env_out as usize, needed_bytes, true).is_some() {
                SdbReleaseDatabase(hsdb);
                return FALSE;
            }
        }
    }

    let out_cch = SdbBuildCompatEnvVariables(
        hsdb,
        qr.as_ptr(),
        0,
        0,
        env_out,
        in_cch,
        std::ptr::null_mut(),
    );
    if !cch_env.is_null() {
        cch_env.write_unaligned(out_cch);
    }

    SdbReleaseDatabase(hsdb);
    TRUE
}

/// Reads MSI compatibility properties (`SHIMFLAGS`, `SHIMVERSIONNT`,
/// `SHIMSERVICEPACKLEVEL`) from permanent layer keys for `pszMsiFile` (`+0x18`)
/// and/or current-process `PEB.pShimData` when `dwProcessId` (`+0x20`) matches
/// the current process (`apphelp.dll` ord #51, RVA `0x3b340`).
pub unsafe extern "win64" fn ApphelpGetMsiProperties(properties: *mut u8) -> BOOL {
    if properties.is_null() || inaccessible(properties as usize, MSI_PROPS_SIZE, true).is_some() {
        return FALSE;
    }

    let mut props = [0u8; MSI_PROPS_SIZE];
    std::ptr::copy_nonoverlapping(properties, props.as_mut_ptr(), MSI_PROPS_SIZE);

    let dw_version = le_u32(&props, 0x00).unwrap_or(0);
    let dw_size = le_u32(&props, 0x04).unwrap_or(0);
    let field_08 = le_u64(&props, 0x08).unwrap_or(0);
    let field_10 = le_u64(&props, 0x10).unwrap_or(0);
    if dw_version != 1 || dw_size != MSI_PROPS_SIZE as u32 || field_08 == 0 || field_10 == 0 {
        return FALSE;
    }

    let psz_msi_file = le_u64(&props, 0x18).unwrap_or(0) as usize;
    let dw_pid = le_u32(&props, 0x20).unwrap_or(0);

    // 1. GetMsiPropertiesFromPermLayers (`0x3b860`).
    if psz_msi_file != 0 {
        let Ok(msi_path) = read_terminated_text(psz_msi_file, true, MAX_PATH_WCHARS) else {
            return FALSE;
        };
        if !msi_path.is_empty() {
            if let Some(layers_str) = lookup_perm_layers(&msi_path) {
                let hsdb = open_main_hsdb(HID_DOS_PATHS, IMAGE_FILE_MACHINE_I386);
                if !hsdb.is_null() {
                    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
                    let count = parse_layer_string_into_qr(hsdb, &layers_str, &mut qr);
                    if count > 0 {
                        let _ = apply_msi_properties_from_qr(hsdb, &qr, &mut props);
                    }
                    SdbReleaseDatabase(hsdb);
                }
            }
        }
    }

    // 2. GetMsiPropertiesFromProcessId (`0x3b9dc`) for the current guest process.
    if dw_pid != 0 && dw_pid == GetCurrentProcessId() {
        let peb = crate::teb::peb();
        if !peb.is_null() {
            let shim_ptr = peb.add(PEB_SHIMDATA_OFFSET).cast::<usize>().read_unaligned();
            if shim_ptr != 0 && inaccessible(shim_ptr, SHIMDATA_WIN7_SIZE, false).is_none() {
                let mut hdr = [0u8; 8];
                std::ptr::copy_nonoverlapping((shim_ptr + 520) as *const u8, hdr.as_mut_ptr(), 8);
                let sd_size = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let sd_magic = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                if sd_magic == SHIMDATA_MAGIC && sd_size >= SHIMDATA_WIN7_SIZE {
                    // Win7 layout (`compat.rs`): SDBQUERYRESULT @ +528 (0x210), szLayer @ +984 (0x3D8).
                    // Win10/11 layout (`0x3bacd`): SDBQUERYRESULT @ +536 (0x218), szLayer @ +0xD44.
                    let (qr_off, layer_off, img_type) = if sd_size >= 0xF44
                        && inaccessible(shim_ptr, 0xF44, false).is_none()
                    {
                        let wt = ((shim_ptr + 0x214) as *const u16).read_unaligned();
                        (0x218usize, 0xD44usize, if wt != 0 { wt } else { IMAGE_FILE_MACHINE_I386 })
                    } else {
                        (528usize, 984usize, IMAGE_FILE_MACHINE_I386)
                    };

                    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
                    std::ptr::copy_nonoverlapping(
                        (shim_ptr + qr_off) as *const u8,
                        qr.as_mut_ptr(),
                        SDBQUERYRESULT_SIZE,
                    );
                    let hsdb = open_main_hsdb(HID_DOS_PATHS, img_type);
                    if !hsdb.is_null() {
                        let _ = apply_msi_properties_from_qr(hsdb, &qr, &mut props);
                        if let Ok(layer_s) = read_terminated_text(shim_ptr + layer_off, true, 256) {
                            if !layer_s.is_empty() {
                                let _ = parse_layer_string_into_qr(hsdb, &layer_s, &mut qr);
                                let _ = apply_msi_properties_from_qr(hsdb, &qr, &mut props);
                            }
                        }
                        SdbReleaseDatabase(hsdb);
                    }
                }
            }
        }
    }

    std::ptr::copy_nonoverlapping(props.as_ptr().add(0x24), properties.add(0x24), 16);
    TRUE
}

/// Queries NTVDM compatibility layers, `TAG_FLAGS_NTVDM1`/`2`/`3` masks, packed
/// `FLAGINFO` command lines (`SdbQueryFlagInfo` / `SdbFreeFlagInfo`), AppHelp
/// summary data, and `SDBQUERYRESULT` for a 16-bit/DOS executable
/// (`apphelp.dll` ord #52, RVA `0x3b400`, 8-arg Win64 ABI).
pub unsafe extern "win64" fn ApphelpGetNTVDMInfo(
    path: LPCWSTR,
    module_name: LPCWSTR,
    environment: LPCWSTR,
    compat_layer_out: LPWSTR,
    ntvdm_flags_out: *mut u8,
    apphelp_data_out: *mut u8,
    hsdb_out: *mut HANDLE,
    query_result_out: *mut u8,
) -> BOOL {
    if !compat_layer_out.is_null() {
        if inaccessible(compat_layer_out as usize, 2, true).is_some() {
            return FALSE;
        }
        compat_layer_out.write_unaligned(0);
    }
    if !ntvdm_flags_out.is_null() {
        if inaccessible(ntvdm_flags_out as usize, NTVDM_FLAGS_SIZE, true).is_some() {
            return FALSE;
        }
        std::ptr::write_bytes(ntvdm_flags_out, 0, NTVDM_FLAGS_SIZE);
    }
    if !apphelp_data_out.is_null() {
        if inaccessible(apphelp_data_out as usize, APPHELP_INFO_SIZE, true).is_some() {
            return FALSE;
        }
        std::ptr::write_bytes(apphelp_data_out, 0, APPHELP_INFO_SIZE);
    }
    if !hsdb_out.is_null() {
        if inaccessible(hsdb_out as usize, std::mem::size_of::<HANDLE>(), true).is_some() {
            return FALSE;
        }
        hsdb_out.write_unaligned(NULL);
    }
    if !query_result_out.is_null() {
        if inaccessible(query_result_out as usize, SDBQUERYRESULT_SIZE, true).is_some() {
            return FALSE;
        }
        std::ptr::write_bytes(query_result_out, 0, SDBQUERYRESULT_SIZE);
    }

    let raw_path = if path.is_null() {
        return TRUE;
    } else {
        match read_terminated_text(path as usize, true, MAX_PATH_WCHARS) {
            Ok(s) => s,
            Err(_) => return FALSE,
        }
    };
    let mod16 = if module_name.is_null() {
        None
    } else {
        match read_terminated_text(module_name as usize, true, MAX_PATH_WCHARS) {
            Ok(s) => Some(s),
            Err(_) => return FALSE,
        }
    };
    let env_layers = match extract_compat_layer_from_env(environment) {
        Ok(v) => v,
        Err(()) => return FALSE,
    };

    if raw_path.is_empty() {
        return TRUE;
    }
    let dos_path = strip_nt_dos_prefix(&raw_path);

    let hsdb = open_main_hsdb(0, IMAGE_FILE_MACHINE_I386);
    if hsdb.is_null() {
        return TRUE;
    }
    if !hsdb_out.is_null() {
        hsdb_out.write_unaligned(hsdb);
    }

    // Retail `InternalCheckRunApp` (`0x53c9b`): requires the file to exist on disk.
    let file_exists = super::file::resolve_guest_host(dos_path, true)
        .map(|(_, hp)| hp.is_file())
        .unwrap_or(false);
    if !file_exists {
        if hsdb_out.is_null() {
            SdbReleaseDatabase(hsdb);
        }
        return TRUE;
    }

    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
    match_exe_to_query(
        hsdb,
        dos_path,
        mod16.as_deref(),
        env_layers.as_deref(),
        std::ptr::null(),
        0,
        &mut qr,
    );

    // ParseSdbQueryResult (`0x3be3c`): populate guidID and evaluate TAG_APPHELP.
    let mut tr_apphelp = TAGID_NULL;
    let mut ah_exe_flags = 0u32;
    let mut ah_data = [0u8; APPHELP_DATA_SIZE];
    let mut has_high_prio_ah = false;
    let exe_count = (le_u32(&qr, 0xA8).unwrap_or(0) as usize).min(SDB_MAX_EXES);
    for i in 0..exe_count {
        let tr_exe = le_u32(&qr, i * 4).unwrap_or(0);
        if tr_exe == 0 {
            continue;
        }
        // SdbReadExeGuid (`0x44090`)
        let exe_guid = {
            let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            sdb52::resolve_tagref_any(&app, hsdb, tr_exe).and_then(|(pk, tid, _)| {
                let db = app.pdbs.get(&pk)?;
                let g = db.find_child(tid, TAG_EXE_ID)?;
                read_guid_tag_in_pdb(db, g)
            })
        };
        if let Some(g) = exe_guid {
            qr[0xB0..0xC0].copy_from_slice(&guid_to_le_bytes(g));
        }

        let eflags = le_u32(&qr, 0x40 + i * 4).unwrap_or(0);
        if !has_high_prio_ah
            && (eflags & 0x2) == 0
            && (tr_apphelp == TAGID_NULL || (eflags & 0x2000) != 0)
        {
            let mut tmp_ah = [0u8; APPHELP_DATA_SIZE];
            if SdbReadApphelpData(hsdb, tr_exe, tmp_ah.as_mut_ptr()) != FALSE {
                tr_apphelp = tr_exe;
                ah_exe_flags = eflags;
                ah_data = tmp_ah;
                if (eflags & 0x2000) != 0 {
                    has_high_prio_ah = true;
                }
            }
        }
    }

    let mut allow_run = TRUE;
    if tr_apphelp != TAGID_NULL {
        qr[0xA4..0xA8].copy_from_slice(&tr_apphelp.to_le_bytes());
        let severity = le_u32(&ah_data, 0x04).unwrap_or(0);
        if matches!(severity, 1 | 2 | 3 | 4 | 7) {
            if !apphelp_data_out.is_null() {
                std::ptr::copy_nonoverlapping(
                    severity.to_le_bytes().as_ptr(),
                    apphelp_data_out.add(0x04),
                    4,
                );
            }
            if (ah_exe_flags & 0x4) != 0 {
                if severity == 2 {
                    allow_run = FALSE;
                }
            } else if !apphelp_data_out.is_null() {
                let mut pdb: HANDLE = NULL;
                let mut ti_exe = TAGID_NULL;
                if SdbGetTagIDFromTagRef(hsdb, tr_apphelp, &mut pdb, &mut ti_exe) != FALSE {
                    let mut db_guid = Guid::ZERO;
                    if SdbGetDatabaseID(pdb, &mut db_guid) != FALSE {
                        std::ptr::copy_nonoverlapping(
                            ti_exe.to_le_bytes().as_ptr(),
                            apphelp_data_out.add(0x20),
                            4,
                        );
                        let gb = guid_to_le_bytes(db_guid);
                        std::ptr::copy_nonoverlapping(
                            gb.as_ptr(),
                            apphelp_data_out.add(0x24),
                            16,
                        );
                    }
                }
            }
        }
    }

    // GetExeNTVDMData (`0x3b544`) when execution is allowed.
    if allow_run != FALSE {
        let mut flags_buf = [0u8; NTVDM_FLAGS_SIZE];
        let mut layer_accum = String::new();
        let mut layer_overflow = false;

        for i in 0..SDB_MAX_LAYERS {
            let tr_layer = le_u32(&qr, 0x80 + i * 4).unwrap_or(0);
            if tr_layer == 0 {
                break;
            }
            let name_ptr = SdbGetLayerName(hsdb, tr_layer);
            if name_ptr.is_null() {
                continue;
            }
            let Ok(layer_name) = read_terminated_text(name_ptr as usize, true, 260) else {
                continue;
            };
            if layer_name.eq_ignore_ascii_case("256COLOR") {
                let cur_hi = le_u32(&flags_buf, 0x04).unwrap_or(0) | 0x2;
                flags_buf[0x04..0x08].copy_from_slice(&cur_hi.to_le_bytes());
            }
            if !compat_layer_out.is_null() && !layer_overflow {
                let next_len = layer_accum.encode_utf16().count()
                    + layer_name.encode_utf16().count()
                    + 1;
                if next_len >= MAX_COMPAT_LAYER_WCHARS {
                    layer_overflow = true;
                    layer_accum.clear();
                } else {
                    layer_accum.push_str(&layer_name);
                    layer_accum.push(' ');
                }
            }
        }

        if !compat_layer_out.is_null() && !layer_accum.is_empty() {
            let units: Vec<u16> = layer_accum.encode_utf16().collect();
            let byte_len = (units.len() + 1) * 2;
            if inaccessible(compat_layer_out as usize, byte_len, true).is_none() {
                write_wide_z(compat_layer_out, MAX_COMPAT_LAYER_WCHARS, &layer_accum);
            }
        }

        if !ntvdm_flags_out.is_null() {
            let mut cmdlines = Vec::new();
            let m1 = query_flag_mask_with_cmdlines(hsdb, &qr, TAG_FLAGS_NTVDM1, &mut cmdlines);
            let m2 = query_flag_mask_with_cmdlines(hsdb, &qr, TAG_FLAGS_NTVDM2, &mut cmdlines);
            let m3 = query_flag_mask_with_cmdlines(hsdb, &qr, TAG_FLAGS_NTVDM3, &mut cmdlines);

            let f0 = le_u32(&flags_buf, 0x00).unwrap_or(0) | (m1 as u32);
            let f1 = le_u32(&flags_buf, 0x04).unwrap_or(0) | ((m1 >> 32) as u32);
            let f2 = le_u32(&flags_buf, 0x08).unwrap_or(0) | (m2 as u32);
            let f3 = le_u32(&flags_buf, 0x0C).unwrap_or(0) | ((m2 >> 32) as u32);
            let f4 = le_u32(&flags_buf, 0x10).unwrap_or(0) | (m3 as u32);
            flags_buf[0x00..0x04].copy_from_slice(&f0.to_le_bytes());
            flags_buf[0x04..0x08].copy_from_slice(&f1.to_le_bytes());
            flags_buf[0x08..0x0C].copy_from_slice(&f2.to_le_bytes());
            flags_buf[0x0C..0x10].copy_from_slice(&f3.to_le_bytes());
            flags_buf[0x10..0x14].copy_from_slice(&f4.to_le_bytes());

            let packed_ptr = pack_cmd_line_info(&cmdlines) as usize;
            flags_buf[0x18..0x20].copy_from_slice(&(packed_ptr as u64).to_le_bytes());
            std::ptr::copy_nonoverlapping(flags_buf.as_ptr(), ntvdm_flags_out, NTVDM_FLAGS_SIZE);
        }
    }

    if !query_result_out.is_null() {
        std::ptr::copy_nonoverlapping(qr.as_ptr(), query_result_out, SDBQUERYRESULT_SIZE);
    }

    if hsdb_out.is_null() {
        SdbReleaseDatabase(hsdb);
    }
    allow_run
}

/// Allocates (if empty) and populates an `SDBQUERYRESULT` with built-in system
/// compatibility entries selected by `flags` (`0x1`..`0x8`), then packs it into
/// a `ShimData` blob via `SdbPackAppCompatData` (`apphelp.dll` ord #46,
/// RVA `0x381d0`, 6-arg Win64 ABI).
///
/// # Retail return-value contract
/// Verified against both Windows 11 24H2 `apphelp.dll` `10.0.26100.712`
/// (`0x381fb: lea r13d, [rdi+1]`, `0x38441: mov eax, r13d`) and Windows 10
/// 1507 `apphelp.dll` `10.0.10240.16384` (`0x0497b`/`0x04a69`): retail
/// initializes its return register to `TRUE` (`1`) and never clears it on any
/// error path (NULL parameters, invalid flags, allocation failure, size
/// mismatch, database init failure, `SdbAddExeTagRefToQuery` failure, or
/// `SdbPackAppCompatData` failure). All error paths abort cleanly and return
/// `TRUE` without leaking heap allocations or corrupting caller buffers.
pub unsafe extern "win64" fn ApphelpCreateAppcompatData(
    image_type: u16,
    flags: u32,
    query_result_ptr: *mut *mut c_void,
    query_result_size: *mut u32,
    appcompat_data_ptr: *mut *mut c_void,
    appcompat_data_size: *mut u32,
) -> BOOL {
    let ptr_sz = std::mem::size_of::<*mut c_void>();
    if query_result_ptr.is_null()
        || query_result_size.is_null()
        || inaccessible(query_result_ptr as usize, ptr_sz, false).is_some()
        || inaccessible(query_result_size as usize, 4, false).is_some()
    {
        return TRUE;
    }

    let qr_ptr_slot = query_result_ptr as usize;
    let qr_sz_slot = query_result_size as usize;
    if spans_overlap(qr_ptr_slot, ptr_sz, qr_sz_slot, 4) {
        return TRUE;
    }

    let mut qr_sz = query_result_size.read_unaligned();
    let mut qr_ptr = query_result_ptr.read_unaligned();
    if qr_sz != 0 && qr_ptr.is_null() {
        return TRUE;
    }
    if flags != 0 && (flags & 0x0F) == 0 {
        return TRUE;
    }

    let mut allocated_qr = false;
    if qr_ptr.is_null() && qr_sz == 0 {
        // Retail only writes `*query_result_ptr` / `*query_result_size` on the
        // allocation path (`0x3829b..0x382a2`); verify writability before
        // allocating so read-only slots cannot leak a heap block.
        if inaccessible(qr_ptr_slot, ptr_sz, true).is_some()
            || inaccessible(qr_sz_slot, 4, true).is_some()
        {
            return TRUE;
        }
        let alloc = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, SDBQUERYRESULT_SIZE);
        if alloc.is_null() {
            return TRUE;
        }
        qr_sz = SDBQUERYRESULT_SIZE as u32;
        qr_ptr = alloc;
        allocated_qr = true;
        query_result_size.write_unaligned(qr_sz);
        query_result_ptr.write_unaligned(qr_ptr);
    }

    if qr_sz as usize != SDBQUERYRESULT_SIZE {
        return TRUE;
    }

    let needs_qr_write = (flags & 0x0F) != 0;
    let qr_buf_addr = qr_ptr as usize;
    if inaccessible(qr_buf_addr, SDBQUERYRESULT_SIZE, needs_qr_write).is_some() {
        return TRUE;
    }
    if !allocated_qr
        && (spans_overlap(qr_buf_addr, SDBQUERYRESULT_SIZE, qr_ptr_slot, ptr_sz)
            || spans_overlap(qr_buf_addr, SDBQUERYRESULT_SIZE, qr_sz_slot, 4))
    {
        return TRUE;
    }

    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(qr_ptr.cast::<u8>(), qr.as_mut_ptr(), SDBQUERYRESULT_SIZE);

    let dw_flags = le_u32(&qr, 0xC0).unwrap_or(0);
    let mut init_flags = (dw_flags >> 10) & 0x8;
    if (dw_flags & 0x4000) != 0 {
        init_flags |= 0x10;
    }

    let mut hsdb: HANDLE = NULL;
    if needs_qr_write {
        for &(flag_bit, exe_name) in &CREATE_APPCOMPAT_ENTRIES {
            if (flags & flag_bit) == 0 {
                continue;
            }
            if hsdb.is_null() {
                hsdb = open_main_hsdb(init_flags, image_type);
                if hsdb.is_null() {
                    return TRUE;
                }
            }
            let _ = add_exe_tagref_to_query(hsdb, &mut qr, exe_name);
        }

        std::ptr::copy_nonoverlapping(qr.as_ptr(), qr_ptr.cast::<u8>(), SDBQUERYRESULT_SIZE);
    }

    let final_dw_flags = le_u32(&qr, 0xC0).unwrap_or(0);
    let has_data = le_u32(&qr, 0x00).unwrap_or(0) != 0
        || le_u32(&qr, 0x80).unwrap_or(0) != 0
        || le_u32(&qr, 0xA4).unwrap_or(0) != 0
        || (final_dw_flags & 0x40) != 0;

    if has_data {
        if hsdb.is_null() {
            hsdb = open_main_hsdb(init_flags, image_type);
        }
        if !hsdb.is_null() && !appcompat_data_ptr.is_null() && !appcompat_data_size.is_null() {
            let ac_ptr_slot = appcompat_data_ptr as usize;
            let ac_sz_slot = appcompat_data_size as usize;
            let slots_valid = inaccessible(ac_ptr_slot, ptr_sz, true).is_none()
                && inaccessible(ac_sz_slot, 4, true).is_none()
                && !spans_overlap(ac_ptr_slot, ptr_sz, ac_sz_slot, 4)
                && !spans_overlap(ac_ptr_slot, ptr_sz, qr_ptr_slot, ptr_sz)
                && !spans_overlap(ac_ptr_slot, ptr_sz, qr_sz_slot, 4)
                && !spans_overlap(ac_ptr_slot, ptr_sz, qr_buf_addr, SDBQUERYRESULT_SIZE)
                && !spans_overlap(ac_sz_slot, 4, qr_ptr_slot, ptr_sz)
                && !spans_overlap(ac_sz_slot, 4, qr_sz_slot, 4)
                && !spans_overlap(ac_sz_slot, 4, qr_buf_addr, SDBQUERYRESULT_SIZE);

            if slots_valid {
                let existing_ac = appcompat_data_ptr.read_unaligned();
                if !existing_ac.is_null() {
                    // Caller-supplied ShimData buffer (retail SdbPackAppCompatData
                    // `0x2bf70..0x2bfa5`): validate size, magic, writability, and
                    // non-overlap, then update in place so caller retains ownership.
                    let existing_addr = existing_ac as usize;
                    let existing_sz = appcompat_data_size.read_unaligned() as usize;
                    let existing_valid = existing_sz == SHIMDATA_WIN7_SIZE
                        && inaccessible(existing_addr, SHIMDATA_WIN7_SIZE, true).is_none()
                        && !spans_overlap(existing_addr, SHIMDATA_WIN7_SIZE, qr_ptr_slot, ptr_sz)
                        && !spans_overlap(existing_addr, SHIMDATA_WIN7_SIZE, qr_sz_slot, 4)
                        && !spans_overlap(
                            existing_addr,
                            SHIMDATA_WIN7_SIZE,
                            qr_buf_addr,
                            SDBQUERYRESULT_SIZE,
                        )
                        && !spans_overlap(existing_addr, SHIMDATA_WIN7_SIZE, ac_ptr_slot, ptr_sz)
                        && !spans_overlap(existing_addr, SHIMDATA_WIN7_SIZE, ac_sz_slot, 4);

                    if existing_valid {
                        let mut hdr = [0u8; 8];
                        std::ptr::copy_nonoverlapping(
                            existing_ac.cast::<u8>().add(520),
                            hdr.as_mut_ptr(),
                            8,
                        );
                        let sd_size =
                            u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                        let sd_magic = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
                        if sd_size == SHIMDATA_WIN7_SIZE && sd_magic == SHIMDATA_MAGIC {
                            let mut tmp_ac: *mut c_void = std::ptr::null_mut();
                            let mut tmp_sz = 0u32;
                            if SdbPackAppCompatData(
                                hsdb,
                                qr.as_ptr(),
                                &mut tmp_ac,
                                &mut tmp_sz,
                            ) != FALSE
                                && !tmp_ac.is_null()
                                && tmp_sz as usize == SHIMDATA_WIN7_SIZE
                            {
                                // Preserve existing szModule[0..520] unless dwFlags & 0x2 disables shims.
                                std::ptr::copy_nonoverlapping(
                                    tmp_ac.cast::<u8>().add(520),
                                    existing_ac.cast::<u8>().add(520),
                                    SHIMDATA_WIN7_SIZE - 520,
                                );
                                if (final_dw_flags & 0x2) != 0 {
                                    std::ptr::write_bytes(existing_ac.cast::<u8>(), 0, 520);
                                }
                                appcompat_data_ptr.write_unaligned(existing_ac);
                                appcompat_data_size.write_unaligned(SHIMDATA_WIN7_SIZE as u32);
                            }
                            if !tmp_ac.is_null() {
                                let _ = HeapFree(GetProcessHeap(), 0, tmp_ac);
                            }
                        }
                    }
                } else {
                    let mut tmp_ac: *mut c_void = std::ptr::null_mut();
                    let mut tmp_sz = 0u32;
                    if SdbPackAppCompatData(hsdb, qr.as_ptr(), &mut tmp_ac, &mut tmp_sz) != FALSE {
                        if !tmp_ac.is_null() && tmp_sz as usize == SHIMDATA_WIN7_SIZE {
                            if (final_dw_flags & 0x2) != 0 {
                                std::ptr::write_bytes(tmp_ac.cast::<u8>(), 0, 520);
                            }
                            appcompat_data_ptr.write_unaligned(tmp_ac);
                            appcompat_data_size.write_unaligned(tmp_sz);
                        } else if !tmp_ac.is_null() {
                            let _ = HeapFree(GetProcessHeap(), 0, tmp_ac);
                        }
                    }
                }
            }
        }
    }

    if !hsdb.is_null() {
        SdbReleaseDatabase(hsdb);
    }
    TRUE
}

/// Queries named `TAG_DATA` payload from the last matched `TAG_EXE` entry in a
/// caller-supplied `SDBQUERYRESULT` (`apphelp.dll` ord #56, RVA `0x531f0`,
/// 8-arg Win64 ABI).
pub unsafe extern "win64" fn ApphelpParseModuleData(
    module_name: LPCWSTR,
    image_base: *const c_void,
    image_size: usize,
    data_name: LPCWSTR,
    data_type_out: *mut u32,
    buffer_out: *mut u8,
    buffer_size_inout: *mut u32,
    query_result: *const u8,
) -> BOOL {
    if query_result.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
    {
        return FALSE;
    }

    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, qr.as_mut_ptr(), SDBQUERYRESULT_SIZE);

    let exe_count = le_u32(&qr, 0xA8).unwrap_or(0) as usize;
    if exe_count == 0 || exe_count > SDB_MAX_EXES {
        return FALSE;
    }
    let tr_exe = le_u32(&qr, (exe_count - 1) * 4).unwrap_or(TAGID_NULL);
    if tr_exe == TAGID_NULL {
        return FALSE;
    }

    let mut image_type = IMAGE_FILE_MACHINE_AMD64;
    if !module_name.is_null() {
        if read_terminated_text(module_name as usize, true, MAX_PATH_WCHARS).is_err() {
            return FALSE;
        }
        if !image_base.is_null()
            && image_size > 0
            && (image_size > MAX_IMAGE_MATCH_BYTES
                || inaccessible(image_base as usize, image_size.min(65536), false).is_some())
        {
            return FALSE;
        }
        let mut probed = 0u16;
        if SdbGetFileImageTypeEx(module_name, image_base, image_size, &mut probed) != FALSE
            && probed != 0
        {
            image_type = probed;
        }
    }

    let dw_flags = le_u32(&qr, 0xC0).unwrap_or(0);
    let mut init_flags = (dw_flags >> 10) & 0x8;
    if (dw_flags & 0x4000) != 0 {
        init_flags |= 0x10;
    }

    let hsdb = open_main_hsdb(init_flags, image_type);
    if hsdb.is_null() {
        return FALSE;
    }

    // If tr_exe belongs to a custom/local DB slot, attach it from qr.rgGuidDB.
    let db_slot = ((tr_exe & TAGREF_INDEX_MASK) >> 28) as usize;
    if db_slot != 0 {
        let slot_off = 0xC8 + db_slot * 16;
        let g = guid_from_slice(&qr[slot_off..slot_off + 16])
            .filter(|g| *g != Guid::ZERO)
            .or_else(|| guid_from_slice(&qr[0xC8..0xD8]).filter(|g| *g != Guid::ZERO));
        if let Some(custom_guid) = g {
            let mut db_type = 0u32;
            let mut path_buf = [0u16; 260];
            let len = SdbResolveDatabase(
                hsdb,
                &custom_guid,
                &mut db_type,
                path_buf.as_mut_ptr(),
                path_buf.len() as u32,
            );
            if len > 0 && (len as usize) < path_buf.len() {
                let _ = SdbOpenLocalDatabase(hsdb, path_buf.as_ptr());
            }
        }
    }

    let eff_tr = if db_slot != 0 {
        LOCAL_TAGREF_MASK | (tr_exe & TAGREF_OFFSET_MASK)
    } else {
        tr_exe
    };
    let rc = query_tagref_data(
        hsdb,
        eff_tr,
        data_name,
        data_type_out,
        buffer_out,
        buffer_size_inout,
    );
    SdbReleaseDatabase(hsdb);
    BOOL::from(rc == ERROR_SUCCESS)
}

/// Queries named `TAG_DATA` payload for a guest module path
/// (`apphelp.dll` ord #58, RVA `0x53550`, 5-arg Win64 ABI ->
/// `ApphelpQueryModuleDataEx`).
pub unsafe extern "win64" fn ApphelpQueryModuleData(
    module_name: LPCWSTR,
    data_name: LPCWSTR,
    data_type_out: *mut u32,
    buffer_out: *mut u8,
    buffer_size_inout: *mut u32,
) -> BOOL {
    ApphelpQueryModuleDataEx(
        module_name,
        std::ptr::null(),
        0,
        data_name,
        data_type_out,
        buffer_out,
        buffer_size_inout,
    )
}

/// Queries named `TAG_DATA` payload for a guest module path (optionally backed
/// by a mapped image view) against the guest shim databases
/// (`apphelp.dll` ord #59, RVA `0x53590`, 7-arg Win64 ABI).
pub unsafe extern "win64" fn ApphelpQueryModuleDataEx(
    module_name: LPCWSTR,
    image_base: *const c_void,
    image_size: usize,
    data_name: LPCWSTR,
    data_type_out: *mut u32,
    buffer_out: *mut u8,
    buffer_size_inout: *mut u32,
) -> BOOL {
    let Ok(raw_path) = read_terminated_text(module_name as usize, true, MAX_PATH_WCHARS) else {
        return FALSE;
    };
    if raw_path.is_empty() {
        return FALSE;
    }
    if !image_base.is_null()
        && image_size > 0
        && (image_size > MAX_IMAGE_MATCH_BYTES
            || inaccessible(image_base as usize, image_size.min(65536), false).is_some())
    {
        return FALSE;
    }
    if !data_name.is_null()
        && read_terminated_text(data_name as usize, true, MAX_PATH_WCHARS).is_err()
    {
        return FALSE;
    }

    let dos_path = strip_nt_dos_prefix(&raw_path);
    let file_exists = super::file::resolve_guest_host(dos_path, true)
        .map(|(_, hp)| hp.is_file())
        .unwrap_or(false);
    if !file_exists {
        return FALSE;
    }

    let mut image_type = IMAGE_FILE_MACHINE_AMD64;
    let mut probed = 0u16;
    if SdbGetFileImageTypeEx(module_name, image_base, image_size, &mut probed) != FALSE
        && probed != 0
    {
        image_type = probed;
    }

    let hsdb = open_main_hsdb(0, image_type);
    if hsdb.is_null() {
        return FALSE;
    }

    let mut qr = [0u8; SDBQUERYRESULT_SIZE];
    match_exe_to_query(
        hsdb,
        dos_path,
        None,
        None,
        image_base.cast::<u8>(),
        image_size,
        &mut qr,
    );

    let mut ok = FALSE;
    let exe_count = le_u32(&qr, 0xA8).unwrap_or(0) as usize;
    if exe_count > 0 && exe_count <= SDB_MAX_EXES {
        let tr_exe = le_u32(&qr, (exe_count - 1) * 4).unwrap_or(TAGID_NULL);
        if tr_exe != TAGID_NULL {
            let rc = query_tagref_data(
                hsdb,
                tr_exe,
                data_name,
                data_type_out,
                buffer_out,
                buffer_size_inout,
            );
            if rc == ERROR_SUCCESS {
                ok = TRUE;
            }
        }
    }

    SdbReleaseDatabase(hsdb);
    ok
}

// ---------------------------------------------------------------------------
// Native unit tests (strictly at end of file for build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::strings::read_wide_z;

    struct SdbBuilder {
        st: Vec<u8>,
    }

    impl SdbBuilder {
        fn new() -> Self {
            Self { st: Vec::new() }
        }

        fn add_str(&mut self, s: &str) -> u32 {
            let rel = (self.st.len() + 6) as u32;
            let mut bytes = Vec::new();
            for u in s.encode_utf16() {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
            bytes.extend_from_slice(&[0, 0]);
            self.st.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            self.st
                .extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            self.st.extend_from_slice(&bytes);
            rel
        }

        fn push_dw(buf: &mut Vec<u8>, tag: u16, val: u32) {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }

        fn push_qw(buf: &mut Vec<u8>, tag: u16, val: u64) {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }

        fn push_wd(buf: &mut Vec<u8>, tag: u16, val: u16) {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }

        fn push_bin(buf: &mut Vec<u8>, tag: u16, data: &[u8]) {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(data);
        }

        fn push_list(buf: &mut Vec<u8>, tag: u16, body: &[u8]) -> u32 {
            let off = buf.len() as u32;
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
            buf.extend_from_slice(body);
            off
        }

        fn finish(&self, indexes_body: Option<&[u8]>, db_body: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&2u32.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(b"sdbf");
            if let Some(idx) = indexes_body {
                Self::push_list(&mut out, TAG_INDEXES, idx);
            }
            Self::push_list(&mut out, TAG_DATABASE, db_body);
            Self::push_list(&mut out, TAG_STRINGTABLE, &self.st);
            out
        }
    }

    fn make_minimal_pe(machine: u16, size: usize) -> Vec<u8> {
        let mut pe = vec![0u8; size.max(512)];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        pe[0x88..0x8C].copy_from_slice(&0x6000_1234u32.to_le_bytes());
        let opt = 0x80 + 24;
        let magic: u16 = if machine == IMAGE_FILE_MACHINE_AMD64 {
            0x020B
        } else {
            0x010B
        };
        pe[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
        pe[opt + 2] = 14;
        pe[opt + 3] = 20;
        pe[opt + 64..opt + 68].copy_from_slice(&0x0001_55AAu32.to_le_bytes());
        pe
    }

    #[test]
    fn fix_msi_package_exe_resolves_layers_and_respects_disabled_flag() {
        let dir = std::env::temp_dir().join(format!("apphelp_mp110_msi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\mp110-msi", &dir);

        let db_guid = guid("11000001-aaaa-bbbb-cccc-000000000001");
        let pkg_guid = guid("11000002-aaaa-bbbb-cccc-000000000002");
        let missing_guid = guid("11000003-aaaa-bbbb-cccc-000000000003");

        let mut b = SdbBuilder::new();
        let s_dbname = b.add_str("Mp110MsiDb");
        let s_ca = b.add_str("RunSetupCA");
        let s_layer1 = b.add_str("WINXPSP3");
        let s_layer2 = b.add_str("RUNASADMIN");

        let mut l1 = Vec::new();
        SdbBuilder::push_dw(&mut l1, TAG_NAME, s_layer1);
        let mut l2 = Vec::new();
        SdbBuilder::push_dw(&mut l2, TAG_NAME, s_layer2);

        let mut ca = Vec::new();
        SdbBuilder::push_dw(&mut ca, TAG_NAME, s_ca);
        SdbBuilder::push_list(&mut ca, TAG_LAYER, &l1);
        SdbBuilder::push_list(&mut ca, TAG_LAYER, &l2);

        let mut pkg = Vec::new();
        SdbBuilder::push_bin(&mut pkg, TAG_EXE_ID, &guid_to_le_bytes(pkg_guid));
        SdbBuilder::push_list(&mut pkg, TAG_MSI_CUSTOM_ACTION, &ca);

        let mut db = Vec::new();
        SdbBuilder::push_dw(&mut db, TAG_NAME, s_dbname);
        SdbBuilder::push_bin(&mut db, TAG_DATABASE_ID, &guid_to_le_bytes(db_guid));
        let pkg_rel = SdbBuilder::push_list(&mut db, TAG_MSI_PACKAGE, &pkg);

        // Compute indexed offset: header(12) + TAG_INDEXES(6) + TAG_INDEX(6+28) + TAG_DATABASE(6)
        let mut idx_one = Vec::new();
        SdbBuilder::push_wd(&mut idx_one, TAG_INDEX_TAG, TAG_MSI_PACKAGE);
        SdbBuilder::push_wd(&mut idx_one, TAG_INDEX_KEY, TAG_EXE_ID);
        let dummy_bits = [0u8; 12];
        SdbBuilder::push_bin(&mut idx_one, TAG_INDEX_BITS, &dummy_bits);
        let mut idx_all = Vec::new();
        SdbBuilder::push_list(&mut idx_all, TAG_INDEX, &idx_one);
        let db_start = (12 + 6 + idx_all.len() + 6) as u32;

        let mut real_bits = [0u8; 12];
        real_bits[0..8].copy_from_slice(&guid_index_key(pkg_guid).to_le_bytes());
        real_bits[8..12].copy_from_slice(&(db_start + pkg_rel).to_le_bytes());
        idx_one.clear();
        SdbBuilder::push_wd(&mut idx_one, TAG_INDEX_TAG, TAG_MSI_PACKAGE);
        SdbBuilder::push_wd(&mut idx_one, TAG_INDEX_KEY, TAG_EXE_ID);
        SdbBuilder::push_bin(&mut idx_one, TAG_INDEX_BITS, &real_bits);
        idx_all.clear();
        SdbBuilder::push_list(&mut idx_all, TAG_INDEX, &idx_one);

        let sdb_bytes = b.finish(Some(&idx_all), &db);
        std::fs::write(dir.join("msi110.sdb"), &sdb_bytes).unwrap();

        unsafe {
            let sdb_w = to_wide_z(r"Q:\mp110-msi\msi110.sdb");
            assert_eq!(SdbRegisterDatabase(sdb_w.as_ptr(), 0), TRUE);
            let _ = SdbSetEntryFlags(&pkg_guid, 0);

            let ca_w = to_wide_z("runsetupca");
            let bad_ca_w = to_wide_z("NoSuchAction");

            // Negative checks
            assert_eq!(
                ApphelpFixMsiPackageExe(std::ptr::null(), &pkg_guid, ca_w.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(
                ApphelpFixMsiPackageExe(&db_guid, &missing_guid, ca_w.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(
                ApphelpFixMsiPackageExe(&db_guid, &pkg_guid, bad_ca_w.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()),
                FALSE
            );

            // Size query + unaligned buffer write
            let mut cch_raw = [0xAAu8; 8];
            let cch_ptr = cch_raw.as_mut_ptr().add(1).cast::<u32>();
            cch_ptr.write_unaligned(0);
            assert_eq!(
                ApphelpFixMsiPackageExe(&db_guid, &pkg_guid, ca_w.as_ptr(), std::ptr::null_mut(), cch_ptr),
                TRUE
            );
            let req = cch_ptr.read_unaligned();
            let expected = "__COMPAT_LAYER=!WINXPSP3 RUNASADMIN";
            assert_eq!(req as usize, expected.len() + 2);

            let mut out_raw = vec![0x55u8; (req as usize) * 2 + 4];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<u16>();
            cch_ptr.write_unaligned(req);
            assert_eq!(
                ApphelpFixMsiPackageExe(&db_guid, &pkg_guid, ca_w.as_ptr(), out_ptr, cch_ptr),
                TRUE
            );
            assert_eq!(cch_ptr.read_unaligned() as usize, expected.len() + 1);
            assert_eq!(out_raw[0], 0x55);
            assert_eq!(out_raw[1 + (req as usize) * 2], 0x55);
            let mut wide = vec![0u16; req as usize];
            std::ptr::copy_nonoverlapping(out_raw.as_ptr().add(1), wide.as_mut_ptr().cast(), (req as usize) * 2);
            assert_eq!(read_wide_z(wide.as_ptr(), wide.len()), expected);
            assert_eq!(wide[expected.len()], 0);
            assert_eq!(wide[expected.len() + 1], 0);

            // Disabled entry flag bit 0 blocks fix
            assert_eq!(SdbSetEntryFlags(&pkg_guid, 1), TRUE);
            assert_eq!(
                ApphelpFixMsiPackageExe(&db_guid, &pkg_guid, ca_w.as_ptr(), out_ptr, cch_ptr),
                FALSE
            );
            assert_eq!(SdbSetEntryFlags(&pkg_guid, 0), TRUE);
            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn msi_properties_create_appcompat_ntvdm_and_module_data_roundtrip() {
        let dir = std::env::temp_dir().join(format!("apphelp_mp110_main_{}", std::process::id()));
        let apppatch = dir.join("apppatch");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&apppatch).unwrap();
        let _m1 = crate::path::tests::scoped_mount_for_test(r"Q:\mp110-main", &dir);
        let _m2 = crate::path::tests::scoped_mount_for_test(r"C:\Windows\AppPatch", &apppatch);

        let pe_bytes = make_minimal_pe(IMAGE_FILE_MACHINE_AMD64, 4096);
        std::fs::write(dir.join("mod110.exe"), &pe_bytes).unwrap();
        std::fs::write(dir.join("dos110.exe"), b"MZ\x90\x00dos16stub").unwrap();
        std::fs::write(dir.join("blocked110.exe"), b"MZ\x90\x00blocked16").unwrap();

        let db_guid = guid("11000010-1234-5678-9abc-def012345678");
        let mod_guid = guid("11000011-1234-5678-9abc-def012345678");
        let dos_guid = guid("11000012-1234-5678-9abc-def012345678");
        let blk_guid = guid("11000013-1234-5678-9abc-def012345678");
        let inst_guid = guid("11000014-1234-5678-9abc-def012345678");

        let mut b = SdbBuilder::new();
        let s_dbname = b.add_str("Mp110SysMain");
        let s_layer_msi = b.add_str("MSI_LAYER_110");
        let s_layer_256 = b.add_str("256COLOR");
        let s_shimflags = b.add_str("SHIMFLAGS");
        let s_shimver = b.add_str("SHIMVERSIONNT");
        let s_shimsp = b.add_str("SHIMSERVICEPACKLEVEL");
        let s_flag_name = b.add_str("NTVDM_FLAG_110");
        let s_flag_cmd = b.add_str("/ntvdm-opt=110");
        let s_mod_name = b.add_str("mod110.exe");
        let s_data_ver = b.add_str("BuildTag");
        let s_data_str = b.add_str("Mp110Meta");
        let s_data_dw = b.add_str("BuildNum");
        let s_dos_name = b.add_str("dos110.exe");
        let s_mod16 = b.add_str("DOSMOD16");
        let s_blk_name = b.add_str("blocked110.exe");
        let s_inst_name = b.add_str("InstallerDetectionSetupLayer.exe");
        let s_app_name = b.add_str("Blocked 16-bit App");

        // Library with TAG_FLAG for NTVDM1/2/3
        let mut flag_def = Vec::new();
        SdbBuilder::push_dw(&mut flag_def, TAG_NAME, s_flag_name);
        SdbBuilder::push_qw(&mut flag_def, TAG_FLAGS_NTVDM1, 0x0000_0004_0000_0011u64);
        SdbBuilder::push_qw(&mut flag_def, TAG_FLAGS_NTVDM2, 0x0000_0008_0000_0022u64);
        SdbBuilder::push_qw(&mut flag_def, TAG_FLAGS_NTVDM3, 0x0000_0000_0000_0033u64);
        let mut lib = Vec::new();
        SdbBuilder::push_list(&mut lib, TAG_FLAG, &flag_def);

        // Layer MSI_LAYER_110 with SHIMFLAGS/SHIMVERSIONNT/SHIMSERVICEPACKLEVEL
        let mut d_flags = Vec::new();
        SdbBuilder::push_dw(&mut d_flags, TAG_NAME, s_shimflags);
        SdbBuilder::push_dw(&mut d_flags, TAG_VALUETYPE, REG_DWORD);
        SdbBuilder::push_dw(&mut d_flags, TAG_DATA_DWORD, 0x0000_00A5);
        let mut d_ver = Vec::new();
        SdbBuilder::push_dw(&mut d_ver, TAG_NAME, s_shimver);
        SdbBuilder::push_dw(&mut d_ver, TAG_VALUETYPE, REG_DWORD);
        SdbBuilder::push_dw(&mut d_ver, TAG_DATA_DWORD, 0x0000_01F5);
        let mut d_sp = Vec::new();
        SdbBuilder::push_dw(&mut d_sp, TAG_NAME, s_shimsp);
        SdbBuilder::push_dw(&mut d_sp, TAG_VALUETYPE, REG_DWORD);
        SdbBuilder::push_dw(&mut d_sp, TAG_DATA_DWORD, 3);
        let mut layer_msi = Vec::new();
        SdbBuilder::push_dw(&mut layer_msi, TAG_NAME, s_layer_msi);
        SdbBuilder::push_list(&mut layer_msi, TAG_DATA, &d_flags);
        SdbBuilder::push_list(&mut layer_msi, TAG_DATA, &d_ver);
        SdbBuilder::push_list(&mut layer_msi, TAG_DATA, &d_sp);

        // Layer 256COLOR
        let mut layer_256 = Vec::new();
        SdbBuilder::push_dw(&mut layer_256, TAG_NAME, s_layer_256);

        // EXE mod110.exe with TAG_DATA string + DWORD
        let mut dm_str = Vec::new();
        SdbBuilder::push_dw(&mut dm_str, TAG_NAME, s_data_ver);
        SdbBuilder::push_dw(&mut dm_str, TAG_VALUETYPE, REG_SZ);
        SdbBuilder::push_dw(&mut dm_str, TAG_DATA_STRING, s_data_str);
        let mut dm_dw = Vec::new();
        SdbBuilder::push_dw(&mut dm_dw, TAG_NAME, s_data_dw);
        SdbBuilder::push_dw(&mut dm_dw, TAG_VALUETYPE, REG_DWORD);
        SdbBuilder::push_dw(&mut dm_dw, TAG_DATA_DWORD, 0x1100_2233);
        let mut exe_mod = Vec::new();
        SdbBuilder::push_dw(&mut exe_mod, TAG_NAME, s_mod_name);
        SdbBuilder::push_dw(&mut exe_mod, TAG_SIZE, pe_bytes.len() as u32);
        SdbBuilder::push_bin(&mut exe_mod, TAG_EXE_ID, &guid_to_le_bytes(mod_guid));
        SdbBuilder::push_list(&mut exe_mod, TAG_DATA, &dm_str);
        SdbBuilder::push_list(&mut exe_mod, TAG_DATA, &dm_dw);

        // EXE dos110.exe with TAG_16BIT_MODULE_NAME, TAG_LAYER 256COLOR, TAG_FLAG_REF + TAG_COMMAND_LINE
        let mut lref_256 = Vec::new();
        SdbBuilder::push_dw(&mut lref_256, TAG_NAME, s_layer_256);
        let mut fref = Vec::new();
        SdbBuilder::push_dw(&mut fref, TAG_NAME, s_flag_name);
        SdbBuilder::push_dw(&mut fref, TAG_COMMAND_LINE, s_flag_cmd);
        let mut exe_dos = Vec::new();
        SdbBuilder::push_dw(&mut exe_dos, TAG_NAME, s_dos_name);
        SdbBuilder::push_dw(&mut exe_dos, TAG_16BIT_MODULE_NAME, s_mod16);
        SdbBuilder::push_bin(&mut exe_dos, TAG_EXE_ID, &guid_to_le_bytes(dos_guid));
        SdbBuilder::push_list(&mut exe_dos, TAG_LAYER, &lref_256);
        SdbBuilder::push_list(&mut exe_dos, TAG_FLAG_REF, &fref);

        // EXE blocked110.exe with TAG_APPHELP severity=2
        let mut ah = Vec::new();
        SdbBuilder::push_dw(&mut ah, TAG_PROBLEMSEVERITY, 2);
        SdbBuilder::push_dw(&mut ah, TAG_HTMLHELPID, 7001);
        let mut exe_blk = Vec::new();
        SdbBuilder::push_dw(&mut exe_blk, TAG_NAME, s_blk_name);
        SdbBuilder::push_dw(&mut exe_blk, TAG_APP_NAME, s_app_name);
        SdbBuilder::push_bin(&mut exe_blk, TAG_EXE_ID, &guid_to_le_bytes(blk_guid));
        SdbBuilder::push_list(&mut exe_blk, TAG_APPHELP, &ah);

        // EXE InstallerDetectionSetupLayer.exe for ApphelpCreateAppcompatData(flag 0x1)
        let mut lref_msi = Vec::new();
        SdbBuilder::push_dw(&mut lref_msi, TAG_NAME, s_layer_msi);
        let mut exe_inst = Vec::new();
        SdbBuilder::push_dw(&mut exe_inst, TAG_NAME, s_inst_name);
        SdbBuilder::push_bin(&mut exe_inst, TAG_EXE_ID, &guid_to_le_bytes(inst_guid));
        SdbBuilder::push_list(&mut exe_inst, TAG_LAYER, &lref_msi);

        let mut db = Vec::new();
        SdbBuilder::push_dw(&mut db, TAG_NAME, s_dbname);
        SdbBuilder::push_bin(&mut db, TAG_DATABASE_ID, &guid_to_le_bytes(db_guid));
        SdbBuilder::push_list(&mut db, TAG_LIBRARY, &lib);
        SdbBuilder::push_list(&mut db, TAG_LAYER, &layer_msi);
        SdbBuilder::push_list(&mut db, TAG_LAYER, &layer_256);
        let mod_rel = SdbBuilder::push_list(&mut db, TAG_EXE, &exe_mod);
        SdbBuilder::push_list(&mut db, TAG_EXE, &exe_dos);
        SdbBuilder::push_list(&mut db, TAG_EXE, &exe_blk);
        SdbBuilder::push_list(&mut db, TAG_EXE, &exe_inst);

        let sysmain = b.finish(None, &db);
        std::fs::write(apppatch.join("sysmain.sdb"), &sysmain).unwrap();
        let mod_tagid = (12 + 6) as u32 + mod_rel;

        unsafe {
            // 1. ApphelpGetMsiProperties (perm layers + negative validation)
            let msi_file_w = to_wide_z(r"Q:\mp110-main\pkg110.msi");
            let prod_w = to_wide_z("{11111111-1111-1111-1111-111111111111}");
            let pkg_w = to_wide_z("{22222222-2222-2222-2222-222222222222}");
            let layer_w = to_wide_z("~ MSI_LAYER_110");
            assert_eq!(SdbSetPermLayerKeys(msi_file_w.as_ptr(), layer_w.as_ptr(), FALSE), TRUE);

            let mut props_raw = [0xEEu8; MSI_PROPS_SIZE + 4];
            let props_ptr = props_raw.as_mut_ptr().add(1);
            // Invalid version/size fail
            assert_eq!(ApphelpGetMsiProperties(std::ptr::null_mut()), FALSE);
            props_ptr.cast::<u32>().write_unaligned(2);
            props_ptr.add(4).cast::<u32>().write_unaligned(MSI_PROPS_SIZE as u32);
            assert_eq!(ApphelpGetMsiProperties(props_ptr), FALSE);

            // Valid unaligned struct populates SHIMFLAGS / SHIMVERSIONNT(64) / SHIMSERVICEPACKLEVEL
            std::ptr::write_bytes(props_ptr, 0, MSI_PROPS_SIZE);
            props_ptr.cast::<u32>().write_unaligned(1);
            props_ptr.add(4).cast::<u32>().write_unaligned(MSI_PROPS_SIZE as u32);
            props_ptr.add(8).cast::<u64>().write_unaligned(prod_w.as_ptr() as u64);
            props_ptr.add(16).cast::<u64>().write_unaligned(pkg_w.as_ptr() as u64);
            props_ptr.add(24).cast::<u64>().write_unaligned(msi_file_w.as_ptr() as u64);
            assert_eq!(ApphelpGetMsiProperties(props_ptr), TRUE);
            assert_eq!(props_ptr.add(0x24).cast::<u32>().read_unaligned(), 0xA5);
            assert_eq!(props_ptr.add(0x28).cast::<u32>().read_unaligned(), 0x1F5);
            assert_eq!(props_ptr.add(0x2C).cast::<u32>().read_unaligned(), 0x1F5);
            assert_eq!(props_ptr.add(0x30).cast::<u32>().read_unaligned(), 3);
            let empty_w = to_wide_z("");
            let _ = SdbSetPermLayerKeys(msi_file_w.as_ptr(), empty_w.as_ptr(), FALSE);

            // 2. ApphelpCreateAppcompatData (flag 0x1 -> InstallerDetectionSetupLayer.exe + pack)
            let mut qr_ptr: *mut c_void = std::ptr::null_mut();
            let mut qr_sz = 0u32;
            let mut ac_ptr: *mut c_void = std::ptr::null_mut();
            let mut ac_sz = 0u32;
            // Invalid flags (0x10) leave outputs untouched
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x10,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(qr_ptr.is_null() && qr_sz == 0 && ac_ptr.is_null());

            // Positive flag 0x1 allocates SDBQUERYRESULT, adds exe + layer, packs ShimData
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert!(!ac_ptr.is_null() && ac_sz as usize == SHIMDATA_WIN7_SIZE);
            assert_eq!(SdbGetAppCompatDataSize(ac_ptr.cast()), SHIMDATA_WIN7_SIZE as u32);
            let exe_cnt = qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned();
            let lay_cnt = qr_ptr.cast::<u8>().add(0xAC).cast::<u32>().read_unaligned();
            assert_eq!(exe_cnt, 1);
            assert_eq!(lay_cnt, 1);

            // Test ApphelpGetMsiProperties via current process PEB.pShimData
            let peb = crate::teb::peb();
            let prev_shim = peb.add(PEB_SHIMDATA_OFFSET).cast::<usize>().read_unaligned();
            peb.add(PEB_SHIMDATA_OFFSET).cast::<usize>().write_unaligned(ac_ptr as usize);
            std::ptr::write_bytes(props_ptr, 0, MSI_PROPS_SIZE);
            props_ptr.cast::<u32>().write_unaligned(1);
            props_ptr.add(4).cast::<u32>().write_unaligned(MSI_PROPS_SIZE as u32);
            props_ptr.add(8).cast::<u64>().write_unaligned(prod_w.as_ptr() as u64);
            props_ptr.add(16).cast::<u64>().write_unaligned(pkg_w.as_ptr() as u64);
            props_ptr.add(0x20).cast::<u32>().write_unaligned(GetCurrentProcessId());
            assert_eq!(ApphelpGetMsiProperties(props_ptr), TRUE);
            peb.add(PEB_SHIMDATA_OFFSET).cast::<usize>().write_unaligned(prev_shim);
            assert_eq!(props_ptr.add(0x24).cast::<u32>().read_unaligned(), 0xA5);
            assert_eq!(props_ptr.add(0x28).cast::<u32>().read_unaligned(), 0x1F5);
            assert_eq!(props_ptr.add(0x30).cast::<u32>().read_unaligned(), 3);

            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, ac_ptr), TRUE);

            // 3. ApphelpQueryModuleData / ApphelpQueryModuleDataEx / ApphelpParseModuleData
            let mod_path_w = to_wide_z(r"Q:\mp110-main\mod110.exe");
            let data_dw_w = to_wide_z("BuildNum");
            let data_str_w = to_wide_z("BuildTag");
            let mut ty = 0u32;
            let mut dw_val = 0u32;
            let mut cb = 4u32;
            assert_eq!(
                ApphelpQueryModuleData(
                    mod_path_w.as_ptr(),
                    data_dw_w.as_ptr(),
                    &mut ty,
                    (&mut dw_val as *mut u32).cast(),
                    &mut cb
                ),
                TRUE
            );
            assert_eq!(ty, REG_DWORD);
            assert_eq!(cb, 4);
            assert_eq!(dw_val, 0x1100_2233);

            // Ex with mapped view + short-buffer size query
            let mut req_cb = 0u32;
            assert_eq!(
                ApphelpQueryModuleDataEx(
                    mod_path_w.as_ptr(),
                    pe_bytes.as_ptr().cast(),
                    pe_bytes.len(),
                    data_str_w.as_ptr(),
                    &mut ty,
                    std::ptr::null_mut(),
                    &mut req_cb
                ),
                FALSE
            );
            assert_eq!(req_cb as usize, ("Mp110Meta".len() + 1) * 2);
            let mut str_buf = vec![0u8; req_cb as usize];
            assert_eq!(
                ApphelpQueryModuleDataEx(
                    mod_path_w.as_ptr(),
                    pe_bytes.as_ptr().cast(),
                    pe_bytes.len(),
                    data_str_w.as_ptr(),
                    &mut ty,
                    str_buf.as_mut_ptr(),
                    &mut req_cb
                ),
                TRUE
            );
            assert_eq!(ty, REG_SZ);
            assert_eq!(read_wide_z(str_buf.as_ptr().cast(), 32), "Mp110Meta");

            // ParseModuleData using explicit SDBQUERYRESULT pointing to mod_tagid
            let mut qr_mod = [0u8; SDBQUERYRESULT_SIZE];
            qr_mod[0..4].copy_from_slice(&mod_tagid.to_le_bytes());
            qr_mod[0xA8..0xAC].copy_from_slice(&1u32.to_le_bytes());
            dw_val = 0;
            cb = 4;
            assert_eq!(
                ApphelpParseModuleData(
                    mod_path_w.as_ptr(),
                    std::ptr::null(),
                    0,
                    data_dw_w.as_ptr(),
                    &mut ty,
                    (&mut dw_val as *mut u32).cast(),
                    &mut cb,
                    qr_mod.as_ptr()
                ),
                TRUE
            );
            assert_eq!(dw_val, 0x1100_2233);

            // 4. ApphelpGetNTVDMInfo (flags, 256COLOR bit, packed FLAGINFO, hardblock)
            let dos_w = to_wide_z(r"\??\Q:\mp110-main\dos110.exe");
            let mod16_w = to_wide_z("DOSMOD16");
            let mut compat_buf = [0u16; MAX_COMPAT_LAYER_WCHARS];
            let mut ntvdm_flags = [0u8; NTVDM_FLAGS_SIZE];
            let mut ah_info = [0u8; APPHELP_INFO_SIZE];
            let mut out_hsdb: HANDLE = NULL;
            let mut out_qr = [0u8; SDBQUERYRESULT_SIZE];

            assert_eq!(
                ApphelpGetNTVDMInfo(
                    dos_w.as_ptr(),
                    mod16_w.as_ptr(),
                    std::ptr::null(),
                    compat_buf.as_mut_ptr(),
                    ntvdm_flags.as_mut_ptr(),
                    ah_info.as_mut_ptr(),
                    &mut out_hsdb,
                    out_qr.as_mut_ptr()
                ),
                TRUE
            );
            assert!(!out_hsdb.is_null());
            assert_eq!(read_wide_z(compat_buf.as_ptr(), compat_buf.len()), "256COLOR ");
            assert_eq!(le_u32(&ntvdm_flags, 0x00).unwrap(), 0x0000_0011);
            // 0x4 from TAG_FLAGS_NTVDM1 hi | 0x2 from 256COLOR layer
            assert_eq!(le_u32(&ntvdm_flags, 0x04).unwrap(), 0x0000_0006);
            assert_eq!(le_u32(&ntvdm_flags, 0x08).unwrap(), 0x0000_0022);
            assert_eq!(le_u32(&ntvdm_flags, 0x0C).unwrap(), 0x0000_0008);
            assert_eq!(le_u32(&ntvdm_flags, 0x10).unwrap(), 0x0000_0033);

            let flag_info_ptr = le_u64(&ntvdm_flags, 0x18).unwrap() as *mut u8;
            assert!(!flag_info_ptr.is_null());
            let mut cmd_ptr: LPCWSTR = std::ptr::null();
            assert_eq!(
                SdbQueryFlagInfo(flag_info_ptr, TAG_FLAGS_NTVDM1, 0x0000_0004_0000_0011u64, &mut cmd_ptr),
                TRUE
            );
            assert_eq!(read_wide_z(cmd_ptr, 64), "/ntvdm-opt=110");
            assert_eq!(SdbFreeFlagInfo(flag_info_ptr.cast()), TRUE);
            SdbReleaseDatabase(out_hsdb);

            // Hardblock severity=2 with entry flag 0x4 returns FALSE and sets ah_info+4 = 2
            assert_eq!(SdbSetEntryFlags(&blk_guid, 0x4), TRUE);
            let blk_w = to_wide_z(r"Q:\mp110-main\blocked110.exe");
            ah_info.fill(0);
            assert_eq!(
                ApphelpGetNTVDMInfo(
                    blk_w.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    ah_info.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                FALSE
            );
            assert_eq!(le_u32(&ah_info, 0x04).unwrap(), 2);
            assert_eq!(SdbSetEntryFlags(&blk_guid, 0), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_appcompat_data_ownership_overlaps_pack_failures_and_size_validation() {
        const MEM_COMMIT_RESERVE: u32 = 0x3000;
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;
        const PAGE_STRIDE: usize = 0x4000;

        let dir = std::env::temp_dir().join(format!("apphelp_mp110_ac_{}", std::process::id()));
        let apppatch = dir.join("apppatch");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&apppatch).unwrap();
        let _m = crate::path::tests::scoped_mount_for_test(r"C:\Windows\AppPatch", &apppatch);

        let db_guid = guid("11000020-1234-5678-9abc-def012345678");
        let inst_guid = guid("11000021-1234-5678-9abc-def012345678");
        let warp_guid = guid("11000022-1234-5678-9abc-def012345678");

        let mut b = SdbBuilder::new();
        let s_dbname = b.add_str("Mp110AcSysMain");
        let s_layer_a = b.add_str("MSI_LAYER_110");
        let s_layer_b = b.add_str("WARP_LAYER_110");
        let s_inst = b.add_str("InstallerDetectionSetupLayer.exe");
        let s_warp = b.add_str("DXGUseWarpRenderingEntry.exe");

        let mut layer_a = Vec::new();
        SdbBuilder::push_dw(&mut layer_a, TAG_NAME, s_layer_a);
        let mut layer_b = Vec::new();
        SdbBuilder::push_dw(&mut layer_b, TAG_NAME, s_layer_b);

        let mut lref_a = Vec::new();
        SdbBuilder::push_dw(&mut lref_a, TAG_NAME, s_layer_a);
        let mut exe_inst = Vec::new();
        SdbBuilder::push_dw(&mut exe_inst, TAG_NAME, s_inst);
        SdbBuilder::push_bin(&mut exe_inst, TAG_EXE_ID, &guid_to_le_bytes(inst_guid));
        SdbBuilder::push_list(&mut exe_inst, TAG_LAYER, &lref_a);

        let mut lref_b = Vec::new();
        SdbBuilder::push_dw(&mut lref_b, TAG_NAME, s_layer_b);
        let mut exe_warp = Vec::new();
        SdbBuilder::push_dw(&mut exe_warp, TAG_NAME, s_warp);
        SdbBuilder::push_bin(&mut exe_warp, TAG_EXE_ID, &guid_to_le_bytes(warp_guid));
        SdbBuilder::push_list(&mut exe_warp, TAG_LAYER, &lref_b);

        let mut db = Vec::new();
        SdbBuilder::push_dw(&mut db, TAG_NAME, s_dbname);
        SdbBuilder::push_bin(&mut db, TAG_DATABASE_ID, &guid_to_le_bytes(db_guid));
        SdbBuilder::push_list(&mut db, TAG_LAYER, &layer_a);
        SdbBuilder::push_list(&mut db, TAG_LAYER, &layer_b);
        let inst_rel = SdbBuilder::push_list(&mut db, TAG_EXE, &exe_inst);
        SdbBuilder::push_list(&mut db, TAG_EXE, &exe_warp);

        let sysmain = b.finish(None, &db);
        std::fs::write(apppatch.join("sysmain.sdb"), &sysmain).unwrap();
        let inst_tagid = (12 + 6) as u32 + inst_rel;

        unsafe {
            let mut qr_ptr: *mut c_void = std::ptr::null_mut();
            let mut qr_sz = 0u32;
            let mut ac_ptr: *mut c_void = std::ptr::null_mut();
            let mut ac_sz = 0u32;

            // 1. Retail unconditional TRUE on parameter / size mismatches (no allocation or writes)
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    std::ptr::null_mut(),
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    std::ptr::null_mut(),
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(qr_ptr.is_null() && qr_sz == 0 && ac_ptr.is_null() && ac_sz == 0);

            // Non-zero size with NULL qr_ptr -> rejected cleanly
            qr_sz = SDBQUERYRESULT_SIZE as u32;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(qr_ptr.is_null() && ac_ptr.is_null());

            // Caller-supplied qr buffer with wrong sizes (0, too small, too large)
            let mut caller_qr = [0x5Au8; SDBQUERYRESULT_SIZE];
            for bad_sz in [
                0u32,
                (SDBQUERYRESULT_SIZE - 4) as u32,
                (SDBQUERYRESULT_SIZE + 4) as u32,
            ] {
                qr_ptr = caller_qr.as_mut_ptr().cast();
                qr_sz = bad_sz;
                ac_ptr = std::ptr::null_mut();
                ac_sz = 0;
                assert_eq!(
                    ApphelpCreateAppcompatData(
                        IMAGE_FILE_MACHINE_I386,
                        0x1,
                        &mut qr_ptr,
                        &mut qr_sz,
                        &mut ac_ptr,
                        &mut ac_sz
                    ),
                    TRUE
                );
                assert_eq!(qr_ptr, caller_qr.as_mut_ptr().cast());
                assert_eq!(qr_sz, bad_sz);
                assert!(ac_ptr.is_null() && ac_sz == 0);
                assert!(caller_qr.iter().all(|&x| x == 0x5A));
            }

            // flags == 0 with NULL/0 allocates zeroed SDBQUERYRESULT owned by caller, no pack
            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0x1234;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert!(ac_ptr.is_null() && ac_sz == 0x1234);
            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);

            // 2. Read-only pages: allocation path rejects without leaking; flags == 0 packs from RO
            let ro_page = VirtualAlloc(
                std::ptr::null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ro_page.is_null());
            std::ptr::write_bytes(ro_page, 0, PAGE_STRIDE);
            // Slot @ +64/+80 points to pre-populated SDBQUERYRESULT @ +128
            let ro_qr_buf = ro_page.add(128);
            ro_qr_buf.cast::<u32>().write_unaligned(inst_tagid);
            ro_qr_buf.add(0xA8).cast::<u32>().write_unaligned(1);
            ro_page.add(64).cast::<*mut c_void>().write_unaligned(ro_qr_buf.cast());
            ro_page
                .add(80)
                .cast::<u32>()
                .write_unaligned(SDBQUERYRESULT_SIZE as u32);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            // RO zeroed slots cannot be written for allocation
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    ro_page.cast::<*mut c_void>(),
                    ro_page.add(16).cast::<u32>(),
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(ac_ptr.is_null() && ac_sz == 0);

            // RO slots + RO pre-populated SDBQUERYRESULT succeed when flags == 0 (no QR write)
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0,
                    ro_page.add(64).cast::<*mut c_void>(),
                    ro_page.add(80).cast::<u32>(),
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!ac_ptr.is_null() && ac_sz as usize == SHIMDATA_WIN7_SIZE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, ac_ptr), TRUE);

            // RO pre-populated SDBQUERYRESULT rejected when flags != 0 (requires writing QR)
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    ro_page.add(64).cast::<*mut c_void>(),
                    ro_page.add(80).cast::<u32>(),
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(ac_ptr.is_null() && ac_sz == 0);
            assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);

            // 3. Overlapping spans: reject cleanly without corruption or leaks
            // 3a. query_result_ptr overlaps query_result_size during allocation
            let mut ov_qr_slots = [0u8; 16];
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    ov_qr_slots.as_mut_ptr().cast::<*mut c_void>(),
                    ov_qr_slots.as_mut_ptr().add(4).cast::<u32>(),
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(ov_qr_slots.iter().all(|&x| x == 0));
            assert!(ac_ptr.is_null() && ac_sz == 0);

            // 3b. query_result_ptr slot lives inside caller-supplied qr buffer
            let mut self_qr = [0u8; SDBQUERYRESULT_SIZE];
            let self_qr_ptr_slot = self_qr.as_mut_ptr().add(16).cast::<*mut c_void>();
            self_qr_ptr_slot.write_unaligned(self_qr.as_mut_ptr().cast());
            let mut self_qr_sz = SDBQUERYRESULT_SIZE as u32;
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    self_qr_ptr_slot,
                    &mut self_qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(ac_ptr.is_null() && ac_sz == 0);
            assert_eq!(le_u32(&self_qr, 0xA8).unwrap(), 0);

            // 3c. appcompat_data_ptr overlaps appcompat_data_size -> QR populated, pack skipped
            let mut ov_ac_slots = [0xCCu8; 16];
            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    ov_ac_slots.as_mut_ptr().cast::<*mut c_void>(),
                    ov_ac_slots.as_mut_ptr().add(4).cast::<u32>()
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert_eq!(qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned(), 1);
            assert!(ov_ac_slots.iter().all(|&x| x == 0xCC));
            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);

            // 3d. appcompat_data_ptr aliases query_result_ptr -> QR allocation not overwritten/leaked
            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            ac_sz = 0x5555;
            let aliased_ptr: *mut *mut c_void = &mut qr_ptr;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    aliased_ptr,
                    &mut qr_sz,
                    aliased_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert_eq!(qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned(), 1);
            assert_eq!(ac_sz, 0x5555);
            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);

            // 3e. appcompat_data_size overlaps caller-supplied qr buffer -> pack skipped safely
            let mut ov_buf = [0u8; SDBQUERYRESULT_SIZE];
            qr_ptr = ov_buf.as_mut_ptr().cast();
            qr_sz = SDBQUERYRESULT_SIZE as u32;
            ac_ptr = std::ptr::null_mut();
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    ov_buf.as_mut_ptr().add(0xB0).cast::<u32>()
                ),
                TRUE
            );
            assert_eq!(le_u32(&ov_buf, 0xA8).unwrap(), 1);
            assert_eq!(&ov_buf[0xB0..0xC0], &guid_to_le_bytes(inst_guid)[..]);
            assert!(ac_ptr.is_null());

            // 4. Output allocation ownership: fresh alloc, in-place reuse, and invalid reuse
            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            ac_ptr = std::ptr::null_mut();
            ac_sz = 0xDEAD_BEEF; // ignored when *ac_ptr == NULL (retail SdbPackAppCompatData)
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert!(!ac_ptr.is_null() && ac_sz as usize == SHIMDATA_WIN7_SIZE);
            let orig_ac_ptr = ac_ptr;

            // Second call with flag 0x2 updates caller's existing ac_ptr IN PLACE (no leak)
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x2,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert_eq!(ac_ptr, orig_ac_ptr);
            assert_eq!(ac_sz as usize, SHIMDATA_WIN7_SIZE);
            assert_eq!(qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned(), 2);
            assert_eq!(qr_ptr.cast::<u8>().add(0xAC).cast::<u32>().read_unaligned(), 2);
            assert_eq!(
                ac_ptr.cast::<u8>().add(528 + 0xA8).cast::<u32>().read_unaligned(),
                2
            );
            assert_eq!(
                ac_ptr.cast::<u8>().add(528 + 0xAC).cast::<u32>().read_unaligned(),
                2
            );
            assert_eq!(
                read_wide_z(ac_ptr.cast::<u16>(), 260),
                r"C:\Windows\system32\apphelp.dll"
            );
            assert_eq!(
                read_wide_z(ac_ptr.cast::<u8>().add(984).cast::<u16>(), 256),
                "MSI_LAYER_110 WARP_LAYER_110"
            );

            // Existing ac_ptr with wrong *ac_sz fails pack cleanly without overwriting pointer/buf
            let mut snapshot = [0u8; SHIMDATA_WIN7_SIZE];
            std::ptr::copy_nonoverlapping(ac_ptr.cast::<u8>(), snapshot.as_mut_ptr(), SHIMDATA_WIN7_SIZE);
            for bad_ac_sz in [
                (SHIMDATA_WIN7_SIZE - 4) as u32,
                (SHIMDATA_WIN7_SIZE + 4) as u32,
            ] {
                ac_sz = bad_ac_sz;
                assert_eq!(
                    ApphelpCreateAppcompatData(
                        IMAGE_FILE_MACHINE_I386,
                        0,
                        &mut qr_ptr,
                        &mut qr_sz,
                        &mut ac_ptr,
                        &mut ac_sz
                    ),
                    TRUE
                );
                assert_eq!(ac_ptr, orig_ac_ptr);
                assert_eq!(ac_sz, bad_ac_sz);
                let mut cur = [0u8; SHIMDATA_WIN7_SIZE];
                std::ptr::copy_nonoverlapping(ac_ptr.cast::<u8>(), cur.as_mut_ptr(), SHIMDATA_WIN7_SIZE);
                assert_eq!(&cur[..], &snapshot[..]);
            }

            // Existing ac_ptr with corrupt magic fails pack cleanly without mutating Query
            ac_sz = SHIMDATA_WIN7_SIZE as u32;
            ac_ptr.cast::<u8>().add(524).cast::<u32>().write_unaligned(0x1234_5678);
            ac_ptr.cast::<u8>().add(528 + 0xA8).cast::<u32>().write_unaligned(99);
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert_eq!(ac_ptr, orig_ac_ptr);
            assert_eq!(
                ac_ptr.cast::<u8>().add(528 + 0xA8).cast::<u32>().read_unaligned(),
                99
            );
            // Restore valid magic and verify dwFlags & 0x2 clears szModule[0..520] in place
            ac_ptr.cast::<u8>().add(524).cast::<u32>().write_unaligned(SHIMDATA_MAGIC);
            let cur_flags = qr_ptr.cast::<u8>().add(0xC0).cast::<u32>().read_unaligned();
            qr_ptr.cast::<u8>().add(0xC0).cast::<u32>().write_unaligned(cur_flags | 0x2);
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    &mut ac_sz
                ),
                TRUE
            );
            assert_eq!(ac_ptr, orig_ac_ptr);
            assert_eq!(SdbGetAppCompatDataSize(ac_ptr.cast()), SHIMDATA_WIN7_SIZE as u32);
            let mut mod_head = [0xFFu8; 520];
            std::ptr::copy_nonoverlapping(ac_ptr.cast::<u8>(), mod_head.as_mut_ptr(), 520);
            assert!(mod_head.iter().all(|&x| x == 0));
            assert_eq!(
                ac_ptr.cast::<u8>().add(528 + 0xA8).cast::<u32>().read_unaligned(),
                2
            );

            // Existing ac_ptr overlapping caller qr buffer -> pack rejected safely
            let mut combined = [0u8; SHIMDATA_WIN7_SIZE];
            combined[520..524].copy_from_slice(&(SHIMDATA_WIN7_SIZE as u32).to_le_bytes());
            combined[524..528].copy_from_slice(&SHIMDATA_MAGIC.to_le_bytes());
            combined[64..68].copy_from_slice(&inst_tagid.to_le_bytes());
            combined[64 + 0xA8..64 + 0xAC].copy_from_slice(&1u32.to_le_bytes());
            let mut ov_qr_p: *mut c_void = combined.as_mut_ptr().add(64).cast();
            let mut ov_qr_s = SDBQUERYRESULT_SIZE as u32;
            let mut ov_ac_p: *mut c_void = combined.as_mut_ptr().cast();
            let mut ov_ac_s = SHIMDATA_WIN7_SIZE as u32;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0,
                    &mut ov_qr_p,
                    &mut ov_qr_s,
                    &mut ov_ac_p,
                    &mut ov_ac_s
                ),
                TRUE
            );
            assert_eq!(le_u32(&combined, 528 + 0xA8).unwrap(), 0);

            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, ac_ptr), TRUE);

            // 5. Pack failures (NULL appcompat_data_ptr or NULL appcompat_data_size)
            // still preserve caller ownership of freshly allocated QR and leave valid slots untouched
            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            ac_sz = 0xCAFE_BABE;
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    std::ptr::null_mut(),
                    &mut ac_sz
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert_eq!(qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned(), 1);
            assert_eq!(ac_sz, 0xCAFE_BABE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);

            qr_ptr = std::ptr::null_mut();
            qr_sz = 0;
            ac_ptr = std::ptr::null_mut();
            assert_eq!(
                ApphelpCreateAppcompatData(
                    IMAGE_FILE_MACHINE_I386,
                    0x1,
                    &mut qr_ptr,
                    &mut qr_sz,
                    &mut ac_ptr,
                    std::ptr::null_mut()
                ),
                TRUE
            );
            assert!(!qr_ptr.is_null() && qr_sz as usize == SDBQUERYRESULT_SIZE);
            assert_eq!(qr_ptr.cast::<u8>().add(0xA8).cast::<u32>().read_unaligned(), 1);
            assert!(ac_ptr.is_null());
            assert_eq!(HeapFree(GetProcessHeap(), 0, qr_ptr), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
