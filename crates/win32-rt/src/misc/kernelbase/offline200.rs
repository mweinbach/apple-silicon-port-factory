//! Verified guest-local Win64 `kernelbase.dll` resource-backed NLS string table
//! export replacing the `GetStringTableEntry` Wine 12 stub row in
//! `db/wine12_exports.tsv`:
//!
//! - `GetStringTableEntry` (Wine 12 `kernelbase.spec`: named-only `-`).
//!
//! # Static factual ABI & resource schema evidence
//! Corroborated via read-only static disassembly (`xcrun llvm-objdump -f -p -d`),
//! `.rdata` inspection, PE `VS_FIXEDFILEINFO` / RSDS headers, and PDB CodeView
//! `S_PUB32` inspection across retail Windows 10 RTM and Windows 11 24H2 x64:
//!
//! - Retail Windows 10 RTM x64 `kernelbase.dll` (`10.0.10240.18485`, SHA-256
//!   `09c64e8a833544c4c8f9f0c6296f562fad72f404279352bba0323f4df29e9032`, PDB
//!   `kernelbase.pdb` `0AC1421FA42B49BCB1BAA4A2478AA86C1`):
//!   - `GetStringTableEntry`: retail ord `#650`, RVA `0x58560`.
//! - Retail Windows 11 24H2 x64 `kernelbase.dll` (`10.0.26100.863`, SHA-256
//!   `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`, PDB
//!   `kernelbase.pdb` `9C34960198865A83EA45CF820FF6F7AD1` SHA-256
//!   `c7af2a60be68d8feb399e815509cec4b88c46966e3db215c524f4e72a012fa1e`):
//!   - `GetStringTableEntry`: retail ord `#800`, RVA `0x9e650`; PDB globals
//!     `gNlsProcessCacheLock` (`0x180354948`), `hWinnlsResModule` (`0x180354958`).
//! - Corroborated external callers in retail x64 `kernel32.dll!GetGeoInfoW`:
//!   - Windows 10 RTM `10.0.10240.17113` (IAT `0x180074240`, calls at
//!     `0x180032f1c` with `r8d=0x50, r9d=6` and `0x180032f3a` with `r8d=0x50, r9d=5`).
//!   - Windows 11 24H2 `10.0.26100.712` (IAT `0x180086f88`, calls at
//!     `0x180018c21` with `r8d=0x50, r9d=6` and `0x180018c5d` with `r8d=0x50, r9d=5`).
//! - Corroborated internal callers in `kernelbase.dll!GetLocaleInfoHelper`
//!   (Win10 `0x18001c15c`, Win11 `0x18001e40c`, `r9d=0`).
//!
//! ## Exact Win64 ABI and algorithm (identical on Win10 RTM and Win11 24H2)
//! `int WINAPI GetStringTableEntry(UINT id, LPWSTR lpBuffer, int cchBuffer, int iIndex)`:
//! 1. Masks `id` to its low 16 bits (`movzwl %cx`, `u16` lookup key).
//! 2. Loads `winnlsres.dll` as a data-only resource file
//!    (`LOAD_LIBRARY_AS_DATAFILE` = `2`, never executing code or `DllMain`).
//! 3. Reads `RT_RCDATA` (`10`) ID `1` as a flat little-endian `u16[]` string-ID
//!    table (`table1`), and `RT_RCDATA` (`10`) ID `2` as a sorted array of 6-byte
//!    (`3 * u16`) index records (`count = SizeofResource / 6`):
//!    `{ key_id: u16 (+0), base_offset: u16 (+2), entry_count: u16 (+4) }`.
//! 4. Binary-searches `table2[0..count]` for lower bound of `key_id == (id & 0xFFFF)`.
//!    Verifies exact key match and `0 <= iIndex < entry_count`, then reads
//!    `string_res_id = table1[base_offset + iIndex]`; returns `0` if `0`.
//! 5. Looks up `RT_STRING` (`6`), block `(string_res_id >> 4) + 1`, slot
//!    `string_res_id & 0xF` (in `winnlsres.dll`, or in guest MUI satellite
//!    `%SystemRoot%\System32\<user-ui-locale>\winnlsres.dll.mui` when split).
//! 6. If the string length is `0`, returns `0` without writing `lpBuffer`.
//!    Otherwise copies `copy_len = min(entry_len, cchBuffer - 1)` UTF-16 code
//!    units into `lpBuffer`, writes a NUL terminator at `lpBuffer[copy_len]`,
//!    and returns `copy_len`.
//!
//! # Excluded export (remains Wine 12 exception thunk)
//! - `GetFallbackDisplayName` (Win10 RTM `#480` RVA `0xa0810`; Win11 24H2 `#590`
//!   RVA `0xc2600`): dereferences private `PLOC_HASH` pointers at conflicting
//!   build-specific offsets (`+0x20`/`+0x28` on Win10 RTM vs `+0x28`/`+0x30` on
//!   Win11 24H2) and indexes `LOCALE_FIXED` (`+0xec` for `LANG_ENGLISH`, `+0xf0`
//!   otherwise) into `locale.nls`'s raw string pool. This directly conflicts
//!   across x64 Windows versions and is incompatible with
//!   `kernel32::string::internal::NlsValidateLocale`'s flat `0x148`-byte Wine
//!   `NLS_LOCALE_DATA` record. It remains an unsupported exception thunk.
//!
//! # Scope and safety invariants
//! - Strictly guest-local: reads `%SystemRoot%\System32\winnlsres.dll` (and
//!   optional `%SystemRoot%\System32\<locale>\winnlsres.dll.mui`) only as
//!   bounded regular disk data files via `kernel32::file`, parses PE32/PE32+
//!   resources in checked Rust, and never maps executable pages or runs code.
//! - Zero invented fallback strings: missing, oversized, or malformed resource
//!   files or absent entries return `0` without fabricating text.
//! - Private bounded state: single-slot parsed index cache bounded by
//!   `MAX_WINNLSRES_FILE_BYTES`; mutex is never held across guest VFS I/O,
//!   system-directory/locale queries, or guest memory writes.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::os::unix::fs::FileExt;
use std::sync::Mutex;

use crate::kernel32::file::{create_file, get_file, FileKind, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::guest;
use crate::kernel32::string::{GetUserDefaultUILanguage, LCIDToLocaleName};
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threads::CloseHandle;
use crate::teb;
use crate::types::LPWSTR;

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const MAX_SYS_DIR_CHARS: usize = 0x209;
const MAX_LOCALE_NAME_CHARS: usize = 85;
const MAX_WINNLSRES_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_RSRC_DIR_ENTRIES: usize = 4096;
const MAX_RCDATA_TABLE_BYTES: usize = 512 * 1024;
const MAX_STRING_BLOCK_BYTES: usize = 256 * 1024;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550; // "PE\0\0"
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const RT_STRING_TYPE: u32 = 6;
const RT_RCDATA_TYPE: u32 = 10;
const RCDATA_STRING_IDS_RES: u32 = 1;
const RCDATA_INDEX_TABLE_RES: u32 = 2;
const LANG_NEUTRAL: u16 = 0x0000;
const LANG_EN_US: u16 = 0x0409;

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[derive(Clone, Copy)]
struct PeSection {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_ptr: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IndexEntry {
    key_id: u16,
    base_offset: u16,
    entry_count: u16,
}

struct CachedWinnlsIndex {
    path: String,
    preferred_lang: u16,
    raw_bytes: Vec<u8>,
    table1_ids: Vec<u16>,
    table2_entries: Vec<IndexEntry>,
}

static WINNLSRES_CACHE: Mutex<Option<CachedWinnlsIndex>> = Mutex::new(None);

#[inline]
fn rd_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let s = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rva_to_slice<'a>(
    bytes: &'a [u8],
    sections: &[PeSection],
    rva: u32,
    len: usize,
) -> Option<&'a [u8]> {
    if len == 0 {
        return None;
    }
    for sec in sections {
        let Some(off_u32) = rva.checked_sub(sec.virtual_address) else {
            continue;
        };
        let off = off_u32 as usize;
        let raw_size = sec.raw_size as usize;
        let mapped_limit = if sec.virtual_size != 0 {
            raw_size.min(sec.virtual_size as usize)
        } else {
            raw_size
        };
        if off >= mapped_limit {
            continue;
        }
        if off.checked_add(len)? > mapped_limit {
            return None;
        }
        let file_start = (sec.raw_ptr as usize).checked_add(off)?;
        let file_end = file_start.checked_add(len)?;
        return bytes.get(file_start..file_end);
    }
    None
}

struct PeResourceImage<'a> {
    bytes: &'a [u8],
    sections: Vec<PeSection>,
    rsrc: &'a [u8],
}

impl<'a> PeResourceImage<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < 64 || rd_u16(bytes, 0)? != IMAGE_DOS_SIGNATURE {
            return None;
        }
        let pe_off = rd_u32(bytes, 0x3C)? as usize;
        if pe_off < 64 || rd_u32(bytes, pe_off)? != IMAGE_NT_SIGNATURE {
            return None;
        }
        let num_sections = rd_u16(bytes, pe_off.checked_add(6)?)? as usize;
        if num_sections == 0 || num_sections > MAX_PE_SECTIONS {
            return None;
        }
        let size_of_opt = rd_u16(bytes, pe_off.checked_add(20)?)? as usize;
        let opt_off = pe_off.checked_add(24)?;
        let sec_off = opt_off.checked_add(size_of_opt)?;
        let sec_bytes = num_sections.checked_mul(40)?;
        if sec_off.checked_add(sec_bytes)? > bytes.len() {
            return None;
        }

        if size_of_opt < 2 {
            return None;
        }
        let magic = rd_u16(bytes, opt_off)?;
        let (num_rva_rel, dd_rel) = match magic {
            IMAGE_NT_OPTIONAL_HDR32_MAGIC => (92usize, 96usize),
            IMAGE_NT_OPTIONAL_HDR64_MAGIC => (108usize, 112usize),
            _ => return None,
        };
        if dd_rel.checked_add(24)? > size_of_opt {
            return None;
        }
        let num_rva = rd_u32(bytes, opt_off.checked_add(num_rva_rel)?)?;
        if num_rva <= 2 {
            return None;
        }
        let rsrc_dd_off = opt_off.checked_add(dd_rel)?.checked_add(16)?;
        let rsrc_rva = rd_u32(bytes, rsrc_dd_off)?;
        let rsrc_size = rd_u32(bytes, rsrc_dd_off.checked_add(4)?)? as usize;
        if rsrc_rva == 0 || rsrc_size < 16 {
            return None;
        }

        let mut sections = Vec::new();
        sections.try_reserve_exact(num_sections).ok()?;
        for i in 0..num_sections {
            let s = sec_off + i * 40;
            sections.push(PeSection {
                virtual_size: rd_u32(bytes, s + 8)?,
                virtual_address: rd_u32(bytes, s + 12)?,
                raw_size: rd_u32(bytes, s + 16)?,
                raw_ptr: rd_u32(bytes, s + 20)?,
            });
        }

        let rsrc = rva_to_slice(bytes, &sections, rsrc_rva, rsrc_size)?;
        Some(Self {
            bytes,
            sections,
            rsrc,
        })
    }

    fn find_id_entry(&self, dir_off: usize, target_id: u32) -> Option<u32> {
        let named = rd_u16(self.rsrc, dir_off.checked_add(12)?)? as usize;
        let id_count = rd_u16(self.rsrc, dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(id_count)?;
        if total > MAX_RSRC_DIR_ENTRIES {
            return None;
        }
        let entries_base = dir_off.checked_add(16)?;
        let total_bytes = total.checked_mul(8)?;
        if entries_base.checked_add(total_bytes)? > self.rsrc.len() {
            return None;
        }
        let id_base = entries_base.checked_add(named.checked_mul(8)?)?;
        for i in 0..id_count {
            let e = id_base + i * 8;
            let name_or_id = rd_u32(self.rsrc, e)?;
            if (name_or_id & 0x8000_0000) == 0 && name_or_id == target_id {
                return rd_u32(self.rsrc, e + 4);
            }
        }
        None
    }

    fn pick_lang_data_entry(
        &self,
        lang_dir_off: usize,
        preferred_lang: u16,
        prefer_neutral_first: bool,
    ) -> Option<usize> {
        let named = rd_u16(self.rsrc, lang_dir_off.checked_add(12)?)? as usize;
        let id_count = rd_u16(self.rsrc, lang_dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(id_count)?;
        if id_count == 0 || total > MAX_RSRC_DIR_ENTRIES {
            return None;
        }
        let entries_base = lang_dir_off.checked_add(16)?;
        if entries_base.checked_add(total.checked_mul(8)?)? > self.rsrc.len() {
            return None;
        }
        let id_base = entries_base.checked_add(named.checked_mul(8)?)?;

        let mut exact_pref: Option<usize> = None;
        let mut en_us: Option<usize> = None;
        let mut neutral: Option<usize> = None;
        let mut first_valid: Option<usize> = None;

        for i in 0..id_count {
            let e = id_base + i * 8;
            let lang_raw = rd_u32(self.rsrc, e)?;
            let data_field = rd_u32(self.rsrc, e + 4)?;
            if (lang_raw & 0x8000_0000) != 0 || (data_field & 0x8000_0000) != 0 {
                continue;
            }
            let data_off = data_field as usize;
            if data_off.checked_add(16)? > self.rsrc.len() {
                continue;
            }
            let lang_id = (lang_raw & 0xFFFF) as u16;
            if first_valid.is_none() {
                first_valid = Some(data_off);
            }
            if preferred_lang != 0 && lang_id == preferred_lang && exact_pref.is_none() {
                exact_pref = Some(data_off);
            }
            if lang_id == LANG_EN_US && en_us.is_none() {
                en_us = Some(data_off);
            }
            if lang_id == LANG_NEUTRAL && neutral.is_none() {
                neutral = Some(data_off);
            }
        }

        if prefer_neutral_first {
            neutral.or(exact_pref).or(en_us).or(first_valid)
        } else {
            exact_pref.or(en_us).or(neutral).or(first_valid)
        }
    }

    fn load_resource_slice(
        &self,
        res_type: u32,
        res_id: u32,
        preferred_lang: u16,
        prefer_neutral_first: bool,
        min_bytes: usize,
        max_bytes: usize,
    ) -> Option<&'a [u8]> {
        let type_entry = self.find_id_entry(0, res_type)?;
        if (type_entry & 0x8000_0000) == 0 {
            return None;
        }
        let name_dir_off = (type_entry & 0x7FFF_FFFF) as usize;

        let name_entry = self.find_id_entry(name_dir_off, res_id)?;
        if (name_entry & 0x8000_0000) == 0 {
            return None;
        }
        let lang_dir_off = (name_entry & 0x7FFF_FFFF) as usize;

        let data_entry_off =
            self.pick_lang_data_entry(lang_dir_off, preferred_lang, prefer_neutral_first)?;
        let data_rva = rd_u32(self.rsrc, data_entry_off)?;
        let data_size = rd_u32(self.rsrc, data_entry_off.checked_add(4)?)? as usize;
        if data_size < min_bytes || data_size > max_bytes {
            return None;
        }
        rva_to_slice(self.bytes, &self.sections, data_rva, data_size)
    }

    fn load_rcdata_tables(&self, preferred_lang: u16) -> Option<(Vec<u16>, Vec<IndexEntry>)> {
        let t1_bytes = self.load_resource_slice(
            RT_RCDATA_TYPE,
            RCDATA_STRING_IDS_RES,
            preferred_lang,
            true,
            2,
            MAX_RCDATA_TABLE_BYTES,
        )?;
        let t2_bytes = self.load_resource_slice(
            RT_RCDATA_TYPE,
            RCDATA_INDEX_TABLE_RES,
            preferred_lang,
            true,
            6,
            MAX_RCDATA_TABLE_BYTES,
        )?;

        let n1 = t1_bytes.len() / 2;
        let mut table1 = Vec::new();
        table1.try_reserve_exact(n1).ok()?;
        for i in 0..n1 {
            table1.push(rd_u16(t1_bytes, i * 2)?);
        }

        // Retail Win10/Win11 computes count = SizeofResource(RT_RCDATA #2) / 6.
        let n2 = t2_bytes.len() / 6;
        if n2 == 0 {
            return None;
        }
        let mut table2 = Vec::new();
        table2.try_reserve_exact(n2).ok()?;
        for i in 0..n2 {
            let off = i * 6;
            table2.push(IndexEntry {
                key_id: rd_u16(t2_bytes, off)?,
                base_offset: rd_u16(t2_bytes, off + 2)?,
                entry_count: rd_u16(t2_bytes, off + 4)?,
            });
        }
        Some((table1, table2))
    }

    /// Loads `RT_STRING` resource `res_id`, returning `Some(units)` with at
    /// most `max_units` UTF-16 code units (possibly empty when `max_units == 0`
    /// and the resource entry itself is non-empty), or `None` if absent/empty.
    fn load_string_units(
        &self,
        res_id: u16,
        max_units: usize,
        preferred_lang: u16,
    ) -> Option<Vec<u16>> {
        let block_id = ((res_id as u32) >> 4) + 1;
        let block = self.load_resource_slice(
            RT_STRING_TYPE,
            block_id,
            preferred_lang,
            false,
            2,
            MAX_STRING_BLOCK_BYTES,
        )?;

        let slot = (res_id & 0x0F) as usize;
        let mut pos = 0usize;
        for idx in 0..=slot {
            let entry_len = rd_u16(block, pos)? as usize;
            pos = pos.checked_add(2)?;
            let entry_bytes = entry_len.checked_mul(2)?;
            let next_pos = pos.checked_add(entry_bytes)?;
            if next_pos > block.len() {
                return None;
            }
            if idx == slot {
                if entry_len == 0 {
                    return None;
                }
                let take = entry_len.min(max_units);
                let mut units = Vec::new();
                units.try_reserve_exact(take).ok()?;
                for i in 0..take {
                    units.push(rd_u16(block, pos + i * 2)?);
                }
                return Some(units);
            }
            pos = next_pos;
        }
        None
    }
}

fn lookup_string_res_id(
    table2: &[IndexEntry],
    table1: &[u16],
    target_id: u16,
    index: i32,
) -> Option<u16> {
    if index < 0 || table2.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = table2.len();
    while lo < hi {
        let mid = lo + ((hi - lo) >> 1);
        if table2[mid].key_id < target_id {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let entry = *table2.get(lo)?;
    if entry.key_id != target_id {
        return None;
    }
    let idx = index as usize;
    if idx >= entry.entry_count as usize {
        return None;
    }
    let slot = (entry.base_offset as usize).checked_add(idx)?;
    let res_id = *table1.get(slot)?;
    if res_id == 0 {
        return None;
    }
    Some(res_id)
}

fn clear_cache() {
    let mut guard = WINNLSRES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

fn resolve_string_res_id(
    dll_path: &str,
    pe_bytes: &[u8],
    preferred_lang: u16,
    target_id: u16,
    index: i32,
) -> Option<u16> {
    {
        let guard = WINNLSRES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            if cached.preferred_lang == preferred_lang
                && cached.path == dll_path
                && cached.raw_bytes.as_slice() == pe_bytes
            {
                return lookup_string_res_id(
                    &cached.table2_entries,
                    &cached.table1_ids,
                    target_id,
                    index,
                );
            }
        }
    }

    let parsed = PeResourceImage::parse(pe_bytes)
        .and_then(|img| img.load_rcdata_tables(preferred_lang));
    let Some((table1_ids, table2_entries)) = parsed else {
        clear_cache();
        return None;
    };
    let result = lookup_string_res_id(&table2_entries, &table1_ids, target_id, index);

    let mut raw_copy = Vec::new();
    if raw_copy.try_reserve_exact(pe_bytes.len()).is_ok() {
        raw_copy.extend_from_slice(pe_bytes);
        let mut guard = WINNLSRES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedWinnlsIndex {
            path: dll_path.to_owned(),
            preferred_lang,
            raw_bytes: raw_copy,
            table1_ids,
            table2_entries,
        });
    }
    result
}

unsafe fn system_dir_trimmed() -> Option<String> {
    let _preserve = LastErrorGuard::save();
    let mut sys_buf = [0u16; MAX_SYS_DIR_CHARS];
    let sys_len = GetSystemDirectoryW(sys_buf.as_mut_ptr(), sys_buf.len() as u32) as usize;
    if sys_len == 0 || sys_len >= sys_buf.len() {
        return None;
    }
    let sys_dir = String::from_utf16(&sys_buf[..sys_len]).ok()?;
    let trimmed = sys_dir.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

unsafe fn read_guest_disk_file(win_path: &str) -> Option<Vec<u8>> {
    let _preserve = LastErrorGuard::save();
    let handle = create_file(
        win_path,
        GENERIC_READ,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    )
    .ok()?;
    let file_obj = get_file(handle);
    let _ = CloseHandle(handle);
    let file_obj = file_obj.filter(|f| f.kind == FileKind::Disk)?;
    let meta = file_obj.file().metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let file_len = meta.len();
    if !(64..=MAX_WINNLSRES_FILE_BYTES).contains(&file_len) {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(file_len as usize).ok()?;
    buf.resize(file_len as usize, 0);
    file_obj.file().read_exact_at(&mut buf, 0).ok()?;
    Some(buf)
}

unsafe fn user_ui_locale_tag(preferred_lang: u16) -> Option<String> {
    if preferred_lang == 0 {
        return None;
    }
    let _preserve = LastErrorGuard::save();
    let mut name_buf = [0u16; MAX_LOCALE_NAME_CHARS];
    let n = LCIDToLocaleName(
        u32::from(preferred_lang),
        name_buf.as_mut_ptr(),
        name_buf.len() as i32,
        0,
    );
    if n <= 1 || (n as usize) > name_buf.len() {
        return None;
    }
    let tag = String::from_utf16(&name_buf[..(n as usize - 1)]).ok()?;
    if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    Some(tag)
}

unsafe fn load_string_from_pe_or_mui(
    sys_dir: &str,
    pe_bytes: &[u8],
    string_res_id: u16,
    max_units: usize,
    preferred_lang: u16,
) -> Option<Vec<u16>> {
    if let Some(units) = PeResourceImage::parse(pe_bytes)
        .and_then(|img| img.load_string_units(string_res_id, max_units, preferred_lang))
    {
        return Some(units);
    }
    let tag = user_ui_locale_tag(preferred_lang)?;
    let mui_path = format!("{sys_dir}\\{tag}\\winnlsres.dll.mui");
    let mui_bytes = read_guest_disk_file(&mui_path)?;
    PeResourceImage::parse(&mui_bytes)?
        .load_string_units(string_res_id, max_units, preferred_lang)
}

// ---------------------------------------------------------------------------
// Exported Win64 API (re-exported via misc/kernelbase.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `int WINAPI GetStringTableEntry(UINT id, LPWSTR lpBuffer, int cchBuffer, int iIndex)`
///
/// Resolves `(id & 0xFFFF, iIndex)` through guest-supplied
/// `%SystemRoot%\System32\winnlsres.dll` `RT_RCDATA` (`#1`, `#2`) index tables
/// and `RT_STRING` resources (or split `<user-ui-locale>\winnlsres.dll.mui`),
/// writing up to `cchBuffer - 1` UTF-16 code units plus a NUL terminator into
/// `lpBuffer`. Returns the number of WCHARs copied (excluding NUL), or `0` on
/// any failure. Never invents fallback strings.
pub unsafe extern "win64" fn GetStringTableEntry(
    id: u32,
    lp_buffer: LPWSTR,
    cch_buffer: i32,
    index: i32,
) -> i32 {
    if lp_buffer.is_null() || cch_buffer <= 0 || index < 0 {
        return 0;
    }
    let target_id = (id & 0xFFFF) as u16;
    let Some(sys_dir) = system_dir_trimmed() else {
        clear_cache();
        return 0;
    };
    let dll_path = format!("{sys_dir}\\winnlsres.dll");
    let Some(pe_bytes) = read_guest_disk_file(&dll_path) else {
        clear_cache();
        return 0;
    };
    let preferred_lang = {
        let _preserve = LastErrorGuard::save();
        GetUserDefaultUILanguage()
    };

    let Some(string_res_id) =
        resolve_string_res_id(&dll_path, &pe_bytes, preferred_lang, target_id, index)
    else {
        return 0;
    };

    let max_units = (cch_buffer as usize) - 1;
    let Some(units) =
        load_string_from_pe_or_mui(&sys_dir, &pe_bytes, string_res_id, max_units, preferred_lang)
    else {
        return 0;
    };

    let Some(out_len_bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return 0;
    };
    let mut out_bytes = Vec::new();
    if out_bytes.try_reserve_exact(out_len_bytes).is_err() {
        return 0;
    }
    for u in &units {
        out_bytes.extend_from_slice(&u.to_le_bytes());
    }
    out_bytes.extend_from_slice(&0u16.to_le_bytes());

    if guest::write(lp_buffer, &out_bytes).is_err() {
        return 0;
    }
    units.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::ptr::null_mut;
    use std::sync::Arc;

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::strings::from_wide;
    use crate::types::TRUE;

    const PAGE_STRIDE: usize = 0x4000;

    fn encode_table1(ids: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(ids.len() * 2);
        for &v in ids {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn encode_table2(entries: &[(u16, u16, u16)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(entries.len() * 6);
        for &(k, base, cnt) in entries {
            out.extend_from_slice(&k.to_le_bytes());
            out.extend_from_slice(&base.to_le_bytes());
            out.extend_from_slice(&cnt.to_le_bytes());
        }
        out
    }

    /// Builds a valid synthetic PE32 or PE32+ resource-only DLL containing
    /// optional `RT_STRING` blocks and optional `RT_RCDATA` resources.
    fn build_synthetic_winnlsres_pe(
        pe32_plus: bool,
        lang_id: u16,
        rcdata_entries: &[(u32, &[u8])],
        string_entries: &[(u16, &str)],
    ) -> Vec<u8> {
        let mut blocks: BTreeMap<u16, [&str; 16]> = BTreeMap::new();
        for &(id, text) in string_entries {
            let block_id = (id >> 4) + 1;
            let slot = (id & 0x0F) as usize;
            let arr = blocks.entry(block_id).or_insert([""; 16]);
            arr[slot] = text;
        }

        let put16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };

        const RSRC_RVA: u32 = 0x1000;
        const RSRC_RAW_OFF: usize = 0x200;

        let has_strings = !blocks.is_empty();
        let has_rcdata = !rcdata_entries.is_empty();
        let num_types = usize::from(has_strings) + usize::from(has_rcdata);
        let mut cursor = 16 + num_types * 8;

        let str_name_dir_off = if has_strings {
            let off = cursor;
            cursor += 16 + blocks.len() * 8;
            Some(off)
        } else {
            None
        };
        let rc_name_dir_off = if has_rcdata {
            let off = cursor;
            cursor += 16 + rcdata_entries.len() * 8;
            Some(off)
        } else {
            None
        };

        let total_leaves = blocks.len() + rcdata_entries.len();
        let lang_dirs_base = cursor;
        cursor += total_leaves * 24;
        let data_entries_base = cursor;
        cursor += total_leaves * 16;
        let blobs_base = (cursor + 3) & !3;

        let mut rsrc = vec![0u8; blobs_base];

        // Level 0: Root directory (ID entries sorted ascending: 6 then 10)
        put16(&mut rsrc, 14, num_types as u16);
        let mut type_slot = 0usize;
        if let Some(off) = str_name_dir_off {
            put32(&mut rsrc, 16 + type_slot * 8, RT_STRING_TYPE);
            put32(&mut rsrc, 20 + type_slot * 8, 0x8000_0000 | (off as u32));
            type_slot += 1;
        }
        if let Some(off) = rc_name_dir_off {
            put32(&mut rsrc, 16 + type_slot * 8, RT_RCDATA_TYPE);
            put32(&mut rsrc, 20 + type_slot * 8, 0x8000_0000 | (off as u32));
        }

        let mut leaf_idx = 0usize;

        if let Some(name_dir_off) = str_name_dir_off {
            put16(&mut rsrc, name_dir_off + 14, blocks.len() as u16);
            for (i, (&block_id, strings)) in blocks.iter().enumerate() {
                let lang_dir_off = lang_dirs_base + leaf_idx * 24;
                let data_entry_off = data_entries_base + leaf_idx * 16;
                leaf_idx += 1;

                put32(&mut rsrc, name_dir_off + 16 + i * 8, block_id as u32);
                put32(
                    &mut rsrc,
                    name_dir_off + 20 + i * 8,
                    0x8000_0000 | (lang_dir_off as u32),
                );
                put16(&mut rsrc, lang_dir_off + 14, 1);
                put32(&mut rsrc, lang_dir_off + 16, lang_id as u32);
                put32(&mut rsrc, lang_dir_off + 20, data_entry_off as u32);

                while rsrc.len() % 4 != 0 {
                    rsrc.push(0);
                }
                let blob_off = rsrc.len() as u32;
                for &s in strings {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    rsrc.extend_from_slice(&(units.len() as u16).to_le_bytes());
                    for u in units {
                        rsrc.extend_from_slice(&u.to_le_bytes());
                    }
                }
                let blob_len = (rsrc.len() as u32) - blob_off;
                put32(&mut rsrc, data_entry_off, RSRC_RVA + blob_off);
                put32(&mut rsrc, data_entry_off + 4, blob_len);
            }
        }

        if let Some(name_dir_off) = rc_name_dir_off {
            put16(&mut rsrc, name_dir_off + 14, rcdata_entries.len() as u16);
            for (i, &(rc_id, payload)) in rcdata_entries.iter().enumerate() {
                let lang_dir_off = lang_dirs_base + leaf_idx * 24;
                let data_entry_off = data_entries_base + leaf_idx * 16;
                leaf_idx += 1;

                put32(&mut rsrc, name_dir_off + 16 + i * 8, rc_id);
                put32(
                    &mut rsrc,
                    name_dir_off + 20 + i * 8,
                    0x8000_0000 | (lang_dir_off as u32),
                );
                put16(&mut rsrc, lang_dir_off + 14, 1);
                put32(&mut rsrc, lang_dir_off + 16, lang_id as u32);
                put32(&mut rsrc, lang_dir_off + 20, data_entry_off as u32);

                while rsrc.len() % 4 != 0 {
                    rsrc.push(0);
                }
                let blob_off = rsrc.len() as u32;
                rsrc.extend_from_slice(payload);
                let blob_len = payload.len() as u32;
                put32(&mut rsrc, data_entry_off, RSRC_RVA + blob_off);
                put32(&mut rsrc, data_entry_off + 4, blob_len);
            }
        }

        let rsrc_vsize = rsrc.len() as u32;
        let rsrc_raw_size = ((rsrc.len() + 0x1FF) & !0x1FF) as u32;
        let size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFF) & !0xFFF);

        let mut pe = vec![0u8; RSRC_RAW_OFF + rsrc_raw_size as usize];
        pe[0] = b'M';
        pe[1] = b'Z';
        put32(&mut pe, 0x3C, 0x40);
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");

        let (machine, opt_size, opt_magic, num_rva_rel, dd_rel): (u16, u16, u16, usize, usize) =
            if pe32_plus {
                (0x8664, 240, IMAGE_NT_OPTIONAL_HDR64_MAGIC, 108, 112)
            } else {
                (0x014C, 224, IMAGE_NT_OPTIONAL_HDR32_MAGIC, 92, 96)
            };
        put16(&mut pe, 0x44, machine);
        put16(&mut pe, 0x46, 1);
        put16(&mut pe, 0x54, opt_size);
        put16(&mut pe, 0x56, 0x2102);

        let opt_off = 0x58usize;
        put16(&mut pe, opt_off, opt_magic);
        put32(&mut pe, opt_off + 56, size_of_image);
        put32(&mut pe, opt_off + 60, RSRC_RAW_OFF as u32);
        put32(&mut pe, opt_off + num_rva_rel, 16);
        put32(&mut pe, opt_off + dd_rel + 16, RSRC_RVA);
        put32(&mut pe, opt_off + dd_rel + 20, rsrc_vsize);

        let sec_off = opt_off + opt_size as usize;
        pe[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
        put32(&mut pe, sec_off + 8, rsrc_vsize);
        put32(&mut pe, sec_off + 12, RSRC_RVA);
        put32(&mut pe, sec_off + 16, rsrc_raw_size);
        put32(&mut pe, sec_off + 20, RSRC_RAW_OFF as u32);
        put32(&mut pe, sec_off + 36, 0x4000_0040);

        pe[RSRC_RAW_OFF..RSRC_RAW_OFF + rsrc.len()].copy_from_slice(&rsrc);
        pe
    }

    #[test]
    fn export_registered_named_only_and_fallback_remains_stub() {
        let _: unsafe extern "win64" fn(u32, LPWSTR, i32, i32) -> i32 = GetStringTableEntry;

        let p_ste =
            crate::lookup("kernelbase.dll", "GetStringTableEntry").expect("GetStringTableEntry");
        assert_eq!(p_ste, GetStringTableEntry as *const ());
        assert!(!crate::is_wine_stub(p_ste));

        // Named-only in Wine 12: must not hijack Win7/Win10/Win11 ordinals.
        for ord in [299u16, 650, 800] {
            if let Some(fp) = crate::lookup_ordinal("kernelbase.dll", ord) {
                assert_ne!(fp, p_ste, "ordinal #{ord} must not alias GetStringTableEntry");
            }
        }

        // GetFallbackDisplayName has conflicting PLOC_HASH layouts and remains a stub.
        let p_fb = crate::lookup("kernelbase.dll", "GetFallbackDisplayName")
            .expect("GetFallbackDisplayName");
        assert!(crate::is_wine_stub(p_fb));
    }

    #[test]
    fn missing_corrupt_invalid_and_guard_boundaries_never_fabricate() {
        let mount = crate::path::tests::temp_mount(r"C:\Windows\System32");
        let dll_path = mount.root.join("winnlsres.dll");

        let t1 = encode_table1(&[
            0x0101, // [0] valid string
            0x0000, // [1] zero res_id -> fail
            0x0999, // [2] missing RT_STRING block -> fail
            0x0102, // [3] empty string slot -> fail
        ]);
        let t2 = encode_table2(&[
            (244, 0, 4),   // valid 4-slot entry
            (500, 100, 2), // out-of-bounds base_offset into table1
        ]);
        let mut valid_pe = build_synthetic_winnlsres_pe(
            true,
            LANG_EN_US,
            &[(1, &t1), (2, &t2)],
            &[(0x0101, "United States")],
        );

        unsafe {
            teb::set_last_error(0x2000_1234);
            let mut out = [0xBEEFu16; 32];

            // 1. Missing winnlsres.dll -> 0, buffer untouched, LastError preserved.
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 0), 0);
            assert_eq!(out[0], 0xBEEF);
            assert_eq!(teb::last_error(), 0x2000_1234);

            // 2. Non-PE garbage & truncated PE -> 0.
            std::fs::write(&dll_path, b"not a valid PE resource file").unwrap();
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 0), 0);
            assert_eq!(out[0], 0xBEEF);

            std::fs::write(&dll_path, &valid_pe[..0x240]).unwrap();
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 0), 0);

            // 3. Corrupt PE signature -> 0.
            valid_pe[0x40] = b'X';
            std::fs::write(&dll_path, &valid_pe).unwrap();
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 0), 0);
            valid_pe[0x40] = b'P';

            // 4. PE missing RT_RCDATA #1 or #2 -> 0.
            let missing_t2 = build_synthetic_winnlsres_pe(
                true,
                LANG_EN_US,
                &[(1, &t1)],
                &[(0x0101, "United States")],
            );
            std::fs::write(&dll_path, &missing_t2).unwrap();
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 0), 0);

            // 5. Valid PE: invalid IDs, indices, zero/missing slots, bad buffers.
            std::fs::write(&dll_path, &valid_pe).unwrap();
            assert_eq!(GetStringTableEntry(999, out.as_mut_ptr(), 32, 0), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, -1), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, i32::MIN), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 4), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 1), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 2), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 32, 3), 0);
            assert_eq!(GetStringTableEntry(500, out.as_mut_ptr(), 32, 0), 0);
            assert_eq!(GetStringTableEntry(244, null_mut(), 32, 0), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), 0, 0), 0);
            assert_eq!(GetStringTableEntry(244, out.as_mut_ptr(), -8, 0), 0);
            assert_eq!(out[0], 0xBEEF);

            // 6. 0x4000 guard-page and PAGE_READONLY output checks.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 3,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pages.is_null());
            let rw_page = pages.cast::<u8>();
            let guard_page = rw_page.add(PAGE_STRIDE);
            let ro_page = rw_page.add(PAGE_STRIDE * 2);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard_page.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            assert_eq!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                TRUE
            );

            // Direct PAGE_NOACCESS, PAGE_READONLY, and RW->NOACCESS straddle fail cleanly.
            assert_eq!(GetStringTableEntry(244, guard_page.cast(), 32, 0), 0);
            assert_eq!(GetStringTableEntry(244, ro_page.cast(), 32, 0), 0);
            let pre_guard = guard_page.sub(4);
            std::ptr::write_bytes(pre_guard, 0xCC, 4);
            assert_eq!(GetStringTableEntry(244, pre_guard.cast(), 32, 0), 0);
            assert_eq!(std::slice::from_raw_parts(pre_guard, 4), &[0xCC; 4]);

            // Exact fit immediately before the 0x4000 guard page succeeds ("United States" = 13 + NUL = 28 bytes).
            let exact_fit = guard_page.sub(28);
            assert_eq!(GetStringTableEntry(244, exact_fit.cast(), 32, 0), 13);
            assert_eq!(from_wide(exact_fit.cast()), "United States");

            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x2000_1234);
        }
    }

    #[test]
    fn resolves_pe64_pe32_truncation_unaligned_mui_swap_and_concurrency() {
        let mount = crate::path::tests::temp_mount(r"C:\Windows\System32");
        let dll_path = mount.root.join("winnlsres.dll");

        // Sorted table2 keys: 0x00F4 (244), 0x0407 (1031), 0x0409 (1033)
        let t1 = encode_table1(&[
            0, 0, 0, 0, 0, 0x0205, 0x0206, // key 244 (base 0, count 7): slots 5 & 6
            0x0210, // key 0x0407 (base 7, count 1)
            0x0211, // key 0x0409 (base 8, count 1)
        ]);
        let t2 = encode_table2(&[(244, 0, 7), (0x0407, 7, 1), (0x0409, 8, 1)]);
        let pe64 = build_synthetic_winnlsres_pe(
            true,
            LANG_EN_US,
            &[(1, &t1), (2, &t2)],
            &[
                (0x0205, "United States"),
                (0x0206, "United States of America"),
                (0x0210, "Deutsch (\u{00D6}sterreich)"),
                (0x0211, "English (United States)"),
            ],
        );
        std::fs::write(&dll_path, &pe64).unwrap();

        unsafe {
            let mut buf = [0u16; 64];

            // First, middle, last binary-search hits + high-16-bit masking.
            assert_eq!(GetStringTableEntry(244, buf.as_mut_ptr(), 64, 5), 13);
            assert_eq!(from_wide(buf.as_ptr()), "United States");
            assert_eq!(GetStringTableEntry(0xABCD_00F4, buf.as_mut_ptr(), 64, 6), 24);
            assert_eq!(from_wide(buf.as_ptr()), "United States of America");
            assert_eq!(GetStringTableEntry(0x0407, buf.as_mut_ptr(), 64, 0), 20);
            assert_eq!(from_wide(buf.as_ptr()), "Deutsch (\u{00D6}sterreich)");
            assert_eq!(GetStringTableEntry(0x0409, buf.as_mut_ptr(), 64, 0), 23);
            assert_eq!(from_wide(buf.as_ptr()), "English (United States)");

            // Truncation to cchBuffer - 1 and cchBuffer == 1 NUL-only write.
            let mut small = [0xAAAAu16; 8];
            assert_eq!(GetStringTableEntry(244, small.as_mut_ptr(), 6, 5), 5);
            assert_eq!(from_wide(small.as_ptr()), "Unite");
            assert_eq!(small[6], 0xAAAA);

            let mut one = [0xAAAAu16; 2];
            assert_eq!(GetStringTableEntry(244, one.as_mut_ptr(), 1, 5), 0);
            assert_eq!(one[0], 0);
            assert_eq!(one[1], 0xAAAA);

            // Odd-byte unaligned destination buffer preserves surrounding sentinels.
            let mut raw = [0xA5u8; 64];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetStringTableEntry(244, unaligned, 20, 5), 13);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(raw[29], 0xA5);
            let mut decoded = [0u16; 14];
            for (i, slot) in decoded.iter_mut().enumerate() {
                *slot = u16::from_le_bytes([raw[1 + i * 2], raw[2 + i * 2]]);
            }
            assert_eq!(decoded[13], 0);
            assert_eq!(String::from_utf16(&decoded[..13]).unwrap(), "United States");

            // Concurrent readers against cached parsed table.
            let barrier = Arc::new(std::sync::Barrier::new(4));
            let mut threads = Vec::new();
            for t in 0..4u32 {
                let b = Arc::clone(&barrier);
                threads.push(std::thread::spawn(move || {
                    b.wait();
                    let mut local = [0u16; 64];
                    for _ in 0..16 {
                        if t % 2 == 0 {
                            assert_eq!(GetStringTableEntry(244, local.as_mut_ptr(), 64, 5), 13);
                            assert_eq!(from_wide(local.as_ptr()), "United States");
                        } else {
                            assert_eq!(GetStringTableEntry(0x0409, local.as_mut_ptr(), 64, 0), 23);
                            assert_eq!(from_wide(local.as_ptr()), "English (United States)");
                        }
                    }
                }));
            }
            for th in threads {
                th.join().unwrap();
            }

            // Dynamic swap to PE32 (0x10B) invalidates cache immediately.
            let t1_32 = encode_table1(&[0x0301]);
            let t2_32 = encode_table2(&[(0x040C, 0, 1)]);
            let pe32 = build_synthetic_winnlsres_pe(
                false,
                LANG_NEUTRAL,
                &[(1, &t1_32), (2, &t2_32)],
                &[(0x0301, "PE32 French")],
            );
            std::fs::write(&dll_path, &pe32).unwrap();
            assert_eq!(GetStringTableEntry(244, buf.as_mut_ptr(), 64, 5), 0);
            assert_eq!(GetStringTableEntry(0x040C, buf.as_mut_ptr(), 64, 0), 11);
            assert_eq!(from_wide(buf.as_ptr()), "PE32 French");

            // Split MUI satellite: base winnlsres.dll has RT_RCDATA only;
            // System32\<user-ui-locale>\winnlsres.dll.mui provides RT_STRING.
            let ui_lang = GetUserDefaultUILanguage();
            if let Some(tag) = user_ui_locale_tag(ui_lang) {
                let base_only = build_synthetic_winnlsres_pe(
                    true,
                    LANG_NEUTRAL,
                    &[(1, &t1_32), (2, &t2_32)],
                    &[],
                );
                let mui_only = build_synthetic_winnlsres_pe(
                    true,
                    ui_lang,
                    &[],
                    &[(0x0301, "Split MUI Entry")],
                );
                std::fs::write(&dll_path, &base_only).unwrap();
                assert_eq!(GetStringTableEntry(0x040C, buf.as_mut_ptr(), 64, 0), 0);

                let mui_dir = mount.root.join(&tag);
                std::fs::create_dir_all(&mui_dir).unwrap();
                let mui_path = mui_dir.join("winnlsres.dll.mui");
                std::fs::write(&mui_path, &mui_only).unwrap();
                assert_eq!(GetStringTableEntry(0x040C, buf.as_mut_ptr(), 64, 0), 15);
                assert_eq!(from_wide(buf.as_ptr()), "Split MUI Entry");

                std::fs::remove_file(&mui_path).unwrap();
                assert_eq!(GetStringTableEntry(0x040C, buf.as_mut_ptr(), 64, 0), 0);
            }
        }
    }
}
