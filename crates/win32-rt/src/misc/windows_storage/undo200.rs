//! Verified guest-local Win64 `windows.storage.dll!GetFileUndoText` export
//! replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `GetFileUndoText` (Wine 12 `windows.storage.spec` line 140: `@ stub GetFileUndoText`,
//!   named-only `-`; retail Windows 11 x64 `windows.storage.dll`
//!   SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, retail ord `#216`, RVA `0x2ce1c0` -> `_GetUndoText`
//!   `0x2ce2a8`; matching public `Windows.Storage.pdb`
//!   SHA-256 `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`;
//!   internal callers `CFileOperationUndoUnit::GetUndoText` at RVA `0x2ce080` and
//!   `CPropertyStoreUndoUnit::GetUndoText` at RVA `0x5829f0`; cross-corroborated by
//!   retail x64 `shell32.dll`
//!   SHA-256 `26c3eabfe46d8bec1dcecb5fefd36f1b5143f02746f592127d0330abe34770f5`
//!   importing `api-ms-win-storage-exports-internal-l1-1-0.dll!GetFileUndoText`
//!   at IAT RVA `0x5e8170` and calling it at RVA `0x25514e`).
//!
//! # Verified retail x64 ABI & numeric semantics
//! - Signature:
//!   `void WINAPI GetFileUndoText(PWSTR pszOut, UINT cchOut, int uType, UINT uOp, BOOL fUndo, PCWSTR pszSrc, PCWSTR pszDst)`
//! - Initializes `pszOut[0] = 0`, invokes `_GetUndoText(szOp[0x258], cchOut, uType, uOp, pszSrc, pszDst)`:
//!   - If `uType != 2`: loads short operation text `LoadStringW(g_hinst, uOp + 0x1030, szOp, 0x258)`
//!     without dereferencing `pszSrc` or `pszDst`.
//!   - If `uType == 2`: requires:
//!     - `uOp == 4` (rename): `pszSrc != NULL && pszDst != NULL`
//!     - `uOp == 7` (new): `pszDst != NULL`
//!     - all other `uOp`: `pszSrc != NULL`
//!     If required pointers are absent, falls back to `LoadStringW(g_hinst, uOp + 0x1030, szOp, 0x258)`.
//!     Otherwise copies up to 254 WCHARs (`StringCchCatW(..., 0xff, ...)`) of non-NULL `pszSrc` and
//!     `pszDst`, compacts each with `PathCompactPathExW(..., 0x1e, 0)`, loads detailed template
//!     `LoadStringW(g_hinst, uOp + 0x1060, szFmt, 0x50)`, formats `%1`/`%2` via
//!     `FormatMessageW(FORMAT_MESSAGE_FROM_STRING, ...)`, and copies into `szOp[0x258]`.
//! - Outer wrapper template ID:
//!   - `fUndo != 0`: `0x1044` when `uType == 1`, else `0x1043`
//!   - `fUndo == 0`: `0x105f` when `uType == 1`, else `0x105c`
//! - Loads outer template via `LoadStringW(g_hinst, outer_id, szOuter, 0x104)`; when nonzero,
//!   formats `StringCchPrintfW(pszOut, cchOut, szOuter, szOp)`.
//!
//! # Scope and limits
//! - Strictly guest-local: resolves `RT_STRING` resources from either a live loaded guest PE
//!   (`windows.storage.dll.mui` / non-builtin `windows.storage.dll`) or bounded regular disk data
//!   files (`windows.storage.dll.mui` / `windows.storage.dll`) through the guest VFS, never
//!   mapping executable code or executing `DllMain`.
//! - Zero invented fallback strings: if no resource source exists or a required resource ID is
//!   absent/corrupt, `pszOut` remains an empty NUL-terminated string.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::os::unix::fs::FileExt;
use std::ptr::{read_unaligned, write_unaligned};

use crate::crash::safe_read;
use crate::kernel32::file::{create_file, get_file, FileKind, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::{GetThreadUILanguage, GetUserDefaultUILanguage, LCIDToLocaleName};
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threads::CloseHandle;
use crate::misc::shlwapi::PathCompactPathExW;
use crate::ntdll::{resource_language_order, ResourceImage, ResourceKey};
use crate::teb;
use crate::types::{BOOL, HMODULE, LPCWSTR, LPWSTR};

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const IDS_UNDO_SHORT_BASE: u32 = 0x1030;
const IDS_UNDO_DEFAULT: u32 = 0x1043;
const IDS_UNDO_BUTTON: u32 = 0x1044;
const IDS_REDO_DEFAULT: u32 = 0x105C;
const IDS_REDO_BUTTON: u32 = 0x105F;
const IDS_UNDO_DETAIL_BASE: u32 = 0x1060;

const UNDO_TYPE_BUTTON: i32 = 1;
const UNDO_TYPE_FULL: i32 = 2;
const UNDO_OP_RENAME: u32 = 4;
const UNDO_OP_NEW: u32 = 7;

const MAX_SRC_DST_CCH: usize = 0xFF; // StringCchCatW(..., 0xff, ...) -> max 254 WCHARs + NUL
const COMPACT_MAX_CCH: u32 = 0x1E; // PathCompactPathExW(..., 0x1e, 0) -> 30 incl. NUL
const MAX_DETAIL_FMT_CCH: usize = 0x50; // LoadStringW(..., uOp + 0x1060, szFmt, 0x50)
const MAX_OP_CCH: usize = 0x258; // szOp[0x258] (600 WCHARs)
const MAX_OUTER_FMT_CCH: usize = 0x104; // LoadStringW(..., outer_id, szOuter, 0x104)
const STRSAFE_MAX_CCH: u32 = 0x7FFF_FFFF;

const MAX_SYS_DIR_CHARS: usize = 0x209;
const MAX_LOCALE_NAME_CHARS: usize = 85;
const MAX_MUI_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_RSRC_DIR_ENTRIES: usize = 4096;
const MAX_STRING_BLOCK_BYTES: usize = 256 * 1024;
const MAX_PRINTF_PAD_WIDTH: usize = 4096;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550; // "PE\0\0"
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const RT_STRING_TYPE: u32 = 6;
pub(super) const LANG_NEUTRAL: u16 = 0x0000;
pub(super) const LANG_EN_US: u16 = 0x0409;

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

/// Parses one 16-entry `RT_STRING` resource block and extracts `slot` (0..16),
/// truncating to `max_cch - 1` UTF-16 code units (matching `LoadStringW`).
fn parse_string_block_slot(block: &[u8], slot: usize, max_cch: usize) -> Option<Vec<u16>> {
    if max_cch <= 1 || slot >= 16 || block.len() < 2 {
        return None;
    }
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
            let take = entry_len.min(max_cch - 1);
            let mut units = Vec::new();
            units.try_reserve_exact(take).ok()?;
            for i in 0..take {
                let u = rd_u16(block, pos + i * 2)?;
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            if units.is_empty() {
                return None;
            }
            return Some(units);
        }
        pos = next_pos;
    }
    None
}

#[derive(Clone, Copy)]
struct PeSection {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_ptr: u32,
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

struct PeStringTable {
    bytes: Vec<u8>,
    sections: Vec<PeSection>,
    rsrc_start: usize,
    rsrc_len: usize,
}

impl PeStringTable {
    fn parse(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() < 64 || rd_u16(&bytes, 0)? != IMAGE_DOS_SIGNATURE {
            return None;
        }
        let pe_off = rd_u32(&bytes, 0x3C)? as usize;
        if pe_off < 64 || rd_u32(&bytes, pe_off)? != IMAGE_NT_SIGNATURE {
            return None;
        }
        let num_sections = rd_u16(&bytes, pe_off.checked_add(6)?)? as usize;
        if num_sections == 0 || num_sections > MAX_PE_SECTIONS {
            return None;
        }
        let size_of_opt = rd_u16(&bytes, pe_off.checked_add(20)?)? as usize;
        let opt_off = pe_off.checked_add(24)?;
        let sec_off = opt_off.checked_add(size_of_opt)?;
        let sec_bytes = num_sections.checked_mul(40)?;
        if sec_off.checked_add(sec_bytes)? > bytes.len() {
            return None;
        }
        if size_of_opt < 2 {
            return None;
        }
        let magic = rd_u16(&bytes, opt_off)?;
        let (num_rva_rel, dd_rel) = match magic {
            IMAGE_NT_OPTIONAL_HDR32_MAGIC => (92usize, 96usize),
            IMAGE_NT_OPTIONAL_HDR64_MAGIC => (108usize, 112usize),
            _ => return None,
        };
        if dd_rel.checked_add(24)? > size_of_opt {
            return None;
        }
        let num_rva = rd_u32(&bytes, opt_off.checked_add(num_rva_rel)?)?;
        if num_rva <= 2 {
            return None;
        }
        let rsrc_dd_off = opt_off.checked_add(dd_rel)?.checked_add(16)?;
        let rsrc_rva = rd_u32(&bytes, rsrc_dd_off)?;
        let rsrc_size = rd_u32(&bytes, rsrc_dd_off.checked_add(4)?)? as usize;
        if rsrc_rva == 0 || rsrc_size < 16 {
            return None;
        }

        let mut sections = Vec::new();
        sections.try_reserve_exact(num_sections).ok()?;
        for i in 0..num_sections {
            let s = sec_off + i * 40;
            sections.push(PeSection {
                virtual_size: rd_u32(&bytes, s + 8)?,
                virtual_address: rd_u32(&bytes, s + 12)?,
                raw_size: rd_u32(&bytes, s + 16)?,
                raw_ptr: rd_u32(&bytes, s + 20)?,
            });
        }

        let rsrc_slice = rva_to_slice(&bytes, &sections, rsrc_rva, rsrc_size)?;
        let rsrc_start = (rsrc_slice.as_ptr() as usize).checked_sub(bytes.as_ptr() as usize)?;
        let table = Self {
            bytes,
            sections,
            rsrc_start,
            rsrc_len: rsrc_size,
        };
        if !table.has_rt_string() {
            return None;
        }
        Some(table)
    }

    #[inline]
    fn rsrc(&self) -> &[u8] {
        &self.bytes[self.rsrc_start..self.rsrc_start + self.rsrc_len]
    }

    fn find_id_entry(&self, dir_off: usize, target_id: u32) -> Option<u32> {
        let rsrc = self.rsrc();
        let named = rd_u16(rsrc, dir_off.checked_add(12)?)? as usize;
        let id_count = rd_u16(rsrc, dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(id_count)?;
        if total > MAX_RSRC_DIR_ENTRIES {
            return None;
        }
        let entries_base = dir_off.checked_add(16)?;
        let total_bytes = total.checked_mul(8)?;
        if entries_base.checked_add(total_bytes)? > rsrc.len() {
            return None;
        }
        let id_base = entries_base.checked_add(named.checked_mul(8)?)?;
        for i in 0..id_count {
            let e = id_base + i * 8;
            let name_or_id = rd_u32(rsrc, e)?;
            if (name_or_id & 0x8000_0000) == 0 && name_or_id == target_id {
                return rd_u32(rsrc, e + 4);
            }
        }
        None
    }

    fn has_rt_string(&self) -> bool {
        let Some(type_entry) = self.find_id_entry(0, RT_STRING_TYPE) else {
            return false;
        };
        if (type_entry & 0x8000_0000) == 0 {
            return false;
        }
        let name_dir_off = (type_entry & 0x7FFF_FFFF) as usize;
        name_dir_off.checked_add(16).is_some_and(|e| e <= self.rsrc_len)
    }

    fn pick_lang_data_entry(&self, lang_dir_off: usize, lang_order: &[u16]) -> Option<usize> {
        let rsrc = self.rsrc();
        let named = rd_u16(rsrc, lang_dir_off.checked_add(12)?)? as usize;
        let id_count = rd_u16(rsrc, lang_dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(id_count)?;
        if id_count == 0 || total > MAX_RSRC_DIR_ENTRIES {
            return None;
        }
        let entries_base = lang_dir_off.checked_add(16)?;
        if entries_base.checked_add(total.checked_mul(8)?)? > rsrc.len() {
            return None;
        }
        let id_base = entries_base.checked_add(named.checked_mul(8)?)?;

        let mut best_rank: Option<(usize, usize)> = None;
        let mut en_us: Option<usize> = None;
        let mut neutral: Option<usize> = None;
        let mut first_valid: Option<usize> = None;

        for i in 0..id_count {
            let e = id_base + i * 8;
            let lang_raw = rd_u32(rsrc, e)?;
            let data_field = rd_u32(rsrc, e + 4)?;
            if (lang_raw & 0x8000_0000) != 0 || (data_field & 0x8000_0000) != 0 {
                continue;
            }
            let data_off = data_field as usize;
            if data_off.checked_add(16)? > rsrc.len() {
                continue;
            }
            let lang_id = (lang_raw & 0xFFFF) as u16;
            if first_valid.is_none() {
                first_valid = Some(data_off);
            }
            if let Some(rank) = lang_order.iter().position(|&want| want != 0 && want == lang_id) {
                if best_rank.is_none_or(|(prev, _)| rank < prev) {
                    best_rank = Some((rank, data_off));
                }
            }
            if lang_id == LANG_EN_US && en_us.is_none() {
                en_us = Some(data_off);
            }
            if lang_id == LANG_NEUTRAL && neutral.is_none() {
                neutral = Some(data_off);
            }
        }

        best_rank
            .map(|(_, off)| off)
            .or(en_us)
            .or(neutral)
            .or(first_valid)
    }

    fn load_string_units(&self, res_id: u16, max_cch: usize, lang_order: &[u16]) -> Option<Vec<u16>> {
        if max_cch <= 1 {
            return None;
        }
        let type_entry = self.find_id_entry(0, RT_STRING_TYPE)?;
        if (type_entry & 0x8000_0000) == 0 {
            return None;
        }
        let name_dir_off = (type_entry & 0x7FFF_FFFF) as usize;

        let block_id = ((res_id as u32) >> 4) + 1;
        let block_entry = self.find_id_entry(name_dir_off, block_id)?;
        if (block_entry & 0x8000_0000) == 0 {
            return None;
        }
        let lang_dir_off = (block_entry & 0x7FFF_FFFF) as usize;

        let data_entry_off = self.pick_lang_data_entry(lang_dir_off, lang_order)?;
        let rsrc = self.rsrc();
        let data_rva = rd_u32(rsrc, data_entry_off)?;
        let data_size = rd_u32(rsrc, data_entry_off.checked_add(4)?)? as usize;
        if data_size < 2 || data_size > MAX_STRING_BLOCK_BYTES {
            return None;
        }
        let block = rva_to_slice(&self.bytes, &self.sections, data_rva, data_size)?;
        parse_string_block_slot(block, (res_id & 0x0F) as usize, max_cch)
    }
}

fn load_from_resource_image(
    img: &ResourceImage,
    res_id: u16,
    max_cch: usize,
    lang_order: &[u16],
) -> Option<Vec<u16>> {
    if max_cch <= 1 {
        return None;
    }
    let ty = ResourceKey::Id(RT_STRING_TYPE as u16);
    let name = ResourceKey::Id((res_id >> 4) + 1);

    let mut found_entry: Option<usize> = None;
    for &lang in lang_order {
        if lang == 0 {
            continue;
        }
        if let Ok(entry) = img.find_resource(&ty, &name, lang) {
            found_entry = Some(entry);
            break;
        }
    }
    let entry = match found_entry {
        Some(e) => e,
        None => img.find_resource(&ty, &name, 0).ok()?,
    };
    let (start, len) = img.payload(entry).ok()?;
    if len < 2 || len > MAX_STRING_BLOCK_BYTES {
        return None;
    }
    let mut block = Vec::new();
    block.try_reserve_exact(len).ok()?;
    block.resize(len, 0);
    if !safe_read(start as u64, &mut block) {
        return None;
    }
    parse_string_block_slot(&block, (res_id & 0x0F) as usize, max_cch)
}

unsafe fn preferred_lang_id() -> u16 {
    let tid = GetThreadUILanguage();
    if tid != 0 {
        tid
    } else {
        GetUserDefaultUILanguage()
    }
}

unsafe fn locale_name_for_lang(lang_id: u16) -> Option<String> {
    if lang_id == 0 {
        return None;
    }
    let mut buf = [0u16; MAX_LOCALE_NAME_CHARS];
    let n = LCIDToLocaleName(lang_id as u32, buf.as_mut_ptr(), buf.len() as i32, 0);
    if n <= 1 || (n as usize) > buf.len() {
        return None;
    }
    let s = String::from_utf16(&buf[..(n as usize - 1)]).ok()?;
    if s.is_empty()
        || s.len() > 32
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(s)
}

unsafe fn read_guest_pe_file_bytes(win_path: &str) -> Option<Vec<u8>> {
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
    if file_len < 64 || file_len > MAX_MUI_FILE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(file_len as usize).ok()?;
    buf.resize(file_len as usize, 0);
    file_obj.file().read_exact_at(&mut buf, 0).ok()?;
    Some(buf)
}

fn push_unique_path(list: &mut Vec<String>, candidate: String) {
    if !list.iter().any(|p| p.eq_ignore_ascii_case(&candidate)) {
        list.push(candidate);
    }
}

fn push_dir_candidates(
    list: &mut Vec<String>,
    dir: &str,
    locale_name: Option<&str>,
    dll_name: &str,
    mui_name: &str,
) {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return;
    }
    if let Some(loc) = locale_name {
        push_unique_path(list, format!("{trimmed}\\{loc}\\{mui_name}"));
    }
    push_unique_path(list, format!("{trimmed}\\en-US\\{mui_name}"));
    push_unique_path(list, format!("{trimmed}\\{mui_name}"));
    push_unique_path(list, format!("{trimmed}\\{dll_name}"));
}

/// Resolved per-call guest PE/MUI `RT_STRING` source.
/// Holds either live mapped guest `ResourceImage`(s) or a bounded disk PE/MUI
/// table; zero global state or locks held across guest VFS I/O.
enum UndoResourceBackend {
    Live(ResourceImage),
    Disk(PeStringTable),
}

pub(super) struct GuestStringResourceStore {
    backends: Vec<UndoResourceBackend>,
    lang_order: Vec<u16>,
}

impl GuestStringResourceStore {
    pub(super) unsafe fn open_for_module(dll_name: &str, mui_name: &str) -> Option<Self> {
        let lang = preferred_lang_id();
        let mut lang_order = resource_language_order(lang as u32);
        if lang != 0 && !lang_order.contains(&lang) {
            lang_order.insert(0, lang);
        }
        if !lang_order.contains(&LANG_EN_US) {
            lang_order.push(LANG_EN_US);
        }
        let locale_name = locale_name_for_lang(lang);

        let mut backends = Vec::new();
        let mut disk_candidates = Vec::new();

        // 1. Live non-builtin guest modules (`<mui_name>` / `<dll_name>`).
        if let Some(loader) = crate::try_loader() {
            let mut live_bases: Vec<(bool, usize)> = Vec::new();
            for (is_mui, name) in [(true, mui_name), (false, dll_name)] {
                if let Some(base) = loader.get_module_handle(Some(name)) {
                    if loader.is_module_live(base) && !loader.is_builtin_module(base) {
                        live_bases.push((is_mui, base));
                    }
                }
            }
            for (base, _, win_path) in loader.loaded_modules() {
                if !loader.is_module_live(base) || loader.is_builtin_module(base) {
                    continue;
                }
                let leaf = win_path.rsplit(['\\', '/']).next().unwrap_or("");
                let is_mui = leaf.eq_ignore_ascii_case(mui_name);
                let is_dll = leaf.eq_ignore_ascii_case(dll_name);
                if (is_mui || is_dll) && !live_bases.iter().any(|&(_, b)| b == base) {
                    live_bases.push((is_mui, base));
                }
            }
            // Prefer .mui satellites before main .dll images.
            live_bases.sort_by_key(|&(is_mui, _)| !is_mui);
            for (_, base) in live_bases {
                if let Ok(Some(img)) = ResourceImage::open_optional(base as HMODULE) {
                    backends.push(UndoResourceBackend::Live(img));
                }
                if let Some(mod_path) = loader.module_path(Some(base)) {
                    if let Some((dir, _)) = mod_path.rsplit_once(['\\', '/']) {
                        push_dir_candidates(
                            &mut disk_candidates,
                            dir,
                            locale_name.as_deref(),
                            dll_name,
                            mui_name,
                        );
                    }
                }
            }
        }

        // 2. Guest VFS `%SystemRoot%\System32` satellite `.mui` and `.dll` files.
        let mut sys_buf = [0u16; MAX_SYS_DIR_CHARS];
        let sys_len = GetSystemDirectoryW(sys_buf.as_mut_ptr(), sys_buf.len() as u32) as usize;
        if sys_len > 0 && sys_len < sys_buf.len() {
            if let Ok(sys_dir) = String::from_utf16(&sys_buf[..sys_len]) {
                push_dir_candidates(
                    &mut disk_candidates,
                    &sys_dir,
                    locale_name.as_deref(),
                    dll_name,
                    mui_name,
                );
            }
        }

        for candidate in &disk_candidates {
            if let Some(bytes) = read_guest_pe_file_bytes(candidate) {
                if let Some(table) = PeStringTable::parse(bytes) {
                    backends.push(UndoResourceBackend::Disk(table));
                    break;
                }
            }
        }

        if backends.is_empty() {
            return None;
        }
        Some(Self {
            backends,
            lang_order,
        })
    }

    unsafe fn open() -> Option<Self> {
        Self::open_for_module("windows.storage.dll", "windows.storage.dll.mui")
    }

    pub(super) fn load_string(&self, res_id: u32, max_cch: usize) -> Option<Vec<u16>> {
        let id = u16::try_from(res_id).ok()?;
        for backend in &self.backends {
            let hit = match backend {
                UndoResourceBackend::Live(img) => {
                    load_from_resource_image(img, id, max_cch, &self.lang_order)
                }
                UndoResourceBackend::Disk(table) => {
                    table.load_string_units(id, max_cch, &self.lang_order)
                }
            };
            if hit.is_some() {
                return hit;
            }
        }
        None
    }
}

type UndoResourceStore = GuestStringResourceStore;

/// Reads a NUL-terminated UTF-16LE string from guest memory using checked
/// unaligned 2-byte reads, stopping at NUL or `max_units` (never reading past
/// the terminator across a guard page).
pub(super) unsafe fn read_guest_wide_bounded(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let base = ptr as usize;
    for i in 0..max_units {
        let addr = base.checked_add(i.checked_mul(2)?)?;
        if inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let u = read_unaligned(addr as *const u16);
        if u == 0 {
            return Some(out);
        }
        out.push(u);
    }
    Some(out)
}

unsafe fn write_guest_wide_z(dst: LPWSTR, cch_out: usize, units: &[u16]) {
    let take = units.len().min(cch_out - 1);
    for (i, &u) in units.iter().take(take).enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(take), 0);
}

unsafe fn compact_path_units(input: &[u16]) -> Vec<u16> {
    let mut src_z = Vec::with_capacity(input.len() + 1);
    src_z.extend_from_slice(input);
    src_z.push(0);
    let mut compact_buf = [0u16; 32];
    let _ = PathCompactPathExW(compact_buf.as_mut_ptr(), src_z.as_ptr(), COMPACT_MAX_CCH, 0);
    let end = compact_buf
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(compact_buf.len() - 1);
    compact_buf[..end].to_vec()
}

/// Safe UTF-16 implementation of `FormatMessageW(FORMAT_MESSAGE_FROM_STRING, ...)`
/// for two string arguments (`%1`, `%2`), truncating cleanly to `cap` UTF-16 code units.
/// Rejects out-of-range insert numbers (`>= 3`) without reading nonexistent arguments.
pub(super) fn format_message_two_args(
    template: &[u16],
    arg1: &[u16],
    arg2: &[u16],
    cap: usize,
) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let push_u16 = |dst: &mut Vec<u16>, u: u16| {
        if dst.len() < cap {
            dst.push(u);
        }
    };
    let push_slice = |dst: &mut Vec<u16>, s: &[u16]| {
        let room = cap.saturating_sub(dst.len());
        let take = s.len().min(room);
        dst.extend_from_slice(&s[..take]);
    };

    while i < template.len() {
        let ch = template[i];
        if ch != b'%' as u16 {
            push_u16(&mut out, ch);
            i += 1;
            continue;
        }
        i += 1;
        if i >= template.len() {
            push_u16(&mut out, b'%' as u16);
            break;
        }
        let next = template[i];
        match next {
            0x30 => {
                // %0 terminates message string cleanly.
                break;
            }
            0x31..=0x39 => {
                let mut num = (next - 0x30) as u32;
                i += 1;
                if i < template.len() && (0x30..=0x39).contains(&template[i]) {
                    num = num * 10 + (template[i] - 0x30) as u32;
                    i += 1;
                }
                let val = match num {
                    1 => arg1,
                    2 => arg2,
                    _ => return None,
                };
                // Optional `!printf-spec!` suffix (e.g., `%1!s!`, `%2!ls!`, `%1!.10s!`).
                let mut spec: Option<&[u16]> = None;
                if i < template.len() && template[i] == b'!' as u16 {
                    let spec_start = i + 1;
                    if let Some(rel_end) =
                        template[spec_start..].iter().position(|&u| u == b'!' as u16)
                    {
                        spec = Some(&template[spec_start..spec_start + rel_end]);
                        i = spec_start + rel_end + 1;
                    } else {
                        return None;
                    }
                }
                if let Some(sp) = spec {
                    let formatted = format_single_string_spec(sp, val)?;
                    push_slice(&mut out, &formatted);
                } else {
                    push_slice(&mut out, val);
                }
            }
            0x25 => {
                push_u16(&mut out, b'%' as u16);
                i += 1;
            }
            0x20 | 0x2E | 0x21 => {
                push_u16(&mut out, next);
                i += 1;
            }
            0x6E => {
                // %n -> CRLF
                push_u16(&mut out, b'\r' as u16);
                push_u16(&mut out, b'\n' as u16);
                i += 1;
            }
            0x72 => {
                // %r -> CR
                push_u16(&mut out, b'\r' as u16);
                i += 1;
            }
            0x74 => {
                // %t -> TAB
                push_u16(&mut out, b'\t' as u16);
                i += 1;
            }
            _ => {
                push_u16(&mut out, next);
                i += 1;
            }
        }
    }
    Some(out)
}

fn format_detail_message(template: &[u16], arg1: &[u16], arg2: &[u16]) -> Option<Vec<u16>> {
    format_message_two_args(template, arg1, arg2, MAX_OP_CCH - 1)
}
/// Formats one string printf specifier body (without leading `%`), e.g. `s`,
/// `ls`, `ws`, `-10.5s`. Returns `None` for non-string or unsupported specs.
fn format_single_string_spec(spec: &[u16], value: &[u16]) -> Option<Vec<u16>> {
    let mut pos = 0usize;
    let mut left_align = false;
    while pos < spec.len() {
        match spec[pos] {
            0x2D => {
                left_align = true;
                pos += 1;
            }
            0x2B | 0x20 | 0x23 | 0x30 => pos += 1,
            _ => break,
        }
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
                .saturating_add((spec[pos] - 0x30) as usize);
            pos += 1;
        }
        precision = Some(prec);
    }
    // Optional length prefix (`l`, `w`, `h`).
    if pos < spec.len() && matches!(spec[pos], 0x6C | 0x77 | 0x68) {
        pos += 1;
    }
    if pos + 1 != spec.len() || !matches!(spec[pos], 0x73 | 0x53) {
        return None;
    }
    let slice = match precision {
        Some(p) => &value[..value.len().min(p)],
        None => value,
    };
    let pad = width.saturating_sub(slice.len());
    let mut out = Vec::with_capacity(slice.len().saturating_add(pad));
    if !left_align {
        out.resize(pad, b' ' as u16);
    }
    out.extend_from_slice(slice);
    if left_align {
        out.resize(out.len().saturating_add(pad), b' ' as u16);
    }
    Some(out)
}

/// Safe UTF-16 implementation of `StringCchPrintfW(pszOut, cchOut, szOuter, szOp)`
/// for `GetFileUndoText`'s single string argument (`szOp`), truncating cleanly
/// to `max_chars` (`cchOut - 1`) without risking out-of-bounds vararg reads.
fn format_outer_printf(template: &[u16], op_arg: &[u16], max_chars: usize) -> Vec<u16> {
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
        // Parse printf specifier: flags, width, optional .precision, optional length, conversion.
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
        if j < template.len() && matches!(template[j], 0x6C | 0x77 | 0x68) {
            j += 1;
        }
        if j < template.len() && matches!(template[j], 0x73 | 0x53) {
            let spec = &template[i + 1..=j];
            let arg = if !arg_used {
                arg_used = true;
                op_arg
            } else {
                &[]
            };
            if let Some(piece) = format_single_string_spec(spec, arg) {
                let room = max_chars.saturating_sub(out.len());
                out.extend_from_slice(&piece[..piece.len().min(room)]);
            }
            i = j + 1;
        } else {
            // Non-string specifier: copy `%` literally rather than reading nonexistent varargs.
            out.push(b'%' as u16);
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Exported Win64 API (re-exported via misc/windows_storage.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `void WINAPI GetFileUndoText(PWSTR pszOut, UINT cchOut, int uType, UINT uOp, BOOL fUndo, PCWSTR pszSrc, PCWSTR pszDst)`
///
/// Formats a shell file-operation Undo/Redo label into `pszOut` using `RT_STRING`
/// templates loaded from a guest-supplied `windows.storage.dll.mui` satellite or
/// resource-bearing `windows.storage.dll` module. Never invents fallback strings.
pub unsafe extern "win64" fn GetFileUndoText(
    psz_out: LPWSTR,
    cch_out: u32,
    u_type: i32,
    u_op: u32,
    f_undo: BOOL,
    psz_src: LPCWSTR,
    psz_dst: LPCWSTR,
) {
    if psz_out.is_null() || cch_out == 0 {
        return;
    }
    if cch_out > STRSAFE_MAX_CCH {
        if inaccessible(psz_out as usize, 2, true).is_none() {
            write_unaligned(psz_out, 0);
        }
        return;
    }
    let Some(out_bytes) = (cch_out as usize).checked_mul(2) else {
        return;
    };
    if inaccessible(psz_out as usize, out_bytes, true).is_some() {
        return;
    }
    write_unaligned(psz_out, 0);

    let _preserve = LastErrorGuard::save();

    // Retail `_GetUndoText` (`0x1802ce2de..0x1802ce483`): detailed path applies
    // iff `uType == 2` and the operation's required path pointers are non-NULL.
    let use_detailed = u_type == UNDO_TYPE_FULL
        && match u_op {
            UNDO_OP_RENAME => !psz_src.is_null() && !psz_dst.is_null(),
            UNDO_OP_NEW => !psz_dst.is_null(),
            _ => !psz_src.is_null(),
        };

    let (src_units, dst_units) = if use_detailed {
        let src = if !psz_src.is_null() {
            match read_guest_wide_bounded(psz_src, MAX_SRC_DST_CCH - 1) {
                Some(v) => v,
                None => return,
            }
        } else {
            Vec::new()
        };
        let dst = if !psz_dst.is_null() {
            match read_guest_wide_bounded(psz_dst, MAX_SRC_DST_CCH - 1) {
                Some(v) => v,
                None => return,
            }
        } else {
            Vec::new()
        };
        (src, dst)
    } else {
        (Vec::new(), Vec::new())
    };

    let Some(store) = UndoResourceStore::open() else {
        return;
    };

    // Retail `_GetUndoText` (`0x1802ce2a8`): populates `szOp[0x258]`.
    let op_units: Vec<u16> = if use_detailed {
        let src_compact = compact_path_units(&src_units);
        let dst_compact = compact_path_units(&dst_units);
        if let Some(detail_id) = u_op.checked_add(IDS_UNDO_DETAIL_BASE) {
            if let Some(detail_fmt) = store.load_string(detail_id, MAX_DETAIL_FMT_CCH) {
                format_detail_message(&detail_fmt, &src_compact, &dst_compact).unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    } else if let Some(short_id) = u_op.checked_add(IDS_UNDO_SHORT_BASE) {
        store.load_string(short_id, MAX_OP_CCH).unwrap_or_default()
    } else {
        Vec::new()
    };

    // Retail `GetFileUndoText` (`0x1802ce21d..0x1802ce29e`): outer wrapper ID.
    let outer_id = if f_undo != 0 {
        if u_type == UNDO_TYPE_BUTTON {
            IDS_UNDO_BUTTON
        } else {
            IDS_UNDO_DEFAULT
        }
    } else if u_type == UNDO_TYPE_BUTTON {
        IDS_REDO_BUTTON
    } else {
        IDS_REDO_DEFAULT
    };

    let Some(outer_fmt) = store.load_string(outer_id, MAX_OUTER_FMT_CCH) else {
        return;
    };

    let formatted = format_outer_printf(&outer_fmt, &op_units, (cch_out as usize) - 1);
    write_guest_wide_z(psz_out, cch_out as usize, &formatted);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::ptr::{null, null_mut};

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::path::tests::temp_mount;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::TRUE;

    const PAGE_STRIDE: usize = 0x4000;

    /// Builds a valid synthetic PE32 or PE32+ resource-only DLL/MUI with real
    /// 3-level `.rsrc` (`RT_STRING` -> block -> language list) layout.
    pub(in crate::misc::windows_storage) fn build_synthetic_mui_pe(
        pe32_plus: bool,
        lang_tables: &[(u16, &[(u16, &str)])],
    ) -> Vec<u8> {
        let mut blocks: BTreeMap<u16, BTreeMap<u16, [&str; 16]>> = BTreeMap::new();
        for &(lang_id, entries) in lang_tables {
            for &(id, text) in entries {
                let block_id = (id >> 4) + 1;
                let slot = (id & 0x0F) as usize;
                let lang_map = blocks.entry(block_id).or_default();
                let arr = lang_map.entry(lang_id).or_insert([""; 16]);
                arr[slot] = text;
            }
        }

        let put16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        };
        let put32 = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };

        const RSRC_RVA: u32 = 0x1000;
        const RSRC_RAW_OFF: usize = 0x200;

        let n_blocks = blocks.len();
        let total_lang_entries: usize = blocks.values().map(|m| m.len()).sum();

        let root_off = 0usize;
        let name_dir_off = 16 + 8; // 1 type entry (RT_STRING)
        let lang_dirs_base = name_dir_off + 16 + n_blocks * 8;
        let lang_dirs_bytes: usize = blocks.values().map(|m| 16 + m.len() * 8).sum();
        let data_entries_base = lang_dirs_base + lang_dirs_bytes;
        let mut blobs_base = data_entries_base + total_lang_entries * 16;
        blobs_base = (blobs_base + 3) & !3;

        let mut rsrc = vec![0u8; blobs_base];

        // Level 0: Root directory (1 ID entry: RT_STRING = 6 -> name_dir_off)
        put16(&mut rsrc, root_off + 14, 1);
        put32(&mut rsrc, root_off + 16, RT_STRING_TYPE);
        put32(&mut rsrc, root_off + 20, 0x8000_0000 | (name_dir_off as u32));

        // Level 1: Block directory
        put16(&mut rsrc, name_dir_off + 14, n_blocks as u16);

        let mut cur_lang_dir_off = lang_dirs_base;
        let mut cur_data_entry_off = data_entries_base;

        for (bi, (&block_id, lang_map)) in blocks.iter().enumerate() {
            let lang_dir_off = cur_lang_dir_off;
            cur_lang_dir_off += 16 + lang_map.len() * 8;

            put32(&mut rsrc, name_dir_off + 16 + bi * 8, block_id as u32);
            put32(
                &mut rsrc,
                name_dir_off + 20 + bi * 8,
                0x8000_0000 | (lang_dir_off as u32),
            );

            // Level 2: Language directory
            put16(&mut rsrc, lang_dir_off + 14, lang_map.len() as u16);
            for (li, (&lang_id, strings)) in lang_map.iter().enumerate() {
                let data_entry_off = cur_data_entry_off;
                cur_data_entry_off += 16;

                put32(&mut rsrc, lang_dir_off + 16 + li * 8, lang_id as u32);
                put32(&mut rsrc, lang_dir_off + 20 + li * 8, data_entry_off as u32);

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

    /// Builds a valid PE32+ image whose `.rsrc` contains only a non-`RT_STRING`
    /// resource type (e.g., `RT_VERSION = 16`), like a language-neutral DLL.
    pub(in crate::misc::windows_storage) fn build_non_string_rsrc_pe() -> Vec<u8> {
        let mut pe = build_synthetic_mui_pe(true, &[(LANG_EN_US, &[(0x1043, "dummy")])]);
        // Patch root type ID from RT_STRING (6) to RT_VERSION (16).
        pe[0x200 + 16..0x200 + 20].copy_from_slice(&16u32.to_le_bytes());
        pe
    }

    fn base_test_entries() -> Vec<(u16, &'static str)> {
        vec![
            (0x1030, "OpZero"),
            (0x1031, "Move"),
            (0x1032, "Copy"),
            (0x1033, "Delete"),
            (0x1034, "Rename"),
            (0x1036, "Props"),
            (0x1037, "New"),
            (0x1043, "&Undo %s"),
            (0x1044, "UndoBtn %s"),
            (0x105C, "&Redo %s"),
            (0x105F, "RedoBtn %s"),
            (0x1061, "Move '%1' to '%2'"),
            (0x1062, "Copy '%1'"),
            (0x1063, "Delete '%1!s!'"),
            (0x1064, "Rename '%1' -> '%2!ls!'"),
            (0x1066, "Props '%1' %%done"),
            (0x1067, "New '%2'"),
            (0x1068, "Stop %1%0IGNORED"),
            (0x1069, "BadInsert %3"),
        ]
    }

    #[test]
    fn export_registered_named_only_and_unsupported_remains_stub() {
        let _: unsafe extern "win64" fn(LPWSTR, u32, i32, u32, BOOL, LPCWSTR, LPCWSTR) =
            GetFileUndoText;

        let ptr = crate::lookup("windows.storage.dll", "GetFileUndoText")
            .expect("windows.storage.dll!GetFileUndoText");
        assert_eq!(ptr, GetFileUndoText as *const ());
        assert!(!crate::is_wine_stub(ptr));

        // Wine 12 windows.storage.spec declares GetFileUndoText named-only (`@`).
        if let Some(ord_ptr) = crate::lookup_ordinal("windows.storage.dll", 216) {
            assert_ne!(ord_ptr, ptr, "ordinal #216 must not alias GetFileUndoText");
        }

        // Unsupported export remains a Wine exception thunk.
        let stub_ptr = crate::lookup("windows.storage.dll", "STORAGE_FillResultWithNullForKeys")
            .expect("STORAGE_FillResultWithNullForKeys");
        assert!(crate::is_wine_stub(stub_ptr));
    }

    #[test]
    fn missing_corrupt_and_guard_inputs_never_fabricate_strings() {
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let mui_path = en_dir.join("windows.storage.dll.mui");

        unsafe {
            teb::set_last_error(0x2000_4321);

            // 1. Missing MUI -> clears buffer to "", zero invented text, LastError preserved.
            let mut out = [0x5555u16; 64];
            GetFileUndoText(out.as_mut_ptr(), out.len() as u32, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);
            assert_eq!(teb::last_error(), 0x2000_4321);

            // 2. Non-PE garbage -> empty string.
            std::fs::write(&mui_path, b"not a valid PE mui").unwrap();
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), out.len() as u32, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);

            // 3. Language-neutral PE without RT_STRING -> empty string.
            std::fs::write(&mui_path, build_non_string_rsrc_pe()).unwrap();
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), out.len() as u32, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);

            // 4. Truncated & corrupt-signature PE -> empty string.
            let entries = base_test_entries();
            let mut valid = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
            std::fs::write(&mui_path, &valid[..0x220]).unwrap();
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), out.len() as u32, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);

            valid[0x40] = b'X';
            std::fs::write(&mui_path, &valid).unwrap();
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), out.len() as u32, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);
            valid[0x40] = b'P';

            // Install valid MUI for pointer, boundary, and missing-ID checks.
            std::fs::write(&mui_path, &valid).unwrap();

            // NULL / cchOut == 0 / cchOut == 1 / cchOut > STRSAFE_MAX_CCH
            GetFileUndoText(null_mut(), 64, 0, 1, 1, null(), null());
            out[0] = 0x1234;
            GetFileUndoText(out.as_mut_ptr(), 0, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0x1234);

            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 1, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);
            assert_eq!(out[1], 0x5555);

            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 0x8000_0000, 0, 1, 1, null(), null());
            assert_eq!(out[0], 0);

            // 0x4000 guard-page boundaries for pszOut, pszSrc, and pszDst.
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

            // pszOut directly on guard or straddling guard -> safe no-op.
            GetFileUndoText(guard.cast(), 32, 0, 1, 1, null(), null());
            GetFileUndoText(guard.sub(16).cast(), 32, 0, 1, 1, null(), null());

            // Exact-fit pszOut ending cleanly at guard succeeds without faulting.
            let exact_out = guard.sub(64).cast::<u16>();
            GetFileUndoText(exact_out, 32, 0, 1, 1, null(), null());
            assert_eq!(from_wide(exact_out.cast_const()), "&Undo Move");

            // uType != 2 never dereferences pszSrc/pszDst even when PAGE_NOACCESS.
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 64, 0, 1, 1, guard.cast(), guard.cast());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Move");

            // uType == 2 with inaccessible pszSrc/pszDst or unterminated string running into guard.
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 64, 2, 1, 1, guard.cast(), null());
            assert_eq!(out[0], 0);

            let unterminated = guard.sub(6).cast::<u16>();
            write_unaligned(unterminated, b'A' as u16);
            write_unaligned(unterminated.add(1), b'B' as u16);
            write_unaligned(unterminated.add(2), b'C' as u16);
            out.fill(0x5555);
            GetFileUndoText(
                out.as_mut_ptr(),
                64,
                2,
                2,
                1,
                unterminated.cast_const(),
                null(),
            );
            assert_eq!(out[0], 0);

            // Exact-fit NUL-terminated pszSrc ending cleanly at guard succeeds!
            let exact_src = guard.sub(8).cast::<u16>();
            write_unaligned(exact_src, b'f' as u16);
            write_unaligned(exact_src.add(1), b'o' as u16);
            write_unaligned(exact_src.add(2), b'o' as u16);
            write_unaligned(exact_src.add(3), 0);
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 64, 2, 2, 1, exact_src.cast_const(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Copy 'foo'");

            // uOp == 4 with pszDst == NULL falls back to short path without reading pszSrc.
            out.fill(0x5555);
            GetFileUndoText(out.as_mut_ptr(), 64, 2, 4, 1, guard.cast(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Rename");

            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x2000_4321);
        }
    }

    #[test]
    fn retail_undo_redo_short_detailed_compaction_and_unaligned_semantics() {
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();
        let entries = base_test_entries();
        let pe64 = build_synthetic_mui_pe(true, &[(LANG_EN_US, &entries)]);
        std::fs::write(en_dir.join("windows.storage.dll.mui"), &pe64).unwrap();

        unsafe {
            let mut out = [0u16; 256];

            // All 4 outer template IDs: 0x1043, 0x1044, 0x105C, 0x105F.
            GetFileUndoText(out.as_mut_ptr(), 256, 0, 1, 1, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Move");
            GetFileUndoText(out.as_mut_ptr(), 256, 1, 1, 1, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "UndoBtn Move");
            GetFileUndoText(out.as_mut_ptr(), 256, 0, 1, 0, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Redo Move");
            GetFileUndoText(out.as_mut_ptr(), 256, 1, 1, 0, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "RedoBtn Move");

            // Detailed uType == 2 with uOp == 1 (src only required, dst optional).
            let src = to_wide_z("alpha.txt");
            let dst = to_wide_z("beta.txt");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 1, 1, src.as_ptr(), dst.as_ptr());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Move 'alpha.txt' to 'beta.txt'");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 1, 0, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Redo Move 'alpha.txt' to ''");
            // Missing required src falls back to short 0x1030 + 1.
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 1, 1, null(), dst.as_ptr());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Move");

            // uOp == 4 (rename): requires BOTH src and dst; missing either falls back to 0x1034.
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 4, 1, src.as_ptr(), dst.as_ptr());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Rename 'alpha.txt' -> 'beta.txt'");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 4, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Rename");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 4, 1, null(), dst.as_ptr());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Rename");

            // uOp == 7 (new): requires dst only (works when src == NULL!).
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 7, 1, null(), dst.as_ptr());
            assert_eq!(from_wide(out.as_ptr()), "&Undo New 'beta.txt'");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 7, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo New");

            // %1!s!, %% escape, %0 early stop, and out-of-range %3 safety.
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 3, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Delete 'alpha.txt'");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 6, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Props 'alpha.txt' %done");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 8, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo Stop alpha.txt");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 9, 1, src.as_ptr(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo ");

            // Long path compaction via PathCompactPathExW(..., 0x1e, 0).
            let long_path = to_wide_z(r"C:\VeryLongDirectoryName\NestedFolder\report.docx");
            GetFileUndoText(out.as_mut_ptr(), 256, 2, 2, 1, long_path.as_ptr(), null());
            let compacted = from_wide(out.as_ptr());
            assert!(compacted.starts_with("&Undo Copy '"), "got {compacted:?}");
            assert!(compacted.contains("..."), "expected ellipsis in {compacted:?}");
            assert!(compacted.ends_with("\\report.docx'"), "got {compacted:?}");
            let inner_len = compacted.len() - "&Undo Copy ''".len();
            assert!(inner_len < COMPACT_MAX_CCH as usize, "inner len {inner_len}");

            // Exact cchOut truncation with NUL terminator.
            out.fill(0x7777);
            GetFileUndoText(out.as_mut_ptr(), 8, 0, 1, 1, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "&Undo M");
            assert_eq!(out[7], 0);
            assert_eq!(out[8], 0x7777);

            // Unaligned (odd byte offset) pszOut, pszSrc, and pszDst.
            let mut raw_out = [0xAAu8; 130];
            let mut raw_src = [0xBBu8; 32];
            let mut raw_dst = [0xCCu8; 32];
            for (i, &u) in src.iter().enumerate() {
                raw_src[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            for (i, &u) in dst.iter().enumerate() {
                raw_dst[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            GetFileUndoText(
                raw_out.as_mut_ptr().add(1).cast::<u16>(),
                60,
                2,
                4,
                1,
                raw_src.as_ptr().add(1).cast::<u16>(),
                raw_dst.as_ptr().add(1).cast::<u16>(),
            );
            assert_eq!(raw_out[0], 0xAA);
            let mut aligned = Vec::new();
            for i in 0..60 {
                let u = u16::from_le_bytes([raw_out[1 + i * 2], raw_out[2 + i * 2]]);
                if u == 0 {
                    break;
                }
                aligned.push(u);
            }
            assert_eq!(
                String::from_utf16(&aligned).unwrap(),
                "&Undo Rename 'alpha.txt' -> 'beta.txt'"
            );
        }
    }

    #[test]
    fn pe32_flat_mui_fallback_language_priority_and_concurrency() {
        let mount = temp_mount(r"C:\Windows\System32");
        let en_dir = mount.root.join("en-US");
        std::fs::create_dir_all(&en_dir).unwrap();

        // Flat PE32 (0x010B) windows.storage.dll.mui with multi-language entries.
        let pe32 = build_synthetic_mui_pe(
            false,
            &[
                (LANG_NEUTRAL, &[(0x1043, "Neutral %s"), (0x1031, "FlatMove")]),
                (LANG_EN_US, &[(0x1043, "EnUs %s"), (0x1031, "EnMove")]),
            ],
        );
        std::fs::write(mount.root.join("windows.storage.dll.mui"), &pe32).unwrap();

        unsafe {
            let mut out = [0u16; 128];
            GetFileUndoText(out.as_mut_ptr(), 128, 0, 1, 1, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "EnUs EnMove");

            // Locale-specific en-US\windows.storage.dll.mui takes priority over flat MUI.
            let sub_pe = build_synthetic_mui_pe(
                true,
                &[(LANG_EN_US, &[(0x1043, "SubEnUs %s"), (0x1031, "SubMove")])],
            );
            std::fs::write(en_dir.join("windows.storage.dll.mui"), &sub_pe).unwrap();
            GetFileUndoText(out.as_mut_ptr(), 128, 0, 1, 1, null(), null());
            assert_eq!(from_wide(out.as_ptr()), "SubEnUs SubMove");

            // Concurrent calls across 4 threads must stay race-free.
            let mut handles = Vec::new();
            for _ in 0..4 {
                handles.push(std::thread::spawn(|| {
                    let mut buf = [0u16; 64];
                    for _ in 0..16 {
                        GetFileUndoText(buf.as_mut_ptr(), 64, 0, 1, 1, null(), null());
                        assert_eq!(from_wide(buf.as_ptr()), "SubEnUs SubMove");
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
        }
    }
}
