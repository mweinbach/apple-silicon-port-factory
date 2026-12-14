//! Remaining `apphelp.dll` `Sdb*` database index, local database, resolution,
//! query, MSI index/transform, and local matching helpers.
//!
//! ABI and behavioral contracts corroborated from Windows SDK / ReactOS AppHelp
//! headers and read-only static inspection of the x64 Windows `apphelp.dll`
//! reference image:
//! - Local DB & context lifecycle: `SdbInitDatabaseEx` (`0x37af0`),
//!   `SdbSetImageType` (`0x4a880`), `SdbOpenLocalDatabase` (`0x4a670`),
//!   `SdbCloseLocalDatabase` (`0x34ad0`), `SdbGetLocalPDB` (`0x43170`).
//! - Database resolution & enumeration: `SdbResolveDatabase` (`0x4de70`,
//!   standard GUID table `0x822f0`), `SdbOpenDbFromGuid` (`0x45fe0`),
//!   `SdbGetNthUserSdb` (`0x1d5e0`, descending timestamp sort `0x4ee30`).
//! - Layer, query, upgrade, context, env & DLL path helpers:
//!   `SdbAddLayerTagRefToQuery` (`0x29e00`), `SdbGetNamedLayer` (`0x43190`,
//!   prefix strip `0x14ed8`), `SdbBuildCompatEnvVariables` (`0x48640`, 7-arg
//!   Win64 ABI), `SdbGetDllPath` (`0x4a560`, allowlist `0x5da00`),
//!   `SdbQueryBlockUpgrade` (`0x436c0`), `SdbQueryReinstallUpgrade` (`0x44010`),
//!   `SdbQueryContext` (`0x43740`).
//! - Local name & executable matching: `SdbQueryName` (`0x523f0`, `TAG_LOOKUP`
//!   `0x7017` indexed + linear search), `SdbGetDatabaseMatch` (`0x4f500`).
//! - MSI package index & transform lookup: `SdbFindFirstMsiPackage` (`0x34b90`,
//!   `FIND_INFO` 72 bytes, GUID index key = `u64_lo ^ u64_hi` from `0x34730`),
//!   `SdbFindFirstMsiPackage_Str` (`0x34af0`), `SdbFindNextMsiPackage`
//!   (`0x4b9d0`), `SdbGetMsiPackageInformation` (`0x4baf0`, 52-byte struct),
//!   `SdbEnumMsiTransforms` (`0x4b1e0`), `SdbReadMsiTransformInfo` (`0x4bca0`,
//!   16-byte struct), `SdbCreateMsiTransformFile` (`0x4b080`).

use super::*;
use crate::advapi32::{RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW};
use crate::com::guid;
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile, SetFilePointerEx, WriteFile};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::threads::CloseHandle;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;

const HID_NO_DATABASE: u32 = 0x0000_0004;
const LOCAL_TAGREF_MASK: u32 = 0x1000_0000;
const TAGREF_INDEX_MASK: u32 = 0xF000_0000;
const TAGREF_OFFSET_MASK: u32 = 0x0FFF_FFFF;

const SDBQUERYRESULT_SIZE: usize = 456;
const SDB_MAX_EXES: usize = 16;
const SDB_MAX_LAYERS: usize = 8;
const MSI_FIND_INFO_SIZE: usize = 72;
const MSI_PACKAGE_INFO_SIZE: usize = 52;
const MSI_TRANSFORM_INFO_SIZE: usize = 16;

const ERROR_INTERNAL_DB_CORRUPTION: u32 = 1358;
const MAX_IMAGE_MATCH_BYTES: usize = 64 * 1024 * 1024;
const MAX_USER_SDB_VALUES: u32 = 4096;

const TAG_MERGE_REMOVE: u16 = 0x1018;
const TAG_MSI_TRANSFORM_TAGID: u16 = 0x401B;
const TAG_CONTEXT_TAGID: u16 = 0x4030;
const TAG_MSI_TRANSFORM_FILE: u16 = 0x601F;
const TAG_MSI_CUSTOM_ACTION: u16 = 0x7014;
const TAG_LOOKUP: u16 = 0x7017;
const TAG_CONTEXT: u16 = 0x7018;
const TAG_CONTEXT_REF: u16 = 0x7019;
const TAG_REINSTALL_UPGRADE: u16 = 0x7027;
const TAG_BLOCK_UPGRADE: u16 = 0x7029;
const TAG_QUIRK_REF: u16 = 0x702C;
const TAG_MSI_WILDCARD_PACKAGE: u16 = 0x7061;

const INSTALLED_SDB_KEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\InstalledSDB";
const CUSTOM_SDB_KEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Custom";

/// Standard system and merge database GUID table (`apphelp.dll` `.data` `0x822f0`).
const STANDARD_DBS: [(Guid, u32, &str); 6] = [
    (
        guid("11111111-1111-1111-1111-111111111111"),
        SDB_DATABASE_MAIN_SHIM,
        r"C:\Windows\AppPatch\sysmain.sdb",
    ),
    (
        guid("d8ff6d16-6a3a-468a-8b44-01714ddc49ea"),
        SDB_DATABASE_MAIN_MSI,
        r"C:\Windows\AppPatch\msimain.sdb",
    ),
    (
        guid("f9ab2228-3312-4a73-b6f9-936d70e112ef"),
        SDB_DATABASE_MAIN_DRIVERS,
        r"C:\Windows\AppPatch\drvmain.sdb",
    ),
    (
        guid("dfc40035-55cf-45cf-a141-de121277558f"),
        SDB_DATABASE_MAIN_SHIM,
        r"C:\Windows\AppPatch\MergeSdbFilesSource\sysMerge.sdb",
    ),
    (
        guid("f66fc057-75ec-4557-b80c-ce8bd6a57236"),
        SDB_DATABASE_MAIN_MSI,
        r"C:\Windows\AppPatch\MergeSdbFilesSource\msiMerge.sdb",
    ),
    (
        guid("eddcd396-6c20-4aae-a5af-a742a7cb2410"),
        SDB_DATABASE_MAIN_DRIVERS,
        r"C:\Windows\AppPatch\MergeSdbFilesSource\drvMerge.sdb",
    ),
];

/// Fallback GUID written into `MSI_PACKAGE_INFO.guidPackageID` for
/// `TAG_MSI_WILDCARD_PACKAGE` entries without `TAG_MSI_PACKAGE_ID` (`0x69e70`).
const MSI_WILDCARD_GUID: Guid = guid("ffffffff-ffff-ffff-ffff-ffffffff7061");

/// Built-in allowlisted shim DLL names (`apphelp.dll` `.rdata` `0x5da00`).
const ALLOWED_SHIM_DLLS: [&str; 17] = [
    "AcGenral.dll",
    "AcLayers.dll",
    "AcRes.dll",
    "AcSpecfc.dll",
    "AcWinRT.dll",
    "acwow64.dll",
    "AcXtrnal.dll",
    "KeyboardFilterShim.dll",
    "MasterShim.dll",
    "depdetct",
    "uacdetct",
    "luadgmgt.dll",
    "luapriv.dll",
    "EMET.dll",
    "EMET64.dll",
    "LogExts.dll",
    "LogShim.dll",
];

// ---------------------------------------------------------------------------
fn format_guid_braced(g: Guid) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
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

fn guid_to_bytes(g: Guid) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&g.d1.to_le_bytes());
    out[4..6].copy_from_slice(&g.d2.to_le_bytes());
    out[6..8].copy_from_slice(&g.d3.to_le_bytes());
    out[8..16].copy_from_slice(&g.d4);
    out
}

/// 64-bit GUID index key per `SdbFindFirstGUIDIndexedTag` (`0x3478c`: `lo ^ hi`).
fn guid_index_key(g: Guid) -> u64 {
    let raw = guid_to_bytes(g);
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

fn find_index_bytes<'a>(db: &'a PdbData, target: u16, key: u16) -> Option<(u32, u32, &'a [u8])> {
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
                    let flags = db
                        .find_child(cur, TAG_INDEX_FLAGS)
                        .map_or(0, |f| db.read_dword(f, 0));
                    return Some((cur, flags, db.bytes.get(off..off + len)?));
                }
            }
        }
        cur = db.next_child(indexes, cur);
    }
    None
}

/// Resolves a `TAGREF` belonging to either the `HSDB`'s main PDB (`0x0...`) or
/// its open local PDB (`0x1000_0000 | tagid`).
pub(super) fn resolve_tagref_any(
    app: &ApphelpState,
    hsdb: HANDLE,
    tagref: u32,
) -> Option<(usize, u32, u32)> {
    if hsdb.is_null() {
        return None;
    }
    let hsdb_key = hsdb as usize;
    let ctx = app.hsdbs.get(&hsdb_key)?;
    let prefix = tagref & TAGREF_INDEX_MASK;
    let tagid = tagref & TAGREF_OFFSET_MASK;
    let pdb_key = match prefix {
        0 => ctx.main_pdb,
        LOCAL_TAGREF_MASK => {
            let local = ctx.local_pdb;
            if local == 0 {
                return None;
            }
            local
        }
        _ => return None,
    };
    let db = app.pdbs.get(&pdb_key)?;
    db.contains_record(tagid).then_some((pdb_key, tagid, prefix))
}

fn find_library_item_in_pdb(
    db: &PdbData,
    ref_tagid: u32,
    name_tag: u16,
    link_tag: u16,
    item_tag: u16,
) -> Option<u32> {
    if let Some(tid_field) = db.find_child(ref_tagid, link_tag) {
        let target = db.read_dword(tid_field, TAGID_NULL);
        if target != TAGID_NULL && db.contains_record(target) && db.tag_at(target) == item_tag {
            return Some(target);
        }
    }
    let wanted_name = db
        .find_child(ref_tagid, name_tag)
        .and_then(|t| db.read_string(t))?;
    let root = db.find_child(TAGID_ROOT, TAG_DATABASE)?;
    let lib = db.find_child(root, TAG_LIBRARY)?;
    let found = db.named_tag(lib, item_tag, TAG_NAME, &wanted_name);
    (found != TAGID_NULL && db.contains_record(found)).then_some(found)
}

/// Case-insensitive DOS wildcard matching (`*` and `?`).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn path_basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn path_dirname(path: &str) -> Option<&str> {
    path.rfind(['\\', '/']).map(|idx| &path[..idx])
}

/// Maps PE `IMAGE_FILE_MACHINE_*` (or `PROCESSOR_ARCHITECTURE_*`) to `TAG_OS_PLATFORM` bitmask.
fn image_type_to_os_platform_bit(image_type: u16) -> Option<u32> {
    match image_type {
        0 | 0x7FFF => None,
        0x014C => Some(0x01), // IMAGE_FILE_MACHINE_I386 -> RUNTIME_PLATFORM_I386
        0x0200 => Some(0x02), // IMAGE_FILE_MACHINE_IA64
        0x8664 => Some(0x04), // IMAGE_FILE_MACHINE_AMD64 -> RUNTIME_PLATFORM_AMD64
        0x01C4 => Some(0x08), // IMAGE_FILE_MACHINE_ARMNT
        0xAA64 => Some(0x10), // IMAGE_FILE_MACHINE_ARM64
        _ => None,
    }
}

fn read_guid_tag_in_pdb(db: &PdbData, tagid: u32) -> Option<Guid> {
    if (db.tag_at(tagid) & TAG_TYPE_MASK) != TAG_TYPE_BINARY {
        return None;
    }
    let (off, len, _) = db.record_bounds(tagid)?;
    if len != 16 {
        return None;
    }
    guid_from_slice(db.bytes.get(off..off + 16)?)
}

fn db_guid_of(db: &PdbData) -> Option<Guid> {
    let root = db.find_child(TAGID_ROOT, TAG_DATABASE)?;
    let id = db.find_child(root, TAG_DATABASE_ID)?;
    read_guid_tag_in_pdb(db, id)
}

fn parse_guid_text(text: &str) -> Option<Guid> {
    let trimmed = text.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let p3 = u16::from_str_radix(parts[3], 16).ok()?;
    let p4 = u64::from_str_radix(parts[4], 16).ok()?;
    Some(Guid::new(
        d1,
        d2,
        d3,
        [
            (p3 >> 8) as u8,
            p3 as u8,
            (p4 >> 40) as u8,
            (p4 >> 32) as u8,
            (p4 >> 24) as u8,
            (p4 >> 16) as u8,
            (p4 >> 8) as u8,
            p4 as u8,
        ],
    ))
}

unsafe fn query_reg_dword_hklm(subkey: &str, value_name: &str) -> Option<u32> {
    let mut key: HANDLE = NULL;
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        to_wide_z(subkey).as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut len = 4u32;
    let qrc = RegQueryValueExW(
        key,
        to_wide_z(value_name).as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(key);
    if qrc == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

unsafe fn query_reg_sz_hklm(subkey: &str, value_name: &str) -> Option<String> {
    let mut key: HANDLE = NULL;
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        to_wide_z(subkey).as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let wname = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut len = 0u32;
    let probe = RegQueryValueExW(
        key,
        wname.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        std::ptr::null_mut(),
        &mut len,
    );
    if probe != ERROR_SUCCESS || ty != REG_SZ || len < 2 || len > 65536 {
        RegCloseKey(key);
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let qrc = RegQueryValueExW(
        key,
        wname.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(key);
    if qrc != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    let units: Vec<u16> = buf[..(len as usize).min(buf.len())]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

unsafe fn hklm_key_exists(subkey: &str) -> bool {
    let mut key: HANDLE = NULL;
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        to_wide_z(subkey).as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    );
    if rc == ERROR_SUCCESS {
        RegCloseKey(key);
        true
    } else {
        false
    }
}

fn sdb_file_checksum(bytes: &[u8], total_size: u64) -> u32 {
    if bytes.len() < 4 {
        return 0;
    }
    let window = if total_size >= 0x1000 {
        let start = if total_size < 0x1200 {
            (total_size as usize).saturating_sub(0x1000)
        } else {
            0x200
        };
        let end = start.saturating_add(0x1000).min(bytes.len());
        bytes.get(start..end).unwrap_or(&[])
    } else {
        bytes
    };
    let mut checks = 0u32;
    for chunk in window.chunks_exact(4) {
        let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        checks = checks.wrapping_add(word).rotate_right(1);
    }
    checks
}

#[derive(Default)]
struct MatchAttrs {
    size: Option<u32>,
    checksum: Option<u32>,
    module_type: Option<u32>,
    pe_checksum: Option<u32>,
    linker_version: Option<u32>,
    link_date: Option<u32>,
    bin_file_version: Option<u64>,
    bin_product_version: Option<u64>,
}

impl MatchAttrs {
    fn from_bytes(bytes: &[u8], total_size: u64) -> Self {
        let mut out = Self::default();
        if let Ok(sz) = u32::try_from(total_size) {
            out.size = Some(sz);
        }
        if total_size > 0 {
            out.checksum = Some(sdb_file_checksum(bytes, total_size));
        }
        if bytes.starts_with(b"MZ") {
            let mut is_pe = false;
            if let Some(pe) = le_u32(bytes, 0x3C).map(|v| v as usize) {
                if pe >= 64 && bytes.get(pe..pe + 4) == Some(b"PE\0\0") {
                    if let Some(opt_sz) = le_u16(bytes, pe + 20).map(|v| v as usize) {
                        if let Some(hdr) = bytes.get(pe + 24..pe + 24 + opt_sz) {
                            if matches!(le_u16(hdr, 0), Some(0x10B | 0x20B)) {
                                is_pe = true;
                                out.module_type = Some(3);
                                out.pe_checksum = le_u32(hdr, 64);
                                if let (Some(maj), Some(min)) = (le_u16(hdr, 44), le_u16(hdr, 46)) {
                                    out.linker_version = Some(((maj as u32) << 16) | (min as u32));
                                }
                                out.link_date = le_u32(bytes, pe + 8);
                            }
                        }
                    }
                } else if let Some(sig) = bytes.get(pe..pe + 2) {
                    if sig == b"NE" || sig == b"LE" {
                        out.module_type = Some(2);
                        is_pe = true;
                    }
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

unsafe fn read_handle_match_attrs(file_handle: HANDLE) -> Option<MatchAttrs> {
    let mut size = 0i64;
    if GetFileSizeEx(file_handle, &mut size) == FALSE || size < 0 {
        return None;
    }
    let mut saved_pos = 0i64;
    let have_pos = SetFilePointerEx(file_handle, 0, &mut saved_pos, 1) != FALSE;
    if SetFilePointerEx(file_handle, 0, std::ptr::null_mut(), 0) == FALSE {
        return None;
    }
    let read_len = (size as usize).min(65536);
    let mut buf = vec![0u8; read_len];
    let mut got = 0u32;
    let ok = read_len == 0
        || (ReadFile(
            file_handle,
            buf.as_mut_ptr().cast(),
            read_len as u32,
            &mut got,
            std::ptr::null_mut(),
        ) != FALSE
            && got as usize == read_len);
    if have_pos {
        let _ = SetFilePointerEx(file_handle, saved_pos, std::ptr::null_mut(), 0);
    }
    ok.then(|| MatchAttrs::from_bytes(&buf, size as u64))
}

// ---------------------------------------------------------------------------
// 1. Local Database & Context Lifecycle Helpers
// ---------------------------------------------------------------------------

/// Initializes an `HSDB` database context with an explicit target `wImageType`
/// (`apphelp.dll` RVA `0x37af0`).
pub unsafe extern "win64" fn SdbInitDatabaseEx(
    flags: u32,
    path: LPCWSTR,
    image_type: u16,
) -> HANDLE {
    let pdb = if (flags & HID_NO_DATABASE) != 0 {
        PdbData::empty()
    } else if path.is_null() {
        if (flags & HID_DATABASE_FULLPATH) != 0 {
            set_last_error(ERROR_INVALID_PARAMETER);
            return NULL;
        }
        PdbData::empty()
    } else {
        let Ok(win_path) = read_terminated_text(path as usize, true, 32768) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return NULL;
        };
        let ptype = if (flags & HID_DOS_PATHS) != 0 { 0 } else { 1 };
        match read_sdb(&win_path, ptype) {
            Ok(database) => database,
            Err(code) => {
                set_last_error(code);
                return NULL;
            }
        }
    };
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

/// Sets the target PE machine / image type on an open `HSDB` (`apphelp.dll` RVA `0x4a880`).
pub unsafe extern "win64" fn SdbSetImageType(hsdb: HANDLE, image_type: u16) {
    if hsdb.is_null() {
        return;
    }
    let hsdb_key = hsdb as usize;
    let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ctx) = app.hsdbs.get_mut(&hsdb_key) {
        ctx.image_type = image_type;
    }
}

/// Opens a local `.sdb` file into the `HSDB`'s local database slot (`0x10000000`),
/// closing any previously open local database first (`apphelp.dll` RVA `0x4a670`).
pub unsafe extern "win64" fn SdbOpenLocalDatabase(hsdb: HANDLE, path: LPCWSTR) -> BOOL {
    if hsdb.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Ok(win_path) = read_terminated_text(path as usize, true, 32768) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if win_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let pdb = match read_sdb(&win_path, 0) {
        Ok(db) => db,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let hsdb_key = hsdb as usize;
    let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = app.hsdbs.get_mut(&hsdb_key) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let new_pdb = alloc_handle();
    let prev = std::mem::replace(&mut ctx.local_pdb, new_pdb);
    app.pdbs.remove(&prev);
    app.pdbs.insert(new_pdb, pdb);
    TRUE
}

/// Closes the local database currently attached to `HSDB` (`apphelp.dll` RVA `0x34ad0`).
/// Returns `TRUE` if a local database was open and closed, `FALSE` otherwise.
pub unsafe extern "win64" fn SdbCloseLocalDatabase(hsdb: HANDLE) -> BOOL {
    if hsdb.is_null() {
        return FALSE;
    }
    let hsdb_key = hsdb as usize;
    let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = app.hsdbs.get_mut(&hsdb_key) else {
        return FALSE;
    };
    let old_pdb = std::mem::take(&mut entry.local_pdb);
    BOOL::from(app.pdbs.remove(&old_pdb).is_some())
}

/// Returns the `PDB` handle of the local database attached to `HSDB`, or `NULL`
/// (`apphelp.dll` RVA `0x43170`).
pub unsafe extern "win64" fn SdbGetLocalPDB(hsdb: HANDLE) -> HANDLE {
    if hsdb.is_null() {
        return NULL;
    }
    let hsdb_key = hsdb as usize;
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    app.hsdbs
        .get(&hsdb_key)
        .filter(|e| e.local_pdb != 0 && app.pdbs.contains_key(&e.local_pdb))
        .map_or(NULL, |e| e.local_pdb as HANDLE)
}

// ---------------------------------------------------------------------------
// 2. Database Resolution, GUID Opening & User SDB Enumeration
// ---------------------------------------------------------------------------

/// Resolves a standard or guest-registered custom SDB `GUID` to its database
/// type and guest path (`apphelp.dll` RVA `0x4de70`).
/// Returns the character count written (excluding NUL), or `0` on failure.
pub unsafe extern "win64" fn SdbResolveDatabase(
    _hsdb: HANDLE,
    guid_ptr: *const Guid,
    db_type_out: *mut u32,
    path_out: LPWSTR,
    cch_size: u32,
) -> u32 {
    if path_out.is_null()
        || cch_size == 0
        || guid_ptr.is_null()
        || inaccessible(guid_ptr as usize, 16, false).is_some()
        || (!db_type_out.is_null() && inaccessible(db_type_out as usize, 4, true).is_some())
    {
        return 0;
    }
    let Some(path_bytes) = (cch_size as usize).checked_mul(2) else {
        return 0;
    };
    if inaccessible(path_out as usize, path_bytes, true).is_some() {
        return 0;
    }
    path_out.write_unaligned(0);

    let g = guid_ptr.read_unaligned();
    for &(std_guid, std_type, std_path) in &STANDARD_DBS {
        if g == std_guid {
            if !db_type_out.is_null() {
                db_type_out.write_unaligned(std_type);
            }
            let units: Vec<u16> = std_path.encode_utf16().collect();
            if units.len() + 1 > cch_size as usize {
                return 0;
            }
            write_wide_z(path_out, cch_size as usize, std_path);
            return units.len() as u32;
        }
    }

    let guid_str = format_guid_braced(g);
    let subkey = format!(r"{INSTALLED_SDB_KEY}\{guid_str}");
    if !hklm_key_exists(&subkey) {
        return 0;
    }
    if !db_type_out.is_null() {
        let Some(raw_type) = query_reg_dword_hklm(&subkey, "DatabaseType") else {
            db_type_out.write_unaligned(0);
            return 0;
        };
        // Retail clears bit 31 (`btrl $0x1f` at `0x4e150`) for custom registered SDBs.
        db_type_out.write_unaligned(raw_type & 0x7FFF_FFFF);
    }
    let resolved = query_reg_sz_hklm(&subkey, "DatabasePath")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| format!(r"C:\Windows\AppPatch\CustomSDB\{guid_str}.sdb"));
    let units: Vec<u16> = resolved.encode_utf16().collect();
    if units.len() + 1 > cch_size as usize {
        return 0;
    }
    write_wide_z(path_out, cch_size as usize, &resolved);
    units.len() as u32
}

/// Opens an `HSDB` and `PDB` for a database identified by `GUID`
/// (`apphelp.dll` RVA `0x45fe0`).
pub unsafe extern "win64" fn SdbOpenDbFromGuid(
    guid_ptr: *const Guid,
    image_type: u16,
    phsdb: *mut HANDLE,
    ppdb: *mut HANDLE,
) -> BOOL {
    if guid_ptr.is_null()
        || phsdb.is_null()
        || ppdb.is_null()
        || inaccessible(guid_ptr as usize, 16, false).is_some()
        || inaccessible(phsdb as usize, 8, true).is_some()
        || inaccessible(ppdb as usize, 8, true).is_some()
    {
        return FALSE;
    }
    phsdb.write_unaligned(NULL);
    ppdb.write_unaligned(NULL);

    let hsdb = SdbInitDatabaseEx(HID_NO_DATABASE, std::ptr::null(), image_type);
    if hsdb.is_null() {
        return FALSE;
    }
    phsdb.write_unaligned(hsdb);

    let mut path_buf = [0u16; 260];
    let mut db_type = 0u32;
    let cch = SdbResolveDatabase(
        hsdb,
        guid_ptr,
        &mut db_type,
        path_buf.as_mut_ptr(),
        path_buf.len() as u32,
    );
    if cch == 0 || (cch as usize) >= path_buf.len() {
        return FALSE;
    }
    if SdbOpenLocalDatabase(hsdb, path_buf.as_ptr()) == FALSE {
        return FALSE;
    }
    let pdb = SdbGetLocalPDB(hsdb);
    if pdb.is_null() {
        return FALSE;
    }
    ppdb.write_unaligned(pdb);
    TRUE
}

/// Enumerates custom/user SDB GUIDs registered for an executable or layer in
/// `HKLM\...\AppCompatFlags\Custom[\Layers]\<name>`, sorted by descending
/// timestamp (`apphelp.dll` RVA `0x1d5e0`).
pub unsafe extern "win64" fn SdbGetNthUserSdb(
    hsdb: HANDLE,
    name: LPCWSTR,
    is_layer: BOOL,
    index_inout: *mut u32,
    guid_out: *mut Guid,
) -> BOOL {
    if hsdb.is_null()
        || index_inout.is_null()
        || guid_out.is_null()
        || inaccessible(index_inout as usize, 4, false).is_some()
        || inaccessible(index_inout as usize, 4, true).is_some()
        || inaccessible(guid_out as usize, 16, true).is_some()
    {
        return FALSE;
    }
    let Ok(entry_name) = read_terminated_text(name as usize, true, 1024) else {
        return FALSE;
    };
    if entry_name.is_empty() {
        return FALSE;
    }
    let hsdb_key = hsdb as usize;
    {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        if !app.hsdbs.contains_key(&hsdb_key) {
            return FALSE;
        }
    }

    let idx = index_inout.read_unaligned();
    let cache_key = (is_layer != 0, entry_name.to_ascii_lowercase());

    if idx == 0 {
        let subkey = if is_layer != 0 {
            format!(r"{CUSTOM_SDB_KEY}\Layers\{entry_name}")
        } else {
            format!(r"{CUSTOM_SDB_KEY}\{entry_name}")
        };
        let mut hkey: HANDLE = NULL;
        let rc = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            to_wide_z(&subkey).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if rc != ERROR_SUCCESS {
            return FALSE;
        }
        let mut items: Vec<(u64, Guid)> = Vec::new();
        let mut val_idx = 0u32;
        while val_idx < MAX_USER_SDB_VALUES {
            let mut name_buf = [0u16; 260];
            let mut name_cch = name_buf.len() as u32;
            let mut ty = 0u32;
            let mut data_buf = [0u8; 512];
            let mut data_cb = data_buf.len() as u32;
            let erc = RegEnumValueW(
                hkey,
                val_idx,
                name_buf.as_mut_ptr(),
                &mut name_cch,
                std::ptr::null_mut(),
                &mut ty,
                data_buf.as_mut_ptr(),
                &mut data_cb,
            );
            if erc == ERROR_NO_MORE_ITEMS {
                break;
            }
            val_idx += 1;
            if erc != ERROR_SUCCESS {
                continue;
            }
            let vname = String::from_utf16_lossy(&name_buf[..(name_cch as usize).min(name_buf.len())]);
            let Some((prefix, _)) = vname.split_once('.') else {
                continue;
            };
            let Some(g) = parse_guid_text(prefix) else {
                continue;
            };
            let ts = match ty {
                REG_QWORD if data_cb >= 8 => {
                    u64::from_le_bytes(data_buf[0..8].try_into().unwrap())
                }
                REG_BINARY => {
                    if data_cb >= 8 {
                        u64::from_le_bytes(data_buf[0..8].try_into().unwrap())
                    } else {
                        0
                    }
                }
                REG_SZ => {
                    let units: Vec<u16> = data_buf[..(data_cb as usize).min(data_buf.len())]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&u| u != 0)
                        .collect();
                    let s = String::from_utf16_lossy(&units);
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        0
                    } else if let Some(hex) = trimmed
                        .strip_prefix("0x")
                        .or_else(|| trimmed.strip_prefix("0X"))
                    {
                        u64::from_str_radix(hex, 16).unwrap_or(0)
                    } else {
                        trimmed.parse::<u64>().unwrap_or(0)
                    }
                }
                _ => continue,
            };
            items.push((ts, g));
        }
        RegCloseKey(hkey);

        // Sort descending by timestamp (matches retail comparator at `0x4ee30`).
        items.sort_by(|a, b| b.0.cmp(&a.0));
        let guids: Vec<Guid> = items.into_iter().map(|(_, g)| g).collect();
        let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get_mut(&hsdb_key) else { return FALSE };
        if ctx.user_sdbs.len() >= 128 && !ctx.user_sdbs.contains_key(&cache_key) {
            set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        ctx.user_sdbs.insert(cache_key.clone(), guids);
    }
    let found = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        app.hsdbs
            .get(&hsdb_key)
            .and_then(|e| e.user_sdbs.get(&cache_key))
            .and_then(|list| list.get(idx as usize).copied())
    };
    let Some(g) = found else {
        return FALSE;
    };
    guid_out.write_unaligned(g);
    index_inout.write_unaligned(idx.wrapping_add(1));
    TRUE
}

// ---------------------------------------------------------------------------
// 3. Layer, Query, Upgrade, Context, Environment & DLL Path Helpers
// ---------------------------------------------------------------------------

/// Looks up a named `TAG_LAYER` in `HSDB` and adds its `TAGREF` to
/// `pQueryResult->atrLayers` (deduplicating existing entries and updating
/// `dwLayerCount` and `dwFlags`; `apphelp.dll` RVA `0x29e00`).
pub unsafe extern "win64" fn SdbAddLayerTagRefToQuery(
    hsdb: HANDLE,
    query_result: *mut u8,
    layer_name: LPCWSTR,
) -> BOOL {
    if hsdb.is_null()
        || query_result.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, true).is_some()
    {
        return FALSE;
    }
    let Ok(name) = read_terminated_text(layer_name as usize, true, 4096) else {
        return FALSE;
    };
    if name.is_empty() {
        return FALSE;
    }

    let (tr_layer, extra_flags) = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            return FALSE;
        };
        let Some(db) = app.pdbs.get(&ctx.main_pdb) else {
            return FALSE;
        };
        let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
            return FALSE;
        };
        let ti_layer = db.named_tag(root, TAG_LAYER, TAG_NAME, &name);
        if ti_layer == TAGID_NULL
            || (ti_layer & TAGREF_INDEX_MASK) != 0
            || !db.contains_record(ti_layer)
            || db.find_child(ti_layer, TAG_MERGE_REMOVE).is_some()
        {
            return FALSE;
        }
        let mut flags = 0x1u32;
        if db.find_child(ti_layer, TAG_CONTEXT_REF).is_some() {
            flags |= 0x80;
        }
        if db.find_child(ti_layer, TAG_QUIRK_REF).is_some() {
            flags |= 0x400;
        }
        (ti_layer, flags)
    };

    let mut raw = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, raw.as_mut_ptr(), SDBQUERYRESULT_SIZE);

    for slot in 0..SDB_MAX_LAYERS {
        let off = 0x80 + slot * 4;
        let existing = le_u32(&raw, off).unwrap();
        if existing == tr_layer {
            return TRUE;
        }
        if existing == 0 {
            raw[off..off + 4].copy_from_slice(&tr_layer.to_le_bytes());
            let count = le_u32(&raw, 0xAC).unwrap().saturating_add(1);
            raw[0xAC..0xB0].copy_from_slice(&count.to_le_bytes());
            let mut qflags = le_u32(&raw, 0xC0).unwrap() | extra_flags;
            if le_u32(&raw, 0xA4).unwrap() != 0 {
                qflags |= 0x20;
            }
            raw[0xC0..0xC4].copy_from_slice(&qflags.to_le_bytes());
            std::ptr::copy_nonoverlapping(raw.as_ptr(), query_result, SDBQUERYRESULT_SIZE);
            return TRUE;
        }
    }
    FALSE
}

/// Resolves a layer reference `TAGREF` (e.g. a `TAG_LAYER` reference inside a
/// `TAG_EXE` carrying `TAG_NAME`, optionally prefixed with layer modifiers
/// `!#$~^@`) to the canonical `TAG_LAYER` `TAGREF` in `HSDB`
/// (`apphelp.dll` RVA `0x43190`).
pub unsafe extern "win64" fn SdbGetNamedLayer(hsdb: HANDLE, tr_layer_ref: u32) -> u32 {
    if hsdb.is_null() || tr_layer_ref == TAGID_NULL {
        return TAGID_NULL;
    }
    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((src_pdb_key, src_tagid, src_prefix)) =
        resolve_tagref_any(&app, hsdb, tr_layer_ref)
    else {
        return TAGID_NULL;
    };
    let Some(src_db) = app.pdbs.get(&src_pdb_key) else {
        return TAGID_NULL;
    };
    let Some(raw_name) = src_db
        .find_child(src_tagid, TAG_NAME)
        .and_then(|t| src_db.read_string(t))
    else {
        return TAGID_NULL;
    };
    // Strip leading whitespace and layer prefix characters `!#$~^@ \t` (`0x14ed8`).
    let clean_name = raw_name.trim_start_matches(['!', '#', '$', '~', '^', '@', ' ', '\t']);
    if clean_name.is_empty() {
        return TAGID_NULL;
    }

    // Search the owning DB first when non-main, then main DB.
    if src_prefix != 0 {
        if let Some(root) = src_db.find_child(TAGID_ROOT, TAG_DATABASE) {
            let found = src_db.named_tag(root, TAG_LAYER, TAG_NAME, clean_name);
            if found != TAGID_NULL && (found & TAGREF_INDEX_MASK) == 0 {
                return src_prefix | found;
            }
        }
    }
    let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
        return TAGID_NULL;
    };
    let Some(main_db) = app.pdbs.get(&ctx.main_pdb) else {
        return TAGID_NULL;
    };
    let Some(root) = main_db.find_child(TAGID_ROOT, TAG_DATABASE) else {
        return TAGID_NULL;
    };
    let found = main_db.named_tag(root, TAG_LAYER, TAG_NAME, clean_name);
    if found == TAGID_NULL || (found & TAGREF_INDEX_MASK) != 0 || !main_db.contains_record(found) {
        return TAGID_NULL;
    }
    found
}

/// Formats `__COMPAT_LAYER=<flags><layer1> <layer2>...\0\0` from `pQueryResult`
/// and optionally counts `TAG_SHIM_REF` children across all layers.
/// Exact 7-parameter Win64 ABI verified at `apphelp.dll` RVA `0x48640`:
/// `(HSDB, PSDBQUERYRESULT, DWORD dwFlags, usize unused, LPWSTR pszEnv, DWORD cchEnv, LPDWORD pcShims)`.
pub unsafe extern "win64" fn SdbBuildCompatEnvVariables(
    hsdb: HANDLE,
    query_result: *const u8,
    flags: u32,
    _unused: usize,
    env_out: LPWSTR,
    cch_env: u32,
    shim_count_out: *mut u32,
) -> u32 {
    if !env_out.is_null() && cch_env > 0 {
        if inaccessible(env_out as usize, 2, true).is_some() {
            return 0;
        }
        env_out.write_unaligned(0);
    }
    if !shim_count_out.is_null() {
        if inaccessible(shim_count_out as usize, 4, true).is_some() {
            return 0;
        }
        shim_count_out.write_unaligned(0);
    }
    if hsdb.is_null()
        || query_result.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
    {
        return 0;
    }

    let mut raw = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, raw.as_mut_ptr(), SDBQUERYRESULT_SIZE);

    let mut layers = String::new();
    if (flags & 1) == 0 {
        layers.push('!');
    }
    if (flags & 2) != 0 {
        layers.push('#');
    }

    let mut named_count = 0u32;
    let mut total_shims = 0u32;
    for slot in 0..SDB_MAX_LAYERS {
        let tr = le_u32(&raw, 0x80 + slot * 4).unwrap();
        if tr == 0 {
            break;
        }
        let name_ptr = SdbGetLayerName(hsdb, tr);
        if !name_ptr.is_null() {
            if let Ok(name) = read_terminated_text(name_ptr as usize, true, 260) {
                if named_count > 0 {
                    layers.push(' ');
                }
                layers.push_str(&name);
                named_count += 1;
            }
        }
        if !shim_count_out.is_null() {
            let mut sr = SdbFindFirstTagRef(hsdb, tr, TAG_SHIM_REF);
            while sr != TAGID_NULL {
                total_shims = total_shims.saturating_add(1);
                sr = SdbFindNextTagRef(hsdb, tr, sr);
            }
            shim_count_out.write_unaligned(total_shims);
        }
    }

    let layer_units: Vec<u16> = layers.encode_utf16().collect();
    if layer_units.len() >= 260 {
        return 0;
    }
    // `"__COMPAT_LAYER="` (15) + layers + embedded NUL (`%c` = 0) + trailing NUL = len + 17.
    let required = (layer_units.len() + 17) as u32;
    if env_out.is_null() || cch_env < required {
        return required;
    }
    let Some(out_bytes) = (required as usize).checked_mul(2) else {
        return 0;
    };
    if inaccessible(env_out as usize, out_bytes, true).is_some() {
        return 0;
    }
    let mut full: Vec<u16> = "__COMPAT_LAYER=".encode_utf16().collect();
    full.extend_from_slice(&layer_units);
    full.push(0);
    full.push(0);
    for (i, &unit) in full.iter().enumerate() {
        env_out.add(i).write_unaligned(unit);
    }
    // Retail returns `cch_env - cchRemaining` from `StringCchPrintfExW` = `layer_units.len() + 16`.
    (layer_units.len() + 16) as u32
}

/// Resolves the shim DLL filename from a `TAG_SHIM_REF` (`apphelp.dll` RVA `0x4a560`).
pub unsafe extern "win64" fn SdbGetDllPath(
    hsdb: HANDLE,
    tr_shim_ref: u32,
    dll_path_out: LPWSTR,
    cch_dll_path: u32,
) -> BOOL {
    if hsdb.is_null()
        || tr_shim_ref == TAGID_NULL
        || dll_path_out.is_null()
        || cch_dll_path == 0
    {
        return FALSE;
    }
    let Some(out_bytes) = (cch_dll_path as usize).checked_mul(2) else {
        return FALSE;
    };
    if inaccessible(dll_path_out as usize, out_bytes, true).is_some() {
        return FALSE;
    }
    dll_path_out.write_unaligned(0);

    let dll_name = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some((pdb_key, ref_tagid, _)) = resolve_tagref_any(&app, hsdb, tr_shim_ref)
        else {
            return FALSE;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return FALSE;
        };
        let Some(ti_shim) =
            find_library_item_in_pdb(db, ref_tagid, TAG_NAME, TAG_SHIM_TAGID, TAG_SHIM)
        else {
            return FALSE;
        };
        let Some(ti_dll) = db.find_child(ti_shim, TAG_DLLFILE) else {
            return FALSE;
        };
        let Some(name) = db.read_string(ti_dll) else {
            return FALSE;
        };
        name
    };

    let is_internal = dll_name.eq_ignore_ascii_case("INTERNAL");
    let is_allowed = is_internal
        || ALLOWED_SHIM_DLLS
            .iter()
            .any(|&allowed| dll_name.eq_ignore_ascii_case(allowed));
    if !is_allowed {
        return FALSE;
    }
    let needed = dll_name.encode_utf16().count() + 1;
    if (cch_dll_path as usize) < needed {
        return FALSE;
    }
    write_wide_z(dll_path_out, cch_dll_path as usize, &dll_name);
    TRUE
}

unsafe fn query_upgrade_tag(
    hsdb: HANDLE,
    query_result: *const u8,
    result_out: *mut BOOL,
    upgrade_tag: u16,
) -> BOOL {
    if result_out.is_null() || inaccessible(result_out as usize, 4, true).is_some() {
        return FALSE;
    }
    result_out.write_unaligned(FALSE);
    if hsdb.is_null()
        || query_result.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
    {
        return FALSE;
    }
    let mut raw = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, raw.as_mut_ptr(), SDBQUERYRESULT_SIZE);
    let exe_count = (le_u32(&raw, 0xA8).unwrap() as usize).min(SDB_MAX_EXES);
    for i in 0..exe_count {
        let tr_exe = le_u32(&raw, i * 4).unwrap();
        if tr_exe != TAGID_NULL && SdbFindFirstTagRef(hsdb, tr_exe, upgrade_tag) != TAGID_NULL {
            result_out.write_unaligned(TRUE);
            break;
        }
    }
    TRUE
}

/// Checks whether any matched EXE in `pQueryResult` carries `TAG_BLOCK_UPGRADE`
/// (`0x7029`; `apphelp.dll` RVA `0x436c0`).
pub unsafe extern "win64" fn SdbQueryBlockUpgrade(
    hsdb: HANDLE,
    query_result: *const u8,
    block_upgrade_out: *mut BOOL,
) -> BOOL {
    query_upgrade_tag(hsdb, query_result, block_upgrade_out, TAG_BLOCK_UPGRADE)
}

/// Checks whether any matched EXE in `pQueryResult` carries
/// `TAG_REINSTALL_UPGRADE` (`0x7027`; `apphelp.dll` RVA `0x44010`).
pub unsafe extern "win64" fn SdbQueryReinstallUpgrade(
    hsdb: HANDLE,
    query_result: *const u8,
    reinstall_upgrade_out: *mut BOOL,
) -> BOOL {
    query_upgrade_tag(hsdb, query_result, reinstall_upgrade_out, TAG_REINSTALL_UPGRADE)
}

/// Collects GUIDs from `TAG_CONTEXT` records referenced by `TAG_CONTEXT_REF`
/// children on all matched EXEs and layers in `pQueryResult`
/// (`apphelp.dll` RVA `0x43740`).
pub unsafe extern "win64" fn SdbQueryContext(
    hsdb: HANDLE,
    query_result: *const u8,
    tag: u16,
    guids_out: *mut Guid,
    count_inout: *mut u32,
) -> BOOL {
    if hsdb.is_null()
        || query_result.is_null()
        || count_inout.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
        || inaccessible(count_inout as usize, 4, false).is_some()
        || inaccessible(count_inout as usize, 4, true).is_some()
    {
        return FALSE;
    }

    let mut raw = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, raw.as_mut_ptr(), SDBQUERYRESULT_SIZE);
    let exe_count = (le_u32(&raw, 0xA8).unwrap() as usize).min(SDB_MAX_EXES);
    let layer_count = (le_u32(&raw, 0xAC).unwrap() as usize).min(SDB_MAX_LAYERS);
    let capacity = if guids_out.is_null() {
        0
    } else {
        count_inout.read_unaligned() as usize
    };

    let mut targets = Vec::with_capacity(exe_count + layer_count);
    for i in 0..exe_count {
        targets.push(le_u32(&raw, i * 4).unwrap());
    }
    for i in 0..layer_count {
        targets.push(le_u32(&raw, 0x80 + i * 4).unwrap());
    }

    let mut collected = Vec::new();
    {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        for tr_owner in targets {
            if tr_owner == TAGID_NULL {
                continue;
            }
            let Some((pdb_key, owner_id, _)) = resolve_tagref_any(&app, hsdb, tr_owner)
            else {
                continue;
            };
            let Some(db) = app.pdbs.get(&pdb_key) else {
                continue;
            };
            let mut cur = db.first_child(owner_id);
            while cur != TAGID_NULL {
                if db.tag_at(cur) == TAG_CONTEXT_REF {
                    if let Some(ti_ctx) = find_library_item_in_pdb(
                        db,
                        cur,
                        TAG_NAME,
                        TAG_CONTEXT_TAGID,
                        TAG_CONTEXT,
                    ) {
                        if let Some(ti_val) = db.find_child(ti_ctx, tag) {
                            let g = read_guid_tag_in_pdb(db, ti_val).unwrap_or(Guid::ZERO);
                            if !guids_out.is_null() && collected.len() >= capacity {
                                return FALSE;
                            }
                            collected.push(g);
                        }
                    }
                }
                cur = db.next_child(owner_id, cur);
            }
        }
    }

    if !guids_out.is_null() && !collected.is_empty() {
        let Some(bytes_needed) = collected.len().checked_mul(16) else {
            return FALSE;
        };
        if inaccessible(guids_out as usize, bytes_needed, true).is_some() {
            return FALSE;
        }
        for (i, &g) in collected.iter().enumerate() {
            guids_out.add(i).write_unaligned(g);
        }
    }
    count_inout.write_unaligned(collected.len() as u32);
    TRUE
}

// ---------------------------------------------------------------------------
// 4. Local Name & Executable Matching Helpers
// ---------------------------------------------------------------------------

/// Searches `HSDB` for `TAG_LOOKUP` (`0x7017`) entries matching `pszName`
/// (using the `(TAG_LOOKUP, TAG_NAME)` string index when present, else linear
/// scan with wildcard support) and populates `pQueryResult` (`apphelp.dll` RVA `0x523f0`).
pub unsafe extern "win64" fn SdbQueryName(
    hsdb: HANDLE,
    name: LPCWSTR,
    query_result: *mut u8,
) -> BOOL {
    if hsdb.is_null()
        || query_result.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, true).is_some()
    {
        return FALSE;
    }
    let Ok(wanted) = read_terminated_text(name as usize, true, 4096) else {
        return FALSE;
    };
    let mut raw = [0u8; SDBQUERYRESULT_SIZE];

    let matches: Vec<(u32, Option<Guid>)>;
    let db_guid: Option<Guid>;
    {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            return FALSE;
        };
        let Some(db) = app.pdbs.get(&ctx.main_pdb) else {
            return FALSE;
        };
        db_guid = db_guid_of(db);
        let mut found = Vec::new();
        let wanted_lower = wanted.to_lowercase();

        if let Some((_, _, idx_bytes)) = find_index_bytes(db, TAG_LOOKUP, TAG_NAME) {
            if let Some(key_hash) = string_index_key(&wanted) {
                for chunk in idx_bytes.chunks_exact(12) {
                    if found.len() >= SDB_MAX_EXES {
                        break;
                    }
                    let h = le_u64(chunk, 0).unwrap();
                    if h != key_hash {
                        continue;
                    }
                    let id = le_u32(chunk, 8).unwrap();
                    if (id & TAGREF_INDEX_MASK) != 0
                        || db.tag_at(id) != TAG_LOOKUP
                        || !db.contains_record(id)
                        || found.iter().any(|&(e, _)| e == id)
                    {
                        continue;
                    }
                    if db
                        .find_child(id, TAG_NAME)
                        .and_then(|t| db.read_string(t))
                        .is_some_and(|s| s.to_lowercase() == wanted_lower)
                    {
                        let exe_id = db
                            .find_child(id, TAG_EXE_ID)
                            .and_then(|t| read_guid_tag_in_pdb(db, t));
                        found.push((id, exe_id));
                    }
                }
            }
        } else if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
            let mut cur = db.first_child(root);
            while cur != TAGID_NULL && found.len() < SDB_MAX_EXES {
                if db.tag_at(cur) == TAG_LOOKUP && (cur & TAGREF_INDEX_MASK) == 0 {
                    if db
                        .find_child(cur, TAG_NAME)
                        .and_then(|t| db.read_string(t))
                        .is_some_and(|pat| wildcard_match(&pat, &wanted))
                    {
                        let exe_id = db
                            .find_child(cur, TAG_EXE_ID)
                            .and_then(|t| read_guid_tag_in_pdb(db, t));
                        found.push((cur, exe_id));
                    }
                }
                cur = db.next_child(root, cur);
            }
        }
        matches = found;
    }

    for (i, &(tr, exe_guid)) in matches.iter().enumerate() {
        raw[i * 4..i * 4 + 4].copy_from_slice(&tr.to_le_bytes());
        if i == 0 {
            if let Some(g) = exe_guid {
                raw[0xB0..0xC0].copy_from_slice(&guid_to_bytes(g));
            }
        }
    }
    raw[0xA8..0xAC].copy_from_slice(&(matches.len() as u32).to_le_bytes());
    if !matches.is_empty() {
        if let Some(g) = db_guid {
            raw[0xC8..0xD8].copy_from_slice(&guid_to_bytes(g));
        }
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), query_result, SDBQUERYRESULT_SIZE);
    TRUE
}

/// Matches an executable (by path, optional open guest `HANDLE`, or mapped
/// guest image view) against `TAG_EXE` entries in `HSDB` and returns the
/// matching `TAGREF`, or `0` if none matches (`apphelp.dll` RVA `0x4f500`).
pub unsafe extern "win64" fn SdbGetDatabaseMatch(
    hsdb: HANDLE,
    path: LPCWSTR,
    file_handle: HANDLE,
    image_buf: *const u8,
    image_size: usize,
) -> u32 {
    if hsdb.is_null() {
        return TAGID_NULL;
    }
    let Ok(win_path) = read_terminated_text(path as usize, true, 32768) else {
        return TAGID_NULL;
    };
    if win_path.is_empty() {
        return TAGID_NULL;
    }
    let base_name = path_basename(&win_path);
    if base_name.is_empty() {
        return TAGID_NULL;
    }

    // Collect file attributes from (1) explicit guest image view, (2) open guest
    // handle, or (3) guest VFS file at `win_path`.
    let file_attrs = if !image_buf.is_null() && image_size > 0 {
        if image_size > MAX_IMAGE_MATCH_BYTES {
            return TAGID_NULL;
        }
        let sample_len = image_size.min(65536);
        if inaccessible(image_buf as usize, sample_len, false).is_some() {
            return TAGID_NULL;
        }
        let mut buf = vec![0u8; sample_len];
        std::ptr::copy_nonoverlapping(image_buf, buf.as_mut_ptr(), sample_len);
        Some(MatchAttrs::from_bytes(&buf, image_size as u64))
    } else if !file_handle.is_null() && file_handle != INVALID_HANDLE_VALUE {
        read_handle_match_attrs(file_handle)
    } else {
        super::file::collect_file_attributes(&win_path)
            .ok()
            .map(|fa| MatchAttrs::from_file_attributes(&fa))
    };

    let os_platform_bit = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        if !app.hsdbs.contains_key(&(hsdb as usize)) {
            return TAGID_NULL;
        }
        app.hsdbs
            .get(&(hsdb as usize))
            .and_then(|e| image_type_to_os_platform_bit(e.image_type))
    };

    // Snapshot candidate `TAG_EXE` checks so sibling `TAG_MATCHING_FILE` VFS
    // reads never happen while holding `apphelp_state`.
    struct MatchingFileReq {
        sibling_name: String,
        size: Option<u32>,
        checksum: Option<u32>,
        module_type: Option<u32>,
        pe_checksum: Option<u32>,
    }
    struct ExeCandidate {
        tagid: u32,
        matching_files: Vec<MatchingFileReq>,
    }

    let candidates: Vec<ExeCandidate> = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            return TAGID_NULL;
        };
        let Some(db) = app.pdbs.get(&ctx.main_pdb) else {
            return TAGID_NULL;
        };
        let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
            return TAGID_NULL;
        };
        let base_lower = base_name.to_lowercase();
        let mut ordered_ids: Vec<u32> = Vec::new();

        if let Some((_, _, idx_bytes)) = find_index_bytes(db, TAG_EXE, TAG_NAME) {
            if let Some(key_hash) = string_index_key(base_name) {
                for chunk in idx_bytes.chunks_exact(12) {
                    if le_u64(chunk, 0).unwrap() != key_hash {
                        continue;
                    }
                    let id = le_u32(chunk, 8).unwrap();
                    if (id & TAGREF_INDEX_MASK) == 0
                        && db.tag_at(id) == TAG_EXE
                        && db.contains_record(id)
                        && !ordered_ids.contains(&id)
                    {
                        ordered_ids.push(id);
                    }
                }
            }
        }
        // Scan all `TAG_EXE` under `TAG_DATABASE` (covers unindexed DBs and wildcards).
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
            if !name_ok && !wc_ok {
                continue;
            }
            let attrs_ref = file_attrs.as_ref();
            let default_attrs = MatchAttrs::default();
            if !attrs_ref
                .unwrap_or(&default_attrs)
                .satisfies_node(db, exe_id, os_platform_bit)
            {
                continue;
            }

            let mut mf_reqs = Vec::new();
            let mut mf = db.first_child(exe_id);
            while mf != TAGID_NULL {
                if db.tag_at(mf) == TAG_MATCHING_FILE {
                    if let Some(sib) = db
                        .find_child(mf, TAG_NAME)
                        .and_then(|t| db.read_string(t))
                    {
                        mf_reqs.push(MatchingFileReq {
                            sibling_name: sib,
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
            out.push(ExeCandidate {
                tagid: exe_id,
                matching_files: mf_reqs,
            });
            if out.len() >= SDB_MAX_EXES {
                break;
            }
        }
        out
    };

    let parent_dir = path_dirname(&win_path);
    let mut matched = Vec::new();
    'cand: for cand in candidates {
        for req in &cand.matching_files {
            let check_attrs = if req.sibling_name == "*" {
                match &file_attrs {
                    Some(a) => a,
                    None => continue 'cand,
                }
            } else {
                let Some(dir) = parent_dir else {
                    continue 'cand;
                };
                let sib_path = format!(r"{dir}\{}", req.sibling_name);
                let Ok(fa) = super::file::collect_file_attributes(&sib_path) else {
                    continue 'cand;
                };
                let sib_attrs = MatchAttrs::from_file_attributes(&fa);
                if req.size.is_some() && sib_attrs.size != req.size {
                    continue 'cand;
                }
                if req.checksum.is_some() && sib_attrs.checksum != req.checksum {
                    continue 'cand;
                }
                if req.module_type.is_some() && sib_attrs.module_type != req.module_type {
                    continue 'cand;
                }
                if req.pe_checksum.is_some() && sib_attrs.pe_checksum != req.pe_checksum {
                    continue 'cand;
                }
                continue;
            };
            if req.size.is_some() && check_attrs.size != req.size {
                continue 'cand;
            }
            if req.checksum.is_some() && check_attrs.checksum != req.checksum {
                continue 'cand;
            }
            if req.module_type.is_some() && check_attrs.module_type != req.module_type {
                continue 'cand;
            }
            if req.pe_checksum.is_some() && check_attrs.pe_checksum != req.pe_checksum {
                continue 'cand;
            }
        }
        matched.push(cand.tagid);
    }

    // Retail returns the last matching entry (`0x4f6b3..0x4f6e0`).
    matched.last().copied().unwrap_or(TAGID_NULL)
}

// ---------------------------------------------------------------------------
// 5. MSI Package Index & Transform Database Helpers
// ---------------------------------------------------------------------------

// Internal MSI `FIND_INFO` 72-byte layout (`apphelp.dll` `0x34b90`, `0x1cea8`, `0x4c040`):
// - `0x00..0x04`: `trCurrent` (`TAGREF`)
// - `0x04..0x14`: `guidID` (16 bytes)
// - `0x18..0x40`: inner 40-byte index cursor:
//     - `0x18..0x1C`: `tiIndex`
//     - `0x1C..0x20`: `tiCurrent`
//     - `0x20..0x24`: `tiEndIndex`
//     - `0x24..0x26`: `tName` (`TAG_MSI_PACKAGE_ID` = `0x9006`)
//     - `0x28..0x2C`: `dwIndexRec` (next record index in `TAG_INDEX_BITS`)
//     - `0x2C..0x30`: `dwFlags`
//     - `0x30..0x38`: `ullKey` (`u64_lo ^ u64_hi`)
// - `0x40..0x44`: `dwDbState` (`1` = local DB, `4` = main DB, `5` = done)
// - `0x44..0x48`: reserved / auxiliary cursor

fn find_msi_in_pdb(
    db: &PdbData,
    prefix: u32,
    wanted: Guid,
    cur_tr: u32,
    fi_buf: &mut [u8; MSI_FIND_INFO_SIZE],
) -> u32 {
    let cur_id = if (cur_tr & TAGREF_INDEX_MASK) == prefix {
        cur_tr & TAGREF_OFFSET_MASK
    } else {
        TAGID_NULL
    };

    // Phase A: `TAG_MSI_WILDCARD_PACKAGE` (`0x7061`) children under `TAG_DATABASE`.
    let start_guid_index = if cur_id == TAGID_NULL {
        if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
            if let Some(wc) = db.find_child(root, TAG_MSI_WILDCARD_PACKAGE) {
                if (wc & TAGREF_INDEX_MASK) == 0 {
                    return prefix | wc;
                }
            }
        }
        true
    } else if db.tag_at(cur_id) == TAG_MSI_WILDCARD_PACKAGE {
        if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
            let mut next = db.next_child(root, cur_id);
            while next != TAGID_NULL {
                if db.tag_at(next) == TAG_MSI_WILDCARD_PACKAGE && (next & TAGREF_INDEX_MASK) == 0 {
                    return prefix | next;
                }
                next = db.next_child(root, next);
            }
        }
        true
    } else {
        false
    };

    // Phase B: GUID-indexed `TAG_MSI_PACKAGE` (`0x7012`) by `TAG_MSI_PACKAGE_ID` (`0x9006`).
    let Some((idx_tagid, idx_flags, idx_bytes)) =
        find_index_bytes(db, TAG_MSI_PACKAGE, TAG_MSI_PACKAGE_ID)
    else {
        return TAGID_NULL;
    };
    let key = guid_index_key(wanted);
    let start_rec = if start_guid_index {
        0usize
    } else {
        let prev_idx = le_u32(fi_buf, 0x18).unwrap();
        let prev_key = le_u64(fi_buf, 0x30).unwrap();
        if prev_idx != idx_tagid || prev_key != key {
            return TAGID_NULL;
        }
        le_u32(fi_buf, 0x28).unwrap() as usize
    };

    for (rec, chunk) in idx_bytes.chunks_exact(12).enumerate().skip(start_rec) {
        if le_u64(chunk, 0).unwrap() != key {
            continue;
        }
        let id = le_u32(chunk, 8).unwrap();
        if (id & TAGREF_INDEX_MASK) != 0
            || db.tag_at(id) != TAG_MSI_PACKAGE
            || !db.contains_record(id)
        {
            continue;
        }
        let matches_guid = db
            .find_child(id, TAG_MSI_PACKAGE_ID)
            .and_then(|t| read_guid_tag_in_pdb(db, t))
            .is_some_and(|g| g == wanted);
        if !matches_guid {
            continue;
        }
        fi_buf[0x18..0x1C].copy_from_slice(&idx_tagid.to_le_bytes());
        fi_buf[0x1C..0x20].copy_from_slice(&id.to_le_bytes());
        if (idx_flags & 1) != 0 {
            fi_buf[0x20..0x24].copy_from_slice(&id.to_le_bytes());
        }
        fi_buf[0x24..0x26].copy_from_slice(&TAG_MSI_PACKAGE_ID.to_le_bytes());
        fi_buf[0x28..0x2C].copy_from_slice(&((rec as u32) + 1).to_le_bytes());
        fi_buf[0x2C..0x30].copy_from_slice(&idx_flags.to_le_bytes());
        fi_buf[0x30..0x38].copy_from_slice(&key.to_le_bytes());
        return prefix | id;
    }
    TAGID_NULL
}

/// Finds the first `TAG_MSI_PACKAGE` (or `TAG_MSI_WILDCARD_PACKAGE`) matching
/// `pguidID` in an optional local DB and/or the `HSDB` main DB
/// (`apphelp.dll` RVA `0x34b90`).
pub unsafe extern "win64" fn SdbFindFirstMsiPackage(
    hsdb: HANDLE,
    guid_ptr: *const Guid,
    local_db: LPCWSTR,
    find_info: *mut u8,
) -> u32 {
    if hsdb.is_null()
        || guid_ptr.is_null()
        || find_info.is_null()
        || inaccessible(guid_ptr as usize, 16, false).is_some()
        || inaccessible(find_info as usize, MSI_FIND_INFO_SIZE, true).is_some()
    {
        return TAGID_NULL;
    }
    let wanted = guid_ptr.read_unaligned();
    let mut fi_buf = [0u8; MSI_FIND_INFO_SIZE];
    fi_buf[0x04..0x14].copy_from_slice(&guid_to_bytes(wanted));

    let has_local = if !local_db.is_null() {
        SdbOpenLocalDatabase(hsdb, local_db) != FALSE
    } else {
        let _ = SdbCloseLocalDatabase(hsdb);
        false
    };

    let result = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) else {
            std::ptr::copy_nonoverlapping(fi_buf.as_ptr(), find_info, MSI_FIND_INFO_SIZE);
            return TAGID_NULL;
        };

        let mut tr = TAGID_NULL;
        if has_local {
            if let Some(local_key) = app.hsdbs.get(&(hsdb as usize)).map(|e| e.local_pdb) {
                if let Some(ldb) = app.pdbs.get(&local_key) {
                    fi_buf[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
                    tr = find_msi_in_pdb(ldb, LOCAL_TAGREF_MASK, wanted, TAGID_NULL, &mut fi_buf);
                }
            }
        }
        if tr == TAGID_NULL {
            fi_buf[0x18..0x40].fill(0);
            fi_buf[0x40..0x44].copy_from_slice(&4u32.to_le_bytes());
            if let Some(mdb) = app.pdbs.get(&ctx.main_pdb) {
                tr = find_msi_in_pdb(mdb, 0, wanted, TAGID_NULL, &mut fi_buf);
            }
            if tr == TAGID_NULL {
                fi_buf[0x40..0x44].copy_from_slice(&5u32.to_le_bytes());
            }
        }
        tr
    };

    fi_buf[0x00..0x04].copy_from_slice(&result.to_le_bytes());
    std::ptr::copy_nonoverlapping(fi_buf.as_ptr(), find_info, MSI_FIND_INFO_SIZE);
    result
}

/// Parses `pszGuidID` as a `GUID` string and delegates to
/// `SdbFindFirstMsiPackage` (`apphelp.dll` RVA `0x34af0`).
pub unsafe extern "win64" fn SdbFindFirstMsiPackage_Str(
    hsdb: HANDLE,
    guid_str: LPCWSTR,
    local_db: LPCWSTR,
    find_info: *mut u8,
) -> u32 {
    let Ok(text) = read_terminated_text(guid_str as usize, true, 128) else {
        return TAGID_NULL;
    };
    let Some(g) = parse_guid_text(&text) else {
        return TAGID_NULL;
    };
    SdbFindFirstMsiPackage(hsdb, &g, local_db, find_info)
}

/// Continues an MSI package search started by `SdbFindFirstMsiPackage`
/// (`apphelp.dll` RVA `0x4b9d0`).
pub unsafe extern "win64" fn SdbFindNextMsiPackage(hsdb: HANDLE, find_info: *mut u8) -> u32 {
    if hsdb.is_null()
        || find_info.is_null()
        || inaccessible(find_info as usize, MSI_FIND_INFO_SIZE, false).is_some()
        || inaccessible(find_info as usize, MSI_FIND_INFO_SIZE, true).is_some()
    {
        return TAGID_NULL;
    }
    let mut fi_buf = [0u8; MSI_FIND_INFO_SIZE];
    std::ptr::copy_nonoverlapping(find_info, fi_buf.as_mut_ptr(), MSI_FIND_INFO_SIZE);
    let cur_tr = le_u32(&fi_buf, 0x00).unwrap();
    if cur_tr == TAGID_NULL {
        return TAGID_NULL;
    }
    let Some(wanted) = guid_from_slice(&fi_buf[0x04..0x14]) else {
        return TAGID_NULL;
    };
    let state_phase = le_u32(&fi_buf, 0x40).unwrap();

    let result = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some((cur_pdb_key, _, cur_prefix)) = resolve_tagref_any(&app, hsdb, cur_tr)
        else {
            return TAGID_NULL;
        };
        let Some(cur_db) = app.pdbs.get(&cur_pdb_key) else {
            return TAGID_NULL;
        };

        let mut tr = find_msi_in_pdb(cur_db, cur_prefix, wanted, cur_tr, &mut fi_buf);
        if tr == TAGID_NULL && state_phase < 4 {
            // Advance from local DB to main DB.
            fi_buf[0x18..0x40].fill(0);
            fi_buf[0x40..0x44].copy_from_slice(&4u32.to_le_bytes());
            if let Some(ctx) = app.hsdbs.get(&(hsdb as usize)) {
                if let Some(mdb) = app.pdbs.get(&ctx.main_pdb) {
                    tr = find_msi_in_pdb(mdb, 0, wanted, TAGID_NULL, &mut fi_buf);
                }
            }
            if tr == TAGID_NULL {
                fi_buf[0x40..0x44].copy_from_slice(&5u32.to_le_bytes());
            }
        } else if tr == TAGID_NULL {
            fi_buf[0x40..0x44].copy_from_slice(&5u32.to_le_bytes());
        }
        tr
    };

    fi_buf[0x00..0x04].copy_from_slice(&result.to_le_bytes());
    std::ptr::copy_nonoverlapping(fi_buf.as_ptr(), find_info, MSI_FIND_INFO_SIZE);
    result
}

/// Reads metadata for an MSI package `TAGREF` into a 52-byte `MSI_PACKAGE_INFO`
/// buffer (`apphelp.dll` RVA `0x4baf0`).
pub unsafe extern "win64" fn SdbGetMsiPackageInformation(
    hsdb: HANDLE,
    tr_msi_package: u32,
    info_out: *mut u8,
) -> BOOL {
    if hsdb.is_null()
        || tr_msi_package == TAGID_NULL
        || info_out.is_null()
        || inaccessible(info_out as usize, MSI_PACKAGE_INFO_SIZE, true).is_some()
    {
        return FALSE;
    }
    let mut out = [0u8; MSI_PACKAGE_INFO_SIZE];
    std::ptr::copy_nonoverlapping(out.as_ptr(), info_out, MSI_PACKAGE_INFO_SIZE);

    let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((pdb_key, tagid, _)) = resolve_tagref_any(&app, hsdb, tr_msi_package) else {
        return FALSE;
    };
    let Some(db) = app.pdbs.get(&pdb_key) else {
        return FALSE;
    };
    let Some(db_guid) = db_guid_of(db) else {
        return FALSE;
    };
    let pkg_guid = if let Some(pkg_id_tag) = db.find_child(tagid, TAG_MSI_PACKAGE_ID) {
        let Some(g) = read_guid_tag_in_pdb(db, pkg_id_tag) else {
            return FALSE;
        };
        g
    } else if db.tag_at(tagid) == TAG_MSI_WILDCARD_PACKAGE {
        MSI_WILDCARD_GUID
    } else {
        return FALSE;
    };
    let Some(exe_guid) = db
        .find_child(tagid, TAG_EXE_ID)
        .and_then(|t| read_guid_tag_in_pdb(db, t))
    else {
        return FALSE;
    };
    let mut flags = 0u32;
    if db.find_child(tagid, TAG_APPHELP).is_some() {
        flags |= 0x1;
    }
    if db.find_child(tagid, TAG_MSI_CUSTOM_ACTION).is_some() {
        flags |= 0x2;
    }

    out[0x00..0x10].copy_from_slice(&guid_to_bytes(exe_guid));
    out[0x10..0x20].copy_from_slice(&guid_to_bytes(pkg_guid));
    out[0x20..0x30].copy_from_slice(&guid_to_bytes(db_guid));
    out[0x30..0x34].copy_from_slice(&flags.to_le_bytes());
    std::ptr::copy_nonoverlapping(out.as_ptr(), info_out, MSI_PACKAGE_INFO_SIZE);
    TRUE
}

/// Enumerates `TAG_MSI_TRANSFORM_REF` (`0x7011`) children of an MSI package
/// `TAGREF` (`apphelp.dll` RVA `0x4b1e0`).
/// Returns `ERROR_SUCCESS` (`0`), `ERROR_INSUFFICIENT_BUFFER` (`122`),
/// `ERROR_INVALID_PARAMETER` (`87`), or `ERROR_INTERNAL_DB_CORRUPTION` (`1358`).
pub unsafe extern "win64" fn SdbEnumMsiTransforms(
    hsdb: HANDLE,
    tr_msi_package: u32,
    transforms_out: *mut u32,
    buffer_size_inout: *mut u32,
) -> u32 {
    if hsdb.is_null() || tr_msi_package == TAGID_NULL {
        return ERROR_INTERNAL_DB_CORRUPTION;
    }
    if transforms_out.is_null() && buffer_size_inout.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if buffer_size_inout.is_null()
        || inaccessible(buffer_size_inout as usize, 4, false).is_some()
        || inaccessible(buffer_size_inout as usize, 4, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let refs: Vec<u32> = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some((pdb_key, tagid, prefix)) = resolve_tagref_any(&app, hsdb, tr_msi_package)
        else {
            return ERROR_INTERNAL_DB_CORRUPTION;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return ERROR_INTERNAL_DB_CORRUPTION;
        };
        let mut list = Vec::new();
        let mut cur = db.first_child(tagid);
        while cur != TAGID_NULL {
            if db.tag_at(cur) == TAG_MSI_TRANSFORM_REF {
                if (cur & TAGREF_INDEX_MASK) != 0 {
                    return ERROR_INTERNAL_DB_CORRUPTION;
                }
                list.push(prefix | cur);
            }
            cur = db.next_child(tagid, cur);
        }
        list
    };

    let Some(needed_bytes) = refs.len().checked_mul(4).and_then(|n| u32::try_from(n).ok()) else {
        return ERROR_INTERNAL_DB_CORRUPTION;
    };
    let available = buffer_size_inout.read_unaligned();
    if transforms_out.is_null() || available <= needed_bytes {
        buffer_size_inout.write_unaligned(needed_bytes);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if needed_bytes > 0 && inaccessible(transforms_out as usize, needed_bytes as usize, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    for (i, &tr) in refs.iter().enumerate() {
        transforms_out.add(i).write_unaligned(tr);
    }
    buffer_size_inout.write_unaligned(needed_bytes);
    ERROR_SUCCESS
}

/// Reads a `TAG_MSI_TRANSFORM_REF` (`0x7011`) into a 16-byte
/// `MSI_TRANSFORM_INFO` structure (`lpszTransformName`, `trTransform`,
/// `trFile`; `apphelp.dll` RVA `0x4bca0`).
pub unsafe extern "win64" fn SdbReadMsiTransformInfo(
    hsdb: HANDLE,
    tr_transform_ref: u32,
    info_out: *mut u8,
) -> BOOL {
    if hsdb.is_null()
        || tr_transform_ref == TAGID_NULL
        || info_out.is_null()
        || inaccessible(info_out as usize, MSI_TRANSFORM_INFO_SIZE, true).is_some()
    {
        return FALSE;
    }
    let mut out = [0u8; MSI_TRANSFORM_INFO_SIZE];
    std::ptr::copy_nonoverlapping(out.as_ptr(), info_out, MSI_TRANSFORM_INFO_SIZE);

    let mut app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((pdb_key, ref_tagid, prefix)) =
        resolve_tagref_any(&app, hsdb, tr_transform_ref)
    else {
        return FALSE;
    };
    let Some(db) = app.pdbs.get_mut(&pdb_key) else {
        return FALSE;
    };
    if db.tag_at(ref_tagid) != TAG_MSI_TRANSFORM_REF {
        return FALSE;
    }
    if let Some(name_tag) = db.find_child(ref_tagid, TAG_NAME) {
        let name_ptr = db.get_string_ptr(name_tag) as usize;
        out[0..8].copy_from_slice(&name_ptr.to_le_bytes());
    }
    let Some(ti_transform) = find_library_item_in_pdb(
        db,
        ref_tagid,
        TAG_NAME,
        TAG_MSI_TRANSFORM_TAGID,
        TAG_MSI_TRANSFORM,
    ) else {
        std::ptr::copy_nonoverlapping(out.as_ptr(), info_out, MSI_TRANSFORM_INFO_SIZE);
        return TRUE;
    };
    if (ti_transform & TAGREF_INDEX_MASK) != 0 {
        return FALSE;
    }
    let tr_transform = prefix | ti_transform;
    out[8..12].copy_from_slice(&tr_transform.to_le_bytes());

    let Some(ti_file_name) = db.find_child(ti_transform, TAG_MSI_TRANSFORM_FILE) else {
        return FALSE;
    };
    let Some(file_name) = db.read_string(ti_file_name) else {
        return FALSE;
    };
    let mut tr_file = TAGID_NULL;
    if let Some(root) = db.find_child(TAGID_ROOT, TAG_DATABASE) {
        if let Some(lib) = db.find_child(root, TAG_LIBRARY) {
            let ti_file = db.named_tag(lib, TAG_FILE, TAG_NAME, &file_name);
            if ti_file != TAGID_NULL && (ti_file & TAGREF_INDEX_MASK) == 0 {
                tr_file = prefix | ti_file;
            }
        }
    }
    out[12..16].copy_from_slice(&tr_file.to_le_bytes());
    std::ptr::copy_nonoverlapping(out.as_ptr(), info_out, MSI_TRANSFORM_INFO_SIZE);
    TRUE
}

/// Extracts `TAG_FILE_BITS` (`0x9003`) from `pTransformInfo->trFile` (`+0x0C`)
/// and writes it to a guest-isolated file path (`apphelp.dll` RVA `0x4b080`).
pub unsafe extern "win64" fn SdbCreateMsiTransformFile(
    hsdb: HANDLE,
    file_name: LPCWSTR,
    transform_info: *const u8,
) -> BOOL {
    if hsdb.is_null()
        || file_name.is_null()
        || transform_info.is_null()
        || inaccessible(transform_info as usize, MSI_TRANSFORM_INFO_SIZE, false).is_some()
    {
        return FALSE;
    }
    let Ok(win_path) = read_terminated_text(file_name as usize, true, 32768) else {
        return FALSE;
    };
    let mut info_raw = [0u8; MSI_TRANSFORM_INFO_SIZE];
    std::ptr::copy_nonoverlapping(transform_info, info_raw.as_mut_ptr(), MSI_TRANSFORM_INFO_SIZE);
    let tr_file = le_u32(&info_raw, 12).unwrap();
    if tr_file == TAGID_NULL {
        return FALSE;
    }

    let payload: Vec<u8> = {
        let app = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some((pdb_key, file_tagid, _)) = resolve_tagref_any(&app, hsdb, tr_file) else {
            return FALSE;
        };
        let Some(db) = app.pdbs.get(&pdb_key) else {
            return FALSE;
        };
        let Some(bits_tag) = db.find_child(file_tagid, TAG_FILE_BITS) else {
            return FALSE;
        };
        let Some((off, len, _)) = db.record_bounds(bits_tag) else {
            return FALSE;
        };
        if len > MAX_IMAGE_MATCH_BYTES {
            return FALSE;
        }
        let Some(slice) = db.bytes.get(off..off + len) else {
            return FALSE;
        };
        slice.to_vec()
    };

    let Ok((guest_full, _)) = super::file::resolve_guest_host(&win_path, false) else {
        return FALSE;
    };
    let handle = CreateFileW(
        to_wide_z(&guest_full).as_ptr(),
        0x4000_0000, // GENERIC_WRITE
        0,
        NULL,
        1, // CREATE_NEW: never replace an unrelated guest file
        0x80, // FILE_ATTRIBUTE_NORMAL
        NULL,
    );
    if handle == INVALID_HANDLE_VALUE {
        return FALSE;
    }
    let mut offset = 0usize;
    let mut ok = true;
    while offset < payload.len() {
        let chunk = (payload.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        if WriteFile(
            handle,
            payload[offset..].as_ptr().cast(),
            chunk,
            &mut written,
            std::ptr::null_mut(),
        ) == FALSE
            || written == 0
        {
            ok = false;
            break;
        }
        offset += written as usize;
    }
    CloseHandle(handle);
    if ok {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use crate::strings::read_wide_z;

    const KEY_SET_VALUE: u32 = 0x0002;
    const DELETE: u32 = 0x0001_0000;

    fn wide_bytes(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in to_wide_z(s) {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    fn append_tag_list(dst: &mut Vec<u8>, tag: u16, body: &[u8]) -> u32 {
        let id = dst.len() as u32;
        dst.extend_from_slice(&tag.to_le_bytes());
        dst.extend_from_slice(&(body.len() as u32).to_le_bytes());
        dst.extend_from_slice(body);
        id
    }

    fn append_tag_bin(dst: &mut Vec<u8>, tag: u16, data: &[u8]) {
        dst.extend_from_slice(&tag.to_le_bytes());
        dst.extend_from_slice(&(data.len() as u32).to_le_bytes());
        dst.extend_from_slice(data);
    }

    fn append_tag_dw(dst: &mut Vec<u8>, tag: u16, val: u32) {
        dst.extend_from_slice(&tag.to_le_bytes());
        dst.extend_from_slice(&val.to_le_bytes());
    }

    fn append_tag_w(dst: &mut Vec<u8>, tag: u16, val: u16) {
        dst.extend_from_slice(&tag.to_le_bytes());
        dst.extend_from_slice(&val.to_le_bytes());
    }

    fn build_full_sdb(
        db_guid: Guid,
        ctx_guid: Guid,
        lookup_guid: Guid,
        msi_pkg_guid: Guid,
        msi_exe_guid: Guid,
        wc_exe_guid: Guid,
        transform_bytes: &[u8],
        exe_size: u32,
        exe_checksum: u32,
    ) -> Vec<u8> {
        let mut st_items = Vec::new();
        let mut add_str = |s: &str| -> u32 {
            let rel = (st_items.len() as u32) + 6;
            let raw = wide_bytes(s);
            st_items.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            st_items.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            st_items.extend_from_slice(&raw);
            rel
        };

        let s_db = add_str("Sdb52TestDB");
        let s_layer = add_str("WIN8RTM");
        let s_layer_prefixed = add_str("!#WIN8RTM");
        let s_shim = add_str("TestShim");
        let s_dll = add_str("AcGenral.dll");
        let s_bad_shim = add_str("BadShim");
        let s_bad_dll = add_str("EvilUntrusted.dll");
        let s_ctx = add_str("MainCtx");
        let s_lookup = add_str("LookupTarget");
        let s_exe = add_str("sample.exe");
        let s_msi_xform = add_str("FixTransform");
        let s_msi_file = add_str("fix.mst");

        // Build LIBRARY contents first to know exact TAGIDs.
        let mut shim_good = Vec::new();
        append_tag_dw(&mut shim_good, TAG_NAME, s_shim);
        append_tag_dw(&mut shim_good, TAG_DLLFILE, s_dll);

        let mut shim_bad = Vec::new();
        append_tag_dw(&mut shim_bad, TAG_NAME, s_bad_shim);
        append_tag_dw(&mut shim_bad, TAG_DLLFILE, s_bad_dll);

        let mut ctx_body = Vec::new();
        append_tag_dw(&mut ctx_body, TAG_NAME, s_ctx);
        append_tag_bin(&mut ctx_body, TAG_EXE_ID, &guid_to_bytes(ctx_guid));

        let mut xform_body = Vec::new();
        append_tag_dw(&mut xform_body, TAG_NAME, s_msi_xform);
        append_tag_dw(&mut xform_body, TAG_MSI_TRANSFORM_FILE, s_msi_file);

        let mut file_body = Vec::new();
        append_tag_dw(&mut file_body, TAG_NAME, s_msi_file);
        append_tag_bin(&mut file_body, TAG_FILE_BITS, transform_bytes);

        let mut lib_body = Vec::new();
        let shim_good_rel = append_tag_list(&mut lib_body, TAG_SHIM, &shim_good);
        let shim_bad_rel = append_tag_list(&mut lib_body, TAG_SHIM, &shim_bad);
        let ctx_rel = append_tag_list(&mut lib_body, TAG_CONTEXT, &ctx_body);
        let xform_rel = append_tag_list(&mut lib_body, TAG_MSI_TRANSFORM, &xform_body);
        let _ = append_tag_list(&mut lib_body, TAG_FILE, &file_body);

        // Compute DATABASE prefix to determine exact absolute TAGIDs in LIBRARY.
        let mut db_prefix = Vec::new();
        append_tag_dw(&mut db_prefix, TAG_NAME, s_db);
        append_tag_bin(&mut db_prefix, TAG_DATABASE_ID, &guid_to_bytes(db_guid));

        // Layout: Header(12) + TAG_INDEXES(deferred) -> put TAG_DATABASE first at offset 12,
        // then TAG_INDEXES, then TAG_STRINGTABLE so offsets inside DATABASE are known immediately!
        let lib_base = SDB_HEADER_SIZE as u32 + 6 + db_prefix.len() as u32 + 6;
        let ti_shim_good = lib_base + shim_good_rel;
        let ti_shim_bad = lib_base + shim_bad_rel;
        let ti_ctx = lib_base + ctx_rel;
        let ti_xform = lib_base + xform_rel;

        let mut db_body = db_prefix;
        append_tag_list(&mut db_body, TAG_LIBRARY, &lib_body);

        // TAG_LAYER ("WIN8RTM") with two SHIM_REFs + CONTEXT_REF
        let mut layer_body = Vec::new();
        let mut sref1 = Vec::new();
        append_tag_dw(&mut sref1, TAG_NAME, s_shim);
        append_tag_dw(&mut sref1, TAG_SHIM_TAGID, ti_shim_good);
        let mut sref2 = Vec::new();
        append_tag_dw(&mut sref2, TAG_NAME, s_bad_shim);
        append_tag_dw(&mut sref2, TAG_SHIM_TAGID, ti_shim_bad);
        let mut cref = Vec::new();
        append_tag_dw(&mut cref, TAG_NAME, s_ctx);
        append_tag_dw(&mut cref, TAG_CONTEXT_TAGID, ti_ctx);
        append_tag_dw(&mut layer_body, TAG_NAME, s_layer);
        append_tag_list(&mut layer_body, TAG_SHIM_REF, &sref1);
        append_tag_list(&mut layer_body, TAG_SHIM_REF, &sref2);
        append_tag_list(&mut layer_body, TAG_CONTEXT_REF, &cref);
        append_tag_list(&mut db_body, TAG_LAYER, &layer_body);

        // TAG_EXE #1 (AMD64 only, BLOCK_UPGRADE, REINSTALL_UPGRADE, prefixed layer ref)
        let mut exe_amd64 = Vec::new();
        append_tag_dw(&mut exe_amd64, TAG_NAME, s_exe);
        append_tag_dw(&mut exe_amd64, TAG_SIZE, exe_size);
        append_tag_dw(&mut exe_amd64, TAG_CHECKSUM, exe_checksum);
        append_tag_dw(&mut exe_amd64, TAG_OS_PLATFORM, 0x04); // AMD64
        append_tag_list(&mut exe_amd64, TAG_BLOCK_UPGRADE, &[]);
        append_tag_list(&mut exe_amd64, TAG_REINSTALL_UPGRADE, &[]);
        let mut lref = Vec::new();
        append_tag_dw(&mut lref, TAG_NAME, s_layer_prefixed);
        append_tag_list(&mut exe_amd64, TAG_LAYER, &lref);
        let exe_amd64_rel = append_tag_list(&mut db_body, TAG_EXE, &exe_amd64);
        let ti_exe_amd64 = SDB_HEADER_SIZE as u32 + 6 + exe_amd64_rel;

        // TAG_LOOKUP ("LookupTarget")
        let mut lookup_body = Vec::new();
        append_tag_dw(&mut lookup_body, TAG_NAME, s_lookup);
        append_tag_bin(&mut lookup_body, TAG_EXE_ID, &guid_to_bytes(lookup_guid));
        let lookup_rel = append_tag_list(&mut db_body, TAG_LOOKUP, &lookup_body);
        let ti_lookup = SDB_HEADER_SIZE as u32 + 6 + lookup_rel;

        // TAG_MSI_WILDCARD_PACKAGE (no TAG_MSI_PACKAGE_ID -> fallback wildcard GUID)
        let mut msi_wc = Vec::new();
        append_tag_bin(&mut msi_wc, TAG_EXE_ID, &guid_to_bytes(wc_exe_guid));
        append_tag_list(&mut msi_wc, TAG_MSI_CUSTOM_ACTION, &[]);
        let _ = append_tag_list(&mut db_body, TAG_MSI_WILDCARD_PACKAGE, &msi_wc);

        // TAG_MSI_PACKAGE with TAG_MSI_PACKAGE_ID, TAG_EXE_ID, TAG_APPHELP, TAG_MSI_TRANSFORM_REF
        let mut msi_pkg = Vec::new();
        append_tag_bin(&mut msi_pkg, TAG_MSI_PACKAGE_ID, &guid_to_bytes(msi_pkg_guid));
        append_tag_bin(&mut msi_pkg, TAG_EXE_ID, &guid_to_bytes(msi_exe_guid));
        append_tag_list(&mut msi_pkg, TAG_APPHELP, &[]);
        let mut xref = Vec::new();
        append_tag_dw(&mut xref, TAG_NAME, s_msi_xform);
        append_tag_dw(&mut xref, TAG_MSI_TRANSFORM_TAGID, ti_xform);
        append_tag_list(&mut msi_pkg, TAG_MSI_TRANSFORM_REF, &xref);
        let msi_pkg_rel = append_tag_list(&mut db_body, TAG_MSI_PACKAGE, &msi_pkg);
        let ti_msi_pkg = SDB_HEADER_SIZE as u32 + 6 + msi_pkg_rel;

        // Build TAG_INDEXES with 3 indexes:
        // 1. (TAG_MSI_PACKAGE, TAG_MSI_PACKAGE_ID) -> GUID XOR key
        // 2. (TAG_LOOKUP, TAG_NAME) -> string key
        // 3. (TAG_EXE, TAG_NAME) -> string key
        let mut indexes_body = Vec::new();
        for (t, k, key_val, target_id) in [
            (
                TAG_MSI_PACKAGE,
                TAG_MSI_PACKAGE_ID,
                guid_index_key(msi_pkg_guid),
                ti_msi_pkg,
            ),
            (
                TAG_LOOKUP,
                TAG_NAME,
                string_index_key("LookupTarget").unwrap(),
                ti_lookup,
            ),
            (
                TAG_EXE,
                TAG_NAME,
                string_index_key("sample.exe").unwrap(),
                ti_exe_amd64,
            ),
        ] {
            let mut idx_entry = Vec::new();
            append_tag_w(&mut idx_entry, TAG_INDEX_TAG, t);
            append_tag_w(&mut idx_entry, TAG_INDEX_KEY, k);
            append_tag_dw(&mut idx_entry, TAG_INDEX_FLAGS, 0);
            let mut bits = Vec::new();
            bits.extend_from_slice(&key_val.to_le_bytes());
            bits.extend_from_slice(&target_id.to_le_bytes());
            append_tag_bin(&mut idx_entry, TAG_INDEX_BITS, &bits);
            append_tag_list(&mut indexes_body, TAG_INDEX, &idx_entry);
        }

        let mut sdb = PdbData::empty().bytes;
        append_tag_list(&mut sdb, TAG_DATABASE, &db_body);
        append_tag_list(&mut sdb, TAG_INDEXES, &indexes_body);
        append_tag_list(&mut sdb, TAG_STRINGTABLE, &st_items);
        sdb
    }

    #[test]
    fn sdb52_end_to_end_database_local_matching_and_msi_helpers() {
        let dir = std::env::temp_dir().join(format!("apphelp_sdb52_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\sdb52-test", &dir);

        let sample_bytes = b"MZ\x90\x00test-payload-bytes-for-sdb52-matching-1234567890";
        let sample_csum = sdb_file_checksum(sample_bytes, sample_bytes.len() as u64);
        let db_guid = guid("a1b2c3d4-1122-3344-5566-778899aabbcc");
        let ctx_guid = guid("10203040-5060-7080-90a0-b0c0d0e0f001");
        let lookup_guid = guid("20304050-6070-8090-a0b0-c0d0e0f00102");
        let msi_pkg_guid = guid("30405060-7080-90a0-b0c0-d0e0f0010203");
        let msi_exe_guid = guid("40506070-8090-a0b0-c0d0-e0f001020304");
        let wc_exe_guid = guid("50607080-90a0-b0c0-d0e0-f00102030405");
        let transform_bytes = b"MST-BINARY-PAYLOAD-52";

        let sdb_bytes = build_full_sdb(
            db_guid,
            ctx_guid,
            lookup_guid,
            msi_pkg_guid,
            msi_exe_guid,
            wc_exe_guid,
            transform_bytes,
            sample_bytes.len() as u32,
            sample_csum,
        );
        std::fs::write(dir.join("main.sdb"), &sdb_bytes).unwrap();
        std::fs::write(dir.join("sample.exe"), sample_bytes).unwrap();

        let main_wpath = to_wide_z(r"Q:\sdb52-test\main.sdb");
        let exe_wpath = to_wide_z(r"Q:\sdb52-test\sample.exe");
        let mst_out_wpath = to_wide_z(r"Q:\sdb52-test\extracted.mst");

        unsafe {
            // 1. SdbInitDatabaseEx + SdbSetImageType + SdbGetDatabaseMatch
            let hsdb = SdbInitDatabaseEx(HID_DOS_PATHS, main_wpath.as_ptr(), 0x014C);
            assert!(!hsdb.is_null());
            // x86 image type must NOT match AMD64-only TAG_EXE
            assert_eq!(
                SdbGetDatabaseMatch(hsdb, exe_wpath.as_ptr(), NULL, std::ptr::null(), 0),
                TAGID_NULL
            );
            // Switching to AMD64 (0x8664) matches the TAG_EXE!
            SdbSetImageType(hsdb, 0x8664);
            let tr_exe = SdbGetDatabaseMatch(hsdb, exe_wpath.as_ptr(), NULL, std::ptr::null(), 0);
            assert_ne!(tr_exe, TAGID_NULL);
            assert_eq!(SdbIsTagrefFromMainDB(tr_exe), TRUE);

            // In-memory view match also works without touching disk
            let tr_exe_mem = SdbGetDatabaseMatch(
                hsdb,
                to_wide_z(r"C:\Virtual\sample.exe").as_ptr(),
                NULL,
                sample_bytes.as_ptr(),
                sample_bytes.len(),
            );
            assert_eq!(tr_exe_mem, tr_exe);

            // 2. SdbOpenLocalDatabase / SdbGetLocalPDB / SdbCloseLocalDatabase
            assert!(SdbGetLocalPDB(hsdb).is_null());
            assert_eq!(SdbCloseLocalDatabase(hsdb), FALSE);
            assert_eq!(SdbOpenLocalDatabase(hsdb, main_wpath.as_ptr()), TRUE);
            let local_pdb = SdbGetLocalPDB(hsdb);
            assert!(!local_pdb.is_null());
            let mut got_db_guid = Guid::ZERO;
            assert_eq!(SdbGetDatabaseID(local_pdb, &mut got_db_guid), TRUE);
            assert_eq!(got_db_guid, db_guid);
            let mut local_tr = 0;
            assert_eq!(SdbTagIDToTagRef(hsdb, local_pdb, tr_exe, &mut local_tr), TRUE);
            assert_eq!(local_tr, LOCAL_TAGREF_MASK | tr_exe);
            let mut owner = NULL;
            let mut id = 0;
            assert_eq!(SdbGetTagIDFromTagRef(hsdb, local_tr, &mut owner, &mut id), TRUE);
            assert_eq!((owner, id), (local_pdb, tr_exe));
            let layer = SdbFindFirstTagRef(hsdb, local_tr, TAG_LAYER);
            assert_eq!(layer & TAGREF_INDEX_MASK, LOCAL_TAGREF_MASK);
            assert_eq!(SdbCloseLocalDatabase(hsdb), TRUE);
            assert_eq!(SdbGetTagIDFromTagRef(hsdb, local_tr, &mut owner, &mut id), FALSE);
            assert!(SdbGetLocalPDB(hsdb).is_null());
            assert_eq!(SdbCloseLocalDatabase(hsdb), FALSE);

            // 3. SdbGetNamedLayer (strips `!#` prefix) + SdbAddLayerTagRefToQuery + SdbBuildCompatEnvVariables
            let tr_lref = SdbFindFirstTagRef(hsdb, tr_exe, TAG_LAYER);
            assert_ne!(tr_lref, TAGID_NULL);
            let tr_layer = SdbGetNamedLayer(hsdb, tr_lref);
            assert_ne!(tr_layer, TAGID_NULL);

            let mut qr_unaligned = [0u8; SDBQUERYRESULT_SIZE + 2];
            qr_unaligned[0] = 0xAA;
            qr_unaligned[SDBQUERYRESULT_SIZE + 1] = 0xBB;
            let qr = qr_unaligned.as_mut_ptr().add(1);
            // Populate atrExes[0] = tr_exe, dwExeCount = 1
            qr.cast::<u32>().write_unaligned(tr_exe);
            qr.add(0xA8).cast::<u32>().write_unaligned(1);

            assert_eq!(
                SdbAddLayerTagRefToQuery(hsdb, qr, to_wide_z("WIN8RTM").as_ptr()),
                TRUE
            );
            // Duplicate add succeeds without incrementing dwLayerCount
            assert_eq!(
                SdbAddLayerTagRefToQuery(hsdb, qr, to_wide_z("WIN8RTM").as_ptr()),
                TRUE
            );
            assert_eq!(qr.add(0xAC).cast::<u32>().read_unaligned(), 1);
            assert_eq!(qr.add(0x80).cast::<u32>().read_unaligned(), tr_layer);

            let mut shims = 0u32;
            let need = SdbBuildCompatEnvVariables(
                hsdb,
                qr,
                2,
                0,
                std::ptr::null_mut(),
                0,
                &mut shims,
            );
            assert_eq!(shims, 2);
            // "!#WIN8RTM" (9) + 17 = 26
            assert_eq!(need, 26);
            let mut env_buf = [0u16; 40];
            let written = SdbBuildCompatEnvVariables(
                hsdb,
                qr,
                2,
                0,
                env_buf.as_mut_ptr(),
                env_buf.len() as u32,
                &mut shims,
            );
            assert_eq!(written, 25);
            assert_eq!(read_wide_z(env_buf.as_ptr(), 40), "__COMPAT_LAYER=!#WIN8RTM");
            assert_eq!(env_buf[24], 0);
            assert_eq!(env_buf[25], 0);

            // 4. SdbGetDllPath (allowlisted AcGenral.dll succeeds, untrusted rejected)
            let tr_sref1 = SdbFindFirstTagRef(hsdb, tr_layer, TAG_SHIM_REF);
            let tr_sref2 = SdbFindNextTagRef(hsdb, tr_layer, tr_sref1);
            let mut dll_buf = [0u16; 64];
            assert_eq!(SdbGetDllPath(hsdb, tr_sref1, dll_buf.as_mut_ptr(), 64), TRUE);
            assert_eq!(read_wide_z(dll_buf.as_ptr(), 64), "AcGenral.dll");
            assert_eq!(SdbGetDllPath(hsdb, tr_sref2, dll_buf.as_mut_ptr(), 64), FALSE);

            // 5. SdbQueryBlockUpgrade, SdbQueryReinstallUpgrade, SdbQueryContext
            let mut blk = FALSE;
            let mut reinst = FALSE;
            assert_eq!(SdbQueryBlockUpgrade(hsdb, qr, &mut blk), TRUE);
            assert_eq!(blk, TRUE);
            assert_eq!(SdbQueryReinstallUpgrade(hsdb, qr, &mut reinst), TRUE);
            assert_eq!(reinst, TRUE);

            let mut ctx_cnt = 0u32;
            assert_eq!(
                SdbQueryContext(hsdb, qr, TAG_EXE_ID, std::ptr::null_mut(), &mut ctx_cnt),
                TRUE
            );
            assert_eq!(ctx_cnt, 1);
            let mut ctx_out = [Guid::ZERO; 2];
            assert_eq!(
                SdbQueryContext(hsdb, qr, TAG_EXE_ID, ctx_out.as_mut_ptr(), &mut ctx_cnt),
                TRUE
            );
            assert_eq!(ctx_cnt, 1);
            assert_eq!(ctx_out[0], ctx_guid);
            assert_eq!(qr_unaligned[0], 0xAA);
            assert_eq!(qr_unaligned[SDBQUERYRESULT_SIZE + 1], 0xBB);

            // 6. SdbQueryName (indexed TAG_LOOKUP search)
            let mut qname = [0u8; SDBQUERYRESULT_SIZE];
            assert_eq!(
                SdbQueryName(hsdb, to_wide_z("lookuptarget").as_ptr(), qname.as_mut_ptr()),
                TRUE
            );
            assert_eq!(le_u32(&qname, 0xA8).unwrap(), 1);
            assert_eq!(guid_from_slice(&qname[0xB0..0xC0]).unwrap(), lookup_guid);
            assert_eq!(guid_from_slice(&qname[0xC8..0xD8]).unwrap(), db_guid);

            // 7. SdbFindFirstMsiPackage_Str / SdbFindNextMsiPackage / SdbGetMsiPackageInformation /
            //    SdbEnumMsiTransforms / SdbReadMsiTransformInfo / SdbCreateMsiTransformFile
            let mut fi_raw = [0u8; MSI_FIND_INFO_SIZE + 2];
            let fi = fi_raw.as_mut_ptr().add(1);
            let msi_guid_w = to_wide_z(&format_guid_braced(msi_pkg_guid));
            let tr_wc = SdbFindFirstMsiPackage_Str(hsdb, msi_guid_w.as_ptr(), std::ptr::null(), fi);
            assert_ne!(tr_wc, TAGID_NULL);

            let mut pkg_info = [0u8; MSI_PACKAGE_INFO_SIZE];
            assert_eq!(SdbGetMsiPackageInformation(hsdb, tr_wc, pkg_info.as_mut_ptr()), TRUE);
            assert_eq!(guid_from_slice(&pkg_info[0x00..0x10]).unwrap(), wc_exe_guid);
            assert_eq!(guid_from_slice(&pkg_info[0x10..0x20]).unwrap(), MSI_WILDCARD_GUID);
            assert_eq!(le_u32(&pkg_info, 0x30).unwrap(), 0x2); // MSI_CUSTOM_ACTION

            let tr_pkg = SdbFindNextMsiPackage(hsdb, fi);
            assert_ne!(tr_pkg, TAGID_NULL);
            assert_eq!(SdbFindNextMsiPackage(hsdb, fi), TAGID_NULL);

            assert_eq!(SdbGetMsiPackageInformation(hsdb, tr_pkg, pkg_info.as_mut_ptr()), TRUE);
            assert_eq!(guid_from_slice(&pkg_info[0x00..0x10]).unwrap(), msi_exe_guid);
            assert_eq!(guid_from_slice(&pkg_info[0x10..0x20]).unwrap(), msi_pkg_guid);
            assert_eq!(guid_from_slice(&pkg_info[0x20..0x30]).unwrap(), db_guid);
            assert_eq!(le_u32(&pkg_info, 0x30).unwrap(), 0x1); // APPHELP

            let mut xform_sz = 0u32;
            assert_eq!(
                SdbEnumMsiTransforms(hsdb, tr_pkg, std::ptr::null_mut(), &mut xform_sz),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(xform_sz, 4);
            let mut xform_refs = [0u32; 2];
            // The retail implementation requires capacity strictly above the reported size.
            assert_eq!(SdbEnumMsiTransforms(hsdb, tr_pkg, xform_refs.as_mut_ptr(), &mut xform_sz), ERROR_INSUFFICIENT_BUFFER);
            xform_sz = 8;
            assert_eq!(
                SdbEnumMsiTransforms(hsdb, tr_pkg, xform_refs.as_mut_ptr(), &mut xform_sz),
                ERROR_SUCCESS
            );
            assert_eq!(xform_sz, 4);
            assert_ne!(xform_refs[0], TAGID_NULL);

            let mut tinfo = [0u8; MSI_TRANSFORM_INFO_SIZE];
            assert_eq!(
                SdbReadMsiTransformInfo(hsdb, xform_refs[0], tinfo.as_mut_ptr()),
                TRUE
            );
            let tname_ptr = u64::from_le_bytes(tinfo[0..8].try_into().unwrap()) as LPCWSTR;
            assert!(!tname_ptr.is_null());
            assert_eq!(read_wide_z(tname_ptr, 64), "FixTransform");
            assert_ne!(le_u32(&tinfo, 8).unwrap(), TAGID_NULL);
            assert_ne!(le_u32(&tinfo, 12).unwrap(), TAGID_NULL);

            assert_eq!(
                SdbCreateMsiTransformFile(hsdb, mst_out_wpath.as_ptr(), tinfo.as_ptr()),
                TRUE
            );
            assert_eq!(std::fs::read(dir.join("extracted.mst")).unwrap(), transform_bytes);

            // 8. SdbResolveDatabase + SdbOpenDbFromGuid (standard + guest-registered custom)
            let mut resolved = [0u16; 260];
            let mut db_ty = 0u32;
            let n_std = SdbResolveDatabase(
                hsdb,
                &STANDARD_DBS[0].0,
                &mut db_ty,
                resolved.as_mut_ptr(),
                260,
            );
            assert!(n_std > 0);
            assert_eq!(db_ty, SDB_DATABASE_MAIN_SHIM);
            assert_eq!(read_wide_z(resolved.as_ptr(), 260), r"C:\Windows\AppPatch\sysmain.sdb");

            assert_eq!(SdbRegisterDatabase(main_wpath.as_ptr(), 0x8001_0002), TRUE);
            let n_custom = SdbResolveDatabase(
                hsdb,
                &db_guid,
                &mut db_ty,
                resolved.as_mut_ptr(),
                260,
            );
            assert!(n_custom > 0);
            assert_eq!(db_ty, 0x0001_0002); // bit 31 cleared
            assert_eq!(read_wide_z(resolved.as_ptr(), 260), r"Q:\sdb52-test\main.sdb");

            let mut opened_hsdb: HANDLE = NULL;
            let mut opened_pdb: HANDLE = NULL;
            assert_eq!(
                SdbOpenDbFromGuid(&db_guid, 0x8664, &mut opened_hsdb, &mut opened_pdb),
                TRUE
            );
            assert!(!opened_hsdb.is_null());
            assert!(!opened_pdb.is_null());
            let mut opened_guid = Guid::ZERO;
            assert_eq!(SdbGetDatabaseID(opened_pdb, &mut opened_guid), TRUE);
            assert_eq!(opened_guid, db_guid);
            SdbReleaseDatabase(opened_hsdb);
            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);

            // 9. SdbGetNthUserSdb (descending timestamp order)
            let custom_sub = format!(r"{CUSTOM_SDB_KEY}\sdb52_unit.exe");
            let mut hkey: HANDLE = NULL;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    to_wide_z(&custom_sub).as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_SET_VALUE | KEY_QUERY_VALUE | DELETE,
                    std::ptr::null_mut(),
                    &mut hkey,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let g_old = guid("00000001-0002-0003-0405-060708090a0b");
            let g_new = guid("00000002-0002-0003-0405-060708090a0b");
            let v_old = to_wide_z(&format!("{}.sdb", format_guid_braced(g_old)));
            let v_new = to_wide_z(&format!("{}.sdb", format_guid_braced(g_new)));
            let ts_old = 100u64.to_le_bytes();
            let ts_new = 500u64.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, v_old.as_ptr(), 0, REG_QWORD, ts_old.as_ptr(), 8),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(hkey, v_new.as_ptr(), 0, REG_QWORD, ts_new.as_ptr(), 8),
                ERROR_SUCCESS
            );

            let mut u_idx = 0u32;
            let mut u_guid = Guid::ZERO;
            let u_name = to_wide_z("sdb52_unit.exe");
            assert_eq!(SdbGetNthUserSdb(hsdb, u_name.as_ptr(), FALSE, &mut u_idx, &mut u_guid), TRUE);
            assert_eq!(u_idx, 1);
            assert_eq!(u_guid, g_new);
            assert_eq!(SdbGetNthUserSdb(hsdb, u_name.as_ptr(), FALSE, &mut u_idx, &mut u_guid), TRUE);
            assert_eq!(u_idx, 2);
            assert_eq!(u_guid, g_old);
            assert_eq!(SdbGetNthUserSdb(hsdb, u_name.as_ptr(), FALSE, &mut u_idx, &mut u_guid), FALSE);

            let _ = RegDeleteValueW(hkey, v_old.as_ptr());
            let _ = RegDeleteValueW(hkey, v_new.as_ptr());
            RegCloseKey(hkey);
            let mut parent: HANDLE = NULL;
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                to_wide_z(CUSTOM_SDB_KEY).as_ptr(),
                0,
                DELETE,
                &mut parent,
            ) == ERROR_SUCCESS
            {
                let _ = RegDeleteKeyW(parent, u_name.as_ptr());
                RegCloseKey(parent);
            }

            SdbReleaseDatabase(hsdb);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
